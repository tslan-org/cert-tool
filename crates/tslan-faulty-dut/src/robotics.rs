//! The DUT's Robotics Profile roles: a motion controller that sends
//! `JointCommandArray` frames, a safety supervisor that sends
//! `SafetyHeartbeat` frames, and an actuator that runs the safety state
//! machine of §5.4 on the commands and heartbeats it receives and reports
//! it in `JointStateArray` frames.
//!
//! Every stream is static: it starts at power-on, to the address the
//! PICS provisions (§6.1). The controller is the Working Clock
//! grandmaster and runs on the DUT's own clock. The actuator takes the
//! simulated time for its Working Clock, as if locked to the tester's.
//!
//! The module also holds the ATDECC descriptors of the robotics and TSCF
//! samples, answers REBOOT for them, and tells the registered controllers
//! of each change of the safety state.

use ::atdecc::{AemCommandType, DescriptorType, StreamFormat};
use tslan_cert_engine::domain1_status::{StatusFlags, WorkingClockStatus};
use tslan_cert_engine::gptp_pics::GptpPics;
use tslan_cert_engine::pics::{Pics, Restart, RoboticsPics, Role, StaticStream};
use tslan_cert_engine::robotics::{
    self, ControlFormat, ControlHeader, Direction, Framing, GPC_MSG_ID, Heartbeat, JointCommand,
    JointState, ROBOT_WIDE_GROUP, RoboticsFrame, RoboticsMessage, SafetyState, Tag, command,
    defaults, estop, fault as fault_flag, kind, maap, status, system,
};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND, Verdict};

use crate::claim;
use crate::entity::EntityModel;
use crate::{Fault, FaultKind, FaultyDut};

/// A Robotics Profile requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoboticsFault {
    /// Sends commands with `gpc_msg_id` 8C:1F:64:36:C0:09.
    WrongGpcMsgId,
    /// Sends commands on a timer 2000 ppm slower than the clock their
    /// `t_exec` counts.
    CommandsNotPaced,
    /// Counts `t_exec` on its own oscillator, not on the Working Clock.
    TExecOffWorkingClock,
    /// Leaves `avtp_timestamp` out of the commands' CRC-32C.
    CrcWithoutTimestamp,
    /// Sends heartbeats at 50 Hz.
    SlowHeartbeat,
    /// Sends heartbeats at priority 0.
    HeartbeatPriorityZero,
    /// Derives the heartbeats' `data_id` from the actuators' group, not
    /// 0xFFFF.
    HeartbeatGroupDataId,
    /// Starts every boot with the same `supervisor_epoch`.
    EpochNotPersisted,
    /// Sends its core command stream to a MAAP address.
    MaapCoreStream,
    /// Accepts commands whose CRC-32C does not match.
    AcceptsBadCommandCrc,
    /// Accepts commands whatever their `t_exec`.
    IgnoresCommandDeadline,
    /// Accepts repeated and backward `cycle_counter` values.
    AcceptsStaleCounter,
    /// Accepts commands with a NaN in its slot.
    AcceptsNanCommand,
    /// Stays energized when the heartbeats stop.
    IgnoresHeartbeatLoss,
    /// Accepts heartbeats whose CRC-32C does not match.
    AcceptsBadHeartbeatCrc,
    /// Stays energized when its group's bit is cleared.
    IgnoresGroupBit,
    /// Stays energized when the supervisor's epoch advances.
    IgnoresEpochChange,
    /// Enters `Damping` on the first missed command cycle.
    NoCommandCoast,
    /// Never leaves `Damping`.
    DampingForever,
    /// Enters `Damping`, not `SafeTorqueOff`, on `HARD_STO_REQUEST`.
    HardStoViaDamping,
    /// Sets the state frames' `avtp_timestamp` 1 µs before the
    /// observation.
    StateTimestampInPast,
    /// Derives the state frames' `data_id` with the command direction.
    StateCrcWrongDataId,
    /// Accepts registrations for unsolicited notifications but sends
    /// none.
    NoUnsolicitedNotifications,
    /// Has no MEMORY_OBJECT descriptor.
    NoMemoryObject,
    /// Never sets `CLOCK_HOLDOVER` while its Working Clock holds over.
    NoClockHoldoverFlag,
    /// Sets `CLOCK_LOST` but stays in its state when its Working Clock is
    /// lost.
    IgnoresClockLoss,
    /// A motion controller that runs no Working Clock at all.
    ControllerNoWorkingClock,
    /// Sends heartbeats with `tv` clear and `avtp_timestamp` 0, though
    /// its entity model describes the stream.
    HeartbeatTvClear,
    /// Sets a reserved bit of each slot's `command_flags`.
    CommandReservedFlagsSet,
    /// Sends its state stream as NTSCF, though its entity model describes
    /// the stream.
    StateStreamNtscf,
    /// Sets a reserved bit of each slot's `status_flags`.
    StateReservedBitsSet,
    /// Leaves `tu` clear while its Working Clock holds over.
    NoTuInHoldover,
    /// A hot-swappable tool that announces the MAAP address it held
    /// before its link went down, and streams to it at once, without
    /// probing first.
    MaapReusesPersistedAddress,
    /// Sets `JOINT_UNREACHABLE` in every `SafeTorqueOff`, though it drives
    /// its joint itself.
    FlagsUnreachableInSto,
    /// A zonal endpoint that reports `SafeTorqueOff` but no
    /// `JOINT_UNREACHABLE` when it loses the joint's drive.
    LostDriveNotFlagged,
    /// A zonal endpoint that sets `JOINT_UNREACHABLE` but keeps the joint
    /// in its state when it loses the drive.
    LostDriveStaysArmed,
    /// A zonal endpoint that takes a fault clear while the drive is still
    /// away.
    ClearsLostDrive,
    /// A zonal endpoint that recovers as soon as the drive is back, without
    /// a fault clear.
    RecoversWithoutClear,
}

impl RoboticsFault {
    pub const ALL: &[Self] = &[
        Self::WrongGpcMsgId,
        Self::CommandsNotPaced,
        Self::TExecOffWorkingClock,
        Self::CrcWithoutTimestamp,
        Self::SlowHeartbeat,
        Self::HeartbeatPriorityZero,
        Self::HeartbeatGroupDataId,
        Self::EpochNotPersisted,
        Self::MaapCoreStream,
        Self::AcceptsBadCommandCrc,
        Self::IgnoresCommandDeadline,
        Self::AcceptsStaleCounter,
        Self::AcceptsNanCommand,
        Self::IgnoresHeartbeatLoss,
        Self::AcceptsBadHeartbeatCrc,
        Self::IgnoresGroupBit,
        Self::IgnoresEpochChange,
        Self::NoCommandCoast,
        Self::DampingForever,
        Self::HardStoViaDamping,
        Self::StateTimestampInPast,
        Self::StateCrcWrongDataId,
        Self::NoUnsolicitedNotifications,
        Self::NoMemoryObject,
        Self::NoClockHoldoverFlag,
        Self::IgnoresClockLoss,
        Self::ControllerNoWorkingClock,
        Self::HeartbeatTvClear,
        Self::CommandReservedFlagsSet,
        Self::StateStreamNtscf,
        Self::StateReservedBitsSet,
        Self::NoTuInHoldover,
        Self::MaapReusesPersistedAddress,
        Self::FlagsUnreachableInSto,
        Self::LostDriveNotFlagged,
        Self::LostDriveStaysArmed,
        Self::ClearsLostDrive,
        Self::RecoversWithoutClear,
    ];

    /// Whether the fault is the controller's or the supervisor's, so it
    /// is tried on the controller sample.
    fn on_controller(self) -> bool {
        matches!(
            self,
            Self::WrongGpcMsgId
                | Self::CommandsNotPaced
                | Self::TExecOffWorkingClock
                | Self::CrcWithoutTimestamp
                | Self::SlowHeartbeat
                | Self::HeartbeatPriorityZero
                | Self::HeartbeatGroupDataId
                | Self::EpochNotPersisted
                | Self::MaapCoreStream
                | Self::HeartbeatTvClear
                | Self::CommandReservedFlagsSet
        )
    }
}

impl FaultKind for RoboticsFault {
    fn name(&self) -> &'static str {
        match self {
            Self::WrongGpcMsgId => "wrong-gpc-msg-id",
            Self::CommandsNotPaced => "commands-not-paced",
            Self::TExecOffWorkingClock => "t-exec-off-working-clock",
            Self::CrcWithoutTimestamp => "crc-without-timestamp",
            Self::SlowHeartbeat => "slow-heartbeat",
            Self::HeartbeatPriorityZero => "heartbeat-priority-zero",
            Self::HeartbeatGroupDataId => "heartbeat-group-data-id",
            Self::EpochNotPersisted => "epoch-not-persisted",
            Self::MaapCoreStream => "maap-core-stream",
            Self::AcceptsBadCommandCrc => "accepts-bad-command-crc",
            Self::IgnoresCommandDeadline => "ignores-command-deadline",
            Self::AcceptsStaleCounter => "accepts-stale-counter",
            Self::AcceptsNanCommand => "accepts-nan-command",
            Self::IgnoresHeartbeatLoss => "ignores-heartbeat-loss",
            Self::AcceptsBadHeartbeatCrc => "accepts-bad-heartbeat-crc",
            Self::IgnoresGroupBit => "ignores-group-bit",
            Self::IgnoresEpochChange => "ignores-epoch-change",
            Self::NoCommandCoast => "no-command-coast",
            Self::DampingForever => "damping-forever",
            Self::HardStoViaDamping => "hard-sto-via-damping",
            Self::StateTimestampInPast => "state-timestamp-in-past",
            Self::StateCrcWrongDataId => "state-crc-wrong-data-id",
            Self::NoUnsolicitedNotifications => "no-unsolicited-notifications",
            Self::NoMemoryObject => "no-memory-object",
            Self::NoClockHoldoverFlag => "no-clock-holdover-flag",
            Self::IgnoresClockLoss => "ignores-clock-loss",
            Self::ControllerNoWorkingClock => "controller-no-working-clock",
            Self::HeartbeatTvClear => "heartbeat-tv-clear",
            Self::CommandReservedFlagsSet => "command-reserved-flags-set",
            Self::StateStreamNtscf => "state-stream-ntscf",
            Self::StateReservedBitsSet => "state-reserved-bits-set",
            Self::NoTuInHoldover => "no-tu-in-holdover",
            Self::MaapReusesPersistedAddress => "maap-reuses-persisted-address",
            Self::FlagsUnreachableInSto => "flags-unreachable-in-sto",
            Self::LostDriveNotFlagged => "lost-drive-not-flagged",
            Self::LostDriveStaysArmed => "lost-drive-stays-armed",
            Self::ClearsLostDrive => "clears-lost-drive",
            Self::RecoversWithoutClear => "recovers-without-clear",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::WrongGpcMsgId | Self::CommandsNotPaced | Self::TExecOffWorkingClock => "ROBO-09",
            Self::CrcWithoutTimestamp => "ROBO-10",
            Self::SlowHeartbeat
            | Self::HeartbeatPriorityZero
            | Self::HeartbeatGroupDataId
            | Self::EpochNotPersisted => "ROBO-11",
            Self::MaapCoreStream => "ROBO-12",
            Self::AcceptsBadCommandCrc
            | Self::IgnoresCommandDeadline
            | Self::AcceptsStaleCounter
            | Self::AcceptsNanCommand => "ROBO-14",
            Self::IgnoresHeartbeatLoss
            | Self::AcceptsBadHeartbeatCrc
            | Self::IgnoresGroupBit
            | Self::IgnoresEpochChange => "ROBO-15",
            Self::NoCommandCoast | Self::DampingForever | Self::HardStoViaDamping => "ROBO-16",
            Self::StateTimestampInPast => "ROBO-17",
            Self::NoUnsolicitedNotifications | Self::NoMemoryObject => "ROBO-18",
            Self::NoClockHoldoverFlag | Self::IgnoresClockLoss => "ROBO-13",
            Self::ControllerNoWorkingClock => "ROBO-21",
            Self::HeartbeatTvClear => "ROBO-22",
            Self::CommandReservedFlagsSet => "ROBO-23",
            Self::StateCrcWrongDataId | Self::StateStreamNtscf => "ROBO-24",
            Self::StateReservedBitsSet => "ROBO-25",
            Self::NoTuInHoldover => "CORE-42",
            Self::MaapReusesPersistedAddress => "ROBO-28",
            Self::FlagsUnreachableInSto
            | Self::LostDriveNotFlagged
            | Self::LostDriveStaysArmed
            | Self::ClearsLostDrive
            | Self::RecoversWithoutClear => "ROBO-29",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::WrongGpcMsgId => "sends commands with gpc_msg_id 8C:1F:64:36:C0:09",
            Self::CommandsNotPaced => {
                "sends commands on a timer 2000 ppm slower than the clock of their t_exec"
            }
            Self::TExecOffWorkingClock => {
                "counts t_exec on its own oscillator, not on the Working Clock"
            }
            Self::CrcWithoutTimestamp => "leaves avtp_timestamp out of the commands' CRC-32C",
            Self::SlowHeartbeat => "sends SafetyHeartbeat frames at 50 Hz",
            Self::HeartbeatPriorityZero => "sends SafetyHeartbeat frames at priority 0",
            Self::HeartbeatGroupDataId => {
                "derives the heartbeat data_id from the actuators' group, not 0xFFFF"
            }
            Self::EpochNotPersisted => "starts every boot with the same supervisor_epoch",
            Self::MaapCoreStream => "sends its core command stream to a MAAP address",
            Self::AcceptsBadCommandCrc => "accepts commands whose CRC-32C does not match",
            Self::IgnoresCommandDeadline => "accepts commands whatever their t_exec",
            Self::AcceptsStaleCounter => "accepts repeated and backward cycle_counter values",
            Self::AcceptsNanCommand => "accepts commands with a NaN in its slot",
            Self::IgnoresHeartbeatLoss => "stays energized when the heartbeats stop",
            Self::AcceptsBadHeartbeatCrc => "accepts heartbeats whose CRC-32C does not match",
            Self::IgnoresGroupBit => "stays energized when its group's bit is cleared",
            Self::IgnoresEpochChange => "stays energized when the supervisor_epoch advances",
            Self::NoCommandCoast => "enters Damping on the first missed command cycle",
            Self::DampingForever => "never leaves Damping",
            Self::HardStoViaDamping => "enters Damping, not SafeTorqueOff, on HARD_STO_REQUEST",
            Self::StateTimestampInPast => {
                "sets the state frames' avtp_timestamp before the observation"
            }
            Self::StateCrcWrongDataId => "derives the state frames' data_id as a command's",
            Self::NoUnsolicitedNotifications => {
                "accepts registrations for unsolicited notifications but sends none"
            }
            Self::NoMemoryObject => "has no MEMORY_OBJECT descriptor",
            Self::NoClockHoldoverFlag => {
                "never sets CLOCK_HOLDOVER while its Working Clock holds over"
            }
            Self::IgnoresClockLoss => {
                "sets CLOCK_LOST but stays energized when its Working Clock is lost"
            }
            Self::ControllerNoWorkingClock => "a motion controller that runs no Working Clock",
            Self::HeartbeatTvClear => {
                "sends heartbeats with tv clear, though its entity model describes them"
            }
            Self::CommandReservedFlagsSet => "sets a reserved bit of each slot's command_flags",
            Self::StateStreamNtscf => {
                "sends its state stream as NTSCF, though its entity model describes it"
            }
            Self::StateReservedBitsSet => "sets a reserved bit of each slot's status_flags",
            Self::NoTuInHoldover => "leaves tu clear while its Working Clock holds over",
            Self::MaapReusesPersistedAddress => {
                "a tool that announces its old MAAP address on link-up without probing"
            }
            Self::FlagsUnreachableInSto => {
                "sets JOINT_UNREACHABLE in every SafeTorqueOff, though it drives its joint itself"
            }
            Self::LostDriveNotFlagged => {
                "reports SafeTorqueOff but no JOINT_UNREACHABLE when it loses the joint's drive"
            }
            Self::LostDriveStaysArmed => {
                "sets JOINT_UNREACHABLE but leaves the joint Armed when it loses the drive"
            }
            Self::ClearsLostDrive => "takes a fault clear while the joint's drive is still away",
            Self::RecoversWithoutClear => {
                "recovers as soon as the joint's drive is back, without a fault clear"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::ControllerNoWorkingClock => controller_without_working_clock_pics(),
            Self::MaapReusesPersistedAddress => tool_pics(),
            Self::LostDriveNotFlagged
            | Self::LostDriveStaysArmed
            | Self::ClearsLostDrive
            | Self::RecoversWithoutClear => zonal_endpoint_pics(),
            _ if self.on_controller() => controller_pics(),
            _ => actuator_pics(),
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::NoTuInHoldover => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }
}

/// The module's own fault, if the fault is one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<RoboticsFault> {
    match fault {
        Some(Fault::Robotics(fault)) => Some(fault),
        _ => None,
    }
}

/// A profile claim.
/// The streams and settings of the samples' robot: a 250 Hz cycle, an
/// actuator in slot 1 of 3, in group 2.
pub(crate) fn robot_settings() -> RoboticsPics {
    RoboticsPics {
        cycle_period_us: 4_000,
        command_stream: StaticStream::new(
            0x0200_5e10_0001_0001,
            MacAddress([0x03, 0x00, 0x5e, 0x52, 0x00, 0x01]),
            0,
        ),
        state_stream: StaticStream::new(
            0x0200_5e10_0001_0002,
            MacAddress([0x03, 0x00, 0x5e, 0x52, 0x00, 0x02]),
            0,
        ),
        heartbeat_stream: StaticStream::new(
            0x0200_5e10_0001_0003,
            MacAddress([0x03, 0x00, 0x5e, 0x52, 0x00, 0x03]),
            1,
        ),
        group_id: 2,
        slot_index: 1,
        slot_count: 3,
        heartbeat_period_us: 5_000,
        sensor_streams: Vec::new(),
        tier: 1,
        setpoint_streams: Vec::new(),
        event_streams: Vec::new(),
        hot_swappable: false,
        separate_drive: false,
    }
}

/// The streams and settings of the samples' robot, each stream described
/// by its entity model: the controller's STREAM_OUTPUTs 0 and 1, the
/// actuator's STREAM_INPUTs 0 and 1 and STREAM_OUTPUT 0.
pub(crate) fn described_robot_settings() -> RoboticsPics {
    let mut settings = robot_settings();
    for stream in [
        &mut settings.command_stream,
        &mut settings.state_stream,
        &mut settings.heartbeat_stream,
    ] {
        stream.described = true;
    }
    settings
}

/// The gPTP items of a DUT that is the Working Clock grandmaster.
pub(crate) fn grandmaster_gptp() -> GptpPics {
    GptpPics {
        working_clock_grandmaster: true,
        ..GptpPics::default()
    }
}

/// A robot's motion controller and safety supervisor, which is the
/// Working Clock grandmaster.
pub(crate) fn controller_pics() -> Pics {
    Pics {
        profiles: vec![claim("avb_core"), claim("robotics")],
        roles: [Role::MotionController, Role::SafetySupervisor].into(),
        restart: Restart::AtdeccReboot,
        robotics: described_robot_settings(),
        working_clock: true,
        gptp: grandmaster_gptp(),
        ..Pics::default()
    }
}

/// A smart actuator.
pub(crate) fn actuator_pics() -> Pics {
    Pics {
        profiles: vec![claim("avb_core"), claim("robotics")],
        roles: [Role::Actuator].into(),
        robotics: described_robot_settings(),
        working_clock: true,
        ..Pics::default()
    }
}

/// The controller sample, without the Working Clock: what the
/// controller-no-working-clock fault is tried on.
fn controller_without_working_clock_pics() -> Pics {
    Pics {
        working_clock: false,
        gptp: GptpPics::default(),
        ..controller_pics()
    }
}

/// A hot-swappable gripper: an actuator that takes its state stream's
/// address with MAAP each time its link comes up.
pub(crate) fn tool_pics() -> Pics {
    let mut pics = actuator_pics();
    pics.robotics.hot_swappable = true;
    pics.robotics.state_stream.destination = String::new();
    pics.device.name = "simulated hot-swappable gripper".to_owned();
    pics
}

/// A zonal endpoint, whose joint a separate drive on a local bus moves.
pub(crate) fn zonal_endpoint_pics() -> Pics {
    let mut pics = actuator_pics();
    pics.robotics.separate_drive = true;
    pics.device.name = "simulated zonal endpoint".to_owned();
    pics
}

pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![
        controller_pics(),
        actuator_pics(),
        tool_pics(),
        zonal_endpoint_pics(),
    ]
}

/// The time the state frames' `avtp_timestamp` adds to the observation:
/// the stream's maximum transit time.
const STATE_TRANSIT: Nanos = 2 * MILLISECOND;

/// The `supervisor_epoch` of the first boot.
const FIRST_EPOCH: u32 = 41;

/// How long the simulated operator takes to disconnect or connect the
/// drive.
const OPERATOR_ACTS: Nanos = SECOND;

/// How long a REBOOT keeps the robotics roles quiet.
const REBOOT_TIME: Nanos = 300 * MILLISECOND;

/// The most by which a command's `t_exec` may lie in the past: the
/// relaxed `max_lateness_ns` (§5.3).
const MAX_LATENESS: Nanos = 50 * MICROSECOND;

/// How long the state frames keep `tu` set after the Working Clock locks
/// again.
const UNCERTAIN_AFTER_LOCK: Nanos = 250 * MILLISECOND;

/// The least change of the robot time against the simulated time that
/// counts as a jump of the Working Clock.
const TIME_JUMP: Nanos = 100 * MICROSECOND;

/// A reserved bit of `command_flags`, which the
/// command-reserved-flags-set fault sets.
const RESERVED_COMMAND_FLAG: u8 = 0x80;

/// A reserved bit of `status_flags`, which the state-reserved-bits-set
/// fault sets.
const RESERVED_STATUS_FLAG: u16 = 0x0100;

/// A time on a 32-bit nanosecond clock, as `avtp_timestamp` carries it.
fn low32(time: Nanos) -> u32 {
    time.rem_euclid(1 << 32) as u32
}

/// The streams and settings the DUT runs with, from its PICS.
#[derive(Debug, Clone, Copy)]
struct Streams {
    cycle: Nanos,
    command: (u64, MacAddress),
    state: (u64, MacAddress),
    heartbeat: (u64, MacAddress),
    group_id: u16,
    slot_index: usize,
    slot_count: usize,
}

impl Streams {
    fn from_pics(settings: &RoboticsPics) -> Self {
        let defaults = robot_settings();
        let stream = |configured: &StaticStream, default: &StaticStream| {
            let id = configured.id().or(default.id()).unwrap_or(0);
            let destination = configured
                .destination_mac()
                .or(default.destination_mac())
                .unwrap_or(MacAddress([0x03, 0, 0x5e, 0x52, 0, 0]));
            (id, destination)
        };
        Self {
            cycle: settings.cycle_period(),
            command: stream(&settings.command_stream, &defaults.command_stream),
            state: stream(&settings.state_stream, &defaults.state_stream),
            heartbeat: stream(&settings.heartbeat_stream, &defaults.heartbeat_stream),
            group_id: settings.group_id,
            slot_index: usize::from(settings.slot_index),
            slot_count: usize::from(settings.slot_count.max(settings.slot_index + 1)),
        }
    }
}

/// The motion controller's command stream.
#[derive(Debug, Clone)]
struct Controller {
    /// Its Working Clock time, on the DUT's own clock, at the first
    /// command of this boot.
    base_local: Nanos,
    /// The simulated time of the first command, for the unpaced timer.
    base_sim: Nanos,
    index: i64,
    next: Nanos,
    first_counter: u32,
}

/// The safety supervisor's heartbeat stream.
#[derive(Debug, Clone)]
struct Supervisor {
    epoch: u32,
    counter: u32,
    next: Nanos,
}

/// What the actuator knows of the heartbeats.
#[derive(Debug, Clone, Default)]
struct HeartbeatTrack {
    /// The epoch and counter of the last accepted heartbeat, none since
    /// `Init`.
    baseline: Option<(u32, u32)>,
    last_valid: Option<Nanos>,
    mask: u16,
    estop_reason: u16,
}

/// The actuator's safety state machine and state stream.
#[derive(Debug, Clone)]
struct Actuator {
    state: SafetyState,
    entered: Nanos,
    last_counter: Option<u32>,
    last_command: Option<Nanos>,
    heartbeat: HeartbeatTrack,
    /// Fault flags raised since the last state frame.
    events: u16,
    next_state: Nanos,
    state_counter: u32,
    sequence: u8,
    /// Whether its Working Clock was locked at the last state frame.
    locked: bool,
    /// When its Working Clock last locked, or its time last jumped.
    settled_since: Option<Nanos>,
    /// The offset of its robot time from the simulated time at the last
    /// state frame, to see the Working Clock jump.
    last_offset: Option<Nanos>,
    /// Whether it lost the joint's drive and the fault is not cleared.
    unreachable: bool,
}

/// The separate drive of a zonal endpoint's joint.
#[derive(Debug, Clone, Copy)]
struct SeparateDrive {
    connected: bool,
    /// It went away, and the endpoint has yet to notice.
    lost: bool,
    /// What the operator was asked to do, and when it is done.
    asked: Option<(Nanos, bool)>,
}

/// Where a MAAP claim stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimState {
    /// Probing its block, with `left` probes still to send.
    Probing { left: u32, next: Nanos },
    /// Holding its block, announcing it again at `next`.
    Holding { next: Nanos },
}

/// A hot-swappable tool's claim on its state stream's address with MAAP
/// (IEEE 1722-2016, Annex B).
struct MaapTool {
    /// The first address it tries, as an offset into the pool, from its
    /// own MAC address.
    seed: u64,
    /// How many blocks it gave up, which moves the next one it tries.
    moves: u64,
    /// The address it claims or holds.
    block: MacAddress,
    state: Option<ClaimState>,
    /// The address it holds, once acquired, while its link stays up.
    address: Option<MacAddress>,
    /// The address it held before its link last went down.
    persisted: Option<MacAddress>,
    /// When it starts claiming again: at power-on and on link-up.
    restart_at: Option<Nanos>,
    /// A pseudo-random state for the probe interval's variation.
    random: u64,
    outgoing: Vec<(MacAddress, maap::Message)>,
}

impl MaapTool {
    fn new(mac: MacAddress) -> Self {
        let [_, _, _, d, e, f] = mac.0;
        let seed = u64::from_be_bytes([0, 0, 0, 0, 0, d, e, f]);
        Self {
            seed,
            moves: 0,
            block: maap::pool_address(0),
            state: None,
            address: None,
            persisted: None,
            restart_at: None,
            random: seed | 1,
            outgoing: Vec::new(),
        }
    }

    /// The next block to try: from its own MAC address, moved on by each
    /// block it gave up.
    fn pick(&mut self) {
        self.block = maap::pool_address(self.seed + self.moves * 0x0101);
        self.moves += 1;
    }

    /// The probe interval: 500 ms and up to 100 ms more.
    fn probe_interval(&mut self) -> Nanos {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let steps = (maap::PROBE_VARIATION / MILLISECOND + 1) as u64;
        maap::PROBE_INTERVAL + Nanos::from(self.random % steps) * MILLISECOND
    }

    fn send(&mut self, destination: MacAddress, message_type: maap::MessageType) {
        self.outgoing
            .push((destination, maap::Message::new(message_type, self.block, 1)));
    }

    /// Probes the block from its first probe.
    fn probe(&mut self, now: Nanos) {
        self.address = None;
        self.send(maap::DESTINATION, maap::MessageType::Probe);
        let next = now + self.probe_interval();
        self.state = Some(ClaimState::Probing {
            left: maap::PROBE_RETRANSMITS - 1,
            next,
        });
    }

    /// Announces the block and holds it.
    fn hold(&mut self, now: Nanos) {
        self.address = Some(self.block);
        self.send(maap::DESTINATION, maap::MessageType::Announce);
        self.state = Some(ClaimState::Holding {
            next: now + maap::ANNOUNCE_INTERVAL,
        });
    }

    /// Starts claiming on link-up: its persisted block again, from its
    /// first probe, or with the fault, announced at once.
    fn restart(&mut self, now: Nanos, reuse: bool) {
        match self.persisted {
            Some(persisted) if reuse => {
                self.block = persisted;
                self.hold(now);
            }
            Some(persisted) => {
                self.block = persisted;
                self.probe(now);
            }
            None => {
                self.pick();
                self.probe(now);
            }
        }
    }

    /// When its claim has something to do.
    fn due(&self) -> Option<Nanos> {
        let claim = match self.state {
            Some(ClaimState::Probing { next, .. } | ClaimState::Holding { next }) => Some(next),
            None => None,
        };
        crate::earliest(self.restart_at, claim)
    }

    fn handle_timeout(&mut self, now: Nanos) {
        match self.state {
            Some(ClaimState::Probing { left, next }) if next <= now => {
                if left == 0 {
                    self.hold(now);
                } else {
                    self.send(maap::DESTINATION, maap::MessageType::Probe);
                    let next = now + self.probe_interval();
                    self.state = Some(ClaimState::Probing {
                        left: left - 1,
                        next,
                    });
                }
            }
            Some(ClaimState::Holding { next }) if next <= now => self.hold(now),
            _ => {}
        }
    }

    /// Takes another device's MAAP message: a block it probes is
    /// defended, and one it holds is given up for another.
    fn handle_message(&mut self, now: Nanos, source: MacAddress, message: &maap::Message) {
        if !message.overlaps(self.block, 1) {
            return;
        }
        match (self.state, message.message_type) {
            (Some(ClaimState::Holding { .. }), maap::MessageType::Probe) => {
                self.outgoing.push((
                    source,
                    maap::Message {
                        message_type: maap::MessageType::Defend,
                        conflict_start: self.block,
                        conflict_count: 1,
                        ..*message
                    },
                ));
            }
            (Some(ClaimState::Probing { .. }), maap::MessageType::Probe) => {}
            (Some(_), _) => {
                self.pick();
                self.probe(now);
            }
            (None, _) => {}
        }
    }
}

/// The DUT's robotics roles, from its PICS.
pub(crate) struct RoboticsNode {
    fault: Option<RoboticsFault>,
    /// The control stream carries a local `gpc_msg_id` (a TSCF fault).
    local_gpc_msg_id: bool,
    /// The control stream's presentation time is when it leaves (a TSCF
    /// fault).
    presentation_at_departure: bool,
    /// It runs the Working Clock, and counts robot time on it.
    working_clock: bool,
    streams: Streams,
    controller_role: bool,
    supervisor_role: bool,
    actuator_role: bool,
    controller: Option<Controller>,
    supervisor: Option<Supervisor>,
    actuator: Option<Actuator>,
    boots: u32,
    rebooting_until: Option<Nanos>,
    /// What it adds to the entity model, by type and index.
    descriptors: Vec<(u16, u16, Vec<u8>)>,
    /// The streams it sends and receives without a reservation, by
    /// descriptor type and index: their IDs and destinations.
    static_streams: Vec<((DescriptorType, u16), (u64, MacAddress))>,
    /// Its MAAP claim, if it is a hot-swappable tool.
    tool: Option<MaapTool>,
    /// Its joint's drive, if it is a separate device.
    drive: Option<SeparateDrive>,
}

impl RoboticsNode {
    pub(crate) fn for_pics(pics: &Pics, fault: Option<Fault>, mac: MacAddress) -> Self {
        let robotics = pics.claims("robotics");
        let tscf = pics.claims("robotics_tscf");
        let own_fault = self::fault(fault);
        Self {
            fault: own_fault,
            local_gpc_msg_id: crate::tscf::local_gpc_msg_id(fault),
            presentation_at_departure: crate::tscf::presentation_at_departure(fault),
            working_clock: pics.working_clock,
            streams: Streams {
                cycle: crate::tscf::control_cycle(pics, fault),
                ..Streams::from_pics(&pics.robotics)
            },
            controller_role: (robotics || tscf) && pics.has_role(Role::MotionController),
            supervisor_role: robotics && pics.has_role(Role::SafetySupervisor),
            actuator_role: robotics && pics.has_role(Role::Actuator),
            controller: None,
            supervisor: None,
            actuator: None,
            boots: 0,
            rebooting_until: None,
            descriptors: descriptors(pics, fault),
            static_streams: static_streams(pics),
            tool: (robotics && pics.has_role(Role::Actuator) && pics.robotics.hot_swappable)
                .then(|| MaapTool::new(mac)),
            drive: (robotics && pics.has_role(Role::Actuator) && pics.robotics.separate_drive)
                .then_some(SeparateDrive {
                    connected: true,
                    lost: false,
                    asked: None,
                }),
        }
    }

    fn has_role(&self) -> bool {
        self.controller_role || self.supervisor_role || self.actuator_role
    }

    /// Whether its descriptors include a stream.
    pub(crate) fn describes_streams(&self) -> bool {
        self.descriptors.iter().any(|(kind, ..)| {
            *kind == DescriptorType::STREAM_INPUT.0 || *kind == DescriptorType::STREAM_OUTPUT.0
        })
    }

    fn has(&self, fault: RoboticsFault) -> bool {
        self.fault == Some(fault)
    }
}

/// Whether the actuator's state frames set `tu`: while its Working Clock
/// is not locked, and for a while after it locks again or its time
/// jumps.
fn timestamp_uncertain(
    actuator: &mut Actuator,
    now: Nanos,
    robot_time: Option<Nanos>,
    status: &WorkingClockStatus,
    fault: Option<RoboticsFault>,
) -> bool {
    if status.flags.contains(StatusFlags::GRANDMASTER) {
        return false;
    }
    let locked = status.locked();
    let offset = robot_time.map(|time| time - now);
    let jumped = matches!(
        (actuator.last_offset, offset),
        (Some(before), Some(after)) if (after - before).abs() > TIME_JUMP
    );
    if (locked && !actuator.locked) || jumped {
        actuator.settled_since = Some(now);
    }
    actuator.locked = locked;
    actuator.last_offset = offset;
    if status.holdover() {
        return fault != Some(RoboticsFault::NoTuInHoldover);
    }
    !locked
        || actuator
            .settled_since
            .is_some_and(|since| now - since < UNCERTAIN_AFTER_LOCK)
}

/// Pushes a frame from the DUT's port, `delay` after now.
fn push(out: &mut Vec<Emission>, frame: Frame, delay: Nanos) {
    out.push(Emission {
        port: 0,
        frame,
        delay,
        token: None,
    });
}

impl FaultyDut {
    /// Simulated time at which its own clock reads `local`.
    fn to_sim(&self, local: Nanos) -> Nanos {
        ((local - self.clock_offset) as f64 / (1.0 + self.clock_ppm * 1e-6)).round() as Nanos
    }

    /// The robot's time when the DUT's own clock reads `local`: its
    /// Working Clock's if it runs one and has a time, else `local`.
    pub(crate) fn robot_time_at_local(&self, local: Nanos) -> Nanos {
        if !self.robotics.working_clock {
            return local;
        }
        self.working_clock_status(self.to_sim(local))
            .time
            .unwrap_or(local)
    }

    /// The actuator's robot time at `now`: its Working Clock's if it runs
    /// one (none until it has a time), else the simulated time.
    fn actuator_time(&self, now: Nanos) -> Option<Nanos> {
        if self.robotics.working_clock {
            self.working_clock_status(now).time
        } else {
            Some(now)
        }
    }

    /// Starts the robotics roles, at power-on and after a REBOOT.
    fn start_robotics(&mut self, now: Nanos) {
        let local = self.local(now);
        let node = &mut self.robotics;
        let unreachable = node.drive.is_some_and(|drive| !drive.connected);
        let epoch = if node.has(RoboticsFault::EpochNotPersisted) {
            FIRST_EPOCH
        } else {
            FIRST_EPOCH.wrapping_add(node.boots)
        };
        node.controller = node.controller_role.then(|| Controller {
            base_local: local,
            base_sim: now,
            index: 0,
            next: now,
            first_counter: 1 + 1_000 * node.boots,
        });
        node.supervisor = node.supervisor_role.then_some(Supervisor {
            epoch,
            counter: 1,
            next: now,
        });
        node.actuator = node.actuator_role.then(|| Actuator {
            state: SafetyState::Init,
            entered: now,
            last_counter: None,
            last_command: None,
            heartbeat: HeartbeatTrack::default(),
            events: 0,
            next_state: now,
            state_counter: 0,
            sequence: 0,
            locked: false,
            settled_since: None,
            last_offset: None,
            unreachable,
        });
        if let Some(tool) = node.tool.as_mut() {
            tool.restart_at = Some(now);
        }
    }

    pub(crate) fn robotics_poll_timeout(&self) -> Option<Nanos> {
        let node = &self.robotics;
        if !node.has_role() {
            return None;
        }
        if let Some(until) = node.rebooting_until {
            return Some(until);
        }
        if node.controller.is_none() && node.supervisor.is_none() && node.actuator.is_none() {
            // Not started yet: start at once.
            return Some(0);
        }
        let tool = node.tool.as_ref().and_then(MaapTool::due);
        [
            node.controller.as_ref().map(|controller| controller.next),
            node.supervisor.as_ref().map(|supervisor| supervisor.next),
            node.actuator.as_ref().map(|actuator| actuator.next_state),
            tool,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn handle_robotics_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if !self.robotics.has_role() {
            return;
        }
        let started = self.robotics.controller.is_some()
            || self.robotics.supervisor.is_some()
            || self.robotics.actuator.is_some();
        match self.robotics.rebooting_until {
            Some(until) if now >= until => {
                self.robotics.rebooting_until = None;
                self.start_robotics(now);
            }
            Some(_) => return,
            None if !started => self.start_robotics(now),
            None => {}
        }
        self.handle_tool_timeout(now, out);
        if self
            .robotics
            .controller
            .as_ref()
            .is_some_and(|controller| controller.next <= now)
        {
            self.send_command(now, out);
        }
        if self
            .robotics
            .supervisor
            .as_ref()
            .is_some_and(|supervisor| supervisor.next <= now)
        {
            self.send_heartbeat(now, out);
        }
        if self
            .robotics
            .actuator
            .as_ref()
            .is_some_and(|actuator| actuator.next_state <= now)
        {
            let before = self.safety_state();
            self.follow_drive(now);
            self.actuator_tick(now);
            self.send_state(now, out);
            self.notify_change(before, out);
        }
    }

    /// The controller's next `JointCommandArray`.
    fn send_command(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        let Some(controller) = self.robotics.controller.clone() else {
            return;
        };
        let cycle = streams.cycle;
        let execution_local = controller.base_local + (Nanos::from(controller.index) + 1) * cycle;
        let execution = if fault == Some(RoboticsFault::TExecOffWorkingClock) {
            execution_local
        } else if self.robotics.presentation_at_departure {
            self.robot_time_at_local(execution_local - cycle)
        } else {
            self.robot_time_at_local(execution_local)
        };
        let counter = controller
            .first_counter
            .wrapping_add(controller.index as u32);
        let command_flags = if fault == Some(RoboticsFault::CommandReservedFlagsSet) {
            RESERVED_COMMAND_FLAG
        } else {
            0
        };
        let slots = vec![
            JointCommand {
                kp: 30.0,
                kd: 0.8,
                command_mode: command::MODE_IMPEDANCE,
                command_flags,
                max_torque_q12_4: 16 * 12,
                ..JointCommand::default()
            };
            streams.slot_count
        ];
        let message = RoboticsMessage::commands(counter, system::ARMED | system::ACTIVE, slots);
        let header = ControlHeader::tscf(
            streams.command.0,
            controller.index as u8,
            Some(low32(execution)),
        );
        let gpc_msg_id = if fault == Some(RoboticsFault::WrongGpcMsgId) {
            [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x09]
        } else if self.robotics.local_gpc_msg_id {
            [0x0e, 0x00, 0x00, 0x00, 0x00, 0x01]
        } else {
            GPC_MSG_ID
        };
        let framing = Framing {
            header,
            gpc_msg_id,
            data_id: robotics::data_id(streams.command.0, Direction::Command, streams.group_id),
        };
        let avtpdu = if fault == Some(RoboticsFault::CrcWithoutTimestamp) {
            let crc = robotics::frame_crc(framing.data_id, gpc_msg_id, 0, &message.encode());
            framing.avtpdu_with_crc(&message, crc)
        } else {
            framing.avtpdu(&message)
        };
        let destination = if fault == Some(RoboticsFault::MaapCoreStream) {
            MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x34])
        } else {
            streams.command.1
        };
        let tag = Tag {
            priority: 6,
            vid: 2,
        };
        let frame = robotics::avtp_frame(destination, self.mac, Some(tag), avtpdu);
        push(out, frame, 0);
        let index = controller.index + 1;
        let next = if fault == Some(RoboticsFault::CommandsNotPaced) {
            controller.base_sim + (index as f64 * cycle as f64 * 1.002).round() as Nanos
        } else {
            self.to_sim(controller.base_local + Nanos::from(index) * cycle)
        };
        if let Some(controller) = self.robotics.controller.as_mut() {
            controller.index = index;
            controller.next = next.max(now + 1);
        }
    }

    /// The supervisor's next `SafetyHeartbeat`.
    fn send_heartbeat(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        let sent_by = self.robot_time_at_local(self.local(now)) + STATE_TRANSIT;
        let Some(supervisor) = self.robotics.supervisor.as_mut() else {
            return;
        };
        let message = RoboticsMessage::heartbeat(
            supervisor.counter,
            Heartbeat {
                supervisor_epoch: supervisor.epoch,
                active_group_mask: 0xffff,
                estop_reason: estop::NOMINAL,
            },
        );
        let timestamp = (fault != Some(RoboticsFault::HeartbeatTvClear)).then_some(low32(sent_by));
        let header = ControlHeader::tscf(streams.heartbeat.0, supervisor.counter as u8, timestamp);
        let group = if fault == Some(RoboticsFault::HeartbeatGroupDataId) {
            streams.group_id
        } else {
            ROBOT_WIDE_GROUP
        };
        let framing = Framing {
            header,
            gpc_msg_id: GPC_MSG_ID,
            data_id: robotics::data_id(streams.heartbeat.0, Direction::Heartbeat, group),
        };
        let priority = if fault == Some(RoboticsFault::HeartbeatPriorityZero) {
            0
        } else {
            7
        };
        let period = if fault == Some(RoboticsFault::SlowHeartbeat) {
            20 * MILLISECOND
        } else {
            5 * MILLISECOND
        };
        supervisor.counter = supervisor.counter.wrapping_add(1);
        supervisor.next += period;
        if supervisor.next <= now {
            supervisor.next = now + period;
        }
        let tag = Tag { priority, vid: 2 };
        let frame = robotics::avtp_frame(
            streams.heartbeat.1,
            self.mac,
            Some(tag),
            framing.avtpdu(&message),
        );
        push(out, frame, 0);
    }

    fn safety_state(&self) -> Option<SafetyState> {
        self.robotics
            .actuator
            .as_ref()
            .map(|actuator| actuator.state)
    }

    /// Whether the actuator's last valid heartbeat is recent, enables its
    /// group and carries no e-stop.
    fn heartbeat_ok(&self, now: Nanos) -> bool {
        let group = self.robotics.streams.group_id;
        self.robotics.actuator.as_ref().is_some_and(|actuator| {
            let track = &actuator.heartbeat;
            track
                .last_valid
                .is_some_and(|time| now - time <= defaults::HEARTBEAT_TIMEOUT)
                && track.mask & (1u16 << (group & 0x0f)) != 0
                && track.estop_reason == estop::NOMINAL
        })
    }

    /// Moves the actuator to `state`.
    fn enter(&mut self, now: Nanos, state: SafetyState) {
        if let Some(actuator) = self.robotics.actuator.as_mut()
            && actuator.state != state
        {
            actuator.state = state;
            actuator.entered = now;
            if state == SafetyState::Init {
                actuator.last_counter = None;
                actuator.heartbeat.baseline = None;
            }
        }
    }

    /// Takes the loss or the return of the joint's drive.
    fn follow_drive(&mut self, now: Nanos) {
        let fault = self.robotics.fault;
        let node = &mut self.robotics;
        let (Some(drive), Some(actuator)) = (node.drive.as_mut(), node.actuator.as_mut()) else {
            return;
        };
        let next = if std::mem::take(&mut drive.lost) {
            actuator.unreachable = true;
            (fault != Some(RoboticsFault::LostDriveStaysArmed))
                .then_some(SafetyState::SafeTorqueOff)
        } else if drive.connected
            && actuator.unreachable
            && fault == Some(RoboticsFault::RecoversWithoutClear)
        {
            actuator.unreachable = false;
            Some(SafetyState::Init)
        } else {
            None
        };
        if let Some(state) = next {
            self.enter(now, state);
        }
    }

    /// The operator was asked at `now` to connect or disconnect the
    /// joint's drive: whether there is one. It is done a second later.
    pub(crate) fn ask_drive_operator(&mut self, now: Nanos, connected: bool) -> bool {
        let Some(drive) = self.robotics.drive.as_mut() else {
            return false;
        };
        drive.asked = Some((now + OPERATOR_ACTS, connected));
        true
    }

    /// The operator's answer by `now` about the joint's drive, which is
    /// lost or back as they give it.
    pub(crate) fn drive_answer(&mut self, now: Nanos) -> Option<bool> {
        let drive = self.robotics.drive.as_mut()?;
        let (done, connected) = drive.asked?;
        if now < done {
            return None;
        }
        drive.asked = None;
        drive.connected = connected;
        drive.lost = !connected;
        Some(true)
    }

    /// The actuator's checks on time: missed cycles, heartbeat loss, the
    /// Armed timeout and the end of Damping.
    fn actuator_tick(&mut self, now: Nanos) {
        let cycle = self.robotics.streams.cycle;
        let fault = self.robotics.fault;
        let clock = self
            .robotics
            .working_clock
            .then(|| self.working_clock_status(now));
        let holdover = clock.is_some_and(|status| status.holdover());
        let clock_lost = clock.is_some_and(|status| status.lost());
        let Some(actuator) = self.robotics.actuator.as_mut() else {
            return;
        };
        if holdover && fault != Some(RoboticsFault::NoClockHoldoverFlag) {
            actuator.events |= fault_flag::CLOCK_HOLDOVER;
        }
        if clock_lost {
            actuator.events |= fault_flag::CLOCK_LOST;
        }
        let follow_loss = clock_lost && fault != Some(RoboticsFault::IgnoresClockLoss);
        let since_command = actuator.last_command.map(|time| now - time);
        let missed = since_command.map_or(Nanos::MAX, |elapsed| (elapsed - cycle / 2) / cycle);
        let max_missed = Nanos::from(defaults::MAX_MISSED_CYCLES);
        let heartbeat_lost = actuator.state.is_energized()
            && fault != Some(RoboticsFault::IgnoresHeartbeatLoss)
            && actuator
                .heartbeat
                .last_valid
                .is_none_or(|time| now - time > defaults::HEARTBEAT_TIMEOUT);
        let next = match actuator.state {
            SafetyState::Armed if follow_loss => Some(SafetyState::SafeTorqueOff),
            SafetyState::Active | SafetyState::CommandCoast if follow_loss => {
                Some(SafetyState::Damping)
            }
            SafetyState::Armed if missed > max_missed => Some(SafetyState::Init),
            SafetyState::Active | SafetyState::CommandCoast if heartbeat_lost => {
                Some(SafetyState::Damping)
            }
            SafetyState::Active | SafetyState::CommandCoast
                if missed >= 1 && fault == Some(RoboticsFault::NoCommandCoast) =>
            {
                Some(SafetyState::Damping)
            }
            SafetyState::Active | SafetyState::CommandCoast if missed > max_missed => {
                actuator.events |= fault_flag::WATCHDOG_TIMEOUT;
                Some(SafetyState::Damping)
            }
            SafetyState::Active if missed >= 1 => Some(SafetyState::CommandCoast),
            SafetyState::Damping
                if now - actuator.entered >= defaults::DAMPING_DURATION
                    && fault != Some(RoboticsFault::DampingForever) =>
            {
                Some(SafetyState::SafeTorqueOff)
            }
            _ => None,
        };
        if let Some(state) = next {
            self.enter(now, state);
        }
    }

    /// The actuator's next `JointStateArray`.
    fn send_state(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        let robot_time = self.actuator_time(now);
        let observed = robot_time.unwrap_or(now) - 50 * MICROSECOND;
        let clock = self
            .robotics
            .working_clock
            .then(|| self.working_clock_status(now));
        let destination = match self.robotics.tool.as_ref() {
            Some(tool) => tool.address,
            None => Some(streams.state.1),
        };
        let Some(actuator) = self.robotics.actuator.as_mut() else {
            return;
        };
        let uncertain = clock
            .is_some_and(|status| timestamp_uncertain(actuator, now, robot_time, &status, fault));
        let mut status_flags = actuator.state.code() | status::HOMED | status::CALIBRATION_VALID;
        if actuator.state == SafetyState::SafeTorqueOff {
            status_flags |= status::BRAKE_ENGAGED;
        }
        if fault == Some(RoboticsFault::StateReservedBitsSet) {
            status_flags |= RESERVED_STATUS_FLAG;
        }
        let flagged = match fault {
            Some(RoboticsFault::LostDriveNotFlagged) => false,
            Some(RoboticsFault::FlagsUnreachableInSto) => {
                actuator.state == SafetyState::SafeTorqueOff
            }
            _ => actuator.unreachable,
        };
        if flagged {
            actuator.events |= fault_flag::JOINT_UNREACHABLE;
        }
        let slot = JointState {
            position_rad: 0.25,
            temp_c_ddeg: 312,
            bus_voltage_cv: 4_800,
            fault_flags: actuator.events,
            status_flags,
            obs_offset_ns: -50_000,
            ..JointState::default()
        };
        actuator.events = 0;
        let message =
            RoboticsMessage::states(actuator.state_counter, 0, observed as u64, vec![slot]);
        let timestamp = if fault == Some(RoboticsFault::StateTimestampInPast) {
            observed - MICROSECOND
        } else {
            observed + STATE_TRANSIT
        };
        let mut header =
            ControlHeader::tscf(streams.state.0, actuator.sequence, Some(low32(timestamp)));
        header.timestamp_uncertain = uncertain;
        if fault == Some(RoboticsFault::StateStreamNtscf) {
            header = ControlHeader {
                format: ControlFormat::Ntscf,
                timestamp_valid: false,
                timestamp_uncertain: false,
                avtp_timestamp: 0,
                ..header
            };
        }
        let direction = if fault == Some(RoboticsFault::StateCrcWrongDataId) {
            Direction::Command
        } else {
            Direction::State
        };
        let framing = Framing {
            header,
            gpc_msg_id: GPC_MSG_ID,
            data_id: robotics::data_id(streams.state.0, direction, streams.group_id),
        };
        actuator.state_counter = actuator.state_counter.wrapping_add(1);
        actuator.sequence = actuator.sequence.wrapping_add(1);
        actuator.next_state += streams.cycle;
        if actuator.next_state <= now {
            actuator.next_state = now + streams.cycle;
        }
        let Some(destination) = destination else {
            return;
        };
        let tag = Tag {
            priority: 6,
            vid: 2,
        };
        let frame =
            robotics::avtp_frame(destination, self.mac, Some(tag), framing.avtpdu(&message));
        push(out, frame, 0);
    }

    /// A hot-swappable tool's MAAP: starts claiming at power-on and on
    /// link-up, and sends what its claim has to send.
    fn handle_tool_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let reuse = self.robotics.has(RoboticsFault::MaapReusesPersistedAddress);
        let Some(tool) = self.robotics.tool.as_mut() else {
            return;
        };
        if tool.restart_at.is_some_and(|at| at <= now) {
            tool.restart_at = None;
            tool.restart(now, reuse);
        }
        tool.handle_timeout(now);
        self.send_maap(out);
    }

    /// Sends the tool's queued MAAP messages.
    fn send_maap(&mut self, out: &mut Vec<Emission>) {
        let Some(tool) = self.robotics.tool.as_mut() else {
            return;
        };
        for (destination, message) in std::mem::take(&mut tool.outgoing) {
            push(out, message.frame(destination, self.mac), 0);
        }
    }

    /// Takes a MAAP PDU from another device.
    pub(crate) fn handle_robotics_maap(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let Some(message) = maap::Message::decode(&frame.payload) else {
            return;
        };
        let Some(tool) = self.robotics.tool.as_mut() else {
            return;
        };
        if frame.source != self.mac {
            tool.handle_message(now, frame.source, &message);
        }
        self.send_maap(out);
    }

    /// A hot-swappable tool stops using its address when its link goes
    /// down, and claims one again when it comes up.
    pub(crate) fn set_robotics_link(&mut self, now: Nanos, up: bool) {
        let Some(tool) = self.robotics.tool.as_mut() else {
            return;
        };
        if up {
            tool.restart_at = Some(now);
        } else {
            tool.persisted = tool.address.or(tool.persisted);
            tool.address = None;
            tool.state = None;
            tool.restart_at = None;
        }
    }

    /// Takes a TSCF AVTPDU: a command or heartbeat for the actuator.
    pub(crate) fn handle_robotics_frame(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if self.robotics.rebooting_until.is_some() || self.robotics.actuator.is_none() {
            return;
        }
        let Ok(received) = RoboticsFrame::decode(frame) else {
            return;
        };
        let before = self.safety_state();
        match received.message.header.message_kind {
            kind::JOINT_COMMAND_ARRAY => self.on_command(now, &received),
            kind::SAFETY_HEARTBEAT => self.on_heartbeat(now, &received),
            _ => {}
        }
        self.notify_change(before, out);
    }

    /// Checks 1 to 3 of §5.2: the frame is intact, for this node and
    /// fresh. Raises the fault flag of a failed check.
    fn command_intact(&mut self, now: Nanos, received: &RoboticsFrame) -> bool {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        let data_id = robotics::data_id(streams.command.0, Direction::Command, streams.group_id);
        let robot_time = self.actuator_time(now);
        let Some(actuator) = self.robotics.actuator.as_mut() else {
            return false;
        };
        if !received.crc_matches(data_id) && fault != Some(RoboticsFault::AcceptsBadCommandCrc) {
            actuator.events |= fault_flag::CRC_ERROR;
            return false;
        }
        if fault == Some(RoboticsFault::IgnoresCommandDeadline) {
            return true;
        }
        // Without a Working Clock time it cannot judge t_exec.
        let Some(robot_time) = robot_time else {
            return false;
        };
        let difference = Nanos::from(robotics::wrapping_difference(
            received.header.avtp_timestamp,
            low32(robot_time),
        ));
        let fresh = received.header.timestamp_valid
            && difference >= -MAX_LATENESS
            && difference <= 2 * streams.cycle;
        if !fresh {
            actuator.events |= fault_flag::DEADLINE_MISS;
        }
        fresh
    }

    /// Takes a `JointCommandArray` (§5.2, §5.4).
    fn on_command(&mut self, now: Nanos, received: &RoboticsFrame) {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        if received.header.stream_id != streams.command.0 || !self.command_intact(now, received) {
            return;
        }
        let Some(own) = received
            .message
            .command_slots()
            .and_then(|slots| slots.get(streams.slot_index))
            .copied()
        else {
            return;
        };
        let flags = received.message.header.system_flags;
        let counter = received.message.header.cycle_counter;
        let heartbeat_ok = self.heartbeat_ok(now);
        let drive_there = self.robotics.drive.is_none_or(|drive| drive.connected)
            || fault == Some(RoboticsFault::ClearsLostDrive);
        let Some(actuator) = self.robotics.actuator.as_mut() else {
            return;
        };
        let state = actuator.state;
        if state == SafetyState::SafeTorqueOff {
            let clear = own.command_flags & command::CLEAR_FAULT_REQUEST != 0
                && flags & (system::ACTIVE | system::SOFT_ESTOP | system::HARD_STO_REQUEST) == 0
                && own.is_finite()
                && drive_there;
            if clear {
                actuator.events = 0;
                actuator.unreachable = false;
                let next = if flags & system::ARMED != 0 {
                    SafetyState::Armed
                } else {
                    SafetyState::Init
                };
                self.enter(now, next);
                if let Some(actuator) = self.robotics.actuator.as_mut() {
                    actuator.last_counter = Some(counter);
                    actuator.last_command = Some(now);
                }
            }
            return;
        }
        if matches!(
            state,
            SafetyState::Armed | SafetyState::Active | SafetyState::CommandCoast
        ) && let Some(last) = actuator.last_counter
        {
            let step = counter.wrapping_sub(last);
            let stale = step == 0 || step > 0x7fff_ffff;
            if stale && fault != Some(RoboticsFault::AcceptsStaleCounter) {
                actuator.events |= fault_flag::SEQUENCE_SKIP;
                return;
            }
            if step > 1 && !stale {
                actuator.events |= fault_flag::SEQUENCE_SKIP;
            }
        }
        if !own.is_finite() && fault != Some(RoboticsFault::AcceptsNanCommand) {
            return;
        }
        actuator.last_counter = Some(counter);
        actuator.last_command = Some(now);
        let next = if flags & system::HARD_STO_REQUEST != 0 {
            if fault == Some(RoboticsFault::HardStoViaDamping) && state.is_energized() {
                Some(SafetyState::Damping)
            } else {
                Some(SafetyState::SafeTorqueOff)
            }
        } else {
            match state {
                SafetyState::Damping => None,
                _ if state.is_energized() && flags & system::SOFT_ESTOP != 0 => {
                    actuator.events |= fault_flag::SOFT_ESTOP;
                    Some(SafetyState::Damping)
                }
                SafetyState::Init if flags & system::ARMED != 0 => Some(SafetyState::Armed),
                SafetyState::Armed if flags & system::ARMED == 0 => Some(SafetyState::Init),
                SafetyState::Armed if flags & system::ACTIVE != 0 && heartbeat_ok => {
                    Some(SafetyState::Active)
                }
                SafetyState::Active | SafetyState::CommandCoast
                    if flags & (system::ARMED | system::ACTIVE)
                        != system::ARMED | system::ACTIVE =>
                {
                    Some(SafetyState::Damping)
                }
                SafetyState::CommandCoast => Some(SafetyState::Active),
                _ => None,
            }
        };
        if let Some(state) = next {
            self.enter(now, state);
        }
    }

    /// Takes a `SafetyHeartbeat` (§5.2).
    fn on_heartbeat(&mut self, now: Nanos, received: &RoboticsFrame) {
        let streams = self.robotics.streams;
        let fault = self.robotics.fault;
        if received.header.stream_id != streams.heartbeat.0 {
            return;
        }
        let data_id =
            robotics::data_id(streams.heartbeat.0, Direction::Heartbeat, ROBOT_WIDE_GROUP);
        if !received.crc_matches(data_id) && fault != Some(RoboticsFault::AcceptsBadHeartbeatCrc) {
            return;
        }
        let Some(body) = received.message.heartbeat_body() else {
            return;
        };
        let counter = received.message.header.cycle_counter;
        let Some(actuator) = self.robotics.actuator.as_mut() else {
            return;
        };
        let energized = actuator.state.is_energized();
        let mut restarted = false;
        match actuator.heartbeat.baseline {
            None => {}
            Some((epoch, last)) if body.supervisor_epoch == epoch => {
                if !robotics::advances(counter, last) {
                    actuator.events |= fault_flag::SEQUENCE_SKIP;
                    return;
                }
            }
            Some((epoch, _)) if robotics::advances(body.supervisor_epoch, epoch) => {
                restarted = true;
            }
            Some(_) => return,
        }
        actuator.heartbeat.baseline = Some((body.supervisor_epoch, counter));
        actuator.heartbeat.last_valid = Some(now);
        actuator.heartbeat.mask = body.active_group_mask;
        actuator.heartbeat.estop_reason = body.estop_reason;
        if !energized {
            return;
        }
        let group_enabled = body.active_group_mask & (1u16 << (streams.group_id & 0x0f)) != 0;
        let next = if body.estop_reason == estop::HARDWARE_STO_OPEN {
            Some(SafetyState::SafeTorqueOff)
        } else if body.estop_reason != estop::NOMINAL
            || (restarted && fault != Some(RoboticsFault::IgnoresEpochChange))
            || (!group_enabled && fault != Some(RoboticsFault::IgnoresGroupBit))
        {
            Some(SafetyState::Damping)
        } else {
            None
        };
        if let Some(state) = next {
            self.enter(now, state);
        }
    }

    /// Sends an unsolicited notification of a safety state change to each
    /// registered controller: GET_CONTROL of CONTROL 0, the safety state.
    fn notify_change(&mut self, before: Option<SafetyState>, out: &mut Vec<Emission>) {
        let after = self.safety_state();
        if before == after {
            return;
        }
        let Some(state) = after else {
            return;
        };
        let mut payload = vec![0; 5];
        payload[..2].copy_from_slice(&DescriptorType::CONTROL.0.to_be_bytes());
        payload[4] = state.code() as u8;
        self.notify(AemCommandType::GET_CONTROL, &payload, None, out);
    }

    /// Whether a fault keeps it from sending any unsolicited notification.
    pub(crate) fn robotics_mutes_notifications(&self) -> bool {
        self.robotics.has(RoboticsFault::NoUnsolicitedNotifications)
    }

    /// Whether the robotics module answers this AEM command: REBOOT, for a
    /// robotics role.
    pub(crate) fn robotics_answers(&self, command_type: AemCommandType) -> bool {
        command_type == AemCommandType::REBOOT && self.robotics.has_role()
    }

    /// Whether its robotics roles are restarting, and it is silent.
    pub(crate) fn robotics_restarting(&self, now: Nanos) -> bool {
        self.robotics
            .rebooting_until
            .is_some_and(|until| now < until)
    }

    /// Restarts its robotics roles, which come back a moment after `now`.
    pub(crate) fn restart_robotics(&mut self, now: Nanos) {
        self.robotics.rebooting_until = Some(now + REBOOT_TIME);
        self.robotics.boots = self.robotics.boots.wrapping_add(1);
        self.robotics.controller = None;
        self.robotics.supervisor = None;
        self.robotics.actuator = None;
        self.entity.restart();
    }

    /// Whether the robotics modules describe a part of a robot.
    pub(crate) fn is_described_robot(&self) -> bool {
        !self.robotics.descriptors.is_empty()
    }

    /// Adds the descriptors of its robotics and TSCF roles to `model`.
    pub(crate) fn add_robotics_descriptors(&self, model: &mut EntityModel) {
        for (_, _, descriptor) in &self.robotics.descriptors {
            model.add(descriptor.clone());
        }
    }

    /// The stream ID and destination of a stream it has without a
    /// reservation.
    pub(crate) fn static_stream(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<(u64, MacAddress)> {
        self.robotics
            .static_streams
            .iter()
            .find(|(described, _)| *described == (descriptor_type, index))
            .map(|(_, stream)| *stream)
    }

    /// The format that the robotics modules describe a stream with.
    pub(crate) fn static_format(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<StreamFormat> {
        let stream = descriptor_type == DescriptorType::STREAM_INPUT
            || descriptor_type == DescriptorType::STREAM_OUTPUT;
        let (_, _, bytes) =
            self.robotics.descriptors.iter().find(|(kind, number, _)| {
                stream && (*kind, *number) == (descriptor_type.0, index)
            })?;
        let octets = bytes.get(74..82)?.try_into().ok()?;
        Some(StreamFormat(u64::from_be_bytes(octets)))
    }
}

/// The static streams of the robotics and TSCF roles, by descriptor.
fn static_streams(pics: &Pics) -> Vec<((DescriptorType, u16), (u64, MacAddress))> {
    let settings = &pics.robotics;
    let robotics = pics.claims("robotics");
    let tscf = pics.claims("robotics_tscf");
    let streams = Streams::from_pics(settings);
    let output = DescriptorType::STREAM_OUTPUT;
    let input = DescriptorType::STREAM_INPUT;
    let mut found = Vec::new();
    if (robotics || tscf) && pics.has_role(Role::MotionController) {
        let index = settings.command_stream.descriptor_index;
        found.push(((output, index), streams.command));
    }
    if robotics && pics.has_role(Role::SafetySupervisor) {
        let index = settings.heartbeat_stream.descriptor_index;
        found.push(((output, index), streams.heartbeat));
    }
    if robotics && pics.has_role(Role::Actuator) {
        found.push(((input, 0), streams.command));
        found.push(((input, 1), streams.heartbeat));
        found.push(((output, 0), streams.state));
    }
    let provisioned = |stream: &StaticStream| Some((stream.id()?, stream.destination_mac()?));
    if tscf && pics.has_role(Role::MotionController) {
        found.extend(
            settings.setpoint_streams.iter().filter_map(|stream| {
                Some(((output, stream.descriptor_index), provisioned(stream)?))
            }),
        );
    }
    if tscf && pics.has_role(Role::SensorTalker) {
        let sensors = settings
            .sensor_streams
            .iter()
            .chain(&settings.event_streams);
        found.extend(
            (0u16..)
                .zip(sensors)
                .filter_map(|(index, stream)| Some(((output, index), provisioned(stream)?))),
        );
    }
    found
}

/// Writes a name into a 64-octet string field.
pub(crate) fn write_name(out: &mut [u8], name: &str) {
    let bytes = name.as_bytes();
    let length = bytes.len().min(out.len());
    out[..length].copy_from_slice(&bytes[..length]);
}

/// A descriptor's first fields: its type, index and object name, in a
/// buffer of `length` octets.
pub(crate) fn descriptor_header(
    descriptor_type: u16,
    index: u16,
    name: &str,
    length: usize,
) -> Vec<u8> {
    let mut out = vec![0; length];
    out[..2].copy_from_slice(&descriptor_type.to_be_bytes());
    out[2..4].copy_from_slice(&index.to_be_bytes());
    write_name(&mut out[4..68], name);
    out[68..70].copy_from_slice(&0xffffu16.to_be_bytes());
    out
}

/// A STREAM_INPUT or STREAM_OUTPUT descriptor of one format, in the
/// 2021 layout.
pub(crate) fn stream_descriptor(
    descriptor_type: u16,
    index: u16,
    name: &str,
    format: u64,
) -> Vec<u8> {
    let mut out = descriptor_header(descriptor_type, index, name, 138);
    out[74..82].copy_from_slice(&format.to_be_bytes());
    out[82..84].copy_from_slice(&138u16.to_be_bytes());
    out[84..86].copy_from_slice(&1u16.to_be_bytes());
    out[132..134].copy_from_slice(&146u16.to_be_bytes());
    out.extend_from_slice(&format.to_be_bytes());
    out
}

/// A STREAM_PORT_INPUT or STREAM_PORT_OUTPUT descriptor.
pub(crate) fn stream_port_descriptor(
    descriptor_type: u16,
    index: u16,
    clusters: (u16, u16),
    maps: (u16, u16),
) -> Vec<u8> {
    let mut out = vec![0; 20];
    out[..2].copy_from_slice(&descriptor_type.to_be_bytes());
    out[2..4].copy_from_slice(&index.to_be_bytes());
    out[12..14].copy_from_slice(&clusters.1.to_be_bytes());
    out[14..16].copy_from_slice(&clusters.0.to_be_bytes());
    out[16..18].copy_from_slice(&maps.1.to_be_bytes());
    out[18..20].copy_from_slice(&maps.0.to_be_bytes());
    out
}

/// A MEMORY_OBJECT descriptor: its firmware image.
fn memory_object_descriptor(index: u16) -> Vec<u8> {
    let mut out = descriptor_header(
        ::atdecc::DescriptorType::MEMORY_OBJECT.0,
        index,
        "firmware",
        108,
    );
    // FIRMWARE_IMAGE, for the ENTITY.
    out[84..92].copy_from_slice(&(1u64 << 20).to_be_bytes());
    out
}

/// A CONTROL descriptor with no values.
fn control_descriptor(index: u16, name: &str) -> Vec<u8> {
    let mut out = descriptor_header(::atdecc::DescriptorType::CONTROL.0, index, name, 104);
    out[96..98].copy_from_slice(&104u16.to_be_bytes());
    out
}

/// The descriptors of each role that a PICS claims in the Robotics Profile
/// or the Robotics TSCF Streams Profile.
fn descriptors(pics: &Pics, fault: Option<Fault>) -> Vec<(u16, u16, Vec<u8>)> {
    let robotics = pics.claims("robotics");
    let mut descriptors: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    let gpc = tslan_cert_engine::tscf::TscfFormat::single(robotics::ACF_GPC);
    let output = DescriptorType::STREAM_OUTPUT.0;
    if robotics && pics.has_role(Role::MotionController) && !pics.claims("robotics_tscf") {
        let index = pics.robotics.command_stream.descriptor_index;
        descriptors.push((
            output,
            index,
            stream_descriptor(output, index, "commands", gpc),
        ));
    }
    if robotics && pics.has_role(Role::SafetySupervisor) {
        let index = pics.robotics.heartbeat_stream.descriptor_index;
        descriptors.push((
            output,
            index,
            stream_descriptor(output, index, "heartbeat", gpc),
        ));
    }
    if robotics && pics.has_role(Role::Actuator) {
        let input = DescriptorType::STREAM_INPUT.0;
        descriptors.push((input, 0, stream_descriptor(input, 0, "commands", gpc)));
        descriptors.push((input, 1, stream_descriptor(input, 1, "heartbeat", gpc)));
        descriptors.push((output, 0, stream_descriptor(output, 0, "joint state", gpc)));
        descriptors.push((
            DescriptorType::CONTROL.0,
            0,
            control_descriptor(0, "safety state"),
        ));
        descriptors.push((
            DescriptorType::CONTROL.0,
            1,
            control_descriptor(1, "damping_kd"),
        ));
        if fault != Some(Fault::Robotics(RoboticsFault::NoMemoryObject)) {
            descriptors.push((
                DescriptorType::MEMORY_OBJECT.0,
                0,
                memory_object_descriptor(0),
            ));
        }
    }
    descriptors.extend(crate::tscf::descriptors(pics, fault));
    descriptors
}
