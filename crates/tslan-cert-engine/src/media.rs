//! What the media tests read of the DUT through its ATDECC entity: its
//! stream inputs and outputs with the formats each supports, their state
//! and counters, a stream output's max transit time, and the sampling rate
//! of an AUDIO_UNIT or VIDEO_CLUSTER, which for video is its frame rate.
//!
//! Every reader goes through [`Atdecc::command`], so it works the same on
//! a network port and in the simulation. The checks on what is read are in
//! [`media_audio`](crate::media_audio) and
//! [`media_video`](crate::media_video).

use atdecc::AemCommandType;
use atdecc::aem::{self, Counters, MaxTransitTime, SetSamplingRate, StreamInfo};
use atdecc::descriptor::{
    ConfigurationDescriptor, DescriptorType, EntityDescriptor, SamplingRate, StreamDescriptor,
    StreamFlags,
};
use atdecc::stream_format::StreamFormat;

use crate::atdecc::{Atdecc, AtdeccError};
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

/// Reads a descriptor of the DUT's entity on `port`, and gives back its
/// octets from its descriptor_type field on.
pub fn read_descriptor(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    configuration: u16,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Vec<u8>, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "READ_DESCRIPTOR",
        AemCommandType::READ_DESCRIPTOR,
        &|addressing, out| {
            aem::encode_read_descriptor(addressing, configuration, descriptor_type, index, out)
        },
    )?;
    let response = aem::ReadDescriptorResponse::decode(&payload)
        .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?;
    if response.descriptor_type != descriptor_type || response.index != index {
        return Err(AtdeccError::Malformed("READ_DESCRIPTOR"));
    }
    Ok(response.descriptor.to_vec())
}

/// Reads the DUT's streams: its ENTITY descriptor for the current
/// configuration, that CONFIGURATION for its descriptor counts, then each
/// STREAM_INPUT and STREAM_OUTPUT.
pub fn read_model(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<MediaModel, AtdeccError> {
    let entity = read_descriptor(atdecc, harness, port, 0, DescriptorType::ENTITY, 0)?;
    let configuration = EntityDescriptor::decode(&entity)
        .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?
        .current_configuration;
    let bytes = read_descriptor(
        atdecc,
        harness,
        port,
        configuration,
        DescriptorType::CONFIGURATION,
        configuration,
    )?;
    let counts: Vec<(DescriptorType, u16)> = ConfigurationDescriptor::decode(&bytes)
        .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?
        .descriptor_counts()
        .collect();
    let mut model = MediaModel {
        configuration,
        counts,
        ..MediaModel::default()
    };
    for (descriptor_type, input) in [
        (DescriptorType::STREAM_INPUT, true),
        (DescriptorType::STREAM_OUTPUT, false),
    ] {
        let count = model.count(descriptor_type).min(MOST_STREAMS);
        for index in 0..count {
            let bytes =
                read_descriptor(atdecc, harness, port, configuration, descriptor_type, index)?;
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

/// GET_STREAM_INFO of a stream input or output.
pub fn stream_info(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<StreamInfo, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_STREAM_INFO",
        AemCommandType::GET_STREAM_INFO,
        &|addressing, out| aem::encode_get_stream_info(addressing, descriptor_type, index, out),
    )?;
    StreamInfo::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_STREAM_INFO"))
}

/// GET_COUNTERS of a descriptor, such as a STREAM_INPUT.
pub fn counters(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Counters, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_COUNTERS",
        AemCommandType::GET_COUNTERS,
        &|addressing, out| aem::encode_get_counters(addressing, descriptor_type, index, out),
    )?;
    Counters::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_COUNTERS"))
}

/// GET_STREAM_FORMAT of a stream input or output: its current format.
pub fn stream_format(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<StreamFormat, AtdeccError> {
    let mut command = [0; 4];
    command[0..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
    command[2..4].copy_from_slice(&index.to_be_bytes());
    let payload = atdecc.command(
        harness,
        port,
        "GET_STREAM_FORMAT",
        AemCommandType::GET_STREAM_FORMAT,
        &|addressing, out| {
            encode_plain(addressing, AemCommandType::GET_STREAM_FORMAT, &command, out)
        },
    )?;
    let octets: [u8; 8] = payload
        .get(4..12)
        .and_then(|octets| octets.try_into().ok())
        .ok_or(AtdeccError::Malformed("GET_STREAM_FORMAT"))?;
    Ok(StreamFormat(u64::from_be_bytes(octets)))
}

/// SET_STREAM_FORMAT of a stream input or output, giving back the format
/// it has after.
pub fn set_stream_format(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
    format: StreamFormat,
) -> Result<StreamFormat, AtdeccError> {
    let set = aem::SetStreamFormat {
        descriptor_type,
        index,
        format,
    };
    let payload = atdecc.command(
        harness,
        port,
        "SET_STREAM_FORMAT",
        AemCommandType::SET_STREAM_FORMAT,
        &|addressing, out| set.encode(addressing, out),
    )?;
    aem::SetStreamFormat::decode(&payload)
        .map(|answer| answer.format)
        .map_err(|_| AtdeccError::Malformed("SET_STREAM_FORMAT"))
}

/// GET_SAMPLING_RATE of an AUDIO_UNIT, VIDEO_CLUSTER or SENSOR_CLUSTER:
/// for a VIDEO_CLUSTER, its frame rate.
pub fn sampling_rate(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<SamplingRate, AtdeccError> {
    let mut command = [0; 8];
    command[0..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
    command[2..4].copy_from_slice(&index.to_be_bytes());
    let payload = atdecc.command(
        harness,
        port,
        "GET_SAMPLING_RATE",
        AemCommandType::GET_SAMPLING_RATE,
        &|addressing, out| {
            encode_plain(addressing, AemCommandType::GET_SAMPLING_RATE, &command, out)
        },
    )?;
    SetSamplingRate::decode(&payload)
        .map(|answer| answer.rate)
        .map_err(|_| AtdeccError::Malformed("GET_SAMPLING_RATE"))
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
        match sampling_rate(atdecc, harness, port, DescriptorType::VIDEO_CLUSTER, index) {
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

/// GET_MAX_TRANSIT_TIME of a stream output, in nanoseconds.
pub fn max_transit_time(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    output: u16,
) -> Result<u64, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_MAX_TRANSIT_TIME",
        AemCommandType::GET_MAX_TRANSIT_TIME,
        &|addressing, out| aem::encode_get_max_transit_time(addressing, output, out),
    )?;
    MaxTransitTime::decode(&payload)
        .map(|answer| answer.nanoseconds)
        .map_err(|_| AtdeccError::Malformed("GET_MAX_TRANSIT_TIME"))
}

/// Encodes an AEM command whose command specific data is `payload` as it
/// is.
fn encode_plain(
    addressing: aem::Addressing,
    command_type: AemCommandType,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, atdecc::EncodeError> {
    atdecc::AemPdu {
        header: atdecc::AecpHeader {
            message_type: atdecc::AecpMessageType::AEM_COMMAND,
            status: atdecc::AemStatus::SUCCESS.0,
            target_entity_id: addressing.target,
            controller_entity_id: addressing.controller,
            sequence_id: addressing.sequence_id,
        },
        unsolicited: false,
        controller_request: false,
        command_type,
        payload,
    }
    .encode(out)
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
    use atdecc::{AecpHeader, AecpMessageType, AemPdu, AemStatus};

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
            stream_format(
                &mut atdecc,
                &mut harness,
                0,
                DescriptorType::STREAM_OUTPUT,
                0
            ),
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
            read_descriptor(
                &mut atdecc,
                &mut harness,
                0,
                0,
                DescriptorType::VIDEO_UNIT,
                0
            ),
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
