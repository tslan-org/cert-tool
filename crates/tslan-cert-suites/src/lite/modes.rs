//! AVB Lite's modes: the Endpoint Declaration TLV, the fallback and the
//! beacon after it, the GET_LITE_STATUS a registered controller is sent,
//! the configuration a restart keeps, and the media VLAN (LITE-09 to
//! LITE-14, LITE-17).

use ::atdecc::lite::{LiteCommandType, LiteMessage};
use ::atdecc::{AecpMessageType, EntityId, VendorUniquePdu};
use avb_mrp::mrpdu;
use gptp::Message;
use tslan_cert_engine::lite::{PDELAY_DESTINATION, beacon, msrp, untag};
use tslan_cert_engine::restart;
use tslan_cert_engine::{Frame, OperatorTask, Received};

use crate::entity_model::deregister;

use super::*;

/// The Endpoint Declaration TLV's type in the profile, and the type its
/// earlier revisions used, which an endpoint still recognizes.
const CURRENT_TLV_TYPE: u16 = 0x8000;
const OLDER_TLV_TYPE: u16 = 0x0003;

/// Where a Pdelay_Req's TLVs start.
const PDELAY_LENGTH: usize = 54;

/// The ethertype of MSRP.
const ETHERTYPE_MSRP: u16 = 0x22ea;

/// The fallback reasons GET_LITE_STATUS reports (profile 2.4).
const REASON_ENDPOINT_TLV: u8 = 1;
const REASON_CONFIGURED: u8 = 4;

/// Whether `tlvs` hold the Endpoint Declaration TLV with type `tlv_type`.
fn endpoint_tlv_typed(tlvs: &[u8], tlv_type: u16) -> bool {
    let mut at = 0;
    while let Some(head) = tlvs.get(at..at + 4) {
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let Some(body) = tlvs.get(at + 4..at + 4 + size) else {
            return false;
        };
        if kind == tlv_type && body.len() >= 7 && body[..7] == gptp::lite::ENDPOINT_TLV[4..11] {
            return true;
        }
        at += 4 + size;
    }
    false
}

/// The beacon with its Endpoint Declaration TLV under the older type.
fn older_beacon(source: MacAddress, sequence: u16) -> Frame {
    let mut frame = beacon(source, sequence);
    if let Some(kind) = frame.payload.get_mut(PDELAY_LENGTH..PDELAY_LENGTH + 2) {
        kind.copy_from_slice(&OLDER_TLV_TYPE.to_be_bytes());
    }
    frame
}

/// A `Pdelay_Req` the DUT sent: when, its sequenceId, where to, and
/// whether it carries the Endpoint Declaration TLV of type 0x8000.
#[derive(Debug, Clone, Copy)]
struct RequestSeen {
    time: Nanos,
    sequence: u16,
    destination: MacAddress,
    declares: bool,
}

/// The DUT's `Pdelay_Req` in a frame, if it is one.
fn request_seen(received: &Received, dut: MacAddress) -> Option<RequestSeen> {
    if received.frame.source != dut {
        return None;
    }
    let inner = untag(&received.frame)?;
    if inner.ethertype != gptp::ETHERTYPE_GPTP {
        return None;
    }
    let message = Message::decode(inner.payload).ok()?;
    if message.message_type() != MessageType::PdelayReq {
        return None;
    }
    Some(RequestSeen {
        time: received.time,
        sequence: message.header.sequence_id,
        destination: received.frame.destination,
        declares: endpoint_tlv_typed(message.tlvs, CURRENT_TLV_TYPE),
    })
}

/// The MSRP Talker and Listener declarations in a frame from the DUT, as
/// words for the evidence: withdrawals and Domains left out.
fn msrp_reservations(received: &Received, dut: MacAddress) -> Vec<String> {
    if received.frame.source != dut || received.frame.ethertype != ETHERTYPE_MSRP {
        return Vec::new();
    }
    mrpdu::decode(&received.frame.payload, &msrp::FORMAT)
        .values
        .into_iter()
        .filter(|value| {
            matches!(
                value.attribute_type,
                msrp::attribute::TALKER_ADVERTISE
                    | msrp::attribute::TALKER_FAILED
                    | msrp::attribute::LISTENER
            ) && matches!(
                value.event,
                MrpEvent::New | MrpEvent::JoinIn | MrpEvent::JoinMt
            )
        })
        .map(|value| {
            let kind = match value.attribute_type {
                msrp::attribute::TALKER_ADVERTISE => "Talker Advertise",
                msrp::attribute::TALKER_FAILED => "Talker Failed",
                _ => "Listener",
            };
            let stream = value
                .value
                .get(..8)
                .and_then(|bytes| bytes.try_into().ok())
                .map_or(0, u64::from_be_bytes);
            format!("{kind} {:?} for stream {stream:016x}", value.event)
        })
        .collect()
}

/// GET_LITE_STATUS, or the outcome when it cannot be read.
fn lite_status(
    controller: &mut LiteController,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<LiteStatus, Outcome>, HarnessError> {
    match controller.status(atdecc, harness, 0) {
        Ok(status) => {
            evidence.push(note(
                harness.now(),
                format!(
                    "GET_LITE_STATUS: flags {:#04x}, fallback_reason {}, media VLAN {}",
                    status.flags.0, status.fallback_reason.0, status.media_vlan_id
                ),
            ));
            Ok(Ok(status))
        }
        Err(error) => unreadable(error, core::mem::take(evidence)).map(Err),
    }
}

/// Whether a status reports AVB Lite active.
fn active(status: &LiteStatus) -> bool {
    status.flags.contains(LiteFlags::ACTIVE)
}

/// How long to watch the DUT's `Pdelay_Req` to tell gPTP's, 1 s apart,
/// from beacons, 3 s apart: gPTP sends at least 3 in it, beacons 2 at most.
const CADENCE_WATCH: Nanos = 4 * SECOND;
const MOST_BEACONS: usize = 2;

/// Whether the DUT still asks for peer delay at gPTP's pace while `peer`
/// answers nothing, as a DUT that has not fallen back does, and how many
/// `Pdelay_Req` it sent: what shows a fallback that GET_LITE_STATUS does
/// not report.
fn still_gptp(
    peer: &mut LitePeer,
    harness: &mut dyn Harness,
    dut: MacAddress,
) -> Result<(bool, usize), HarnessError> {
    let start = harness.now();
    let mut requests = 0;
    peer.run_until(harness, start + CADENCE_WATCH, &mut |event| {
        if let LiteEvent::Frame(received) = event
            && request_seen(received, dut).is_some()
        {
            requests += 1;
        }
        Control::Continue
    })?;
    Ok((requests > MOST_BEACONS, requests))
}

/// The note when the DUT's requests show a fallback its status does not.
fn unreported(harness: &dyn Harness, requests: usize) -> Evidence {
    note(
        harness.now(),
        format!(
            "{} in {} s, no faster than beacons, though GET_LITE_STATUS does not report AVB \
             Lite; LITE-05.1 judges what it reports",
            plural(requests, "Pdelay_Req", "Pdelay_Req"),
            CADENCE_WATCH / SECOND
        ),
    )
}

/// LITE-09.1: the Endpoint Declaration TLV in each Pdelay message the DUT
/// sends, and the older type of it from a neighbor.
pub(super) fn endpoint_tlv(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 4 * SECOND;
    const SETTLE: Nanos = 1500 * MILLISECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(
        up,
        "link up; tslan-cert answers each Pdelay_Req and asks for its own, as a gPTP neighbor",
    ));
    let mut seen: Vec<(Nanos, MessageType, bool)> = Vec::new();
    peer.run_until(harness, up + WATCH, &mut |event| {
        if let PeerEvent::Message { message, time } = event {
            let message_type = message.message_type();
            if matches!(
                message_type,
                MessageType::PdelayReq | MessageType::PdelayResp | MessageType::PdelayRespFollowUp
            ) {
                seen.push((
                    *time,
                    message_type,
                    endpoint_tlv_typed(message.tlvs, CURRENT_TLV_TYPE),
                ));
            }
        }
        Control::Continue
    })?;
    if let Some((time, message_type, _)) = seen.iter().find(|(_, _, declares)| !declares) {
        let name = message_name(*message_type);
        evidence.push(note(
            *time,
            format!("a {name} with no Endpoint Declaration TLV"),
        ));
        return Ok(Outcome::fail(
            format!(
                "sent a {name} without the Endpoint Declaration TLV of type 0x8000, which every \
                 Pdelay message of an AVB Lite endpoint carries"
            ),
            evidence,
        ));
    }
    let kinds = [
        MessageType::PdelayReq,
        MessageType::PdelayResp,
        MessageType::PdelayRespFollowUp,
    ];
    if let Some(missing) = kinds.iter().find(|kind| {
        !seen
            .iter()
            .any(|(_, message_type, _)| message_type == *kind)
    }) {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent no {} in {} s to check",
                message_name(*missing),
                WATCH / SECOND
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!(
            "{} Pdelay messages, each with the TLV of type 0x8000",
            seen.len()
        ),
    ));

    // A neighbor that has fallen back, sending the TLV under its older type.
    let sent = harness.send(0, &older_beacon(harness.mac(0), 0x4000))?;
    evidence.push(note(
        sent,
        "tslan-cert sends a beacon whose Endpoint Declaration TLV has the older type, 0x0003",
    ));
    let mut lite = LitePeer::new(harness, 0);
    lite.run_until(harness, sent + SETTLE, &mut |_| Control::Continue)?;
    let status = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if active(&status) && status.fallback_reason.0 != REASON_ENDPOINT_TLV {
        return Ok(Outcome::fail(
            format!(
                "{} s after a beacon with the TLV of type 0x0003 reports AVB Lite for reason {}, \
                 not 1, the Endpoint Declaration TLV",
                seconds(SETTLE),
                status.fallback_reason.0
            ),
            evidence,
        ));
    }
    if !active(&status) {
        let (gptp, requests) = still_gptp(&mut lite, harness, dut)?;
        if gptp {
            return Ok(Outcome::fail(
                format!(
                    "sent {} in {} s after a beacon with the TLV of type 0x0003, at gPTP's pace, \
                     and does not report AVB Lite: it does not recognize the older type",
                    plural(requests, "Pdelay_Req", "Pdelay_Req"),
                    CADENCE_WATCH / SECOND
                ),
                evidence,
            ));
        }
        evidence.push(unreported(harness, requests));
    }
    Ok(Outcome::pass(
        format!(
            "{} Pdelay messages carried the TLV of type 0x8000, and the TLV of type 0x0003 made \
             it fall back",
            seen.len()
        ),
        evidence,
    ))
}

/// LITE-10.1: when the DUT falls back, what it reserves after, and how
/// long the fallback holds.
pub(super) fn fallback_conditions(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    /// The unanswered requests the profile waits for (2.2, condition 2).
    const LEAST_UNANSWERED: usize = 9;
    /// Requests after which a DUT that has not fallen back fails.
    const MOST_REQUESTS: usize = 14;
    const SILENT_FOR: Nanos = 25 * SECOND;
    const NEIGHBOR_FOR: Nanos = 8 * SECOND;
    /// A gap between the DUT's requests that beacons leave and gPTP's do
    /// not: the fallback, where GET_LITE_STATUS does not show it.
    const BEACON_GAP: Nanos = 2 * SECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };

    // A silent link: nothing answers, nothing beacons.
    let mut peer = LitePeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(
        up,
        "link up; tslan-cert answers nothing and sends no beacon",
    ));
    let mut requests: Vec<Nanos> = Vec::new();
    let mut reservations: Vec<(Nanos, String)> = Vec::new();
    let mut fell_back: Option<(Nanos, usize, Option<u8>)> = None;
    while fell_back.is_none() && requests.len() < MOST_REQUESTS && harness.now() < up + SILENT_FOR {
        let before = requests.len();
        peer.run_until(harness, up + SILENT_FOR, &mut |event| {
            if let LiteEvent::Frame(received) = event {
                for reservation in msrp_reservations(received, dut) {
                    reservations.push((received.time, reservation));
                }
                if request_seen(received, dut).is_some() {
                    requests.push(received.time);
                    return Control::Stop;
                }
            }
            Control::Continue
        })?;
        if requests.len() == before {
            break;
        }
        let count = requests.len();
        let paced = count >= 2 && requests[count - 1] - requests[count - 2] >= BEACON_GAP;
        let status = match controller.status(&mut atdecc, harness, 0) {
            Ok(status) => status,
            Err(error) => return unreadable(error, evidence),
        };
        if active(&status) {
            fell_back = Some((requests[count - 1], count, Some(status.fallback_reason.0)));
        } else if paced {
            fell_back = Some((requests[count - 2], count - 1, None));
        }
    }
    let Some((fallback, count, reason)) = fell_back else {
        if requests.len() >= MOST_REQUESTS {
            return Ok(Outcome::fail(
                format!(
                    "sent {} Pdelay_Req with none answered and did not fall back to AVB Lite",
                    requests.len()
                ),
                evidence,
            ));
        }
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent {} Pdelay_Req in {} s and did not fall back",
                requests.len(),
                SILENT_FOR / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(
        fallback,
        match reason {
            Some(reason) => {
                format!("GET_LITE_STATUS reports ACTIVE, reason {reason}, after Pdelay_Req {count}")
            }
            None => format!(
                "after Pdelay_Req {count} the next came {} s or more later, as beacons do, though \
                 GET_LITE_STATUS does not report AVB Lite; LITE-05.1 judges what it reports",
                BEACON_GAP / SECOND
            ),
        },
    ));
    if count < LEAST_UNANSWERED {
        return Ok(Outcome::fail(
            format!(
                "fell back after {} with no answer, before the 9 the profile waits for",
                plural(count, "Pdelay_Req", "Pdelay_Req")
            ),
            evidence,
        ));
    }

    // A gPTP neighbor now: the DUT stays in AVB Lite, reserving nothing.
    let mut neighbor = GptpPeer::new(harness, 0);
    let asked = harness.now();
    evidence.push(note(
        asked,
        "tslan-cert answers and asks as a gPTP neighbor, without the TLV",
    ));
    let mut answers: Vec<Nanos> = Vec::new();
    neighbor.run_until(harness, asked + NEIGHBOR_FOR, &mut |event| {
        match event {
            PeerEvent::Other { received } => {
                for reservation in msrp_reservations(received, dut) {
                    reservations.push((received.time, reservation));
                }
            }
            PeerEvent::Message { message, time }
                if message.message_type() == MessageType::PdelayResp =>
            {
                answers.push(*time);
            }
            _ => {}
        }
        Control::Continue
    })?;
    if let Some((time, reservation)) = reservations.iter().find(|(time, _)| *time >= fallback) {
        evidence.push(note(*time, format!("MSRP: {reservation}")));
        return Ok(Outcome::fail(
            format!(
                "declared {reservation} in MSRP {:.1} s after falling back; AVB Lite makes no \
                 MSRP reservation",
                seconds(*time - fallback)
            ),
            evidence,
        ));
    }
    let status = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if !active(&status) {
        let Some(answer) = answers.first() else {
            evidence.push(note(
                harness.now(),
                "it answered none of the neighbor's Pdelay_Req, though GET_LITE_STATUS does not \
                 report AVB Lite; LITE-05.1 judges what it reports",
            ));
            return fallback_holds(
                harness,
                &mut atdecc,
                &mut controller,
                neighbor,
                dut,
                count,
                evidence,
            );
        };
        evidence.push(note(*answer, "the DUT answers a Pdelay_Req, as gPTP does"));
        return Ok(Outcome::fail(
            format!(
                "left AVB Lite within {} s of a gPTP neighbor appearing, with the link up all \
                 along; the fallback holds until the next link-up",
                NEIGHBOR_FOR / SECOND
            ),
            evidence,
        ));
    }
    fallback_holds(
        harness,
        &mut atdecc,
        &mut controller,
        neighbor,
        dut,
        count,
        evidence,
    )
}

/// LITE-10.1 from the link coming up again: back to gPTP, then a late
/// beacon makes the DUT fall back again.
fn fallback_holds(
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    controller: &mut LiteController,
    mut neighbor: GptpPeer,
    dut: MacAddress,
    count: usize,
    mut evidence: Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const UP_SETTLE: Nanos = 3 * SECOND;
    /// When, after the link comes up, the beacon starts: past the 10 s an
    /// endpoint may take to settle, as the conditions hold all the time
    /// the link is up.
    const LATE_BEACON: Nanos = 12 * SECOND;
    const BEACON_SETTLE: Nanos = 1500 * MILLISECOND;

    // The link comes up again with the neighbor on it.
    neighbor.cycle_link(harness, 2 * SECOND)?;
    let again = harness.now();
    evidence.push(note(again, "link up again, the gPTP neighbor on it"));
    neighbor.run_until(harness, again + UP_SETTLE, &mut |_| Control::Continue)?;
    let status = match lite_status(controller, atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if active(&status) {
        return Ok(Outcome::fail(
            format!(
                "still reports AVB Lite {} s after the link came up again with a gPTP neighbor \
                 answering; the fallback lasts until the next link-up",
                UP_SETTLE / SECOND
            ),
            evidence,
        ));
    }

    // Late on the same link, the beacon: the conditions hold all along.
    neighbor.run_until(harness, again + LATE_BEACON, &mut |_| Control::Continue)?;
    let mut lite = LitePeer::new(harness, 0);
    lite.start_beacons(harness);
    let beaconed = harness.now();
    evidence.push(note(
        beaconed,
        format!(
            "tslan-cert stops gPTP and sends the beacon, {} s after the link came up",
            LATE_BEACON / SECOND
        ),
    ));
    lite.run_until(harness, beaconed + BEACON_SETTLE, &mut |_| {
        Control::Continue
    })?;
    let status = match lite_status(controller, atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if active(&status) && status.fallback_reason.0 != REASON_ENDPOINT_TLV {
        return Ok(Outcome::fail(
            format!(
                "fell back for reason {}, not 1, on a beacon {} s after link-up",
                status.fallback_reason.0,
                LATE_BEACON / SECOND
            ),
            evidence,
        ));
    }
    if !active(&status) {
        let (gptp, requests) = still_gptp(&mut lite, harness, dut)?;
        if gptp {
            return Ok(Outcome::fail(
                format!(
                    "did not fall back on a beacon {} s after link-up: it sent {} in the {} s \
                     after, at gPTP's pace, and does not report AVB Lite; it weighs the \
                     conditions as long as the link is up",
                    LATE_BEACON / SECOND,
                    plural(requests, "Pdelay_Req", "Pdelay_Req"),
                    CADENCE_WATCH / SECOND
                ),
                evidence,
            ));
        }
        evidence.push(unreported(harness, requests));
    }
    Ok(Outcome::pass(
        format!(
            "fell back after {count} unanswered Pdelay_Req, reserved nothing in MSRP, held AVB \
             Lite until the next link-up, and fell back again on a beacon {} s after it",
            LATE_BEACON / SECOND
        ),
        evidence,
    ))
}

/// LITE-11.1: with a gPTP neighbor, the DUT stays in standard AVB.
pub(super) fn stays_standard(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 55 * SECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    if let Err(error) = atdecc.entity(harness, 0) {
        return unreadable(error, evidence);
    }
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(
        up,
        "link up; tslan-cert answers and asks as a gPTP neighbor, as a bridge's port does",
    ));
    peer.run_until(harness, up + WATCH, &mut |_| Control::Continue)?;
    let status = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if !active(&status) {
        return Ok(Outcome::pass(
            format!(
                "stayed in standard AVB for {} s beside a gPTP neighbor",
                WATCH / SECOND
            ),
            evidence,
        ));
    }
    if status.fallback_reason.0 == REASON_CONFIGURED {
        return Ok(Outcome::pass(
            "runs AVB Lite as it was configured to (reason 4), which the requirement allows",
            evidence,
        ));
    }
    Ok(Outcome::new(
        tslan_cert_engine::Verdict::Warn,
        format!(
            "fell back to AVB Lite with reason {} within {} s, beside a gPTP neighbor that met \
             none of the fallback conditions",
            status.fallback_reason.0,
            WATCH / SECOND
        ),
        evidence,
    ))
}

/// The DUT's `Pdelay_Req` since `from`, in a list of them.
fn after(requests: &[RequestSeen], from: Nanos) -> Vec<RequestSeen> {
    requests
        .iter()
        .filter(|request| request.time >= from)
        .copied()
        .collect()
}

/// The first break in a run of sequenceIds that must go up by one each,
/// from `previous`: the request it is in, and the one expected.
fn sequence_break(previous: u16, requests: &[RequestSeen]) -> Option<(RequestSeen, u16)> {
    let mut expected = previous.wrapping_add(1);
    for request in requests {
        if request.sequence != expected {
            return Some((*request, expected));
        }
        expected = expected.wrapping_add(1);
    }
    None
}

/// The first gap between beacons, from the second on, outside 3 s give
/// or take 0.5 s: the beacon after it, and the gap.
fn spacing_break(beacons: &[RequestSeen]) -> Option<(RequestSeen, Nanos)> {
    const SLACK: Nanos = 500 * MILLISECOND;
    beacons.windows(2).skip(1).find_map(|pair| {
        let gap = pair[1].time - pair[0].time;
        (gap.abs_diff(3 * SECOND) > SLACK.unsigned_abs()).then_some((pair[1], gap))
    })
}

/// LITE-12.1: the beacon after the fallback, answered and not.
pub(super) fn beacons(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const BEFORE: Nanos = 3500 * MILLISECOND;
    const WATCH: Nanos = 10_500 * MILLISECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let mut peer = LitePeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(up, "link up; tslan-cert answers nothing"));
    let mut requests: Vec<RequestSeen> = Vec::new();
    peer.run_until(harness, up + BEFORE, &mut |event| {
        if let LiteEvent::Frame(received) = event
            && let Some(request) = request_seen(received, dut)
        {
            requests.push(request);
        }
        Control::Continue
    })?;
    let Some(last) = requests.last().copied() else {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent no Pdelay_Req in {} s of link-up",
                seconds(BEFORE)
            ),
            evidence,
        ));
    };
    peer.start_beacons(harness);
    let beaconed = harness.now();
    evidence.push(note(
        beaconed,
        format!(
            "tslan-cert sends the beacon, the DUT's last Pdelay_Req having had sequenceId {}",
            last.sequence
        ),
    ));
    peer.run_until(harness, beaconed + WATCH, &mut |event| {
        if let LiteEvent::Frame(received) = event
            && let Some(request) = request_seen(received, dut)
        {
            requests.push(request);
        }
        Control::Continue
    })?;
    let sent = after(&requests, beaconed);
    if let Some(outcome) = check_beacons(&sent, last.sequence, "unanswered", &mut evidence) {
        let unexplained = not_in_lite(&mut controller, &mut atdecc, harness, &outcome.evidence)?;
        return Ok(unexplained.unwrap_or(outcome));
    }
    let Some(last_beacon) = sent.last().copied() else {
        return Ok(Outcome::inconclusive("no beacon to go on from", evidence));
    };

    // The same, each beacon answered as a gPTP neighbor would.
    let mut neighbor = GptpPeer::new(harness, 0);
    neighbor.faults.no_requests = true;
    let answering = harness.now();
    evidence.push(note(
        answering,
        "tslan-cert answers each beacon with Pdelay_Resp and its Follow_Up",
    ));
    let mut answered: Vec<RequestSeen> = Vec::new();
    neighbor.run_until(harness, answering + WATCH, &mut |event| {
        if let PeerEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
        {
            answered.push(RequestSeen {
                time: *time,
                sequence: message.header.sequence_id,
                destination: PDELAY_DESTINATION,
                declares: endpoint_tlv_typed(message.tlvs, CURRENT_TLV_TYPE),
            });
        }
        Control::Continue
    })?;
    if let Some(outcome) = check_beacons(&answered, last_beacon.sequence, "answered", &mut evidence)
    {
        return Ok(outcome);
    }
    Ok(Outcome::pass(
        format!(
            "sent {} beacons 3 s apart to 01:80:C2:00:00:0E with the TLV, their sequenceId \
             going on from its gPTP Pdelay_Req, answered or not",
            sent.len() + answered.len()
        ),
        evidence,
    ))
}

/// The outcome when the DUT's beacons over one stretch break a rule of
/// profile 2.3, or `None` when they keep them.
fn check_beacons(
    sent: &[RequestSeen],
    previous: u16,
    stretch: &str,
    evidence: &mut Vec<Evidence>,
) -> Option<Outcome> {
    const LEAST_BEACONS: usize = 3;
    if sent.len() < LEAST_BEACONS {
        return Some(Outcome::fail(
            format!(
                "sent {} in 10.5 s {stretch}, not one every 3 s",
                plural(sent.len(), "beacon", "beacons")
            ),
            core::mem::take(evidence),
        ));
    }
    if let Some(request) = sent
        .iter()
        .find(|request| request.destination != PDELAY_DESTINATION)
    {
        evidence.push(note(
            request.time,
            format!("a beacon to {}", request.destination),
        ));
        return Some(Outcome::fail(
            format!(
                "sent a beacon to {}, not 01:80:C2:00:00:0E",
                request.destination
            ),
            core::mem::take(evidence),
        ));
    }
    if let Some(request) = sent.iter().find(|request| !request.declares) {
        evidence.push(note(
            request.time,
            "a beacon with no Endpoint Declaration TLV",
        ));
        return Some(Outcome::fail(
            "sent a beacon without the Endpoint Declaration TLV of type 0x8000",
            core::mem::take(evidence),
        ));
    }
    if let Some((request, expected)) = sequence_break(previous, sent) {
        evidence.push(note(
            request.time,
            format!("a beacon with sequenceId {}", request.sequence),
        ));
        return Some(Outcome::fail(
            format!(
                "sent a beacon {stretch} with sequenceId {}, not {expected}: the beacon goes on \
                 from the sequenceId of its gPTP Pdelay_Req",
                request.sequence
            ),
            core::mem::take(evidence),
        ));
    }
    if let Some((request, gap)) = spacing_break(sent) {
        evidence.push(note(
            request.time,
            format!("{:.2} s after the one before", seconds(gap)),
        ));
        return Some(Outcome::fail(
            format!(
                "sent beacons {:.2} s apart {stretch}, not every 3 s",
                seconds(gap)
            ),
            core::mem::take(evidence),
        ));
    }
    evidence.push(note(
        sent[sent.len() - 1].time,
        format!("{} beacons {stretch}, in order and 3 s apart", sent.len()),
    ));
    None
}

/// An unsolicited GET_LITE_STATUS to `controller` in a frame, if the frame
/// holds one.
fn unsolicited_status(frame: &Frame, controller: EntityId) -> Option<LiteStatus> {
    let inner = untag(frame)?;
    if inner.ethertype != tslan_cert_engine::atdecc::ETHERTYPE {
        return None;
    }
    let pdu = VendorUniquePdu::decode(inner.payload).ok()?;
    if pdu.header.message_type != AecpMessageType::VENDOR_UNIQUE_RESPONSE
        || pdu.header.controller_entity_id != controller
    {
        return None;
    }
    let message = LiteMessage::from_pdu(&pdu).ok()?;
    if !message.unsolicited || message.command_type != LiteCommandType::GET_LITE_STATUS {
        return None;
    }
    LiteStatus::decode(message.data).ok()
}

/// Whether two statuses differ in nothing but the offset, a change of
/// which alone sends no notice short of the alarm (profile 2.4).
fn same_but_offset(before: &LiteStatus, after: &LiteStatus) -> bool {
    let plain = |status: &LiteStatus| LiteStatus {
        offset_from_grandmaster: 0,
        ..*status
    };
    plain(before) == plain(after)
}

/// The offset alarm's threshold (profile 2.4), in nanoseconds.
const OFFSET_ALARM: u32 = 50_000;

/// LITE-13.1: unsolicited GET_LITE_STATUS to a registered controller.
pub(super) fn unsolicited(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut is_registered = false;
    let outcome = unsolicited_to(&mut atdecc, harness, &mut is_registered);
    if is_registered {
        deregister(&mut atdecc, harness)?;
    }
    outcome
}

/// LITE-13.1 with the controller `atdecc`; `is_registered` says whether the
/// DUT has registered it.
fn unsolicited_to(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    is_registered: &mut bool,
) -> Result<Outcome, HarnessError> {
    const UP_SETTLE: Nanos = SECOND;
    const NOTICE: Nanos = 2 * SECOND;
    const FOLLOW: Nanos = 6 * SECOND;
    /// How far the grandmaster's time jumps: four times the threshold.
    const STEP: Nanos = 200 * MICROSECOND;
    const ALARM_WAIT: Nanos = 3 * SECOND;
    const CLEAR_WAIT: Nanos = 10 * SECOND;
    /// The other controller's entity ID, beside the tester's own.
    const OTHER_CONTROLLER: u64 = 0x0000_0000_0000_00b2;

    let mut evidence = Vec::new();
    let mut controller = LiteController::new();
    let registered = atdecc.controller_id();
    if let Err(error) = atdecc.entity(harness, 0) {
        return unreadable(error, evidence);
    }
    let mut peer = LitePeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    peer.run_until(harness, up + UP_SETTLE, &mut |_| Control::Continue)?;
    match atdecc.register_unsolicited(harness, 0) {
        Ok(()) => *is_registered = true,
        Err(AtdeccError::Refused { status, .. }) => {
            return Ok(Outcome::fail(
                format!(
                    "refused REGISTER_UNSOLICITED_NOTIFICATION with status {status}, so no \
                     controller can be sent GET_LITE_STATUS unsolicited"
                ),
                evidence,
            ));
        }
        Err(error) => return unreadable(error, evidence),
    }
    evidence.push(note(
        harness.now(),
        format!(
            "controller {:016x} registers for unsolicited notifications",
            registered.0
        ),
    ));
    let mut notices: Vec<(Nanos, LiteStatus)> = Vec::new();

    // A change of mode: a notice is due if GET_LITE_STATUS shows it.
    let standard = match lite_status(&mut controller, atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    peer.start_beacons(harness);
    let beaconed = harness.now();
    peer.run_until(harness, beaconed + NOTICE, &mut |event| {
        if let LiteEvent::Frame(received) = event
            && let Some(status) = unsolicited_status(&received.frame, registered)
        {
            notices.push((received.time, status));
        }
        Control::Continue
    })?;
    let lite = match lite_status(&mut controller, atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if same_but_offset(&standard, &lite) {
        evidence.push(note(
            harness.now(),
            "GET_LITE_STATUS reads the same after the beacon, so no notice was due; LITE-05.1 \
             judges what it reports",
        ));
    } else {
        let Some((time, _)) = notices.iter().find(|(time, _)| *time >= beaconed) else {
            return Ok(Outcome::fail(
                format!(
                    "sent the registered controller no unsolicited GET_LITE_STATUS within {} s \
                     of falling back to AVB Lite, which changed its status",
                    NOTICE / SECOND
                ),
                evidence,
            ));
        };
        evidence.push(note(*time, "unsolicited GET_LITE_STATUS on falling back"));
    }

    // A change of configuration, by another controller.
    let mut other = Atdecc::new(harness).with_controller(EntityId(OTHER_CONTROLLER));
    let mut other_controller = LiteController::new();
    let allowed = match controller.status(atdecc, harness, 0) {
        Ok(status) => status.flags.contains(LiteFlags::ESCALATION_ALLOWED),
        Err(error) => return unreadable(error, evidence),
    };
    let configured = harness.now();
    if let Err(error) = other_controller.set_escalation(&mut other, harness, 0, !allowed) {
        return unreadable(error, evidence);
    }
    evidence.push(note(
        configured,
        format!(
            "controller {OTHER_CONTROLLER:016x} {} escalation with SET_LITE_CONFIG",
            if allowed { "forbids" } else { "allows" }
        ),
    ));
    let deadline = harness.now() + NOTICE;
    peer.run_until(harness, deadline, &mut |event| {
        if let LiteEvent::Frame(received) = event
            && let Some(status) = unsolicited_status(&received.frame, registered)
        {
            notices.push((received.time, status));
        }
        Control::Continue
    })?;
    let told = notices.iter().find(|(time, status)| {
        *time >= configured && status.flags.contains(LiteFlags::ESCALATION_ALLOWED) != allowed
    });
    let reported = match controller.status(atdecc, harness, 0) {
        Ok(status) => status.flags.contains(LiteFlags::ESCALATION_ALLOWED),
        Err(error) => return unreadable(error, evidence),
    };
    let restored = controller.set_escalation(atdecc, harness, 0, allowed);
    if reported == allowed {
        evidence.push(note(
            harness.now(),
            "GET_LITE_STATUS shows the escalation setting unchanged, so no notice was due; \
             LITE-05.1 judges what it reports",
        ));
    } else if let Some((time, _)) = told {
        evidence.push(note(
            *time,
            "unsolicited GET_LITE_STATUS: the new configuration",
        ));
    } else {
        return Ok(Outcome::fail(
            format!(
                "sent the registered controller no unsolicited GET_LITE_STATUS within {} s of \
                 another controller changing its configuration",
                NOTICE / SECOND
            ),
            evidence,
        ));
    }
    if let Err(error) = restored {
        return unreadable(error, evidence);
    }

    // The offset jumps past 50 µs, and comes back.
    let mut ptp = LitePtpPeer::new(harness, 0);
    ptp.tag = Some(ptp_tag());
    let mut grandmaster = LiteGrandmaster::new(tester_clock(harness, 0xa3), 200, None);
    let start = harness.now();
    grandmaster.start(start);
    ptp.grandmaster = Some(grandmaster);
    let observe = |event: &PtpEvent, notices: &mut Vec<(Nanos, LiteStatus)>| {
        if let PtpEvent::Other(received) = event
            && let Some(status) = unsolicited_status(&received.frame, registered)
        {
            notices.push((received.time, status));
        }
        Control::Continue
    };
    let mut answered = 0;
    ptp.run_until(harness, start + FOLLOW, &mut |event| {
        if matches!(event, PtpEvent::Answered { .. }) {
            answered += 1;
        }
        observe(event, &mut notices)
    })?;
    if answered == 0 {
        // It may take PTP untagged alone, which LITE-01.1 judges.
        ptp.tag = None;
        let untagged = harness.now();
        evidence.push(note(
            untagged,
            "the DUT sent the grandmaster no Delay_Req; tslan-cert sends its PTP untagged",
        ));
        ptp.run_until(harness, untagged + FOLLOW, &mut |event| {
            observe(event, &mut notices)
        })?;
    }
    ptp.step = STEP;
    let stepped = harness.now();
    evidence.push(note(
        stepped,
        format!(
            "tslan-cert's grandmaster, which the DUT follows, steps its time {} µs ahead",
            STEP / MICROSECOND
        ),
    ));
    ptp.run_until(harness, stepped + CLEAR_WAIT, &mut |event| {
        observe(event, &mut notices)
    })?;
    let offset_of = |status: &LiteStatus| status.offset().map(i32::unsigned_abs);
    let alarm = notices.iter().find(|(time, status)| {
        *time >= stepped && offset_of(status).is_some_and(|offset| offset > OFFSET_ALARM)
    });
    let Some((alarm_time, alarm_status)) = alarm.cloned() else {
        let status = match followed(&mut controller, atdecc, harness, &mut evidence)? {
            Ok(status) => status,
            Err(outcome) => return Ok(outcome),
        };
        if ClockIdentity(status.grandmaster.0) != tester_clock(harness, 0xa3) {
            return Ok(Outcome::inconclusive(
                "the DUT did not follow tslan-cert's grandmaster, so its offset could not be \
                 moved; LITE-01.1 checks that it follows",
                evidence,
            ));
        }
        return Ok(Outcome::fail(
            format!(
                "sent the registered controller no unsolicited GET_LITE_STATUS with an offset \
                 beyond 50 µs within {} s of the grandmaster's time stepping {} µs",
                ALARM_WAIT / SECOND,
                STEP / MICROSECOND
            ),
            evidence,
        ));
    };
    if alarm_time > stepped + ALARM_WAIT {
        return Ok(Outcome::fail(
            format!(
                "reported its offset beyond 50 µs {:.1} s after the step, later than {} s",
                seconds(alarm_time - stepped),
                ALARM_WAIT / SECOND
            ),
            evidence,
        ));
    }
    evidence.push(note(
        alarm_time,
        format!(
            "unsolicited GET_LITE_STATUS: offset {} ns",
            alarm_status.offset_from_grandmaster
        ),
    ));
    let clear = notices.iter().find(|(time, status)| {
        *time > alarm_time && offset_of(status).is_some_and(|offset| offset <= OFFSET_ALARM)
    });
    let Some((clear_time, clear_status)) = clear.cloned() else {
        return Ok(Outcome::fail(
            format!(
                "sent no unsolicited GET_LITE_STATUS with its offset back within 50 µs in the \
                 {} s after the step",
                CLEAR_WAIT / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(
        clear_time,
        format!(
            "unsolicited GET_LITE_STATUS: offset {} ns",
            clear_status.offset_from_grandmaster
        ),
    ));
    Ok(Outcome::pass(
        "sent the registered controller GET_LITE_STATUS unsolicited on falling back, on another \
         controller's SET_LITE_CONFIG, and as its offset crossed 50 µs each way",
        evidence,
    ))
}

/// LITE-14.1: SET_LITE_CONFIG's escalation outlives a restart.
pub(super) fn config_kept(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const BEFORE: Nanos = 3 * SECOND;
    /// Silence that shows the DUT restarting: no `Pdelay_Req` for over
    /// twice their interval.
    const RESTART_SILENCE: Nanos = 2500 * MILLISECOND;
    const BACK_SETTLE: Nanos = SECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    if let Err(error) = atdecc.entity(harness, 0) {
        return unreadable(error, evidence);
    }
    let allowed = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status.flags.contains(LiteFlags::ESCALATION_ALLOWED),
        Err(error) => return unreadable(error, evidence),
    };
    match controller.set_escalation(&mut atdecc, harness, 0, true) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Outcome::inconclusive(
                "the DUT answered SET_LITE_CONFIG allowing escalation with escalation forbidden; \
                 LITE-05.1 checks that",
                evidence,
            ));
        }
        Err(error) => return unreadable(error, evidence),
    }
    evidence.push(note(harness.now(), "SET_LITE_CONFIG allows escalation"));
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    peer.run_until(harness, up + BEFORE, &mut |_| Control::Continue)?;
    let restarting = match restart::restart_dut(&mut atdecc, harness, 0, pics.restart) {
        Ok(restarting) => restarting,
        Err(error) => return Ok(Outcome::inconclusive(error.to_string(), evidence)),
    };
    evidence.push(note(restarting.asked, restarting.how));
    let mut last = restarting.asked;
    let mut back = None;
    peer.run_until(harness, restarting.back_by, &mut |event| {
        if let PeerEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
        {
            if *time - last >= RESTART_SILENCE {
                back = Some(*time);
                return Control::Stop;
            }
            last = *time;
        }
        Control::Continue
    })?;
    let Some(back) = back else {
        return Ok(Outcome::inconclusive(
            format!(
                "saw no sign of the DUT restarting and coming back within {}: its Pdelay_Req \
                 neither paused nor came back",
                restarting.limit()
            ),
            evidence,
        ));
    };
    evidence.push(note(back, "the DUT's first Pdelay_Req after the restart"));
    peer.run_until(harness, back + BACK_SETTLE, &mut |_| Control::Continue)?;
    let status = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    let kept = status.flags.contains(LiteFlags::ESCALATION_ALLOWED);
    if allowed != kept
        && let Err(error) = controller.set_escalation(&mut atdecc, harness, 0, allowed)
    {
        return unreadable(error, evidence);
    }
    if !kept {
        return Ok(Outcome::fail(
            "forbids escalation after the restart, though SET_LITE_CONFIG allowed it before",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "still allowed escalation after the restart, as SET_LITE_CONFIG had set it",
        evidence,
    ))
}

/// Asks the operator to set the DUT's media VLAN, with a note: whether
/// they did.
pub(super) fn ask_vlan(harness: &mut dyn Harness, vlan: u16, evidence: &mut Vec<Evidence>) -> bool {
    evidence.push(note(
        harness.now(),
        format!("asks the operator to set the media VLAN to {vlan}"),
    ));
    harness.ask_operator(OperatorTask::SetMediaVlan { vlan })
}

/// The tests that need the operator to set the media VLAN.
pub const OPERATOR_TESTS: &[&str] = &["LITE-17.1", "LITE-18.1"];

/// The outcome when no operator set the media VLAN.
pub(super) fn no_operator(vlan: u16, evidence: Vec<Evidence>) -> Outcome {
    Outcome::inconclusive(
        format!("no operator set the DUT's media VLAN to {vlan}"),
        evidence,
    )
}

/// Falls back with the beacon and gathers the DUT's CVU SRP for a while:
/// when the beacon went, and the messages.
fn cvu_after_fallback(
    harness: &mut dyn Harness,
    dut: MacAddress,
) -> Result<(Nanos, Vec<CvuSeen>), HarnessError> {
    const WATCH: Nanos = 3 * SECOND;
    let mut peer = LitePeer::new(harness, 0);
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    let mut cvu = Vec::new();
    peer.run_until(harness, up + WATCH, &mut |event| {
        if let LiteEvent::Cvu(seen) = event
            && seen.source == dut
        {
            cvu.push((*seen).clone());
        }
        Control::Continue
    })?;
    Ok((up, cvu))
}

/// LITE-17.1: the media VLAN, set by the operator to 0 and to 2.
pub(super) fn media_vlan(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let before = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status.media_vlan_id,
        Err(outcome) => return Ok(outcome),
    };
    let mut checked = Vec::new();
    for vlan in [0, MEDIA_VLAN] {
        if !ask_vlan(harness, vlan, &mut evidence) {
            return Ok(no_operator(vlan, evidence));
        }
        let status = match lite_status(&mut controller, &mut atdecc, harness, &mut evidence)? {
            Ok(status) => status,
            Err(outcome) => return Ok(outcome),
        };
        if status.media_vlan_id != vlan {
            return Ok(Outcome::fail(
                format!(
                    "reports media VLAN {} after the operator set it to {vlan}",
                    status.media_vlan_id
                ),
                evidence,
            ));
        }
        let (up, cvu) = cvu_after_fallback(harness, dut)?;
        evidence.push(note(up, "link up; tslan-cert sends the beacon"));
        if let Some(seen) = cvu
            .iter()
            .find(|seen| seen.tag.is_some_and(|tag| tag.vlan_id != vlan))
        {
            evidence.push(note(seen.time, seen.describe()));
            return Ok(Outcome::fail(
                format!(
                    "sent a CVU SRP message {} with its media VLAN set to {vlan}",
                    tslan_cert_engine::lite::describe_tag(seen.tag)
                ),
                evidence,
            ));
        }
        if pics.has_role(Role::Talker) && cvu.is_empty() {
            return Ok(Outcome::inconclusive(
                format!(
                    "the DUT, a talker, sent no CVU SRP after falling back with media VLAN \
                     {vlan}"
                ),
                evidence,
            ));
        }
        let untagged = cvu.iter().filter(|seen| seen.tag.is_none()).count();
        if vlan != 0 && untagged > 0 {
            evidence.push(note(
                harness.now(),
                format!(
                    "{} untagged in media VLAN {vlan}; LITE-02.1 judges the tag",
                    plural(untagged, "CVU SRP message", "CVU SRP messages")
                ),
            ));
        }
        checked.push(format!(
            "media VLAN {vlan}: reported, and {}",
            plural(cvu.len(), "CVU SRP message", "CVU SRP messages")
        ));
    }
    if before != MEDIA_VLAN && before != 0 && !ask_vlan(harness, before, &mut evidence) {
        return Ok(no_operator(before, evidence));
    }
    Ok(Outcome::pass(
        format!("{}, tagged to match", checked.join("; ")),
        evidence,
    ))
}
