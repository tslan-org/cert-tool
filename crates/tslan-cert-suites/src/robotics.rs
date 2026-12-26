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

use atdecc::{DescriptorType, EntityId};
use gptp::MessageType;
use gptp::link::CMLDS;
use tslan_cert_engine::atdecc::{Atdecc, unsolicited};
use tslan_cert_engine::domain1::{DOMAIN, TimeEvent, TimePeer, WorkingClockEvent};
use tslan_cert_engine::entity_model::read_summary;
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent, clock_identity};
use tslan_cert_engine::pics::{Restart, Role, StaticStream};
use tslan_cert_engine::restart;
use tslan_cert_engine::robotics::{
    self, ControlFormat, ControlHeader, Direction, GPC_MSG_ID, ROBOT_WIDE_GROUP, RoboticsFrame,
    SafetyState, command, defaults, estop, fault, kind, maap, status, system,
};
use tslan_cert_engine::robotics_atdecc::{self, Side};
use tslan_cert_engine::robotics_peer::{
    CommandFault, HeartbeatFault, RobotSettings, RoboticsSession, StateReport,
};
use tslan_cert_engine::tscf::{TscfFormat, eui48_text};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MICROSECOND, MILLISECOND, MacAddress, Nanos, OperatorTask,
    Outcome, Received, SECOND, Verdict,
};

use crate::audio::ANSWER_WAIT;
use crate::entity_model::deregister;
use crate::{Observes, Pics, TestCase, Untested, UntestedRequirement};

/// The Robotics requirements of every device and of the controller,
/// supervisor and actuator covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "ROBO-08",
        how: Untested::Declared(
            "the grandmaster rules themselves are tested by the AVB Core Working Clock tests \
             (CORE-26.1, CORE-28.1, CORE-29.1, CORE-30.1 and CORE-31.1) on any DUT that is the \
             Working Clock grandmaster; that it keeps to them while an actuator is armed or \
             active needs a robot under load, so the PICS states it",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-19",
        how: Untested::Declared(
            "the PICS gives the conformance tier (robotics.tier, 1 or 2), which the report shows \
             with the rest of the PICS; a run of a Robotics PICS without one stops before its \
             tests",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-26",
        how: Untested::NotTestable(
            "when an actuator latches a command into its control loop shows only in its motion, \
             not on the network",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-27",
        how: Untested::Declared(
            "the profile gives no standard way yet to configure the safety parameters per joint \
             or per group (§1.5), so the PICS states it; ROBO-13.1 to ROBO-16.1 check the §5.3 \
             defaults",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-30",
        how: Untested::NotTestable(
            "which fields of a JointState slot a controller or supervisor uses does not show on \
             the network: its commands follow its own control law, which the profile leaves open",
        ),
    },
];

pub static TESTS: [TestCase; 18] = [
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
        purpose: "Captures the actuator's state stream for 1 s and checks each frame's rising \
            64-bit reference_obs_ns, safety state and obs_offset_ns, and in TSCF an \
            avtp_timestamp a constant transit time after reference_obs_ns.",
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
    TestCase {
        id: "ROBO-21.1",
        requirement: "ROBO-21",
        title: "Working Clock of a motion controller",
        purpose: "Cycles the link and watches domain 1 for 2 s: the first Pdelay_Req of the \
            Common Mean Link Delay Service must say log -5. As the Working Clock grandmaster, \
            the controller must send domain 1 Sync at log -7 or -6; otherwise the tester plays \
            the grandmaster at log -7, then -6, and the controller's status must say it is \
            locked at each. The finer rules of the clock are the AVB Core tests'.",
        observes: Observes::WireAndManagement,
        duration_seconds: 5,
        applies: controllers,
        ports: 1,
        run: controller_working_clock,
    },
    TestCase {
        id: "ROBO-22.1",
        requirement: "ROBO-22",
        title: "SafetyHeartbeat as ACF_GPC",
        purpose: "Captures the supervisor's heartbeats for 1 s: each must be an ACF_GPC message \
            with gpc_msg_id 8C:1F:64:36:C0:08. If the entity model describes the stream, each \
            must be TSCF with tv set and an avtp_timestamp a steady time after it leaves: on \
            the Working Clock, after its arrival and within 50 ms of it.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: supervisors,
        ports: 1,
        run: heartbeat_format,
    },
    TestCase {
        id: "ROBO-23.1",
        requirement: "ROBO-23",
        title: "Command and heartbeat encoding",
        purpose: "Captures the command and heartbeat streams for 500 ms each: the reserved bits \
            of system_flags and command_flags must be 0, and no float32 value infinite or \
            subnormal, as a value not written big-endian often reads. That the DUT ignores \
            reserved bits it receives does not show on the wire.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: controllers_or_supervisors,
        ports: 1,
        run: command_encoding,
    },
    TestCase {
        id: "ROBO-24.1",
        requirement: "ROBO-24",
        title: "JointStateArray framing and CRC",
        purpose: "Brings the actuator to Active and captures its state stream for 1 s: each \
            frame must be an ACF_GPC message with gpc_msg_id 8C:1F:64:36:C0:08, sv set and the \
            CRC-32C of §5.1, and TSCF if its entity model describes the stream.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: actuators,
        ports: 1,
        run: state_framing,
    },
    TestCase {
        id: "ROBO-25.1",
        requirement: "ROBO-25",
        title: "JointStateArray encoding",
        purpose: "Brings the actuator to Active and captures its state stream for 1 s: the \
            reserved bits of system_flags, fault_flags and status_flags must be 0, and no \
            float32 value infinite or subnormal.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: actuators,
        ports: 1,
        run: state_encoding,
    },
    TestCase {
        id: "ROBO-28.1",
        requirement: "ROBO-28",
        title: "MAAP claim of a hot-swappable tool",
        purpose: "Waits for the tool's stream, cycles its link and watches for 6 s: its first \
            MAAP message must be MAAP_PROBE, not MAAP_ANNOUNCE. The tester defends the first \
            range it probes; the tool must probe another, never announce or stream into the \
            defended one, send no stream frame before its MAAP_ANNOUNCE, and then stream into \
            the range it announced.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: hot_swappable_tools,
        ports: 1,
        run: maap_after_link_up,
    },
    TestCase {
        id: "ROBO-29.1",
        requirement: "ROBO-29",
        title: "JOINT_UNREACHABLE",
        purpose: "Takes the actuator through Active, SafeTorqueOff and Damping, where \
            JOINT_UNREACHABLE must stay clear. If a separate device drives the joint, then asks \
            the operator to disconnect it with the joint Armed: the joint must set the flag \
            and report SafeTorqueOff within 2 s, keep both on a CLEAR_FAULT_REQUEST while the \
            drive is away, keep both once the drive is back, and clear the flag on a \
            CLEAR_FAULT_REQUEST after that.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: actuators,
        ports: 1,
        run: unreachable_joint,
    },
    TestCase {
        id: "CORE-42.1",
        requirement: "CORE-42",
        title: "tu in holdover and after a clock step",
        purpose: "Plays the Working Clock grandmaster for a Robotics or TSCF talker and watches \
            its stream: tu must be clear while the clock is steady, set while the tester holds \
            Sync back long enough for holdover, and set on the first frame after the DUT takes \
            a 1 ms step of the Working Clock. An NTSCF stream carries no tu.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: working_clock_talkers,
        ports: 1,
        run: uncertain_in_holdover,
    },
];

/// What stops a run of this PICS before its tests, if anything: a
/// Robotics Profile claim without its conformance tier (ROBO-19).
pub fn pics_problem(pics: &Pics) -> Option<String> {
    let tier = pics.robotics.tier;
    if !pics.claims("robotics") || (1..=2).contains(&tier) {
        return None;
    }
    let given = if tier == 0 {
        "gives no conformance tier".to_owned()
    } else {
        format!("gives tier {tier}")
    };
    Some(format!(
        "the PICS claims the Robotics Profile but {given}: set robotics.tier to 1 or 2 (ROBO-19)"
    ))
}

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

/// A test for hot-swappable Robotics Profile tools.
fn hot_swappable_tools(pics: &Pics) -> Option<&'static str> {
    if !pics.claims("robotics") {
        return Some("the DUT does not claim the Robotics Profile");
    }
    (!pics.robotics.hot_swappable)
        .then_some("the DUT is not hot-swappable (robotics.hot_swappable)")
}

/// A test for Robotics and TSCF talkers that follow the Working Clock.
fn working_clock_talkers(pics: &Pics) -> Option<&'static str> {
    if !pics.claims("robotics") && !pics.claims("robotics_tscf") {
        return Some("the DUT claims neither the Robotics nor the Robotics TSCF Streams Profile");
    }
    crate::working_clock(pics)
        .or_else(|| {
            pics.gptp.working_clock_grandmaster.then_some(
                "the DUT is the Working Clock grandmaster, so its clock never holds over",
            )
        })
        .or_else(|| {
            talker_stream(pics)
                .is_none()
                .then_some("the PICS names no Robotics or TSCF stream the DUT sends")
        })
}

/// The stream a talker test watches: an actuator's state stream, a sensor
/// talker's first sensor stream, or a motion controller's command or
/// first setpoint stream.
fn talker_stream(pics: &Pics) -> Option<u64> {
    let robotics = &pics.robotics;
    if robotics_role(pics, Role::Actuator) {
        return robotics.state_stream.id();
    }
    if pics.has_role(Role::SensorTalker) {
        return robotics.sensor_streams.iter().find_map(StaticStream::id);
    }
    if pics.has_role(Role::MotionController) {
        return robotics
            .command_stream
            .id()
            .or_else(|| robotics.setpoint_streams.iter().find_map(StaticStream::id));
    }
    None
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
    match restart::reboot(&mut atdecc, harness, 0) {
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
        "MAAP for hot-swappable tools is tested by ROBO-28.1 on tools",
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

/// How long a hot-swappable tool may take to claim its address with MAAP
/// after its link comes up: three probes and an announcement, with time
/// to spare.
const MAAP_ACQUIRE: Nanos = 3 * SECOND;

/// The time an actuator has to reach Active from any state after its
/// link comes up, with time to claim its address if it is a tool.
fn settle(pics: &Pics) -> Nanos {
    if pics.robotics.hot_swappable {
        SETTLE + MAAP_ACQUIRE
    } else {
        SETTLE
    }
}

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
    if !session.bring_to(harness, SafetyState::Armed, settle(pics))? {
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
        if !session.bring_to_active(harness, settle(pics))? {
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
        if !session.bring_to_active(harness, settle(pics))? {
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
        if !session.bring_to_active(harness, settle(pics))? {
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
    if pics.robotics.state_stream.id().is_none() {
        return Ok(Outcome::inconclusive(
            "the PICS gives no state stream ID ([robotics] state_stream)",
            Vec::new(),
        ));
    }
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
        if let Some(problem) = state_problem(&frame) {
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
    evidence.push(note(
        harness.now(),
        "framing and CRC-32C are tested by ROBO-24.1, reserved bits by ROBO-25.1",
    ));
    Ok(Outcome::pass(
        format!(
            "{} state frames: rising reference_obs_ns, valid safety states and obs_offset_ns, \
             {format}",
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
    if !session.bring_to_active(harness, settle(pics))? {
        return Ok(Err(never_reached(SafetyState::Active, &session)));
    }
    session.keep_state_frames = true;
    session.kept.clear();
    let deadline = harness.now() + SECOND;
    session.states_until(harness, deadline)?;
    Ok(Ok(std::mem::take(&mut session.kept)))
}

/// What is wrong with a state frame's content apart from its timing, if
/// anything.
fn state_problem(frame: &RoboticsFrame) -> Option<String> {
    let header = frame.message.header;
    if header.message_kind != kind::JOINT_STATE_ARRAY {
        return Some(format!("has message_kind {}", header.message_kind));
    }
    let (_, slots) = frame.message.state_slots()?;
    if slots.is_empty() {
        return Some("has no slots".to_owned());
    }
    for slot in slots {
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
    let mut is_registered = false;
    let outcome = entity_and_notifications(&mut atdecc, harness, pics, &mut is_registered);
    if is_registered {
        deregister(&mut atdecc, harness)?;
    }
    outcome
}

/// ROBO-18.1 with the controller `atdecc`; `is_registered` says whether the
/// DUT has registered it.
fn entity_and_notifications(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    is_registered: &mut bool,
) -> Result<Outcome, HarnessError> {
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
    let model = match read_summary(atdecc, harness, 0) {
        Ok(model) => model,
        Err(error) => {
            return Ok(Outcome::fail(
                format!("its entity model does not read: {error}"),
                evidence,
            ));
        }
    };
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
        if let Err(error) =
            atdecc.read_descriptor(harness, 0, model.configuration, descriptor_type, 0)
        {
            return Ok(Outcome::fail(
                format!("{name} 0 does not read: {error}"),
                evidence,
            ));
        }
    }
    let inputs = match robotics_atdecc::read_sensor_model(atdecc, harness, 0, Side::Input) {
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
    if let Err(error) = atdecc.register_unsolicited(harness, 0) {
        return Ok(Outcome::fail(
            format!("REGISTER_UNSOLICITED_NOTIFICATION: {error}"),
            evidence,
        ));
    }
    *is_registered = true;
    let notified = match state_change_notified(harness, pics, atdecc, entity.id)? {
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
    entity: EntityId,
) -> Result<Result<usize, Outcome>, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(Err(outcome)),
    };
    session.keep_other_frames = true;
    if !session.bring_to_active(harness, settle(pics))? {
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
        .filter_map(unsolicited)
        .filter(|notification| {
            notification.entity == entity && notification.controller == controller
        })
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
        if !session.bring_to(harness, from, settle(pics))? {
            return Ok(never_reached(from, &session));
        }
        // A second for the actuator's Working Clock to lock and settle, if
        // it armed before it did.
        let settled = harness.now() + SECOND;
        session.states_until(harness, settled)?;
        if !session.bring_to(harness, from, settle(pics))? {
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

/// How long ROBO-21.1 watches domain 1 after the link comes up.
const DOMAIN1_WATCH: Nanos = 2 * SECOND;

/// How long ROBO-21.1 gives a controller to lock at each Sync interval.
const LOCK_AT_INTERVAL: Nanos = 2 * SECOND;

fn controller_working_clock(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let grandmaster = pics.gptp.working_clock_grandmaster;
    let mut atdecc = Atdecc::new(harness);
    // Found before the clock starts, as finding it stops the clock.
    let entity = if grandmaster {
        None
    } else {
        atdecc.entity(harness, 0).ok()
    };
    let mut peer = if grandmaster {
        TimePeer::working_clock_neighbor(harness, 0)
    } else {
        TimePeer::working_clock_grandmaster(harness, 0, -7)
    };
    let tester = clock_identity(harness.mac(0));
    peer.cycle_link(harness, 100 * MILLISECOND)?;
    let up = harness.now();
    let mut requests: Vec<(Nanos, i8)> = Vec::new();
    let mut syncs: Vec<(Nanos, i8)> = Vec::new();
    peer.run_until(harness, up + DOMAIN1_WATCH, &mut |event| {
        if let TimeEvent::Message { message, time } = event {
            let header = &message.header;
            match message.message_type() {
                MessageType::PdelayReq if header.major_sdo_id == CMLDS => {
                    requests.push((*time, header.log_interval));
                }
                MessageType::Sync if header.domain == DOMAIN && header.source.clock != tester => {
                    syncs.push((*time, header.log_interval));
                }
                _ => {}
            }
        }
        Control::Continue
    })?;
    let mut evidence = vec![note(up, "the link came up")];
    let Some(&(first, log_interval)) = requests.first() else {
        return Ok(Outcome::fail(
            format!(
                "sent no Pdelay_Req of the Common Mean Link Delay Service in {} after the link \
                 came up: it runs no Working Clock",
                duration_text(DOMAIN1_WATCH)
            ),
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
    if grandmaster {
        let Some(&(first_sync, _)) = syncs.first() else {
            return Ok(Outcome::fail(
                format!(
                    "sent no domain 1 Sync in {} as the Working Clock grandmaster",
                    duration_text(DOMAIN1_WATCH)
                ),
                evidence,
            ));
        };
        if let Some(&(time, interval)) = syncs
            .iter()
            .find(|(_, interval)| *interval != -7 && *interval != -6)
        {
            evidence.push(note(time, format!("Sync at logMessageInterval {interval}")));
            return Ok(Outcome::fail(
                format!("sends domain 1 Sync at logMessageInterval {interval}, not -7 or -6"),
                evidence,
            ));
        }
        evidence.push(note(first_sync, format!("{} domain 1 Sync", syncs.len())));
        return Ok(Outcome::pass(
            format!(
                "runs the Working Clock: CMLDS Pdelay from log -5, Sync at log {}",
                syncs[0].1
            ),
            evidence,
        ));
    }
    if entity.is_none() {
        return Ok(Outcome::inconclusive(
            "CMLDS Pdelay from log -5, but the controller's Working Clock status cannot be read: \
             no ATDECC entity",
            evidence,
        ));
    }
    for log_sync_interval in [-7, -6] {
        if let Some(clock) = peer.working_clock() {
            clock.set_log_sync_interval(log_sync_interval);
        }
        let deadline = harness.now() + LOCK_AT_INTERVAL;
        peer.run_until(harness, deadline, &mut |_| Control::Continue)?;
        let reading = match peer.status(harness, &mut atdecc) {
            Ok(reading) => reading,
            Err(error) => {
                return Ok(Outcome::inconclusive(
                    format!("the controller's Working Clock status cannot be read: {error}"),
                    evidence,
                ));
            }
        };
        evidence.push(note(
            harness.now(),
            format!(
                "at Sync log {log_sync_interval}: {}",
                reading.status.describe()
            ),
        ));
        if !reading.status.locked() {
            return Ok(Outcome::fail(
                format!(
                    "did not lock to the tester's Working Clock at Sync log {log_sync_interval} \
                     in {}: it says {}",
                    duration_text(LOCK_AT_INTERVAL),
                    reading.status.describe()
                ),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        "runs the Working Clock: CMLDS Pdelay from log -5, locked to Sync at log -7 and -6",
        evidence,
    ))
}

/// The most by which a heartbeat's avtp_timestamp may lie after the
/// Working Clock at its arrival.
const LONGEST_TRANSIT: Nanos = 50 * MILLISECOND;

/// The most that a steady avtp_timestamp may wander against the frames'
/// arrivals over a capture.
const TIMESTAMP_WANDER: Nanos = 2 * MILLISECOND;

fn heartbeat_format(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let stream = &pics.robotics.heartbeat_stream;
    let Some(stream_id) = stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no heartbeat stream ID ([robotics] heartbeat_stream)",
            Vec::new(),
        ));
    };
    let frames: Vec<(Received, Option<Nanos>)> = if pics.working_clock {
        match capture_on_working_clock(harness, pics, stream_id, SECOND)? {
            Ok(clocked) => clocked
                .into_iter()
                .map(|frame| {
                    let ahead = lead(&frame);
                    (frame.received, Some(ahead))
                })
                .collect(),
            Err(outcome) => return Ok(outcome),
        }
    } else {
        capture(harness, stream_id, SECOND)?
            .into_iter()
            .map(|received| (received, None))
            .collect()
    };
    if frames.len() < 10 {
        return Ok(Outcome::inconclusive(
            format!("saw {} heartbeats in 1 s", frames.len()),
            Vec::new(),
        ));
    }
    let mut decoded = Vec::new();
    for (received, ahead) in &frames {
        let frame = match decode(received, "heartbeat") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        let fail = |text: String| {
            Ok(Outcome::fail(
                format!("a heartbeat {text}"),
                vec![note(received.time, text)],
            ))
        };
        if frame.gpc_msg_id != GPC_MSG_ID {
            return fail(format!(
                "has gpc_msg_id {}, not 8C:1F:64:36:C0:08",
                eui48_text(frame.gpc_msg_id)
            ));
        }
        if frame.message.header.message_kind != kind::SAFETY_HEARTBEAT {
            return fail(format!(
                "has message_kind {}, not 3",
                frame.message.header.message_kind
            ));
        }
        if stream.described {
            if frame.header.format != ControlFormat::Tscf {
                return fail(
                    "is NTSCF, though the entity model describes its stream \
                     (heartbeat_stream.described)"
                        .to_owned(),
                );
            }
            if !frame.header.timestamp_valid {
                return fail("is TSCF with tv clear, so no avtp_timestamp".to_owned());
            }
            if let Some(ahead) = ahead
                && (*ahead <= 0 || *ahead > LONGEST_TRANSIT)
            {
                return fail(format!(
                    "has an avtp_timestamp {} from the Working Clock at its arrival: not its \
                     sending time plus a transit time",
                    duration_text(*ahead)
                ));
            }
        }
        decoded.push((received.time, frame.header.avtp_timestamp));
    }
    if !stream.described {
        return Ok(Outcome::pass(
            format!(
                "{} heartbeats: ACF_GPC with gpc_msg_id 8C:1F:64:36:C0:08; the stream is not \
                 described, so NTSCF may carry it",
                frames.len()
            ),
            Vec::new(),
        ));
    }
    let (first_arrival, first_timestamp) = decoded[0];
    let offsets: Vec<Nanos> = decoded
        .iter()
        .map(|(arrival, timestamp)| {
            Nanos::from(robotics::wrapping_difference(*timestamp, first_timestamp))
                - (arrival - first_arrival)
        })
        .collect();
    let low = offsets.iter().copied().min().unwrap_or(0);
    let high = offsets.iter().copied().max().unwrap_or(0);
    let clock = if pics.working_clock {
        "the Working Clock"
    } else {
        "its own clock"
    };
    let evidence = vec![note(
        harness.now(),
        format!(
            "avtp_timestamp against arrival wanders {} over 1 s, on {clock}",
            duration_text(high - low)
        ),
    )];
    if high - low > TIMESTAMP_WANDER {
        return Ok(Outcome::fail(
            format!(
                "the heartbeats' avtp_timestamp wanders {} against their arrivals: not their \
                 sending times plus a constant transit time",
                duration_text(high - low)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "{} heartbeats: ACF_GPC with gpc_msg_id 8C:1F:64:36:C0:08, TSCF with tv set and a \
             steady avtp_timestamp on {clock}",
            frames.len()
        ),
        evidence,
    ))
}

/// Whether a float32 read big-endian is one no sender means: infinite,
/// or subnormal, as a value written little-endian often reads.
fn implausible_float(value: f32) -> bool {
    value.is_infinite() || (value != 0.0 && value.is_finite() && !value.is_normal())
}

/// What is wrong with the encoding of a command frame, if anything.
fn command_encoding_problem(frame: &RoboticsFrame) -> Option<String> {
    let reserved = frame.message.header.system_flags & system::RESERVED;
    if reserved != 0 {
        return Some(format!("sets reserved system_flags bits 0x{reserved:04x}"));
    }
    let Some(slots) = frame.message.command_slots() else {
        return Some("carries no command slots".to_owned());
    };
    for (index, slot) in slots.iter().enumerate() {
        let reserved = slot.command_flags & command::RESERVED;
        if reserved != 0 {
            return Some(format!(
                "sets reserved command_flags bits 0x{reserved:02x} in slot {index}"
            ));
        }
        let values = [
            slot.position_rad,
            slot.velocity_rad_s,
            slot.torque_ff_nm,
            slot.kp,
            slot.kd,
        ];
        if let Some(value) = values.into_iter().find(|value| implausible_float(*value)) {
            return Some(format!(
                "has the float32 {value:e} in slot {index}: is it big-endian binary32?"
            ));
        }
    }
    None
}

fn command_encoding(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let robotics = &pics.robotics;
    let mut streams = Vec::new();
    if robotics_role(pics, Role::MotionController) {
        streams.push(("command", robotics.command_stream.id()));
    }
    if robotics_role(pics, Role::SafetySupervisor) {
        streams.push(("heartbeat", robotics.heartbeat_stream.id()));
    }
    let mut evidence = Vec::new();
    for (name, stream_id) in streams {
        let Some(stream_id) = stream_id else {
            return Ok(Outcome::inconclusive(
                format!("the PICS gives no {name} stream ID"),
                evidence,
            ));
        };
        let frames = capture(harness, stream_id, 500 * MILLISECOND)?;
        if frames.len() < 10 {
            return Ok(Outcome::inconclusive(
                format!("saw {} {name} frames in 500 ms", frames.len()),
                evidence,
            ));
        }
        for received in &frames {
            let frame = match decode(received, name) {
                Ok(frame) => frame,
                Err(outcome) => return Ok(outcome),
            };
            let problem = if frame.message.header.message_kind == kind::JOINT_COMMAND_ARRAY {
                command_encoding_problem(&frame)
            } else {
                let reserved = frame.message.header.system_flags & system::RESERVED;
                (reserved != 0).then(|| format!("sets reserved system_flags bits 0x{reserved:04x}"))
            };
            if let Some(problem) = problem {
                return Ok(Outcome::fail(
                    format!("a {name} frame {problem}"),
                    vec![note(received.time, problem)],
                ));
            }
        }
        evidence.push(note(
            harness.now(),
            format!("{} {name} frames", frames.len()),
        ));
    }
    evidence.push(note(
        harness.now(),
        "that the DUT ignores reserved bits of fault_flags and status_flags it receives does \
         not show on the wire",
    ));
    Ok(Outcome::pass(
        "reserved bits of system_flags and command_flags clear, no float32 value infinite or \
         subnormal",
        evidence,
    ))
}

/// What is wrong with a state frame's framing, if anything: its ACF_GPC
/// message, sv, CRC-32C, and TSCF for a described stream.
fn state_framing_problem(frame: &RoboticsFrame, data_id: u32, described: bool) -> Option<String> {
    let header = frame.message.header;
    if header.message_kind != kind::JOINT_STATE_ARRAY {
        return Some(format!("has message_kind {}", header.message_kind));
    }
    if !frame.header.stream_valid {
        return Some("has sv clear".to_owned());
    }
    if frame.gpc_msg_id != GPC_MSG_ID {
        return Some(format!(
            "has gpc_msg_id {}, not 8C:1F:64:36:C0:08",
            eui48_text(frame.gpc_msg_id)
        ));
    }
    if !frame.crc_matches(data_id) {
        return Some(format!(
            "has CRC-32C {:08x}, not {:08x} (data_id {data_id:08x})",
            frame.crc,
            frame.expected_crc(data_id)
        ));
    }
    if described && frame.header.format != ControlFormat::Tscf {
        return Some(
            "is NTSCF, though the entity model describes its stream (state_stream.described)"
                .to_owned(),
        );
    }
    None
}

fn state_framing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let stream = &pics.robotics.state_stream;
    let Some(stream_id) = stream.id() else {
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
    for received in &frames {
        let frame = match decode(received, "state") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        if let Some(problem) = state_framing_problem(&frame, data_id, stream.described) {
            return Ok(Outcome::fail(
                format!("a state frame {problem}"),
                vec![note(received.time, problem)],
            ));
        }
    }
    let format = if stream.described {
        "TSCF, as its stream is described"
    } else {
        "the stream not described, so NTSCF may carry it"
    };
    Ok(Outcome::pass(
        format!(
            "{} state frames: ACF_GPC with gpc_msg_id 8C:1F:64:36:C0:08, sv set, CRC-32C with \
             data_id {data_id:08x}, {format}",
            frames.len()
        ),
        Vec::new(),
    ))
}

/// What is wrong with the encoding of a state frame, if anything.
fn state_encoding_problem(frame: &RoboticsFrame) -> Option<String> {
    let reserved = frame.message.header.system_flags & system::RESERVED;
    if reserved != 0 {
        return Some(format!("sets reserved system_flags bits 0x{reserved:04x}"));
    }
    let Some((_, slots)) = frame.message.state_slots() else {
        return Some("carries no state slots".to_owned());
    };
    for (index, slot) in slots.iter().enumerate() {
        let reserved_fault = slot.fault_flags & fault::RESERVED;
        if reserved_fault != 0 {
            return Some(format!(
                "sets reserved fault_flags bits 0x{reserved_fault:04x} in slot {index}"
            ));
        }
        let reserved_status = slot.status_flags & status::RESERVED;
        if reserved_status != 0 {
            return Some(format!(
                "sets reserved status_flags bits 0x{reserved_status:04x} in slot {index}"
            ));
        }
        let values = [slot.position_rad, slot.velocity_rad_s, slot.torque_meas_nm];
        if let Some(value) = values.into_iter().find(|value| implausible_float(*value)) {
            return Some(format!(
                "has the float32 {value:e} in slot {index}: is it big-endian binary32?"
            ));
        }
    }
    None
}

fn state_encoding(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    if pics.robotics.state_stream.id().is_none() {
        return Ok(Outcome::inconclusive(
            "the PICS gives no state stream ID ([robotics] state_stream)",
            Vec::new(),
        ));
    }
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
    for received in &frames {
        let frame = match decode(received, "state") {
            Ok(frame) => frame,
            Err(outcome) => return Ok(outcome),
        };
        if let Some(problem) = state_encoding_problem(&frame) {
            return Ok(Outcome::fail(
                format!("a state frame {problem}"),
                vec![note(received.time, problem)],
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "{} state frames: reserved bits of system_flags, fault_flags and status_flags clear, \
             no float32 value infinite or subnormal",
            frames.len()
        ),
        Vec::new(),
    ))
}

/// Whether the operator has to disconnect the joint's drive for `test`.
pub fn needs_operator(test: &str, pics: &Pics) -> bool {
    test == "ROBO-29.1" && actuators(pics).is_none() && pics.robotics.separate_drive
}

/// How long the endpoint may take to notice that a drive is gone.
const LOSS_NOTICED: Nanos = 2 * SECOND;

/// How long a joint must keep `JOINT_UNREACHABLE` in each step.
const FLAG_KEPT: Nanos = SECOND;

/// How long a drive that is back may take to take a fault clear.
const CLEAR_TAKEN: Nanos = 30 * SECOND;

/// The failure of a report that sets `JOINT_UNREACHABLE` outside
/// `SafeTorqueOff`, if it is one.
fn unreachable_not_off(report: &StateReport, evidence: &[Evidence]) -> Option<Outcome> {
    let code = report.unreachable_not_off?;
    let state =
        SafetyState::from_status(code).map_or(format!("safety_state {code}"), |s| s.to_string());
    let mut evidence = evidence.to_vec();
    evidence.push(note(
        report.time,
        format!("JOINT_UNREACHABLE set in {state}"),
    ));
    Some(Outcome::fail(
        format!("sets JOINT_UNREACHABLE with the joint in {state}, not SafeTorqueOff"),
        evidence,
    ))
}

/// The failure among reports of a joint whose loss is not cleared yet, if
/// any: one without the flag, or out of `SafeTorqueOff`.
fn loss_not_kept(reports: &[StateReport], when: &str, evidence: &[Evidence]) -> Option<Outcome> {
    if let Some(outcome) = reports
        .iter()
        .find_map(|report| unreachable_not_off(report, evidence))
    {
        return Some(outcome);
    }
    let dropped = reports.iter().find(|report| !report.is_unreachable())?;
    let mut evidence = evidence.to_vec();
    evidence.push(note(
        dropped.time,
        format!("JOINT_UNREACHABLE clear in {}", dropped.describe()),
    ));
    Some(Outcome::fail(
        format!("cleared JOINT_UNREACHABLE {when}"),
        evidence,
    ))
}

/// Asks the operator to connect or disconnect the drive, running the
/// session until the answer: the states reported meanwhile, or the
/// inconclusive outcome of no such answer.
fn ask_about_drive(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    connected: bool,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<StateReport>, Outcome>, HarnessError> {
    let what = if connected {
        "connect the drive again"
    } else {
        "disconnect the drive"
    };
    if !harness.ask_operator(OperatorTask::ConnectDrive { connected }) {
        return Ok(Err(Outcome::inconclusive(
            format!("there is no operator to {what}"),
            evidence.clone(),
        )));
    }
    evidence.push(note(harness.now(), format!("asks the operator to {what}")));
    let deadline = harness.now() + ANSWER_WAIT;
    let mut reports = Vec::new();
    loop {
        match harness.operator_answer() {
            Some(true) => break,
            Some(false) => {
                return Ok(Err(Outcome::inconclusive(
                    format!("the operator did not {what}"),
                    evidence.clone(),
                )));
            }
            None if harness.now() >= deadline => {
                return Ok(Err(Outcome::inconclusive(
                    format!(
                        "the operator was asked to {what}, and did not answer within {}",
                        duration_text(ANSWER_WAIT)
                    ),
                    evidence.clone(),
                )));
            }
            None => {}
        }
        let step = harness.now() + 100 * MILLISECOND;
        reports.extend(session.states_until(harness, step)?);
    }
    evidence.push(note(harness.now(), "the operator says it is done"));
    Ok(Ok(reports))
}

fn unreachable_joint(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut session = match session(harness, pics) {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = Vec::new();
    if let Err(outcome) = reachable_joint(harness, &mut session, pics, &mut evidence)? {
        return Ok(outcome);
    }
    if !pics.robotics.separate_drive {
        return Ok(Outcome::pass(
            "JOINT_UNREACHABLE clear in Active, SafeTorqueOff and Damping; the endpoint drives \
             its joint itself",
            evidence,
        ));
    }
    lost_drive(harness, &mut session, pics, evidence)
}

/// Takes the joint through `Active`, `SafeTorqueOff` and `Damping`, none
/// of which may set `JOINT_UNREACHABLE`.
fn reachable_joint(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Step {
    let mut reached = session.bring_to_active(harness, settle(pics))?;
    if reached {
        let deadline = harness.now() + 500 * MILLISECOND;
        session.states_until(harness, deadline)?;
        drive(
            harness,
            session,
            system::ARMED | system::HARD_STO_REQUEST,
            10,
        )?;
        reached = session.bring_to_active(harness, settle(pics))?;
    }
    if reached {
        session.send_commands(harness, false);
        let deadline = harness.now() + 10 * session.cycle() + 2 * defaults::DAMPING_DURATION;
        session.states_until(harness, deadline)?;
    }
    if let Some(report) = session.first_unreachable {
        evidence.push(note(
            report.time,
            format!("JOINT_UNREACHABLE set in {}", report.describe()),
        ));
        return Ok(Err(if !pics.robotics.separate_drive {
            Outcome::fail(
                "sets JOINT_UNREACHABLE, though the PICS says no separate device drives its \
                 joint (robotics.separate_drive)",
                evidence.clone(),
            )
        } else if reached {
            Outcome::fail(
                "sets JOINT_UNREACHABLE with the drive connected",
                evidence.clone(),
            )
        } else {
            Outcome::inconclusive(
                "sets JOINT_UNREACHABLE from the start: is the joint's drive connected and on?",
                evidence.clone(),
            )
        }));
    }
    if !reached {
        return Ok(Err(never_reached_after(
            SafetyState::Active,
            session,
            evidence,
        )));
    }
    evidence.push(note(
        harness.now(),
        "JOINT_UNREACHABLE clear in Active, SafeTorqueOff and Damping",
    ));
    Ok(Ok(()))
}

/// Has the operator take the joint's drive away and bring it back.
fn lost_drive(
    harness: &mut dyn Harness,
    session: &mut RoboticsSession,
    pics: &Pics,
    mut evidence: Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    // Armed, not Active: the joint has no torque while the operator is at it.
    if !session.bring_to(harness, SafetyState::Armed, settle(pics))? {
        return Ok(never_reached_after(SafetyState::Armed, session, &evidence));
    }
    let mut reports = match ask_about_drive(harness, session, false, &mut evidence)? {
        Ok(reports) => reports,
        Err(outcome) => return Ok(outcome),
    };
    let told = harness.now();
    if !reports.iter().any(StateReport::is_unreachable) {
        session.wait_for(harness, told + LOSS_NOTICED, &|report| {
            report.is_unreachable()
        })?;
        reports.extend(session.last_state);
    }
    let Some(lost) = reports.iter().position(StateReport::is_unreachable) else {
        let last = reports.last().map_or("no state".to_owned(), |report| {
            format!(
                "{}, fault_flags 0x{:04x}",
                report.describe(),
                report.fault_flags
            )
        });
        return Ok(Outcome::fail(
            format!(
                "did not set JOINT_UNREACHABLE within {} of the drive's loss (last: {last})",
                duration_text(LOSS_NOTICED)
            ),
            evidence,
        ));
    };
    if let Some(outcome) = loss_not_kept(&reports[lost..], "with the drive away", &evidence) {
        return Ok(outcome);
    }
    evidence.push(note(
        reports[lost].time,
        "JOINT_UNREACHABLE set, in SafeTorqueOff",
    ));

    session.command_flags = command::CLEAR_FAULT_REQUEST;
    let deadline = harness.now() + FLAG_KEPT;
    let reports = session.states_until(harness, deadline)?;
    session.command_flags = 0;
    let when = "on a CLEAR_FAULT_REQUEST with the drive still away";
    if let Some(outcome) = loss_not_kept(&reports, when, &evidence) {
        return Ok(outcome);
    }
    evidence.push(note(
        harness.now(),
        "keeps both on a CLEAR_FAULT_REQUEST with the drive away",
    ));

    let mut reports = match ask_about_drive(harness, session, true, &mut evidence)? {
        Ok(reports) => reports,
        Err(outcome) => return Ok(outcome),
    };
    let deadline = harness.now() + FLAG_KEPT;
    reports.extend(session.states_until(harness, deadline)?);
    let when = "before the fault was cleared";
    if let Some(outcome) = loss_not_kept(&reports, when, &evidence) {
        return Ok(outcome);
    }
    evidence.push(note(
        harness.now(),
        "keeps both with the drive back, until the fault is cleared",
    ));

    session.command_flags = command::CLEAR_FAULT_REQUEST;
    let deadline = harness.now() + CLEAR_TAKEN;
    let cleared = session.wait_for(harness, deadline, &|report| !report.is_unreachable())?;
    session.command_flags = 0;
    let Some(cleared) = cleared else {
        return Ok(Outcome::fail(
            format!(
                "still sets JOINT_UNREACHABLE after {} of CLEAR_FAULT_REQUEST with the drive back",
                duration_text(CLEAR_TAKEN)
            ),
            evidence,
        ));
    };
    evidence.push(note(
        cleared.time,
        format!("JOINT_UNREACHABLE clear, in {}", cleared.describe()),
    ));
    Ok(Outcome::pass(
        "sets JOINT_UNREACHABLE and reports SafeTorqueOff when the drive is lost, keeps both \
         until the drive is back and the fault is cleared, and sets the flag in no other state",
        evidence,
    ))
}

/// How long ROBO-28.1 watches a tool claim its address after its link
/// comes up.
const CLAIM_WATCH: Nanos = 6 * SECOND;

/// The stream ROBO-28.1 watches: an actuator's state stream, or else the
/// first sensor stream.
fn tool_stream(pics: &Pics) -> Option<u64> {
    if pics.has_role(Role::Actuator) {
        return pics.robotics.state_stream.id();
    }
    pics.robotics
        .sensor_streams
        .iter()
        .find_map(StaticStream::id)
}

/// The MAAP message a frame from the DUT carries, if it carries one.
fn maap_message(received: &Received) -> Option<maap::Message> {
    let (_, avtpdu) = robotics::avtpdu(&received.frame)?;
    maap::Message::decode(avtpdu)
}

/// What ROBO-28.1 sees next from the tool.
enum ToolFrame {
    Maap(maap::Message),
    Stream,
}

/// What ROBO-28.1 learned of the tool's claim.
#[derive(Default)]
struct Claim {
    /// The first MAAP message after link-up, and when.
    first: Option<(Nanos, maap::MessageType)>,
    /// The range the tester defended.
    defended: Option<maap::Message>,
    /// The range the tool announced.
    announced: Option<maap::Message>,
    /// Its probes after the tester defended.
    later_probes: u32,
    /// Its stream frames into the announced range.
    frames: u32,
}

impl Claim {
    /// Judges one MAAP message from the tool: the failure, if it is one.
    fn take_maap(&mut self, time: Nanos, message: &maap::Message) -> Option<String> {
        if message.message_type == maap::MessageType::Defend {
            return None;
        }
        let first = *self.first.get_or_insert((time, message.message_type));
        if first.1 == maap::MessageType::Announce {
            return Some(format!(
                "sent MAAP_ANNOUNCE for {} first after link-up, without a MAAP_PROBE: it reuses \
                 an address without acquiring it again",
                message.requested_start
            ));
        }
        let in_defended = self.defended.is_some_and(|defended| {
            defended.overlaps(message.requested_start, message.requested_count)
        });
        match message.message_type {
            maap::MessageType::Probe if in_defended => Some(format!(
                "probed {} again after the tester defended it",
                message.requested_start
            )),
            maap::MessageType::Probe => {
                if self.defended.is_some() {
                    self.later_probes += 1;
                }
                None
            }
            maap::MessageType::Announce if in_defended => Some(format!(
                "announced {}, which the tester defended",
                message.requested_start
            )),
            _ => {
                self.announced = Some(*message);
                None
            }
        }
    }

    /// Judges one stream frame to `destination`: the failure, if it is one.
    fn take_stream(&mut self, destination: MacAddress) -> Option<String> {
        if self
            .defended
            .is_some_and(|defended| defended.covers(destination))
        {
            return Some(format!(
                "sent its stream to {destination}, in the range the tester defended"
            ));
        }
        match self.announced {
            None if robotics::is_maap_dynamic(destination) => Some(format!(
                "sent its stream to the MAAP address {destination} before announcing it"
            )),
            None => Some(format!(
                "sent its stream to {destination} after link-up, an address it did not acquire \
                 with MAAP"
            )),
            Some(announced) if !announced.covers(destination) => Some(format!(
                "sent its stream to {destination}, outside the {} it announced",
                announced.requested_start
            )),
            Some(_) => {
                self.frames += 1;
                None
            }
        }
    }
}

fn maap_after_link_up(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = tool_stream(pics) else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no stream ID for the tool's stream ([robotics] state_stream or \
             sensor_streams)",
            Vec::new(),
        ));
    };
    let mut peer = GptpPeer::new(harness, 0);
    let ready_by = harness.now() + MAAP_ACQUIRE + SECOND;
    let mut streaming = false;
    peer.run_until(harness, ready_by, &mut |event| {
        if let PeerEvent::Other { received } = event
            && stream_of(received) == Some(stream_id)
        {
            streaming = true;
            return Control::Stop;
        }
        Control::Continue
    })?;
    if !streaming {
        return Ok(Outcome::inconclusive(
            format!(
                "saw no frame of stream {stream_id:016x} in {}, so the tool held no address to \
                 keep across a link cycle",
                duration_text(MAAP_ACQUIRE + SECOND)
            ),
            Vec::new(),
        ));
    }
    peer.cycle_link(harness, 100 * MILLISECOND)?;
    let up = harness.now();
    let end = up + CLAIM_WATCH;
    let tester = harness.mac(0);
    let mut evidence = vec![note(up, "the link came up")];
    let mut claim = Claim::default();
    loop {
        let mut next: Option<(Received, ToolFrame)> = None;
        peer.run_until(harness, end, &mut |event| {
            let PeerEvent::Other { received } = event else {
                return Control::Continue;
            };
            if received.frame.source == tester {
                return Control::Continue;
            }
            if let Some(message) = maap_message(received) {
                next = Some(((*received).clone(), ToolFrame::Maap(message)));
                return Control::Stop;
            }
            if stream_of(received) == Some(stream_id) {
                next = Some(((*received).clone(), ToolFrame::Stream));
                return Control::Stop;
            }
            Control::Continue
        })?;
        let Some((received, frame)) = next else {
            break;
        };
        let failure = match frame {
            ToolFrame::Maap(message) => {
                let failure = claim.take_maap(received.time, &message);
                if failure.is_none()
                    && message.message_type == maap::MessageType::Probe
                    && claim.defended.is_none()
                {
                    let defend = maap::Message {
                        message_type: maap::MessageType::Defend,
                        conflict_start: message.requested_start,
                        conflict_count: message.requested_count,
                        ..message
                    };
                    harness.send(0, &defend.frame(received.frame.source, tester))?;
                    claim.defended = Some(message);
                    evidence.push(note(
                        received.time,
                        format!(
                            "the tool probed {}; the tester defended it",
                            message.requested_start
                        ),
                    ));
                } else if message.message_type == maap::MessageType::Announce {
                    evidence.push(note(
                        received.time,
                        format!("the tool announced {}", message.requested_start),
                    ));
                }
                failure
            }
            ToolFrame::Stream => claim.take_stream(received.frame.destination),
        };
        if let Some(failure) = failure {
            evidence.push(note(received.time, failure.clone()));
            return Ok(Outcome::fail(failure, evidence));
        }
    }
    let Some(announced) = claim.announced else {
        let seen = if claim.first.is_some() {
            "probed, but announced no address"
        } else {
            "sent neither MAAP nor stream frames"
        };
        return Ok(Outcome::inconclusive(
            format!(
                "the tool {seen} in {} after link-up",
                duration_text(CLAIM_WATCH)
            ),
            evidence,
        ));
    };
    if claim.frames == 0 {
        return Ok(Outcome::inconclusive(
            format!(
                "the tool announced {} but sent no stream frame into it",
                announced.requested_start
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "probed first after link-up, gave way to the tester's MAAP_DEFEND with {} more \
             probes, announced {} and sent {} stream frames into it",
            claim.later_probes, announced.requested_start, claim.frames
        ),
        evidence,
    ))
}

/// How long CORE-42.1 watches the stream with the clock steady.
const STEADY_WATCH: Nanos = 500 * MILLISECOND;

/// The step CORE-42.1 gives the tester's Working Clock.
const CLOCK_STEP: Nanos = MILLISECOND;

/// How long CORE-42.1 waits for the DUT to take the step.
const STEP_WATCH: Nanos = 800 * MILLISECOND;

/// How near the lead it had before the step a frame's lead comes once the
/// DUT has taken the step.
const STEP_TAKEN: Nanos = 100 * MICROSECOND;

/// How long after its holdover begins a frame must leave to be judged as
/// sent in holdover.
const HOLDOVER_MARGIN: Nanos = 2 * MILLISECOND;

/// Runs `peer` until `deadline`, giving each frame of stream `stream_id`
/// with the Working Clock's time at its arrival, and keeping in
/// `last_sync` when the tester's last Working Clock Sync left.
fn clocked_frames(
    peer: &mut TimePeer,
    harness: &mut dyn Harness,
    stream_id: u64,
    deadline: Nanos,
    last_sync: &mut Option<Nanos>,
) -> Result<Vec<ClockedFrame>, HarnessError> {
    let mut frames = Vec::new();
    while harness.now() < deadline {
        let slice_end = (harness.now() + 50 * MILLISECOND).min(deadline);
        let mut slice = Vec::new();
        peer.run_until(harness, slice_end, &mut |event| {
            match event {
                TimeEvent::Other { received, .. } => {
                    if let Some((_, avtpdu)) = robotics::avtpdu(&received.frame)
                        && let Ok((header, _)) = ControlHeader::decode(avtpdu)
                        && header.stream_id == stream_id
                    {
                        slice.push(((*received).clone(), header));
                    }
                }
                TimeEvent::WorkingClock(WorkingClockEvent::Sync { time, .. }) => {
                    *last_sync = Some(*time);
                }
                _ => {}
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
    Ok(frames)
}

/// The outcome of a talker that leaves out the recommendation.
fn warn(summary: impl Into<String>, evidence: Vec<Evidence>) -> Outcome {
    Outcome::new(Verdict::Warn, summary, evidence)
}

fn uncertain_in_holdover(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = talker_stream(pics) else {
        return Ok(Outcome::inconclusive(
            "the PICS names no stream the DUT sends",
            Vec::new(),
        ));
    };
    let log_interval = pics.gptp.working_clock_log_sync_interval;
    let holdover_after =
        Nanos::from(pics.gptp.working_clock_sync_receipt_timeout) * sync_interval(log_interval);
    let loss_after = Nanos::from(pics.gptp.max_clock_holdover_ns);
    if loss_after <= holdover_after + 2 * HOLDOVER_MARGIN {
        return Ok(Outcome::inconclusive(
            format!(
                "max_clock_holdover_ns ({}) leaves no time in holdover after the Sync receipt \
                 timeout ({})",
                duration_text(loss_after),
                duration_text(holdover_after)
            ),
            Vec::new(),
        ));
    }
    let mut peer = TimePeer::working_clock_grandmaster(harness, 0, log_interval);
    peer.cycle_link(harness, 100 * MILLISECOND)?;
    let mut last_sync = None;
    let steady = harness.now() + settle(pics) + SECOND;
    peer.run_until(harness, steady, &mut |_| Control::Continue)?;
    let end = harness.now() + STEADY_WATCH;
    let baseline = clocked_frames(&mut peer, harness, stream_id, end, &mut last_sync)?;
    if baseline.len() < 5 {
        return Ok(Outcome::inconclusive(
            format!(
                "saw {} frames of stream {stream_id:016x} in {} with the Working Clock steady",
                baseline.len(),
                duration_text(STEADY_WATCH)
            ),
            Vec::new(),
        ));
    }
    if baseline
        .iter()
        .all(|frame| frame.header.format == ControlFormat::Ntscf)
    {
        return Ok(Outcome::pass(
            format!("stream {stream_id:016x} is NTSCF: it carries no timestamp, so no tu is due"),
            Vec::new(),
        ));
    }
    if let Some(frame) = baseline.iter().find(|frame| !frame.header.timestamp_valid) {
        return Ok(Outcome::inconclusive(
            "a frame has tv clear, so its timestamp cannot be judged",
            vec![note(frame.received.time, "tv clear")],
        ));
    }
    if let Some(frame) = baseline
        .iter()
        .find(|frame| frame.header.timestamp_uncertain)
    {
        return Ok(Outcome::inconclusive(
            "the DUT sets tu with its Working Clock locked and steady, so a change cannot be seen",
            vec![note(frame.received.time, "tu set while steady")],
        ));
    }
    let leads: Vec<Nanos> = baseline.iter().map(lead).collect();
    let low = leads.iter().copied().min().unwrap_or(0);
    let high = leads.iter().copied().max().unwrap_or(0);
    if high - low > STEP_TAKEN {
        return Ok(Outcome::inconclusive(
            format!(
                "the timestamps' lead over the Working Clock varies by {}, too much to see a \
                 {} step",
                duration_text(high - low),
                duration_text(CLOCK_STEP)
            ),
            Vec::new(),
        ));
    }
    let steady_lead = leads.iter().sum::<Nanos>() / leads.len() as Nanos;
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "{} frames with tu clear while steady, timestamps {} ahead",
            baseline.len(),
            duration_text(steady_lead)
        ),
    )];

    let Some(last) = last_sync else {
        return Ok(Outcome::inconclusive(
            "the tester sent no Working Clock Sync",
            evidence,
        ));
    };
    let hold_end = last + (holdover_after + loss_after) / 2;
    if let Some(clock) = peer.working_clock() {
        clock.faults.hold_syncs_until = Some(hold_end);
    }
    let held = clocked_frames(&mut peer, harness, stream_id, hold_end, &mut last_sync)?;
    let in_holdover: Vec<&ClockedFrame> = held
        .iter()
        .filter(|frame| frame.received.time >= last + holdover_after + HOLDOVER_MARGIN)
        .collect();
    if in_holdover.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "saw no frame from {} to {} after the last Sync, while the DUT holds over",
                duration_text(holdover_after + HOLDOVER_MARGIN),
                duration_text(hold_end - last)
            ),
            evidence,
        ));
    }
    if let Some(frame) = in_holdover
        .iter()
        .find(|frame| !frame.header.timestamp_uncertain)
    {
        let since = duration_text(frame.received.time - last);
        evidence.push(note(
            frame.received.time,
            format!("tu clear {since} after the last Sync"),
        ));
        return Ok(warn(
            format!("a frame {since} after the last Sync, with the DUT in holdover, has tu clear"),
            evidence,
        ));
    }
    evidence.push(note(
        hold_end,
        format!("{} frames in holdover, all with tu set", in_holdover.len()),
    ));

    let relocked = harness.now() + SECOND;
    peer.run_until(harness, relocked, &mut |_| Control::Continue)?;
    let stepped = harness.now();
    if let Some(clock) = peer.working_clock() {
        clock.step(stepped, CLOCK_STEP);
    }
    evidence.push(note(
        stepped,
        format!("the Working Clock stepped {}", duration_text(CLOCK_STEP)),
    ));
    let after = clocked_frames(
        &mut peer,
        harness,
        stream_id,
        stepped + STEP_WATCH,
        &mut last_sync,
    )?;
    let Some(taken) = after
        .iter()
        .find(|frame| (lead(frame) - steady_lead).abs() <= STEP_TAKEN)
    else {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT's timestamps did not take the step within {}",
                duration_text(STEP_WATCH)
            ),
            evidence,
        ));
    };
    let since = duration_text(taken.received.time - stepped);
    if !taken.header.timestamp_uncertain {
        evidence.push(note(taken.received.time, "tu clear"));
        return Ok(warn(
            format!(
                "the first frame after the DUT took the Working Clock's step, {since} after it, \
                 has tu clear"
            ),
            evidence,
        ));
    }
    evidence.push(note(
        taken.received.time,
        format!("took the step {since} after it, with tu set"),
    ));
    Ok(Outcome::pass(
        "tu clear while the Working Clock is steady, set in holdover and on taking a step of it",
        evidence,
    ))
}
