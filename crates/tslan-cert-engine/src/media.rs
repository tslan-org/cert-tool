//! What the media tests read of the DUT through its ATDECC entity: its
//! stream inputs and outputs with the formats each supports, and the frame
//! rate of each VIDEO_CLUSTER.
//!
//! The commands are [`Atdecc`]'s, and the units, clusters and maps are in
//! [`media_model`](crate::media_model). The checks on what is read are in
//! [`media_audio`](crate::media_audio) and
//! [`media_video`](crate::media_video).

use atdecc::descriptor::{DescriptorType, SamplingRate, StreamDescriptor, StreamFlags};
use atdecc::stream_format::StreamFormat;

use crate::atdecc::{Atdecc, AtdeccError};
use crate::entity_model::read_summary;
use crate::{Harness, PortIndex};

/// The most stream inputs or outputs of one kind the tester reads.
const MOST_STREAMS: u16 = 64;

/// The most VIDEO_CLUSTER descriptors the tester asks the frame rate of.
const MOST_VIDEO_CLUSTERS: u16 = 16;

/// A stream input or output, as its descriptor describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaStream {
    /// STREAM_INPUT or STREAM_OUTPUT.
    pub descriptor_type: DescriptorType,
    pub index: u16,
    pub name: String,
    pub flags: StreamFlags,
    pub current_format: StreamFormat,
    /// The formats it supports, as its descriptor lists them.
    pub formats: Vec<StreamFormat>,
}

impl MediaStream {
    /// The stream as a STREAM_INPUT or STREAM_OUTPUT descriptor's octets
    /// describe it.
    pub fn from_descriptor(bytes: &[u8]) -> Option<Self> {
        let descriptor = StreamDescriptor::decode(bytes).ok()?;
        Some(Self {
            descriptor_type: descriptor.descriptor_type,
            index: descriptor.index,
            name: descriptor.object_name.to_owned(),
            flags: descriptor.stream_flags,
            current_format: descriptor.current_format,
            formats: descriptor.formats().collect(),
        })
    }

    pub fn is_input(&self) -> bool {
        self.descriptor_type == DescriptorType::STREAM_INPUT
    }

    /// Whether it carries video: its current format or one it supports
    /// is a video format.
    pub fn is_video(&self) -> bool {
        self.current_format.is_video() || self.formats.iter().any(|format| format.is_video())
    }

    /// Whether it carries audio: its current format or one it supports is
    /// AAF or IEC 61883-6.
    pub fn is_audio(&self) -> bool {
        self.current_format.channels().is_some()
            || self
                .formats
                .iter()
                .any(|format| format.channels().is_some())
    }

    /// "STREAM_OUTPUT 0", for messages.
    pub fn label(&self) -> String {
        let kind = if self.is_input() {
            "STREAM_INPUT"
        } else {
            "STREAM_OUTPUT"
        };
        format!("{kind} {}", self.index)
    }
}

/// The DUT's streams in its current configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaModel {
    /// The current configuration.
    pub configuration: u16,
    /// How many descriptors of each top level type it has.
    pub counts: Vec<(DescriptorType, u16)>,
    pub inputs: Vec<MediaStream>,
    pub outputs: Vec<MediaStream>,
}

impl MediaModel {
    /// How many descriptors of `descriptor_type` the configuration has.
    pub fn count(&self, descriptor_type: DescriptorType) -> u16 {
        self.counts
            .iter()
            .find(|(counted, _)| *counted == descriptor_type)
            .map_or(0, |(_, count)| *count)
    }

    /// Its stream inputs (`true`) or outputs.
    pub fn streams(&self, input: bool) -> &[MediaStream] {
        if input { &self.inputs } else { &self.outputs }
    }
}

/// Reads the DUT's streams: its ENTITY descriptor for the current
/// configuration, that CONFIGURATION for its descriptor counts, then each
/// STREAM_INPUT and STREAM_OUTPUT.
pub fn read_model(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<MediaModel, AtdeccError> {
    let summary = read_summary(atdecc, harness, port)?;
    let configuration = summary.configuration;
    let mut model = MediaModel {
        configuration,
        counts: summary.counts,
        ..MediaModel::default()
    };
    for (descriptor_type, input) in [
        (DescriptorType::STREAM_INPUT, true),
        (DescriptorType::STREAM_OUTPUT, false),
    ] {
        let count = model.count(descriptor_type).min(MOST_STREAMS);
        for index in 0..count {
            let bytes =
                atdecc.read_descriptor(harness, port, configuration, descriptor_type, index)?;
            let stream = MediaStream::from_descriptor(&bytes)
                .ok_or(AtdeccError::Malformed("READ_DESCRIPTOR"))?;
            if input {
                model.inputs.push(stream);
            } else {
                model.outputs.push(stream);
            }
        }
    }
    Ok(model)
}

/// The frame rate of each VIDEO_CLUSTER the DUT has, in order of index:
/// GET_SAMPLING_RATE of cluster 0, 1 and on, until the DUT answers that
/// there is no such descriptor.
pub fn video_cluster_rates(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<Vec<(u16, SamplingRate)>, AtdeccError> {
    let mut rates = Vec::new();
    for index in 0..MOST_VIDEO_CLUSTERS {
        match atdecc.sampling_rate(harness, port, DescriptorType::VIDEO_CLUSTER, index) {
            Ok(rate) => rates.push((index, rate)),
            Err(AtdeccError::Refused { status, .. })
                if status == atdecc::AemStatus::NO_SUCH_DESCRIPTOR.0 =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(rates)
}

/// A sampling rate in hertz, its pull applied (IEEE 1722.1-2021, 7.3.1):
/// 30 with a pull of 1 is 29.97.
pub fn sampling_rate_hertz(rate: SamplingRate) -> f64 {
    let base = f64::from(rate.base_frequency());
    match rate.pull() {
        1 => base / 1.001,
        2 => base * 1.001,
        3 => base * 24.0 / 25.0,
        4 => base * 25.0 / 24.0,
        5 => base / 8.0,
        _ => base,
    }
}

/// The octets of a STREAM_INPUT or STREAM_OUTPUT descriptor (IEEE
/// 1722.1-2021, Table 7-8) from its descriptor_type field on, as a
/// simulated entity answers READ_DESCRIPTOR: clock domain 0, AVB_INTERFACE
/// 0, 2 ms of buffering, and `formats` after the fixed fields.
pub fn stream_descriptor(
    descriptor_type: DescriptorType,
    index: u16,
    name: &str,
    flags: StreamFlags,
    current: StreamFormat,
    formats: &[StreamFormat],
) -> Vec<u8> {
    const FORMATS_OFFSET: u16 = 132;
    let mut bytes = vec![0; usize::from(FORMATS_OFFSET) + 8 * formats.len()];
    bytes[0..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
    bytes[2..4].copy_from_slice(&index.to_be_bytes());
    let name = name.as_bytes();
    let length = name.len().min(64);
    bytes[4..4 + length].copy_from_slice(&name[..length]);
    // No localized description.
    bytes[68..70].copy_from_slice(&0xffffu16.to_be_bytes());
    bytes[72..74].copy_from_slice(&flags.0.to_be_bytes());
    bytes[74..82].copy_from_slice(&current.0.to_be_bytes());
    bytes[82..84].copy_from_slice(&FORMATS_OFFSET.to_be_bytes());
    let count = u16::try_from(formats.len()).unwrap_or(u16::MAX);
    bytes[84..86].copy_from_slice(&count.to_be_bytes());
    bytes[128..132].copy_from_slice(&2_000_000u32.to_be_bytes());
    for (slot, format) in formats.iter().enumerate() {
        let at = usize::from(FORMATS_OFFSET) + 8 * slot;
        bytes[at..at + 8].copy_from_slice(&format.0.to_be_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use atdecc::{AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus};

    use super::*;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};
    use crate::{Frame, MacAddress, Nanos};

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x42]);

    /// An entity with one stream output of two formats and one
    /// VIDEO_CLUSTER at 30 frames a second.
    struct Camera;

    fn descriptor(descriptor_type: DescriptorType, index: u16, length: usize) -> Vec<u8> {
        let mut bytes = vec![0; length];
        bytes[0..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
        bytes[2..4].copy_from_slice(&index.to_be_bytes());
        bytes
    }

    impl Camera {
        fn answer(command_type: AemCommandType, payload: &[u8]) -> (AemStatus, Vec<u8>) {
            let target = DescriptorType(u16::from_be_bytes([payload[0], payload[1]]));
            match command_type {
                AemCommandType::READ_DESCRIPTOR => {
                    let kind = DescriptorType(u16::from_be_bytes([payload[4], payload[5]]));
                    let mut answer = payload[..4].to_vec();
                    let bytes = match kind {
                        DescriptorType::ENTITY => descriptor(kind, 0, 312),
                        DescriptorType::CONFIGURATION => {
                            let mut bytes = descriptor(kind, 0, 78);
                            bytes[70..72].copy_from_slice(&1u16.to_be_bytes());
                            bytes[72..74].copy_from_slice(&74u16.to_be_bytes());
                            bytes[74..76]
                                .copy_from_slice(&DescriptorType::STREAM_OUTPUT.0.to_be_bytes());
                            bytes[76..78].copy_from_slice(&1u16.to_be_bytes());
                            bytes
                        }
                        DescriptorType::STREAM_OUTPUT => {
                            let mut bytes = descriptor(kind, 0, 148);
                            bytes[4..9].copy_from_slice(b"Video");
                            bytes[72..74].copy_from_slice(&StreamFlags::CLASS_B.0.to_be_bytes());
                            bytes[74..82].copy_from_slice(&0x0302_0080_0001_a05au64.to_be_bytes());
                            bytes[82..84].copy_from_slice(&132u16.to_be_bytes());
                            bytes[84..86].copy_from_slice(&2u16.to_be_bytes());
                            bytes[132..140]
                                .copy_from_slice(&0x0302_0080_0001_a05au64.to_be_bytes());
                            bytes[140..148]
                                .copy_from_slice(&0x0302_0100_0000_0000u64.to_be_bytes());
                            bytes
                        }
                        _ => return (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()),
                    };
                    answer.extend_from_slice(&bytes);
                    (AemStatus::SUCCESS, answer)
                }
                AemCommandType::GET_SAMPLING_RATE
                    if target == DescriptorType::VIDEO_CLUSTER && payload[2..4] == [0, 0] =>
                {
                    let mut answer = payload[..4].to_vec();
                    answer.extend_from_slice(&30u32.to_be_bytes());
                    (AemStatus::SUCCESS, answer)
                }
                AemCommandType::GET_SAMPLING_RATE => {
                    (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec())
                }
                AemCommandType::GET_STREAM_FORMAT => {
                    let mut answer = payload[..4].to_vec();
                    answer.extend_from_slice(&0x0302_0100_0000_0000u64.to_be_bytes());
                    (AemStatus::SUCCESS, answer)
                }
                _ => (AemStatus::NOT_IMPLEMENTED, payload.to_vec()),
            }
        }
    }

    impl SimDevice for Camera {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            DEVICE
        }

        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }

        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}

        fn handle_frame(
            &mut self,
            _now: Nanos,
            _port: PortIndex,
            frame: &Frame,
            out: &mut Vec<Emission>,
        ) {
            let mut emit = |destination, payload| {
                out.push(Emission {
                    port: 0,
                    frame: Frame {
                        destination,
                        source: DEVICE,
                        ethertype: crate::atdecc::ETHERTYPE,
                        payload,
                    },
                    delay: 100_000,
                    token: None,
                });
            };
            if let Ok(adpdu) = atdecc::Adpdu::decode(&frame.payload) {
                if adpdu.message_type == atdecc::AdpMessageType::ENTITY_DISCOVER {
                    let available = atdecc::Adpdu {
                        message_type: atdecc::AdpMessageType::ENTITY_AVAILABLE,
                        entity_id: atdecc::EntityId(0x42),
                        ..atdecc::Adpdu::default()
                    };
                    emit(
                        crate::atdecc::ADP_DESTINATION,
                        available.to_bytes().expect("an ADPDU").to_vec(),
                    );
                }
                return;
            }
            let Ok(command) = AemPdu::decode(&frame.payload) else {
                return;
            };
            let (status, payload) = Self::answer(command.command_type, command.payload);
            let response = AemPdu {
                header: AecpHeader {
                    message_type: AecpMessageType::AEM_RESPONSE,
                    status: status.0,
                    ..command.header
                },
                payload: &payload,
                ..command
            };
            let mut bytes = vec![0; 600];
            let length = response.encode(&mut bytes).expect("a response");
            bytes.truncate(length);
            emit(frame.source, bytes);
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    #[test]
    fn reads_the_streams_and_their_formats() {
        let mut harness = SimHarness::new(Box::new(Camera), SimConfig::default());
        let mut atdecc = Atdecc::new(&harness);
        let model = read_model(&mut atdecc, &mut harness, 0).expect("the model");
        assert_eq!(model.count(DescriptorType::STREAM_OUTPUT), 1);
        assert!(model.inputs.is_empty());
        let output = &model.outputs[0];
        assert_eq!(output.label(), "STREAM_OUTPUT 0");
        assert_eq!(output.name, "Video");
        assert!(output.flags.contains(StreamFlags::CLASS_B));
        assert_eq!(output.formats.len(), 2);
        assert!(output.is_video() && !output.is_audio());
        assert_eq!(
            atdecc.stream_format(&mut harness, 0, DescriptorType::STREAM_OUTPUT, 0),
            Ok(StreamFormat(0x0302_0100_0000_0000))
        );
    }

    #[test]
    fn a_built_stream_descriptor_reads_back() {
        let formats = [
            StreamFormat(0x0302_0100_0000_0001),
            StreamFormat(0x0302_0200),
        ];
        let bytes = stream_descriptor(
            DescriptorType::STREAM_INPUT,
            3,
            "Camera in",
            StreamFlags::CLASS_B,
            formats[1],
            &formats,
        );
        let stream = MediaStream::from_descriptor(&bytes).expect("a stream");
        assert!(stream.is_input());
        assert_eq!((stream.index, stream.name.as_str()), (3, "Camera in"));
        assert_eq!(stream.flags, StreamFlags::CLASS_B);
        assert_eq!(stream.current_format, formats[1]);
        assert_eq!(stream.formats, formats);
    }

    #[test]
    fn reads_the_frame_rate_of_each_video_cluster() {
        let mut harness = SimHarness::new(Box::new(Camera), SimConfig::default());
        let mut atdecc = Atdecc::new(&harness);
        let rates = video_cluster_rates(&mut atdecc, &mut harness, 0).expect("the rates");
        assert_eq!(rates, vec![(0, SamplingRate(30))]);
        assert_eq!(
            atdecc.read_descriptor(&mut harness, 0, 0, DescriptorType::VIDEO_UNIT, 0),
            Err(AtdeccError::Refused {
                command: "READ_DESCRIPTOR",
                status: AemStatus::NO_SUCH_DESCRIPTOR.0
            })
        );
    }

    #[test]
    fn pulled_rates_come_out_in_hertz() {
        assert_eq!(sampling_rate_hertz(SamplingRate(30)), 30.0);
        let pulled = sampling_rate_hertz(SamplingRate((1 << 29) | 30));
        assert!((pulled - 29.97).abs() < 0.001, "{pulled}");
    }
}
