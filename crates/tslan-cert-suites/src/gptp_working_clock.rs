//! AVB Core Profile 0.9: the Working Clock, gPTP domain 1 (§2.1, §2.2,
//! §2.4 and its status query, §2.5), for devices whose PICS says
//! `working_clock`.
//!
//! The tester runs domain 1 on its port beside domain 0
//! ([`TimePeer`]): as the Working Clock grandmaster for an endpoint that
//! follows the clock, or as a neighbor that takes the time of a DUT that
//! is the grandmaster. A grandmaster's behavior shows on the wire. What an
//! endpoint does with the time does not, so those tests read it with the
//! Working Clock status query, and are INCONCLUSIVE without it.

use gptp::link::CMLDS;
use gptp::{ClockIdentity, Message, MessageType};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::domain1::{
    DOMAIN, StatusReading, TimeEvent, TimePeer, WorkingClockEvent, precise_link,
};
use tslan_cert_engine::domain1_status::{
    NO_SUCH_DESCRIPTOR, NOT_IMPLEMENTED, PROTOCOL_VERSION, StatusFlags,
};
use tslan_cert_engine::gptp_grandmaster::{interval, is_domain0_time};
use tslan_cert_engine::peer::{Control, RunEnd, clock_identity};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MICROSECOND, MILLISECOND, Nanos, Outcome, SECOND, Verdict,
    milliseconds,
};

use crate::{Observes, Pics, TestCase, UntestedRequirement};

/// The Working Clock requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[];

/// The Working Clock's tests.
pub static TESTS: [TestCase; 14] = [
    TestCase {
        id: "CORE-26.1",
        requirement: "CORE-26",
        title: "Grandmaster ignores domain 0 changes",
        purpose: "As domain 0's grandmaster, steps its time by 5 ms, changes its rate by 200 ppm \
            and hands over to another grandmaster with a step of -5 ms, while it takes the DUT's \
            Working Clock as a neighbor in domain 1. The DUT's Working Clock must not step by a \
            tenth of domain 0's step, nor change its rate by a tenth of domain 0's change, at \
            any of them; smaller steps and rate changes are CORE-30.1's.",
        observes: Observes::Wire,
        duration_seconds: 20,
        applies: working_clock_grandmasters,
        ports: 1,
        run: grandmaster_ignores_domain0,
    },
    TestCase {
        id: "CORE-26.2",
        requirement: "CORE-26",
        title: "Endpoint ignores domain 0 changes",
        purpose: "As domain 0's grandmaster and the Working Clock's, steps domain 0's time by \
            5 ms, changes its rate by 200 ppm and hands over to another grandmaster, reading the \
            DUT's Working Clock status before and 1 s after each: the DUT must stay locked, with \
            no Sync rejected, no holdover and no loss, and its Working Clock time must not move \
            by more than 50 us against the tester's. On a link measured coarser than 800 ns the \
            time cannot be judged, and the test ends INCONCLUSIVE unless the status fails it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 16,
        applies: working_clock_endpoints,
        ports: 1,
        run: endpoint_ignores_domain0,
    },
    TestCase {
        id: "CORE-27.1",
        requirement: "CORE-27",
        title: "Fast start Pdelay at -5",
        purpose: "Brings the link up and records the DUT's Common Mean Link Delay Service \
            Pdelay_Req for 1 s: the first must say logMessageInterval -5, and the first three \
            intervals must lie between 28.125 ms and 46.875 ms (31.25 ms, 10% early to 50% \
            late, as §2.2 allows at 1 s).",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: crate::working_clock,
        ports: 1,
        run: fast_start,
    },
    TestCase {
        id: "CORE-28.1",
        requirement: "CORE-28",
        title: "Grandmaster keeps its port role",
        purpose: "Takes the DUT's Working Clock as a neighbor, then announces a better \
            grandmaster in domain 1 for 3 s. With its port roles fixed the DUT runs no BTCA \
            there, so its Sync must keep coming, with no gap of 3 Sync intervals.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: working_clock_grandmasters,
        ports: 1,
        run: grandmaster_keeps_role,
    },
    TestCase {
        id: "CORE-28.2",
        requirement: "CORE-28",
        title: "Endpoint keeps its port role",
        purpose: "As the Working Clock grandmaster, stops its domain 1 Announce for 4 s, then \
            announces a worse grandmaster for 4 s, still sending Sync. The DUT's port faces the \
            grandmaster, a TimeReceiverPort, so it must send no domain 1 Announce or Sync at \
            any time.",
        observes: Observes::Wire,
        duration_seconds: 11,
        applies: working_clock_endpoints,
        ports: 1,
        run: endpoint_keeps_role,
    },
    TestCase {
        id: "CORE-29.1",
        requirement: "CORE-29",
        title: "Grandmaster Sync at -7 or -6",
        purpose: "Takes the DUT's Working Clock as a neighbor for 2 s: every Sync must say the \
            logMessageInterval its PICS gives, -7 or -6, and the median interval must lie \
            between 90% and 150% of it. That the DUT supports the other value too is the \
            vendor's to declare: the tester cannot configure it.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: working_clock_grandmasters,
        ports: 1,
        run: grandmaster_sync_interval,
    },
    TestCase {
        id: "CORE-29.2",
        requirement: "CORE-29",
        title: "Endpoint locks at -7 and -6",
        purpose: "As the Working Clock grandmaster, sends Sync at -7 (7.8125 ms) and then at \
            -6 (15.625 ms), reading the DUT's status 1 s into each: it must be locked, with no \
            holdover or loss and its valid Syncs counting up.",
        observes: Observes::WireAndManagement,
        duration_seconds: 5,
        applies: working_clock_endpoints,
        ports: 1,
        run: endpoint_sync_intervals,
    },
    TestCase {
        id: "CORE-30.1",
        requirement: "CORE-30",
        title: "Grandmaster rate limits",
        purpose: "Takes the DUT's Working Clock as a neighbor for 6 s. Between Syncs its time \
            must never jump by more than 1 us from its rate, its rate over 250 ms windows must \
            not change by more than 1 ppm between windows up to 1 s apart, and its rate must \
            stay within 100 ppm of the tester's clock.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: working_clock_grandmasters,
        ports: 1,
        run: grandmaster_rate_limits,
    },
    TestCase {
        id: "CORE-31.1",
        requirement: "CORE-31",
        title: "Grandmaster Sync after 2 exchanges",
        purpose: "Brings the link up as a domain 1 neighbor and answers the DUT's CMLDS \
            Pdelay_Req. A grandmaster sends Sync once its port is asCapable, so its first Sync \
            must come after the second exchange and before the third.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: working_clock_grandmasters,
        ports: 1,
        run: grandmaster_as_capable,
    },
    TestCase {
        id: "CORE-31.2",
        requirement: "CORE-31",
        title: "Endpoint asCapable after 2 exchanges",
        purpose: "Brings the link up and answers the DUT's CMLDS Pdelay_Req, reading domain \
            1's asCapable through the status query after each exchange: FALSE after the first, \
            TRUE after the second.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: working_clock_endpoints,
        ports: 1,
        run: endpoint_as_capable,
    },
    TestCase {
        id: "CORE-32.1",
        requirement: "CORE-32",
        title: "Endpoint plausibility and holdover",
        purpose: "As the Working Clock grandmaster, sends one Sync whose time is 10 us off, and \
            later one whose rate ratio is 300 ppm off: the DUT must reject each, its rejected \
            count rising by one, and stay locked. Then stops Sync for 300 ms, reading the DUT's \
            status about every millisecond: counted from the last Sync, the DUT must indicate \
            holdover at syncReceiptTimeout Sync intervals (23.4 ms by default) and loss at its \
            holdover time (50 ms by default), each no earlier than 1 ms before and no later \
            than one Sync interval after.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: working_clock_endpoints,
        ports: 1,
        run: endpoint_integrity,
    },
    TestCase {
        id: "CORE-33.1",
        requirement: "CORE-33",
        title: "Working Clock status query",
        purpose: "Brings the link up as the DUT's Working Clock grandmaster, or as its \
            neighbor when the DUT is the grandmaster, and sends GET_WORKING_CLOCK_STATUS for \
            the DUT's AVB_INTERFACE. The answer must follow §2.5: protocol_version 1 or later, \
            RUNNING set and bit 7 clear, and GRANDMASTER as the PICS says. The state flags and \
            an interface the DUT does not have are CORE-43.1's. The query is recommended, so a \
            DUT that does not answer, or answers NOT_IMPLEMENTED, gets WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: crate::working_clock,
        ports: 1,
        run: status_query,
    },
    TestCase {
        id: "CORE-43.1",
        requirement: "CORE-43",
        title: "Working Clock status states",
        purpose: "Brings the link up as in CORE-33.1 and sends GET_WORKING_CLOCK_STATUS for \
            the DUT's AVB_INTERFACE at once and again 1 s later. Each status must set at most \
            one of LOCKED, HOLDOVER and LOST, and none of them where the DUT is the \
            grandmaster; NOT_IMPLEMENTED at first and a status later is a fault, as \
            NOT_IMPLEMENTED is for a device with no Working Clock. Then it asks for an \
            AVB_INTERFACE the DUT does not have, which must give NO_SUCH_DESCRIPTOR. A DUT that \
            gives no status at all is left to CORE-33.1.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: crate::working_clock,
        ports: 1,
        run: status_states,
    },
    TestCase {
        id: "CORE-43.2",
        requirement: "CORE-43",
        title: "Status query without the Working Clock",
        purpose: "Sends GET_WORKING_CLOCK_STATUS to a DUT whose PICS says it does not run the \
            Working Clock: it has no status to give, so it must answer NOT_IMPLEMENTED, or not \
            take the query at all and send nothing.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: without_working_clock,
        ports: 1,
        run: status_without_working_clock,
    },
];

/// A test for devices that do not run the Working Clock.
fn without_working_clock(pics: &Pics) -> Option<&'static str> {
    pics.working_clock
        .then_some("the DUT runs the Working Clock (see CORE-43.1)")
}

/// The time a Working Clock endpoint has to lock, or a grandmaster to start
/// sending: generous, so a DUT that is slow at something else is not
/// judged here.
const LOCK_WAIT: Nanos = 5 * SECOND;

/// How long the link stays down when the tester cycles it.
const LINK_DOWN: Nanos = 100 * MILLISECOND;

/// The time the DUT is given to take in a message before its state is read.
const SETTLE: Nanos = 5 * MILLISECOND;

/// A clock identity for a grandmaster the tester announces as another's.
const OTHER_GRANDMASTER: ClockIdentity = ClockIdentity(0x0274_73ff_fe6c_0099);

/// A test for Working Clock grandmasters.
pub fn working_clock_grandmasters(pics: &Pics) -> Option<&'static str> {
    if !pics.working_clock {
        return Some("the DUT does not run the Working Clock");
    }
    (!pics.gptp.working_clock_grandmaster).then_some("the DUT is not the Working Clock grandmaster")
}

/// A test for endpoints that follow the Working Clock.
pub fn working_clock_endpoints(pics: &Pics) -> Option<&'static str> {
    if !pics.working_clock {
        return Some("the DUT does not run the Working Clock");
    }
    pics.gptp
        .working_clock_grandmaster
        .then_some("the DUT is the Working Clock grandmaster, not an endpoint that follows it")
}

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

fn microseconds(time: Nanos) -> f64 {
    time as f64 / 1_000.0
}

/// Whether a message is the DUT's in domain 1: not from the tester.
fn is_duts_domain1(message: &Message, tester: ClockIdentity, message_type: MessageType) -> bool {
    message.header.domain == DOMAIN
        && message.header.major_sdo_id == 1
        && message.message_type() == message_type
        && message.header.source.clock != tester
}

/// The tester's own clock identity on port 0.
fn tester_clock(harness: &dyn Harness) -> ClockIdentity {
    clock_identity(harness.mac(0))
}

/// Finds the DUT's entity before the clock starts, as finding it stops
/// the clock: the outcome when it cannot be found.
fn discover(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Result<Evidence, Outcome> {
    match atdecc.entity(harness, 0) {
        Ok(entity) => Ok(note(
            harness.now(),
            format!("reads the DUT's Working Clock status from {entity}"),
        )),
        Err(error) => Err(Outcome::inconclusive(
            format!("the DUT's Working Clock status cannot be read: {error}"),
            Vec::new(),
        )),
    }
}

/// Reads the DUT's Working Clock status: the reading, or the outcome when
/// it cannot be read.
fn read(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
) -> Result<StatusReading, Outcome> {
    peer.status(harness, atdecc).map_err(|error| {
        Outcome::inconclusive(
            format!("the DUT's Working Clock status cannot be read: {error}"),
            Vec::new(),
        )
    })
}

/// Runs the clock, reading the DUT's status every 100 ms, until it says it
/// is locked: the reading, or the outcome when it never does in
/// [`LOCK_WAIT`].
fn wait_locked(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<StatusReading, Outcome>, HarnessError> {
    let deadline = harness.now() + LOCK_WAIT;
    loop {
        let wake = harness.now() + 100 * MILLISECOND;
        peer.run_until(harness, wake, &mut |_| Control::Continue)?;
        let reading = match read(peer, harness, atdecc) {
            Ok(reading) => reading,
            Err(outcome) => return Ok(Err(outcome)),
        };
        if reading.status.locked() {
            evidence.push(note(
                harness.now(),
                format!("locked, {} valid Syncs", reading.status.valid_syncs),
            ));
            return Ok(Ok(reading));
        }
        if harness.now() >= deadline {
            return Ok(Err(Outcome::inconclusive(
                format!(
                    "the DUT did not lock to the tester's Working Clock in {} s: it says {}",
                    LOCK_WAIT / SECOND,
                    reading.status.describe()
                ),
                std::mem::take(evidence),
            )));
        }
    }
}

/// Runs the tester as a domain 1 neighbor until the DUT's first domain 1
/// Sync: its arrival, or none in [`LOCK_WAIT`].
fn wait_first_sync(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
) -> Result<Option<Nanos>, HarnessError> {
    let tester = tester_clock(harness);
    let mut first = None;
    let deadline = harness.now() + LOCK_WAIT;
    peer.run_until(harness, deadline, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain1(message, tester, MessageType::Sync)
        {
            first = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    Ok(first)
}

/// A sample of the DUT's Working Clock: its time at the arrival of its
/// Sync, on the tester's clock.
#[derive(Debug, Clone, Copy)]
struct Sample {
    arrival: Nanos,
    time: Nanos,
}

/// Runs the clock until `deadline`, taking every sample of the DUT's
/// Working Clock, and counting the DUT's domain 0 Announce.
fn collect_samples(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
    samples: &mut Vec<Sample>,
    domain0_announces: &mut u32,
) -> Result<(), HarnessError> {
    let tester = tester_clock(harness);
    peer.run_until(harness, deadline, &mut |event| {
        match event {
            TimeEvent::WorkingClock(WorkingClockEvent::Sample { arrival, time, .. }) => {
                samples.push(Sample {
                    arrival: *arrival,
                    time: *time,
                });
            }
            TimeEvent::Message { message, .. }
                if is_domain0_time(message)
                    && message.message_type() == MessageType::Announce
                    && message.header.source.clock != tester =>
            {
                *domain0_announces += 1;
            }
            _ => {}
        }
        Control::Continue
    })?;
    Ok(())
}

/// The least squares line through the samples between `from` and
/// `until`: the time at `at`, and the rate. `None` with under 8 samples.
fn fit(samples: &[Sample], from: Nanos, until: Nanos, at: Nanos) -> Option<(f64, f64)> {
    let window: Vec<&Sample> = samples
        .iter()
        .filter(|sample| sample.arrival >= from && sample.arrival < until)
        .collect();
    if window.len() < 8 {
        return None;
    }
    let count = window.len() as f64;
    let origin_arrival = window[0].arrival;
    let origin_time = window[0].time;
    let points: Vec<(f64, f64)> = window
        .iter()
        .map(|sample| {
            (
                (sample.arrival - origin_arrival) as f64,
                (sample.time - origin_time) as f64,
            )
        })
        .collect();
    let mean_x = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let mean_y = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let covariance: f64 = points
        .iter()
        .map(|(x, y)| (x - mean_x) * (y - mean_y))
        .sum();
    let variance: f64 = points.iter().map(|(x, _)| (x - mean_x).powi(2)).sum();
    if variance <= 0.0 {
        return None;
    }
    let rate = covariance / variance;
    let x = (at - origin_arrival) as f64;
    let y = mean_y + rate * (x - mean_x);
    Some((origin_time as f64 + y, rate))
}

/// A change of domain 0 the tester makes, and how much it moves domain 0.
#[derive(Debug, Clone, Copy)]
enum Domain0Change {
    Step(Nanos),
    Rate(f64),
    Grandmaster(Nanos),
}

impl Domain0Change {
    const ALL: [Self; 3] = [
        Self::Step(5 * MILLISECOND),
        Self::Rate(200.0),
        Self::Grandmaster(-5 * MILLISECOND),
    ];

    fn describe(self) -> String {
        match self {
            Self::Step(by) => format!("stepped domain 0 by {:.0} ms", milliseconds(by)),
            Self::Rate(ppm) => format!("changed domain 0's rate by {ppm:.0} ppm"),
            Self::Grandmaster(by) => format!(
                "handed domain 0 to another grandmaster, its time {:.0} ms away",
                milliseconds(by)
            ),
        }
    }

    /// Makes the change at `now` on the tester's domain 0 grandmaster.
    fn apply(self, peer: &mut TimePeer, now: Nanos) {
        let Some(domain0) = peer.domain0.as_mut() else {
            return;
        };
        match self {
            Self::Step(by) => domain0.step(now, by),
            Self::Rate(ppm) => domain0.set_rate(now, ppm),
            Self::Grandmaster(by) => domain0.change_grandmaster(now, OTHER_GRANDMASTER, by),
        }
    }
}

fn grandmaster_ignores_domain0(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const BETWEEN: Nanos = 3 * SECOND;
    const DOMAIN0_LOCK: Nanos = 4 * SECOND;

    let mut peer = TimePeer::working_clock_neighbor(harness, 0).with_domain0_grandmaster(harness);
    peer.cycle_link(harness, LINK_DOWN)?;
    let mut evidence = Vec::new();
    let Some(first) = wait_first_sync(&mut peer, harness)? else {
        return Ok(Outcome::inconclusive(
            format!("the DUT sent no domain 1 Sync in {} s", LOCK_WAIT / SECOND),
            evidence,
        ));
    };
    evidence.push(note(first, "the DUT's first domain 1 Sync"));
    let mut samples = Vec::new();
    let mut ignored = 0;
    let settled = harness.now() + DOMAIN0_LOCK;
    collect_samples(&mut peer, harness, settled, &mut samples, &mut ignored)?;
    let mut domain0_announces = 0;
    let mut changes = Vec::new();
    for change in Domain0Change::ALL {
        let now = harness.now();
        change.apply(&mut peer, now);
        evidence.push(note(now, change.describe()));
        changes.push((now, change));
        let next = now + BETWEEN;
        collect_samples(
            &mut peer,
            harness,
            next,
            &mut samples,
            &mut domain0_announces,
        )?;
    }
    if domain0_announces > 0 {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent {domain0_announces} domain 0 Announce while the tester was \
                 grandmaster: it did not follow the tester's domain 0, so domain 0's changes \
                 could not reach it"
            ),
            evidence,
        ));
    }
    if let Err(reason) = peer.working_clock.as_ref().map_or(Ok(()), precise_link) {
        return Ok(Outcome::inconclusive(reason, evidence));
    }
    let mut failures = Vec::new();
    for (at, change) in changes {
        let before = fit(&samples, at - SECOND, at, at);
        let after = fit(
            &samples,
            at + 250 * MILLISECOND,
            at + 1250 * MILLISECOND,
            at,
        );
        let (Some((time_before, rate_before)), Some((time_after, rate_after))) = (before, after)
        else {
            return Ok(Outcome::inconclusive(
                format!(
                    "too few samples of the DUT's Working Clock around the change at {:.3} s",
                    milliseconds(at) / 1000.0
                ),
                evidence,
            ));
        };
        let step = time_after - time_before;
        let rate_change = (rate_after - rate_before) * 1e6;
        evidence.push(note(
            at,
            format!(
                "the Working Clock stepped {:.3} us and changed its rate {rate_change:.3} ppm",
                step / 1_000.0
            ),
        ));
        let (step_limit, rate_limit) = match change {
            Domain0Change::Step(by) | Domain0Change::Grandmaster(by) => {
                (by.abs() as f64 / 10.0, f64::INFINITY)
            }
            Domain0Change::Rate(ppm) => (f64::INFINITY, ppm.abs() / 10.0),
        };
        if step.abs() > step_limit || rate_change.abs() > rate_limit {
            failures.push(format!(
                "{}: the Working Clock moved with it, {:.3} us and {rate_change:.1} ppm",
                change.describe(),
                step / 1_000.0
            ));
        }
    }
    if let Some(first) = failures.first() {
        return Ok(Outcome::fail(first.clone(), evidence));
    }
    Ok(Outcome::pass(
        "the Working Clock did not move with domain 0's step, rate change or new grandmaster",
        evidence,
    ))
}

fn endpoint_ignores_domain0(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const DOMAIN0_LOCK: Nanos = 3 * SECOND;
    const TIME_LIMIT: Nanos = 50 * MICROSECOND;

    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let mut peer =
        TimePeer::working_clock_grandmaster(harness, 0, -7).with_domain0_grandmaster(harness);
    peer.cycle_link(harness, LINK_DOWN)?;
    if let Err(outcome) = wait_locked(&mut peer, harness, &mut atdecc, &mut evidence)? {
        return Ok(outcome);
    }
    let tester = tester_clock(harness);
    let mut domain0_announces = 0;
    let mut largest_move: Nanos = 0;
    let settled = harness.now() + DOMAIN0_LOCK;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let baseline = match read(&mut peer, harness, &mut atdecc) {
        Ok(reading) => reading,
        Err(outcome) => return Ok(outcome),
    };
    let Some(baseline_error) = peer.time_error(&baseline) else {
        return Ok(Outcome::inconclusive(
            "the DUT's status gives no Working Clock time",
            evidence,
        ));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "before: {}, time {:.3} us from the tester's",
            baseline.status.describe(),
            microseconds(baseline_error)
        ),
    ));
    for change in Domain0Change::ALL {
        let now = harness.now();
        change.apply(&mut peer, now);
        evidence.push(note(now, change.describe()));
        peer.run_until(harness, now + SECOND, &mut |event| {
            if let TimeEvent::Message { message, .. } = event
                && is_domain0_time(message)
                && message.message_type() == MessageType::Announce
                && message.header.source.clock != tester
            {
                domain0_announces += 1;
            }
            Control::Continue
        })?;
        let reading = match read(&mut peer, harness, &mut atdecc) {
            Ok(reading) => reading,
            Err(outcome) => return Ok(outcome),
        };
        let status = reading.status;
        let error = peer.time_error(&reading);
        evidence.push(note(
            harness.now(),
            format!(
                "after: {}, {} rejected, {} holdovers, {} losses, time {} from the tester's",
                status.describe(),
                status.rejected_syncs,
                status.holdovers,
                status.losses,
                error.map_or("unknown".to_owned(), |error| format!(
                    "{:.3} us",
                    microseconds(error)
                ))
            ),
        ));
        if domain0_announces > 0 {
            return Ok(Outcome::inconclusive(
                "the DUT sent domain 0 Announce while the tester was grandmaster: it did not \
                 follow the tester's domain 0, so domain 0's changes could not reach it",
                evidence,
            ));
        }
        let disturbed = !status.locked()
            || status.rejected_syncs != baseline.status.rejected_syncs
            || status.holdovers != baseline.status.holdovers
            || status.losses != baseline.status.losses;
        if disturbed {
            return Ok(Outcome::fail(
                format!(
                    "{}: the DUT's Working Clock was disturbed: {}, {} rejected, {} holdovers, \
                     {} losses",
                    change.describe(),
                    status.describe(),
                    status.rejected_syncs - baseline.status.rejected_syncs,
                    status.holdovers - baseline.status.holdovers,
                    status.losses - baseline.status.losses
                ),
                evidence,
            ));
        }
        let Some(error) = error else {
            return Ok(Outcome::inconclusive(
                format!(
                    "{}: the DUT's status gave no Working Clock time",
                    change.describe()
                ),
                evidence,
            ));
        };
        let moved = error - baseline_error;
        largest_move = largest_move.max(moved.abs());
        let precise = peer.working_clock.as_ref().map_or(Ok(()), precise_link);
        if moved.abs() > TIME_LIMIT && precise.is_ok() {
            return Ok(Outcome::fail(
                format!(
                    "{}: the DUT's Working Clock time moved {:.3} us against the tester's",
                    change.describe(),
                    microseconds(moved)
                ),
                evidence,
            ));
        }
    }
    let stayed = "the DUT stayed locked to the Working Clock through domain 0's step, rate \
        change and new grandmaster";
    if let Err(reason) = peer.working_clock.as_ref().map_or(Ok(()), precise_link) {
        return Ok(Outcome::inconclusive(
            format!(
                "{stayed}, its time moving at most {:.3} us against the tester's, but {reason}",
                microseconds(largest_move)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(stayed, evidence))
}

fn fast_start(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const NOMINAL: Nanos = 31_250_000;
    const MINIMUM: Nanos = NOMINAL * 9 / 10;
    const MAXIMUM: Nanos = NOMINAL * 3 / 2;
    const CHECKED: usize = 3;

    let mut peer = if pics.gptp.working_clock_grandmaster {
        TimePeer::working_clock_neighbor(harness, 0)
    } else {
        TimePeer::working_clock_grandmaster(harness, 0, -7)
    };
    peer.cycle_link(harness, LINK_DOWN)?;
    let up = harness.now();
    let mut requests: Vec<(Nanos, i8)> = Vec::new();
    peer.run_until(harness, up + SECOND, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
            && message.header.major_sdo_id == CMLDS
        {
            requests.push((*time, message.header.log_interval));
        }
        Control::Continue
    })?;
    let mut evidence = vec![note(up, "the link came up")];
    let Some(&(first, log_interval)) = requests.first() else {
        return Ok(Outcome::fail(
            "the DUT sent no Common Mean Link Delay Service Pdelay_Req in 1 s after the link \
             came up, so its link cannot carry domain 1",
            evidence,
        ));
    };
    evidence.push(note(
        first,
        format!("the first CMLDS Pdelay_Req, logMessageInterval {log_interval}"),
    ));
    if log_interval != -5 {
        return Ok(Outcome::fail(
            format!("the first CMLDS Pdelay_Req says logMessageInterval {log_interval}, not -5"),
            evidence,
        ));
    }
    if requests.len() <= CHECKED {
        return Ok(Outcome::fail(
            format!(
                "only {} CMLDS Pdelay_Req in 1 s, not one every 31.25 ms",
                requests.len()
            ),
            evidence,
        ));
    }
    for pair in requests[..=CHECKED].windows(2) {
        let gap = pair[1].0 - pair[0].0;
        evidence.push(note(
            pair[1].0,
            format!("interval {:.3} ms", milliseconds(gap)),
        ));
        if !(MINIMUM..=MAXIMUM).contains(&gap) {
            return Ok(Outcome::fail(
                format!(
                    "a fast start interval of {:.3} ms, outside 28.125 ms to 46.875 ms",
                    milliseconds(gap)
                ),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "CMLDS Pdelay_Req from the link coming up at -5, the first {CHECKED} intervals \
             within limits"
        ),
        evidence,
    ))
}

fn grandmaster_keeps_role(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 3 * SECOND;

    let mut peer = TimePeer::working_clock_neighbor(harness, 0);
    peer.cycle_link(harness, LINK_DOWN)?;
    let mut evidence = Vec::new();
    let Some(first) = wait_first_sync(&mut peer, harness)? else {
        return Ok(Outcome::inconclusive(
            format!("the DUT sent no domain 1 Sync in {} s", LOCK_WAIT / SECOND),
            evidence,
        ));
    };
    evidence.push(note(first, "the DUT's first domain 1 Sync"));
    let tester = tester_clock(harness);
    let start = harness.now();
    if let Some(working_clock) = peer.working_clock() {
        working_clock.announce_as(start, Some((1, OTHER_GRANDMASTER)));
    }
    evidence.push(note(
        start,
        format!("announces {OTHER_GRANDMASTER} with priority1 1 in domain 1"),
    ));
    let mut syncs: Vec<(Nanos, i8)> = Vec::new();
    peer.run_until(harness, start + OBSERVE, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain1(message, tester, MessageType::Sync)
        {
            syncs.push((*time, message.header.log_interval));
        }
        Control::Continue
    })?;
    let end = harness.now();
    let log_interval = syncs.first().map_or(-7, |(_, log)| *log);
    let limit = 3 * interval(log_interval);
    let mut previous = start;
    for (time, _) in syncs.iter().copied().chain([(end, 0)]) {
        if time - previous > limit {
            evidence.push(note(previous, "the last Sync before the gap"));
            return Ok(Outcome::fail(
                format!(
                    "no domain 1 Sync for {:.3} ms under a better grandmaster's Announce: the \
                     DUT gave up its port's role",
                    milliseconds(time - previous)
                ),
                evidence,
            ));
        }
        previous = time;
    }
    Ok(Outcome::pass(
        format!(
            "{} domain 1 Syncs in 3 s under a better grandmaster's Announce, none more than 3 \
             intervals apart",
            syncs.len()
        ),
        evidence,
    ))
}

fn endpoint_keeps_role(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const LOCK: Nanos = SECOND;
    const PHASE: Nanos = 4 * SECOND;

    let mut peer = TimePeer::working_clock_grandmaster(harness, 0, -7);
    peer.cycle_link(harness, LINK_DOWN)?;
    let tester = tester_clock(harness);
    let mut evidence = vec![note(harness.now(), "the link came up")];
    let mut sent: Vec<(Nanos, &'static str)> = Vec::new();
    let watch = |peer: &mut TimePeer,
                 harness: &mut dyn Harness,
                 until: Nanos,
                 sent: &mut Vec<(Nanos, &'static str)>|
     -> Result<RunEnd, HarnessError> {
        peer.run_until(harness, until, &mut |event| {
            if let TimeEvent::Message { message, time } = event {
                if is_duts_domain1(message, tester, MessageType::Sync) {
                    sent.push((*time, "Sync"));
                } else if is_duts_domain1(message, tester, MessageType::Announce) {
                    sent.push((*time, "Announce"));
                }
            }
            Control::Continue
        })
    };
    let lock = harness.now() + LOCK;
    watch(&mut peer, harness, lock, &mut sent)?;
    let stop = harness.now();
    if let Some(working_clock) = peer.working_clock() {
        working_clock.faults.no_announce = true;
    }
    evidence.push(note(stop, "stops its domain 1 Announce"));
    watch(&mut peer, harness, stop + PHASE, &mut sent)?;
    let worse = harness.now();
    if let Some(working_clock) = peer.working_clock() {
        working_clock.faults.no_announce = false;
        working_clock.announce_as(worse, Some((255, tester)));
    }
    evidence.push(note(
        worse,
        "announces itself with priority1 255 in domain 1",
    ));
    watch(&mut peer, harness, worse + PHASE, &mut sent)?;
    if let Some(&(time, kind)) = sent.first() {
        evidence.push(note(time, format!("the DUT's first domain 1 {kind}")));
        return Ok(Outcome::fail(
            format!(
                "the DUT sent {} domain 1 Announce or Sync on its TimeReceiverPort, the first \
                 {:.3} s after the link came up",
                sent.len(),
                milliseconds(time - evidence[0].time) / 1000.0
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "the DUT sent no domain 1 Announce or Sync with the grandmaster's Announce absent or \
         worse",
        evidence,
    ))
}

fn grandmaster_sync_interval(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 2 * SECOND;

    let configured = pics.gptp.working_clock_log_sync_interval;
    let mut peer = TimePeer::working_clock_neighbor(harness, 0);
    peer.cycle_link(harness, LINK_DOWN)?;
    let mut evidence = Vec::new();
    let Some(first) = wait_first_sync(&mut peer, harness)? else {
        return Ok(Outcome::inconclusive(
            format!("the DUT sent no domain 1 Sync in {} s", LOCK_WAIT / SECOND),
            evidence,
        ));
    };
    evidence.push(note(first, "the DUT's first domain 1 Sync"));
    let tester = tester_clock(harness);
    let mut syncs: Vec<(Nanos, i8)> = Vec::new();
    let start = harness.now();
    peer.run_until(harness, start + OBSERVE, &mut |event| {
        if let TimeEvent::Message { message, time } = event
            && is_duts_domain1(message, tester, MessageType::Sync)
        {
            syncs.push((*time, message.header.log_interval));
        }
        Control::Continue
    })?;
    if !matches!(configured, -7 | -6) {
        return Ok(Outcome::fail(
            format!("the PICS gives a domain 1 logSyncInterval of {configured}, not -7 or -6"),
            evidence,
        ));
    }
    if let Some(&(time, log)) = syncs.iter().find(|(_, log)| *log != configured) {
        evidence.push(note(
            time,
            format!("a Sync saying logMessageInterval {log}"),
        ));
        return Ok(Outcome::fail(
            format!(
                "domain 1 Sync at logMessageInterval {log}, not the {configured} its PICS gives"
            ),
            evidence,
        ));
    }
    let mut gaps: Vec<Nanos> = syncs.windows(2).map(|pair| pair[1].0 - pair[0].0).collect();
    if gaps.len() < 10 {
        return Ok(Outcome::fail(
            format!("only {} domain 1 Syncs in 2 s", syncs.len()),
            evidence,
        ));
    }
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2];
    let nominal = interval(configured);
    evidence.push(note(
        harness.now(),
        format!(
            "{} Syncs, median interval {:.4} ms",
            syncs.len(),
            milliseconds(median)
        ),
    ));
    if median * 10 < nominal * 9 || median * 2 > nominal * 3 {
        return Ok(Outcome::fail(
            format!(
                "a median domain 1 Sync interval of {:.4} ms against the {:.4} ms its header says",
                milliseconds(median),
                milliseconds(nominal)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "domain 1 Sync at logMessageInterval {configured}, median interval {:.4} ms",
            milliseconds(median)
        ),
        evidence,
    ))
}

fn endpoint_sync_intervals(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = TimePeer::working_clock_grandmaster(harness, 0, -7);
    peer.cycle_link(harness, LINK_DOWN)?;
    let mut previous = match wait_locked(&mut peer, harness, &mut atdecc, &mut evidence)? {
        Ok(reading) => reading.status,
        Err(outcome) => {
            return Ok(Outcome::fail(
                format!("at -7: {}", outcome.summary),
                outcome.evidence,
            ));
        }
    };
    for log_interval in [-7, -6] {
        let now = harness.now();
        if let Some(working_clock) = peer.working_clock() {
            working_clock.set_log_sync_interval(log_interval);
        }
        evidence.push(note(now, format!("sends Sync at {log_interval}")));
        peer.run_until(harness, now + SECOND, &mut |_| Control::Continue)?;
        let status = match read(&mut peer, harness, &mut atdecc) {
            Ok(reading) => reading.status,
            Err(outcome) => return Ok(outcome),
        };
        evidence.push(note(
            harness.now(),
            format!(
                "{}, {} valid Syncs, {} holdovers, {} losses",
                status.describe(),
                status.valid_syncs,
                status.holdovers,
                status.losses
            ),
        ));
        let followed = status.locked()
            && status.holdovers == previous.holdovers
            && status.losses == previous.losses
            && status.valid_syncs > previous.valid_syncs;
        if !followed {
            return Ok(Outcome::fail(
                format!(
                    "with Sync at {log_interval}, the DUT is {} with {} holdovers and {} losses \
                     more",
                    status.describe(),
                    status.holdovers - previous.holdovers,
                    status.losses - previous.losses
                ),
                evidence,
            ));
        }
        previous = status;
    }
    Ok(Outcome::pass(
        "the DUT stayed locked with Sync at -7 and at -6",
        evidence,
    ))
}

fn grandmaster_rate_limits(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 6 * SECOND;
    const STEP_LIMIT: f64 = 1_000.0;
    const WINDOW: Nanos = 250 * MILLISECOND;
    const RATE_CHANGE_LIMIT: f64 = 1.0;
    const RATE_LIMIT: f64 = 100.0;

    let mut peer = TimePeer::working_clock_neighbor(harness, 0);
    peer.cycle_link(harness, LINK_DOWN)?;
    let mut evidence = Vec::new();
    let Some(first) = wait_first_sync(&mut peer, harness)? else {
        return Ok(Outcome::inconclusive(
            format!("the DUT sent no domain 1 Sync in {} s", LOCK_WAIT / SECOND),
            evidence,
        ));
    };
    evidence.push(note(first, "the DUT's first domain 1 Sync"));
    let mut samples = Vec::new();
    let mut domain0_announces = 0;
    let start = harness.now();
    collect_samples(
        &mut peer,
        harness,
        start + OBSERVE,
        &mut samples,
        &mut domain0_announces,
    )?;
    if let Err(reason) = peer.working_clock.as_ref().map_or(Ok(()), precise_link) {
        return Ok(Outcome::inconclusive(reason, evidence));
    }
    if samples.len() < 100 {
        return Ok(Outcome::inconclusive(
            format!(
                "only {} samples of the DUT's Working Clock in 6 s",
                samples.len()
            ),
            evidence,
        ));
    }
    // Steps: a jump between Syncs from the rate of the interval before.
    for triple in samples.windows(3) {
        let [before, previous, sample] = triple else {
            continue;
        };
        let elapsed = (previous.arrival - before.arrival) as f64;
        if elapsed <= 0.0 {
            continue;
        }
        let rate = (previous.time - before.time) as f64 / elapsed;
        let expected = previous.time as f64 + rate * (sample.arrival - previous.arrival) as f64;
        let jump = sample.time as f64 - expected;
        if jump.abs() > STEP_LIMIT {
            evidence.push(note(
                sample.arrival,
                format!("a jump of {:.3} us", jump / 1_000.0),
            ));
            return Ok(Outcome::fail(
                format!(
                    "the Working Clock stepped {:.3} us between two Syncs",
                    jump / 1_000.0
                ),
                evidence,
            ));
        }
    }
    let (Some(first_sample), Some(last_sample)) = (samples.first(), samples.last()) else {
        return Ok(Outcome::inconclusive("no samples", evidence));
    };
    let overall = ((last_sample.time - first_sample.time) as f64
        / (last_sample.arrival - first_sample.arrival) as f64
        - 1.0)
        * 1e6;
    evidence.push(note(
        last_sample.arrival,
        format!("rate {overall:.3} ppm from the tester's clock over 6 s"),
    ));
    if overall.abs() > RATE_LIMIT {
        return Ok(Outcome::fail(
            format!("the Working Clock runs {overall:.1} ppm from nominal, over 100 ppm"),
            evidence,
        ));
    }
    let mut rates = Vec::new();
    let mut from = first_sample.arrival;
    while from + WINDOW <= last_sample.arrival {
        let middle = from + WINDOW / 2;
        if let Some((_, rate)) = fit(&samples, from, from + WINDOW, middle) {
            rates.push((middle, rate * 1e6));
        }
        from += WINDOW;
    }
    let apart = (SECOND / WINDOW) as usize;
    let mut largest = 0.0f64;
    for i in 0..rates.len() {
        for j in i + 1..rates.len().min(i + apart + 1) {
            let change = rates[j].1 - rates[i].1;
            if change.abs() > largest.abs() {
                largest = change;
            }
            if change.abs() > RATE_CHANGE_LIMIT {
                evidence.push(note(
                    rates[j].0,
                    format!(
                        "rate {:.3} ppm here, {:.3} ppm {:.0} ms before",
                        rates[j].1 - 1e6,
                        rates[i].1 - 1e6,
                        milliseconds(rates[j].0 - rates[i].0)
                    ),
                ));
                return Ok(Outcome::fail(
                    format!(
                        "the Working Clock's rate changed {change:.3} ppm within {:.0} ms",
                        milliseconds(rates[j].0 - rates[i].0)
                    ),
                    evidence,
                ));
            }
        }
    }
    Ok(Outcome::pass(
        format!(
            "no step, rate {overall:.3} ppm from nominal, the largest change within 1 s \
             {largest:.3} ppm"
        ),
        evidence,
    ))
}

fn grandmaster_as_capable(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut peer = TimePeer::working_clock_neighbor(harness, 0);
    peer.cycle_link(harness, LINK_DOWN)?;
    let tester = tester_clock(harness);
    let up = harness.now();
    let mut exchanges: Vec<Nanos> = Vec::new();
    let mut first_sync = None;
    peer.run_until(harness, up + LOCK_WAIT, &mut |event| match event {
        TimeEvent::WorkingClock(WorkingClockEvent::Exchange { time, .. }) => {
            exchanges.push(*time);
            Control::Continue
        }
        TimeEvent::Message { message, time }
            if is_duts_domain1(message, tester, MessageType::Sync) =>
        {
            first_sync = Some(*time);
            Control::Stop
        }
        _ => Control::Continue,
    })?;
    let mut evidence = vec![note(up, "the link came up")];
    for (i, time) in exchanges.iter().enumerate() {
        evidence.push(note(
            *time,
            format!("CMLDS exchange {} of the DUT's", i + 1),
        ));
    }
    let Some(first_sync) = first_sync else {
        return Ok(Outcome::fail(
            format!(
                "the DUT sent no domain 1 Sync in {} s, after {} exchanges",
                LOCK_WAIT / SECOND,
                exchanges.len()
            ),
            evidence,
        ));
    };
    evidence.push(note(first_sync, "the DUT's first domain 1 Sync"));
    match exchanges.len() {
        0 | 1 => Ok(Outcome::fail(
            format!(
                "the first domain 1 Sync came after {} exchanges: asCapable before 2",
                exchanges.len()
            ),
            evidence,
        )),
        2 => Ok(Outcome::pass(
            "the first domain 1 Sync came after the second exchange and before the third",
            evidence,
        )),
        count => Ok(Outcome::fail(
            format!("the first domain 1 Sync came only after {count} exchanges, not 2"),
            evidence,
        )),
    }
}

fn endpoint_as_capable(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = TimePeer::working_clock_grandmaster(harness, 0, -7);
    peer.cycle_link(harness, LINK_DOWN)?;
    let up = harness.now();
    evidence.push(note(up, "the link came up"));
    let mut exchanges = 0usize;
    let mut states = Vec::new();
    while exchanges < 2 {
        let counted = exchanges;
        let end = peer.run_until(harness, up + LOCK_WAIT, &mut |event| {
            if let TimeEvent::WorkingClock(WorkingClockEvent::Exchange { .. }) = event {
                exchanges += 1;
                return Control::Stop;
            }
            Control::Continue
        })?;
        if end == RunEnd::Deadline {
            return Ok(Outcome::inconclusive(
                format!(
                    "the DUT completed {counted} CMLDS exchanges in {} s",
                    LOCK_WAIT / SECOND
                ),
                evidence,
            ));
        }
        let settled = harness.now() + SETTLE;
        peer.run_until(harness, settled, &mut |_| Control::Continue)?;
        let mut during = 0usize;
        let reading = peer.status_observing(harness, &mut atdecc, &mut |event| {
            if let TimeEvent::WorkingClock(WorkingClockEvent::Exchange { .. }) = event {
                during += 1;
            }
            Control::Continue
        });
        let reading = match reading {
            Ok(reading) => reading,
            Err(error) => {
                return Ok(Outcome::inconclusive(
                    format!("the DUT's Working Clock status cannot be read: {error}"),
                    evidence,
                ));
            }
        };
        if during > 0 {
            return Ok(Outcome::inconclusive(
                "another exchange completed while the status was read",
                evidence,
            ));
        }
        let as_capable = reading.status.as_capable();
        evidence.push(note(
            harness.now(),
            format!(
                "after exchange {exchanges}: asCapable {}",
                if as_capable { "TRUE" } else { "FALSE" }
            ),
        ));
        states.push(as_capable);
    }
    match states.as_slice() {
        [false, true] => Ok(Outcome::pass(
            "domain 1's asCapable was FALSE after one exchange and TRUE after two",
            evidence,
        )),
        [true, ..] => Ok(Outcome::fail(
            "domain 1's asCapable was TRUE after one exchange",
            evidence,
        )),
        _ => Ok(Outcome::fail(
            "domain 1's asCapable was still FALSE after two exchanges",
            evidence,
        )),
    }
}

/// Runs the clock until the tester's next Sync has left with its
/// Follow_Up, then lets the DUT take it in.
fn next_tester_sync(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
) -> Result<Option<Nanos>, HarnessError> {
    let mut sent = None;
    let deadline = harness.now() + 100 * MILLISECOND;
    peer.run_until(harness, deadline, &mut |event| {
        if let TimeEvent::WorkingClock(WorkingClockEvent::Sync { time, .. }) = event {
            sent = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let settled = harness.now() + SETTLE;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    Ok(sent)
}

fn endpoint_integrity(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const LOG_SYNC_INTERVAL: i8 = -7;

    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = TimePeer::working_clock_grandmaster(harness, 0, LOG_SYNC_INTERVAL);
    peer.cycle_link(harness, LINK_DOWN)?;
    if let Err(outcome) = wait_locked(&mut peer, harness, &mut atdecc, &mut evidence)? {
        return Ok(outcome);
    }
    let settled = harness.now() + SECOND;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let plausibility = endpoint_plausibility(&mut peer, harness, &mut atdecc, &mut evidence)?;
    if plausibility.verdict != Verdict::Pass {
        return Ok(Outcome::new(
            plausibility.verdict,
            plausibility.summary,
            evidence,
        ));
    }
    let holdover = endpoint_holdover(
        &mut peer,
        harness,
        &mut atdecc,
        pics,
        LOG_SYNC_INTERVAL,
        &mut evidence,
    )?;
    if holdover.verdict != Verdict::Pass {
        return Ok(Outcome::new(holdover.verdict, holdover.summary, evidence));
    }
    Ok(Outcome::pass(
        format!("{}; {}", plausibility.summary, holdover.summary),
        evidence,
    ))
}

/// The plausibility check: one Sync with its time off, one with its rate.
fn endpoint_plausibility(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    evidence: &mut Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const TIME_OFFSET: Nanos = 10 * MICROSECOND;
    const RATE_OFFSET: f64 = 300.0;

    let mut previous = match read(peer, harness, atdecc) {
        Ok(reading) => reading.status,
        Err(outcome) => return Ok(outcome),
    };
    let probes: [(&str, Nanos, f64); 2] = [
        ("its time 10 us off", TIME_OFFSET, 0.0),
        ("its rate ratio 300 ppm off", 0, RATE_OFFSET),
    ];
    let mut taken = Vec::new();
    for (what, offset, rate) in probes {
        if let Some(working_clock) = peer.working_clock() {
            working_clock.faults.next_time_offset = offset;
            working_clock.faults.next_rate_offset_ppm = rate;
        }
        let Some(sent) = next_tester_sync(peer, harness)? else {
            return Ok(Outcome::inconclusive(
                "the tester sent no Sync to alter",
                Vec::new(),
            ));
        };
        evidence.push(note(sent, format!("sent a Sync with {what}")));
        let status = match read(peer, harness, atdecc) {
            Ok(reading) => reading.status,
            Err(outcome) => return Ok(outcome),
        };
        let rejected = status.rejected_syncs.wrapping_sub(previous.rejected_syncs);
        evidence.push(note(
            harness.now(),
            format!("{}, {rejected} more rejected", status.describe()),
        ));
        if rejected == 0 {
            taken.push(what);
        } else if !status.locked() {
            return Ok(Outcome::fail(
                format!(
                    "after rejecting a Sync with {what}, the DUT is {}, not locked",
                    status.describe()
                ),
                Vec::new(),
            ));
        }
        previous = status;
        let pause = harness.now() + 200 * MILLISECOND;
        peer.run_until(harness, pause, &mut |_| Control::Continue)?;
    }
    if taken.is_empty() {
        return Ok(Outcome::pass(
            "the DUT rejected the Sync with its time 10 us off and the one with its rate ratio \
             300 ppm off, and stayed locked",
            Vec::new(),
        ));
    }
    if let Err(reason) = peer.working_clock.as_ref().map_or(Ok(()), precise_link) {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT took a Sync with {}, but {reason}",
                taken.join(" and ")
            ),
            Vec::new(),
        ));
    }
    Ok(Outcome::fail(
        format!("the DUT took a Sync with {}", taken.join(" and ")),
        Vec::new(),
    ))
}

/// Holdover and loss: Sync stops for 300 ms.
fn endpoint_holdover(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    pics: &Pics,
    log_sync_interval: i8,
    evidence: &mut Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    const HOLD: Nanos = 300 * MILLISECOND;
    const EARLY: Nanos = MILLISECOND;

    let sync_interval = interval(log_sync_interval);
    let holdover_at = Nanos::from(pics.gptp.working_clock_sync_receipt_timeout) * sync_interval;
    let lost_at = Nanos::from(pics.gptp.max_clock_holdover_ns);
    let late = sync_interval;

    let settled = harness.now() + 500 * MILLISECOND;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let mut last = None;
    let deadline = harness.now() + 100 * MILLISECOND;
    peer.run_until(harness, deadline, &mut |event| {
        if let TimeEvent::WorkingClock(WorkingClockEvent::Sync { time, .. }) = event {
            last = Some(*time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let Some(last) = last else {
        return Ok(Outcome::inconclusive("the tester sent no Sync", Vec::new()));
    };
    let delay = peer
        .working_clock
        .as_ref()
        .and_then(|working_clock| working_clock.link_delay())
        .unwrap_or(0.0)
        .round() as Nanos;
    let last_arrival = last + delay;
    if let Some(working_clock) = peer.working_clock() {
        working_clock.faults.hold_syncs_until = Some(last + HOLD);
    }
    evidence.push(note(last, "the last Sync before 300 ms without"));
    // Each status the DUT gave, by when the query reached it, from the last
    // Sync.
    let mut readings: Vec<(Nanos, bool, bool)> = Vec::new();
    while harness.now() < last + HOLD - 10 * MILLISECOND {
        let reading = match read(peer, harness, atdecc) {
            Ok(reading) => reading,
            Err(outcome) => return Ok(outcome),
        };
        let since = reading.sent + delay - last_arrival;
        let status = reading.status;
        readings.push((since, status.holdover(), status.lost()));
        if status.lost() {
            break;
        }
    }
    let first_holdover = readings.iter().find(|(_, holdover, _)| *holdover);
    let first_lost = readings.iter().find(|(_, _, lost)| *lost);
    let last_locked = readings
        .iter()
        .rev()
        .find(|(_, holdover, lost)| !holdover && !lost);
    let last_not_lost = readings.iter().rev().find(|(_, _, lost)| !lost);
    let widest = readings
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .max()
        .unwrap_or(0);
    let ms = |time: Nanos| format!("{:.3} ms", milliseconds(time));
    if let Some((since, ..)) = first_holdover {
        evidence.push(note(
            last_arrival + since,
            format!("holdover at {}", ms(*since)),
        ));
    }
    if let Some((since, ..)) = first_lost {
        evidence.push(note(
            last_arrival + since,
            format!("lost at {}", ms(*since)),
        ));
    }
    evidence.push(note(
        harness.now(),
        format!(
            "{} status readings, at most {} apart; holdover expected at {}, loss at {}",
            readings.len(),
            ms(widest),
            ms(holdover_at),
            ms(lost_at)
        ),
    ));
    if let Some((since, ..)) = first_holdover
        && *since < holdover_at - EARLY
    {
        return Ok(Outcome::fail(
            format!(
                "holdover {} after the last Sync, before {}",
                ms(*since),
                ms(holdover_at)
            ),
            Vec::new(),
        ));
    }
    if let Some((since, ..)) = last_locked
        && *since > holdover_at + late
    {
        return Ok(Outcome::fail(
            format!(
                "still locked {} after the last Sync, past {} plus one Sync interval",
                ms(*since),
                ms(holdover_at)
            ),
            Vec::new(),
        ));
    }
    if let Some((since, ..)) = first_lost
        && *since < lost_at - EARLY
    {
        return Ok(Outcome::fail(
            format!(
                "lost the clock {} after the last Sync, before its holdover time of {}",
                ms(*since),
                ms(lost_at)
            ),
            Vec::new(),
        ));
    }
    if let Some((since, ..)) = last_not_lost
        && *since > lost_at + late
    {
        return Ok(Outcome::fail(
            format!(
                "had not lost the clock {} after the last Sync, past its holdover time of {} \
                 counted from the last valid Sync",
                ms(*since),
                ms(lost_at)
            ),
            Vec::new(),
        ));
    }
    if first_lost.is_none() {
        return Ok(Outcome::fail(
            "never indicated that the clock was lost",
            Vec::new(),
        ));
    }
    if first_holdover.is_none() {
        if widest > late {
            return Ok(Outcome::inconclusive(
                "no reading showed holdover, but the readings came too far apart to be sure",
                Vec::new(),
            ));
        }
        return Ok(Outcome::fail(
            "never indicated holdover before the clock was lost",
            Vec::new(),
        ));
    }
    if widest > late {
        return Ok(Outcome::inconclusive(
            format!(
                "status readings came up to {} apart, too far to time the changes to one Sync \
                 interval",
                ms(widest)
            ),
            Vec::new(),
        ));
    }
    Ok(Outcome::pass(
        format!(
            "holdover and loss indicated on time, counted from the last valid Sync ({} and {})",
            ms(holdover_at),
            ms(lost_at)
        ),
        Vec::new(),
    ))
}

/// The time the DUT has after the link comes up to run domain 1 before
/// its status is read.
const STATUS_SETTLE: Nanos = SECOND;

/// An AVB_INTERFACE index no entity has, for NO_SUCH_DESCRIPTOR.
const NO_INTERFACE: u16 = u16::MAX;

/// What is wrong with a status the DUT gave for its own interface, by
/// §2.5, `grandmaster` being whether its PICS says it leads the clock.
fn status_problems(
    status: &tslan_cert_engine::domain1_status::WorkingClockStatus,
    grandmaster: bool,
) -> Vec<String> {
    let flags = status.flags;
    let mut problems = Vec::new();
    if status.protocol_version < PROTOCOL_VERSION {
        problems.push(format!(
            "its protocol_version is {}, not {PROTOCOL_VERSION} or later",
            status.protocol_version
        ));
    }
    if flags.contains(StatusFlags::RESERVED) {
        problems.push("it sets flag bit 7, which is zero".to_owned());
    }
    if !flags.contains(StatusFlags::RUNNING) {
        problems.push("it says domain 1 does not run on the interface that carries it".to_owned());
    }
    let says_grandmaster = flags.contains(StatusFlags::GRANDMASTER);
    if says_grandmaster != grandmaster {
        problems.push(
            if grandmaster {
                "its PICS says it is the Working Clock grandmaster, and it does not set GRANDMASTER"
            } else {
                "it follows the tester's Working Clock, and sets GRANDMASTER"
            }
            .to_owned(),
        );
    }
    problems
}

/// What is wrong with the state flags of a status the DUT gave, by §2.5:
/// at most one of LOCKED, HOLDOVER and LOST, and none from a grandmaster,
/// `grandmaster` being whether its PICS says it leads the clock.
fn state_problems(
    status: &tslan_cert_engine::domain1_status::WorkingClockStatus,
    grandmaster: bool,
) -> Vec<String> {
    let flags = status.flags;
    let states = [
        StatusFlags::LOCKED,
        StatusFlags::HOLDOVER,
        StatusFlags::LOST,
    ]
    .into_iter()
    .filter(|state| flags.contains(*state))
    .count();
    let mut problems = Vec::new();
    if states > 1 {
        problems.push("it sets more than one of LOCKED, HOLDOVER and LOST".to_owned());
    }
    if states > 0 && flags.contains(StatusFlags::GRANDMASTER) {
        problems.push("it sets GRANDMASTER, and LOCKED, HOLDOVER or LOST beside it".to_owned());
    } else if states > 0 && grandmaster {
        problems.push(
            "its PICS says it is the Working Clock grandmaster, and it sets LOCKED, HOLDOVER or \
             LOST"
                .to_owned(),
        );
    }
    problems
}

fn status_query(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let grandmaster = pics.gptp.working_clock_grandmaster;
    let mut peer = if grandmaster {
        TimePeer::working_clock_neighbor(harness, 0)
    } else {
        TimePeer::working_clock_grandmaster(harness, 0, -7)
    };
    peer.cycle_link(harness, LINK_DOWN)?;
    let up = harness.now();
    evidence.push(note(up, "the link came up"));
    peer.run_until(harness, up + STATUS_SETTLE, &mut |_| Control::Continue)?;
    let reading = match peer.status(harness, &mut atdecc) {
        Ok(reading) => reading,
        Err(AtdeccError::NoResponse(_)) => {
            return Ok(Outcome::new(
                Verdict::Warn,
                "the DUT did not answer GET_WORKING_CLOCK_STATUS, which AVB Core §2.5 recommends",
                evidence,
            ));
        }
        Err(AtdeccError::Refused {
            status: NOT_IMPLEMENTED,
            ..
        }) => {
            return Ok(Outcome::new(
                Verdict::Warn,
                "the DUT answered GET_WORKING_CLOCK_STATUS with NOT_IMPLEMENTED: it gives no \
                 Working Clock status, which AVB Core §2.5 recommends",
                evidence,
            ));
        }
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            return Ok(Outcome::fail(
                format!("the DUT's answer to GET_WORKING_CLOCK_STATUS for its interface: {error}"),
                evidence,
            ));
        }
    };
    let status = reading.status;
    evidence.push(note(
        reading.sent,
        format!(
            "for its interface: {}, flags {:#04x}, protocol_version {}",
            status.describe(),
            status.flags.0,
            status.protocol_version
        ),
    ));
    let problems = status_problems(&status, grandmaster);
    if !problems.is_empty() {
        return Ok(Outcome::fail(problems.join("; "), evidence));
    }
    Ok(Outcome::pass(
        format!(
            "the DUT answered GET_WORKING_CLOCK_STATUS in protocol version {}: {}",
            status.protocol_version,
            status.describe()
        ),
        evidence,
    ))
}

/// What the DUT answered to GET_WORKING_CLOCK_STATUS for its interface:
/// a status, a refusal with its code, or nothing.
enum StatusAnswer {
    Status(StatusReading),
    Refused(u8),
    Silent,
}

/// Asks for the DUT's Working Clock status: the answer, or the outcome
/// when the answer is malformed.
fn ask_status(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    evidence: &[Evidence],
) -> Result<Result<StatusAnswer, Outcome>, HarnessError> {
    Ok(match peer.status(harness, atdecc) {
        Ok(reading) => Ok(StatusAnswer::Status(reading)),
        Err(AtdeccError::Refused { status, .. }) => Ok(StatusAnswer::Refused(status)),
        Err(AtdeccError::NoResponse(_)) => Ok(StatusAnswer::Silent),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => Err(Outcome::fail(
            format!("the DUT's answer to GET_WORKING_CLOCK_STATUS for its interface: {error}"),
            evidence.to_vec(),
        )),
    })
}

fn status_states(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let grandmaster = pics.gptp.working_clock_grandmaster;
    let mut peer = if grandmaster {
        TimePeer::working_clock_neighbor(harness, 0)
    } else {
        TimePeer::working_clock_grandmaster(harness, 0, -7)
    };
    peer.cycle_link(harness, LINK_DOWN)?;
    let up = harness.now();
    evidence.push(note(up, "the link came up"));
    let early = match ask_status(&mut peer, harness, &mut atdecc, &evidence)? {
        Ok(answer) => answer,
        Err(outcome) => return Ok(outcome),
    };
    peer.run_until(harness, up + STATUS_SETTLE, &mut |_| Control::Continue)?;
    let settled = match ask_status(&mut peer, harness, &mut atdecc, &evidence)? {
        Ok(answer) => answer,
        Err(outcome) => return Ok(outcome),
    };
    let mut problems = Vec::new();
    let mut statuses = 0;
    for (when, answer) in [("at once", &early), ("1 s later", &settled)] {
        match answer {
            StatusAnswer::Status(reading) => {
                statuses += 1;
                evidence.push(note(
                    reading.sent,
                    format!(
                        "{when}: {}, flags {:#04x}",
                        reading.status.describe(),
                        reading.status.flags.0
                    ),
                ));
                for problem in state_problems(&reading.status, grandmaster) {
                    problems.push(format!("{when}, {problem}"));
                }
            }
            StatusAnswer::Refused(status) => {
                evidence.push(note(harness.now(), format!("{when}: status {status}")))
            }
            StatusAnswer::Silent => {
                evidence.push(note(harness.now(), format!("{when}: no answer")))
            }
        }
    }
    if statuses == 0 {
        return Ok(Outcome::pass(
            "the DUT gave no Working Clock status, so it sets no state flags; CORE-33.1 judges \
             the query, which is recommended",
            evidence,
        ));
    }
    if matches!(early, StatusAnswer::Refused(NOT_IMPLEMENTED))
        && matches!(settled, StatusAnswer::Status(_))
    {
        problems.push(
            "it answered NOT_IMPLEMENTED as the link came up and a status 1 s later, though \
             NOT_IMPLEMENTED is for a device with no Working Clock"
                .to_owned(),
        );
    }
    match peer.status_of(harness, &mut atdecc, NO_INTERFACE) {
        Err(AtdeccError::Refused {
            status: NO_SUCH_DESCRIPTOR,
            ..
        }) => evidence.push(note(
            harness.now(),
            format!("NO_SUCH_DESCRIPTOR for AVB_INTERFACE {NO_INTERFACE}"),
        )),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Ok(_) => problems.push(format!(
            "it answered SUCCESS for AVB_INTERFACE {NO_INTERFACE}, which it does not have, not \
             NO_SUCH_DESCRIPTOR"
        )),
        Err(AtdeccError::Refused { status, .. }) => problems.push(format!(
            "it answered status {status} for AVB_INTERFACE {NO_INTERFACE}, which it does not \
             have, not NO_SUCH_DESCRIPTOR ({NO_SUCH_DESCRIPTOR})"
        )),
        Err(error) => problems.push(format!(
            "for AVB_INTERFACE {NO_INTERFACE}, which it does not have: {error}"
        )),
    }
    if !problems.is_empty() {
        return Ok(Outcome::fail(problems.join("; "), evidence));
    }
    Ok(Outcome::pass(
        format!(
            "{} with at most one of LOCKED, HOLDOVER and LOST{}, and NO_SUCH_DESCRIPTOR for an \
             interface it does not have",
            if statuses == 1 {
                "one status"
            } else {
                "two statuses"
            },
            if grandmaster {
                " and none as grandmaster"
            } else {
                ""
            }
        ),
        evidence,
    ))
}

fn status_without_working_clock(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = match discover(&mut atdecc, harness) {
        Ok(found) => vec![found],
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = TimePeer::new(harness, 0);
    peer.cycle_link(harness, LINK_DOWN)?;
    let up = harness.now();
    peer.run_until(harness, up + STATUS_SETTLE, &mut |_| Control::Continue)?;
    evidence.push(note(up, "the link came up"));
    let answer = match ask_status(&mut peer, harness, &mut atdecc, &evidence)? {
        Ok(answer) => answer,
        Err(outcome) => return Ok(outcome),
    };
    match answer {
        StatusAnswer::Refused(NOT_IMPLEMENTED) => {
            evidence.push(note(harness.now(), "NOT_IMPLEMENTED"));
            Ok(Outcome::pass(
                "the DUT, with no Working Clock, answered GET_WORKING_CLOCK_STATUS with \
                 NOT_IMPLEMENTED",
                evidence,
            ))
        }
        StatusAnswer::Silent => Ok(Outcome::pass(
            "the DUT, with no Working Clock, does not take GET_WORKING_CLOCK_STATUS and sent \
             nothing",
            evidence,
        )),
        StatusAnswer::Refused(status) => Ok(Outcome::fail(
            format!(
                "the DUT, with no Working Clock, answered GET_WORKING_CLOCK_STATUS with status \
                 {status}, not NOT_IMPLEMENTED ({NOT_IMPLEMENTED})"
            ),
            evidence,
        )),
        StatusAnswer::Status(reading) => {
            evidence.push(note(
                reading.sent,
                format!(
                    "SUCCESS: {}, flags {:#04x}",
                    reading.status.describe(),
                    reading.status.flags.0
                ),
            ));
            Ok(Outcome::fail(
                "the DUT, whose PICS says it does not run the Working Clock, answered \
                 GET_WORKING_CLOCK_STATUS with a status, not NOT_IMPLEMENTED",
                evidence,
            ))
        }
    }
}
