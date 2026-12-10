//! The DUT's Robotics TSCF Streams Profile roles: a sensor talker that
//! sends two static sensor streams, one per rate, and the entity model
//! items of a sensor talker and of an actuator listener: TSCF stream
//! formats, SENSOR_CLUSTERs and SENSOR_MAPs (§7).
//!
//! The sensor talker samples an IMU (acceleration, angular velocity and
//! orientation) at 500 Hz, and a wrist force/torque sensor and two joint
//! temperatures at 250 Hz, the second of which it cannot read and sends
//! as a quiet NaN (§3.1). Its timestamps are on the DUT's own clock.
//!
//! The sensor talker and the motion controller samples also list stream
//! outputs that MSRP reserves, whose classes `tscf_srp` picks (§5).

use ::atdecc::DescriptorType;
use tslan_cert_engine::pics::{Pics, Role, SrClass, StaticStream, StreamPortPics, StreamsPics};
use tslan_cert_engine::robotics::{self, ACF_GPC, ACF_SENSOR, ControlHeader, Tag};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::tscf::{
    ClusterFormat, SensorCluster, SensorMapping, SensorMessage, TscfFormat, VALUE_FORMATS,
    encode_sensor_map,
};
use tslan_cert_engine::{Frame, MILLISECOND, MacAddress, Nanos};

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
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::LocalGpcMsgId
            | Self::PresentationAtDeparture
            | Self::NoClassCFallback
            | Self::ControllerIgnoresClassCDomain => controller_pics(),
            Self::InputClusterFormatZero => listener_pics(),
            _ => sensor_talker_pics(),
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

/// The sensor streams of the sensor talker sample: its IMU at 500 Hz,
/// and its force/torque sensor and temperatures at 250 Hz.
fn sensor_streams() -> Vec<StaticStream> {
    vec![
        StaticStream::new(
            0x0200_5e10_0002_0001,
            MacAddress([0x03, 0x00, 0x5e, 0x53, 0x00, 0x01]),
            0,
        ),
        StaticStream::new(
            0x0200_5e10_0002_0002,
            MacAddress([0x03, 0x00, 0x5e, 0x53, 0x00, 0x02]),
            1,
        ),
    ]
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
/// messages: the robotics command stream, and a reserved control stream
/// in Class C.
pub(crate) fn controller_pics() -> Pics {
    Pics {
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("robotics_tscf", "1.0-draft"),
        ],
        roles: [Role::MotionController].into(),
        robotics: robot_settings(),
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

/// One cluster of the sensor talker: its value format, its stream and
/// signal, and its rate.
struct ClusterPlan {
    name: &'static str,
    format: usize,
    stream: usize,
    signal: u8,
    rate: u32,
}

/// The sensor talker's clusters, in SENSOR_CLUSTER index order.
const CLUSTERS: [ClusterPlan; 5] = [
    ClusterPlan {
        name: "torso acceleration",
        format: 0,
        stream: 0,
        signal: 0,
        rate: 500,
    },
    ClusterPlan {
        name: "torso angular velocity",
        format: 1,
        stream: 0,
        signal: 1,
        rate: 500,
    },
    ClusterPlan {
        name: "torso orientation",
        format: 2,
        stream: 0,
        signal: 2,
        rate: 500,
    },
    ClusterPlan {
        name: "left wrist force/torque",
        format: 4,
        stream: 1,
        signal: 0,
        rate: 250,
    },
    ClusterPlan {
        name: "left arm joint temperatures",
        format: 9,
        stream: 1,
        signal: 1,
        rate: 250,
    },
];

/// The rate of each sensor stream, in hertz.
const STREAM_RATES: [u32; 2] = [500, 250];

/// The time the sensor streams' `avtp_timestamp` adds to the acquisition
/// time: their maximum transit time.
const SENSOR_TRANSIT: Nanos = 2 * MILLISECOND;

/// The descriptors of the TSCF roles a PICS claims: STREAM_OUTPUTs,
/// STREAM_PORT_OUTPUT, SENSOR_CLUSTERs and SENSOR_MAP for a sensor talker;
/// STREAM_INPUT, STREAM_PORT_INPUT, SENSOR_CLUSTERs and SENSOR_MAP for an
/// actuator listener.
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
        out.push((
            output,
            0,
            stream_descriptor(output, 0, "IMU, 500 Hz", format),
        ));
        out.push((
            output,
            1,
            stream_descriptor(output, 1, "arm, 250 Hz", format),
        ));
        let port = DescriptorType::STREAM_PORT_OUTPUT.0;
        out.push((port, 0, stream_port_descriptor(port, 0, (0, 5), (0, 1))));
        for (index, plan) in CLUSTERS.iter().enumerate() {
            let eui48 = VALUE_FORMATS[plan.format].id;
            let mut cluster_format = ClusterFormat::vendor(eui48);
            if fault == Some(TscfFault::ClusterFormatNotVendor) {
                cluster_format &= 0x0000_ffff_ffff_ffff;
            }
            out.push(cluster(index as u16, plan.name, cluster_format, plan.rate));
        }
        let mappings: Vec<SensorMapping> = CLUSTERS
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

/// The sensor talker's streams, from its PICS.
pub(crate) struct SensorTalker {
    fault: Option<TscfFault>,
    streams: Vec<(u64, MacAddress)>,
    /// When each stream sends next, none before power-on.
    next: Vec<Option<Nanos>>,
    sequence: Vec<u8>,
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
        Self {
            fault: self::fault(fault),
            next: vec![None; streams.len()],
            sequence: vec![0; streams.len()],
            streams,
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

/// The values of a cluster at a time, in seconds since power-on.
fn cluster_values(cluster: usize, time: f64) -> Vec<f32> {
    let angle = (time * 0.5) as f32;
    match cluster {
        0 => vec![0.02, -0.01, 9.81],
        1 => vec![0.0, 0.0, 0.5],
        2 => vec![(angle / 2.0).cos(), 0.0, 0.0, (angle / 2.0).sin()],
        3 => vec![1.5, -0.25, 12.0, 0.01, 0.02, -0.03],
        _ => vec![31.5, f32::NAN],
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

impl FaultyDut {
    pub(crate) fn tscf_poll_timeout(&self) -> Option<Nanos> {
        let talker = &self.tscf;
        if talker.streams.is_empty() {
            return None;
        }
        talker.next.iter().map(|next| next.unwrap_or(0)).min()
    }

    pub(crate) fn handle_tscf_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        for stream in 0..self.tscf.streams.len() {
            match self.tscf.next[stream] {
                None => self.tscf.next[stream] = Some(now),
                Some(next) if next > now => continue,
                Some(_) => {}
            }
            self.send_sensor_sample(now, stream, out);
            let period = Nanos::from(1_000_000_000 / STREAM_RATES[stream]);
            let next = self.tscf.next[stream].unwrap_or(now) + period;
            self.tscf.next[stream] = Some(next.max(now + 1));
        }
    }

    /// One sample instant of a sensor stream: one AVTPDU, one message per
    /// cluster, or one AVTPDU per cluster with the split fault.
    fn send_sensor_sample(&mut self, now: Nanos, stream: usize, out: &mut Vec<Emission>) {
        let fault = self.tscf.fault;
        let acquired = self.local(now) - 100 * tslan_cert_engine::MICROSECOND;
        let seconds = now as f64 * 1e-9;
        let messages: Vec<SensorMessage> = CLUSTERS
            .iter()
            .enumerate()
            .filter(|(_, plan)| plan.stream == stream)
            .map(|(index, plan)| {
                message(
                    fault,
                    plan.signal,
                    acquired as u64,
                    &cluster_values(index, seconds),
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
            let tag = Tag {
                priority: 6,
                vid: 2,
            };
            let frame: Frame =
                robotics::avtp_frame(destination, self.mac, Some(tag), header.encode(&acf));
            out.push(Emission {
                port: 0,
                frame,
                delay: 0,
                token: None,
            });
        }
    }
}
