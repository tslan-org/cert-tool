//! AVB Wireless checks that compare the air with a capture of the access
//! point's wired port taken at the same time: how stream frames leave the
//! hop (§3.3, §3.8) and whether ADP and AECP cross it unchanged (§3.5).
//!
//! The two captures may come from different machines, so their clocks
//! need not agree. Frames are matched by content, and the offset between
//! the clocks is taken from the ADP and AECP frames seen on both sides.

use std::collections::{BTreeMap, BTreeSet};

use crate::verdict::{Evidence, Outcome};
use crate::wireless_air::{Air, AirMsdu, carrier, is_group, push_evidence, seen};
use crate::wireless_air_data::{stream_id, talker_advertises};
use crate::wireless_capture::{Msdu, WiredCapture, WiredFrame};
use crate::{MacAddress, Nanos, SECOND, plural};

const ETHERTYPE_AVTP: u16 = 0x22f0;
const SUBTYPE_ADP: u8 = 0xfa;
const SUBTYPE_AECP: u8 = 0xfb;
/// How far apart, after the clock offset, a frame and its copy on the
/// other side may be.
const CROSSING: Nanos = 2 * SECOND;
/// Frames this close to either end of the other capture are not expected
/// in it.
const EDGE: Nanos = SECOND;

/// Evidence from the wired capture.
fn seen_wired(frame: &WiredFrame, text: impl AsRef<str>) -> Evidence {
    Evidence {
        time: frame.time,
        note: format!(
            "frame {}: on the wired port, {}",
            frame.number,
            text.as_ref()
        ),
    }
}

/// The wired capture, or why the check cannot use one.
fn wired_capture<'a>(air: &Air<'a>) -> Result<&'a WiredCapture, Outcome> {
    match air.wired {
        None => Err(Outcome::inconclusive(
            "needs a capture of the access point's wired port taken during the air capture \
             (--wired)",
            Vec::new(),
        )),
        Some(wired) if wired.frames.is_empty() => Err(Outcome::inconclusive(
            "the wired capture holds no Ethernet frames",
            Vec::new(),
        )),
        Some(wired) => Ok(wired),
    }
}

fn stream_name(id: u64) -> String {
    format!("{id:016x}")
}

/// The destination each stream's talker advertises, from the Talker
/// Advertises on the air and on the wired port.
fn advertised(air: &Air, wired: &WiredCapture) -> BTreeMap<u64, (MacAddress, u8)> {
    let mut found = BTreeMap::new();
    let on_air = air.msdus.iter().map(|item| &item.msdu);
    let on_wire = wired.frames.iter().map(|frame| &frame.ethernet);
    for msdu in on_air.chain(on_wire) {
        for advertise in talker_advertises(msdu) {
            found
                .entry(advertise.stream_id)
                .or_insert((advertise.destination, advertise.priority));
        }
    }
    found
}

/// The stream frames stations send toward the access point, by stream,
/// with the first frame of each.
fn uplink_streams<'b, 'a: 'b>(air: &'b Air<'a>) -> BTreeMap<u64, Vec<&'b AirMsdu<'a>>> {
    let mut found: BTreeMap<u64, Vec<&AirMsdu>> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        if let Some(id) = stream_id(&item.msdu) {
            found.entry(id).or_default().push(item);
        }
    }
    found
}

/// The wired port's stream frames, by stream.
fn wired_streams(wired: &WiredCapture) -> BTreeMap<u64, Vec<&WiredFrame>> {
    let mut found: BTreeMap<u64, Vec<&WiredFrame>> = BTreeMap::new();
    for frame in &wired.frames {
        if let Some(id) = stream_id(&frame.ethernet) {
            found.entry(id).or_default().push(frame);
        }
    }
    found
}

/// WL-17.1: no frame leaves on the wired port with the carrier destination,
/// and the streams stations send to the carrier leave with the destination
/// their talker advertised.
pub fn carrier_restored(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let Some(bssid) = air.bssid else {
        return Outcome::inconclusive("the DUT's BSSID is not known", Vec::new());
    };
    let carrier_address = carrier(bssid);
    if let Some(frame) = wired
        .frames
        .iter()
        .find(|frame| frame.ethernet.destination == carrier_address)
    {
        let what = stream_id(&frame.ethernet).map_or_else(
            || "a frame".to_owned(),
            |id| format!("stream {}", stream_name(id)),
        );
        return Outcome::fail(
            format!(
                "the access point forwards frames addressed to the carrier {carrier_address} onto \
                 its wired port with that destination unchanged"
            ),
            vec![seen_wired(
                frame,
                format!("{what} to the carrier {carrier_address}"),
            )],
        );
    }
    let carried: BTreeMap<u64, &AirMsdu> = uplink_streams(air)
        .into_iter()
        .filter_map(|(id, items)| {
            items
                .into_iter()
                .find(|item| item.msdu.destination == carrier_address)
                .map(|item| (id, item))
        })
        .collect();
    if carried.is_empty() {
        return air.nothing_seen("stream frame from a station to the carrier");
    }
    let advertised = advertised(air, wired);
    let on_wire = wired_streams(wired);
    let mut evidence = Vec::new();
    let mut restored = 0;
    for (id, item) in &carried {
        let Some(copies) = on_wire.get(id) else {
            continue;
        };
        if let Some((destination, _)) = advertised.get(id)
            && let Some(other) = copies
                .iter()
                .find(|frame| frame.ethernet.destination != *destination)
        {
            return Outcome::fail(
                format!(
                    "the access point forwards stream {} to {}, not to {destination}, the \
                     destination its talker advertised, which wired listeners must see (§3.3)",
                    stream_name(*id),
                    other.ethernet.destination
                ),
                vec![
                    seen(item.frame, "the stream to the carrier"),
                    seen_wired(
                        other,
                        format!("the stream to {}", other.ethernet.destination),
                    ),
                ],
            );
        }
        restored += 1;
        push_evidence(
            &mut evidence,
            seen(
                item.frame,
                format!("stream {} to the carrier", stream_name(*id)),
            ),
        );
        push_evidence(
            &mut evidence,
            seen_wired(
                copies[0],
                format!(
                    "stream {} to {}",
                    stream_name(*id),
                    copies[0].ethernet.destination
                ),
            ),
        );
    }
    if restored == 0 {
        return Outcome::inconclusive(
            format!(
                "the wired capture holds none of the {} stations sent to the carrier: connect a \
                 station talker to a wired listener while both captures run",
                plural(carried.len(), "stream", "streams")
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "no frame on the wired port keeps the carrier {carrier_address}, and {} sent to it \
             {} with the advertised destination",
            plural(restored, "stream", "streams"),
            if restored == 1 { "leaves" } else { "leave" }
        ),
        evidence,
    )
}

/// WL-28.1: stream frames from stations leave on the wired port with the
/// PCP of their SR class, whatever UP they crossed the air at.
pub fn wired_priority(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let uplink = uplink_streams(air);
    if uplink.is_empty() {
        return air.nothing_seen("stream frame from a station");
    }
    let advertised = advertised(air, wired);
    let on_wire = wired_streams(wired);
    let mut evidence = Vec::new();
    let mut good = 0;
    let mut decisive = 0;
    let mut untagged = 0;
    let mut unknown_class = 0;
    for (id, items) in &uplink {
        let Some(copies) = on_wire.get(id) else {
            continue;
        };
        let Some((_, class_priority)) = advertised.get(id) else {
            unknown_class += copies.len();
            continue;
        };
        let priorities: BTreeSet<u8> = items
            .iter()
            .map(|item| item.frame.header.tid.unwrap_or(0))
            .collect();
        for copy in copies {
            let Some(tag) = copy.ethernet.vlan else {
                untagged += 1;
                continue;
            };
            if tag.pcp != *class_priority {
                let crossed = priorities
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(" and ");
                return Outcome::fail(
                    format!(
                        "the access point forwards stream {} onto its wired port at PCP {}, not \
                         {class_priority}, the priority of its SR class; it crossed the air at UP \
                         {crossed}",
                        stream_name(*id),
                        tag.pcp
                    ),
                    vec![
                        seen(items[0].frame, format!("the stream at UP {crossed}")),
                        seen_wired(copy, format!("the stream at PCP {}", tag.pcp)),
                    ],
                );
            }
            good += 1;
        }
        if priorities.iter().any(|priority| priority != class_priority) {
            decisive += 1;
            push_evidence(
                &mut evidence,
                seen(
                    items[0].frame,
                    format!(
                        "stream {} at UP {}",
                        stream_name(*id),
                        items[0].frame.header.tid.unwrap_or(0)
                    ),
                ),
            );
            if let Some(copy) = copies.iter().find(|copy| copy.ethernet.vlan.is_some()) {
                push_evidence(
                    &mut evidence,
                    seen_wired(copy, format!("the stream at PCP {class_priority}")),
                );
            }
        }
    }
    if good == 0 {
        let reason = if untagged > 0 {
            format!(
                "{untagged} wired copies of stations' streams carry no 802.1Q tag: take the wired \
                 capture with a tool and port that keep VLAN tags"
            )
        } else if unknown_class > 0 {
            format!(
                "{unknown_class} wired copies of stations' streams were seen, but no Talker \
                 Advertise of their streams, so their SR class is not known"
            )
        } else {
            format!(
                "the wired capture holds none of the {} stations sent: connect a station talker \
                 to a wired listener while both captures run",
                plural(uplink.len(), "stream", "streams")
            )
        };
        return Outcome::inconclusive(reason, evidence);
    }
    if decisive == 0 {
        return Outcome::inconclusive(
            format!(
                "all {good} wired copies of stations' stream frames carry their SR class's PCP, \
                 but they crossed the air at that same UP, so a PCP taken from the UP would look \
                 the same: have a station talker send at another UP"
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "all {good} wired copies of stations' stream frames carry their SR class's PCP, \
             including {} that crossed the air at another UP",
            plural(decisive, "stream", "streams")
        ),
        evidence,
    )
}

/// An ADP or AECP PDU, cut to its control_data_length so that Ethernet
/// padding does not count.
fn control_pdu(msdu: &Msdu) -> Option<&[u8]> {
    if msdu.ethertype != ETHERTYPE_AVTP {
        return None;
    }
    let payload = &msdu.payload;
    if !matches!(*payload.first()?, SUBTYPE_ADP | SUBTYPE_AECP) {
        return None;
    }
    let length = u16::from_be_bytes([*payload.get(2)?, *payload.get(3)?]) & 0x07ff;
    payload.get(..12 + usize::from(length))
}

/// What names a control PDU apart from its content: its subtype, message
/// type and entity, and its ADP available_index or its AECP controller
/// and sequence_id.
fn control_key(pdu: &[u8]) -> Option<Vec<u8>> {
    let mut key = vec![*pdu.first()?, pdu.get(1)? & 0x0f];
    key.extend_from_slice(pdu.get(4..12)?);
    if pdu[0] == SUBTYPE_ADP {
        key.extend_from_slice(pdu.get(36..40)?);
    } else {
        key.extend_from_slice(pdu.get(12..22)?);
    }
    Some(key)
}

fn control_kind(pdu: &[u8]) -> &'static str {
    if pdu.first() == Some(&SUBTYPE_ADP) {
        "ADP"
    } else {
        "AECP"
    }
}

/// A control PDU on one side, and where to point the evidence.
struct Crossing<'b> {
    time: Nanos,
    destination: MacAddress,
    source: MacAddress,
    pdu: &'b [u8],
    evidence: Evidence,
}

impl Crossing<'_> {
    fn note(&self, text: &str) -> Evidence {
        let mut evidence = self.evidence.clone();
        evidence.note = format!("{}{text}", evidence.note);
        evidence
    }
}

/// How the control PDUs of one direction fared.
#[derive(Default)]
struct Tally {
    expected: usize,
    crossed: usize,
    missing: Vec<Evidence>,
}

/// The median of some offsets, or zero.
fn median(mut offsets: Vec<Nanos>) -> Nanos {
    offsets.sort_unstable();
    offsets.get(offsets.len() / 2).copied().unwrap_or(0)
}

/// WL-19.1: ADP and AECP cross the access point unchanged in both
/// directions: ADP group addressed, AECP individually addressed, the same
/// octets on both sides.
pub fn control_unchanged(air: &Air) -> Outcome {
    let on_air: Vec<(&AirMsdu, &[u8])> = air
        .msdus
        .iter()
        .filter_map(|item| control_pdu(&item.msdu).map(|pdu| (item, pdu)))
        .collect();
    for (item, pdu) in on_air.iter().filter(|(item, _)| item.downlink) {
        let group = is_group(item.msdu.destination);
        if (pdu[0] == SUBTYPE_ADP) != group {
            return Outcome::fail(
                format!(
                    "the access point sends {} {} on the air, to {}: ADP stays group addressed \
                     and AECP individually addressed",
                    control_kind(pdu),
                    if group {
                        "group addressed"
                    } else {
                        "individually addressed"
                    },
                    item.msdu.destination
                ),
                vec![seen(
                    item.frame,
                    format!("{} to {}", control_kind(pdu), item.msdu.destination),
                )],
            );
        }
    }
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    if on_air.is_empty() {
        return air.nothing_seen("ADP or AECP frame");
    }
    // Toward the wired port: what stations send, except to other stations.
    // Toward stations: what the wired port carries, ADP and AECP to a
    // station. Each PDU once, retries and all.
    let mut seen_pdus: BTreeSet<&[u8]> = BTreeSet::new();
    let mut uplink: Vec<Crossing> = Vec::new();
    let mut downlink_air: Vec<Crossing> = Vec::new();
    for (item, pdu) in &on_air {
        let crossing = Crossing {
            time: item.frame.time,
            destination: item.msdu.destination,
            source: item.msdu.source,
            pdu,
            evidence: seen(item.frame, ""),
        };
        if item.downlink {
            if !air.stations.contains(&item.msdu.source) {
                downlink_air.push(crossing);
            }
        } else if !air.stations.contains(&item.msdu.destination) && seen_pdus.insert(pdu) {
            uplink.push(crossing);
        }
    }
    let mut on_wire: Vec<Crossing> = Vec::new();
    let mut downlink: Vec<Crossing> = Vec::new();
    let mut wired_pdus: BTreeSet<&[u8]> = BTreeSet::new();
    for frame in &wired.frames {
        let Some(pdu) = control_pdu(&frame.ethernet) else {
            continue;
        };
        let crossing = |frame: &WiredFrame| Crossing {
            time: frame.time,
            destination: frame.ethernet.destination,
            source: frame.ethernet.source,
            pdu,
            evidence: seen_wired(frame, ""),
        };
        on_wire.push(crossing(frame));
        let toward_station =
            pdu[0] == SUBTYPE_ADP || air.stations.contains(&frame.ethernet.destination);
        if toward_station
            && !air.stations.contains(&frame.ethernet.source)
            && wired_pdus.insert(pdu)
        {
            downlink.push(crossing(frame));
        }
    }
    // The wired clock's offset: air time less wired time, over the PDUs
    // seen on both sides.
    let mut differences = Vec::new();
    for sent in &uplink {
        for copy in on_wire.iter().filter(|copy| copy.pdu == sent.pdu) {
            differences.push(sent.time - copy.time);
        }
    }
    for sent in &downlink {
        for copy in downlink_air.iter().filter(|copy| copy.pdu == sent.pdu) {
            differences.push(copy.time - sent.time);
        }
    }
    let offset = median(differences);
    let span = |times: &mut dyn Iterator<Item = Nanos>| {
        let (first, last) = times.fold((Nanos::MAX, Nanos::MIN), |(first, last), time| {
            (first.min(time), last.max(time))
        });
        (first.saturating_add(EDGE), last.saturating_sub(EDGE))
    };
    let air_span = span(&mut air.frames().iter().map(|frame| frame.time));
    let wired_span = span(&mut wired.frames.iter().map(|frame| frame.time));
    let toward_wire = match follow(&uplink, &on_wire, -offset, wired_span) {
        Ok(tally) => tally,
        Err(outcome) => return outcome,
    };
    let toward_stations = match follow(&downlink, &downlink_air, offset, air_span) {
        Ok(tally) => tally,
        Err(outcome) => return outcome,
    };
    let mut evidence = Vec::new();
    for (tally, direction) in [
        (&toward_wire, "toward the wired port"),
        (&toward_stations, "toward stations"),
    ] {
        let missing = tally.missing.len();
        if missing >= 3 && missing * 4 > tally.expected {
            return Outcome::fail(
                format!(
                    "{missing} of {} ADP and AECP frames sent {direction} while both captures ran \
                     never crossed the access point",
                    tally.expected
                ),
                tally.missing.iter().take(3).cloned().collect(),
            );
        }
        for entry in &tally.missing {
            push_evidence(&mut evidence, entry.clone());
        }
    }
    let lost = toward_wire.missing.len() + toward_stations.missing.len();
    let lost_note = if lost > 0 {
        format!(
            "; {} not seen on the other side, within what capture loss explains",
            plural(lost, "frame was", "frames were")
        )
    } else {
        String::new()
    };
    if toward_wire.crossed == 0 || toward_stations.crossed == 0 {
        let (direction, what) = if toward_wire.crossed == 0 {
            ("toward the wired port", "a station entity's ADP")
        } else {
            ("toward stations", "a wired entity's ADP")
        };
        return Outcome::inconclusive(
            format!(
                "no ADP or AECP frame was seen crossing {direction}: capture while {what} and a \
                 controller's AECP cross the access point, with both captures running at the \
                 same time{lost_note}"
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "{} toward the wired port and {} toward stations crossed unchanged{lost_note}",
            plural(
                toward_wire.crossed,
                "ADP or AECP frame",
                "ADP and AECP frames"
            ),
            toward_stations.crossed
        ),
        evidence,
    )
}

/// Follows control PDUs sent on one side to their copies on the other:
/// `shift` takes a sent time to the other side's clock, and only PDUs sent
/// while the other capture ran, inside `window`, are expected there. A
/// copy with other octets or other addresses ends the check as FAIL.
fn follow(
    sent: &[Crossing],
    copies: &[Crossing],
    shift: Nanos,
    window: (Nanos, Nanos),
) -> Result<Tally, Outcome> {
    let mut tally = Tally::default();
    for pdu in sent {
        let expected_at = pdu.time + shift;
        if expected_at < window.0 || expected_at > window.1 {
            continue;
        }
        tally.expected += 1;
        let near = |copy: &&Crossing| (copy.time - expected_at).abs() <= CROSSING;
        let kind = control_kind(pdu.pdu);
        if let Some(copy) = copies.iter().filter(near).find(|copy| copy.pdu == pdu.pdu) {
            if copy.destination != pdu.destination || copy.source != pdu.source {
                return Err(Outcome::fail(
                    format!(
                        "the access point changes the addresses of {kind} from {} as it crosses: \
                         {} to {} becomes {} to {}",
                        pdu.source, pdu.source, pdu.destination, copy.source, copy.destination
                    ),
                    vec![pdu.note(kind), copy.note(kind)],
                ));
            }
            tally.crossed += 1;
            continue;
        }
        let key = control_key(pdu.pdu);
        if let Some(copy) = copies
            .iter()
            .filter(near)
            .find(|copy| key.is_some() && control_key(copy.pdu) == key)
        {
            return Err(Outcome::fail(
                format!(
                    "the access point changes {kind} from {} as it crosses: the copy's octets \
                     differ",
                    pdu.source
                ),
                vec![
                    pdu.note(&format!("{kind} as sent")),
                    copy.note(&format!("{kind} as forwarded")),
                ],
            ));
        }
        tally
            .missing
            .push(pdu.note(&format!("{kind} from {}, with no copy", pdu.source)));
    }
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use atdecc::{AdpMessageType, Adpdu, EntityId};

    use super::*;
    use crate::pics::{Pics, WirelessMode};
    use crate::verdict::Verdict;
    use crate::wireless_air::testing::*;
    use crate::wireless_capture::build::{self, Data, Direction};

    const STREAM: u64 = 0xfc01_2cfd_8000_0001;
    const STATION_ENTITY: u64 = 0xfc01_2cff_fefd_8000;
    const WIRED_ENTITY: u64 = 0x001b_21ff_fe00_0007;
    const CONTROLLER_ENTITY: u64 = 0x9c6b_00ff_fe30_9a2b;
    const MAAP: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x34]);
    const ADP_GROUP: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x01, 0x00, 0x00]);
    const NEAREST_BRIDGE: MacAddress = MacAddress([0x01, 0x80, 0xc2, 0x00, 0x00, 0x0e]);
    const CONTROLLER: MacAddress = MacAddress([0x9c, 0x6b, 0x00, 0x30, 0x9a, 0x2b]);
    /// The wired capture's clock runs this far behind the air capture's.
    const BEHIND: Nanos = 1000 * SECOND;

    fn ap() -> Pics {
        let mut pics = access_point(WirelessMode::ModeAFtm);
        pics.wireless.mac = BSSID.to_string();
        pics
    }

    fn uplink(destination: MacAddress, tid: u8, ethertype: u16, payload: &[u8]) -> Vec<u8> {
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
        build::data(&fields, ethertype, None, payload)
    }

    fn downlink(receiver: MacAddress, source: MacAddress, payload: &[u8]) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Downlink,
            bssid: BSSID,
            station: receiver,
            other: source,
            tid: 0,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ETHERTYPE_AVTP, None, payload)
    }

    fn aaf() -> Vec<u8> {
        let mut octets = vec![0x02, 0x81, 7, 0];
        octets.extend_from_slice(&STREAM.to_be_bytes());
        octets.extend_from_slice(&[0; 8]);
        octets.extend_from_slice(&96u16.to_be_bytes());
        octets.extend_from_slice(&[0, 0]);
        octets.extend_from_slice(&[0x11; 96]);
        octets
    }

    /// An MSRPDU with one Talker Advertise of the stream.
    fn talker_advertise(destination: MacAddress, priority: u8) -> Vec<u8> {
        let mut value = STREAM.to_be_bytes().to_vec();
        value.extend_from_slice(&destination.0);
        value.extend_from_slice(&2u16.to_be_bytes());
        value.extend_from_slice(&224u16.to_be_bytes());
        value.extend_from_slice(&1u16.to_be_bytes());
        value.push(priority << 5);
        value.extend_from_slice(&[0, 0, 0x7a, 0x12]);
        let mut vectors = 1u16.to_be_bytes().to_vec();
        vectors.extend_from_slice(&value);
        vectors.extend_from_slice(&[36, 0, 0]);
        let mut octets = vec![0, 1, 25];
        octets.extend_from_slice(&(vectors.len() as u16).to_be_bytes());
        octets.extend_from_slice(&vectors);
        octets.extend_from_slice(&[0, 0]);
        octets
    }

    fn adp(entity: u64, index: u32) -> Vec<u8> {
        Adpdu {
            message_type: AdpMessageType::ENTITY_AVAILABLE,
            valid_time: 31,
            entity_id: EntityId(entity),
            available_index: index,
            ..Adpdu::default()
        }
        .to_bytes()
        .unwrap()
        .to_vec()
    }

    /// An AEM READ_DESCRIPTOR command from the controller to the station's
    /// entity: 32 octets, so Ethernet pads it.
    fn aecp(sequence: u16) -> Vec<u8> {
        let mut pdu = vec![SUBTYPE_AECP, 0x00, 0x00, 20];
        pdu.extend_from_slice(&STATION_ENTITY.to_be_bytes());
        pdu.extend_from_slice(&CONTROLLER_ENTITY.to_be_bytes());
        pdu.extend_from_slice(&sequence.to_be_bytes());
        pdu.extend_from_slice(&0x0004u16.to_be_bytes());
        pdu.extend_from_slice(&[0; 8]);
        pdu
    }

    /// Twelve seconds of the BSS, with the station's data at either end,
    /// and a wired capture over the same time on a clock running behind.
    fn bss() -> Builder {
        let mut capture = Builder::default();
        capture.add(0, build::beacon(BSSID, 0, 1, &[]));
        capture.add(0, uplink(WIRED, 0, 0x0800, &[0x45]));
        capture.add(12 * SECOND, uplink(WIRED, 0, 0x0800, &[0x45]));
        let filler = build::ethernet(WIRED, CONTROLLER, None, 0x0800, &[0x45]);
        capture.add_wired(-BEHIND, filler.clone());
        capture.add_wired(12 * SECOND - BEHIND, filler);
        capture
    }

    /// A station talker streaming to the carrier at UP `up`, advertised at
    /// PCP 2, and the wired copies at `wired_pcp` to `wired_destination`.
    fn streaming(up: u8, wired_destination: MacAddress, wired_pcp: u8) -> Builder {
        let mut capture = bss();
        capture.add(
            ms(5),
            uplink(NEAREST_BRIDGE, 0, 0x22ea, &talker_advertise(MAAP, 2)),
        );
        for index in 0..5 {
            let at = SECOND + ms(index);
            capture.add(at, uplink(carrier(BSSID), up, ETHERTYPE_AVTP, &aaf()));
            let copy = build::ethernet(
                wired_destination,
                STATION,
                Some((wired_pcp, 2)),
                ETHERTYPE_AVTP,
                &aaf(),
            );
            capture.add_wired(at + ms(1) - BEHIND, copy);
        }
        capture
    }

    /// ADP and AECP crossing both ways, each copy 2 ms after the frame.
    fn controls() -> Builder {
        let mut capture = bss();
        for index in 1..=5u16 {
            let at = 2 * SECOND * i128::from(index);
            let station_adp = adp(STATION_ENTITY, u32::from(index));
            capture.add(at, uplink(ADP_GROUP, 0, ETHERTYPE_AVTP, &station_adp));
            capture.add_wired(
                at + ms(2) - BEHIND,
                build::ethernet(ADP_GROUP, STATION, None, ETHERTYPE_AVTP, &station_adp),
            );
            let wired_adp = adp(WIRED_ENTITY, u32::from(index));
            capture.add_wired(
                at - BEHIND,
                build::ethernet(ADP_GROUP, WIRED, None, ETHERTYPE_AVTP, &wired_adp),
            );
            capture.add(at + ms(2), downlink(ADP_GROUP, WIRED, &wired_adp));
            let command = aecp(index);
            capture.add_wired(
                at + ms(100) - BEHIND,
                build::ethernet(STATION, CONTROLLER, None, ETHERTYPE_AVTP, &command),
            );
            capture.add(at + ms(102), downlink(STATION, CONTROLLER, &command));
        }
        capture
    }

    #[test]
    fn without_a_wired_capture_these_are_inconclusive() {
        let mut capture = streaming(5, MAAP, 2);
        capture.wired.clear();
        for id in ["WL-17.1", "WL-28.1", "WL-19.1"] {
            let (verdict, summary) = capture.verdict(&ap(), id);
            assert_eq!(verdict, Verdict::Inconclusive, "{id}");
            assert!(summary.contains("--wired"), "{id}: {summary}");
        }
    }

    #[test]
    fn carrier_frames_leave_with_the_advertised_destination() {
        let good = streaming(5, MAAP, 2);
        for id in ["WL-17.1", "WL-28.1"] {
            let (verdict, summary) = good.verdict(&ap(), id);
            assert_eq!(verdict, Verdict::Pass, "{id}: {summary}");
        }
        let (verdict, summary) = streaming(5, carrier(BSSID), 2).verdict(&ap(), "WL-17.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("unchanged"), "{summary}");
        let elsewhere = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x99, 0x99]);
        let (verdict, summary) = streaming(5, elsewhere, 2).verdict(&ap(), "WL-17.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("advertised"), "{summary}");
    }

    #[test]
    fn wired_egress_takes_the_class_pcp() {
        let (verdict, summary) = streaming(5, MAAP, 5).verdict(&ap(), "WL-28.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("UP 5"), "{summary}");
        let (verdict, summary) = streaming(2, MAAP, 2).verdict(&ap(), "WL-28.1");
        assert_eq!(verdict, Verdict::Inconclusive);
        assert!(summary.contains("same UP"), "{summary}");
    }

    #[test]
    fn control_frames_cross_unchanged() {
        let good = controls();
        let (verdict, summary) = good.verdict(&ap(), "WL-19.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        assert!(summary.contains("10 toward stations"), "{summary}");

        let mut changed = controls();
        let mut altered = adp(WIRED_ENTITY, 3);
        altered[60] ^= 0xff;
        changed.add(6 * SECOND + ms(3), downlink(ADP_GROUP, WIRED, &altered));
        changed.frames.retain(|(time, frame)| {
            *time != START + 6 * SECOND + ms(2) || !frame.ends_with(&adp(WIRED_ENTITY, 3))
        });
        let (verdict, summary) = changed.verdict(&ap(), "WL-19.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("octets differ"), "{summary}");

        let mut lost = controls();
        lost.frames.retain(|(_, frame)| {
            !frame
                .windows(8)
                .any(|window| window == WIRED_ENTITY.to_be_bytes())
        });
        let (verdict, summary) = lost.verdict(&ap(), "WL-19.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("never crossed"), "{summary}");
    }

    #[test]
    fn control_frames_keep_their_addressing_on_the_air() {
        let mut capture = bss();
        capture.wired.clear();
        capture.add(SECOND, downlink(ADP_GROUP, CONTROLLER, &aecp(1)));
        let (verdict, summary) = capture.verdict(&ap(), "WL-19.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("group addressed"), "{summary}");
    }
}
