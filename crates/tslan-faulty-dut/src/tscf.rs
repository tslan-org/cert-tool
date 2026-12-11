//! The DUT's Robotics TSCF Streams Profile roles: a sensor talker that
//! sends two static sensor streams, one per rate, a motion controller
//! that sends a static setpoint stream every control cycle, and the
//! entity model items of a sensor talker, a motion controller and an
//! actuator listener: TSCF stream formats, SENSOR_CLUSTERs and
//! SENSOR_MAPs (§7).
//!
//! The sensor talker samples an IMU (acceleration, angular velocity and
//! orientation) at 500 Hz, and a wrist force/torque sensor and two joint
//! temperatures at 250 Hz, the second of which it cannot read and sends
//! as a quiet NaN (§3.1). Its timestamps are on the DUT's own clock. It
//! also has an event stream for a gripper's contact, which it sends only
//! when the gripper touches something, so never here.
//!
//! The motion controller's setpoint stream carries the joint positions
//! and velocities of its actuator group, each AVTPDU presented one
//! control cycle ahead on the Working Clock it is grandmaster of.
//!
//! The sensor talker and the motion controller samples also list stream
//! outputs that MSRP reserves, whose classes `tscf_srp` picks (§5).

use ::atdecc::DescriptorType;
use tslan_cert_engine::pics::{Pics, Role, SrClass, StaticStream, StreamPortPics, StreamsPics};
use tslan_cert_engine::robotics::{self, ACF_GPC, ACF_SENSOR, ControlHeader, GPC_MSG_ID, Tag};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::tscf::{
    ClusterFormat, SensorCluster, SensorMapping, SensorMessage, TscfFormat, VALUE_FORMATS,
    encode_sensor_map,
};
use tslan_cert_engine::{Frame, MILLISECOND, MacAddress, Nanos, SECOND, Verdict};

use crate::robotics::{claim, robot_settings, stream_descriptor, stream_port_descriptor};
use crate::{Fault, FaultKind, FaultyDut};

/// A Robotics TSCF Streams Profile requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TscfFault {
    /// Clears `sv` in its sensor streams.
    SensorStreamInvalid,
    /// Adds an `ACF_GPC` message to each sensor AVTPDU.
    MixedMessageTypes,
    /// Sends its values little-endian.
    LittleEndianValues,
    /// Sends a missing value as a signalling NaN.
    SignallingNanMissing,
    /// Sets `avtp_timestamp` to the acquisition time.
    PresentationIsAcquisition,
    /// Clears `mtv` in its sensor messages.
    AcquisitionTimeInvalid,
    /// Sends each cluster of a sample instant in an AVTPDU of its own.
    SplitSampleInstant,
    /// Lists a second message type in its TSCF stream format.
    FormatTwoTypes,
    /// Gives its output clusters a format that is not vendor-defined.
    ClusterFormatNotVendor,
    /// Sends its control stream with a locally administered
    /// `gpc_msg_id`.
    LocalGpcMsgId,
    /// Sets its control stream's presentation time to the time each
    /// AVTPDU leaves, not the time its values apply.
    PresentationAtDeparture,
    /// Gives its input clusters a format of all zeros.
    InputClusterFormatZero,
    /// Advertises its sensor stream that feeds a control loop in Class
    /// C, though its port declares no Class C.
    ClassCWithoutDomain,
    /// Declares a MaxFrameSize 8 octets smaller than its AVTPDUs.
    FrameSizeShort,
    /// Tags its Class C sensor stream with priority 6 and VLAN 2,
    /// whatever the Class C Domain declares.
    SensorIgnoresClassCDomain,
    /// Keeps its control stream in Class C after only Listener Asking
    /// Failed comes back.
    NoClassCFallback,
    /// Tags its Class C control stream with priority 6 and VLAN 2,
    /// whatever the Class C Domain declares.
    ControllerIgnoresClassCDomain,
    /// Sends its 250 Hz sensor stream only when the values change, every
    /// 25th sample period here.
    SensorSendsOnChange,
    /// Sends three joint temperatures in every tenth AVTPDU, two in the
    /// others.
    ClusterCountChanges,
    /// Gives its event cluster a highest event rate of 8 kHz.
    SensorRateOver4khz,
    /// Adds a cluster of 128 joint torques to its 250 Hz sensor stream and
    /// sends 128 temperatures, AVTPDUs of over 676 octets.
    OversizedSensorAvtpdu,
    /// Skips every fifth control cycle in its setpoint stream.
    SetpointSkipsCycles,
    /// Sends a NaN joint position in every fiftieth setpoint AVTPDU.
    SetpointNan,
    /// Sends seven joint positions in every tenth setpoint AVTPDU, six in
    /// the others.
    SetpointCountChanges,
    /// Sends its control stream at 5 Hz.
    ControlStream5Hz,
    /// Declares a MaxFrameSize 8 octets smaller than its control
    /// stream's AVTPDUs.
    ControllerFrameSizeShort,
    /// Sends 128 joint positions and velocities in each setpoint AVTPDU,
    /// over 676 octets.
    OversizedControlAvtpdu,
    /// Describes its control stream with no SENSOR_CLUSTER and no
    /// mapping.
    ControlStreamUnmapped,
}

impl TscfFault {
    pub const ALL: &[Self] = &[
        Self::SensorStreamInvalid,
        Self::MixedMessageTypes,
        Self::LittleEndianValues,
        Self::SignallingNanMissing,
        Self::PresentationIsAcquisition,
        Self::AcquisitionTimeInvalid,
        Self::SplitSampleInstant,
        Self::FormatTwoTypes,
        Self::ClusterFormatNotVendor,
        Self::LocalGpcMsgId,
        Self::PresentationAtDeparture,
        Self::InputClusterFormatZero,
        Self::ClassCWithoutDomain,
        Self::FrameSizeShort,
        Self::SensorIgnoresClassCDomain,
        Self::NoClassCFallback,
        Self::ControllerIgnoresClassCDomain,
        Self::SensorSendsOnChange,
        Self::ClusterCountChanges,
        Self::SensorRateOver4khz,
        Self::OversizedSensorAvtpdu,
        Self::SetpointSkipsCycles,
        Self::SetpointNan,
        Self::SetpointCountChanges,
        Self::ControlStream5Hz,
        Self::ControllerFrameSizeShort,
        Self::OversizedControlAvtpdu,
        Self::ControlStreamUnmapped,
    ];
}

impl FaultKind for TscfFault {
    fn name(&self) -> &'static str {
        match self {
            Self::SensorStreamInvalid => "sensor-stream-invalid",
            Self::MixedMessageTypes => "mixed-message-types",
            Self::LittleEndianValues => "little-endian-values",
            Self::SignallingNanMissing => "signalling-nan-missing",
            Self::PresentationIsAcquisition => "presentation-is-acquisition",
            Self::AcquisitionTimeInvalid => "acquisition-time-invalid",
            Self::SplitSampleInstant => "split-sample-instant",
            Self::FormatTwoTypes => "format-two-types",
            Self::ClusterFormatNotVendor => "cluster-format-not-vendor",
            Self::LocalGpcMsgId => "local-gpc-msg-id",
            Self::PresentationAtDeparture => "presentation-at-departure",
            Self::InputClusterFormatZero => "input-cluster-format-zero",
            Self::ClassCWithoutDomain => "class-c-without-domain",
            Self::FrameSizeShort => "frame-size-short",
            Self::SensorIgnoresClassCDomain => "sensor-ignores-class-c-domain",
            Self::NoClassCFallback => "no-class-c-fallback",
            Self::ControllerIgnoresClassCDomain => "controller-ignores-class-c-domain",
            Self::SensorSendsOnChange => "sensor-sends-on-change",
            Self::ClusterCountChanges => "cluster-count-changes",
            Self::SensorRateOver4khz => "sensor-rate-over-4khz",
            Self::OversizedSensorAvtpdu => "oversized-sensor-avtpdu",
            Self::SetpointSkipsCycles => "setpoint-skips-cycles",
            Self::SetpointNan => "setpoint-nan",
            Self::SetpointCountChanges => "setpoint-count-changes",
            Self::ControlStream5Hz => "control-stream-5-hz",
            Self::ControllerFrameSizeShort => "controller-frame-size-short",
            Self::OversizedControlAvtpdu => "oversized-control-avtpdu",
            Self::ControlStreamUnmapped => "control-stream-unmapped",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::SensorStreamInvalid | Self::MixedMessageTypes => "TSCF-01",
            Self::LittleEndianValues | Self::SignallingNanMissing => "TSCF-02",
            Self::PresentationIsAcquisition | Self::AcquisitionTimeInvalid => "TSCF-03",
            Self::SplitSampleInstant => "TSCF-06",
            Self::FormatTwoTypes | Self::ClusterFormatNotVendor => "TSCF-07",
            Self::LocalGpcMsgId => "TSCF-08",
            Self::PresentationAtDeparture => "TSCF-09",
            Self::InputClusterFormatZero => "TSCF-16",
            Self::ClassCWithoutDomain | Self::FrameSizeShort => "TSCF-04",
            Self::SensorIgnoresClassCDomain => "TSCF-05",
            Self::NoClassCFallback => "TSCF-10",
            Self::ControllerIgnoresClassCDomain => "TSCF-11",
            Self::SensorSendsOnChange => "TSCF-23",
            Self::ClusterCountChanges => "TSCF-24",
            Self::SensorRateOver4khz => "TSCF-25",
            Self::OversizedSensorAvtpdu => "TSCF-26",
            Self::SetpointSkipsCycles => "TSCF-27",
            Self::SetpointNan => "TSCF-28",
            Self::SetpointCountChanges => "TSCF-30",
            Self::ControlStream5Hz => "TSCF-32",
            Self::ControllerFrameSizeShort => "TSCF-33",
            Self::OversizedControlAvtpdu => "TSCF-34",
            Self::ControlStreamUnmapped => "TSCF-35",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::SensorStreamInvalid => "clears sv in its sensor streams",
            Self::MixedMessageTypes => "adds an ACF_GPC message to each sensor AVTPDU",
            Self::LittleEndianValues => "sends its sensor values little-endian",
            Self::SignallingNanMissing => "sends a missing value as a signalling NaN",
            Self::PresentationIsAcquisition => "sets avtp_timestamp to the acquisition time",
            Self::AcquisitionTimeInvalid => "clears mtv in its sensor messages",
            Self::SplitSampleInstant => {
                "sends each cluster of a sample instant in an AVTPDU of its own"
            }
            Self::FormatTwoTypes => "lists a second message type in its TSCF stream format",
            Self::ClusterFormatNotVendor => {
                "gives its output clusters a format that is not vendor-defined"
            }
            Self::LocalGpcMsgId => "sends its control stream with a local gpc_msg_id",
            Self::PresentationAtDeparture => {
                "sets its control stream's presentation time to when each AVTPDU leaves"
            }
            Self::InputClusterFormatZero => "gives its input clusters a format of all zeros",
            Self::ClassCWithoutDomain => {
                "advertises its sensor stream that feeds a control loop in Class C, though its \
                 port declares no Class C"
            }
            Self::FrameSizeShort => "declares a MaxFrameSize 8 octets smaller than its AVTPDUs",
            Self::SensorIgnoresClassCDomain => {
                "tags its Class C sensor stream priority 6 and VLAN 2, whatever its Domain declares"
            }
            Self::NoClassCFallback => {
                "keeps its control stream in Class C after only Listener Asking Failed comes back"
            }
            Self::ControllerIgnoresClassCDomain => {
                "tags its Class C control stream priority 6 and VLAN 2, whatever its Domain declares"
            }
            Self::SensorSendsOnChange => {
                "sends its 250 Hz sensor stream only when the values change"
            }
            Self::ClusterCountChanges => "sends three joint temperatures now and then, else two",
            Self::SensorRateOver4khz => "gives its event cluster a highest event rate of 8 kHz",
            Self::OversizedSensorAvtpdu => "sends sensor AVTPDUs of over 676 octets",
            Self::SetpointSkipsCycles => "skips every fifth control cycle in its setpoint stream",
            Self::SetpointNan => "sends a NaN joint position now and then",
            Self::SetpointCountChanges => "sends seven joint positions now and then, else six",
            Self::ControlStream5Hz => "sends its control stream at 5 Hz",
            Self::ControllerFrameSizeShort => {
                "declares a MaxFrameSize 8 octets smaller than its control AVTPDUs"
            }
            Self::OversizedControlAvtpdu => "sends setpoint AVTPDUs of over 676 octets",
            Self::ControlStreamUnmapped => {
                "describes its control stream with no SENSOR_CLUSTER and no mapping"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::LocalGpcMsgId
            | Self::PresentationAtDeparture
            | Self::NoClassCFallback
            | Self::ControllerIgnoresClassCDomain
            | Self::SetpointSkipsCycles
            | Self::SetpointNan
            | Self::SetpointCountChanges
            | Self::ControlStream5Hz
            | Self::ControllerFrameSizeShort
            | Self::OversizedControlAvtpdu
            | Self::ControlStreamUnmapped => controller_pics(),
            Self::InputClusterFormatZero => listener_pics(),
            _ => sensor_talker_pics(),
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::OversizedSensorAvtpdu | Self::OversizedControlAvtpdu => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }
}

/// The module's own fault, if the fault is one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<TscfFault> {
    match fault {
        Some(Fault::Tscf(fault)) => Some(fault),
        _ => None,
    }
}

/// A static stream that its entity model describes.
fn described(stream_id: u64, destination: [u8; 6], descriptor_index: u16) -> StaticStream {
    StaticStream {
        described: true,
        ..StaticStream::new(stream_id, MacAddress(destination), descriptor_index)
    }
}

/// The sensor streams of the sensor talker sample: its IMU at 500 Hz,
/// and its force/torque sensor and temperatures at 250 Hz.
fn sensor_streams() -> Vec<StaticStream> {
    vec![
        described(
            0x0200_5e10_0002_0001,
            [0x03, 0x00, 0x5e, 0x53, 0x00, 0x01],
            0,
        ),
        described(
            0x0200_5e10_0002_0002,
            [0x03, 0x00, 0x5e, 0x53, 0x00, 0x02],
            1,
        ),
    ]
}

/// The event stream of the sensor talker sample: its gripper's contact.
fn event_streams() -> Vec<StaticStream> {
    vec![described(
        0x0200_5e10_0002_0003,
        [0x03, 0x00, 0x5e, 0x53, 0x00, 0x03],
        2,
    )]
}

/// The setpoint stream of the motion controller sample: the joint
/// positions and velocities of its actuator group.
fn setpoint_streams() -> Vec<StaticStream> {
    vec![described(
        0x0200_5e10_0003_0001,
        [0x03, 0x00, 0x5e, 0x54, 0x00, 0x01],
        1,
    )]
}

/// The reserved stream outputs of a TSCF talker, by class: one that
/// feeds a control loop in Class C, and the others.
fn reserved_streams(classes: &[SrClass]) -> StreamsPics {
    StreamsPics {
        outputs: classes
            .iter()
            .map(|class| StreamPortPics {
                class: Some(*class),
                format: String::new(),
            })
            .collect(),
        ..StreamsPics::default()
    }
}

/// A sensor talker, with two static sensor streams, and two reserved
/// ones: a force/torque stream that feeds a control loop, in Class C,
/// and a temperature stream in Class B.
pub(crate) fn sensor_talker_pics() -> Pics {
    let mut robotics = robot_settings();
    robotics.sensor_streams = sensor_streams();
    robotics.event_streams = event_streams();
    Pics {
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("robotics_tscf", "1.0-draft"),
        ],
        roles: [Role::SensorTalker].into(),
        robotics,
        sr_classes: [SrClass::A, SrClass::B, SrClass::C].into(),
        streams: reserved_streams(&[SrClass::C, SrClass::B]),
        ..Pics::default()
    }
}

/// A motion controller that sends a control stream of `ACF_GPC`
/// messages, the robotics command stream, and a setpoint stream, both
/// static, and a reserved control stream in Class C.
pub(crate) fn controller_pics() -> Pics {
    let mut robotics = robot_settings();
    robotics.command_stream.described = true;
    robotics.setpoint_streams = setpoint_streams();
    Pics {
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("robotics_tscf", "1.0-draft"),
        ],
        roles: [Role::MotionController].into(),
        robotics,
        working_clock: true,
        gptp: crate::robotics::grandmaster_gptp(),
        sr_classes: [SrClass::A, SrClass::B, SrClass::C].into(),
        streams: reserved_streams(&[SrClass::C]),
        ..Pics::default()
    }
}

/// An actuator listener that takes joint position and velocity
/// setpoints.
pub(crate) fn listener_pics() -> Pics {
    Pics {
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("robotics_tscf", "1.0-draft"),
        ],
        roles: [Role::Actuator].into(),
        robotics: robot_settings(),
        ..Pics::default()
    }
}

pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![sensor_talker_pics(), controller_pics(), listener_pics()]
}

/// What a cluster of the sensor talker measures, which sets its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measures {
    Acceleration,
    AngularVelocity,
    Orientation,
    ForceTorque,
    Temperatures,
    Contact,
    Torques,
}

/// One cluster of the sensor talker: its value format, its stream and
/// signal, and its rate.
struct ClusterPlan {
    name: &'static str,
    measures: Measures,
    format: usize,
    stream: usize,
    signal: u8,
    rate: u32,
}

/// The sensor talker's clusters, in SENSOR_CLUSTER index order.
const CLUSTERS: [ClusterPlan; 6] = [
    ClusterPlan {
        name: "torso acceleration",
        measures: Measures::Acceleration,
        format: 0,
        stream: 0,
        signal: 0,
        rate: 500,
    },
    ClusterPlan {
        name: "torso angular velocity",
        measures: Measures::AngularVelocity,
        format: 1,
        stream: 0,
        signal: 1,
        rate: 500,
    },
    ClusterPlan {
        name: "torso orientation",
        measures: Measures::Orientation,
        format: 2,
        stream: 0,
        signal: 2,
        rate: 500,
    },
    ClusterPlan {
        name: "left wrist force/torque",
        measures: Measures::ForceTorque,
        format: 4,
        stream: 1,
        signal: 0,
        rate: 250,
    },
    ClusterPlan {
        name: "left arm joint temperatures",
        measures: Measures::Temperatures,
        format: 9,
        stream: 1,
        signal: 1,
        rate: 250,
    },
    ClusterPlan {
        name: "left gripper contact",
        measures: Measures::Contact,
        format: 8,
        stream: 2,
        signal: 0,
        rate: 1_000,
    },
];

/// The cluster the oversized-sensor-avtpdu fault adds to the 250 Hz
/// stream.
const TORQUES: ClusterPlan = ClusterPlan {
    name: "left arm joint torques",
    measures: Measures::Torques,
    format: 7,
    stream: 1,
    signal: 2,
    rate: 250,
};

/// The sensor talker's clusters, with its fault's.
fn cluster_plans(fault: Option<TscfFault>) -> Vec<&'static ClusterPlan> {
    let mut plans: Vec<&'static ClusterPlan> = CLUSTERS.iter().collect();
    if fault == Some(TscfFault::OversizedSensorAvtpdu) {
        plans.push(&TORQUES);
    }
    plans
}

/// The rate of each sensor stream, in hertz.
const STREAM_RATES: [u32; 2] = [500, 250];

/// The time the sensor streams' `avtp_timestamp` adds to the acquisition
/// time: their maximum transit time.
const SENSOR_TRANSIT: Nanos = 2 * MILLISECOND;

/// The largest count of values a cluster's message carries.
const MOST_VALUES: usize = 128;

/// The descriptors of the TSCF roles a PICS claims: STREAM_OUTPUTs,
/// STREAM_PORT_OUTPUT, SENSOR_CLUSTERs and SENSOR_MAP for a sensor talker
/// and for a motion controller; STREAM_INPUT, STREAM_PORT_INPUT,
/// SENSOR_CLUSTERs and SENSOR_MAP for an actuator listener.
pub(crate) fn descriptors(pics: &Pics, fault: Option<Fault>) -> Vec<(u16, u16, Vec<u8>)> {
    let fault = self::fault(fault);
    let mut out = Vec::new();
    if !pics.claims("robotics_tscf") {
        return out;
    }
    if pics.has_role(Role::SensorTalker) {
        let mut format = TscfFormat::single(ACF_SENSOR);
        if fault == Some(TscfFault::FormatTwoTypes) {
            format |= (0x80 | u64::from(ACF_GPC)) << 8;
        }
        let output = DescriptorType::STREAM_OUTPUT.0;
        for (index, name) in [
            (0, "IMU, 500 Hz"),
            (1, "arm, 250 Hz"),
            (2, "contact events"),
        ] {
            out.push((
                output,
                index,
                stream_descriptor(output, index, name, format),
            ));
        }
        let plans = cluster_plans(fault);
        let port = DescriptorType::STREAM_PORT_OUTPUT.0;
        let count = plans.len() as u16;
        out.push((port, 0, stream_port_descriptor(port, 0, (0, count), (0, 1))));
        for (index, plan) in plans.iter().enumerate() {
            let eui48 = VALUE_FORMATS[plan.format].id;
            let mut cluster_format = ClusterFormat::vendor(eui48);
            if fault == Some(TscfFault::ClusterFormatNotVendor) {
                cluster_format &= 0x0000_ffff_ffff_ffff;
            }
            let rate = if plan.measures == Measures::Contact
                && fault == Some(TscfFault::SensorRateOver4khz)
            {
                8_000
            } else {
                plan.rate
            };
            out.push(cluster(index as u16, plan.name, cluster_format, rate));
        }
        let mappings: Vec<SensorMapping> = plans
            .iter()
            .enumerate()
            .map(|(index, plan)| SensorMapping {
                stream_index: plan.stream as u16,
                stream_signal: u16::from(plan.signal),
                cluster_offset: index as u16,
            })
            .collect();
        out.push((
            DescriptorType::SENSOR_MAP.0,
            0,
            encode_sensor_map(0, &mappings),
        ));
    } else if pics.has_role(Role::MotionController) {
        out.extend(controller_descriptors(pics, fault));
    }
    if pics.has_role(Role::Actuator) && !pics.claims("robotics") {
        let input = DescriptorType::STREAM_INPUT.0;
        let format = TscfFormat::single(ACF_SENSOR);
        out.push((input, 0, stream_descriptor(input, 0, "setpoints", format)));
        let port = DescriptorType::STREAM_PORT_INPUT.0;
        out.push((port, 0, stream_port_descriptor(port, 0, (0, 2), (0, 1))));
        for (index, (name, format_index)) in [("joint position", 5), ("joint velocity", 6)]
            .into_iter()
            .enumerate()
        {
            let cluster_format = if fault == Some(TscfFault::InputClusterFormatZero) {
                0
            } else {
                ClusterFormat::vendor(VALUE_FORMATS[format_index].id)
            };
            out.push(cluster(index as u16, name, cluster_format, 1000));
        }
        let mappings = [0u16, 1].map(|signal| SensorMapping {
            stream_index: 0,
            stream_signal: signal,
            cluster_offset: signal,
        });
        out.push((
            DescriptorType::SENSOR_MAP.0,
            0,
            encode_sensor_map(0, &mappings),
        ));
    }
    out
}

/// The motion controller's control stream as its fault sets it: the
/// control cycle it sends at.
pub(crate) fn control_cycle(pics: &Pics, fault: Option<Fault>) -> Nanos {
    if self::fault(fault) == Some(TscfFault::ControlStream5Hz) {
        200 * MILLISECOND
    } else {
        pics.robotics.cycle_period()
    }
}

/// A rate in hertz of a period.
fn rate_of(period: Nanos) -> u32 {
    u32::try_from(SECOND / period.max(1)).unwrap_or(u32::MAX)
}

/// A motion controller's descriptors: its control stream of `ACF_GPC`,
/// with one cluster named by its `gpc_msg_id` on signal 0, and each
/// setpoint stream of `ACF_SENSOR`, with clusters of joint positions and
/// velocities on signals 0 and 1.
fn controller_descriptors(pics: &Pics, fault: Option<TscfFault>) -> Vec<(u16, u16, Vec<u8>)> {
    let output = DescriptorType::STREAM_OUTPUT.0;
    let mut out = Vec::new();
    let mut clusters = Vec::new();
    let mut mappings = Vec::new();
    let cycle_rate = rate_of(pics.robotics.cycle_period());
    if pics.robotics.command_stream.id().is_some() {
        let index = pics.robotics.command_stream.descriptor_index;
        let format = TscfFormat::single(ACF_GPC);
        out.push((
            output,
            index,
            stream_descriptor(output, index, "control", format),
        ));
        if fault != Some(TscfFault::ControlStreamUnmapped) {
            let rate = rate_of(control_cycle(pics, fault.map(Fault::Tscf)));
            clusters.push(("joint commands", ClusterFormat::vendor(GPC_MSG_ID), rate));
            mappings.push((index, 0));
        }
    }
    for stream in &pics.robotics.setpoint_streams {
        let index = stream.descriptor_index;
        let format = TscfFormat::single(ACF_SENSOR);
        out.push((
            output,
            index,
            stream_descriptor(output, index, "setpoints", format),
        ));
        for (signal, name, format_index) in [(0, "joint position", 5), (1, "joint velocity", 6)] {
            let format = ClusterFormat::vendor(VALUE_FORMATS[format_index].id);
            clusters.push((name, format, cycle_rate));
            mappings.push((index, signal));
        }
    }
    let port = DescriptorType::STREAM_PORT_OUTPUT.0;
    let count = clusters.len() as u16;
    out.push((port, 0, stream_port_descriptor(port, 0, (0, count), (0, 1))));
    for (index, (name, format, rate)) in clusters.into_iter().enumerate() {
        out.push(cluster(index as u16, name, format, rate));
    }
    let mappings: Vec<SensorMapping> = mappings
        .into_iter()
        .enumerate()
        .map(|(offset, (stream_index, signal))| SensorMapping {
            stream_index,
            stream_signal: signal,
            cluster_offset: offset as u16,
        })
        .collect();
    out.push((
        DescriptorType::SENSOR_MAP.0,
        0,
        encode_sensor_map(0, &mappings),
    ));
    out
}

/// A SENSOR_CLUSTER descriptor of one format.
fn cluster(index: u16, name: &str, format: u64, rate: u32) -> (u16, u16, Vec<u8>) {
    let descriptor = SensorCluster {
        index,
        object_name: name.to_owned(),
        current_format: format,
        current_sampling_rate: rate,
        formats: vec![format],
    };
    (DescriptorType::SENSOR_CLUSTER.0, index, descriptor.encode())
}

/// The sensor talker's streams and the motion controller's setpoint
/// streams, from its PICS.
pub(crate) struct SensorTalker {
    fault: Option<TscfFault>,
    streams: Vec<(u64, MacAddress)>,
    /// When each stream sends next, none before power-on.
    next: Vec<Option<Nanos>>,
    sequence: Vec<u8>,
    /// How many sample instants each stream has had.
    instants: Vec<u64>,
    /// The motion controller's setpoint streams.
    setpoints: Vec<(u64, MacAddress)>,
    /// Its control cycle.
    cycle: Nanos,
    /// When the setpoint streams send next, none before power-on.
    next_setpoint: Option<Nanos>,
    /// How many control cycles have passed.
    cycles: u64,
    setpoint_sequence: u8,
}

impl SensorTalker {
    pub(crate) fn for_pics(pics: &Pics, fault: Option<Fault>) -> Self {
        let active = pics.claims("robotics_tscf") && pics.has_role(Role::SensorTalker);
        let streams: Vec<(u64, MacAddress)> = if active {
            let configured = if pics.robotics.sensor_streams.is_empty() {
                sensor_streams()
            } else {
                pics.robotics.sensor_streams.clone()
            };
            configured
                .iter()
                .take(STREAM_RATES.len())
                .filter_map(|stream| Some((stream.id()?, stream.destination_mac()?)))
                .collect()
        } else {
            Vec::new()
        };
        let controller = pics.claims("robotics_tscf") && pics.has_role(Role::MotionController);
        let setpoints: Vec<(u64, MacAddress)> = if controller {
            pics.robotics
                .setpoint_streams
                .iter()
                .filter_map(|stream| Some((stream.id()?, stream.destination_mac()?)))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            fault: self::fault(fault),
            next: vec![None; streams.len()],
            sequence: vec![0; streams.len()],
            instants: vec![0; streams.len()],
            streams,
            setpoints,
            cycle: pics.robotics.cycle_period(),
            next_setpoint: None,
            cycles: 0,
            setpoint_sequence: 0,
        }
    }
}

/// Whether the control stream carries a local `gpc_msg_id`.
pub(crate) fn local_gpc_msg_id(fault: Option<Fault>) -> bool {
    self::fault(fault) == Some(TscfFault::LocalGpcMsgId)
}

/// Whether the control stream's presentation time is when it leaves.
pub(crate) fn presentation_at_departure(fault: Option<Fault>) -> bool {
    self::fault(fault) == Some(TscfFault::PresentationAtDeparture)
}

/// The values of a cluster at a sample instant, at a time in seconds
/// since power-on.
fn cluster_values(
    plan: &ClusterPlan,
    fault: Option<TscfFault>,
    instant: u64,
    time: f64,
) -> Vec<f32> {
    let angle = (time * 0.5) as f32;
    match plan.measures {
        Measures::Acceleration => vec![0.02, -0.01, 9.81],
        Measures::AngularVelocity => vec![0.0, 0.0, 0.5],
        Measures::Orientation => vec![(angle / 2.0).cos(), 0.0, 0.0, (angle / 2.0).sin()],
        Measures::ForceTorque => vec![1.5, -0.25, 12.0, 0.01, 0.02, -0.03],
        Measures::Temperatures => match fault {
            Some(TscfFault::OversizedSensorAvtpdu) => {
                let mut values = vec![31.5; MOST_VALUES];
                values[1] = f32::NAN;
                values
            }
            Some(TscfFault::ClusterCountChanges) if instant % 10 == 5 => {
                vec![31.5, f32::NAN, 30.0]
            }
            _ => vec![31.5, f32::NAN],
        },
        Measures::Contact => vec![0.0],
        Measures::Torques => vec![0.5; MOST_VALUES],
    }
}

/// A message's values written as the DUT writes them, faults included.
fn message(fault: Option<TscfFault>, signal: u8, acquired: u64, values: &[f32]) -> SensorMessage {
    let mut message = SensorMessage::new(signal, acquired, values);
    if fault == Some(TscfFault::LittleEndianValues) {
        message.data = values
            .iter()
            .flat_map(|value| value.to_bits().to_le_bytes())
            .collect();
    }
    if fault == Some(TscfFault::SignallingNanMissing) {
        for (index, value) in values.iter().enumerate() {
            if value.is_nan() {
                message.data[index * 4..index * 4 + 4]
                    .copy_from_slice(&0x7f80_0001u32.to_be_bytes());
            }
        }
    }
    if fault == Some(TscfFault::AcquisitionTimeInvalid) {
        message.mtv = false;
    }
    message
}

/// The joint positions and velocities of one control cycle, faults
/// included.
fn setpoint_values(fault: Option<TscfFault>, cycle: u64, time: f64) -> [Vec<f32>; 2] {
    let joints = match fault {
        Some(TscfFault::OversizedControlAvtpdu) => MOST_VALUES,
        Some(TscfFault::SetpointCountChanges) if cycle % 10 == 5 => 7,
        _ => 6,
    };
    let mut positions: Vec<f32> = (0..joints)
        .map(|joint| 0.1 * joint as f32 + (time * 0.5).sin() as f32 * 0.2)
        .collect();
    let velocities: Vec<f32> = (0..joints)
        .map(|_| (time * 0.5).cos() as f32 * 0.1)
        .collect();
    if fault == Some(TscfFault::SetpointNan) && cycle % 50 == 25 {
        positions[2] = f32::NAN;
    }
    [positions, velocities]
}

impl FaultyDut {
    pub(crate) fn tscf_poll_timeout(&self) -> Option<Nanos> {
        let talker = &self.tscf;
        let sensors = talker.next.iter().map(|next| next.unwrap_or(0)).min();
        let setpoints = (!talker.setpoints.is_empty()).then(|| talker.next_setpoint.unwrap_or(0));
        crate::earliest(sensors, setpoints)
    }

    pub(crate) fn handle_tscf_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        for stream in 0..self.tscf.streams.len() {
            match self.tscf.next[stream] {
                None => self.tscf.next[stream] = Some(now),
                Some(next) if next > now => continue,
                Some(_) => {}
            }
            let instant = self.tscf.instants[stream];
            self.tscf.instants[stream] = instant + 1;
            let on_change_only =
                self.tscf.fault == Some(TscfFault::SensorSendsOnChange) && stream == 1;
            if !on_change_only || instant.is_multiple_of(25) {
                self.send_sensor_sample(now, stream, instant, out);
            }
            let period = Nanos::from(1_000_000_000 / STREAM_RATES[stream]);
            let next = self.tscf.next[stream].unwrap_or(now) + period;
            self.tscf.next[stream] = Some(next.max(now + 1));
        }
        if !self.tscf.setpoints.is_empty() {
            match self.tscf.next_setpoint {
                None => self.tscf.next_setpoint = Some(now),
                Some(next) if next > now => return,
                Some(_) => {}
            }
            let cycle = self.tscf.cycles;
            self.tscf.cycles = cycle + 1;
            let skipped = self.tscf.fault == Some(TscfFault::SetpointSkipsCycles) && cycle % 5 == 4;
            if !skipped {
                self.send_setpoints(now, cycle, out);
            }
            let next = self.tscf.next_setpoint.unwrap_or(now) + self.tscf.cycle;
            self.tscf.next_setpoint = Some(next.max(now + 1));
        }
    }

    /// One sample instant of a sensor stream: one AVTPDU, one message per
    /// cluster, or one AVTPDU per cluster with the split fault.
    fn send_sensor_sample(
        &mut self,
        now: Nanos,
        stream: usize,
        instant: u64,
        out: &mut Vec<Emission>,
    ) {
        let fault = self.tscf.fault;
        let acquired = self.local(now) - 100 * tslan_cert_engine::MICROSECOND;
        let seconds = now as f64 * 1e-9;
        let messages: Vec<SensorMessage> = cluster_plans(fault)
            .into_iter()
            .filter(|plan| plan.stream == stream)
            .map(|plan| {
                message(
                    fault,
                    plan.signal,
                    acquired as u64,
                    &cluster_values(plan, fault, instant, seconds),
                )
            })
            .collect();
        let groups: Vec<Vec<SensorMessage>> = if fault == Some(TscfFault::SplitSampleInstant) {
            messages.into_iter().map(|message| vec![message]).collect()
        } else {
            vec![messages]
        };
        let (stream_id, destination) = self.tscf.streams[stream];
        let timestamp = if fault == Some(TscfFault::PresentationIsAcquisition) {
            acquired
        } else {
            acquired + SENSOR_TRANSIT
        };
        for group in groups {
            let sequence = self.tscf.sequence[stream];
            self.tscf.sequence[stream] = sequence.wrapping_add(1);
            let mut header = ControlHeader::tscf(
                stream_id,
                sequence,
                Some(timestamp.rem_euclid(1 << 32) as u32),
            );
            header.stream_valid = fault != Some(TscfFault::SensorStreamInvalid);
            let mut acf: Vec<u8> = group.iter().flat_map(SensorMessage::encode).collect();
            if fault == Some(TscfFault::MixedMessageTypes) {
                acf.extend(robotics::gpc_message(
                    [0x0e, 0x00, 0x00, 0x00, 0x00, 0x01],
                    &[0; 4],
                ));
            }
            self.push_tscf(destination, header.encode(&acf), out);
        }
    }

    /// One control cycle of each setpoint stream, presented a control
    /// cycle ahead on the Working Clock, its messages without
    /// acquisition times.
    fn send_setpoints(&mut self, now: Nanos, cycle: u64, out: &mut Vec<Emission>) {
        let fault = self.tscf.fault;
        let presentation = self.robot_time_at_local(self.local(now)) + self.tscf.cycle;
        let values = setpoint_values(fault, cycle, now as f64 * 1e-9);
        for (stream_id, destination) in self.tscf.setpoints.clone() {
            let sequence = self.tscf.setpoint_sequence;
            self.tscf.setpoint_sequence = sequence.wrapping_add(1);
            let header = ControlHeader::tscf(
                stream_id,
                sequence,
                Some(presentation.rem_euclid(1 << 32) as u32),
            );
            let acf: Vec<u8> = values
                .iter()
                .enumerate()
                .flat_map(|(signal, values)| {
                    let mut message = SensorMessage::new(signal as u8, 0, values);
                    message.mtv = false;
                    message.encode()
                })
                .collect();
            self.push_tscf(destination, header.encode(&acf), out);
        }
    }

    /// Sends a TSCF AVTPDU at priority 6 on VLAN 2.
    fn push_tscf(&self, destination: MacAddress, avtpdu: Vec<u8>, out: &mut Vec<Emission>) {
        let tag = Tag {
            priority: 6,
            vid: 2,
        };
        let frame: Frame = robotics::avtp_frame(destination, self.mac, Some(tag), avtpdu);
        out.push(Emission {
            port: 0,
            frame,
            delay: 0,
            token: None,
        });
    }
}
