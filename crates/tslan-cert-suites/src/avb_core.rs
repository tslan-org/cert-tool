//! AVB Core Profile 0.9: the gPTP link requirements of §2.2.

use gptp::message::Body;
use gptp::{ClockIdentity, MessageType};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent, RunEnd};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, milliseconds,
};

use crate::{Observes, Pics, TestCase};

pub static TESTS: [TestCase; 5] = [
    TestCase {
        id: "CORE-01.1",
        requirement: "CORE-01",
        title: "Pdelay_Req intervals",
        purpose: "Answers the DUT's Pdelay_Req as a conformant neighbor for 30 s after the link \
            comes up, and checks that every interval at the default of 1 s lies between 900 ms \
            and 1500 ms, and that no interval is longer than 1500 ms.",
        observes: Observes::Wire,
        duration_seconds: 32,
        run: pdelay_intervals,
    },
    TestCase {
        id: "CORE-03.1",
        requirement: "CORE-03",
        title: "asCapable after 2 to 5 exchanges",
        purpose: "Brings the link up and answers the DUT's Pdelay_Req, reading asCapable after \
            each exchange: it must be FALSE after none or one and TRUE by the fifth.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        run: as_capable_at_start,
    },
    TestCase {
        id: "CORE-04.1",
        requirement: "CORE-04",
        title: "Pdelay_Resp within 15 ms",
        purpose: "Sends 10 Pdelay_Req and checks that the DUT answers each, its Pdelay_Resp \
            arriving within 15 ms of the request leaving.",
        observes: Observes::Wire,
        duration_seconds: 11,
        run: pdelay_turnaround,
    },
    TestCase {
        id: "CORE-05.1",
        requirement: "CORE-05",
        title: "asCapable with a negative link delay",
        purpose: "Once the DUT is asCapable, moves the request receipt times in tslan-cert's \
            responses so that the DUT measures a link delay of -40 ns and then -70 ns, and checks, \
            until the DUT has taken the delay up and over 8 exchanges more, that asCapable stays \
            TRUE after every exchange.",
        observes: Observes::WireAndManagement,
        duration_seconds: 50,
        run: negative_link_delay,
    },
    TestCase {
        id: "CORE-06.1",
        requirement: "CORE-06",
        title: "Pdelay_Req stops with several responders",
        purpose: "Answers each of the DUT's Pdelay_Req from two clocks, as devices behind a \
            switch without gPTP do, and checks that the DUT sends no Pdelay_Req after the third \
            so answered (or, at an interval under 1 s, after 3 s of them).",
        observes: Observes::Wire,
        duration_seconds: 22,
        run: several_responders,
    },
];

/// The clock that answers alongside the tester in CORE-06.1.
const SECOND_RESPONDER: ClockIdentity = ClockIdentity(0x0200_5eff_fe99_0001);

/// The time the DUT is given to take in a message before its state is read.
const SETTLE: Nanos = 5 * MILLISECOND;

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// Every `Pdelay_Req` the DUT sends until `deadline`, with its arrival and
/// logMessageInterval, while the peer behaves as it is set to.
fn collect_requests(
    peer: &mut GptpPeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
) -> Result<Vec<(Nanos, i8)>, HarnessError> {
    let mut requests = Vec::new();
    peer.run_until(harness, deadline, &mut |event| {
        if let PeerEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
        {
            requests.push((*time, message.header.log_interval));
        }
        Control::Continue
    })?;
    Ok(requests)
}

/// Runs the peer to the next exchange it completes, then lets the DUT
/// take in the follow up. `false` once `deadline` comes first.
fn next_exchange(
    peer: &mut GptpPeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
) -> Result<bool, HarnessError> {
    let end = peer.run_until(harness, deadline, &mut |event| {
        if matches!(event, PeerEvent::Answered { .. }) {
            Control::Stop
        } else {
            Control::Continue
        }
    })?;
    if end == RunEnd::Deadline {
        return Ok(false);
    }
    let settled = harness.now() + SETTLE;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    Ok(true)
}

fn describe_as_capable(state: &Result<bool, AtdeccError>) -> &'static str {
    match state {
        Ok(true) => "TRUE",
        Ok(false) => "FALSE",
        Err(_) => "unreadable",
    }
}

fn unreadable_as_capable(error: &AtdeccError) -> String {
    format!("the DUT's asCapable cannot be read: {error}")
}

/// Reads asCapable once before the test starts, to find the DUT's entity:
/// the evidence that names it, or the outcome when it cannot be read.
fn check_readable(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Result<Evidence, Outcome> {
    match atdecc.as_capable(harness, 0) {
        Ok(_) => {
            let entity = atdecc
                .entity(harness, 0)
                .map_or_else(|error| error.to_string(), |entity| entity.to_string());
            Ok(note(
                harness.now(),
                format!("reads the DUT's state from {entity}"),
            ))
        }
        Err(error) => Err(Outcome::inconclusive(
            unreadable_as_capable(&error),
            Vec::new(),
        )),
    }
}

fn pdelay_intervals(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 30 * SECOND;
    const MINIMUM: Nanos = 900 * MILLISECOND;
    const MAXIMUM: Nanos = 1500 * MILLISECOND;

    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, SECOND)?;
    let start = harness.now();
    let requests = collect_requests(&mut peer, harness, start + OBSERVE)?;
    let mut evidence = vec![note(start, "link up")];
    if requests.len() < 2 {
        return Ok(Outcome::fail(
            format!(
                "sent {} Pdelay_Req in the 30 s after the link came up",
                requests.len()
            ),
            evidence,
        ));
    }
    if let Some((time, log)) = requests.iter().find(|(_, log)| *log > 0) {
        evidence.push(note(
            *time,
            format!("Pdelay_Req with logMessageInterval {log}"),
        ));
        return Ok(Outcome::fail(
            format!("sent a Pdelay_Req with logMessageInterval {log}, an interval over 1 s"),
            evidence,
        ));
    }
    let mut at_default = Vec::new();
    for pair in requests.windows(2) {
        let [(previous, previous_log), (time, log)] = [pair[0], pair[1]];
        let interval = time - previous;
        if interval > MAXIMUM {
            evidence.push(note(
                time,
                format!("{:.1} ms since the last Pdelay_Req", milliseconds(interval)),
            ));
            return Ok(Outcome::fail(
                format!(
                    "{:.1} ms between two Pdelay_Req, over the 1500 ms limit",
                    milliseconds(interval)
                ),
                evidence,
            ));
        }
        if previous_log == 0 && log == 0 {
            if interval < MINIMUM {
                evidence.push(note(
                    time,
                    format!("{:.1} ms since the last Pdelay_Req", milliseconds(interval)),
                ));
                return Ok(Outcome::fail(
                    format!(
                        "{:.1} ms between two Pdelay_Req at the 1 s interval, under the 900 ms limit",
                        milliseconds(interval)
                    ),
                    evidence,
                ));
            }
            at_default.push(interval);
        }
    }
    let (Some(shortest), Some(longest)) = (at_default.iter().min(), at_default.iter().max()) else {
        let log = requests.last().map_or(0, |(_, log)| *log);
        return Ok(Outcome::pass(
            format!(
                "kept a Pdelay interval under 1 s (logMessageInterval {log}), none over 1500 ms, in {} requests",
                requests.len()
            ),
            evidence,
        ));
    };
    evidence.push(note(
        requests[requests.len() - 1].0,
        format!(
            "{} requests, {} intervals at 1 s",
            requests.len(),
            at_default.len()
        ),
    ));
    Ok(Outcome::pass(
        format!(
            "{} intervals at 1 s, {:.1} to {:.1} ms",
            at_default.len(),
            milliseconds(*shortest),
            milliseconds(*longest)
        ),
        evidence,
    ))
}

fn as_capable_at_start(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const MOST_EXCHANGES: u32 = 8;
    let mut atdecc = Atdecc::new(harness);
    let entity = match check_readable(&mut atdecc, harness) {
        Ok(entity) => entity,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let start = harness.now();
    let mut evidence = vec![entity, note(start, "link up")];
    if atdecc.as_capable(harness, 0) == Ok(true) {
        evidence.push(note(start, "asCapable TRUE before any exchange"));
        return Ok(Outcome::fail(
            "asCapable TRUE before any Pdelay exchange",
            evidence,
        ));
    }
    let deadline = start + 20 * SECOND;
    let mut exchanges = 0;
    while exchanges < MOST_EXCHANGES {
        if !next_exchange(&mut peer, harness, deadline)? {
            break;
        }
        exchanges += 1;
        let state = atdecc.as_capable(harness, 0);
        evidence.push(note(
            harness.now(),
            format!(
                "after exchange {exchanges}: asCapable {}",
                describe_as_capable(&state)
            ),
        ));
        match state {
            Err(error) => {
                return Ok(Outcome::inconclusive(
                    unreadable_as_capable(&error),
                    evidence,
                ));
            }
            Ok(true) if exchanges < 2 => {
                return Ok(Outcome::fail(
                    format!("asCapable TRUE after {exchanges} exchange, fewer than 2"),
                    evidence,
                ));
            }
            Ok(true) if exchanges <= 5 => {
                return Ok(Outcome::pass(
                    format!("asCapable TRUE after {exchanges} exchanges"),
                    evidence,
                ));
            }
            Ok(true) => break,
            Ok(false) => {}
        }
    }
    if exchanges > 5 {
        return Ok(Outcome::fail(
            format!("asCapable not TRUE until after {exchanges} exchanges, more than 5"),
            evidence,
        ));
    }
    Ok(Outcome::inconclusive(
        format!("the DUT made only {exchanges} exchanges in 20 s, too few to tell (see CORE-01)"),
        evidence,
    ))
}

fn pdelay_turnaround(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const REQUESTS: usize = 10;
    const LIMIT: Nanos = 15 * MILLISECOND;

    let mut peer = GptpPeer::new(harness, 0);
    let own = peer.identity();
    let mut sent: Vec<(u16, Nanos)> = Vec::new();
    let mut responses: Vec<(u16, Nanos, Nanos)> = Vec::new();
    let mut follow_ups: Vec<(u16, Nanos)> = Vec::new();
    let deadline = harness.now() + REQUESTS as Nanos * SECOND + 500 * MILLISECOND;
    peer.run_until(harness, deadline, &mut |event| {
        match event {
            PeerEvent::Requested { sequence, time } if sent.len() < REQUESTS => {
                sent.push((*sequence, *time));
            }
            PeerEvent::Message { message, time } => match message.body {
                Body::PdelayResp {
                    request_receipt,
                    requesting,
                } if requesting == own => {
                    responses.push((message.header.sequence_id, *time, request_receipt.nanos()));
                }
                Body::PdelayRespFollowUp {
                    response_origin,
                    requesting,
                } if requesting == own => {
                    follow_ups.push((message.header.sequence_id, response_origin.nanos()));
                }
                _ => {}
            },
            _ => {}
        }
        Control::Continue
    })?;

    let mut evidence = Vec::new();
    let mut unanswered = Vec::new();
    let mut longest: Option<(Nanos, Nanos)> = None;
    let mut longest_reported: Option<Nanos> = None;
    for (sequence, sent_at) in &sent {
        let Some((_, arrived, request_receipt)) =
            responses.iter().find(|(answered, ..)| answered == sequence)
        else {
            unanswered.push(*sequence);
            evidence.push(note(
                *sent_at,
                format!("Pdelay_Req {sequence} not answered"),
            ));
            continue;
        };
        let turnaround = arrived - sent_at;
        if longest.is_none_or(|(longest, _)| turnaround > longest) {
            longest = Some((turnaround, *arrived));
        }
        if let Some((_, response_origin)) =
            follow_ups.iter().find(|(answered, _)| answered == sequence)
        {
            let reported = response_origin - request_receipt;
            longest_reported =
                Some(longest_reported.map_or(reported, |longest| longest.max(reported)));
        }
        if turnaround > LIMIT {
            evidence.push(note(
                *arrived,
                format!(
                    "Pdelay_Resp {sequence} arrived {:.3} ms after its request",
                    milliseconds(turnaround)
                ),
            ));
        }
    }
    if sent.is_empty() {
        return Ok(Outcome::inconclusive(
            "tslan-cert sent no Pdelay_Req",
            evidence,
        ));
    }
    if !unanswered.is_empty() {
        return Ok(Outcome::fail(
            format!(
                "{} of {} Pdelay_Req unanswered",
                unanswered.len(),
                sent.len()
            ),
            evidence,
        ));
    }
    let Some((turnaround, arrived)) = longest else {
        return Ok(Outcome::inconclusive("no Pdelay_Resp to time", evidence));
    };
    if let Some(reported) = longest_reported {
        evidence.push(note(
            arrived,
            format!(
                "the longest turnaround the DUT reported (t3 - t2): {:.3} ms",
                milliseconds(reported)
            ),
        ));
    }
    if turnaround > LIMIT {
        return Ok(Outcome::fail(
            format!(
                "a Pdelay_Resp {:.3} ms after its request, over 15 ms",
                milliseconds(turnaround)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "answered {} Pdelay_Req, the slowest in {:.3} ms",
            sent.len(),
            milliseconds(turnaround)
        ),
        evidence,
    ))
}

fn negative_link_delay(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const TARGETS: [f64; 2] = [-40.0, -70.0];
    // A DUT filters its link delay measurements, so it may take a few
    // dozen exchanges to take up the new delay; once it has, asCapable is
    // read over this many more.
    const CONFIRMING: u32 = 8;
    const MOST_EXCHANGES: u32 = 60;
    // Exchanges run when the DUT does not report its link delay.
    const BLIND_EXCHANGES: u32 = 30;

    let mut atdecc = Atdecc::new(harness);
    let entity = match check_readable(&mut atdecc, harness) {
        Ok(entity) => entity,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let settled = harness.now() + 10 * SECOND;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let mut evidence = vec![entity];
    if atdecc.as_capable(harness, 0) != Ok(true) {
        return Ok(Outcome::inconclusive(
            "the DUT was not asCapable 10 s after the link came up with a conformant neighbor (see CORE-03)",
            evidence,
        ));
    }
    let Some(measurement) = peer.measurement() else {
        return Ok(Outcome::inconclusive(
            "tslan-cert could not measure the link delay",
            evidence,
        ));
    };
    let real_delay = measurement.mean_link_delay;
    evidence.push(note(
        harness.now(),
        format!("link delay {real_delay:.0} ns, as tslan-cert measured it"),
    ));

    for target in TARGETS {
        let shift = (2.0 * (real_delay - target)).round() as Nanos;
        peer.faults.request_receipt_shift = shift;
        evidence.push(note(
            harness.now(),
            format!(
                "request receipt times moved {shift} ns earlier, for a link delay of {target:.0} ns"
            ),
        ));
        let deadline = harness.now() + 3 * MOST_EXCHANGES as Nanos * SECOND;
        let mut exchanges = 0;
        let mut confirmed = 0;
        while exchanges < MOST_EXCHANGES && next_exchange(&mut peer, harness, deadline)? {
            exchanges += 1;
            if atdecc.as_capable(harness, 0) == Ok(false) {
                let delay = atdecc
                    .link_delay(harness, 0)
                    .map_or("unreadable".to_owned(), |delay| format!("{delay:.0} ns"));
                evidence.push(note(
                    harness.now(),
                    format!("asCapable FALSE, the DUT's link delay {delay}"),
                ));
                return Ok(Outcome::fail(
                    format!("asCapable FALSE with the link delay made {target:.0} ns"),
                    evidence,
                ));
            }
            match atdecc.link_delay(harness, 0).ok() {
                Some(measured) if (-80.0..=0.0).contains(&measured) => confirmed += 1,
                Some(_) => confirmed = 0,
                None if exchanges >= BLIND_EXCHANGES => break,
                None => {}
            }
            if confirmed >= CONFIRMING {
                break;
            }
        }
        evidence.push(note(
            harness.now(),
            format!("{exchanges} exchanges at {target:.0} ns"),
        ));
        match atdecc.link_delay(harness, 0).ok() {
            Some(measured) if !(-80.0..=0.0).contains(&measured) => {
                evidence.push(note(harness.now(), format!("the DUT measured {measured:.0} ns")));
                return Ok(Outcome::inconclusive(
                    format!("the DUT measured {measured:.0} ns, not a negative link delay, so the condition was not made"),
                    evidence,
                ));
            }
            Some(measured) => {
                evidence.push(note(harness.now(), format!("the DUT measured {measured:.0} ns, asCapable TRUE")));
            }
            None => evidence.push(note(
                harness.now(),
                "the DUT's link delay cannot be read; the shift was worked out from tslan-cert's own measurement",
            )),
        }
    }
    Ok(Outcome::pass(
        "asCapable stayed TRUE with the link delay made -40 ns and -70 ns",
        evidence,
    ))
}

fn several_responders(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 20 * SECOND;
    const LEAST_SPAN: Nanos = 3 * SECOND;

    let mut peer = GptpPeer::new(harness, 0);
    peer.faults.extra_responders = vec![SECOND_RESPONDER];
    peer.cycle_link(harness, 2 * SECOND)?;
    let start = harness.now();
    let requests = collect_requests(&mut peer, harness, start + OBSERVE)?;
    let mut evidence = vec![note(
        start,
        format!("link up; every Pdelay_Req answered by tslan-cert and {SECOND_RESPONDER}"),
    )];
    if requests.len() < 3 {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent {} Pdelay_Req in 20 s, fewer than the rule needs (see CORE-01)",
                requests.len()
            ),
            evidence,
        ));
    }
    let first = requests[0].0;
    // The DUT stops after the third request so answered; at an interval
    // under 1 s, only once they have gone on for 3 s.
    let stop_after = requests
        .iter()
        .enumerate()
        .skip(2)
        .find(|(_, (time, log))| *log >= 0 || time - first >= LEAST_SPAN)
        .map(|(index, _)| index);
    let Some(stop_after) = stop_after else {
        let span = requests[requests.len() - 1].0 - first;
        return Ok(Outcome::fail(
            format!(
                "stopped after {} Pdelay_Req over {:.1} s at an interval under 1 s, before the 3 s the rule allows",
                requests.len(),
                milliseconds(span) / 1000.0
            ),
            evidence,
        ));
    };
    evidence.push(note(
        requests[stop_after].0,
        format!(
            "Pdelay_Req {} of {}, after which none may follow",
            stop_after + 1,
            requests.len()
        ),
    ));
    let after = &requests[stop_after + 1..];
    let Some((first_after, _)) = after.first() else {
        return Ok(Outcome::pass(
            format!(
                "stopped after Pdelay_Req {}, and sent none in the {:.1} s that followed",
                stop_after + 1,
                milliseconds(start + OBSERVE - requests[stop_after].0) / 1000.0
            ),
            evidence,
        ));
    };
    evidence.push(note(
        *first_after,
        format!("{} more Pdelay_Req, the first here", after.len()),
    ));
    if pics.avb_lite {
        return Ok(Outcome::inconclusive(
            "kept sending Pdelay_Req; a DUT with AVB Lite may fall back to it instead, which this version cannot see yet",
            evidence,
        ));
    }
    Ok(Outcome::fail(
        format!(
            "sent {} more Pdelay_Req after the one it had to stop at",
            after.len()
        ),
        evidence,
    ))
}
