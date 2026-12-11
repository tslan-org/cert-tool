//! AVB Core Profile 0.9: the gPTP link requirements of §2.2.

use gptp::message::Body;
use gptp::{ClockIdentity, MessageType};
use tslan_cert_engine::Verdict;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent, RunEnd};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, milliseconds,
};

use crate::{Observes, Pics, TestCase, Untested, UntestedRequirement, any_device};
use tslan_cert_engine::domain1::{TimeEvent, TimePeer};
use tslan_cert_engine::gptp_grandmaster::{Domain0Grandmaster, Sent, is_domain0_time};

/// The AVB Core requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "CORE-38",
        how: Untested::Declared(
            "CORE-16.1 checks the TSpec a talker declares against its frames; the bandwidth it \
             computes from that TSpec, with the 68-octet minimum and the extra octet of a \
             stream paced by a media clock, shows on the wire only when frames queue behind its \
             shaper, which a single link with no other traffic does not make happen",
        ),
    },
    UntestedRequirement {
        requirement: "CORE-39",
        how: Untested::Declared(
            "a listener's recovered media clock shows only at its media outputs; a phase check \
             of a recorded output while tu is set, through --audio-in, could come later",
        ),
    },
];

pub static TESTS: [TestCase; 7] = [
    TestCase {
        id: "CORE-01.1",
        requirement: "CORE-01",
        title: "Pdelay_Req intervals",
        purpose: "Answers the DUT's Pdelay_Req as a conformant neighbor for 30 s after the link \
            comes up, and checks that every interval at the default of 1 s lies between 900 ms \
            and 1500 ms, and that no interval is longer than 1500 ms.",
        observes: Observes::Wire,
        duration_seconds: 32,
        applies: any_device,
        ports: 1,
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
        applies: any_device,
        ports: 1,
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
        applies: any_device,
        ports: 1,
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
        applies: any_device,
        ports: 1,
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
        applies: any_device,
        ports: 1,
        run: several_responders,
    },
    TestCase {
        id: "CORE-34.1",
        requirement: "CORE-34",
        title: "Pdelay_Req resumes after the stop",
        purpose: "Answers each of the DUT's Pdelay_Req from two clocks until it stops, as \
            CORE-06.1 does, then takes the link down and up: the DUT's first Pdelay_Req must \
            arrive within 2 of its intervals of the link coming up. Once it has stopped again, \
            keeps the link up: its next Pdelay_Req must arrive by 300 s after its last, plus an \
            interval and 2 s; resuming sooner is no fault. Disabling and enabling the DUT's own \
            port, the third way to resume, is not checked, as the tester cannot reach it. A DUT \
            that never stops has nothing to resume (CORE-06.1 judges that).",
        observes: Observes::Wire,
        duration_seconds: 330,
        applies: gptp_endpoints,
        ports: 1,
        run: pdelay_resumes,
    },
    TestCase {
        id: "CORE-35.1",
        requirement: "CORE-35",
        title: "asCapable with late responses",
        purpose: "Once the DUT is asCapable, delays tslan-cert's answers to its Pdelay_Req by \
            15 ms, then 100 ms, then 0.6 of the DUT's Pdelay interval, each for 8 exchanges, and \
            checks after every exchange that asCapable stays TRUE: a response later than 10 ms \
            but before the next request still counts.",
        observes: Observes::WireAndManagement,
        duration_seconds: 40,
        applies: any_device,
        ports: 1,
        run: late_responses,
    },
];

/// The tests of domain 0's Announce and Sync (§2.3), which run after
/// those of the link.
pub static DOMAIN0_TESTS: [TestCase; 1] = [TestCase {
    id: "CORE-02.1",
    requirement: "CORE-02",
    title: "Domain 0 intervals and timeouts",
    purpose: "Answers the DUT's Pdelay_Req with no grandmaster on the link, so the DUT, \
            grandmaster capable, leads domain 0: for 16 s every Announce interval must lie \
            between 900 ms and 1500 ms and every Sync interval between 112.5 ms and 187.5 ms. \
            Then leads domain 0 itself as a better grandmaster, and stops its Sync just after an \
            Announce: the DUT's first Announce or Sync must arrive between 375 ms and 750 ms \
            after the last Sync (the timeout's default, and its maximum of 562.5 ms with the \
            longest Sync interval). Last it stops its Announce, Sync going on: the DUT's first \
            must arrive between 3 s and 4.6875 s after the last Announce. Both timeouts are \
            timed on the tester's clock, so each window widens by the 100 ppm a gPTP clock may \
            be off. The Follow_Up receipt timeout changes nothing on the wire, so it is not \
            checked.",
    observes: Observes::Wire,
    duration_seconds: 38,
    applies: domain0_grandmaster_capable,
    ports: 1,
    run: domain0_timing,
}];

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
            && message.header.major_sdo_id == 1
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
                let why = if harness.precise_time_stamps() {
                    ""
                } else {
                    "; software time stamps are too coarse for it"
                };
                return Ok(Outcome::inconclusive(
                    format!(
                        "the DUT measured {measured:.0} ns, not the {target:.0} ns the test set up, \
                         so the condition was not made{why}"
                    ),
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
    if pics.avb_lite {
        return crate::lite::several_responders(harness, pics);
    }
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

/// A test for devices that stop asking for several responders and stay
/// in gPTP: not those that claim AVB Lite, which fall back to it instead
/// and come back to gPTP as LITE-10.1 checks.
fn gptp_endpoints(pics: &Pics) -> Option<&'static str> {
    pics.avb_lite.then_some(
        "the DUT claims AVB Lite, which falls back to it for several responders instead of \
         stopping (see LITE-10.1)",
    )
}

/// The length of a Pdelay interval at logMessageInterval `log`.
fn pdelay_interval(log: i8) -> Nanos {
    if log >= 0 {
        SECOND << log.min(16)
    } else {
        SECOND >> (-i32::from(log)).min(16)
    }
}

/// Runs the peer until the DUT has sent no `Pdelay_Req` for `quiet`, or
/// until `deadline`: the requests it sent, and whether it went quiet.
fn until_quiet(
    peer: &mut GptpPeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
    quiet: Nanos,
) -> Result<(Vec<(Nanos, i8)>, bool), HarnessError> {
    let start = harness.now();
    let mut requests: Vec<(Nanos, i8)> = Vec::new();
    loop {
        let since = requests.last().map_or(start, |(time, _)| *time);
        let wake = (since + quiet).min(deadline);
        let more = collect_requests(peer, harness, wake)?;
        let heard = !more.is_empty();
        requests.extend(more);
        if !heard && harness.now() >= since + quiet {
            return Ok((requests, true));
        }
        if harness.now() >= deadline {
            return Ok((requests, false));
        }
    }
}

fn pdelay_resumes(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    // How long the DUT is given to stop, and the silence that shows it has.
    const STOP_WAIT: Nanos = 25 * SECOND;
    const QUIET: Nanos = 5 * SECOND;
    // The stop's length, and what is allowed past it.
    const CEASE: Nanos = 300 * SECOND;
    const SLACK: Nanos = 2 * SECOND;

    let mut peer = GptpPeer::new(harness, 0);
    peer.faults.extra_responders = vec![SECOND_RESPONDER];
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    let mut evidence = vec![note(
        up,
        format!("link up; every Pdelay_Req answered by tslan-cert and {SECOND_RESPONDER}"),
    )];
    let (requests, stopped) = until_quiet(&mut peer, harness, up + STOP_WAIT, QUIET)?;
    let Some(&(last, log)) = requests.last() else {
        return Ok(Outcome::inconclusive(
            "the DUT sent no Pdelay_Req in 25 s (see CORE-01)",
            evidence,
        ));
    };
    if !stopped {
        evidence.push(note(
            last,
            format!("{} Pdelay_Req, still coming", requests.len()),
        ));
        return Ok(Outcome::pass(
            format!(
                "never stopped for several responders in {} Pdelay_Req, so had nothing to \
                 resume (CORE-06.1 judges the stop)",
                requests.len()
            ),
            evidence,
        ));
    }
    let interval = pdelay_interval(log);
    evidence.push(note(
        last,
        format!(
            "stopped after {} Pdelay_Req at a {:.0} ms interval",
            requests.len(),
            milliseconds(interval)
        ),
    ));

    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(up, "link down for 2 s, and up again"));
    let quiet = QUIET.max(3 * interval);
    let (requests, stopped) = until_quiet(&mut peer, harness, up + STOP_WAIT, quiet)?;
    let Some(&(first, _)) = requests.first() else {
        return Ok(Outcome::fail(
            "sent no Pdelay_Req in 25 s after the link came up, after stopping for several \
             responders",
            evidence,
        ));
    };
    evidence.push(note(first, "the first Pdelay_Req after the link came up"));
    if first - up > 2 * interval {
        return Ok(Outcome::fail(
            format!(
                "resumed Pdelay_Req {:.0} ms after the link came up, later than 2 intervals",
                milliseconds(first - up)
            ),
            evidence,
        ));
    }
    let Some(&(last, log)) = requests.last().filter(|_| stopped) else {
        return Ok(Outcome::inconclusive(
            format!(
                "resumed {:.0} ms after the link came up, but did not stop again for several \
                 responders, so the 5-minute timer could not be checked",
                milliseconds(first - up)
            ),
            evidence,
        ));
    };
    let interval = pdelay_interval(log);
    evidence.push(note(
        last,
        format!("stopped again after {} Pdelay_Req", requests.len()),
    ));

    let latest = last + CEASE + interval + SLACK;
    let mut resumed = None;
    peer.run_until(harness, latest, &mut |event| {
        if let PeerEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
            && message.header.major_sdo_id == 1
        {
            resumed = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let Some(resumed) = resumed else {
        return Ok(Outcome::fail(
            format!(
                "sent no Pdelay_Req in the {:.0} s after the stop, with the link up all along",
                milliseconds(latest - last) / 1000.0
            ),
            evidence,
        ));
    };
    evidence.push(note(resumed, "Pdelay_Req again, the link up all along"));
    Ok(Outcome::pass(
        format!(
            "resumed {:.0} ms after a link cycle, and {:.1} s after the next stop with the link up",
            milliseconds(first - up),
            milliseconds(resumed - last) / 1000.0
        ),
        evidence,
    ))
}

fn late_responses(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const EXCHANGES: u32 = 8;
    // Intervals allowed beyond the exchanges, for requests not answered.
    const SPARE_INTERVALS: Nanos = 4;

    let mut atdecc = Atdecc::new(harness);
    let entity = match check_readable(&mut atdecc, harness) {
        Ok(entity) => entity,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = GptpPeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let settled = harness.now() + 10 * SECOND;
    let requests = collect_requests(&mut peer, harness, settled)?;
    let mut evidence = vec![entity];
    if atdecc.as_capable(harness, 0) != Ok(true) {
        return Ok(Outcome::inconclusive(
            "the DUT was not asCapable 10 s after the link came up with a conformant neighbor \
             (see CORE-03)",
            evidence,
        ));
    }
    let log = requests.last().map_or(0, |(_, log)| *log);
    let interval = pdelay_interval(log);
    evidence.push(note(
        harness.now(),
        format!(
            "asCapable TRUE; the DUT asks every {:.0} ms",
            milliseconds(interval)
        ),
    ));
    let delays = [15 * MILLISECOND, 100 * MILLISECOND, interval * 6 / 10];
    for delay in delays {
        peer.faults.response_delay = delay;
        evidence.push(note(
            harness.now(),
            format!("answers now {:.0} ms late", milliseconds(delay)),
        ));
        let deadline = harness.now() + (Nanos::from(EXCHANGES) + SPARE_INTERVALS) * interval;
        let mut exchanges = 0;
        while exchanges < EXCHANGES && next_exchange(&mut peer, harness, deadline)? {
            exchanges += 1;
            match atdecc.as_capable(harness, 0) {
                Ok(true) => {}
                Ok(false) => {
                    evidence.push(note(
                        harness.now(),
                        format!("asCapable FALSE after exchange {exchanges}"),
                    ));
                    return Ok(Outcome::new(
                        Verdict::Warn,
                        format!(
                            "asCapable FALSE with responses {:.0} ms late, before the next \
                             request",
                            milliseconds(delay)
                        ),
                        evidence,
                    ));
                }
                Err(error) => {
                    return Ok(Outcome::inconclusive(
                        unreadable_as_capable(&error),
                        evidence,
                    ));
                }
            }
        }
        if exchanges < EXCHANGES {
            return Ok(Outcome::inconclusive(
                format!(
                    "the DUT made only {exchanges} exchanges with responses {:.0} ms late, too \
                     few to tell",
                    milliseconds(delay)
                ),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "asCapable stayed TRUE through {} exchanges each with responses 15 ms, 100 ms and \
             {:.0} ms late",
            EXCHANGES,
            milliseconds(interval * 6 / 10)
        ),
        evidence,
    ))
}

/// A test for devices that may be domain 0's grandmaster, whose Announce
/// and Sync show on the wire.
fn domain0_grandmaster_capable(pics: &Pics) -> Option<&'static str> {
    (!pics.gptp.grandmaster_capable())
        .then_some("the DUT is not grandmaster capable in domain 0 (priority1 255)")
}

/// Whether a message is the DUT's Announce or Sync in domain 0.
fn is_duts_domain0(message: &gptp::Message, tester: ClockIdentity) -> bool {
    is_domain0_time(message)
        && matches!(
            message.message_type(),
            MessageType::Announce | MessageType::Sync
        )
        && message.header.source.clock != tester
}

/// The DUT alone on the link leads domain 0: its Announce and Sync
/// intervals.
fn domain0_intervals(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 16 * SECOND;
    const LIMITS: [(MessageType, &str, i8, Nanos, Nanos); 2] = [
        (
            MessageType::Announce,
            "Announce",
            0,
            900 * MILLISECOND,
            1500 * MILLISECOND,
        ),
        (MessageType::Sync, "Sync", -3, 112_500_000, 187_500_000),
    ];

    let tester = peer.pdelay.identity().clock;
    let up = harness.now();
    let mut messages: Vec<(Nanos, MessageType, i8)> = Vec::new();
    peer.run_until(harness, up + OBSERVE, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain0(message, tester)
        {
            messages.push((*time, message.message_type(), message.header.log_interval));
        }
        Control::Continue
    })?;
    evidence.push(note(up, "the link came up, with no other grandmaster"));
    let mut summary = Vec::new();
    for (message_type, name, default, minimum, maximum) in LIMITS {
        let sent: Vec<(Nanos, i8)> = messages
            .iter()
            .filter(|(_, kind, _)| *kind == message_type)
            .map(|(time, _, log)| (*time, *log))
            .collect();
        let Some(&(first, log_interval)) = sent.first() else {
            return Ok(Outcome::fail(
                format!(
                    "the DUT, grandmaster capable and alone on the link, sent no domain 0 \
                     {name} in 16 s"
                ),
                std::mem::take(evidence),
            ));
        };
        evidence.push(note(first, format!("the DUT's first domain 0 {name}")));
        if log_interval != default {
            return Ok(Outcome::inconclusive(
                format!(
                    "the DUT sends {name} at logMessageInterval {log_interval}, not the default \
                     {default}, and the limits are for the default"
                ),
                std::mem::take(evidence),
            ));
        }
        if sent.len() < 3 {
            return Ok(Outcome::fail(
                format!("only {} domain 0 {name} in 16 s", sent.len()),
                std::mem::take(evidence),
            ));
        }
        let gaps: Vec<(Nanos, Nanos)> = sent
            .windows(2)
            .map(|pair| (pair[1].0, pair[1].0 - pair[0].0))
            .collect();
        if let Some(&(time, gap)) = gaps
            .iter()
            .find(|(_, gap)| !(minimum..=maximum).contains(gap))
        {
            evidence.push(note(
                time,
                format!("{name} interval {:.3} ms", milliseconds(gap)),
            ));
            return Ok(Outcome::fail(
                format!(
                    "a domain 0 {name} interval of {:.3} ms, outside {:.1} ms to {:.1} ms",
                    milliseconds(gap),
                    milliseconds(minimum),
                    milliseconds(maximum)
                ),
                std::mem::take(evidence),
            ));
        }
        let shortest = gaps.iter().map(|(_, gap)| *gap).min().unwrap_or(0);
        let longest = gaps.iter().map(|(_, gap)| *gap).max().unwrap_or(0);
        summary.push(format!(
            "{} {name} intervals from {:.3} ms to {:.3} ms",
            gaps.len(),
            milliseconds(shortest),
            milliseconds(longest)
        ));
    }
    Ok(Outcome::pass(summary.join("; "), Vec::new()))
}

/// Runs the tester as domain 0's grandmaster until the DUT follows it:
/// the outcome when it does not.
fn lead_domain0(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<(), Outcome>, HarnessError> {
    const LEAD: Nanos = 6 * SECOND;
    const QUIET: Nanos = 2 * SECOND;

    let tester = peer.pdelay.identity().clock;
    let up = harness.now();
    evidence.push(note(
        up,
        "the tester leads domain 0 as a better grandmaster",
    ));
    let mut last_duts = None;
    peer.run_until(harness, up + LEAD, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain0(message, tester)
        {
            last_duts = Some(*time);
        }
        Control::Continue
    })?;
    if let Some(last) = last_duts
        && last > harness.now() - QUIET
    {
        evidence.push(note(last, "the DUT's last domain 0 Announce or Sync"));
        return Ok(Err(Outcome::inconclusive(
            "the DUT kept sending domain 0 Announce or Sync with a better grandmaster on the \
             link: it does not follow the tester, so its timeouts cannot be seen",
            std::mem::take(evidence),
        )));
    }
    Ok(Ok(()))
}

/// Runs until the DUT's first domain 0 Announce or Sync, or `deadline`.
fn first_domain0(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
) -> Result<Option<Nanos>, HarnessError> {
    let tester = peer.pdelay.identity().clock;
    let mut first = None;
    peer.run_until(harness, deadline, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain0(message, tester)
        {
            first = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    Ok(first)
}

/// How far the DUT's clock may run from the tester's, in parts per
/// million, when a timeout of the DUT's is timed on the tester's clock:
/// the 100 ppm a gPTP clock may be off nominal.
const CLOCK_TOLERANCE_PPM: Nanos = 100;

/// `length` shortened (`sign` -1) or lengthened (`sign` 1) by
/// [`CLOCK_TOLERANCE_PPM`].
fn with_clock_tolerance(length: Nanos, sign: Nanos) -> Nanos {
    length + sign * length * CLOCK_TOLERANCE_PPM / 1_000_000
}

/// Judges the time from the tester's last message to the DUT's first:
/// no earlier than `minimum`, and by `latest`, each widened by
/// [`CLOCK_TOLERANCE_PPM`].
fn judge_timeout(
    name: &str,
    elapsed: Option<Nanos>,
    minimum: Nanos,
    latest: Nanos,
    waited: Nanos,
) -> Outcome {
    let earliest = with_clock_tolerance(minimum, -1);
    let latest_allowed = with_clock_tolerance(latest, 1);
    let Some(elapsed) = elapsed else {
        return Outcome::fail(
            format!(
                "no domain 0 Announce or Sync from the DUT {:.3} s after the tester's last \
                 {name}: it did not time out",
                milliseconds(waited) / 1000.0
            ),
            Vec::new(),
        );
    };
    if elapsed < earliest {
        return Outcome::fail(
            format!(
                "the DUT took over {:.3} ms after the last {name}: its {name} receipt timeout \
                 is shorter than {:.1} ms, even allowing {CLOCK_TOLERANCE_PPM} ppm between the \
                 clocks",
                milliseconds(elapsed),
                milliseconds(minimum)
            ),
            Vec::new(),
        );
    }
    if elapsed > latest_allowed {
        return Outcome::fail(
            format!(
                "the DUT took over only {:.3} ms after the last {name}, past {:.4} ms, even \
                 allowing {CLOCK_TOLERANCE_PPM} ppm between the clocks",
                milliseconds(elapsed),
                milliseconds(latest)
            ),
            Vec::new(),
        );
    }
    Outcome::pass(
        format!(
            "the DUT took over {:.3} ms after the last {name}, within {:.1} ms to {:.4} ms, \
             allowing {CLOCK_TOLERANCE_PPM} ppm between the clocks",
            milliseconds(elapsed),
            milliseconds(minimum),
            milliseconds(latest)
        ),
        Vec::new(),
    )
}

/// The longest Sync interval, which the DUT's first Sync after it takes
/// over may come within.
const LONGEST_SYNC_INTERVAL: Nanos = 187_500_000;

fn domain0_timing(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut peer = TimePeer::new(harness, 0);
    peer.cycle_link(harness, SECOND)?;
    let mut evidence = Vec::new();
    let intervals = domain0_intervals(&mut peer, harness, &mut evidence)?;
    if intervals.verdict != Verdict::Pass {
        return Ok(intervals);
    }
    evidence.push(note(harness.now(), intervals.summary.clone()));
    peer.domain0 = Some(Domain0Grandmaster::new(harness, 0));
    if let Err(outcome) = lead_domain0(&mut peer, harness, &mut evidence)? {
        return Ok(outcome);
    }
    let sync = sync_receipt_timeout(&mut peer, harness, &mut evidence)?;
    if sync.verdict != Verdict::Pass {
        return Ok(Outcome::new(sync.verdict, sync.summary, evidence));
    }
    if let Some(domain0) = peer.domain0.as_mut() {
        domain0.syncing = true;
    }
    if let Err(outcome) = lead_domain0(&mut peer, harness, &mut evidence)? {
        return Ok(outcome);
    }
    let announce = announce_receipt_timeout(&mut peer, harness, &mut evidence)?;
    if announce.verdict != Verdict::Pass {
        return Ok(Outcome::new(announce.verdict, announce.summary, evidence));
    }
    Ok(Outcome::pass(
        format!(
            "{}; Sync timeout: {}; Announce timeout: {}",
            intervals.summary, sync.summary, announce.summary
        ),
        evidence,
    ))
}

/// The tester leading, it stops Announce and the DUT takes over.
fn announce_receipt_timeout(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const MINIMUM: Nanos = 3 * SECOND;
    const MAXIMUM: Nanos = 4_500 * MILLISECOND;
    const WAIT: Nanos = 6 * SECOND;

    let mut last = None;
    let deadline = harness.now() + 2 * SECOND;
    peer.run_until(harness, deadline, &mut |event| {
        if let TimeEvent::Domain0Sent(Sent::Announce { time, .. }) = event {
            last = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let Some(last) = last else {
        return Ok(Outcome::inconclusive(
            "the tester sent no Announce",
            Vec::new(),
        ));
    };
    if let Some(domain0) = peer.domain0.as_mut() {
        domain0.announcing = false;
    }
    evidence.push(note(last, "the tester's last Announce; its Sync goes on"));
    let first = first_domain0(peer, harness, last + WAIT)?;
    if let Some(first) = first {
        evidence.push(note(first, "the DUT's first domain 0 Announce or Sync"));
    }
    Ok(judge_timeout(
        "Announce",
        first.map(|first| first - last),
        MINIMUM,
        MAXIMUM + LONGEST_SYNC_INTERVAL,
        WAIT,
    ))
}

/// The tester leading, it stops Sync just after an Announce and the DUT
/// takes over before the next.
fn sync_receipt_timeout(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const MINIMUM: Nanos = 375 * MILLISECOND;
    const MAXIMUM: Nanos = 562_500_000;
    const WAIT: Nanos = 950 * MILLISECOND;

    let mut announced = false;
    let mut last = None;
    let deadline = harness.now() + 2 * SECOND;
    peer.run_until(harness, deadline, &mut |event| {
        match event {
            TimeEvent::Domain0Sent(Sent::Announce { .. }) => announced = true,
            TimeEvent::Domain0Sent(Sent::Sync { time, .. }) if announced => {
                last = Some(*time);
                return Control::Stop;
            }
            _ => {}
        }
        Control::Continue
    })?;
    let Some(last) = last else {
        return Ok(Outcome::inconclusive("the tester sent no Sync", Vec::new()));
    };
    if let Some(domain0) = peer.domain0.as_mut() {
        domain0.syncing = false;
    }
    evidence.push(note(last, "the tester's last Sync; its Announce goes on"));
    let first = first_domain0(peer, harness, last + WAIT)?;
    if let Some(first) = first {
        evidence.push(note(first, "the DUT's first domain 0 Announce or Sync"));
    }
    Ok(judge_timeout(
        "Sync",
        first.map(|first| first - last),
        MINIMUM,
        MAXIMUM + LONGEST_SYNC_INTERVAL,
        WAIT,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_window_allows_100_ppm_between_the_clocks() {
        let minimum = 375 * MILLISECOND;
        let latest = 750 * MILLISECOND;
        let judge = |elapsed| judge_timeout("Sync", Some(elapsed), minimum, latest, SECOND).verdict;
        // 100 ppm of 375 ms is 37.5 us, and of 750 ms 75 us.
        assert_eq!(judge(minimum - 37_500), Verdict::Pass);
        assert_eq!(judge(minimum - 37_501), Verdict::Fail);
        assert_eq!(judge(latest + 75_000), Verdict::Pass);
        assert_eq!(judge(latest + 75_001), Verdict::Fail);
    }
}
