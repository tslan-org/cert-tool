//! AVB Wireless checks that compare the air with a capture of the access
//! point's wired port taken at the same time: how stream frames leave the
//! hop (§3.3, §3.8), whether ADP and AECP cross it unchanged (§3.5), and
//! how the access point's admission shows on the air beside what its
//! entity reports on the wired port (§3.2, §4, §5.2).
//!
//! The two captures may come from different machines, so their clocks
//! need not agree. Frames are matched by content, and the offset between
//! the clocks is taken from the ADP and AECP frames seen on both sides.

use std::collections::{BTreeMap, BTreeSet};

use crate::verdict::{Evidence, Outcome};
use crate::wireless::{
    WirelessConfigFlags, WirelessFlags, WirelessStatus, config_response, status_response,
};
use crate::wireless_air::{Air, AirMsdu, carrier, is_group, is_local, push_evidence, seen, warn};
use crate::wireless_air_data::{
    TalkerAdvertise, TalkerDeclaration, listener_ready, stream_id, talker_advertises,
    talker_declarations,
};
use crate::wireless_capture::{AirFrame, Msdu, WiredCapture, WiredFrame};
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

/// The streams stations send to the carrier, each with its first frame
/// there.
fn carrier_streams<'b, 'a: 'b>(
    air: &'b Air<'a>,
    carrier_address: MacAddress,
) -> BTreeMap<u64, &'b AirMsdu<'a>> {
    uplink_streams(air)
        .into_iter()
        .filter_map(|(id, items)| {
            items
                .into_iter()
                .find(|item| item.msdu.destination == carrier_address)
                .map(|item| (id, item))
        })
        .collect()
}

/// A stream's copies on the wired port from `source`.
fn copies_from<'b>(
    on_wire: &BTreeMap<u64, Vec<&'b WiredFrame>>,
    id: u64,
    source: MacAddress,
) -> Vec<&'b WiredFrame> {
    on_wire
        .get(&id)
        .map(|frames| {
            frames
                .iter()
                .copied()
                .filter(|frame| frame.ethernet.source == source)
                .collect()
        })
        .unwrap_or_default()
}

/// WL-17.1: no frame leaves on the wired port with the carrier
/// destination, while streams that stations send to the carrier cross.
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
    let carried = carrier_streams(air, carrier_address);
    if carried.is_empty() {
        return air.nothing_seen("stream frame from a station to the carrier");
    }
    let on_wire = wired_streams(wired);
    let mut evidence = Vec::new();
    let mut crossed = 0;
    for (id, item) in &carried {
        let copies = copies_from(&on_wire, *id, item.msdu.source);
        let Some(copy) = copies.first() else {
            continue;
        };
        crossed += 1;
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
                copy,
                format!(
                    "stream {} to {}",
                    stream_name(*id),
                    copy.ethernet.destination
                ),
            ),
        );
    }
    if crossed == 0 {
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
             {} with another destination",
            plural(crossed, "stream", "streams"),
            if crossed == 1 { "crosses" } else { "cross" }
        ),
        evidence,
    )
}

/// WL-45.1: each stream that stations send to the carrier leaves the
/// wired port with the destination its talker advertised, looked up by
/// its stream_id.
pub fn destination_restored(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let Some(bssid) = air.bssid else {
        return Outcome::inconclusive("the DUT's BSSID is not known", Vec::new());
    };
    let carried = carrier_streams(air, carrier(bssid));
    if carried.is_empty() {
        return air.nothing_seen("stream frame from a station to the carrier");
    }
    let advertised = advertised(air, wired);
    let on_wire = wired_streams(wired);
    let mut evidence = Vec::new();
    let mut restored = 0;
    let mut unadvertised = 0;
    for (id, item) in &carried {
        let copies = copies_from(&on_wire, *id, item.msdu.source);
        if copies.is_empty() {
            continue;
        }
        let Some((destination, _)) = advertised.get(id) else {
            unadvertised += 1;
            continue;
        };
        if let Some(other) = copies
            .iter()
            .find(|frame| frame.ethernet.destination != *destination)
        {
            return Outcome::fail(
                format!(
                    "the access point forwards stream {} to {}, not to {destination}, the \
                     destination its talker advertised for that stream_id",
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
            seen_wired(
                copies[0],
                format!(
                    "stream {} to {destination}, as advertised",
                    stream_name(*id)
                ),
            ),
        );
    }
    if restored == 0 {
        let reason = if unadvertised > 0 {
            format!(
                "neither capture holds the Talker Advertise of the {} that crossed: start the \
                 captures before the talker advertises",
                plural(unadvertised, "stream", "streams")
            )
        } else {
            format!(
                "the wired capture holds none of the {} stations sent to the carrier: connect a \
                 station talker to a wired listener while both captures run",
                plural(carried.len(), "stream", "streams")
            )
        };
        return Outcome::inconclusive(reason, evidence);
    }
    Outcome::pass(
        format!(
            "{} sent to the carrier {} the wired port with the destination advertised for its \
             stream_id",
            plural(restored, "stream", "streams"),
            if restored == 1 { "leaves" } else { "leave" }
        ),
        evidence,
    )
}

/// WL-46.1: an access point that takes stream frames addressed to its
/// BSSID as carrier frames goes by their stream_id and the station that
/// advertised the stream: those it restores to the advertised destination,
/// and no other frame to the BSSID leaves with an advertised destination.
pub fn bssid_carrier_by_stream(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let Some(bssid) = air.bssid else {
        return Outcome::inconclusive("the DUT's BSSID is not known", Vec::new());
    };
    let mut advertisers: BTreeMap<u64, MacAddress> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        let Some(station) = item.frame.transmitter() else {
            continue;
        };
        for advertise in talker_advertises(&item.msdu) {
            advertisers.entry(advertise.stream_id).or_insert(station);
        }
    }
    let advertised = advertised(air, wired);
    let destinations: BTreeSet<MacAddress> = advertised
        .values()
        .map(|(destination, _)| *destination)
        .collect();
    let on_wire = wired_streams(wired);
    let mut evidence = Vec::new();
    let mut restored = 0;
    let mut kept_apart = 0;
    let mut to_bssid = 0;
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        let Some(sender) = item.frame.transmitter() else {
            continue;
        };
        if item.msdu.destination != bssid {
            continue;
        }
        to_bssid += 1;
        let stream = stream_id(&item.msdu);
        let carrier_frame = stream.is_some_and(|id| advertisers.get(&id) == Some(&sender));
        let restored_copies: Vec<&WiredFrame> = match stream {
            Some(id) => copies_from(&on_wire, id, sender),
            None => wired
                .frames
                .iter()
                .filter(|frame| {
                    frame.ethernet.source == sender && frame.ethernet.payload == item.msdu.payload
                })
                .collect(),
        };
        if carrier_frame {
            let Some(id) = stream else {
                continue;
            };
            let Some((destination, _)) = advertised.get(&id) else {
                continue;
            };
            if let Some(other) = restored_copies
                .iter()
                .find(|frame| frame.ethernet.destination != *destination)
            {
                return Outcome::fail(
                    format!(
                        "the access point forwards stream {}, sent to its BSSID by the station \
                         that advertised it, to {}, not to the advertised {destination}",
                        stream_name(id),
                        other.ethernet.destination
                    ),
                    vec![
                        seen(item.frame, "the stream to the BSSID"),
                        seen_wired(other, format!("to {}", other.ethernet.destination)),
                    ],
                );
            }
            if let Some(copy) = restored_copies.first() {
                if restored == 0 {
                    push_evidence(
                        &mut evidence,
                        seen(
                            item.frame,
                            format!("stream {} to the BSSID", stream_name(id)),
                        ),
                    );
                    push_evidence(
                        &mut evidence,
                        seen_wired(copy, format!("restored to {destination}")),
                    );
                }
                restored += 1;
            }
            continue;
        }
        if let Some(taken) = restored_copies
            .iter()
            .find(|frame| destinations.contains(&frame.ethernet.destination))
        {
            let what = stream.map_or_else(
                || "a frame that is no stream frame".to_owned(),
                |id| {
                    format!(
                        "stream {} frames from {sender}, which did not advertise it,",
                        stream_name(id)
                    )
                },
            );
            return Outcome::fail(
                format!(
                    "the access point takes {what} sent to its BSSID as carrier frames, by \
                     their destination, and forwards them to the advertised {}: it goes by \
                     stream_id and the advertising station",
                    taken.ethernet.destination
                ),
                vec![
                    seen(item.frame, "to the BSSID"),
                    seen_wired(taken, format!("to {}", taken.ethernet.destination)),
                ],
            );
        }
        kept_apart += 1;
    }
    if restored == 0 {
        let local = if is_local(bssid) {
            ""
        } else {
            " (with a universally administered BSSID, station talkers send to the carrier, not \
             to the BSSID itself)"
        };
        return Outcome::inconclusive(
            format!(
                "no stream frame sent to the BSSID {bssid} by its advertising station was seen \
                 crossing the access point{local}; {} to the BSSID seen",
                plural(to_bssid, "frame", "frames")
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "{} sent to the BSSID by the advertising station {} restored, and {} to the BSSID \
             {} not taken as carrier frames",
            plural(restored, "stream frame", "stream frames"),
            if restored == 1 { "was" } else { "were" },
            plural(kept_apart, "other frame", "other frames"),
            if kept_apart == 1 { "was" } else { "were" }
        ),
        evidence,
    )
}

/// The SR class priority of Class A, as IEEE 802.1Q gives it by default.
const CLASS_A_PRIORITY: u8 = 3;
/// How soon after CLASS_A_ALLOWED changes the access point's declarations
/// toward stations follow, admission run again.
const RERUN_WITHIN: Nanos = 2 * SECOND;
/// How long after a Listener Ready a station that got none of the stream
/// counts as unserved.
const SERVE_WITHIN: Nanos = 2 * SECOND;

/// What the access point's entity reports on its wired port: its
/// GET_WIRELESS_STATUS responses, solicited or not, and its SUCCESS
/// responses to SET_WIRELESS_CONFIG.
enum Reported {
    Status(WirelessStatus),
    Config(WirelessConfigFlags),
}

impl Reported {
    fn class_a_allowed(&self) -> bool {
        match self {
            Self::Status(status) => status.flags.contains(WirelessFlags::CLASS_A_ALLOWED),
            Self::Config(flags) => flags.contains(WirelessConfigFlags::CLASS_A_ALLOWED),
        }
    }
}

/// The access point's reports in the wired capture: AECP responses from
/// an entity that is none of the stations, a status only if it is an
/// access point's.
fn reported<'b>(air: &Air, wired: &'b WiredCapture) -> Vec<(&'b WiredFrame, Reported)> {
    let mut found = Vec::new();
    for frame in &wired.frames {
        let ethernet = &frame.ethernet;
        if ethernet.ethertype != ETHERTYPE_AVTP
            || ethernet.payload.first() != Some(&SUBTYPE_AECP)
            || air.stations.contains(&ethernet.source)
        {
            continue;
        }
        if let Some((_, status)) = status_response(&ethernet.payload) {
            if status.access_point() {
                found.push((frame, Reported::Status(status)));
            }
        } else if let Some(flags) = config_response(&ethernet.payload) {
            found.push((frame, Reported::Config(flags)));
        }
    }
    found
}

/// The wired clock's offset, air time less wired time, from the ADP and
/// AECP PDUs seen in both captures.
fn clock_offset(air: &Air, wired: &WiredCapture) -> Option<Nanos> {
    let mut on_wire: BTreeMap<&[u8], Vec<Nanos>> = BTreeMap::new();
    for frame in &wired.frames {
        if let Some(pdu) = control_pdu(&frame.ethernet) {
            on_wire.entry(pdu).or_default().push(frame.time);
        }
    }
    let mut differences = Vec::new();
    for item in &air.msdus {
        if let Some(times) = control_pdu(&item.msdu).and_then(|pdu| on_wire.get(pdu)) {
            differences.extend(times.iter().map(|time| item.frame.time - time));
        }
    }
    (!differences.is_empty()).then(|| median(differences))
}

/// The Talker declarations the access point makes toward its stations,
/// with the frames that carried them.
fn declared_toward_stations<'a>(air: &Air<'a>) -> Vec<(&'a AirFrame, TalkerDeclaration)> {
    air.msdus
        .iter()
        .filter(|item| item.downlink)
        .flat_map(|item| {
            let frame = item.frame;
            talker_declarations(&item.msdu)
                .into_iter()
                .map(move |declaration| (frame, declaration))
        })
        .collect()
}

fn failure_name(code: u8) -> String {
    match code {
        1 => "1, insufficient bandwidth".to_owned(),
        3 => "3, insufficient bandwidth for traffic class".to_owned(),
        other => other.to_string(),
    }
}

/// WL-49.1: the access point's Talker Failed toward its stations, for a
/// stream advertised on its wired port, carries failure code 3 when it
/// does not admit the stream's Class A, else code 1.
pub fn failure_codes(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let mut on_wire: BTreeMap<u64, TalkerAdvertise> = BTreeMap::new();
    let mut failed_on_wire: BTreeSet<u64> = BTreeSet::new();
    for frame in &wired.frames {
        for declaration in talker_declarations(&frame.ethernet) {
            let id = declaration.advertise.stream_id;
            if declaration.failure.is_some() {
                failed_on_wire.insert(id);
            } else {
                on_wire.entry(id).or_insert(declaration.advertise);
            }
        }
    }
    on_wire.retain(|id, _| !failed_on_wire.contains(id));
    if on_wire.is_empty() {
        return Outcome::inconclusive(
            "the wired capture holds no Talker Advertise toward the access point",
            Vec::new(),
        );
    }
    let offset = clock_offset(air, wired);
    let reports = reported(air, wired);
    // Whether the access point admitted Class A when a frame crossed the
    // air, if the wired capture shows it.
    let allowed_at = |time: Nanos| -> Option<bool> {
        let at = time - offset?;
        reports
            .iter()
            .rfind(|(frame, _)| frame.time <= at)
            .map(|(_, report)| report.class_a_allowed())
    };
    let mut evidence = Vec::new();
    let mut judged: BTreeSet<u64> = BTreeSet::new();
    for (frame, declaration) in declared_toward_stations(air) {
        let Some(code) = declaration.failure else {
            continue;
        };
        let id = declaration.advertise.stream_id;
        let Some(advertise) = on_wire.get(&id) else {
            continue;
        };
        let class_a = advertise.priority == CLASS_A_PRIORITY;
        let admitted = if !class_a {
            Some(true)
        } else if !air.pics.wireless.class_a {
            Some(false)
        } else {
            allowed_at(frame.time)
        };
        let expected: &[u8] = match admitted {
            Some(true) => &[1],
            Some(false) => &[3],
            None => &[1, 3],
        };
        let class = if class_a { "A" } else { "B" };
        if !expected.contains(&code) {
            let wanted: Vec<String> = expected.iter().map(|code| failure_name(*code)).collect();
            let why = match admitted {
                Some(false) => "it does not admit Class A",
                _ => "the stream does not fit",
            };
            return Outcome::fail(
                format!(
                    "the access point declares Talker Failed toward its stations for the Class \
                     {class} stream {} with failure code {}, though {why}: §4 gives {}",
                    stream_name(id),
                    failure_name(code),
                    wanted.join(" or ")
                ),
                vec![seen(
                    frame,
                    format!("Talker Failed, code {code}, for stream {}", stream_name(id)),
                )],
            );
        }
        if judged.insert(id) {
            push_evidence(
                &mut evidence,
                seen(
                    frame,
                    format!(
                        "Talker Failed, code {}, for the Class {class} stream {}",
                        failure_name(code),
                        stream_name(id)
                    ),
                ),
            );
        }
    }
    if judged.is_empty() {
        return Outcome::inconclusive(
            "the access point declared no Talker Failed toward its stations for a stream \
             advertised on its wired port: declare Ready on more stations than its frame budget \
             allows, or for a Class A stream while CLASS_A_ALLOWED is clear",
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "the access point's Talker Failed for {} carries the failure code §4 gives",
            plural(judged.len(), "stream", "streams")
        ),
        evidence,
    )
}

/// WL-44.1: the access point counts the listener stations it does not
/// serve in listeners_unserved: no fewer than the stations seen declaring
/// Listener Ready that got none of the stream.
pub fn unserved_counted(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let statuses: Vec<(&WiredFrame, WirelessStatus)> = reported(air, wired)
        .into_iter()
        .filter_map(|(frame, report)| match report {
            Reported::Status(status) => Some((frame, status)),
            Reported::Config(_) => None,
        })
        .collect();
    if statuses.is_empty() {
        return Outcome::inconclusive(
            "the wired capture holds no GET_WIRELESS_STATUS response of the access point: poll \
             it, or register for unsolicited responses, while both captures run",
            Vec::new(),
        );
    }
    let on_wire = wired_streams(wired);
    let end = air.frames().last().map_or(0, |frame| frame.time);
    let mut ready: BTreeMap<(MacAddress, u64), &AirFrame> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| !item.downlink) {
        let Some(station) = item.frame.transmitter() else {
            continue;
        };
        for id in listener_ready(&item.msdu) {
            if on_wire.contains_key(&id) {
                ready.entry((station, id)).or_insert(item.frame);
            }
        }
    }
    let mut unserved: BTreeMap<MacAddress, &AirFrame> = BTreeMap::new();
    for ((station, id), declared) in &ready {
        if declared.time + SERVE_WITHIN > end {
            continue;
        }
        let served = air.msdus.iter().any(|item| {
            item.downlink
                && item.frame.receiver() == *station
                && item.frame.time >= declared.time
                && stream_id(&item.msdu) == Some(*id)
        });
        if !served {
            unserved.entry(*station).or_insert(declared);
        }
    }
    if unserved.is_empty() {
        return Outcome::inconclusive(
            format!(
                "no station that declared Listener Ready for a stream on the wired port was left \
                 unserved ({} seen): declare Ready on more stations than the frame budget allows",
                plural(ready.len(), "declaration", "declarations")
            ),
            Vec::new(),
        );
    }
    let mut evidence: Vec<Evidence> = Vec::new();
    for (station, declared) in &unserved {
        push_evidence(
            &mut evidence,
            seen(
                declared,
                format!("{station} declares Listener Ready and gets no stream frame"),
            ),
        );
    }
    let counted = statuses
        .iter()
        .filter(|(_, status)| status.listeners_unserved != 0xff)
        .max_by_key(|(_, status)| status.listeners_unserved);
    let Some((frame, status)) = counted else {
        return warn(
            format!(
                "the access point reports listeners_unserved as not known (0xFF), though {} \
                 that declared Listener Ready got none of the stream",
                plural(unserved.len(), "station", "stations")
            ),
            evidence,
        );
    };
    push_evidence(
        &mut evidence,
        seen_wired(
            frame,
            format!(
                "GET_WIRELESS_STATUS: listeners_unserved {}",
                status.listeners_unserved
            ),
        ),
    );
    if usize::from(status.listeners_unserved) < unserved.len() {
        return warn(
            format!(
                "the access point counts at most {} unserved, though {} that declared Listener \
                 Ready got none of the stream",
                plural(
                    usize::from(status.listeners_unserved),
                    "listener",
                    "listeners"
                ),
                plural(unserved.len(), "station", "stations")
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "listeners_unserved reaches {}, and {} that declared Listener Ready got none of the \
             stream",
            status.listeners_unserved,
            plural(unserved.len(), "station", "stations")
        ),
        evidence,
    )
}

/// WL-54.2: after CLASS_A_ALLOWED changes, the access point runs
/// admission again for the Class A streams it already declares toward its
/// stations: within 2 s each such declaration changes between Talker
/// Failed and Talker Advertise, or its failure code changes.
pub fn admission_rerun(air: &Air) -> Outcome {
    let wired = match wired_capture(air) {
        Ok(wired) => wired,
        Err(outcome) => return outcome,
    };
    let mut changes: Vec<(&WiredFrame, bool)> = Vec::new();
    let mut state: Option<bool> = None;
    for (frame, report) in reported(air, wired) {
        let allowed = report.class_a_allowed();
        if state.is_some_and(|known| known != allowed) {
            changes.push((frame, allowed));
        }
        state = Some(allowed);
    }
    if changes.is_empty() {
        return Outcome::inconclusive(
            "the wired capture shows no change of CLASS_A_ALLOWED: read GET_WIRELESS_STATUS, \
             then change the flag with SET_WIRELESS_CONFIG, while both captures run",
            Vec::new(),
        );
    }
    let Some(offset) = clock_offset(air, wired) else {
        return Outcome::inconclusive(
            "no ADP or AECP frame is in both captures, so their clocks cannot be aligned",
            Vec::new(),
        );
    };
    let mut declared: BTreeMap<u64, Vec<(&AirFrame, Option<u8>)>> = BTreeMap::new();
    for (frame, declaration) in declared_toward_stations(air) {
        if declaration.advertise.priority == CLASS_A_PRIORITY {
            declared
                .entry(declaration.advertise.stream_id)
                .or_default()
                .push((frame, declaration.failure));
        }
    }
    if declared.is_empty() {
        return Outcome::inconclusive(
            "the access point declares no Class A stream toward its stations",
            Vec::new(),
        );
    }
    let kind = |failure: Option<u8>| {
        failure.map_or_else(
            || "Talker Advertise".to_owned(),
            |code| format!("Talker Failed, code {code}"),
        )
    };
    let mut evidence = Vec::new();
    let mut rerun = 0;
    for (change, allowed) in &changes {
        let at = change.time + offset;
        let state = if *allowed { "set" } else { "clear" };
        for (id, list) in &declared {
            let Some((_, before)) = list.iter().rfind(|(frame, _)| frame.time < at) else {
                continue;
            };
            let mut within = list
                .iter()
                .filter(|(frame, _)| frame.time >= at && frame.time <= at + RERUN_WITHIN);
            if let Some((frame, after)) = within.find(|(_, after)| after != before) {
                rerun += 1;
                push_evidence(
                    &mut evidence,
                    seen_wired(change, format!("CLASS_A_ALLOWED made {state}")),
                );
                push_evidence(
                    &mut evidence,
                    seen(
                        frame,
                        format!(
                            "stream {} declared {}, after {}",
                            stream_name(*id),
                            kind(*after),
                            kind(*before)
                        ),
                    ),
                );
                continue;
            }
            let later = list
                .iter()
                .find(|(frame, _)| frame.time > at + RERUN_WITHIN);
            let stale = match (allowed, before) {
                (true, Some(3)) | (false, None) => later,
                _ => None,
            };
            if let Some((frame, _)) = stale {
                return Outcome::fail(
                    format!(
                        "CLASS_A_ALLOWED was made {state}, and 2 s on the access point still \
                         declares the Class A stream {} toward its stations as {}: it applies a \
                         change of the flag to streams already declared, admission run again",
                        stream_name(*id),
                        kind(*before)
                    ),
                    vec![
                        seen_wired(change, format!("CLASS_A_ALLOWED made {state}")),
                        seen(frame, format!("still {}", kind(*before))),
                    ],
                );
            }
        }
    }
    if rerun == 0 {
        return Outcome::inconclusive(
            "no Class A stream was declared toward the stations on both sides of a change of \
             CLASS_A_ALLOWED",
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "after {} of CLASS_A_ALLOWED, the Class A streams' declarations toward the stations \
             followed within 2 s",
            plural(changes.len(), "change", "changes")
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
    use atdecc::wireless::{WIRELESS_PROTOCOL_ID, WirelessCommandType};
    use atdecc::{AdpMessageType, Adpdu, AecpHeader, AecpMessageType, EntityId, VendorUniquePdu};

    use super::*;
    use crate::pics::{Pics, WirelessMode};
    use crate::verdict::Verdict;
    use crate::wireless_air::testing::*;
    use crate::wireless_capture::build::{self, Data, Direction};

    const STREAM: u64 = 0xfc01_2cfd_8000_0001;
    const SECOND_STREAM: u64 = 0xfc01_2cfd_8000_0002;
    const SECOND_MAAP: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x35]);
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
        aaf_of(STREAM)
    }

    fn aaf_of(stream: u64) -> Vec<u8> {
        let mut octets = vec![0x02, 0x81, 7, 0];
        octets.extend_from_slice(&stream.to_be_bytes());
        octets.extend_from_slice(&[0; 8]);
        octets.extend_from_slice(&96u16.to_be_bytes());
        octets.extend_from_slice(&[0, 0]);
        octets.extend_from_slice(&[0x11; 96]);
        octets
    }

    /// An MSRPDU with one Talker Advertise of the stream.
    fn talker_advertise(destination: MacAddress, priority: u8) -> Vec<u8> {
        talker_advertise_of(STREAM, destination, priority)
    }

    fn talker_advertise_of(stream: u64, destination: MacAddress, priority: u8) -> Vec<u8> {
        let mut value = stream.to_be_bytes().to_vec();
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
        for id in [
            "WL-17.1", "WL-45.1", "WL-28.1", "WL-19.1", "WL-44.1", "WL-49.1", "WL-54.2",
        ] {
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
        assert_eq!(verdict, Verdict::Pass, "{summary}");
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

    #[test]
    fn the_advertised_destination_is_restored() {
        let good = streaming(5, MAAP, 2);
        let (verdict, summary) = good.verdict(&ap(), "WL-45.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let elsewhere = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x99, 0x99]);
        let (verdict, summary) = streaming(5, elsewhere, 2).verdict(&ap(), "WL-45.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("advertised"), "{summary}");
    }

    /// Two streams from the station, each advertised with its own
    /// destination, and their wired copies: with `by_station`, both to the
    /// first stream's destination.
    fn two_streams(by_station: bool) -> Builder {
        let mut capture = bss();
        for (stream, destination) in [(STREAM, MAAP), (SECOND_STREAM, SECOND_MAAP)] {
            capture.add(
                ms(5),
                uplink(
                    NEAREST_BRIDGE,
                    0,
                    0x22ea,
                    &talker_advertise_of(stream, destination, 2),
                ),
            );
            let restored = if by_station { MAAP } else { destination };
            for index in 0..5 {
                let at = SECOND + ms(index);
                capture.add(
                    at,
                    uplink(carrier(BSSID), 2, ETHERTYPE_AVTP, &aaf_of(stream)),
                );
                let copy = build::ethernet(
                    restored,
                    STATION,
                    Some((2, 2)),
                    ETHERTYPE_AVTP,
                    &aaf_of(stream),
                );
                capture.add_wired(at + ms(1) - BEHIND, copy);
            }
        }
        capture
    }

    #[test]
    fn each_stream_is_restored_by_its_stream_id() {
        let (verdict, summary) = two_streams(false).verdict(&ap(), "WL-45.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        assert!(summary.starts_with("2 streams"), "{summary}");
        // restores-by-station
        let (verdict, summary) = two_streams(true).verdict(&ap(), "WL-45.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(
            summary.contains(&format!("{SECOND_STREAM:016x}")),
            "{summary}"
        );
    }

    /// A locally administered BSSID, its own carrier.
    const LOCAL_BSSID: MacAddress = MacAddress([0x32, 0xed, 0xa0, 0x11, 0x22, 0x33]);

    fn uplink_to_local(
        station: MacAddress,
        destination: MacAddress,
        ethertype: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Uplink,
            bssid: LOCAL_BSSID,
            station,
            other: destination,
            tid: 0,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ethertype, None, payload)
    }

    /// The station streams to the BSSID, a stream it advertised; another
    /// station sends frames of the same stream to the BSSID, which, with
    /// `taken`, also leave with the advertised destination.
    fn bssid_traffic(taken: bool) -> Builder {
        let mut capture = Builder::default();
        capture.add(0, build::beacon(LOCAL_BSSID, 0, 1, &[]));
        capture.add(0, uplink_to_local(STATION, WIRED, 0x0800, &[0x45]));
        capture.add(
            12 * SECOND,
            uplink_to_local(STATION, WIRED, 0x0800, &[0x45]),
        );
        let filler = build::ethernet(WIRED, CONTROLLER, None, 0x0800, &[0x45]);
        capture.add_wired(-BEHIND, filler.clone());
        capture.add_wired(12 * SECOND - BEHIND, filler);
        capture.add(
            ms(5),
            uplink_to_local(STATION, NEAREST_BRIDGE, 0x22ea, &talker_advertise(MAAP, 2)),
        );
        for index in 0..5 {
            let at = SECOND + ms(index);
            capture.add(
                at,
                uplink_to_local(STATION, LOCAL_BSSID, ETHERTYPE_AVTP, &aaf()),
            );
            capture.add_wired(
                at + ms(1) - BEHIND,
                build::ethernet(MAAP, STATION, Some((2, 2)), ETHERTYPE_AVTP, &aaf()),
            );
            let stray = at + ms(50);
            capture.add(
                stray,
                uplink_to_local(OTHER_STATION, LOCAL_BSSID, ETHERTYPE_AVTP, &aaf()),
            );
            if taken {
                capture.add_wired(
                    stray + ms(1) - BEHIND,
                    build::ethernet(MAAP, OTHER_STATION, Some((2, 2)), ETHERTYPE_AVTP, &aaf()),
                );
            }
        }
        capture
    }

    #[test]
    fn bssid_carrier_frames_go_by_stream_and_advertiser() {
        let mut pics = ap();
        pics.wireless.mac = LOCAL_BSSID.to_string();
        pics.wireless.bssid_carrier = true;
        let (verdict, summary) = bssid_traffic(false).verdict(&pics, "WL-46.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // bssid-traffic-taken-as-carrier
        let (verdict, summary) = bssid_traffic(true).verdict(&pics, "WL-46.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("did not advertise"), "{summary}");
        let (verdict, _) = streaming(5, MAAP, 2).verdict(&ap(), "WL-46.1");
        assert_eq!(verdict, Verdict::NotApplicable);
    }

    /// The access point's MAC address on its wired port.
    const AP_WIRED: MacAddress = MacAddress([0x30, 0xed, 0xa0, 0x11, 0x22, 0x30]);
    const AP_ENTITY: u64 = 0x30ed_a0ff_fe11_2230;

    /// The access point's response, from its wired port, to a status query
    /// command of `command`, carrying `data`.
    fn wireless_response(command: WirelessCommandType, unsolicited: bool, data: &[u8]) -> Vec<u8> {
        let mut payload = (command.0 | if unsolicited { 0x8000 } else { 0 })
            .to_be_bytes()
            .to_vec();
        payload.extend_from_slice(data);
        let response = VendorUniquePdu {
            header: AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: 0,
                target_entity_id: EntityId(AP_ENTITY),
                controller_entity_id: EntityId(CONTROLLER_ENTITY),
                sequence_id: 1,
            },
            protocol_id: WIRELESS_PROTOCOL_ID,
            payload: &payload,
        };
        let mut octets = vec![0; 256];
        let length = response.encode(&mut octets).unwrap();
        octets.truncate(length);
        build::ethernet(CONTROLLER, AP_WIRED, None, ETHERTYPE_AVTP, &octets)
    }

    /// GET_WIRELESS_STATUS of an access point with `listeners_unserved` and
    /// CLASS_A_ALLOWED as `class_a`.
    fn status_report(listeners_unserved: u8, class_a: bool) -> Vec<u8> {
        let mut status = WirelessStatus::decode(&[0; WirelessStatus::LEN]).unwrap();
        status.interface = 1;
        status.flags = if class_a {
            WirelessFlags(WirelessFlags::ACCESS_POINT.0 | WirelessFlags::CLASS_A_ALLOWED.0)
        } else {
            WirelessFlags::ACCESS_POINT
        };
        status.listeners_unserved = listeners_unserved;
        wireless_response(
            WirelessCommandType::GET_WIRELESS_STATUS,
            false,
            &status.to_bytes(),
        )
    }

    /// A SET_WIRELESS_CONFIG response with CLASS_A_ALLOWED as `class_a`.
    fn config_report(class_a: bool) -> Vec<u8> {
        let flags = if class_a {
            WirelessConfigFlags::CLASS_A_ALLOWED.0
        } else {
            0
        };
        wireless_response(
            WirelessCommandType::SET_WIRELESS_CONFIG,
            false,
            &[0, 1, flags, 0, 0, 0],
        )
    }

    /// An MSRPDU in which a station declares Listener Ready for the stream.
    fn listener_ready_pdu() -> Vec<u8> {
        let mut vectors = 1u16.to_be_bytes().to_vec();
        vectors.extend_from_slice(&STREAM.to_be_bytes());
        vectors.push(36);
        vectors.push(2 << 6);
        vectors.extend_from_slice(&[0, 0]);
        let mut octets = vec![0, 3, 8];
        octets.extend_from_slice(&(vectors.len() as u16).to_be_bytes());
        octets.extend_from_slice(&vectors);
        octets.extend_from_slice(&[0, 0]);
        octets
    }

    fn uplink_from(
        station: MacAddress,
        destination: MacAddress,
        ethertype: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Uplink,
            bssid: BSSID,
            station,
            other: destination,
            tid: 0,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ethertype, None, payload)
    }

    /// Two stations declare Listener Ready for a wired talker's stream at
    /// 1 s; the access point serves only the first, and reports
    /// `listeners_unserved` at 5 s.
    fn one_unserved(listeners_unserved: u8) -> Builder {
        let mut capture = bss();
        for station in [STATION, OTHER_STATION] {
            capture.add(
                SECOND,
                uplink_from(station, NEAREST_BRIDGE, 0x22ea, &listener_ready_pdu()),
            );
        }
        for index in 0..40 {
            let at = ms(250) * index + ms(3);
            capture.add_wired(
                at - BEHIND,
                build::ethernet(MAAP, WIRED, Some((2, 2)), ETHERTYPE_AVTP, &aaf()),
            );
            if at > ms(1200) {
                capture.add(at + ms(1), downlink(STATION, WIRED, &aaf()));
            }
        }
        capture.add_wired(
            5 * SECOND - BEHIND,
            status_report(listeners_unserved, false),
        );
        capture
    }

    #[test]
    fn unserved_listeners_are_counted() {
        let (verdict, summary) = one_unserved(1).verdict(&ap(), "WL-44.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // unserved-not-counted
        let (verdict, summary) = one_unserved(0).verdict(&ap(), "WL-44.1");
        assert_eq!(verdict, Verdict::Warn);
        assert!(summary.contains("at most 0"), "{summary}");
        let (verdict, summary) = one_unserved(0xff).verdict(&ap(), "WL-44.1");
        assert_eq!(verdict, Verdict::Warn);
        assert!(summary.contains("not known"), "{summary}");
        let mut silent = one_unserved(1);
        silent.wired.retain(|(_, frame)| {
            !frame
                .windows(8)
                .any(|window| window == AP_ENTITY.to_be_bytes())
        });
        let (verdict, _) = silent.verdict(&ap(), "WL-44.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    /// An MSRPDU declaring Talker Failed for the stream with `code`.
    fn talker_failed(priority: u8, code: u8) -> Vec<u8> {
        let mut value = STREAM.to_be_bytes().to_vec();
        value.extend_from_slice(&MAAP.0);
        value.extend_from_slice(&2u16.to_be_bytes());
        value.extend_from_slice(&224u16.to_be_bytes());
        value.extend_from_slice(&1u16.to_be_bytes());
        value.push(priority << 5);
        value.extend_from_slice(&[0, 0, 0x7a, 0x12]);
        value.extend_from_slice(&[0x80, 0, 0x30, 0xed, 0xa0, 0x11, 0x22, 0x30]);
        value.push(code);
        let mut vectors = 1u16.to_be_bytes().to_vec();
        vectors.extend_from_slice(&value);
        vectors.extend_from_slice(&[36, 0, 0]);
        let mut octets = vec![0, 2, 34];
        octets.extend_from_slice(&(vectors.len() as u16).to_be_bytes());
        octets.extend_from_slice(&vectors);
        octets.extend_from_slice(&[0, 0]);
        octets
    }

    /// A wired talker's stream advertised at `priority`, and the access
    /// point's Talker Failed with `code` toward its stations.
    fn failed_toward_stations(priority: u8, code: u8) -> Builder {
        let mut capture = bss();
        capture.add_wired(
            ms(500) - BEHIND,
            build::ethernet(
                NEAREST_BRIDGE,
                WIRED,
                None,
                0x22ea,
                &talker_advertise(MAAP, priority),
            ),
        );
        for index in 1..4 {
            let failed = talker_failed(priority, code);
            capture.add(SECOND * index, downlink_msrp(&failed));
        }
        capture
    }

    fn downlink_msrp(payload: &[u8]) -> Vec<u8> {
        let fields = Data {
            direction: Direction::Downlink,
            bssid: BSSID,
            station: NEAREST_BRIDGE,
            other: BSSID,
            tid: 0,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, 0x22ea, None, payload)
    }

    #[test]
    fn talker_failed_codes_follow_the_class() {
        let pics = ap();
        let (verdict, summary) = failed_toward_stations(3, 3).verdict(&pics, "WL-49.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // class-a-failed-as-bandwidth
        let (verdict, summary) = failed_toward_stations(3, 1).verdict(&pics, "WL-49.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("does not admit Class A"), "{summary}");
        let (verdict, summary) = failed_toward_stations(2, 1).verdict(&pics, "WL-49.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, _) = failed_toward_stations(2, 3).verdict(&pics, "WL-49.1");
        assert_eq!(verdict, Verdict::Fail);
        let mut no_wired = failed_toward_stations(3, 3);
        no_wired.wired.clear();
        let (verdict, _) = no_wired.verdict(&pics, "WL-49.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    /// CLASS_A_ALLOWED read clear at 2 s and set at 6 s, with ADP crossing
    /// to align the clocks; the Class A stream declared Failed, code 3,
    /// every 2 s from 1 s, and after the change Advertise, or with `stuck`
    /// Failed still.
    fn class_a_change(stuck: bool) -> Builder {
        let mut capture = bss();
        for index in 1..=5u32 {
            let at = 2 * SECOND * i128::from(index);
            let station_adp = adp(STATION_ENTITY, index);
            capture.add(at, uplink(ADP_GROUP, 0, ETHERTYPE_AVTP, &station_adp));
            capture.add_wired(
                at + ms(2) - BEHIND,
                build::ethernet(ADP_GROUP, STATION, None, ETHERTYPE_AVTP, &station_adp),
            );
        }
        capture.add_wired(2 * SECOND - BEHIND, status_report(0, false));
        capture.add_wired(6 * SECOND - BEHIND, config_report(true));
        for index in 0..6 {
            let at = SECOND + 2 * SECOND * index;
            let declaration = if at < 6 * SECOND || stuck {
                talker_failed(3, 3)
            } else {
                talker_advertise(MAAP, 3)
            };
            capture.add(at, downlink_msrp(&declaration));
        }
        capture.add(
            6 * SECOND + ms(300),
            downlink_msrp(&if stuck {
                talker_failed(3, 3)
            } else {
                talker_advertise(MAAP, 3)
            }),
        );
        capture
    }

    #[test]
    fn a_class_a_change_reruns_admission() {
        let (verdict, summary) = class_a_change(false).verdict(&ap(), "WL-54.2");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, summary) = class_a_change(true).verdict(&ap(), "WL-54.2");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("still declares"), "{summary}");
        let (verdict, _) = streaming(5, MAAP, 2).verdict(&ap(), "WL-54.2");
        assert_eq!(verdict, Verdict::Inconclusive);
    }
}
