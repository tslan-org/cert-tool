//! The tester as a robot's controller and safety supervisor, for testing
//! an actuator: it sends `JointCommandArray` frames every control cycle
//! and `SafetyHeartbeat` frames every heartbeat period, on the streams
//! the actuator's PICS provisions, and reads the actuator's
//! `JointStateArray` frames as they arrive. A [`TimePeer`] answers the
//! actuator's `Pdelay_Req` meanwhile, and, for an actuator that runs the
//! Working Clock, is its Working Clock grandmaster.
//!
//! The tester sends its frames untagged; on a direct cable the actuator
//! takes them at its port's default priority. Its commands carry
//! execution times on the Working Clock: the tester's own, as its
//! grandmaster, or the tester's clock for an actuator that does not run
//! the Working Clock.
//!
//! Each frame can be spoiled in one way at a time, through
//! [`CommandFault`] and [`HeartbeatFault`], to see whether the actuator
//! rejects it.

use crate::domain1::{TimeEvent, TimePeer, WorkingClockEvent, WorkingClockPeer};
use crate::peer::{Control, RunEnd};
use crate::pics::Pics;
use crate::robotics::{
    self, ControlHeader, Direction, Framing, GPC_MSG_ID, Heartbeat, JointCommand, JointState,
    ROBOT_WIDE_GROUP, RoboticsFrame, RoboticsMessage, SafetyState, command, kind, system,
};
use crate::{Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received};

/// How long the link stays down when a session cycles it.
const LINK_DOWN: Nanos = 100 * MILLISECOND;

/// How long the tester waits between its heartbeats.
pub const HEARTBEAT_PERIOD: Nanos = 5 * MILLISECOND;

/// The transit time the tester's `SafetyHeartbeat` timestamps allow for.
const HEARTBEAT_TRANSIT: Nanos = 2 * MILLISECOND;

/// The `supervisor_epoch` the tester's heartbeats start with at time 0.
/// A later session starts one epoch further for each millisecond since,
/// as a supervisor that keeps its epoch across restarts does.
pub const FIRST_EPOCH: u32 = 100;

/// The `cycle_counter` the tester's commands start with at time 0. A
/// later session starts one further for each control cycle since, so
/// that its counter goes on from an earlier session's.
pub const FIRST_COUNTER: u32 = 1_000;

/// One way to spoil a `JointCommandArray`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFault {
    /// A CRC-32C that does not match.
    BadCrc,
    /// Another stream's ID, with that stream's right CRC-32C.
    OtherStream,
    /// An execution time 4 cycles in the past.
    Late,
    /// An execution time 20 cycles ahead, beyond `2 * T_cycle`.
    TooFarAhead,
    /// `tv` cleared.
    NoTimestamp,
    /// The `cycle_counter` of the last command again.
    RepeatedCounter,
    /// A `cycle_counter` 10 behind the last command's.
    BackwardCounter,
    /// A `cycle_counter` 5 ahead of the last command's, which a DUT
    /// accepts and reports with `SEQUENCE_SKIP`.
    CounterJump,
    /// A NaN position in the actuator's own slot.
    NanInOwnSlot,
    /// A NaN position in another slot, which the actuator ignores.
    NanInOtherSlot,
}

impl CommandFault {
    /// Whether a conformant actuator rejects a command spoiled this way.
    pub fn is_rejected(self) -> bool {
        !matches!(self, Self::CounterJump | Self::NanInOtherSlot)
    }

    /// What the spoiled command is, for evidence.
    pub fn describe(self) -> &'static str {
        match self {
            Self::BadCrc => "a CRC-32C that does not match",
            Self::OtherStream => "another stream's ID",
            Self::Late => "an execution time 4 cycles in the past",
            Self::TooFarAhead => "an execution time 20 cycles ahead",
            Self::NoTimestamp => "tv cleared",
            Self::RepeatedCounter => "the last cycle_counter again",
            Self::BackwardCounter => "a cycle_counter 10 behind",
            Self::CounterJump => "a cycle_counter 5 ahead",
            Self::NanInOwnSlot => "a NaN position in the actuator's slot",
            Self::NanInOtherSlot => "a NaN position in another slot",
        }
    }
}

/// One way to spoil a `SafetyHeartbeat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatFault {
    /// A CRC-32C that does not match.
    BadCrc,
    /// Another stream's ID, with that stream's right CRC-32C.
    OtherStream,
    /// The epoch before the one in use.
    OldEpoch,
    /// The `cycle_counter` of the last heartbeat again.
    RepeatedCounter,
}

impl HeartbeatFault {
    /// What the spoiled heartbeat is, for evidence.
    pub fn describe(self) -> &'static str {
        match self {
            Self::BadCrc => "a CRC-32C that does not match",
            Self::OtherStream => "another stream's ID",
            Self::OldEpoch => "the previous supervisor_epoch",
            Self::RepeatedCounter => "the last cycle_counter again",
        }
    }
}

/// The streams and settings of the robot the tester plays, from the
/// actuator's PICS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RobotSettings {
    pub cycle: Nanos,
    pub command_stream: u64,
    pub command_destination: MacAddress,
    pub heartbeat_stream: u64,
    pub heartbeat_destination: MacAddress,
    /// The actuator's state stream, if the PICS names it.
    pub state_stream: Option<u64>,
    pub group_id: u16,
    pub slot_index: u8,
    pub slot_count: u8,
    /// The actuator runs the Working Clock and follows it, so the tester
    /// is its grandmaster.
    pub working_clock: bool,
    /// The Working Clock's Sync interval as log2 of seconds, when the
    /// tester is its grandmaster.
    pub log_sync_interval: i8,
}

impl RobotSettings {
    /// The settings a PICS gives, or the item it lacks.
    pub fn from_pics(pics: &Pics) -> Result<Self, &'static str> {
        let robotics = &pics.robotics;
        let command_stream = robotics
            .command_stream
            .id()
            .ok_or("the PICS gives no command stream ID")?;
        let command_destination = robotics
            .command_stream
            .destination_mac()
            .ok_or("the PICS gives no command stream destination")?;
        let heartbeat_stream = robotics
            .heartbeat_stream
            .id()
            .ok_or("the PICS gives no heartbeat stream ID")?;
        let heartbeat_destination = robotics
            .heartbeat_stream
            .destination_mac()
            .ok_or("the PICS gives no heartbeat stream destination")?;
        Ok(Self {
            cycle: robotics.cycle_period(),
            command_stream,
            command_destination,
            heartbeat_stream,
            heartbeat_destination,
            state_stream: robotics.state_stream.id(),
            group_id: robotics.group_id,
            slot_index: robotics.slot_index,
            slot_count: robotics
                .slot_count
                .max(robotics.slot_index.saturating_add(1)),
            working_clock: pics.working_clock && !pics.gptp.working_clock_grandmaster,
            log_sync_interval: pics.gptp.working_clock_log_sync_interval,
        })
    }
}

/// An actuator's state, as one `JointStateArray` reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateReport {
    /// When the frame arrived.
    pub time: Nanos,
    /// Its safety state, if `status_flags` carries one of the six.
    pub state: Option<SafetyState>,
    pub status_flags: u16,
    pub fault_flags: u16,
    /// Whether any slot of the frame sets `JOINT_UNREACHABLE`.
    pub any_unreachable: bool,
    /// The state of the first slot that sets `JOINT_UNREACHABLE` outside
    /// `SafeTorqueOff`, as `status_flags` carries it.
    pub unreachable_not_off: Option<u16>,
}

impl StateReport {
    /// Whether its joint sets `JOINT_UNREACHABLE`.
    pub fn is_unreachable(&self) -> bool {
        self.fault_flags & robotics::fault::JOINT_UNREACHABLE != 0
    }

    /// Its state's name, or the code it carries.
    pub fn describe(&self) -> String {
        match self.state {
            Some(state) => state.name().to_owned(),
            None => format!(
                "safety_state {}",
                self.status_flags & robotics::status::SAFETY_STATE
            ),
        }
    }
}

/// Something the session saw, given to the test as it happens.
#[derive(Debug)]
pub enum SessionEvent<'a> {
    /// A `JointStateArray` from the actuator.
    State(StateReport),
    /// Any other frame from the DUT.
    Other(&'a Received),
}

/// The tester as controller and safety supervisor on one port.
pub struct RoboticsSession {
    port: PortIndex,
    mac: MacAddress,
    settings: RobotSettings,
    time: TimePeer,
    /// Whether the link was cycled to start the Working Clock afresh.
    started: bool,
    /// When the tester's last Working Clock Sync left.
    last_sync: Option<Nanos>,
    /// Whether commands are sent each cycle.
    pub sending_commands: bool,
    /// The `system_flags` of the commands.
    pub system_flags: u16,
    /// The `command_flags` of the actuator's slot.
    pub command_flags: u8,
    /// Whether heartbeats are sent each heartbeat period.
    pub sending_heartbeats: bool,
    /// The heartbeat body sent; its epoch is the one in use.
    pub heartbeat: Heartbeat,
    /// The spoiling of the commands sent while set.
    pub command_fault: Option<CommandFault>,
    /// The spoiling of the heartbeats sent while set.
    pub heartbeat_fault: Option<HeartbeatFault>,
    cycle_counter: u32,
    heartbeat_counter: u32,
    sequence: u8,
    heartbeat_sequence: u8,
    next_command: Nanos,
    next_heartbeat: Nanos,
    /// When the last heartbeat that was not spoiled left.
    pub last_good_heartbeat: Option<Nanos>,
    /// When the last command left, and whether it was spoiled.
    pub last_command: Option<(Nanos, bool)>,
    /// The last state the actuator reported.
    pub last_state: Option<StateReport>,
    /// The first report with `JOINT_UNREACHABLE` in any slot.
    pub first_unreachable: Option<StateReport>,
    /// Whether frames other than state frames are kept in `kept`.
    pub keep_other_frames: bool,
    /// Whether the actuator's state frames are kept in `kept` too.
    pub keep_state_frames: bool,
    /// The frames kept while `keep_other_frames` or `keep_state_frames`
    /// is set.
    pub kept: Vec<Received>,
    skipping: u32,
    commands_sent: u64,
}

/// Whether a slot sets `JOINT_UNREACHABLE`.
fn is_unreachable(slot: &JointState) -> bool {
    slot.fault_flags & robotics::fault::JOINT_UNREACHABLE != 0
}

/// Decodes a frame as the actuator's `JointStateArray`, the first slot
/// standing for its joint, without checking its CRC: the tester reads
/// the state, and leaves judging the frame to the tests of state frames.
pub fn state_report(received: &Received, state_stream: Option<u64>) -> Option<StateReport> {
    let frame = RoboticsFrame::decode(&received.frame).ok()?;
    if frame.message.header.message_kind != kind::JOINT_STATE_ARRAY {
        return None;
    }
    if state_stream.is_some_and(|stream| stream != frame.header.stream_id) {
        return None;
    }
    let (_, slots) = frame.message.state_slots()?;
    let slot: &JointState = slots.first()?;
    Some(StateReport {
        time: received.time,
        state: slot.safety_state(),
        status_flags: slot.status_flags,
        fault_flags: slot.fault_flags,
        any_unreachable: slots.iter().any(is_unreachable),
        unreachable_not_off: slots
            .iter()
            .find(|slot| {
                is_unreachable(slot) && slot.safety_state() != Some(SafetyState::SafeTorqueOff)
            })
            .map(|slot| slot.status_flags & robotics::status::SAFETY_STATE),
    })
}

impl RoboticsSession {
    /// A session on `port`, sending nothing until told to, its gPTP
    /// neighbor answering from now.
    pub fn new(harness: &dyn Harness, port: PortIndex, settings: RobotSettings) -> Self {
        let now = harness.now();
        Self {
            port,
            mac: harness.mac(port),
            settings,
            time: if settings.working_clock {
                TimePeer::working_clock_grandmaster(harness, port, settings.log_sync_interval)
            } else {
                TimePeer::new(harness, port)
            },
            started: false,
            last_sync: None,
            sending_commands: false,
            system_flags: 0,
            command_flags: 0,
            sending_heartbeats: false,
            heartbeat: Heartbeat {
                supervisor_epoch: FIRST_EPOCH.wrapping_add((now / MILLISECOND) as u32),
                active_group_mask: 0xffff,
                estop_reason: robotics::estop::NOMINAL,
            },
            command_fault: None,
            heartbeat_fault: None,
            cycle_counter: FIRST_COUNTER.wrapping_add((now / settings.cycle.max(1)) as u32),
            heartbeat_counter: 1,
            sequence: 0,
            heartbeat_sequence: 0,
            next_command: now,
            next_heartbeat: now,
            last_good_heartbeat: None,
            last_command: None,
            last_state: None,
            first_unreachable: None,
            keep_other_frames: false,
            keep_state_frames: false,
            kept: Vec::new(),
            skipping: 0,
            commands_sent: 0,
        }
    }

    /// The settings it plays.
    pub fn settings(&self) -> &RobotSettings {
        &self.settings
    }

    /// The control cycle.
    pub fn cycle(&self) -> Nanos {
        self.settings.cycle
    }

    /// Starts or stops the commands; they start at once.
    pub fn send_commands(&mut self, harness: &dyn Harness, on: bool) {
        if on && !self.sending_commands {
            self.next_command = harness.now();
        }
        self.sending_commands = on;
    }

    /// Starts or stops the heartbeats; they start at once.
    pub fn send_heartbeats(&mut self, harness: &dyn Harness, on: bool) {
        if on && !self.sending_heartbeats {
            self.next_heartbeat = harness.now();
        }
        self.sending_heartbeats = on;
    }

    /// Moves the heartbeats to a new epoch, as a restarted supervisor
    /// would, with a fresh counter.
    pub fn advance_epoch(&mut self) {
        self.heartbeat.supervisor_epoch = self.heartbeat.supervisor_epoch.wrapping_add(1);
        self.heartbeat_counter = 1;
    }

    /// Starts the commands' `cycle_counter` afresh at `counter`, as a
    /// restarted controller would.
    pub fn restart_counter(&mut self, counter: u32) {
        self.cycle_counter = counter;
    }

    /// For an actuator that runs the Working Clock, cycles the link once,
    /// so that the tester's Working Clock and the actuator's start afresh.
    pub fn start(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        if self.settings.working_clock && !self.started {
            self.time.cycle_link(harness, LINK_DOWN)?;
            self.next_command = self.next_command.max(harness.now());
            self.next_heartbeat = self.next_heartbeat.max(harness.now());
        }
        self.started = true;
        Ok(())
    }

    /// The Working Clock's time when the tester's clock reads `local`:
    /// the tester's grandmaster's, or the tester's clock itself when the
    /// actuator does not run the Working Clock.
    pub fn working_time(&self, local: Nanos) -> Nanos {
        self.time
            .working_clock
            .as_ref()
            .and_then(|clock| clock.time(local))
            .unwrap_or(local)
    }

    /// The tester's Working Clock grandmaster, if the actuator runs the
    /// Working Clock.
    pub fn working_clock(&mut self) -> Option<&mut WorkingClockPeer> {
        self.time.working_clock()
    }

    /// When the tester's last Working Clock Sync left.
    pub fn last_sync(&self) -> Option<Nanos> {
        self.last_sync
    }

    fn command_frame(&mut self, now: Nanos) -> (crate::Frame, bool) {
        let settings = self.settings;
        let fault = self.command_fault;
        let cycle = settings.cycle;
        let working_now = self.working_time(now);
        let execution = match fault {
            Some(CommandFault::Late) => working_now - 4 * cycle,
            Some(CommandFault::TooFarAhead) => working_now + 20 * cycle,
            _ => working_now + cycle,
        };
        let counter = match fault {
            Some(CommandFault::RepeatedCounter) => self.cycle_counter.wrapping_sub(1),
            Some(CommandFault::BackwardCounter) => self.cycle_counter.wrapping_sub(10),
            Some(CommandFault::CounterJump) => self.cycle_counter.wrapping_add(4),
            _ => self.cycle_counter,
        };
        // A spoiled command takes a counter of its own, so that an actuator
        // that wrongly accepts it is not then caught out by a repeat of its
        // counter; only the stale counters reuse old ones.
        let stale = matches!(
            fault,
            Some(CommandFault::RepeatedCounter | CommandFault::BackwardCounter)
        );
        if !stale {
            self.cycle_counter = counter.wrapping_add(1);
        }
        let mut slots = vec![
            JointCommand {
                kp: 20.0,
                kd: 0.5,
                command_mode: command::MODE_IMPEDANCE,
                max_torque_q12_4: 16 * 10,
                ..JointCommand::default()
            };
            usize::from(settings.slot_count)
        ];
        let own = usize::from(settings.slot_index);
        if let Some(slot) = slots.get_mut(own) {
            slot.command_flags = self.command_flags;
            if fault == Some(CommandFault::NanInOwnSlot) {
                slot.position_rad = f32::NAN;
            }
        }
        if fault == Some(CommandFault::NanInOtherSlot) {
            let other = (own + 1) % slots.len().max(1);
            if other != own
                && let Some(slot) = slots.get_mut(other)
            {
                slot.position_rad = f32::NAN;
            }
        }
        let stream_id = if fault == Some(CommandFault::OtherStream) {
            settings.command_stream ^ 0x00ff
        } else {
            settings.command_stream
        };
        let timestamp = (fault != Some(CommandFault::NoTimestamp)).then_some(execution as u32);
        let mut header = ControlHeader::tscf(stream_id, self.sequence, timestamp);
        if fault == Some(CommandFault::NoTimestamp) {
            header.avtp_timestamp = execution as u32;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let framing = Framing {
            header,
            gpc_msg_id: GPC_MSG_ID,
            data_id: robotics::data_id(stream_id, Direction::Command, settings.group_id),
        };
        let message = RoboticsMessage::commands(counter, self.system_flags, slots);
        let avtpdu = if fault == Some(CommandFault::BadCrc) {
            let right = robotics::frame_crc(
                framing.data_id,
                GPC_MSG_ID,
                header.protected_timestamp(),
                &message.encode(),
            );
            framing.avtpdu_with_crc(&message, right ^ 0x5a5a_0001)
        } else {
            framing.avtpdu(&message)
        };
        (
            robotics::avtp_frame(settings.command_destination, self.mac, None, avtpdu),
            fault.is_some(),
        )
    }

    fn heartbeat_frame(&mut self, now: Nanos) -> (crate::Frame, bool) {
        let settings = self.settings;
        let fault = self.heartbeat_fault;
        let mut body = self.heartbeat;
        let counter = match fault {
            Some(HeartbeatFault::RepeatedCounter) => self.heartbeat_counter.wrapping_sub(1),
            _ => self.heartbeat_counter,
        };
        if fault != Some(HeartbeatFault::RepeatedCounter) {
            self.heartbeat_counter = counter.wrapping_add(1);
        }
        if fault == Some(HeartbeatFault::OldEpoch) {
            body.supervisor_epoch = body.supervisor_epoch.wrapping_sub(1);
        }
        let stream_id = if fault == Some(HeartbeatFault::OtherStream) {
            settings.heartbeat_stream ^ 0x00ff
        } else {
            settings.heartbeat_stream
        };
        let sent_by = (self.working_time(now) + HEARTBEAT_TRANSIT) as u32;
        let header = ControlHeader::tscf(stream_id, self.heartbeat_sequence, Some(sent_by));
        self.heartbeat_sequence = self.heartbeat_sequence.wrapping_add(1);
        let framing = Framing {
            header,
            gpc_msg_id: GPC_MSG_ID,
            data_id: robotics::data_id(stream_id, Direction::Heartbeat, ROBOT_WIDE_GROUP),
        };
        let message = RoboticsMessage::heartbeat(counter, body);
        let avtpdu = if fault == Some(HeartbeatFault::BadCrc) {
            framing.avtpdu_with_crc(&message, 0x1234_5678)
        } else {
            framing.avtpdu(&message)
        };
        (
            robotics::avtp_frame(settings.heartbeat_destination, self.mac, None, avtpdu),
            fault.is_some(),
        )
    }

    /// Skips the next `count` commands, as if they were lost, keeping
    /// their counters and execution times unused.
    pub fn skip_commands(&mut self, count: u32) {
        self.skipping = count;
    }

    /// How many commands have left, spoiled ones included.
    pub fn commands_sent(&self) -> u64 {
        self.commands_sent
    }

    /// Runs the session until `deadline`, or until `observer` says stop:
    /// commands and heartbeats leave on time, the gPTP neighbor answers,
    /// and every frame from the DUT goes to `observer`.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&SessionEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            let now = harness.now();
            if self.sending_heartbeats && now >= self.next_heartbeat {
                let (frame, spoiled) = self.heartbeat_frame(now);
                let sent = harness.send(self.port, &frame)?;
                if !spoiled {
                    self.last_good_heartbeat = Some(sent);
                }
                self.next_heartbeat += HEARTBEAT_PERIOD;
                if self.next_heartbeat <= now {
                    self.next_heartbeat = now + HEARTBEAT_PERIOD;
                }
                continue;
            }
            if self.sending_commands && now >= self.next_command {
                self.command_due(harness, now)?;
                continue;
            }
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let mut wake = deadline;
            if self.sending_commands {
                wake = wake.min(self.next_command);
            }
            if self.sending_heartbeats {
                wake = wake.min(self.next_heartbeat);
            }
            let state_stream = self.settings.state_stream;
            let keep = self.keep_other_frames;
            let keep_states = self.keep_state_frames;
            let mut last_state = None;
            let mut first_unreachable = self.first_unreachable;
            let mut kept = Vec::new();
            let mut last_sync = None;
            let end = self.time.run_until(harness, wake, &mut |event| {
                let received = match event {
                    TimeEvent::Other { received, .. } => *received,
                    TimeEvent::WorkingClock(WorkingClockEvent::Sync { time, .. }) => {
                        last_sync = Some(*time);
                        return Control::Continue;
                    }
                    _ => return Control::Continue,
                };
                if let Some(report) = state_report(received, state_stream) {
                    if keep_states {
                        kept.push(received.clone());
                    }
                    last_state = Some(report);
                    if report.any_unreachable {
                        first_unreachable.get_or_insert(report);
                    }
                    observer(&SessionEvent::State(report))
                } else {
                    if keep {
                        kept.push((*received).clone());
                    }
                    observer(&SessionEvent::Other(received))
                }
            })?;
            self.kept.extend(kept);
            self.first_unreachable = first_unreachable;
            if last_sync.is_some() {
                self.last_sync = last_sync;
            }
            if last_state.is_some() {
                self.last_state = last_state;
            }
            if end == RunEnd::Stopped {
                return Ok(RunEnd::Stopped);
            }
        }
    }

    /// Sends the command that is due, or skips it.
    fn command_due(&mut self, harness: &mut dyn Harness, now: Nanos) -> Result<(), HarnessError> {
        if self.skipping > 0 {
            self.skipping -= 1;
            self.cycle_counter = self.cycle_counter.wrapping_add(1);
        } else {
            // The execution time is set from the time the command is
            // built, which is when it leaves.
            let (frame, spoiled) = self.command_frame(now);
            let sent = harness.send(self.port, &frame)?;
            self.last_command = Some((sent, spoiled));
            self.commands_sent += 1;
        }
        self.next_command += self.settings.cycle;
        if self.next_command <= now {
            self.next_command = now + self.settings.cycle;
        }
        Ok(())
    }

    /// Sends `count` commands spoiled by `fault`, then goes back to good
    /// ones, giving every state the actuator reported meanwhile and for
    /// `after` more.
    pub fn send_spoiled(
        &mut self,
        harness: &mut dyn Harness,
        fault: CommandFault,
        count: u64,
        after: Nanos,
    ) -> Result<Vec<StateReport>, HarnessError> {
        let mut reports = Vec::new();
        self.send_commands(harness, true);
        self.command_fault = Some(fault);
        let target = self.commands_sent + count;
        while self.commands_sent < target {
            let step = self.next_command.max(harness.now()) + 1;
            reports.extend(self.states_until(harness, step)?);
        }
        self.command_fault = None;
        let deadline = harness.now() + after;
        reports.extend(self.states_until(harness, deadline)?);
        Ok(reports)
    }

    /// Runs the session until `deadline`, giving back every state the
    /// actuator reported.
    pub fn states_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
    ) -> Result<Vec<StateReport>, HarnessError> {
        let mut reports = Vec::new();
        self.run_until(harness, deadline, &mut |event| {
            if let SessionEvent::State(report) = event {
                reports.push(*report);
            }
            Control::Continue
        })?;
        Ok(reports)
    }

    /// Runs the session until the actuator reports a state that
    /// `wanted` accepts, or `deadline` passes.
    pub fn wait_for(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        wanted: &dyn Fn(&StateReport) -> bool,
    ) -> Result<Option<StateReport>, HarnessError> {
        let mut found = None;
        self.run_until(harness, deadline, &mut |event| {
            if let SessionEvent::State(report) = event
                && wanted(report)
            {
                found = Some(*report);
                return Control::Stop;
            }
            Control::Continue
        })?;
        Ok(found)
    }

    /// Brings the actuator to `Active` from whatever state it is in, with
    /// valid commands and heartbeats. `true` once it reports `Active`
    /// twice running, `false` if not `within` that time.
    pub fn bring_to_active(
        &mut self,
        harness: &mut dyn Harness,
        within: Nanos,
    ) -> Result<bool, HarnessError> {
        self.bring_to(harness, SafetyState::Active, within)
    }

    /// Brings the actuator to `Armed` or `Active` from whatever state it
    /// is in, with valid commands and heartbeats: `ARMED` from `Init`,
    /// `ARMED` and `ACTIVE` from `Armed` or `CommandCoast` on the way to
    /// `Active`, `ARMED` alone from an energized state on the way to
    /// `Armed`, `HARD_STO_REQUEST` from `Damping`, and
    /// `CLEAR_FAULT_REQUEST` from `SafeTorqueOff`. `true` once it reports
    /// `target` twice running, `false` if not `within` that time.
    pub fn bring_to(
        &mut self,
        harness: &mut dyn Harness,
        target: SafetyState,
        within: Nanos,
    ) -> Result<bool, HarnessError> {
        self.start(harness)?;
        let deadline = harness.now() + within;
        self.command_fault = None;
        self.heartbeat_fault = None;
        self.skipping = 0;
        self.heartbeat.active_group_mask = 0xffff;
        self.heartbeat.estop_reason = robotics::estop::NOMINAL;
        self.send_heartbeats(harness, true);
        self.send_commands(harness, true);
        if self.last_state.is_none() {
            self.system_flags = system::ARMED;
            self.command_flags = 0;
        }
        let energize = target == SafetyState::Active;
        let mut reports_in_target = 0;
        while reports_in_target < 2 {
            let Some(report) = self.wait_for(harness, deadline, &|_| true)? else {
                return Ok(false);
            };
            if report.state == Some(target) {
                reports_in_target += 1;
            } else {
                reports_in_target = 0;
            }
            let (system_flags, command_flags) = match report.state {
                Some(SafetyState::Armed) if energize => (system::ARMED | system::ACTIVE, 0),
                Some(SafetyState::Active | SafetyState::CommandCoast) if energize => {
                    (system::ARMED | system::ACTIVE, 0)
                }
                Some(SafetyState::Damping) => (system::ARMED | system::HARD_STO_REQUEST, 0),
                Some(SafetyState::SafeTorqueOff) => (system::ARMED, command::CLEAR_FAULT_REQUEST),
                _ => (system::ARMED, 0),
            };
            self.system_flags = system_flags;
            self.command_flags = command_flags;
        }
        Ok(true)
    }
}
