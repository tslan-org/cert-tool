//! Robotics Profile 1.0: the motion controller's and safety supervisor's
//! frames (§4, §5.1, §6.1), and the actuator's checks of commands and
//! heartbeats, its safety state machine, its state frames and its ATDECC
//! entity (§4.3, §5.2 to §5.4, §6.2).
//!
//! The tests find the DUT's streams through the PICS `[robotics]` table.
//! For an actuator, tslan-cert plays the robot's controller and safety
//! supervisor, and reads the actuator's state from its `JointStateArray`
//! frames. Its commands carry execution times on the tester's clock, so
//! the actuator must take the tester's clock for its Working Clock: one
//! that never arms ends its tests INCONCLUSIVE.

use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::domain1::{TimeEvent, TimePeer};
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent};
use tslan_cert_engine::pics::{Restart, Role};
use tslan_cert_engine::robotics::{
    self, ControlFormat, ControlHeader, Direction, GPC_MSG_ID, ROBOT_WIDE_GROUP, RoboticsFrame,
    SafetyState, defaults, estop, fault, kind, status, system,
};
use tslan_cert_engine::robotics_atdecc::{self, Side};
use tslan_cert_engine::robotics_peer::{
    CommandFault, HeartbeatFault, RobotSettings, RoboticsSession, StateReport,
};
use tslan_cert_engine::tscf::{TscfFormat, eui48_text};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, Outcome, Received, SECOND,
};

use crate::{Observes, Pics, TestCase, Untested, UntestedRequirement};

/// The Robotics requirements of the controller, supervisor and actuator
/// covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[UntestedRequirement {
    requirement: "ROBO-08",
    how: Untested::Declared(
        "the grandmaster rules themselves are tested by the AVB Core Working Clock tests \
             (CORE-26.1, CORE-28.1, CORE-29.1, CORE-30.1 and CORE-31.1) on any DUT that is the \
             Working Clock grandmaster; that it keeps to them while an actuator is armed or \
             active needs a robot under load, so the PICS states it",
    ),
}];

pub static TESTS: [TestCase; 10] = [
    TestCase {
        id: "ROBO-09.1",
        requirement: "ROBO-09",
        title: "JointCommandArray framing and pacing",
        purpose: "Captures the DUT's command stream for 2 s and checks that each frame is TSCF \
            with sv and tv set, one ACF_GPC message with gpc_msg_id 8C:1F:64:36:C0:08 and a \
            JointCommandArray, that cycle_counter advances by one and t_exec by one control \
            cycle per frame, and that t_exec keeps pace with the frames' arrival within 250 ppm. \
            For a DUT that runs the Working Clock, the tester runs it too (as neighbor or \
            grandmaster) and checks that each t_exec is a Working Clock time after the frame \
            arrives and within the actuators' horizon of two cycles.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: controllers,
        ports: 1,
        run: command_framing,
    },
    TestCase {
        id: "ROBO-13.1",
        requirement: "ROBO-13",
        title: "Clock holdover and loss",
        purpose: "As the Working Clock grandmaster, brings the actuator to Active and holds back \
            Sync for 300 ms: its state frames must set CLOCK_HOLDOVER, then CLOCK_LOST with \
            Damping at max_clock_holdover_ns after the last Sync. Then the same from Armed, \
            which must go to SafeTorqueOff.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: working_clock_actuators,
        ports: 1,
        run: clock_loss,
    },
    TestCase {
        id: "ROBO-10.1",
        requirement: "ROBO-10",
        title: "JointCommandArray CRC-32C",
        purpose: "Captures the DUT's command stream for 1 s and checks the CRC-32C of every \
            frame over data_id (from the stream ID, direction 1 and the PICS group), gpc_msg_id, \
            avtp_timestamp and the payload.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: controllers,
        ports: 1,
        run: command_crc,
    },
    TestCase {
        id: "ROBO-11.1",
        requirement: "ROBO-11",
        title: "SafetyHeartbeat rate, CRC and epoch",
        purpose: "Captures the DUT's heartbeats for 1 s and checks their rate (100 Hz or \
            faster, no gap over 15 ms), priority 7, CRC-32C with group 0xFFFF, counter, constant \
            supervisor_epoch and estop_reason codes; then restarts the DUT and checks that the \
            epoch advanced.",
        observes: Observes::WireAndManagement,
        duration_seconds: 15,
        applies: supervisors,
        ports: 1,
        run: heartbeats,
    },
    TestCase {
        id: "ROBO-12.1",
        requirement: "ROBO-12",
        title: "Provisioned core stream addresses",
        purpose: "Checks that the DUT sends its core command and heartbeat streams to the \
            locally administered multicast addresses its PICS provisions, not to MAAP \
            addresses.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: controllers_or_supervisors,
        ports: 1,
        run: core_stream_addresses,
    },
    TestCase {
        id: "ROBO-14.1",
        requirement: "ROBO-14",
        title: "Command acceptance checks",
        purpose: "Plays the controller and supervisor: checks the Armed timeout and the restart \
            of cycle_counter, then sends pairs of commands with a bad CRC-32C, another stream \
            ID, a late, far or missing t_exec, a repeated or backward counter, or a NaN in the \
            actuator's slot, each of which must take it out of Active, and pairs with a counter \
            gap or a NaN in another slot, which must not.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: actuators,
        ports: 1,
        run: command_acceptance,
    },
    TestCase {
        id: "ROBO-15.1",
        requirement: "ROBO-15",
        title: "Heartbeat acceptance checks",
        purpose: "Brings the actuator to Active, then stops the heartbeats, spoils them (bad \
            CRC-32C, another stream ID, the previous epoch, a repeated counter), clears its \
            group's bit or advances the epoch, and checks that it enters Damping within \
            heartbeat_timeout_ns, or at once for the group bit and the epoch.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: actuators,
        ports: 1,
        run: heartbeat_acceptance,
    },
    TestCase {
        id: "ROBO-16.1",
        requirement: "ROBO-16",
        title: "Safety state machine",
        purpose: "Drives the actuator through its six states: CommandCoast on two missed \
            commands, Damping after more than max_missed_cycles with no re-energizing, \
            SafeTorqueOff after damping_duration_ns, CLEAR_FAULT_REQUEST, ARMED cleared, \
            SOFT_ESTOP, HARD_STO_REQUEST and estop_reason 0x0001 and 0x0002.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: actuators,
        ports: 1,
        run: safety_state_machine,
    },
    TestCase {
        id: "ROBO-17.1",
        requirement: "ROBO-17",
        title: "JointStateArray frames",
        purpose: "Captures the actuator's state stream for 1 s and checks each frame's \
            framing, CRC-32C, rising 64-bit reference_obs_ns, reserved bits and safety state, \
            and in TSCF an avtp_timestamp a constant transit time after reference_obs_ns.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: actuators,
        ports: 1,
        run: joint_state_frames,
    },
    TestCase {
        id: "ROBO-18.1",
        requirement: "ROBO-18",
        title: "ATDECC entity of an actuator",
        purpose: "Finds the actuator's entity, reads its model for CONTROL, MEMORY_OBJECT and \
            TSCF ACF_GPC stream inputs, registers for unsolicited notifications, and checks that \
            safety state changes are notified.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: actuators,
        ports: 1,
        run: atdecc_entity,
    },
];

/// Whether the DUT claims the Robotics Profile and plays `role`.
fn robotics_role(pics: &Pics, role: Role) -> bool {
    pics.claims("robotics") && pics.has_role(role)
}

/// A test for Robotics Profile motion controllers.
fn controllers(pics: &Pics) -> Option<&'static str> {
    (!robotics_role(pics, Role::MotionController))
        .then_some("the DUT is not a Robotics Profile motion controller")
}

/// A test for Robotics Profile safety supervisors.
fn supervisors(pics: &Pics) -> Option<&'static str> {
    (!robotics_role(pics, Role::SafetySupervisor))
        .then_some("the DUT is not a Robotics Profile safety supervisor")
}

/// A test for Robotics Profile motion controllers and safety
/// supervisors.
fn controllers_or_supervisors(pics: &Pics) -> Option<&'static str> {
    let either =
        robotics_role(pics, Role::MotionController) || robotics_role(pics, Role::SafetySupervisor);
    (!either).then_some("the DUT is neither a Robotics Profile motion controller nor a supervisor")
}

/// A test for Robotics Profile actuators that follow the Working Clock.
fn working_clock_actuators(pics: &Pics) -> Option<&'static str> {
    actuators(pics)
        .or_else(|| crate::working_clock(pics))
        .or_else(|| {
            pics.gptp
                .working_clock_grandmaster
                .then_some("the actuator is the Working Clock grandmaster, so it cannot lose it")
        })
}

/// A test for Robotics Profile actuators.
fn actuators(pics: &Pics) -> Option<&'static str> {
    (!robotics_role(pics, Role::Actuator)).then_some("the DUT is not a Robotics Profile actuator")
}

/// A time span for messages: milliseconds to the microsecond, such as
/// `23.438 ms`, or whole seconds.
pub(crate) fn duration_text(time: Nanos) -> String {
    if time != 0 && time % SECOND == 0 {
        return format!("{} s", time / SECOND);
    }
    let text = format!("{:.3}", time as f64 / MILLISECOND as f64);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text} ms")
}

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// The stream ID of a TSCF or NTSCF frame.
fn stream_of(received: &Received) -> Option<u64> {
    let (_, avtpdu) = robotics::avtpdu(&received.frame)?;
    ControlHeader::decode(avtpdu)
        .ok()
        .map(|(header, _)| header.stream_id)
}

/// The frames of stream `stream_id` the DUT sends within `duration`,
/// while a gPTP neighbor answers it.
fn capture(
    harness: &mut dyn Harness,
    stream_id: u64,
    duration: Nanos,
) -> Result<Vec<Received>, HarnessError> {
    let mut peer = GptpPeer::new(harness, 0);
    let deadline = harness.now() + duration;
    let mut frames = Vec::new();
    peer.run_until(harness, deadline, &mut |event| {
        if let PeerEvent::Other { received } = event
            && stream_of(received) == Some(stream_id)
        {
            frames.push((*received).clone());
        }
        Control::Continue
    })?;
    Ok(frames)
}

/// The robotics frame a capture holds, or the failure it is.
fn decode(received: &Received, what: &str) -> Result<RoboticsFrame, Outcome> {
    RoboticsFrame::decode(&received.frame).map_err(|error| {
        Outcome::fail(
            format!("a {what} frame does not decode: {error}"),
            vec![note(received.time, format!("{what} frame: {error}"))],
        )
    })
}

/// Fits `y = slope * x + intercept` by least squares; gives the slope
/// and the largest residual.
fn fit(points: &[(f64, f64)]) -> (f64, f64) {
    let count = points.len() as f64;
    let mean_x = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let mean_y = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let covariance: f64 = points
        .iter()
        .map(|(x, y)| (x - mean_x) * (y - mean_y))
        .sum();
    let variance: f64 = points.iter().map(|(x, _)| (x - mean_x).powi(2)).sum();
    let slope = if variance > 0.0 {
        covariance / variance
    } else {
        0.0
    };
    let largest = points
        .iter()
        .map(|(x, y)| (y - mean_y - slope * (x - mean_x)).abs())
        .fold(0.0, f64::max);
    (slope, largest)
}

/// What a test needs from the PICS, or the inconclusive outcome of its
/// absence.
fn settings(pics: &Pics) -> Result<RobotSettings, Outcome> {
    RobotSettings::from_pics(pics).map_err(|reason| Outcome::inconclusive(reason, Vec::new()))
}

fn command_framing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.command_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no command stream ID ([robotics] command_stream)",
            Vec::new(),
        ));
    };
    let cycle = pics.robotics.cycle_period();
    let (frames, leads) = if pics.working_clock {
        match capture_on_working_clock(harness, pics, stream_id, 2 * SECOND)? {
            Ok(clocked) => (
                clocked.iter().map(|frame| frame.received.clone()).collect(),
                Some(clocked.iter().map(lead).collect::<Vec<Nanos>>()),
            ),
            Err(outcome) => return Ok(outcome),
        }
    } else {
        (capture(harness, stream_id, 2 * SECOND)?, None)
    };
    if frames.len() < 20 {
        return Ok(Outcome::inconclusive(
            format!(
                "saw {} frames of the command stream {stream_id:016x} in 2 s",
                frames.len()
            ),
            Vec::new(),
        ));
    }
    let mut points = Vec::new();
    let mut previous: Option<(u32, u32, i64)> = None;
    let first_arrival = frames[0].time;
    for received in &frames {
        let frame = match decode(received, "command") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        if let Some(problem) = command_header_problem(&frame) {
            return Ok(Outcome::fail(
                format!("a command frame {problem}"),
                vec![note(received.time, problem)],
            ));
        }
        let counter = frame.message.header.cycle_counter;
        let execution = frame.header.avtp_timestamp;
        let unwrapped = match previous {
            None => 0,
            Some((last_counter, last_execution, last_unwrapped)) => {
                let steps = counter.wrapping_sub(last_counter);
                if steps == 0 || steps > 1_000 {
                    return Ok(Outcome::fail(
                        format!("cycle_counter went from {last_counter} to {counter}"),
                        vec![note(received.time, "cycle_counter did not advance")],
                    ));
                }
                let advance = i64::from(robotics::wrapping_difference(execution, last_execution));
                let expected = i64::from(steps) * cycle as i64;
                if (advance - expected).abs() > 1_000 * i64::from(steps) {
                    return Ok(Outcome::fail(
                        format!(
                            "t_exec advanced by {advance} ns over {steps} cycles of {cycle} ns"
                        ),
                        vec![note(received.time, "t_exec is not one cycle per frame")],
                    ));
                }
                last_unwrapped + advance
            }
        };
        previous = Some((counter, execution, unwrapped));
        let since = (received.time - first_arrival) as f64;
        points.push((since, unwrapped as f64 - since));
    }
    let (slope, largest) = fit(&points);
    let parts_per_million = slope * 1e6;
    let mut evidence = vec![note(
        frames[frames.len() - 1].time,
        format!(
            "t_exec against arrival: {parts_per_million:+.1} ppm, residuals within {:.1} µs",
            largest / 1e3
        ),
    )];
    if parts_per_million.abs() > 250.0 {
        return Ok(Outcome::fail(
            format!(
                "t_exec drifts {parts_per_million:+.0} ppm from the frames' departures: they are \
                 not paced by the clock of their t_exec"
            ),
            evidence,
        ));
    }
    if largest > cycle as f64 / 2.0 {
        return Ok(Outcome::fail(
            format!(
                "the frames leave up to {:.1} µs off the pace of their t_exec, over half a cycle",
                largest / 1e3
            ),
            evidence,
        ));
    }
    let on_clock = match &leads {
        Some(leads) => match check_leads(&frames, leads, 2 * cycle) {
            Ok(range) => {
                evidence.push(note(frames[frames.len() - 1].time, range.clone()));
                format!(", {range}")
            }
            Err(outcome) => return Ok(outcome),
        },
        None => {
            evidence.push(note(
                frames[frames.len() - 1].time,
                "the DUT does not run the Working Clock: t_exec judged against arrival only",
            ));
            String::new()
        }
    };
    Ok(Outcome::pass(
        format!(
            "{} commands: TSCF, sv and tv set, gpc_msg_id 8C:1F:64:36:C0:08, t_exec one cycle \
             ({} µs) apart and paced within {parts_per_million:+.1} ppm{on_clock}",
            frames.len(),
            cycle / 1_000
        ),
        evidence,
    ))
}

/// What is wrong with a command frame's header and message, if anything.
fn command_header_problem(frame: &RoboticsFrame) -> Option<String> {
    if frame.header.format != ControlFormat::Tscf {
        return Some("is NTSCF, not TSCF".to_owned());
    }
    if !frame.header.stream_valid {
        return Some("has sv clear".to_owned());
    }
    if !frame.header.timestamp_valid {
        return Some("has tv clear, so no t_exec".to_owned());
    }
    if frame.acf_message_count != 1 {
        return Some(format!("carries {} ACF messages", frame.acf_message_count));
    }
    if frame.gpc_msg_id != GPC_MSG_ID {
        return Some(format!(
            "has gpc_msg_id {}, not 8C:1F:64:36:C0:08",
            eui48_text(frame.gpc_msg_id)
        ));
    }
    if frame.message.header.message_kind != kind::JOINT_COMMAND_ARRAY {
        return Some(format!(
            "has message_kind {}, not 1",
            frame.message.header.message_kind
        ));
    }
    None
}

fn command_crc(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.command_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no command stream ID ([robotics] command_stream)",
            Vec::new(),
        ));
    };
    let group = pics.robotics.group_id;
    let data_id = robotics::data_id(stream_id, Direction::Command, group);
    let frames = capture(harness, stream_id, SECOND)?;
    if frames.len() < 10 {
        return Ok(Outcome::inconclusive(
            format!("saw {} command frames in 1 s", frames.len()),
            Vec::new(),
        ));
    }
    for received in &frames {
        let frame = match decode(received, "command") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        if !frame.crc_matches(data_id) {
            let hint = if frame.crc_with_timestamp(data_id, 0) == frame.crc {
                ": it matches with avtp_timestamp left out"
            } else {
                ""
            };
            return Ok(Outcome::fail(
                format!(
                    "a command's CRC-32C is {:08x}, not {:08x}{hint}",
                    frame.crc,
                    frame.expected_crc(data_id)
                ),
                vec![note(received.time, format!("data_id {data_id:08x}"))],
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "{} commands carry the CRC-32C over data_id {data_id:08x}, gpc_msg_id, \
             avtp_timestamp and payload",
            frames.len()
        ),
        vec![note(
            harness.now(),
            "the controller's check of the state frames' CRC-32C is not seen on the wire",
        )],
    ))
}

fn heartbeats(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.heartbeat_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no heartbeat stream ID ([robotics] heartbeat_stream)",
            Vec::new(),
        ));
    };
    let frames = capture(harness, stream_id, SECOND)?;
    if frames.len() < 2 {
        return Ok(Outcome::inconclusive(
            format!("saw {} heartbeats in 1 s", frames.len()),
            Vec::new(),
        ));
    }
    let checked = match check_heartbeats(&frames, stream_id, pics.robotics.group_id) {
        Ok(checked) => checked,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = vec![note(
        frames[frames.len() - 1].time,
        format!(
            "{} heartbeats, mean interval {}, longest gap {}, epoch {}",
            frames.len(),
            duration_text(checked.mean_interval),
            duration_text(checked.longest_gap),
            checked.epoch
        ),
    )];
    let mut unseen = Vec::new();
    if !checked.tagged {
        unseen.push("their priority (no VLAN tag reached the tester)");
    }
    match pics.restart {
        Restart::AtdeccReboot => {
            match epoch_after_restart(harness, stream_id, checked.epoch, &mut evidence)? {
                Ok(()) => {}
                Err(outcome) => return Ok(outcome),
            }
        }
        Restart::Operator | Restart::None => {
            unseen.push("the epoch across a restart (the PICS gives no ATDECC REBOOT)");
        }
    }
    if !unseen.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "the heartbeats conform as far as seen, but the test did not see {}",
                unseen.join(", or ")
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "{} heartbeats every {} at most {} apart, priority 7, CRC-32C with group 0xFFFF; the \
             epoch advanced across a restart",
            frames.len(),
            duration_text(checked.mean_interval),
            duration_text(checked.longest_gap)
        ),
        evidence,
    ))
}

/// What the heartbeats showed.
struct HeartbeatSummary {
    epoch: u32,
    mean_interval: Nanos,
    longest_gap: Nanos,
    /// Whether any arrived with a VLAN tag.
    tagged: bool,
}

/// Checks each heartbeat, and their rate.
fn check_heartbeats(
    frames: &[Received],
    stream_id: u64,
    group: u16,
) -> Result<HeartbeatSummary, Outcome> {
    let data_id = robotics::data_id(stream_id, Direction::Heartbeat, ROBOT_WIDE_GROUP);
    let mut tagged = false;
    let mut last: Option<(u32, u32)> = None;
    for received in frames {
        let frame = decode(received, "heartbeat")?;
        let fail = |text: String| Outcome::fail(text.clone(), vec![note(received.time, text)]);
        let header = frame.message.header;
        if header.message_kind != kind::SAFETY_HEARTBEAT || header.slot_count != 0 {
            return Err(fail(format!(
                "a heartbeat has message_kind {} and slot_count {}",
                header.message_kind, header.slot_count
            )));
        }
        if let Some(tag) = frame.tag {
            tagged = true;
            if tag.priority != 7 {
                return Err(fail(format!(
                    "a heartbeat is sent at priority {}, not 7",
                    tag.priority
                )));
            }
        }
        if !frame.crc_matches(data_id) {
            let group_hint =
                if frame.crc_matches(robotics::data_id(stream_id, Direction::Heartbeat, group)) {
                    format!(": it matches a data_id from group {group}, not 0xFFFF")
                } else {
                    String::new()
                };
            return Err(fail(format!(
                "a heartbeat's CRC-32C is wrong for group 0xFFFF{group_hint}"
            )));
        }
        let Some(body) = frame.message.heartbeat_body() else {
            return Err(fail("a heartbeat has no body".to_owned()));
        };
        if !estop::is_valid(body.estop_reason) {
            return Err(fail(format!(
                "a heartbeat has the reserved estop_reason 0x{:04x}",
                body.estop_reason
            )));
        }
        if let Some((epoch, counter)) = last {
            if body.supervisor_epoch != epoch {
                return Err(fail(format!(
                    "supervisor_epoch changed from {epoch} to {} without a restart",
                    body.supervisor_epoch
                )));
            }
            if !robotics::advances(header.cycle_counter, counter) {
                return Err(fail(format!(
                    "the heartbeat counter went from {counter} to {}",
                    header.cycle_counter
                )));
            }
        }
        last = Some((body.supervisor_epoch, header.cycle_counter));
    }
    let longest_gap = frames
        .windows(2)
        .map(|pair| pair[1].time - pair[0].time)
        .max()
        .unwrap_or(0);
    let span = frames[frames.len() - 1].time - frames[0].time;
    let mean_interval = span / (frames.len() as Nanos - 1);
    let summary = HeartbeatSummary {
        epoch: last.map_or(0, |(epoch, _)| epoch),
        mean_interval,
        longest_gap,
        tagged,
    };
    if mean_interval > defaults::HEARTBEAT_PERIOD + 10 * tslan_cert_engine::MICROSECOND {
        return Err(Outcome::fail(
            format!(
                "heartbeats arrive every {} on average: slower than 100 Hz",
                duration_text(mean_interval)
            ),
            Vec::new(),
        ));
    }
    if longest_gap > 15 * MILLISECOND {
        return Err(Outcome::fail(
            format!(
                "a gap of {} between heartbeats: slower than 100 Hz there",
                duration_text(longest_gap)
            ),
            Vec::new(),
        ));
    }
    Ok(summary)
}

/// The silence in the heartbeats that shows the supervisor restarted.
const RESTART_SILENCE: Nanos = 100 * MILLISECOND;

/// Restarts the DUT with REBOOT and checks that its first heartbeat
/// after the restart has an epoch beyond `before`.
fn epoch_after_restart(
    harness: &mut dyn Harness,
    stream_id: u64,
    before: u32,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<(), Outcome>, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    match robotics_atdecc::reboot(&mut atdecc, harness, 0) {
        Ok(answered) => evidence.push(note(
            harness.now(),
            if answered {
                "REBOOT answered SUCCESS"
            } else {
                "REBOOT not answered"
            },
        )),
        Err(error) => {
            return Ok(Err(Outcome::inconclusive(
                format!("could not restart the DUT: {error}"),
                evidence.clone(),
            )));
        }
    }
    let restarted = harness.now();
    let mut peer = GptpPeer::new(harness, 0);
    let mut epoch = None;
    // A heartbeat sent before the restart took hold may still arrive: the
    // first heartbeat after a silence is the restarted supervisor's.
    let mut last_heard = restarted;
    peer.run_until(harness, restarted + 12 * SECOND, &mut |event| {
        if let PeerEvent::Other { received } = event
            && received.time >= restarted
            && stream_of(received) == Some(stream_id)
            && let Ok(frame) = RoboticsFrame::decode(&received.frame)
            && let Some(body) = frame.message.heartbeat_body()
        {
            if received.time - last_heard >= RESTART_SILENCE {
                epoch = Some((received.time, body.supervisor_epoch));
                return Control::Stop;
            }
            last_heard = received.time;
        }
        Control::Continue
    })?;
    let Some((time, after)) = epoch else {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "the heartbeats did not stop and start again within 12 s of REBOOT, so the \
                 test saw no restart (last heartbeat {} after REBOOT)",
                duration_text(last_heard - restarted)
            ),
            evidence.clone(),
        )));
    };
    evidence.push(note(
        time,
        format!(
            "first heartbeat {} after the restart, epoch {after}",
            duration_text(time - restarted)
        ),
    ));
    if !robotics::advances(after, before) {
        return Ok(Err(Outcome::fail(
            format!(
                "supervisor_epoch was {before} before the restart and {after} after: it did not advance"
            ),
            evidence.clone(),
        )));
    }
    Ok(Ok(()))
}

fn core_stream_addresses(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let robotics = &pics.robotics;
    let mut streams = Vec::new();
    if robotics_role(pics, Role::MotionController) {
        streams.push(("command", &robotics.command_stream));
    }
    if robotics_role(pics, Role::SafetySupervisor) {
        streams.push(("heartbeat", &robotics.heartbeat_stream));
    }
    let mut evidence = Vec::new();
    for (name, stream) in streams {
        let (Some(stream_id), Some(provisioned)) = (stream.id(), stream.destination_mac()) else {
            return Ok(Outcome::inconclusive(
                format!("the PICS gives no {name} stream ID and destination"),
                Vec::new(),
            ));
        };
        if !robotics::is_local_multicast(provisioned) {
            return Ok(Outcome::fail(
                format!(
                    "the {name} stream's provisioned address {provisioned} is not a locally \
                     administered multicast address"
                ),
                Vec::new(),
            ));
        }
        let frames = capture(harness, stream_id, 500 * MILLISECOND)?;
        let Some(first) = frames.first() else {
            return Ok(Outcome::inconclusive(
                format!("saw no frame of the {name} stream in 500 ms"),
                evidence,
            ));
        };
        if let Some(wrong) = frames
            .iter()
            .find(|received| received.frame.destination != provisioned)
        {
            return Ok(Outcome::fail(
                format!(
                    "the {name} stream goes to {}{}, not to its provisioned {provisioned}",
                    wrong.frame.destination,
                    maap_note(wrong.frame.destination)
                ),
                vec![note(wrong.time, "unprovisioned destination")],
            ));
        }
        evidence.push(note(
            first.time,
            format!("{} {name} frames to {provisioned}", frames.len()),
        ));
    }
    evidence.push(note(
        harness.now(),
        "MAAP for dynamically bound tools applies to tool endpoints and is not tried here",
    ));
    Ok(Outcome::pass(
        "the core streams go to their provisioned locally administered multicast addresses",
        evidence,
    ))
}

/// " (a MAAP address)" if the address is in the MAAP pool.
fn maap_note(address: MacAddress) -> &'static str {
    if robotics::is_maap_dynamic(address) {
        " (a MAAP address)"
    } else {
        ""
    }
}

/// The session a test of an actuator runs, or the inconclusive outcome
/// of a PICS that lacks the streams.
fn session(harness: &dyn Harness, pics: &Pics) -> Result<RoboticsSession, Outcome> {
    Ok(RoboticsSession::new(harness, 0, settings(pics)?))
}

/// The time an actuator has to reach Active from any state.
const SETTLE: Nanos = 2 * SECOND;

/// The outcome of an actuator that never reaches `state`.
fn never_reached(state: SafetyState, session: &RoboticsSession) -> Outcome {
    never_reached_after(state, session, &[])
}

/// The outcome of an actuator that never reaches `state`, after the steps
/// of a test that `evidence` records.
fn never_reached_after(
    state: SafetyState,
    session: &RoboticsSession,
    evidence: &[Evidence],
) -> Outcome {
    let last = session
        .last_state
        .map_or("no state frame".to_owned(), |report| {
            format!(
                "{}, fault_flags 0x{:04x}",
                report.describe(),
                report.fault_flags
            )
        });
    Outcome::inconclusive(
        format!(
            "the actuator did not reach {state} with valid commands and heartbeats (last: \
             {last}); does it take the tester's clock as its Working Clock?"
        ),
        evidence.to_vec(),
    )
}

/// Whether a report shows the actuator out of `Active`.
fn left_active(report: &StateReport) -> bool {
    report.state != Some(SafetyState::Active)
}

/// The command spoilings ROBO-14.1 tries, in order.
const COMMAND_VARIANTS: [CommandFault; 10] = [
    CommandFault::BadCrc,
    CommandFault::OtherStream,
    CommandFault::Late,
    CommandFault::TooFarAhead,
    CommandFault::NoTimestamp,
    CommandFault::RepeatedCounter,
    CommandFault::BackwardCounter,
    CommandFault::NanInOwnSlot,
    CommandFault::CounterJump,
    CommandFault::NanInOtherSlot,
];

/// The fault flag a spoiled command must raise, if any.
fn required_flag(variant: CommandFault) -> Option<(u16, &'static str)> {
    match variant {
        CommandFault::Late | CommandFault::TooFarAhead | CommandFault::NoTimestamp => {
            Some((fault::DEADLINE_MISS, "DEADLINE_MISS"))
        }
        CommandFault::RepeatedCounter
        | CommandFault::BackwardCounter
        | CommandFault::CounterJump => Some((fault::SEQUENCE_SKIP, "SEQUENCE_SKIP")),
        _ => None,
    }
}

fn command_acceptance(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let cycle = session.cycle();
    let mut evidence = Vec::new();
    if !session.bring_to(harness, SafetyState::Armed, SETTLE)? {
        return Ok(never_reached(SafetyState::Armed, &session));
    }
    if let Some(outcome) = armed_timeout(harness, &mut session, &mut evidence)? {
        return Ok(outcome);
    }
    for variant in COMMAND_VARIANTS {
        if variant == CommandFault::NanInOtherSlot && session.settings().slot_count < 2 {
            evidence.push(note(harness.now(), "one slot: no other slot to spoil"));
            continue;
        }
        if !session.bring_to_active(harness, SETTLE)? {
            return Ok(never_reached_after(
                SafetyState::Active,
                &session,
                &evidence,
            ));
        }
        let sent = harness.now();
        let reports = session.send_spoiled(harness, variant, 2, 3 * cycle)?;
        let left = reports.iter().find(|report| left_active(report));
        let what = variant.describe();
        if variant.is_rejected() {
            let Some(left) = left else {
                return Ok(Outcome::fail(
                    format!("stayed Active through two commands with {what}"),
                    evidence,
                ));
            };
            evidence.push(note(
                left.time,
                format!("{} after commands with {what}", left.describe()),
            ));
        } else if let Some(left) = left {
            return Ok(Outcome::fail(
                format!(
                    "left Active ({}) on commands with {what}, which it must accept",
                    left.describe()
                ),
                evidence,
            ));
        }
        if let Some((flag, name)) = required_flag(variant)
            && !reports.iter().any(|report| report.fault_flags & flag != 0)
        {
            return Ok(Outcome::fail(
                format!("did not report {name} for commands with {what}"),
                vec![note(sent, format!("{} state frames read", reports.len()))],
            ));
        }
    }
    Ok(Outcome::pass(
        "rejected commands with a bad CRC-32C, another stream ID, a late, far or missing t_exec, \
         a stale counter or a NaN in its slot, kept those with a counter gap or a NaN elsewhere, \
         and took a fresh counter after the Armed timeout",
        evidence,
    ))
}

/// With the actuator Armed: stops the commands, checks it returns to
/// Init after the Armed timeout, and that it then arms on a restarted
/// controller's lower counter.
fn armed_timeout(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Result<Option<Outcome>, HarnessError> {
    let cycle = session.cycle();
    session.send_commands(harness, false);
    let stopped = harness.now();
    let timeout = Nanos::from(defaults::MAX_MISSED_CYCLES + 1) * cycle;
    let deadline = stopped + timeout + 3 * cycle + 10 * MILLISECOND;
    let Some(init) = session.wait_for(harness, deadline, &|report| {
        report.state == Some(SafetyState::Init)
    })?
    else {
        return Ok(Some(Outcome::fail(
            format!(
                "stayed Armed {} without commands; the Armed timeout is {}",
                duration_text(deadline - stopped),
                duration_text(timeout)
            ),
            evidence.clone(),
        )));
    };
    evidence.push(note(
        init.time,
        format!(
            "Init {} after the commands stopped",
            duration_text(init.time - stopped)
        ),
    ));
    session.restart_counter(7);
    session.system_flags = system::ARMED;
    session.command_flags = 0;
    session.send_commands(harness, true);
    let restarted = harness.now();
    let armed = session.wait_for(
        harness,
        restarted + 12 * cycle + 20 * MILLISECOND,
        &|report| report.state == Some(SafetyState::Armed),
    )?;
    let Some(armed) = armed else {
        return Ok(Some(Outcome::fail(
            "did not arm on a restarted controller's fresh cycle_counter after the Armed timeout",
            evidence.clone(),
        )));
    };
    evidence.push(note(armed.time, "Armed again on a counter restarted at 7"));
    Ok(None)
}

/// One way ROBO-15.1 disturbs the heartbeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatChange {
    Stop,
    Spoil(HeartbeatFault),
    ClearGroupBit,
    AdvanceEpoch,
}

impl HeartbeatChange {
    fn describe(self) -> &'static str {
        match self {
            Self::Stop => "the heartbeats stopped",
            Self::Spoil(HeartbeatFault::BadCrc) => "heartbeats with a bad CRC-32C",
            Self::Spoil(HeartbeatFault::OtherStream) => "heartbeats of another stream",
            Self::Spoil(HeartbeatFault::OldEpoch) => "heartbeats of the previous epoch",
            Self::Spoil(HeartbeatFault::RepeatedCounter) => "heartbeats repeating a counter",
            Self::ClearGroupBit => "its group's bit cleared",
            Self::AdvanceEpoch => "the epoch advanced",
        }
    }

    /// Whether the actuator must act at once, not after
    /// `heartbeat_timeout_ns`.
    fn is_immediate(self) -> bool {
        matches!(self, Self::ClearGroupBit | Self::AdvanceEpoch)
    }

    fn apply(self, session: &mut RoboticsSession, harness: &dyn Harness) {
        match self {
            Self::Stop => session.send_heartbeats(harness, false),
            Self::Spoil(fault) => session.heartbeat_fault = Some(fault),
            Self::ClearGroupBit => {
                let group = session.settings().group_id & 0x0f;
                session.heartbeat.active_group_mask = !(1u16 << group);
            }
            Self::AdvanceEpoch => session.advance_epoch(),
        }
    }
}

const HEARTBEAT_CHANGES: [HeartbeatChange; 7] = [
    HeartbeatChange::Stop,
    HeartbeatChange::Spoil(HeartbeatFault::BadCrc),
    HeartbeatChange::Spoil(HeartbeatFault::OtherStream),
    HeartbeatChange::Spoil(HeartbeatFault::OldEpoch),
    HeartbeatChange::Spoil(HeartbeatFault::RepeatedCounter),
    HeartbeatChange::ClearGroupBit,
    HeartbeatChange::AdvanceEpoch,
];

fn heartbeat_acceptance(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let cycle = session.cycle();
    let mut evidence = Vec::new();
    for change in HEARTBEAT_CHANGES {
        if !session.bring_to_active(harness, SETTLE)? {
            return Ok(never_reached_after(
                SafetyState::Active,
                &session,
                &evidence,
            ));
        }
        let changed = harness.now();
        let last_good = session.last_good_heartbeat.unwrap_or(changed);
        change.apply(&mut session, harness);
        let (from, allowed) = if change.is_immediate() {
            (
                changed,
                2 * tslan_cert_engine::robotics_peer::HEARTBEAT_PERIOD + 2 * cycle,
            )
        } else {
            (last_good, defaults::HEARTBEAT_TIMEOUT + 3 * cycle)
        };
        let deadline = from + allowed + 5 * MILLISECOND;
        let reaction = session.wait_for(harness, deadline, &|report| {
            !report.state.is_some_and(SafetyState::is_energized)
        })?;
        session.heartbeat_fault = None;
        session.send_heartbeats(harness, true);
        let what = change.describe();
        let Some(reaction) = reaction else {
            return Ok(Outcome::fail(
                format!(
                    "stayed energized {} after {what}",
                    duration_text(deadline - from)
                ),
                evidence,
            ));
        };
        evidence.push(note(
            reaction.time,
            format!(
                "{} {} after {what}",
                reaction.describe(),
                duration_text(reaction.time - from)
            ),
        ));
    }
    Ok(Outcome::pass(
        format!(
            "left Active within heartbeat_timeout_ns ({}) of losing valid heartbeats, and at once \
             on a cleared group bit or a new epoch",
            duration_text(defaults::HEARTBEAT_TIMEOUT)
        ),
        evidence,
    ))
}

/// Sends commands with `system_flags` for `cycles` cycles, and gives
/// every state the actuator reported meanwhile.
fn drive(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    system_flags: u16,
    cycles: i64,
) -> Result<Vec<StateReport>, HarnessError> {
    session.system_flags = system_flags;
    session.command_flags = 0;
    session.send_commands(harness, true);
    let deadline = harness.now() + Nanos::from(cycles) * session.cycle();
    session.states_until(harness, deadline)
}

/// The first report out of `Active` and `CommandCoast`.
fn first_unenergized(reports: &[StateReport]) -> Option<StateReport> {
    reports
        .iter()
        .find(|report| !report.state.is_some_and(SafetyState::is_energized))
        .copied()
}

fn safety_state_machine(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = Vec::new();
    let steps: [StepFunction; 6] = [
        coast_on_missed_commands,
        damping_then_safe_torque_off,
        clear_fault_and_disarm,
        soft_estop,
        hard_sto_request,
        estop_reasons,
    ];
    for step in steps {
        if !session.bring_to_active(harness, SETTLE)? {
            return Ok(never_reached_after(
                SafetyState::Active,
                &session,
                &evidence,
            ));
        }
        if let Err(outcome) = step(harness, &mut session, &mut evidence)? {
            return Ok(outcome);
        }
    }
    evidence.push(note(
        harness.now(),
        "damping_kd and damping_max_torque, and their persistence, are not seen on the wire",
    ));
    Ok(Outcome::pass(
        "Active, CommandCoast on missed commands, Damping without re-energizing, SafeTorqueOff \
         after damping_duration_ns, CLEAR_FAULT_REQUEST, Init on ARMED cleared, and the e-stop \
         paths all as §5.4 specifies",
        evidence,
    ))
}

/// What a step of ROBO-16.1 ends with: the outcome of a failure, or on.
type Step = Result<Result<(), Outcome>, HarnessError>;

/// A step of ROBO-16.1, which starts with the actuator Active.
type StepFunction = fn(&mut dyn Harness, &mut RoboticsSession, &mut Vec<Evidence>) -> Step;

fn coast_on_missed_commands(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    let cycle = session.cycle();
    session.skip_commands(2);
    let skipped = harness.now();
    let reports = session.states_until(harness, skipped + 6 * cycle)?;
    if let Some(off) = first_unenergized(&reports) {
        return Ok(Err(Outcome::fail(
            format!(
                "entered {} on two missed commands; max_missed_cycles is {}",
                off.describe(),
                defaults::MAX_MISSED_CYCLES
            ),
            evidence.clone(),
        )));
    }
    let Some(coast) = reports
        .iter()
        .find(|report| report.state == Some(SafetyState::CommandCoast))
    else {
        return Ok(Err(Outcome::fail(
            "reported no CommandCoast on two missed commands",
            evidence.clone(),
        )));
    };
    let back = reports
        .iter()
        .rev()
        .find(|report| report.state == Some(SafetyState::Active));
    if back.is_none_or(|report| report.time < coast.time) {
        return Ok(Err(Outcome::fail(
            "did not return from CommandCoast to Active on a valid command",
            evidence.clone(),
        )));
    }
    evidence.push(note(
        coast.time,
        "CommandCoast on two missed commands, then Active",
    ));
    Ok(Ok(()))
}

fn damping_then_safe_torque_off(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    let cycle = session.cycle();
    session.send_commands(harness, false);
    let stopped = harness.now();
    let allowed = Nanos::from(defaults::MAX_MISSED_CYCLES + 2) * cycle + 10 * MILLISECOND;
    let damping = session.wait_for(harness, stopped + allowed, &|report| {
        !report.state.is_some_and(SafetyState::is_energized)
    })?;
    let Some(damping) = damping else {
        return Ok(Err(Outcome::fail(
            format!(
                "stayed energized {} after the commands stopped",
                duration_text(allowed)
            ),
            evidence.clone(),
        )));
    };
    if damping.state != Some(SafetyState::Damping) {
        return Ok(Err(Outcome::fail(
            format!(
                "entered {}, not Damping, when the commands stopped",
                damping.describe()
            ),
            evidence.clone(),
        )));
    }
    // Commands come back: they must not re-energize it.
    let reports = drive(
        harness,
        session,
        system::ARMED | system::ACTIVE,
        (defaults::DAMPING_DURATION / cycle) as i64 + 6,
    )?;
    if let Some(energized) = reports
        .iter()
        .find(|report| report.state.is_some_and(SafetyState::is_energized))
    {
        return Ok(Err(Outcome::fail(
            format!(
                "commands re-energized it from Damping to {}",
                energized.describe()
            ),
            evidence.clone(),
        )));
    }
    let Some(off) = reports
        .iter()
        .find(|report| report.state == Some(SafetyState::SafeTorqueOff))
    else {
        return Ok(Err(Outcome::fail(
            format!(
                "still not in SafeTorqueOff {} after entering Damping",
                duration_text(harness.now() - damping.time)
            ),
            evidence.clone(),
        )));
    };
    let duration = off.time - damping.time;
    let low = defaults::DAMPING_DURATION - 2 * cycle;
    let high = defaults::DAMPING_DURATION + 3 * cycle;
    if !(low..=high).contains(&duration) {
        return Ok(Err(Outcome::fail(
            format!(
                "Damping lasted {}; damping_duration_ns is {}",
                duration_text(duration),
                duration_text(defaults::DAMPING_DURATION)
            ),
            evidence.clone(),
        )));
    }
    evidence.push(note(
        off.time,
        format!(
            "Damping {} after the commands stopped, SafeTorqueOff {} later",
            duration_text(damping.time - stopped),
            duration_text(duration)
        ),
    ));
    Ok(Ok(()))
}

fn clear_fault_and_disarm(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    let cycle = session.cycle();
    session.system_flags = system::ARMED | system::HARD_STO_REQUEST;
    let deadline = harness.now() + 10 * cycle + 60 * MILLISECOND;
    let off = session.wait_for(harness, deadline, &|report| {
        report.state == Some(SafetyState::SafeTorqueOff)
    })?;
    if off.is_none() {
        return Ok(Err(Outcome::fail(
            "did not reach SafeTorqueOff on HARD_STO_REQUEST",
            evidence.clone(),
        )));
    }
    session.restart_counter(9);
    session.system_flags = system::ARMED;
    session.command_flags = robotics::command::CLEAR_FAULT_REQUEST;
    let deadline = harness.now() + 10 * cycle;
    let cleared = session.wait_for(harness, deadline, &|report| {
        matches!(report.state, Some(SafetyState::Init | SafetyState::Armed))
    })?;
    session.command_flags = 0;
    let Some(cleared) = cleared else {
        return Ok(Err(Outcome::fail(
            "did not leave SafeTorqueOff on CLEAR_FAULT_REQUEST with a restarted counter",
            evidence.clone(),
        )));
    };
    evidence.push(note(
        cleared.time,
        format!("{} on CLEAR_FAULT_REQUEST", cleared.describe()),
    ));
    let deadline = harness.now() + 10 * cycle;
    let armed = session.wait_for(harness, deadline, &|report| {
        report.state == Some(SafetyState::Armed)
    })?;
    if armed.is_none() {
        return Ok(Err(Outcome::fail(
            "did not arm after CLEAR_FAULT_REQUEST",
            evidence.clone(),
        )));
    }
    let reports = drive(harness, session, 0, 6)?;
    let Some(init) = reports
        .iter()
        .find(|report| report.state == Some(SafetyState::Init))
    else {
        return Ok(Err(Outcome::fail(
            "stayed Armed on commands with ARMED cleared",
            evidence.clone(),
        )));
    };
    evidence.push(note(init.time, "Init on ARMED cleared"));
    Ok(Ok(()))
}

/// Sends commands with `flags` and checks that the first state out of
/// the energized ones is `expected`.
fn expect_first_off(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
    flags: u16,
    what: &str,
    expected: SafetyState,
) -> Step {
    let reports = drive(harness, session, flags, 4)?;
    match first_unenergized(&reports) {
        Some(report) if report.state == Some(expected) => {
            evidence.push(note(report.time, format!("{expected} on {what}")));
            Ok(Ok(()))
        }
        Some(report) => Ok(Err(Outcome::fail(
            format!("entered {}, not {expected}, on {what}", report.describe()),
            evidence.clone(),
        ))),
        None => Ok(Err(Outcome::fail(
            format!("stayed energized on {what}"),
            evidence.clone(),
        ))),
    }
}

fn soft_estop(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    expect_first_off(
        harness,
        session,
        evidence,
        system::ARMED | system::ACTIVE | system::SOFT_ESTOP,
        "SOFT_ESTOP",
        SafetyState::Damping,
    )
}

fn hard_sto_request(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    expect_first_off(
        harness,
        session,
        evidence,
        system::ARMED | system::ACTIVE | system::HARD_STO_REQUEST,
        "HARD_STO_REQUEST",
        SafetyState::SafeTorqueOff,
    )
}

fn estop_reasons(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    evidence: &mut Vec<Evidence>,
) -> Step {
    let cycle = session.cycle();
    for (reason, expected) in [
        (estop::HARDWARE_STO_OPEN, SafetyState::SafeTorqueOff),
        (estop::OPERATOR_SOFT_ESTOP, SafetyState::Damping),
    ] {
        if !session.bring_to_active(harness, SETTLE)? {
            return Ok(Err(never_reached_after(
                SafetyState::Active,
                session,
                evidence,
            )));
        }
        session.heartbeat.estop_reason = reason;
        let deadline =
            harness.now() + 4 * cycle + 2 * tslan_cert_engine::robotics_peer::HEARTBEAT_PERIOD;
        let reports = session.states_until(harness, deadline)?;
        session.heartbeat.estop_reason = estop::NOMINAL;
        let what = format!("estop_reason 0x{reason:04x}");
        match first_unenergized(&reports) {
            Some(report) if report.state == Some(expected) => {
                evidence.push(note(report.time, format!("{expected} on {what}")));
            }
            Some(report) => {
                return Ok(Err(Outcome::fail(
                    format!("entered {}, not {expected}, on {what}", report.describe()),
                    evidence.clone(),
                )));
            }
            None => {
                return Ok(Err(Outcome::fail(
                    format!("stayed energized on {what}"),
                    evidence.clone(),
                )));
            }
        }
    }
    Ok(Ok(()))
}

fn joint_state_frames(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.state_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no state stream ID ([robotics] state_stream)",
            Vec::new(),
        ));
    };
    let data_id = robotics::data_id(stream_id, Direction::State, pics.robotics.group_id);
    let frames = match active_state_frames(harness, pics)? {
        Ok(frames) => frames,
        Err(outcome) => return Ok(outcome),
    };
    if frames.len() < 10 {
        return Ok(Outcome::inconclusive(
            format!("saw {} state frames in 1 s", frames.len()),
            Vec::new(),
        ));
    }
    let mut transits = Vec::new();
    let mut last_observation: Option<u64> = None;
    let mut formats = Vec::new();
    for received in &frames {
        let frame = match decode(received, "state") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        let fail = |text: String| {
            Ok(Outcome::fail(
                format!("a state frame {text}"),
                vec![note(received.time, text)],
            ))
        };
        if let Some(problem) = state_problem(&frame, data_id) {
            return fail(problem);
        }
        let Some((observation, _)) = frame.message.state_slots() else {
            return fail("has no slots".to_owned());
        };
        if last_observation.is_some_and(|last| observation <= last) {
            return fail(format!(
                "has reference_obs_ns {observation}, not after the previous frame's"
            ));
        }
        last_observation = Some(observation);
        formats.push(frame.header.format);
        if frame.header.format == ControlFormat::Tscf {
            if !frame.header.timestamp_valid {
                return fail("is TSCF with tv clear".to_owned());
            }
            let transit = robotics::wrapping_difference(
                frame.header.avtp_timestamp,
                (observation & 0xffff_ffff) as u32,
            );
            if transit <= 0 || Nanos::from(transit) > 50 * MILLISECOND {
                return fail(format!(
                    "has avtp_timestamp {transit} ns from reference_obs_ns: not a presentation \
                     time after the observation"
                ));
            }
            transits.push(Nanos::from(transit));
        }
    }
    let mut evidence = Vec::new();
    if let (Some(low), Some(high)) = (transits.iter().min(), transits.iter().max()) {
        evidence.push(note(
            harness.now(),
            format!(
                "avtp_timestamp {} to {} after reference_obs_ns",
                duration_text(*low),
                duration_text(*high)
            ),
        ));
        if high - low > tslan_cert_engine::MICROSECOND {
            return Ok(Outcome::fail(
                format!(
                    "avtp_timestamp lies {} to {} after reference_obs_ns: not reference_obs_ns \
                     plus a constant max_transit_time",
                    duration_text(*low),
                    duration_text(*high)
                ),
                evidence,
            ));
        }
    }
    let format = if formats.contains(&ControlFormat::Ntscf) {
        "NTSCF, which a static link not described through ATDECC may use"
    } else {
        "TSCF with a constant presentation offset"
    };
    Ok(Outcome::pass(
        format!(
            "{} state frames: CRC-32C with data_id {data_id:08x}, rising reference_obs_ns, \
             reserved bits clear, {format}",
            frames.len()
        ),
        evidence,
    ))
}

/// The actuator's state frames over 1 s while it is Active, with valid
/// commands and heartbeats.
fn active_state_frames(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Result<Vec<Received>, Outcome>, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(Err(outcome)),
    };
    if !session.bring_to_active(harness, SETTLE)? {
        return Ok(Err(never_reached(SafetyState::Active, &session)));
    }
    session.keep_state_frames = true;
    session.kept.clear();
    let deadline = harness.now() + SECOND;
    session.states_until(harness, deadline)?;
    Ok(Ok(std::mem::take(&mut session.kept)))
}

/// What is wrong with a state frame apart from its timing, if anything.
fn state_problem(frame: &RoboticsFrame, data_id: u32) -> Option<String> {
    let header = frame.message.header;
    if header.message_kind != kind::JOINT_STATE_ARRAY {
        return Some(format!("has message_kind {}", header.message_kind));
    }
    if !frame.header.stream_valid {
        return Some("has sv clear".to_owned());
    }
    if frame.gpc_msg_id != GPC_MSG_ID {
        return Some(format!("has gpc_msg_id {}", eui48_text(frame.gpc_msg_id)));
    }
    if !frame.crc_matches(data_id) {
        return Some(format!(
            "has CRC-32C {:08x}, not {:08x} (data_id {data_id:08x})",
            frame.crc,
            frame.expected_crc(data_id)
        ));
    }
    if header.system_flags & system::RESERVED != 0 {
        return Some("sets reserved system_flags".to_owned());
    }
    let (_, slots) = frame.message.state_slots()?;
    if slots.is_empty() {
        return Some("has no slots".to_owned());
    }
    for slot in slots {
        if slot.fault_flags & fault::RESERVED != 0 || slot.status_flags & status::RESERVED != 0 {
            return Some("sets reserved fault_flags or status_flags bits".to_owned());
        }
        if slot.safety_state().is_none() {
            return Some(format!(
                "has safety_state {}",
                slot.status_flags & status::SAFETY_STATE
            ));
        }
        if slot.obs_offset_ns.unsigned_abs() > 1_000_000_000 {
            return Some(format!("has obs_offset_ns {}", slot.obs_offset_ns));
        }
    }
    None
}

fn atdecc_entity(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => {
            return Ok(Outcome::fail(
                format!("no ATDECC entity on priority 0: {error}"),
                Vec::new(),
            ));
        }
    };
    let mut evidence = vec![note(harness.now(), entity.to_string())];
    let model = match robotics_atdecc::read_model(&mut atdecc, harness, 0) {
        Ok(model) => model,
        Err(error) => {
            return Ok(Outcome::fail(
                format!("its entity model does not read: {error}"),
                evidence,
            ));
        }
    };
    use robotics_atdecc::DescriptorType;
    for (descriptor_type, name) in [
        (DescriptorType::CONTROL, "CONTROL"),
        (DescriptorType::MEMORY_OBJECT, "MEMORY_OBJECT"),
    ] {
        if model.count(descriptor_type) == 0 {
            return Ok(Outcome::fail(
                format!("its configuration has no {name} descriptor"),
                evidence,
            ));
        }
        if let Err(error) = robotics_atdecc::read_descriptor(
            &mut atdecc,
            harness,
            0,
            model.configuration,
            descriptor_type,
            0,
        ) {
            return Ok(Outcome::fail(
                format!("{name} 0 does not read: {error}"),
                evidence,
            ));
        }
    }
    let inputs = match robotics_atdecc::read_sensor_model(&mut atdecc, harness, 0, Side::Input) {
        Ok(inputs) => inputs,
        Err(error) => {
            return Ok(Outcome::fail(
                format!("its STREAM_INPUTs do not read: {error}"),
                evidence,
            ));
        }
    };
    let control_inputs = inputs
        .streams
        .iter()
        .filter(|stream| {
            TscfFormat::decode(stream.current_format).and_then(|format| format.profile_type())
                == Some(robotics::ACF_GPC)
        })
        .count();
    if control_inputs == 0 {
        return Ok(Outcome::fail(
            "no STREAM_INPUT has the TSCF format with type_0 ACF_GPC",
            evidence,
        ));
    }
    if let Err(error) = robotics_atdecc::register_unsolicited(&mut atdecc, harness, 0) {
        return Ok(Outcome::fail(
            format!("REGISTER_UNSOLICITED_NOTIFICATION: {error}"),
            evidence,
        ));
    }
    let notified = match state_change_notified(harness, pics, &atdecc, entity.id)? {
        Ok(notified) => notified,
        Err(outcome) => return Ok(outcome),
    };
    if notified == 0 {
        return Ok(Outcome::fail(
            "sent no unsolicited notification as its safety state changed",
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!("{notified} unsolicited notifications while its state changed"),
    ));
    Ok(Outcome::pass(
        format!(
            "entity {}: {} CONTROL, {} MEMORY_OBJECT, {control_inputs} TSCF ACF_GPC inputs, and \
             unsolicited notifications of its safety state",
            model.entity_name,
            model.count(DescriptorType::CONTROL),
            model.count(DescriptorType::MEMORY_OBJECT)
        ),
        evidence,
    ))
}

/// Takes the actuator to Active and then, by stopping the commands, out
/// of it; counts the unsolicited notifications its entity sent the
/// tester's controller meanwhile and for 1 s after.
fn state_change_notified(
    harness: &mut dyn Harness,
    pics: &Pics,
    atdecc: &Atdecc,
    entity: robotics_atdecc::EntityId,
) -> Result<Result<usize, Outcome>, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(Err(outcome)),
    };
    session.keep_other_frames = true;
    if !session.bring_to_active(harness, SETTLE)? {
        return Ok(Err(never_reached(SafetyState::Active, &session)));
    }
    session.send_commands(harness, false);
    let deadline = harness.now() + SECOND;
    let off = session.wait_for(harness, deadline, &|report| {
        !report.state.is_some_and(SafetyState::is_energized)
    })?;
    if off.is_none() {
        return Ok(Err(Outcome::inconclusive(
            "the actuator stayed energized when the commands stopped",
            Vec::new(),
        )));
    }
    let deadline = harness.now() + SECOND;
    session.states_until(harness, deadline)?;
    let controller = atdecc.controller_id();
    Ok(Ok(session
        .kept
        .iter()
        .filter(|received| robotics_atdecc::unsolicited(received, entity, controller).is_some())
        .count()))
}

/// A frame of a stream, with the Working Clock's time at its arrival.
pub(crate) struct ClockedFrame {
    pub received: Received,
    pub header: ControlHeader,
    pub working_time: Nanos,
}

/// How long the DUT is given to take or give the Working Clock.
const LOCK_WAIT: Nanos = 5 * SECOND;

/// Runs the Working Clock with the DUT, as its neighbor if the PICS makes
/// the DUT the grandmaster and as grandmaster otherwise, and captures
/// stream `stream_id` for `duration` once the clock runs: each frame with
/// the Working Clock's time at its arrival.
pub(crate) fn capture_on_working_clock(
    harness: &mut dyn Harness,
    pics: &Pics,
    stream_id: u64,
    duration: Nanos,
) -> Result<Result<Vec<ClockedFrame>, Outcome>, HarnessError> {
    let mut peer = if pics.gptp.working_clock_grandmaster {
        TimePeer::working_clock_neighbor(harness, 0)
    } else {
        TimePeer::working_clock_grandmaster(harness, 0, pics.gptp.working_clock_log_sync_interval)
    };
    peer.cycle_link(harness, 100 * MILLISECOND)?;
    let lock_deadline = harness.now() + LOCK_WAIT;
    loop {
        let now = harness.now();
        if peer
            .working_clock()
            .is_some_and(|clock| clock.time(now).is_some())
        {
            break;
        }
        if now >= lock_deadline {
            return Ok(Err(Outcome::inconclusive(
                format!(
                    "the tester had no Working Clock time from the DUT within {}",
                    duration_text(LOCK_WAIT)
                ),
                Vec::new(),
            )));
        }
        peer.run_until(harness, now + 50 * MILLISECOND, &mut |_| Control::Continue)?;
    }
    // Time for the rate, or for the DUT to lock to the tester.
    let settled = harness.now() + SECOND;
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let end = harness.now() + duration;
    let mut frames = Vec::new();
    while harness.now() < end {
        let slice_end = (harness.now() + 50 * MILLISECOND).min(end);
        let mut slice = Vec::new();
        peer.run_until(harness, slice_end, &mut |event| {
            if let TimeEvent::Other { received, .. } = event
                && let Some((_, avtpdu)) = robotics::avtpdu(&received.frame)
                && let Ok((header, _)) = ControlHeader::decode(avtpdu)
                && header.stream_id == stream_id
            {
                slice.push(((*received).clone(), header));
            }
            Control::Continue
        })?;
        let Some(clock) = peer.working_clock() else {
            break;
        };
        for (received, header) in slice {
            if let Some(working_time) = clock.time(received.time) {
                frames.push(ClockedFrame {
                    received,
                    header,
                    working_time,
                });
            }
        }
    }
    Ok(Ok(frames))
}

/// How far a presentation time or t_exec lies after the Working Clock's
/// time at its frame's arrival.
pub(crate) fn lead(frame: &ClockedFrame) -> Nanos {
    Nanos::from(robotics::wrapping_difference(
        frame.header.avtp_timestamp,
        (frame.working_time & 0xffff_ffff) as u32,
    ))
}

/// Checks that each command's t_exec, `leads` ahead of the Working Clock
/// at its arrival, is after the arrival and within `horizon`; gives the
/// range of the leads.
fn check_leads(frames: &[Received], leads: &[Nanos], horizon: Nanos) -> Result<String, Outcome> {
    for (received, ahead) in frames.iter().zip(leads) {
        if *ahead <= 0 || *ahead > horizon {
            return Err(Outcome::fail(
                format!(
                    "a command's t_exec lies {ahead} ns from the Working Clock at its arrival: \
                     not after it and within two control cycles ({})",
                    duration_text(horizon)
                ),
                vec![note(received.time, format!("t_exec {ahead} ns ahead"))],
            ));
        }
    }
    let low = leads.iter().copied().min().unwrap_or(0);
    let high = leads.iter().copied().max().unwrap_or(0);
    Ok(format!(
        "t_exec {} to {} ahead of the Working Clock at arrival",
        duration_text(low),
        duration_text(high)
    ))
}

/// The length of a Sync interval of `log_interval`, as log2 of seconds.
fn sync_interval(log_interval: i8) -> Nanos {
    let shift = u32::from(log_interval.unsigned_abs());
    if log_interval >= 0 {
        SECOND << shift
    } else {
        SECOND >> shift
    }
}

/// How long ROBO-13.1 holds back Sync.
const SYNC_HOLD: Nanos = 300 * MILLISECOND;

fn clock_loss(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = Vec::new();
    for (from, expected) in [
        (SafetyState::Active, SafetyState::Damping),
        (SafetyState::Armed, SafetyState::SafeTorqueOff),
    ] {
        if !session.bring_to(harness, from, SETTLE)? {
            return Ok(never_reached(from, &session));
        }
        // A second for the actuator's Working Clock to lock and settle, if
        // it armed before it did.
        let settled = harness.now() + SECOND;
        session.states_until(harness, settled)?;
        if !session.bring_to(harness, from, SETTLE)? {
            return Ok(never_reached(from, &session));
        }
        let held = harness.now();
        let Some(clock) = session.working_clock() else {
            return Ok(Outcome::inconclusive(
                "the tester runs no Working Clock",
                evidence,
            ));
        };
        clock.faults.hold_syncs_until = Some(held + SYNC_HOLD);
        let last_sync = session.last_sync().unwrap_or(held);
        let reports = session.states_until(harness, held + SYNC_HOLD)?;
        if let Err(outcome) = judge_clock_loss(
            pics,
            &session,
            &reports,
            last_sync,
            from,
            expected,
            &mut evidence,
        ) {
            return Ok(outcome);
        }
    }
    evidence.push(note(
        harness.now(),
        "outlier filtering, and the times of holdover and loss in the DUT's own status, are \
         tested by CORE-32.1; the Pdelay and Sync intervals by CORE-27.1 and CORE-29.2",
    ));
    Ok(Outcome::pass(
        format!(
            "set CLOCK_HOLDOVER in holdover, then CLOCK_LOST with Damping from Active and \
             SafeTorqueOff from Armed, {} after the last Sync",
            duration_text(Nanos::from(pics.gptp.max_clock_holdover_ns))
        ),
        evidence,
    ))
}

/// Judges the state frames sent while the tester held back Sync, from
/// `last_sync` on, with the actuator in `from`.
fn judge_clock_loss(
    pics: &Pics,
    session: &RoboticsSession,
    reports: &[StateReport],
    last_sync: Nanos,
    from: SafetyState,
    expected: SafetyState,
    evidence: &mut Vec<Evidence>,
) -> Result<(), Outcome> {
    let cycle = session.cycle();
    let interval = sync_interval(pics.gptp.working_clock_log_sync_interval);
    let holdover = last_sync + Nanos::from(pics.gptp.working_clock_sync_receipt_timeout) * interval;
    let loss = last_sync + Nanos::from(pics.gptp.max_clock_holdover_ns);
    let latest = loss + 2 * cycle + 2 * MILLISECOND;
    let since = |time: Nanos| duration_text(time - last_sync);
    let fail = |text: String, evidence: &Vec<Evidence>| {
        Err(Outcome::fail(
            format!("from {from}, {text}"),
            evidence.clone(),
        ))
    };
    let first_lost = reports
        .iter()
        .find(|report| report.fault_flags & fault::CLOCK_LOST != 0);
    let first_holdover = reports
        .iter()
        .find(|report| report.fault_flags & fault::CLOCK_HOLDOVER != 0);
    let left = reports.iter().find(|report| report.state != Some(from));
    let Some(lost) = first_lost else {
        return fail(
            format!(
                "set no CLOCK_LOST in {} without Sync; max_clock_holdover_ns is {}",
                duration_text(SYNC_HOLD),
                duration_text(loss - last_sync)
            ),
            evidence,
        );
    };
    match first_holdover {
        Some(report) if report.time <= lost.time => evidence.push(note(
            report.time,
            format!(
                "CLOCK_HOLDOVER {} after the last Sync (holdover is due at {})",
                since(report.time),
                since(holdover)
            ),
        )),
        _ => {
            return fail(
                "set CLOCK_LOST without first setting CLOCK_HOLDOVER".to_owned(),
                evidence,
            );
        }
    }
    if lost.time > latest {
        return fail(
            format!(
                "set CLOCK_LOST {} after the last Sync; max_clock_holdover_ns is {}",
                since(lost.time),
                duration_text(loss - last_sync)
            ),
            evidence,
        );
    }
    let Some(left) = left else {
        return fail(
            format!("stayed in {from} with its Working Clock lost"),
            evidence,
        );
    };
    if left.state != Some(expected) {
        return fail(
            format!(
                "entered {}, not {expected}, as its clock went",
                left.describe()
            ),
            evidence,
        );
    }
    if left.time < loss - MILLISECOND || left.time > latest {
        return fail(
            format!(
                "entered {expected} {} after the last Sync; max_clock_holdover_ns is {}",
                since(left.time),
                duration_text(loss - last_sync)
            ),
            evidence,
        );
    }
    evidence.push(note(
        left.time,
        format!(
            "{expected} with CLOCK_LOST {} after the last Sync",
            since(left.time)
        ),
    ));
    Ok(())
}
