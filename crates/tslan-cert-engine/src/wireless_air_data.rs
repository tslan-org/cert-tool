//! AVB Wireless checks on the data frames of a capture: gPTP messages,
//! stream frames, ATDECC and MRP (AVB Wireless Profile §2.2, §3, §4).
//!
//! These checks read MSDUs, so they see nothing of a protected BSS.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::{AcmpFlags, AcmpMessageType, Acmpdu, AdpMessageType, Adpdu};
use gptp::message::{Body, Message, Tlv};

use crate::verdict::{Evidence, Outcome};
use crate::wireless_air::{Air, AirMsdu, carrier, is_group, is_local, push_evidence, seen, warn};
use crate::wireless_capture::{AirFrame, FrameType, Msdu};
use crate::{MILLISECOND, MacAddress, Nanos, SECOND, plural};

const ETHERTYPE_GPTP: u16 = 0x88f7;
const ETHERTYPE_AVTP: u16 = 0x22f0;
const ETHERTYPE_MSRP: u16 = 0x22ea;
const ETHERTYPE_MVRP: u16 = 0x88f5;
const ETHERTYPE_MMRP: u16 = 0x88f6;
/// AVTP control subtypes: ADP, AECP, ACMP and MAAP.
const SUBTYPE_ADP: u8 = 0xfa;
const SUBTYPE_ACMP: u8 = 0xfc;
const CONTROL_SUBTYPES: [u8; 4] = [0xfa, 0xfb, 0xfc, 0xfe];
/// MSRP attribute types.
const TALKER_ADVERTISE: u8 = 1;
const TALKER_FAILED: u8 = 2;
const LISTENER: u8 = 3;
/// The octets of a Talker Advertise's FirstValue.
const TALKER_ADVERTISE_LENGTH: usize = 25;
/// A Talker Failed's value: a Talker Advertise's, then the failing
/// bridge's ID and the FailureCode.
const TALKER_FAILED_LENGTH: usize = 34;

/// How long a station must be seen before a gPTP message it never got
/// counts as missing: a few gPTP-capable intervals of 8 s.
const SEEN_LONG_ENOUGH: Nanos = 20 * SECOND;
/// How close a stream's group addressed frame and an individually
/// addressed one must be to count as sent alongside.
const ALONGSIDE: Nanos = SECOND;
/// How soon the access point's individually addressed copy of an ACMP
/// frame must follow or precede the group addressed one.
const COPY_WITHIN: Nanos = 100 * MILLISECOND;
/// The window in which one ACMP command received twice is answered.
const ANSWER_WINDOW: Nanos = SECOND;
/// How long after a Listener Ready the access point may still send the
/// stream to a group while it sets up the station's copy.
const MAPPING_GRACE: Nanos = SECOND;
/// The user priority the profile recommends for downlink streams (§3.8).
const DOWNLINK_PRIORITY: u8 = 5;
/// The leavealltimer the profile allows on the wireless port runs 30 s
/// to 1.5 times 60 s; with a little slack for capture times.
const LEAVE_ALL_LEAST: Nanos = 30 * SECOND - 100 * MILLISECOND;
const LEAVE_ALL_MOST: Nanos = 90 * SECOND + 100 * MILLISECOND;

/// A stream AVTPDU's stream ID, if the MSDU carries one.
pub fn stream_id(msdu: &Msdu) -> Option<u64> {
    if msdu.ethertype != ETHERTYPE_AVTP {
        return None;
    }
    let payload = &msdu.payload;
    let subtype = *payload.first()?;
    if payload.get(1)? & 0x80 == 0 || CONTROL_SUBTYPES.contains(&subtype) {
        return None;
    }
    let octets: [u8; 8] = payload.get(4..12)?.try_into().ok()?;
    Some(u64::from_be_bytes(octets))
}

/// The length of the AVTPDU at the start of `payload`, for the subtypes
/// whose header gives it.
fn avtpdu_length(payload: &[u8]) -> Option<usize> {
    let length_at = |at: usize| {
        payload
            .get(at..at + 2)
            .map(|octets| usize::from(u16::from_be_bytes([octets[0], octets[1]])))
    };
    match payload.first()? {
        // IEC 61883, AAF, CVF, TSCF, SVF and RVF: a 24-octet header.
        0x00 | 0x02 | 0x03 | 0x05 | 0x06 | 0x07 => Some(24 + length_at(20)?),
        // CRF: a 20-octet header.
        0x04 => Some(20 + length_at(16)?),
        // NTSCF: a 12-octet header and an 11-bit length.
        0x82 => {
            let length = (usize::from(payload.get(1)? & 0x07) << 8) | usize::from(*payload.get(2)?);
            Some(12 + length)
        }
        _ => None,
    }
}

/// How many stream AVTPDUs an MSDU's payload holds, one after another;
/// zeros of padding after the last do not count.
pub fn avtpdu_count(payload: &[u8]) -> usize {
    let mut rest = payload;
    let mut count = 0;
    while let Some(length) = avtpdu_length(rest) {
        if rest.get(1).is_none_or(|octet| octet & 0x80 == 0) {
            break;
        }
        count += 1;
        match rest.get(length..) {
            Some(after) if after.iter().any(|octet| *octet != 0) => rest = after,
            _ => break,
        }
    }
    count.max(1)
}

/// The stream frames among some MSDUs, with their stream IDs.
fn streams<'b, 'a: 'b>(
    items: impl Iterator<Item = &'b AirMsdu<'a>>,
) -> Vec<(&'b AirMsdu<'a>, u64)> {
    items
        .filter_map(|item| stream_id(&item.msdu).map(|id| (item, id)))
        .collect()
}

fn stream_name(id: u64) -> String {
    format!("{id:016x}")
}

/// Up to three stream IDs, for a summary.
fn stream_list(ids: impl Iterator<Item = u64>) -> String {
    let mut names: Vec<String> = Vec::new();
    for id in ids {
        let name = stream_name(id);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let more = names.len().saturating_sub(3);
    names.truncate(3);
    let listed = names.join(", ");
    if more > 0 {
        format!("{listed} and {more} more")
    } else {
        listed
    }
}

/// The time from the first data frame to or from a station to the last.
fn station_span(air: &Air, station: MacAddress) -> Nanos {
    let mut times = air.frames().iter().filter(|frame| {
        frame.is_data()
            && frame.bssid() == air.bssid
            && (frame.receiver() == station || frame.transmitter() == Some(station))
    });
    let Some(first) = times.next() else {
        return 0;
    };
    times.next_back().map_or(0, |last| last.time - first.time)
}

/// WL-02.1: individually addressed Announce, and Signaling with the
/// gPTP-capable TLV, to each station.
pub fn announce_and_signaling(air: &Air) -> Outcome {
    let mut group_announce: Option<&AirFrame> = None;
    let mut announce: BTreeMap<MacAddress, &AirFrame> = BTreeMap::new();
    let mut signaling: BTreeMap<MacAddress, &AirFrame> = BTreeMap::new();
    let mut any = false;
    for item in air.msdus.iter().filter(|item| item.downlink) {
        if item.msdu.ethertype != ETHERTYPE_GPTP {
            continue;
        }
        let Ok(message) = Message::decode(&item.msdu.payload) else {
            continue;
        };
        any = true;
        let receiver = item.frame.receiver();
        match message.body {
            Body::Announce(_) if is_group(receiver) => {
                group_announce.get_or_insert(item.frame);
            }
            Body::Announce(_) => {
                announce.entry(receiver).or_insert(item.frame);
            }
            Body::Signaling { .. }
                if !is_group(receiver)
                    && message.tlvs().any(|tlv| matches!(tlv, Tlv::GptpCapable(_))) =>
            {
                signaling.entry(receiver).or_insert(item.frame);
            }
            _ => {}
        }
    }
    if !any {
        return air.nothing_seen("gPTP message from the access point");
    }
    if air.stations.is_empty() {
        return Outcome::inconclusive("no station is associated with the BSS", Vec::new());
    }
    let mut evidence = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut judged = 0;
    let mut too_short = 0;
    for station in &air.stations {
        let got_announce = announce.get(station);
        let got_signaling = signaling.get(station);
        if let (Some(announce), Some(signaling)) = (got_announce, got_signaling) {
            judged += 1;
            push_evidence(
                &mut evidence,
                seen(announce, format!("Announce to {station}")),
            );
            push_evidence(
                &mut evidence,
                seen(signaling, format!("gPTP-capable Signaling to {station}")),
            );
            continue;
        }
        if station_span(air, *station) < SEEN_LONG_ENOUGH {
            too_short += 1;
            continue;
        }
        judged += 1;
        let mut lacks = Vec::new();
        if got_announce.is_none() {
            lacks.push("individually addressed Announce");
        }
        if got_signaling.is_none() {
            lacks.push("gPTP-capable Signaling");
        }
        missing.push(format!("{station} gets no {}", lacks.join(" and no ")));
    }
    if !missing.is_empty() {
        if announce.is_empty()
            && let Some(frame) = group_announce
        {
            push_evidence(&mut evidence, seen(frame, "Announce, group addressed"));
            return Outcome::fail(
                format!(
                    "the access point sends Announce only group addressed; {}",
                    missing.join("; ")
                ),
                evidence,
            );
        }
        return Outcome::fail(missing.join("; "), evidence);
    }
    if judged == 0 {
        return Outcome::inconclusive(
            format!(
                "{} seen for less than {} s, and none got both messages: capture longer",
                plural(too_short, "station was", "stations were"),
                SEEN_LONG_ENOUGH / SECOND
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "{} got individually addressed Announce and gPTP-capable Signaling",
            plural(judged, "station", "stations")
        ),
        evidence,
    )
}

/// WL-12.1: the stream frames the DUT sends are individually addressed.
pub fn individually_addressed(air: &Air) -> Outcome {
    let sent = streams(air.sent_by_dut());
    if sent.is_empty() {
        return air.nothing_seen("stream frame sent by the DUT");
    }
    // A station's uplink always goes to the BSSID on the air; its MSDU's
    // destination is what the access point would send on to a group.
    let grouped: Vec<&(&AirMsdu, u64)> = sent
        .iter()
        .filter(|(item, _)| match air.station {
            Some(_) => is_group(item.msdu.destination),
            None => is_group(item.frame.receiver()),
        })
        .collect();
    if let Some((first, _)) = grouped.first() {
        return warn(
            format!(
                "{} of {} stream frames are group addressed (streams {}): a fallback the profile \
                 allows only for a stream with no listener mapping",
                grouped.len(),
                sent.len(),
                stream_list(grouped.iter().map(|(_, id)| *id))
            ),
            vec![seen(
                first.frame,
                format!("a stream frame to {}", first.msdu.destination),
            )],
        );
    }
    let (first, _) = sent[0];
    Outcome::pass(
        format!(
            "all {} stream frames are individually addressed (streams {})",
            sent.len(),
            stream_list(sent.iter().map(|(_, id)| *id))
        ),
        vec![seen(
            first.frame,
            format!("a stream frame to {}", first.frame.receiver()),
        )],
    )
}

/// WL-14.1: no stream the access point sends individually addressed also
/// goes group addressed alongside.
pub fn never_group_once_unicast(air: &Air) -> Outcome {
    let downlink = streams(air.msdus.iter().filter(|item| item.downlink));
    if downlink.is_empty() {
        return air.nothing_seen("stream frame from the access point");
    }
    let mut unicast: BTreeMap<u64, Vec<Nanos>> = BTreeMap::new();
    for (item, id) in &downlink {
        if !is_group(item.frame.receiver()) {
            unicast.entry(*id).or_default().push(item.frame.time);
        }
    }
    for times in unicast.values_mut() {
        times.sort_unstable();
    }
    if unicast.is_empty() {
        return Outcome::inconclusive(
            "the access point sent no stream individually addressed: no listener station is \
             mapped in the capture",
            Vec::new(),
        );
    }
    let mut evidence = Vec::new();
    let mut alongside: Vec<u64> = Vec::new();
    for (item, id) in &downlink {
        if !is_group(item.frame.receiver()) || alongside.contains(id) {
            continue;
        }
        let Some(times) = unicast.get(id) else {
            continue;
        };
        let from = times.partition_point(|time| *time < item.frame.time - ALONGSIDE);
        if times
            .get(from)
            .is_some_and(|time| *time <= item.frame.time + ALONGSIDE)
        {
            alongside.push(*id);
            push_evidence(
                &mut evidence,
                seen(
                    item.frame,
                    format!(
                        "stream {} group addressed, while individually addressed copies go to \
                         stations",
                        stream_name(*id)
                    ),
                ),
            );
        }
    }
    if !alongside.is_empty() {
        return Outcome::fail(
            format!(
                "the access point sends {} group addressed while also sending them to stations \
                 individually addressed",
                plural(alongside.len(), "stream", "streams")
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "{} went to stations individually addressed, never group addressed alongside",
            plural(unicast.len(), "stream", "streams")
        ),
        Vec::new(),
    )
}

/// WL-13.1: a stream that a station declares Listener Ready for on the
/// wireless port goes to that station individually addressed, not to a
/// group.
pub fn listener_mapping(air: &Air) -> Outcome {
    // Each stream's Ready stations, and the frame of the first Ready.
    let mut ready: BTreeMap<u64, Vec<(MacAddress, &AirFrame)>> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        let Some(station) = item.station() else {
            continue;
        };
        for stream in listener_ready(&item.msdu) {
            let stations = ready.entry(stream).or_default();
            if !stations.iter().any(|(known, _)| *known == station) {
                stations.push((station, item.frame));
            }
        }
    }
    if ready.is_empty() {
        return air.nothing_seen("MSRP Listener Ready from a station");
    }
    let downlink = streams(air.msdus.iter().filter(|item| item.downlink));
    let mut evidence = Vec::new();
    let mut mapped = 0;
    let mut unserved = 0;
    for (stream, stations) in &ready {
        let frames: Vec<&AirMsdu> = downlink
            .iter()
            .filter(|(_, id)| id == stream)
            .map(|(item, _)| *item)
            .collect();
        let Some(first_ready) = stations.iter().map(|(_, frame)| frame.time).min() else {
            continue;
        };
        if let Some(grouped) = frames.iter().find(|item| {
            is_group(item.frame.receiver()) && item.frame.time > first_ready + MAPPING_GRACE
        }) {
            return Outcome::fail(
                format!(
                    "the access point sends stream {} group addressed though {} declared Listener \
                     Ready for it",
                    stream_name(*stream),
                    plural(stations.len(), "station", "stations")
                ),
                vec![
                    seen(stations[0].1, "Listener Ready"),
                    seen(grouped.frame, "the stream group addressed"),
                ],
            );
        }
        for (station, ready_frame) in stations {
            match frames.iter().find(|item| item.frame.receiver() == *station) {
                Some(item) => {
                    mapped += 1;
                    push_evidence(&mut evidence, seen(ready_frame, "Listener Ready"));
                    push_evidence(
                        &mut evidence,
                        seen(
                            item.frame,
                            format!("stream {} to {station}", stream_name(*stream)),
                        ),
                    );
                }
                None => unserved += 1,
            }
        }
    }
    if mapped == 0 {
        return Outcome::inconclusive(
            format!(
                "{} declared Listener Ready, but no stream frame went to them: the talker may not \
                 be streaming, or the access point did not admit them (WL-30)",
                plural(unserved, "station", "stations")
            ),
            evidence,
        );
    }
    let unserved_note = if unserved > 0 {
        format!("; {unserved} more got none, which WL-30 allows for a station not served")
    } else {
        String::new()
    };
    Outcome::pass(
        format!(
            "{} that declared Listener Ready got the stream individually addressed, and none \
             went to a group{unserved_note}",
            plural(mapped, "station", "stations")
        ),
        evidence,
    )
}

/// A Talker Advertise's or Talker Failed's stream and data frame
/// parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkerAdvertise {
    pub stream_id: u64,
    pub destination: MacAddress,
    pub vlan: u16,
    /// The priority of PriorityAndRank: the stream's PCP.
    pub priority: u8,
}

/// One vector of an MRP message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrpVector<'a> {
    /// Its LeaveAllEvent is LeaveAll.
    pub leave_all: bool,
    pub number_of_values: u16,
    pub first_value: &'a [u8],
    /// The ThreePackedEvents.
    pub events: &'a [u8],
    /// An MSRP Listener vector's FourPackedEvents, empty for others.
    pub four_packed: &'a [u8],
}

impl MrpVector<'_> {
    /// The attribute event of value `index`: 0 New, 1 JoinIn, 2 In, 3
    /// JoinMt, 4 Mt, 5 Lv.
    pub fn attribute_event(&self, index: usize) -> Option<u8> {
        let packed = *self.events.get(index / 3)?;
        let event = match index % 3 {
            0 => packed / 36,
            1 => packed / 6 % 6,
            _ => packed % 6,
        };
        Some(event)
    }

    /// The four-packed event of value `index`: an MSRP Listener's
    /// declaration type, 1 AskingFailed, 2 Ready, 3 ReadyFailed.
    pub fn four_packed_event(&self, index: usize) -> Option<u8> {
        let packed = *self.four_packed.get(index / 4)?;
        Some((packed >> (6 - 2 * (index % 4))) & 0x03)
    }
}

/// An MSRP Listener attribute event that declares: New, JoinIn or
/// JoinMt.
fn declares(event: u8) -> bool {
    matches!(event, 0 | 1 | 3)
}

/// The streams an MSRP MSDU declares a Listener Ready or Ready Failed
/// for.
pub fn listener_ready(msdu: &Msdu) -> Vec<u64> {
    if msdu.ethertype != ETHERTYPE_MSRP {
        return Vec::new();
    }
    let mut found = Vec::new();
    for message in mrp_messages(ETHERTYPE_MSRP, &msdu.payload) {
        if message.attribute_type != LISTENER {
            continue;
        }
        for vector in &message.vectors {
            let Some(first) = vector.first_value.get(..8) else {
                continue;
            };
            let mut stream = [0; 8];
            stream.copy_from_slice(first);
            let stream = u64::from_be_bytes(stream);
            for index in 0..usize::from(vector.number_of_values) {
                let ready = vector
                    .four_packed_event(index)
                    .is_some_and(|event| event >= 2);
                if ready && vector.attribute_event(index).is_some_and(declares) {
                    found.push(stream.wrapping_add(index as u64));
                }
            }
        }
    }
    found
}

/// One message of an MRPDU: an attribute type and its vectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrpMessage<'a> {
    pub attribute_type: u8,
    pub attribute_length: u8,
    pub vectors: Vec<MrpVector<'a>>,
}

/// The messages of an MRPDU of `ethertype` (MSRP, MVRP or MMRP), as far as
/// they are whole.
pub fn mrp_messages(ethertype: u16, payload: &[u8]) -> Vec<MrpMessage<'_>> {
    let msrp = ethertype == ETHERTYPE_MSRP;
    let mut messages = Vec::new();
    // The ProtocolVersion comes first.
    let mut at = 1;
    while let Some(head) = payload.get(at..at + 2) {
        if head == [0, 0] {
            break;
        }
        let (attribute_type, attribute_length) = (head[0], head[1]);
        at += 2;
        let mut end = payload.len();
        if msrp {
            let Some(list) = payload.get(at..at + 2) else {
                break;
            };
            end = end.min(at + 2 + usize::from(u16::from_be_bytes([list[0], list[1]])));
            at += 2;
        }
        let mut vectors = Vec::new();
        while at + 2 <= end {
            let header = u16::from_be_bytes([payload[at], payload[at + 1]]);
            at += 2;
            if header == 0 {
                break;
            }
            let number_of_values = header & 0x1fff;
            let values = usize::from(number_of_values);
            let first_end = at + usize::from(attribute_length);
            let events_end = first_end + values.div_ceil(3);
            let four_packed_end = if msrp && attribute_type == LISTENER {
                events_end + values.div_ceil(4)
            } else {
                events_end
            };
            let (Some(first_value), Some(events), Some(four_packed)) = (
                payload.get(at..first_end),
                payload.get(first_end..events_end),
                payload.get(events_end..four_packed_end),
            ) else {
                return messages;
            };
            vectors.push(MrpVector {
                leave_all: header >> 13 == 1,
                number_of_values,
                first_value,
                events,
                four_packed,
            });
            at = four_packed_end;
        }
        messages.push(MrpMessage {
            attribute_type,
            attribute_length,
            vectors,
        });
        if msrp {
            at = end;
        }
    }
    messages
}

/// A Talker Advertise or Talker Failed value of an MSRP MSDU.
struct TalkerValue {
    advertise: TalkerAdvertise,
    /// A Talker Failed's FailureCode; none for a Talker Advertise.
    failure: Option<u8>,
    /// The attribute event.
    event: Option<u8>,
}

/// Each Talker Advertise and Talker Failed value an MSRP MSDU carries.
fn talker_values(msdu: &Msdu) -> Vec<TalkerValue> {
    if msdu.ethertype != ETHERTYPE_MSRP {
        return Vec::new();
    }
    let mut found = Vec::new();
    for message in mrp_messages(ETHERTYPE_MSRP, &msdu.payload) {
        if !matches!(message.attribute_type, TALKER_ADVERTISE | TALKER_FAILED) {
            continue;
        }
        for vector in &message.vectors {
            let Some(value) = vector.first_value.get(..TALKER_ADVERTISE_LENGTH) else {
                continue;
            };
            let failure = if message.attribute_type == TALKER_FAILED {
                vector.first_value.get(TALKER_FAILED_LENGTH - 1).copied()
            } else {
                None
            };
            let mut stream = [0; 8];
            stream.copy_from_slice(&value[..8]);
            let mut destination = [0; 8];
            destination[2..].copy_from_slice(&value[8..14]);
            let stream = u64::from_be_bytes(stream);
            let destination = u64::from_be_bytes(destination);
            for index in 0..u64::from(vector.number_of_values) {
                let address = (destination + index).to_be_bytes();
                let mut mac = [0; 6];
                mac.copy_from_slice(&address[2..]);
                found.push(TalkerValue {
                    advertise: TalkerAdvertise {
                        stream_id: stream.wrapping_add(index),
                        destination: MacAddress(mac),
                        vlan: u16::from_be_bytes([value[14], value[15]]) & 0x0fff,
                        priority: value[20] >> 5,
                    },
                    failure,
                    event: vector.attribute_event(index as usize),
                });
            }
        }
    }
    found
}

/// The Talker Advertise and Talker Failed attributes an MSRP MSDU
/// declares, each value of each vector.
pub fn talker_advertises(msdu: &Msdu) -> Vec<TalkerAdvertise> {
    talker_values(msdu)
        .into_iter()
        .map(|value| value.advertise)
        .collect()
}

/// A Talker Advertise or Talker Failed that an MSRP MSDU declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkerDeclaration {
    pub advertise: TalkerAdvertise,
    /// A Talker Failed's FailureCode (IEEE 802.1Q Table 35-6); none for a
    /// Talker Advertise.
    pub failure: Option<u8>,
}

/// The Talker Advertises and Talker Faileds an MSRP MSDU declares with
/// New, JoinIn or JoinMt, each value of each vector.
pub fn talker_declarations(msdu: &Msdu) -> Vec<TalkerDeclaration> {
    talker_values(msdu)
        .into_iter()
        .filter(|value| value.event.is_some_and(declares))
        .map(|value| TalkerDeclaration {
            advertise: value.advertise,
            failure: value.failure,
        })
        .collect()
}

/// The Talker Advertises the DUT declares on the air, with the frames that
/// carried them.
fn advertised_by_dut<'a>(air: &Air<'a>) -> Vec<(&'a AirFrame, TalkerAdvertise)> {
    air.sent_by_dut()
        .flat_map(|item| {
            let frame = item.frame;
            talker_advertises(&item.msdu)
                .into_iter()
                .map(move |advertise| (frame, advertise))
        })
        .collect()
}

/// WL-15.1: a station talker sends its stream frames to the BSSID carrier
/// or to a station of the BSS, and advertises a multicast or locally
/// administered destination.
pub fn carrier_destination(air: &Air) -> Outcome {
    let (Some(station), Some(bssid)) = (air.station, air.bssid) else {
        return Outcome::inconclusive("the DUT's address is not known", Vec::new());
    };
    let carrier_address = carrier(bssid);
    let advertises = advertised_by_dut(air);
    if let Some((frame, advertise)) = advertises
        .iter()
        .find(|(_, advertise)| !is_group(advertise.destination) && !is_local(advertise.destination))
    {
        return Outcome::fail(
            format!(
                "the station advertises stream {} to {}, a universally administered individual \
                 address, not a multicast or locally administered one",
                stream_name(advertise.stream_id),
                advertise.destination
            ),
            vec![seen(frame, "the Talker Advertise")],
        );
    }
    let sent = streams(air.sent_by_dut());
    let mut plain = Vec::new();
    let mut elsewhere = Vec::new();
    let mut grouped = Vec::new();
    let mut good = 0;
    for (item, id) in &sent {
        let destination = item.msdu.destination;
        if destination == carrier_address
            || (destination != station && air.stations.contains(&destination))
        {
            good += 1;
        } else if destination == bssid {
            plain.push((*item, *id));
        } else if is_group(destination) {
            grouped.push((*item, *id));
        } else {
            elsewhere.push((*item, *id));
        }
    }
    if let Some((item, id)) = plain.first() {
        return Outcome::fail(
            format!(
                "{} of {} stream frames go to the plain BSSID {bssid}, not the carrier \
                 {carrier_address} (stream {})",
                plain.len(),
                sent.len(),
                stream_name(*id)
            ),
            vec![seen(item.frame, format!("a stream frame to {bssid}"))],
        );
    }
    if let Some((item, id)) = elsewhere.first() {
        return Outcome::fail(
            format!(
                "{} of {} stream frames go to {}, neither the carrier {carrier_address} nor a \
                 station of the BSS (stream {})",
                elsewhere.len(),
                sent.len(),
                item.msdu.destination,
                stream_name(*id)
            ),
            vec![seen(
                item.frame,
                format!("a stream frame to {}", item.msdu.destination),
            )],
        );
    }
    if let Some((item, _)) = grouped.first() {
        return warn(
            format!(
                "{} of {} stream frames are group addressed, a last-resort fallback (streams {})",
                grouped.len(),
                sent.len(),
                stream_list(grouped.iter().map(|(_, id)| *id))
            ),
            vec![seen(
                item.frame,
                format!("a stream frame to {}", item.msdu.destination),
            )],
        );
    }
    let Some((first, _)) = sent.first() else {
        if let Some((frame, advertise)) = advertises.first() {
            return Outcome::inconclusive(
                format!(
                    "the station advertises {} but sends no stream frame in the capture",
                    advertise.destination
                ),
                vec![seen(frame, "the Talker Advertise")],
            );
        }
        return air.nothing_seen("stream frame or Talker Advertise from the station");
    };
    let advertise_note = if advertises.is_empty() {
        String::new()
    } else {
        format!(
            ", and its {} name multicast or locally administered destinations",
            plural(advertises.len(), "Talker Advertise", "Talker Advertises")
        )
    };
    Outcome::pass(
        format!(
            "all {good} stream frames go to the carrier {carrier_address} or to a station of the \
             BSS{advertise_note}"
        ),
        vec![seen(
            first.frame,
            format!("a stream frame to {}", first.msdu.destination),
        )],
    )
}

/// WL-16.1: the BSSID is universally administered.
pub fn universal_bssid(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return Outcome::inconclusive("the DUT's BSSID is not known", Vec::new());
    };
    let Some(frame) = air
        .frames()
        .iter()
        .find(|frame| frame.bssid() == Some(bssid))
    else {
        return Outcome::inconclusive(format!("the capture holds no frame of {bssid}"), Vec::new());
    };
    let evidence = vec![seen(frame, format!("BSSID {bssid}"))];
    if is_local(bssid) {
        return Outcome::inconclusive(
            format!(
                "the BSSID {bssid} is locally administered, which is allowed only if the access \
                 point treats stream frames sent to it as carrier frames: that does not show on \
                 the air"
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!("the BSSID {bssid} is universally administered"),
        evidence,
    )
}

/// WL-26.1: the access point sends stream frames to stations at UP 5.
pub fn downlink_priority(air: &Air) -> Outcome {
    let downlink = streams(air.msdus.iter().filter(|item| item.downlink));
    let Some((first, _)) = downlink.first() else {
        return air.nothing_seen("stream frame from the access point");
    };
    let mut others: BTreeMap<Option<u8>, (usize, &AirFrame)> = BTreeMap::new();
    for (item, _) in &downlink {
        let tid = item.frame.header.tid;
        if tid != Some(DOWNLINK_PRIORITY) {
            others.entry(tid).or_insert((0, item.frame)).0 += 1;
        }
    }
    if others.is_empty() {
        return Outcome::pass(
            format!(
                "all {} stream frames to stations are at UP 5",
                downlink.len()
            ),
            vec![seen(first.frame, "a stream frame at UP 5")],
        );
    }
    let count: usize = others.values().map(|(count, _)| count).sum();
    let evidence = others
        .iter()
        .map(|(tid, (count, frame))| {
            let priority = match tid {
                Some(tid) => format!("UP {tid}"),
                None => "no QoS".to_owned(),
            };
            seen(frame, format!("{count} stream frames at {priority}"))
        })
        .collect();
    warn(
        format!(
            "{count} of {} stream frames to stations are not at UP 5, which the profile \
             recommends",
            downlink.len()
        ),
        evidence,
    )
}

/// WL-27.1: the station sends its stream frames at the UP of their PCP.
pub fn uplink_priority(air: &Air) -> Outcome {
    let advertised: BTreeMap<u64, u8> = advertised_by_dut(air)
        .into_iter()
        .map(|(_, advertise)| (advertise.stream_id, advertise.priority))
        .collect();
    let sent = streams(air.sent_by_dut());
    let Some((first, _)) = sent.first() else {
        return air.nothing_seen("stream frame sent by the station");
    };
    let mut matched = 0;
    let mut unknown = 0;
    let mut wrong: Vec<(&AirFrame, u8, u8)> = Vec::new();
    for (item, id) in &sent {
        let expected = item
            .msdu
            .vlan
            .map(|tag| tag.pcp)
            .or_else(|| advertised.get(id).copied());
        let Some(expected) = expected else {
            unknown += 1;
            continue;
        };
        let priority = item.frame.header.tid.unwrap_or(0);
        if priority == expected {
            matched += 1;
        } else {
            wrong.push((item.frame, priority, expected));
        }
    }
    if let Some((frame, priority, expected)) = wrong.first() {
        return Outcome::fail(
            format!(
                "{} of {} stream frames go at a UP other than their PCP: UP {priority} for PCP \
                 {expected}",
                wrong.len(),
                sent.len()
            ),
            vec![seen(
                frame,
                format!("a stream frame at UP {priority}, PCP {expected}"),
            )],
        );
    }
    if matched == 0 {
        return Outcome::inconclusive(
            format!(
                "{unknown} stream frames carry no 802.1Q tag and the capture holds no Talker \
                 Advertise of their streams, so their PCP is not known"
            ),
            Vec::new(),
        );
    }
    let unknown_note = if unknown > 0 {
        format!("; {unknown} more have no known PCP")
    } else {
        String::new()
    };
    Outcome::pass(
        format!("{matched} stream frames go at the UP of their PCP{unknown_note}"),
        vec![seen(first.frame, "a stream frame at its PCP")],
    )
}

/// WL-11.1: the station never sets the Power Management bit while it
/// ranges or streams.
pub fn active_mode(air: &Air) -> Outcome {
    let Some(station) = air.station else {
        return Outcome::inconclusive("the DUT's address is not known", Vec::new());
    };
    let mut activity: Vec<Nanos> = Vec::new();
    for frame in air.frames() {
        let Some(action) = frame.action() else {
            continue;
        };
        // FTM Request, FTM, or Timing Measurement.
        let ranging = matches!(action.get(..2), Some([4, 32 | 33] | [11, 1]));
        if ranging && (frame.transmitter() == Some(station) || frame.receiver() == station) {
            activity.push(frame.time);
        }
    }
    for item in &air.msdus {
        if stream_id(&item.msdu).is_some() && item.station() == Some(station) {
            activity.push(item.frame.time);
        }
    }
    let (Some(start), Some(end)) = (
        activity.iter().copied().min(),
        activity.iter().copied().max(),
    ) else {
        return Outcome::inconclusive(
            "the station neither ranges nor streams in the capture",
            Vec::new(),
        );
    };
    let sent: Vec<&AirFrame> = air
        .frames()
        .iter()
        .filter(|frame| {
            frame.transmitter() == Some(station)
                && matches!(
                    frame.header.frame_type,
                    FrameType::Data | FrameType::Management
                )
                && frame.time >= start
                && frame.time <= end
        })
        .collect();
    let sleeping: Vec<&AirFrame> = sent
        .iter()
        .copied()
        .filter(|frame| frame.header.power_management)
        .collect();
    let others = "the rest of WL-11, a new BSSID or a TSF going backward taken as a new time \
                  source and no media until locked, does not show on the air";
    if let Some(first) = sleeping.first() {
        return Outcome::fail(
            format!(
                "the station sets the Power Management bit in {} of its {} frames while it ranges \
                 or streams; {others}",
                sleeping.len(),
                sent.len()
            ),
            vec![seen(first, "Power Management set")],
        );
    }
    let Some(first) = sent.first() else {
        return Outcome::inconclusive(
            "the station sends no frame while it ranges or streams",
            Vec::new(),
        );
    };
    Outcome::pass(
        format!(
            "the station keeps the Power Management bit clear in all {} of its frames over \
             {:.1} s of ranging or streaming; {others}",
            sent.len(),
            (end - start) as f64 / SECOND as f64
        ),
        vec![seen(first, "Power Management clear")],
    )
}

/// An ACMP message in an MSDU of the BSS.
struct AcmpSeen<'b, 'a> {
    item: &'b AirMsdu<'a>,
    acmp: Acmpdu,
}

fn acmp_messages<'b, 'a: 'b>(
    items: impl Iterator<Item = &'b AirMsdu<'a>>,
) -> Vec<AcmpSeen<'b, 'a>> {
    items
        .filter(|item| {
            item.msdu.ethertype == ETHERTYPE_AVTP
                && item.msdu.payload.first() == Some(&SUBTYPE_ACMP)
        })
        .filter_map(|item| {
            Some(AcmpSeen {
                item,
                acmp: Acmpdu::decode(&item.msdu.payload).ok()?,
            })
        })
        .collect()
}

/// The entity an ACMP message is for (§3.5): its talker, its listener or
/// its controller.
fn target_entity(acmp: &Acmpdu) -> u64 {
    match acmp.message_type {
        AcmpMessageType::CONNECT_TX_COMMAND
        | AcmpMessageType::DISCONNECT_TX_COMMAND
        | AcmpMessageType::GET_TX_STATE_COMMAND
        | AcmpMessageType::GET_TX_CONNECTION_COMMAND => acmp.talker_entity_id.0,
        AcmpMessageType::CONNECT_RX_COMMAND
        | AcmpMessageType::DISCONNECT_RX_COMMAND
        | AcmpMessageType::GET_RX_STATE_COMMAND
        | AcmpMessageType::CONNECT_TX_RESPONSE
        | AcmpMessageType::DISCONNECT_TX_RESPONSE => acmp.listener_entity_id.0,
        _ => acmp.controller_entity_id.0,
    }
}

/// Whether two ACMP messages are the same message.
fn same_acmp(one: &Acmpdu, other: &Acmpdu) -> bool {
    one.message_type == other.message_type
        && one.controller_entity_id == other.controller_entity_id
        && one.sequence_id == other.sequence_id
        && one.talker_entity_id == other.talker_entity_id
        && one.listener_entity_id == other.listener_entity_id
}

fn acmp_note(acmp: &Acmpdu) -> String {
    format!(
        "{:?} sequence_id {} from controller {}",
        acmp.message_type, acmp.sequence_id, acmp.controller_entity_id
    )
}

/// WL-21.1: each ACMP frame the access point sends group addressed toward
/// an entity on a station also goes to that station individually
/// addressed.
pub fn acmp_copies(air: &Air) -> Outcome {
    let mut entities: BTreeMap<u64, MacAddress> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        if item.msdu.ethertype != ETHERTYPE_AVTP || item.msdu.payload.first() != Some(&SUBTYPE_ADP)
        {
            continue;
        }
        if let (Ok(adp), Some(station)) = (Adpdu::decode(&item.msdu.payload), item.station())
            && adp.message_type == AdpMessageType::ENTITY_AVAILABLE
        {
            entities.insert(adp.entity_id.0, station);
        }
    }
    if entities.is_empty() {
        return air.nothing_seen("ADP advertisement from a station");
    }
    let downlink = acmp_messages(air.msdus.iter().filter(|item| item.downlink));
    let mut checked = 0;
    let mut evidence = Vec::new();
    let mut missing: Vec<(&AcmpSeen, MacAddress)> = Vec::new();
    for message in &downlink {
        if !is_group(message.item.frame.receiver()) {
            continue;
        }
        let Some(station) = entities.get(&target_entity(&message.acmp)) else {
            continue;
        };
        checked += 1;
        let copy = downlink.iter().find(|other| {
            other.item.frame.receiver() == *station
                && same_acmp(&other.acmp, &message.acmp)
                && (other.item.frame.time - message.item.frame.time).abs() <= COPY_WITHIN
        });
        match copy {
            Some(copy) => push_evidence(
                &mut evidence,
                seen(
                    copy.item.frame,
                    format!("{} copied to {station}", acmp_note(&copy.acmp)),
                ),
            ),
            None => missing.push((message, *station)),
        }
    }
    if let Some((first, station)) = missing.first() {
        return Outcome::fail(
            format!(
                "{} of {checked} group addressed ACMP frames toward entities on stations have no \
                 individually addressed copy within 100 ms",
                missing.len()
            ),
            vec![seen(
                first.item.frame,
                format!("{}, with no copy to {station}", acmp_note(&first.acmp)),
            )],
        );
    }
    if checked == 0 {
        return Outcome::inconclusive(
            format!(
                "{} on stations, but no ACMP frame went toward one: connect a stream to or from \
                 a station during the capture",
                plural(entities.len(), "entity runs", "entities run")
            ),
            Vec::new(),
        );
    }
    Outcome::pass(
        format!(
            "all {checked} group addressed ACMP frames toward entities on stations were also \
             sent to the station individually addressed"
        ),
        evidence,
    )
}

/// WL-22.1: an ACMP command the station received twice is answered once.
pub fn answered_once(air: &Air) -> Outcome {
    let Some(station) = air.station else {
        return Outcome::inconclusive("the DUT's address is not known", Vec::new());
    };
    let received: Vec<AcmpSeen> = acmp_messages(air.msdus.iter().filter(|item| {
        item.downlink && (item.frame.receiver() == station || is_group(item.frame.receiver()))
    }))
    .into_iter()
    .filter(|message| message.acmp.message_type.is_command())
    .collect();
    let answers = acmp_messages(air.sent_by_dut());
    let mut once = 0;
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut handled: Vec<usize> = Vec::new();
    for (index, command) in received.iter().enumerate() {
        if handled.contains(&index) {
            continue;
        }
        let start = command.item.frame.time;
        let copies: Vec<usize> = (index..received.len())
            .filter(|other| {
                same_acmp(&received[*other].acmp, &command.acmp)
                    && received[*other].item.frame.time - start <= COPY_WITHIN
            })
            .collect();
        handled.extend(&copies);
        let individually = copies
            .iter()
            .any(|other| received[*other].item.frame.receiver() == station);
        if copies.len() < 2 || !individually {
            continue;
        }
        let response = command.acmp.message_type.response();
        let replies: Vec<&AcmpSeen> = answers
            .iter()
            .filter(|answer| {
                answer.acmp.message_type == response
                    && answer.acmp.controller_entity_id == command.acmp.controller_entity_id
                    && answer.acmp.sequence_id == command.acmp.sequence_id
                    && answer.item.frame.time >= start
                    && answer.item.frame.time - start <= ANSWER_WINDOW
            })
            .collect();
        match replies.as_slice() {
            [] => {}
            [reply] => {
                once += 1;
                push_evidence(
                    &mut evidence,
                    seen(
                        reply.item.frame,
                        format!("one answer to {}, received twice", acmp_note(&command.acmp)),
                    ),
                );
            }
            several => {
                return Outcome::fail(
                    format!(
                        "the station answered {}, which it received twice, {} times",
                        acmp_note(&command.acmp),
                        several.len()
                    ),
                    several
                        .iter()
                        .take(3)
                        .map(|reply| seen(reply.item.frame, "an answer"))
                        .collect(),
                );
            }
        }
    }
    if once == 0 {
        return Outcome::inconclusive(
            "no ACMP command reached the station twice and was answered: connect a stream to or \
             from the station during the capture, through an access point that sends ACMP \
             copies",
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "the station answered each of {} it received twice only once",
            plural(once, "ACMP command", "ACMP commands")
        ),
        evidence,
    )
}

/// WL-23.1: the station listener sets CLASS_B in its CONNECT_TX commands.
pub fn class_b_requested(air: &Air) -> Outcome {
    let commands: Vec<AcmpSeen> = acmp_messages(air.sent_by_dut())
        .into_iter()
        .filter(|message| message.acmp.message_type == AcmpMessageType::CONNECT_TX_COMMAND)
        .collect();
    let Some(first) = commands.first() else {
        return air.nothing_seen("CONNECT_TX command from the station");
    };
    let without: Vec<&AcmpSeen> = commands
        .iter()
        .filter(|message| !message.acmp.flags.contains(AcmpFlags::CLASS_B))
        .collect();
    if let Some(clear) = without.first() {
        return Outcome::fail(
            format!(
                "{} of {} CONNECT_TX commands from the station leave CLASS_B clear",
                without.len(),
                commands.len()
            ),
            vec![seen(
                clear.item.frame,
                format!("{} without CLASS_B", acmp_note(&clear.acmp)),
            )],
        );
    }
    Outcome::pass(
        format!(
            "all {} set CLASS_B",
            plural(commands.len(), "CONNECT_TX command", "CONNECT_TX commands")
        ),
        vec![seen(
            first.item.frame,
            format!("{} with CLASS_B", acmp_note(&first.acmp)),
        )],
    )
}

/// WL-25.1: one stream AVTPDU per MSDU.
pub fn one_frame_per_msdu(air: &Air) -> Outcome {
    let sent = streams(air.sent_by_dut());
    let Some((first, _)) = sent.first() else {
        return air.nothing_seen("stream frame sent by the DUT");
    };
    let several: Vec<&(&AirMsdu, u64)> = sent
        .iter()
        .filter(|(item, _)| avtpdu_count(&item.msdu.payload) > 1)
        .collect();
    if let Some((item, id)) = several.first() {
        return Outcome::inconclusive(
            format!(
                "{} of {} MSDUs carry several AVTPDUs (stream {}): another encapsulation, allowed \
                 only toward a peer that indicated support for it",
                several.len(),
                sent.len(),
                stream_name(*id)
            ),
            vec![seen(
                item.frame,
                format!("{} AVTPDUs in one MSDU", avtpdu_count(&item.msdu.payload)),
            )],
        );
    }
    let aggregated = sent
        .iter()
        .filter(|(item, _)| item.frame.header.amsdu)
        .count();
    let aggregated_note = if aggregated > 0 {
        format!(", {aggregated} of them in A-MSDUs")
    } else {
        String::new()
    };
    Outcome::pass(
        format!(
            "each of {} carries one AVTPDU{aggregated_note}",
            plural(sent.len(), "stream MSDU", "stream MSDUs")
        ),
        vec![seen(first.frame, "one AVTPDU")],
    )
}

fn is_mrp(ethertype: u16) -> bool {
    matches!(ethertype, ETHERTYPE_MSRP | ETHERTYPE_MVRP | ETHERTYPE_MMRP)
}

/// The attribute types an MRPDU sends LeaveAll for.
fn leave_alls(msdu: &Msdu) -> Vec<u8> {
    mrp_messages(msdu.ethertype, &msdu.payload)
        .into_iter()
        .filter(|message| message.vectors.iter().any(|vector| vector.leave_all))
        .map(|message| message.attribute_type)
        .collect()
}

/// WL-20.1: with the longer leavealltimer, the access point's LeaveAll
/// messages on the wireless port come 30 s to 90 s apart.
pub fn long_leaveall(air: &Air) -> Outcome {
    // Each LeaveAll the access point sent, by protocol, attribute type and
    // receiver; and when stations sent one, which restarts its timer.
    let mut sent: BTreeMap<(u16, u8, MacAddress), Vec<&AirFrame>> = BTreeMap::new();
    let mut heard: BTreeMap<(u16, u8), Vec<Nanos>> = BTreeMap::new();
    for item in &air.msdus {
        if !is_mrp(item.msdu.ethertype) {
            continue;
        }
        for attribute_type in leave_alls(&item.msdu) {
            if item.downlink {
                let frames = sent
                    .entry((item.msdu.ethertype, attribute_type, item.frame.receiver()))
                    .or_default();
                if frames
                    .last()
                    .is_none_or(|last| last.number != item.frame.number)
                {
                    frames.push(item.frame);
                }
            } else {
                heard
                    .entry((item.msdu.ethertype, attribute_type))
                    .or_default()
                    .push(item.frame.time);
            }
        }
    }
    if sent.is_empty() {
        return air.nothing_seen("MRP LeaveAll from the access point");
    }
    let mut intervals = 0;
    let mut evidence = Vec::new();
    for ((ethertype, attribute_type, receiver), frames) in &sent {
        for pair in frames.windows(2) {
            let (earlier, later) = (pair[0], pair[1]);
            let apart = later.time - earlier.time;
            let seconds = apart as f64 / SECOND as f64;
            intervals += 1;
            let restarted = heard
                .get(&(*ethertype, *attribute_type))
                .is_some_and(|times| {
                    times
                        .iter()
                        .any(|time| *time > earlier.time && *time < later.time)
                });
            if apart < LEAVE_ALL_LEAST || (apart > LEAVE_ALL_MOST && !restarted) {
                return Outcome::fail(
                    format!(
                        "the access point's LeaveAll (ethertype 0x{ethertype:04x}, attribute type \
                         {attribute_type}, to {receiver}) came {seconds:.1} s apart, outside the \
                         30 s to 90 s that a leavealltimer of 30 s to 60 s gives"
                    ),
                    vec![
                        seen(earlier, "a LeaveAll"),
                        seen(later, "the next LeaveAll"),
                    ],
                );
            }
            push_evidence(
                &mut evidence,
                seen(later, format!("LeaveAll {seconds:.1} s after the last")),
            );
        }
    }
    if intervals == 0 {
        return Outcome::inconclusive(
            "the access point sent at most one LeaveAll of each kind: capture at least 3 minutes \
             with a station associated",
            Vec::new(),
        );
    }
    Outcome::pass(
        format!(
            "{} between the access point's LeaveAll messages are all within 30 s to 90 s",
            plural(intervals, "interval", "intervals")
        ),
        evidence,
    )
}

/// WL-47.1: a station talker sends a unicast copy of its stream, addressed
/// to the listener station, to each other station of its BSS that
/// declares Listener Ready for it.
pub fn bss_listener_copies(air: &Air) -> Outcome {
    let Some(station) = air.station else {
        return Outcome::inconclusive("the DUT's address is not known", Vec::new());
    };
    let sent = streams(air.sent_by_dut());
    let mut own: BTreeSet<u64> = sent.iter().map(|(_, id)| *id).collect();
    own.extend(
        advertised_by_dut(air)
            .into_iter()
            .map(|(_, advertise)| advertise.stream_id),
    );
    if own.is_empty() {
        return air.nothing_seen("stream frame or Talker Advertise from the station");
    }
    let mut ready: BTreeMap<(MacAddress, u64), &AirFrame> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        let Some(listener) = item.frame.transmitter() else {
            continue;
        };
        if listener == station {
            continue;
        }
        for id in listener_ready(&item.msdu) {
            if own.contains(&id) {
                ready.entry((listener, id)).or_insert(item.frame);
            }
        }
    }
    if ready.is_empty() {
        return Outcome::inconclusive(
            format!(
                "no other station of the BSS declared Listener Ready for the station's {}: make \
                 another station of the BSS a listener of it",
                plural(own.len(), "stream", "streams")
            ),
            Vec::new(),
        );
    }
    let mut evidence = Vec::new();
    let mut served = 0;
    for ((listener, id), declared) in &ready {
        let after: Vec<&(&AirMsdu, u64)> = sent
            .iter()
            .filter(|(item, stream)| *stream == *id && item.frame.time >= declared.time)
            .collect();
        if let Some((copy, _)) = after
            .iter()
            .find(|(item, _)| item.msdu.destination == *listener)
        {
            served += 1;
            push_evidence(
                &mut evidence,
                seen(
                    declared,
                    format!(
                        "{listener} declares Listener Ready for stream {}",
                        stream_name(*id)
                    ),
                ),
            );
            push_evidence(
                &mut evidence,
                seen(
                    copy.frame,
                    format!("stream {} to {listener}", stream_name(*id)),
                ),
            );
            continue;
        }
        let late: Vec<&&(&AirMsdu, u64)> = after
            .iter()
            .filter(|(item, _)| item.frame.time > declared.time + MAPPING_GRACE)
            .collect();
        if let Some((frame, _)) = late.first() {
            return Outcome::fail(
                format!(
                    "{listener}, a station of the same BSS, declared Listener Ready for stream {}, \
                     and the station sent {} of it after, none to {listener}: it sends a unicast \
                     copy to each listener station of its BSS (§3.3)",
                    stream_name(*id),
                    plural(late.len(), "frame", "frames")
                ),
                vec![
                    seen(declared, format!("{listener} declares Listener Ready")),
                    seen(
                        frame.frame,
                        format!("the stream to {}", frame.msdu.destination),
                    ),
                ],
            );
        }
    }
    if served == 0 {
        return Outcome::inconclusive(
            "the station sent no stream frame after another station of its BSS declared \
             Listener Ready for it",
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "the station sent a unicast copy to each of {} of its BSS that declared Listener Ready",
            plural(served, "listener station", "listener stations")
        ),
        evidence,
    )
}

#[cfg(test)]
mod tests {
    use atdecc::{EntityId, StreamId};
    use gptp::message::{
        Announce, ClockIdentity, Flags, GptpCapable, Header, PortIdentity, Timestamp,
    };

    use super::*;
    use crate::pics::{Pics, Role, WirelessMode};
    use crate::verdict::Verdict;
    use crate::wireless_air::testing::*;
    use crate::wireless_capture::build::{self, Data, Direction};

    /// The entity the station runs, and one on the wired side.
    const STATION_ENTITY: u64 = 0xfc01_2cff_fefd_8000;
    const WIRED_ENTITY: u64 = 0x001b_21ff_fe00_0007;
    const CONTROLLER_ENTITY: u64 = 0x9c6b_00ff_fe30_9a2b;
    const STREAM: u64 = 0xfc01_2cfd_8000_0001;
    const MAAP: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x34]);
    const ACMP_GROUP: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x01, 0x00, 0x00]);
    const GPTP_GROUP: MacAddress = MacAddress([0x01, 0x80, 0xc2, 0x00, 0x00, 0x0e]);

    /// An access point's PICS naming its BSSID.
    fn ap() -> Pics {
        let mut pics = access_point(WirelessMode::ModeAFtm);
        pics.wireless.mac = BSSID.to_string();
        pics
    }

    /// A station listener's PICS.
    fn sta() -> Pics {
        let mut pics = station(WirelessMode::ModeAFtm);
        pics.roles.insert(Role::Listener);
        pics
    }

    /// A downlink frame to `receiver`, a station or a group, from
    /// `source`, at UP `tid`.
    fn downlink(
        receiver: MacAddress,
        source: MacAddress,
        tid: u8,
        ethertype: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Downlink,
            bssid: BSSID,
            station: receiver,
            other: source,
            tid,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ethertype, None, payload)
    }

    /// An uplink frame from the station to `destination`.
    fn uplink(
        destination: MacAddress,
        tid: u8,
        vlan: Option<(u8, u16)>,
        ethertype: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Uplink,
            bssid: BSSID,
            station: STATION,
            other: destination,
            tid,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ethertype, vlan, payload)
    }

    /// An AAF AVTPDU of the stream: 12 samples of 2 channels.
    fn aaf() -> Vec<u8> {
        let mut octets = vec![0x02, 0x81, 7, 0];
        octets.extend_from_slice(&STREAM.to_be_bytes());
        octets.extend_from_slice(&[0; 8]);
        octets.extend_from_slice(&96u16.to_be_bytes());
        octets.extend_from_slice(&[0, 0]);
        octets.extend_from_slice(&[0x11; 96]);
        octets
    }

    fn gptp_header() -> Header {
        Header {
            major_sdo_id: 1,
            minor_version: 0,
            version: 2,
            domain: 0,
            minor_sdo_id: 0,
            flags: Flags(0),
            correction: 0,
            type_specific: 0,
            source: PortIdentity {
                clock: ClockIdentity(0x30ed_a0ff_fe11_2233),
                port: 1,
            },
            sequence_id: 1,
            control: 5,
            log_interval: 0,
        }
    }

    fn announce() -> Vec<u8> {
        let message = Message {
            header: gptp_header(),
            body: Body::Announce(Announce {
                origin: Timestamp::default(),
                current_utc_offset: 37,
                reserved: 0,
                priority1: 246,
                clock_class: 248,
                clock_accuracy: 0xfe,
                offset_scaled_log_variance: 0x4100,
                priority2: 248,
                grandmaster: ClockIdentity(1),
                steps_removed: 1,
                time_source: 0xa0,
            }),
            tlvs: &[],
        };
        let mut octets = vec![0; message.encoded_len()];
        message.encode(&mut octets).unwrap();
        octets
    }

    fn signaling() -> Vec<u8> {
        let mut tlvs = [0u8; 16];
        let length = Tlv::GptpCapable(GptpCapable {
            tlv_type: 0x8000,
            log_interval: 3,
            flags: 0,
        })
        .encode(&mut tlvs)
        .unwrap();
        let message = Message {
            header: gptp_header(),
            body: Body::Signaling {
                target: PortIdentity {
                    clock: ClockIdentity(u64::MAX),
                    port: u16::MAX,
                },
            },
            tlvs: &tlvs[..length],
        };
        let mut octets = vec![0; message.encoded_len()];
        message.encode(&mut octets).unwrap();
        octets
    }

    /// An ACMP message with the station's entity as talker.
    fn acmp(message_type: AcmpMessageType, sequence_id: u16, flags: AcmpFlags) -> Vec<u8> {
        let mut message = Acmpdu::command(
            message_type,
            EntityId(CONTROLLER_ENTITY),
            (EntityId(STATION_ENTITY), 0),
            (EntityId(WIRED_ENTITY), 0),
            sequence_id,
        );
        message.flags = flags;
        message.stream_id = StreamId(STREAM);
        let mut octets = vec![0; message.encoded_len()];
        message.encode(&mut octets).unwrap();
        octets
    }

    fn adp(entity: u64) -> Vec<u8> {
        Adpdu {
            message_type: AdpMessageType::ENTITY_AVAILABLE,
            valid_time: 31,
            entity_id: EntityId(entity),
            ..Adpdu::default()
        }
        .to_bytes()
        .unwrap()
        .to_vec()
    }

    /// An MSRPDU with one Talker Advertise and, when asked, a LeaveAll.
    fn talker_advertise(destination: MacAddress, priority: u8, leave_all: bool) -> Vec<u8> {
        let mut value = STREAM.to_be_bytes().to_vec();
        value.extend_from_slice(&destination.0);
        value.extend_from_slice(&2u16.to_be_bytes());
        value.extend_from_slice(&224u16.to_be_bytes());
        value.extend_from_slice(&1u16.to_be_bytes());
        value.push(priority << 5);
        value.extend_from_slice(&[0, 0, 0x7a, 0x12]);
        let header: u16 = if leave_all { 0x2001 } else { 0x0001 };
        let mut vectors = header.to_be_bytes().to_vec();
        vectors.extend_from_slice(&value);
        vectors.push(36);
        vectors.extend_from_slice(&[0, 0]);
        let mut octets = vec![0, TALKER_ADVERTISE, TALKER_ADVERTISE_LENGTH as u8];
        octets.extend_from_slice(&(vectors.len() as u16).to_be_bytes());
        octets.extend_from_slice(&vectors);
        octets.extend_from_slice(&[0, 0]);
        octets
    }

    /// An MSRPDU in which the station declares Listener Ready (JoinIn)
    /// for the stream.
    fn listener_ready_pdu() -> Vec<u8> {
        let mut vectors = 1u16.to_be_bytes().to_vec();
        vectors.extend_from_slice(&STREAM.to_be_bytes());
        vectors.push(36);
        vectors.push(2 << 6);
        vectors.extend_from_slice(&[0, 0]);
        let mut octets = vec![0, LISTENER, 8];
        octets.extend_from_slice(&(vectors.len() as u16).to_be_bytes());
        octets.extend_from_slice(&vectors);
        octets.extend_from_slice(&[0, 0]);
        octets
    }

    /// The BSS's beacon, and the station's data at the start and at
    /// `until`.
    fn bss(until: Nanos) -> Builder {
        let mut capture = Builder::default();
        capture.add(0, build::beacon(BSSID, 0, 1, &[]));
        capture.add(0, uplink(WIRED, 0, None, 0x0800, &[0x45]));
        capture.add(until, uplink(WIRED, 0, None, 0x0800, &[0x45]));
        capture
    }

    fn verdicts(capture: &Builder, pics: &Pics) -> BTreeMap<&'static str, (Verdict, String)> {
        capture
            .analyze(pics)
            .into_iter()
            .map(|check| (check.id, (check.outcome.verdict, check.outcome.summary)))
            .collect()
    }

    fn assert_passes(capture: &Builder, pics: &Pics, ids: &[&str]) {
        let verdicts = verdicts(capture, pics);
        for id in ids {
            let (verdict, summary) = &verdicts[id];
            assert_eq!(*verdict, Verdict::Pass, "{id}: {summary}");
        }
    }

    #[test]
    fn reads_talker_advertises_and_leave_all() {
        let msdu = Msdu {
            destination: GPTP_GROUP,
            source: STATION,
            ethertype: ETHERTYPE_MSRP,
            vlan: None,
            payload: talker_advertise(MAAP, 3, true),
        };
        let advertises = talker_advertises(&msdu);
        assert_eq!(advertises.len(), 1);
        assert_eq!(advertises[0].stream_id, STREAM);
        assert_eq!(advertises[0].destination, MAAP);
        assert_eq!(advertises[0].priority, 3);
        assert_eq!(advertises[0].vlan, 2);
        assert_eq!(leave_alls(&msdu), [TALKER_ADVERTISE]);
    }

    #[test]
    fn counts_avtpdus() {
        let one = aaf();
        assert_eq!(avtpdu_count(&one), 1);
        let mut padded = one.clone();
        padded.extend_from_slice(&[0; 20]);
        assert_eq!(avtpdu_count(&padded), 1);
        let mut two = one.clone();
        two.extend_from_slice(&one);
        assert_eq!(avtpdu_count(&two), 2);
    }

    #[test]
    fn announce_and_signaling_to_each_station() {
        let mut good = bss(25 * SECOND);
        good.add(
            SECOND,
            downlink(STATION, BSSID, 6, ETHERTYPE_GPTP, &announce()),
        );
        good.add(
            SECOND,
            downlink(STATION, BSSID, 6, ETHERTYPE_GPTP, &signaling()),
        );
        let (verdict, summary) = good.verdict(&ap(), "WL-02.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let mut grouped = bss(25 * SECOND);
        grouped.add(
            SECOND,
            downlink(GPTP_GROUP, BSSID, 6, ETHERTYPE_GPTP, &announce()),
        );
        grouped.add(
            SECOND,
            downlink(STATION, BSSID, 6, ETHERTYPE_GPTP, &signaling()),
        );
        let (verdict, summary) = grouped.verdict(&ap(), "WL-02.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("only group addressed"), "{summary}");
        let mut silent = bss(25 * SECOND);
        silent.add(
            SECOND,
            downlink(STATION, BSSID, 6, ETHERTYPE_GPTP, &announce()),
        );
        let (verdict, summary) = silent.verdict(&ap(), "WL-02.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("Signaling"), "{summary}");
        let mut short = bss(5 * SECOND);
        short.add(
            SECOND,
            downlink(STATION, BSSID, 6, ETHERTYPE_GPTP, &announce()),
        );
        let (verdict, _) = short.verdict(&ap(), "WL-02.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn a_protected_bss_shows_no_data() {
        let mut capture = Builder::default();
        capture.add(0, build::beacon(BSSID, 0, 1, &[]));
        let fields = Data {
            direction: Direction::Downlink,
            bssid: BSSID,
            station: STATION,
            other: WIRED,
            tid: 5,
            power_management: false,
            protected: true,
            sequence: 1,
        };
        capture.add(0, build::data(&fields, ETHERTYPE_AVTP, None, &aaf()));
        let verdicts = verdicts(&capture, &ap());
        for id in ["WL-02.1", "WL-12.1", "WL-26.1"] {
            let (verdict, summary) = &verdicts[id];
            assert_eq!(*verdict, Verdict::Inconclusive, "{id}");
            assert!(summary.contains("open BSS"), "{id}: {summary}");
        }
    }

    #[test]
    fn downlink_streams_individually_addressed_at_up_5() {
        let mut good = bss(SECOND);
        for index in 0..10 {
            good.add(
                ms(index),
                downlink(STATION, WIRED, 5, ETHERTYPE_AVTP, &aaf()),
            );
        }
        assert_passes(
            &good,
            &ap(),
            &["WL-12.1", "WL-14.1", "WL-26.1", "WL-25.1", "WL-16.1"],
        );
        let mut mixed = good.clone();
        mixed.add(ms(20), downlink(MAAP, WIRED, 3, ETHERTYPE_AVTP, &aaf()));
        let verdicts = verdicts(&mixed, &ap());
        assert_eq!(verdicts["WL-12.1"].0, Verdict::Warn);
        assert_eq!(verdicts["WL-14.1"].0, Verdict::Fail);
        assert_eq!(verdicts["WL-26.1"].0, Verdict::Warn);
        let mut several = bss(SECOND);
        let mut two = aaf();
        two.extend_from_slice(&aaf());
        several.add(ms(1), downlink(STATION, WIRED, 5, ETHERTYPE_AVTP, &two));
        let (verdict, summary) = several.verdict(&ap(), "WL-25.1");
        assert_eq!(verdict, Verdict::Inconclusive);
        assert!(summary.contains("indicated support"), "{summary}");
    }

    #[test]
    fn a_locally_administered_bssid_is_inconclusive() {
        let local = MacAddress([0x32, 0xed, 0xa0, 0x11, 0x22, 0x33]);
        let mut capture = Builder::default();
        capture.add(0, build::beacon(local, 0, 1, &[]));
        let mut pics = access_point(WirelessMode::ModeB);
        pics.wireless.mac = local.to_string();
        let (verdict, _) = capture.verdict(&pics, "WL-16.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn a_station_talker_sends_to_the_carrier() {
        let advertise = talker_advertise(MAAP, 2, false);
        let mut good = bss(SECOND);
        good.add(
            ms(1),
            uplink(GPTP_GROUP, 0, None, ETHERTYPE_MSRP, &advertise),
        );
        for index in 2..6 {
            good.add(
                ms(index),
                uplink(carrier(BSSID), 2, None, ETHERTYPE_AVTP, &aaf()),
            );
        }
        assert_passes(&good, &sta(), &["WL-15.1", "WL-27.1", "WL-12.1", "WL-11.1"]);
        let mut plain = bss(SECOND);
        plain.add(
            ms(2),
            uplink(BSSID, 2, Some((2, 2)), ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, summary) = plain.verdict(&sta(), "WL-15.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("plain BSSID"), "{summary}");
        let mut grouped = bss(SECOND);
        grouped.add(ms(2), uplink(MAAP, 2, None, ETHERTYPE_AVTP, &aaf()));
        let (verdict, _) = grouped.verdict(&sta(), "WL-15.1");
        assert_eq!(verdict, Verdict::Warn);
        let mut own = bss(SECOND);
        let own_address = talker_advertise(STATION, 2, false);
        own.add(
            ms(1),
            uplink(GPTP_GROUP, 0, None, ETHERTYPE_MSRP, &own_address),
        );
        let (verdict, summary) = own.verdict(&sta(), "WL-15.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("universally administered"), "{summary}");
    }

    #[test]
    fn a_station_talker_may_send_to_a_station_of_the_bss() {
        let mut peer = bss(SECOND);
        peer.add(ms(1), downlink(OTHER_STATION, WIRED, 0, 0x0800, &[0x45]));
        peer.add(
            ms(2),
            uplink(OTHER_STATION, 2, Some((2, 2)), ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, summary) = peer.verdict(&sta(), "WL-15.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
    }

    #[test]
    fn a_ready_station_gets_the_stream_individually_addressed() {
        let mut mapped = bss(5 * SECOND);
        mapped.add(
            ms(1),
            uplink(GPTP_GROUP, 0, None, ETHERTYPE_MSRP, &listener_ready_pdu()),
        );
        for index in 10..20 {
            mapped.add(
                ms(index),
                downlink(STATION, WIRED, 5, ETHERTYPE_AVTP, &aaf()),
            );
        }
        let (verdict, summary) = mapped.verdict(&ap(), "WL-13.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let mut grouped = mapped.clone();
        grouped.add(3 * SECOND, downlink(MAAP, WIRED, 5, ETHERTYPE_AVTP, &aaf()));
        let (verdict, _) = grouped.verdict(&ap(), "WL-13.1");
        assert_eq!(verdict, Verdict::Fail);
        let mut silent = bss(5 * SECOND);
        silent.add(
            ms(1),
            uplink(GPTP_GROUP, 0, None, ETHERTYPE_MSRP, &listener_ready_pdu()),
        );
        let (verdict, _) = silent.verdict(&ap(), "WL-13.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn uplink_priority_follows_the_pcp() {
        let mut tagged = bss(SECOND);
        tagged.add(
            ms(2),
            uplink(carrier(BSSID), 3, Some((3, 2)), ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, summary) = tagged.verdict(&sta(), "WL-27.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let mut wrong = bss(SECOND);
        wrong.add(
            ms(2),
            uplink(carrier(BSSID), 5, Some((3, 2)), ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, _) = wrong.verdict(&sta(), "WL-27.1");
        assert_eq!(verdict, Verdict::Fail);
        let mut unknown = bss(SECOND);
        unknown.add(
            ms(2),
            uplink(carrier(BSSID), 5, None, ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, _) = unknown.verdict(&sta(), "WL-27.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn power_save_while_streaming_fails() {
        let mut capture = bss(SECOND);
        capture.add(
            ms(2),
            uplink(carrier(BSSID), 2, None, ETHERTYPE_AVTP, &aaf()),
        );
        let sleeping = Data {
            direction: Direction::Uplink,
            bssid: BSSID,
            station: STATION,
            other: WIRED,
            tid: 0,
            power_management: true,
            protected: false,
            sequence: 2,
        };
        capture.add(ms(3), build::data(&sleeping, 0x0800, None, &[0x45]));
        capture.add(
            ms(4),
            uplink(carrier(BSSID), 2, None, ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, summary) = capture.verdict(&sta(), "WL-11.1");
        assert_eq!(verdict, Verdict::Fail, "{summary}");
    }

    #[test]
    fn acmp_frames_are_copied_to_the_station() {
        let mut capture = bss(SECOND);
        capture.add(
            ms(1),
            uplink(ACMP_GROUP, 0, None, ETHERTYPE_AVTP, &adp(STATION_ENTITY)),
        );
        let command = acmp(AcmpMessageType::CONNECT_TX_COMMAND, 9, AcmpFlags::CLASS_B);
        capture.add(
            ms(10),
            downlink(ACMP_GROUP, WIRED, 0, ETHERTYPE_AVTP, &command),
        );
        let without = capture.clone();
        capture.add(
            ms(11),
            downlink(STATION, WIRED, 0, ETHERTYPE_AVTP, &command),
        );
        let (verdict, summary) = capture.verdict(&ap(), "WL-21.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, _) = without.verdict(&ap(), "WL-21.1");
        assert_eq!(verdict, Verdict::Fail);
    }

    #[test]
    fn a_repeated_command_is_answered_once() {
        let command = acmp(AcmpMessageType::CONNECT_TX_COMMAND, 9, AcmpFlags::CLASS_B);
        let response = acmp(AcmpMessageType::CONNECT_TX_RESPONSE, 9, AcmpFlags::CLASS_B);
        let mut capture = bss(SECOND);
        capture.add(
            ms(10),
            downlink(ACMP_GROUP, WIRED, 0, ETHERTYPE_AVTP, &command),
        );
        capture.add(
            ms(11),
            downlink(STATION, WIRED, 0, ETHERTYPE_AVTP, &command),
        );
        capture.add(
            ms(12),
            uplink(ACMP_GROUP, 0, None, ETHERTYPE_AVTP, &response),
        );
        let (verdict, summary) = capture.verdict(&sta(), "WL-22.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        capture.add(
            ms(13),
            uplink(ACMP_GROUP, 0, None, ETHERTYPE_AVTP, &response),
        );
        let (verdict, _) = capture.verdict(&sta(), "WL-22.1");
        assert_eq!(verdict, Verdict::Fail);
    }

    #[test]
    fn a_station_listener_asks_for_class_b() {
        let mut capture = bss(SECOND);
        let with = acmp(AcmpMessageType::CONNECT_TX_COMMAND, 1, AcmpFlags::CLASS_B);
        capture.add(ms(1), uplink(ACMP_GROUP, 0, None, ETHERTYPE_AVTP, &with));
        let (verdict, summary) = capture.verdict(&sta(), "WL-23.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let without = acmp(AcmpMessageType::CONNECT_TX_COMMAND, 2, AcmpFlags::empty());
        capture.add(ms(2), uplink(ACMP_GROUP, 0, None, ETHERTYPE_AVTP, &without));
        let (verdict, _) = capture.verdict(&sta(), "WL-23.1");
        assert_eq!(verdict, Verdict::Fail);
    }

    #[test]
    fn leave_all_on_the_wireless_port() {
        let mut pics = ap();
        pics.wireless.long_leaveall = true;
        let advertise = talker_advertise(MAAP, 2, true);
        let leaving = |every: Nanos| {
            let mut capture = bss(200 * SECOND);
            let mut at = SECOND;
            while at < 200 * SECOND {
                capture.add(
                    at,
                    downlink(GPTP_GROUP, BSSID, 0, ETHERTYPE_MSRP, &advertise),
                );
                at += every;
            }
            capture
        };
        let (verdict, summary) = leaving(40 * SECOND).verdict(&pics, "WL-20.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, _) = leaving(12 * SECOND).verdict(&pics, "WL-20.1");
        assert_eq!(verdict, Verdict::Fail);
        let (verdict, _) = leaving(40 * SECOND).verdict(&ap(), "WL-20.1");
        assert_eq!(verdict, Verdict::NotApplicable);
    }

    /// A station talker's PICS.
    fn station_talker() -> Pics {
        let mut pics = station(WirelessMode::ModeAFtm);
        pics.roles.insert(Role::Talker);
        pics
    }

    /// An uplink frame from OTHER_STATION to `destination`.
    fn uplink_from_other(destination: MacAddress, ethertype: u16, payload: &[u8]) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Uplink,
            bssid: BSSID,
            station: OTHER_STATION,
            other: destination,
            tid: 0,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ethertype, None, payload)
    }

    /// The station streaming to the carrier for 5 s, another station of
    /// its BSS declaring Listener Ready at 1 s, and, with `copies`, the
    /// station's unicast copies to it from 1.2 s.
    fn bss_listener(copies: bool) -> Builder {
        let mut capture = bss(5 * SECOND);
        capture.add(
            ms(1),
            uplink(
                GPTP_GROUP,
                0,
                None,
                ETHERTYPE_MSRP,
                &talker_advertise(MAAP, 2, false),
            ),
        );
        capture.add(
            SECOND,
            uplink_from_other(GPTP_GROUP, ETHERTYPE_MSRP, &listener_ready_pdu()),
        );
        for index in 0..40 {
            let at = ms(100) * index + ms(5);
            capture.add(at, uplink(carrier(BSSID), 2, None, ETHERTYPE_AVTP, &aaf()));
            if copies && at > ms(1200) {
                capture.add(
                    at + ms(1),
                    uplink(OTHER_STATION, 2, None, ETHERTYPE_AVTP, &aaf()),
                );
            }
        }
        capture
    }

    #[test]
    fn a_station_talker_copies_to_listener_stations_of_its_bss() {
        let (verdict, summary) = bss_listener(true).verdict(&station_talker(), "WL-47.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // talker-ignores-bss-listener: only the carrier.
        let (verdict, summary) = bss_listener(false).verdict(&station_talker(), "WL-47.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("unicast copy"), "{summary}");
        let mut alone = bss(5 * SECOND);
        alone.add(
            ms(5),
            uplink(carrier(BSSID), 2, None, ETHERTYPE_AVTP, &aaf()),
        );
        let (verdict, _) = alone.verdict(&station_talker(), "WL-47.1");
        assert_eq!(verdict, Verdict::Inconclusive);
        let (verdict, _) = bss_listener(true).verdict(&sta(), "WL-47.1");
        assert_eq!(verdict, Verdict::NotApplicable);
    }

    #[test]
    fn reads_a_talker_failed_code() {
        let mut payload = talker_advertise(MAAP, 3, false);
        // Make it a Talker Failed: attribute type 2, length 34, the bridge
        // ID and code 3 after the advertise's value.
        payload[1] = TALKER_FAILED;
        payload[2] = TALKER_FAILED_LENGTH as u8;
        let value_end = 3 + 2 + 2 + TALKER_ADVERTISE_LENGTH;
        let mut failed = payload[..value_end].to_vec();
        failed.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1, 3]);
        failed.extend_from_slice(&payload[value_end..]);
        let list = (failed.len() - 7) as u16;
        failed[3..5].copy_from_slice(&list.to_be_bytes());
        let msdu = Msdu {
            destination: GPTP_GROUP,
            source: BSSID,
            ethertype: ETHERTYPE_MSRP,
            vlan: None,
            payload: failed,
        };
        let declared = talker_declarations(&msdu);
        assert_eq!(declared.len(), 1, "{declared:?}");
        assert_eq!(declared[0].failure, Some(3));
        assert_eq!(declared[0].advertise.stream_id, STREAM);
        assert_eq!(declared[0].advertise.priority, 3);
    }
}
