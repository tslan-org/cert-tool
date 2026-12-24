//! The media part of a DUT's entity model, read from the octets an
//! [`EntityModel`] keeps: its units, stream ports, clusters and maps
//! (IEEE 1722.1-2021, 7.2.3 to 7.2.23), and what ties them together: the
//! clusters a stream carries, and the audio and video units of one index.
//!
//! atdecc decodes the AUDIO_UNIT, the stream port and the AUDIO_MAP. The
//! rest is decoded here: the whole AUDIO_CLUSTER, the VIDEO_UNIT, the
//! VIDEO_CLUSTER with its lists, and the VIDEO_MAP.

use core::ops::Range;

use atdecc::aem::AudioMapping;
use atdecc::descriptor::{
    AudioMapDescriptor, AudioUnitDescriptor, SamplingRate, StreamPortDescriptor, aem_string,
};
use atdecc::stream_format::{Cvf, FormatKind, Packing};
use atdecc::{DecodeError, DescriptorType, StreamFormat};
use serde::{Deserialize, Serialize};

use crate::entity_model::EntityModel;
use crate::media::MediaStream;

/// Checks that a descriptor has its fixed fields.
fn need(bytes: &[u8], needed: usize) -> Result<(), DecodeError> {
    if bytes.len() < needed {
        return Err(DecodeError::Truncated {
            needed,
            available: bytes.len(),
        });
    }
    Ok(())
}

/// The octets of a list whose offset and count are at `offset_at` and
/// `count_at`, with entries of `size` octets.
fn list(
    bytes: &[u8],
    offset_at: usize,
    count_at: usize,
    size: usize,
) -> Result<&[u8], DecodeError> {
    let start = usize::from(u16_at(bytes, offset_at));
    let needed = start + usize::from(u16_at(bytes, count_at)) * size;
    bytes.get(start..needed).ok_or(DecodeError::Truncated {
        needed,
        available: bytes.len(),
    })
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u16_list(octets: &[u8]) -> Vec<u16> {
    octets
        .as_chunks::<2>()
        .0
        .iter()
        .map(|entry| u16_at(entry, 0))
        .collect()
}

fn u32_list(octets: &[u8]) -> Vec<u32> {
    octets
        .as_chunks::<4>()
        .0
        .iter()
        .map(|entry| u32_at(entry, 0))
        .collect()
}

/// The indexes of `count` descriptors from `base` on.
fn span(count: u16, base: u16) -> Range<u16> {
    base..base.saturating_add(count)
}

/// Which way a stream port, and the streams mapped to it, go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// STREAM_PORT_INPUT and STREAM_INPUT: what the DUT takes.
    Input,
    /// STREAM_PORT_OUTPUT and STREAM_OUTPUT: what it sends.
    Output,
}

impl Direction {
    pub const BOTH: [Self; 2] = [Self::Input, Self::Output];

    pub fn port_type(self) -> DescriptorType {
        match self {
            Self::Input => DescriptorType::STREAM_PORT_INPUT,
            Self::Output => DescriptorType::STREAM_PORT_OUTPUT,
        }
    }

    pub fn stream_type(self) -> DescriptorType {
        match self {
            Self::Input => DescriptorType::STREAM_INPUT,
            Self::Output => DescriptorType::STREAM_OUTPUT,
        }
    }
}

/// Audio or video: which units, clusters and maps a stream is described
/// with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Media {
    Audio,
    Video,
}

/// An AUDIO_UNIT (Table 7-5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioUnit {
    pub index: u16,
    pub name: String,
    pub clock_domain: u16,
    /// Its STREAM_PORT_INPUTs.
    pub input_ports: Range<u16>,
    /// Its STREAM_PORT_OUTPUTs.
    pub output_ports: Range<u16>,
    pub current_sampling_rate: SamplingRate,
    pub sampling_rates: Vec<SamplingRate>,
}

impl AudioUnit {
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let unit = AudioUnitDescriptor::decode(bytes)?;
        Ok(Self {
            index: unit.index,
            name: unit.object_name.to_owned(),
            clock_domain: unit.clock_domain_index,
            input_ports: span(
                unit.number_of_stream_input_ports,
                unit.base_stream_input_port,
            ),
            output_ports: span(
                unit.number_of_stream_output_ports,
                unit.base_stream_output_port,
            ),
            current_sampling_rate: unit.current_sampling_rate,
            sampling_rates: unit.sampling_rates().collect(),
        })
    }

    pub fn ports(&self, direction: Direction) -> Range<u16> {
        match direction {
            Direction::Input => self.input_ports.clone(),
            Direction::Output => self.output_ports.clone(),
        }
    }
}

/// A VIDEO_UNIT (Table 7-6), the fields the tests use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoUnit {
    pub index: u16,
    pub name: String,
    pub clock_domain: u16,
    /// Its STREAM_PORT_INPUTs.
    pub input_ports: Range<u16>,
    /// Its STREAM_PORT_OUTPUTs.
    pub output_ports: Range<u16>,
}

impl VideoUnit {
    /// The octets of a VIDEO_UNIT.
    pub const LEN: usize = 136;

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        need(bytes, Self::LEN)?;
        Ok(Self {
            index: u16_at(bytes, 2),
            name: aem_string(&bytes[4..68]).to_owned(),
            clock_domain: u16_at(bytes, 70),
            input_ports: span(u16_at(bytes, 72), u16_at(bytes, 74)),
            output_ports: span(u16_at(bytes, 76), u16_at(bytes, 78)),
        })
    }

    pub fn ports(&self, direction: Direction) -> Range<u16> {
        match direction {
            Direction::Input => self.input_ports.clone(),
            Direction::Output => self.output_ports.clone(),
        }
    }
}

/// A STREAM_PORT_INPUT or STREAM_PORT_OUTPUT (Table 7-23).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPort {
    pub direction: Direction,
    pub index: u16,
    pub clock_domain: u16,
    pub flags: u16,
    pub controls: Range<u16>,
    /// Its AUDIO_CLUSTERs or VIDEO_CLUSTERs, by its unit's type.
    pub clusters: Range<u16>,
    /// Its AUDIO_MAPs or VIDEO_MAPs; none when its mappings are dynamic.
    pub maps: Range<u16>,
}

impl StreamPort {
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let port = StreamPortDescriptor::decode(bytes)?;
        Ok(Self {
            direction: if port.is_input() {
                Direction::Input
            } else {
                Direction::Output
            },
            index: port.index,
            clock_domain: port.clock_domain_index,
            flags: port.port_flags,
            controls: span(port.number_of_controls, port.base_control),
            clusters: span(port.number_of_clusters, port.base_cluster),
            maps: span(port.number_of_maps, port.base_map),
        })
    }

    /// Whether its mappings are read with GET_AUDIO_MAP or GET_VIDEO_MAP,
    /// as it has no map descriptors.
    pub fn has_dynamic_mappings(&self) -> bool {
        self.maps.is_empty()
    }

    /// The index of the cluster at `offset` from its first, if it is one of
    /// its own.
    fn cluster_at(&self, offset: u16) -> Option<u16> {
        self.clusters
            .start
            .checked_add(offset)
            .filter(|index| self.clusters.contains(index))
    }
}

/// Where a cluster's signal comes from or goes to: `signal_type`,
/// `signal_index` and `signal_output`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    pub descriptor_type: DescriptorType,
    pub index: u16,
    pub output: u16,
}

impl Signal {
    /// A cluster's signal fields, which are at 70 in every kind.
    fn of_cluster(bytes: &[u8]) -> Self {
        Self {
            descriptor_type: DescriptorType(u16_at(bytes, 70)),
            index: u16_at(bytes, 72),
            output: u16_at(bytes, 74),
        }
    }
}

/// An AUDIO_CLUSTER's format (Table 7-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AudioClusterFormat(pub u8);

impl AudioClusterFormat {
    pub const IEC_60958: Self = Self(0x00);
    /// Multi-bit linear audio.
    pub const MBLA: Self = Self(0x40);
    pub const MIDI: Self = Self(0x80);
    pub const SMPTE: Self = Self(0x88);

    /// Its name, or its number.
    pub fn name(self) -> String {
        match self {
            Self::IEC_60958 => "IEC_60958".to_owned(),
            Self::MBLA => "MBLA".to_owned(),
            Self::MIDI => "MIDI".to_owned(),
            Self::SMPTE => "SMPTE".to_owned(),
            Self(other) => format!("format {other:#04x}"),
        }
    }
}

/// An AUDIO_CLUSTER (Table 7-27).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCluster {
    pub index: u16,
    pub name: String,
    pub signal: Signal,
    /// Nanoseconds from the unit's reference plane to the port, or back.
    pub path_latency: u32,
    /// Nanoseconds.
    pub block_latency: u32,
    pub channel_count: u16,
    pub format: AudioClusterFormat,
    /// The AES3 data type reference and data type, which IEEE 1722.1-2013
    /// does not have.
    pub aes3_data_type: Option<(u8, u16)>,
}

impl AudioCluster {
    /// The octets of an AUDIO_CLUSTER as IEEE 1722.1-2013 has it.
    pub const SHORT_LEN: usize = 87;

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        need(bytes, Self::SHORT_LEN)?;
        Ok(Self {
            index: u16_at(bytes, 2),
            name: aem_string(&bytes[4..68]).to_owned(),
            signal: Signal::of_cluster(bytes),
            path_latency: u32_at(bytes, 76),
            block_latency: u32_at(bytes, 80),
            channel_count: u16_at(bytes, 84),
            format: AudioClusterFormat(bytes[86]),
            aes3_data_type: (bytes.len() >= 90).then(|| (bytes[87], u16_at(bytes, 88))),
        })
    }
}

/// An AUDIO_MAP (Table 7-32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioMap {
    pub index: u16,
    pub mappings: Vec<AudioMapping>,
}

impl AudioMap {
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let map = AudioMapDescriptor::decode(bytes)?;
        Ok(Self {
            index: map.index,
            mappings: map.mappings().collect(),
        })
    }
}

/// A VIDEO_CLUSTER's format (Table 7-30).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoClusterFormat(pub u8);

impl VideoClusterFormat {
    pub const MPEG_PES: Self = Self(0x00);
    pub const IIDC: Self = Self(0x01);
    pub const BT601: Self = Self(0x03);
    pub const MJPEG: Self = Self(0x04);
    pub const H264: Self = Self(0x05);
    pub const JPEG2000: Self = Self(0x06);
    pub const SDI: Self = Self(0x07);
    pub const RVF: Self = Self(0x08);
    pub const VENDOR_SPECIFIC: Self = Self(0xfe);
    pub const EXPERIMENTAL: Self = Self(0xff);

    /// The format of the cluster a stream in `format` is carried with, for
    /// the formats atdecc tells apart.
    pub fn of_stream(format: StreamFormat) -> Option<Self> {
        /// SDI's and raw video's AVTP subtypes (IEEE 1722-2016, Table 6).
        const SVF: u8 = 0x06;
        const RVF: u8 = 0x07;
        match format.kind() {
            FormatKind::Cvf(Cvf::Mjpeg(_)) => Some(Self::MJPEG),
            FormatKind::Cvf(Cvf::H264) => Some(Self::H264),
            FormatKind::Other { subtype: SVF } => Some(Self::SDI),
            FormatKind::Other { subtype: RVF } => Some(Self::RVF),
            _ => None,
        }
    }

    /// Its name, or its number.
    pub fn name(self) -> String {
        match self {
            Self::MPEG_PES => "MPEG_PES".to_owned(),
            Self::IIDC => "IIDC".to_owned(),
            Self::BT601 => "BT601".to_owned(),
            Self::MJPEG => "MJPEG".to_owned(),
            Self::H264 => "H264".to_owned(),
            Self::JPEG2000 => "JPEG2000".to_owned(),
            Self::SDI => "SDI".to_owned(),
            Self::RVF => "RVF".to_owned(),
            Self::VENDOR_SPECIFIC => "a vendor's format".to_owned(),
            Self::EXPERIMENTAL => "an experimental format".to_owned(),
            Self(other) => format!("format {other:#04x}"),
        }
    }
}

/// A pixel aspect ratio (7.3.4): 1:1 is square pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AspectRatio {
    pub width: u8,
    pub height: u8,
}

impl AspectRatio {
    fn from_field(field: u16) -> Self {
        let [width, height] = field.to_be_bytes();
        Self { width, height }
    }

    fn field(self) -> u16 {
        u16::from_be_bytes([self.width, self.height])
    }
}

/// A picture size in pixels (7.3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameSize {
    pub width: u16,
    pub height: u16,
}

impl FrameSize {
    fn from_field(field: u32) -> Self {
        Self {
            width: (field >> 16) as u16,
            height: field as u16,
        }
    }

    fn field(self) -> u32 {
        u32::from(self.width) << 16 | u32::from(self.height)
    }
}

/// What GET_VIDEO_FORMAT and SET_VIDEO_FORMAT carry for a VIDEO_CLUSTER
/// (7.4.11), and what its descriptor has as current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFormat {
    pub format_specific: u32,
    pub aspect_ratio: AspectRatio,
    pub color_space: u16,
    pub frame_size: FrameSize,
}

impl VideoFormat {
    const LEN: usize = 12;

    /// Reads the fields that follow the descriptor's type and index.
    pub fn decode(octets: &[u8]) -> Option<Self> {
        let octets = octets.get(..Self::LEN)?;
        Some(Self {
            format_specific: u32_at(octets, 0),
            aspect_ratio: AspectRatio::from_field(u16_at(octets, 4)),
            color_space: u16_at(octets, 6),
            frame_size: FrameSize::from_field(u32_at(octets, 8)),
        })
    }

    /// Writes the fields that follow the descriptor's type and index.
    pub fn encode(&self) -> Vec<u8> {
        let mut octets = self.format_specific.to_be_bytes().to_vec();
        octets.extend_from_slice(&self.aspect_ratio.field().to_be_bytes());
        octets.extend_from_slice(&self.color_space.to_be_bytes());
        octets.extend_from_slice(&self.frame_size.field().to_be_bytes());
        octets
    }
}

/// A VIDEO_CLUSTER (Table 7-29), with the lists of what it supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCluster {
    pub index: u16,
    pub name: String,
    pub signal: Signal,
    /// Nanoseconds.
    pub path_latency: u32,
    /// Nanoseconds.
    pub block_latency: u32,
    pub format: VideoClusterFormat,
    pub current: VideoFormat,
    /// Its current frame rate.
    pub current_sampling_rate: SamplingRate,
    pub format_specifics: Vec<u32>,
    pub sampling_rates: Vec<SamplingRate>,
    pub aspect_ratios: Vec<AspectRatio>,
    pub sizes: Vec<FrameSize>,
    pub color_spaces: Vec<u16>,
}

impl VideoCluster {
    /// The octets before a VIDEO_CLUSTER's lists.
    pub const FIXED_LEN: usize = 133;

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        need(bytes, Self::FIXED_LEN)?;
        Ok(Self {
            index: u16_at(bytes, 2),
            name: aem_string(&bytes[4..68]).to_owned(),
            signal: Signal::of_cluster(bytes),
            path_latency: u32_at(bytes, 76),
            block_latency: u32_at(bytes, 80),
            format: VideoClusterFormat(bytes[84]),
            current: VideoFormat {
                format_specific: u32_at(bytes, 85),
                aspect_ratio: AspectRatio::from_field(u16_at(bytes, 101)),
                color_space: u16_at(bytes, 115),
                frame_size: FrameSize::from_field(u32_at(bytes, 107)),
            },
            current_sampling_rate: SamplingRate(u32_at(bytes, 93)),
            format_specifics: u32_list(list(bytes, 89, 91, 4)?),
            sampling_rates: u32_list(list(bytes, 97, 99, 4)?)
                .into_iter()
                .map(SamplingRate)
                .collect(),
            aspect_ratios: u16_list(list(bytes, 103, 105, 2)?)
                .into_iter()
                .map(AspectRatio::from_field)
                .collect(),
            sizes: u32_list(list(bytes, 111, 113, 4)?)
                .into_iter()
                .map(FrameSize::from_field)
                .collect(),
            color_spaces: u16_list(list(bytes, 117, 119, 2)?),
        })
    }
}

/// One stream's video carried to or from one cluster of a stream port
/// (Table 7-35).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoMapping {
    /// The STREAM_INPUT or STREAM_OUTPUT.
    pub stream_index: u16,
    pub program_stream: u16,
    pub elementary_stream: u16,
    /// The VIDEO_CLUSTER, counted from the stream port's first.
    pub cluster_offset: u16,
}

impl VideoMapping {
    pub(crate) const LEN: usize = 8;

    /// The mappings in `octets`, eight octets each.
    pub(crate) fn decode_all(octets: &[u8]) -> Vec<Self> {
        octets
            .as_chunks::<{ Self::LEN }>()
            .0
            .iter()
            .map(|entry| Self {
                stream_index: u16_at(entry, 0),
                program_stream: u16_at(entry, 2),
                elementary_stream: u16_at(entry, 4),
                cluster_offset: u16_at(entry, 6),
            })
            .collect()
    }
}

/// A VIDEO_MAP (Table 7-34).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoMap {
    pub index: u16,
    pub mappings: Vec<VideoMapping>,
}

impl VideoMap {
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        need(bytes, 8)?;
        Ok(Self {
            index: u16_at(bytes, 2),
            mappings: VideoMapping::decode_all(list(bytes, 4, 6, VideoMapping::LEN)?),
        })
    }
}

/// A stream port with the media of its unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPort {
    pub media: Media,
    /// The index of the AUDIO_UNIT or VIDEO_UNIT it belongs to.
    pub unit: u16,
    pub port: StreamPort,
}

/// The clusters a stream is carried with, and how they were found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamClusters {
    pub media: Media,
    /// The unit of the stream port they belong to.
    pub unit: u16,
    /// The index of that stream port.
    pub port: u16,
    /// The AUDIO_CLUSTERs or VIDEO_CLUSTERs, each once, in order of index.
    pub clusters: Vec<u16>,
    /// Whether the port's mappings name them; if not, they are the only
    /// cluster of the stream's codec.
    pub mapped: bool,
}

/// An AUDIO_UNIT and a VIDEO_UNIT with one index that both have streams
/// in one direction, so that the audio accompanies the video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPair {
    pub index: u16,
    pub direction: Direction,
    /// The STREAM_INPUTs or STREAM_OUTPUTs of the AUDIO_UNIT.
    pub audio_streams: Vec<u16>,
    /// Those of the VIDEO_UNIT.
    pub video_streams: Vec<u16>,
}

/// The units, stream ports, clusters, maps and streams of one of the
/// DUT's configurations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaDescriptors {
    pub streams: Vec<MediaStream>,
    pub audio_units: Vec<AudioUnit>,
    pub video_units: Vec<VideoUnit>,
    pub ports: Vec<StreamPort>,
    pub audio_clusters: Vec<AudioCluster>,
    pub audio_maps: Vec<AudioMap>,
    pub video_clusters: Vec<VideoCluster>,
    pub video_maps: Vec<VideoMap>,
    /// The descriptors that do not decode, with why.
    pub undecoded: Vec<(DescriptorType, u16, DecodeError)>,
    /// The mappings GET_AUDIO_MAP gave for a stream port.
    dynamic_audio: Vec<(Direction, u16, Vec<AudioMapping>)>,
    /// The mappings GET_VIDEO_MAP gave for a stream port.
    dynamic_video: Vec<(Direction, u16, Vec<VideoMapping>)>,
}

impl MediaDescriptors {
    /// The media descriptors `model` has of `configuration`.
    pub fn of(model: &EntityModel, configuration: u16) -> Self {
        let mut undecoded = Vec::new();
        let mut media = Self::default();
        for direction in Direction::BOTH {
            media.streams.extend(decoded(
                model,
                configuration,
                direction.stream_type(),
                &mut undecoded,
                |octets| {
                    MediaStream::from_descriptor(octets).ok_or(DecodeError::Truncated {
                        needed: 132,
                        available: octets.len(),
                    })
                },
            ));
            media.ports.extend(decoded(
                model,
                configuration,
                direction.port_type(),
                &mut undecoded,
                StreamPort::decode,
            ));
        }
        media.audio_units = decoded(
            model,
            configuration,
            DescriptorType::AUDIO_UNIT,
            &mut undecoded,
            AudioUnit::decode,
        );
        media.video_units = decoded(
            model,
            configuration,
            DescriptorType::VIDEO_UNIT,
            &mut undecoded,
            VideoUnit::decode,
        );
        media.audio_clusters = decoded(
            model,
            configuration,
            DescriptorType::AUDIO_CLUSTER,
            &mut undecoded,
            AudioCluster::decode,
        );
        media.audio_maps = decoded(
            model,
            configuration,
            DescriptorType::AUDIO_MAP,
            &mut undecoded,
            AudioMap::decode,
        );
        media.video_clusters = decoded(
            model,
            configuration,
            DescriptorType::VIDEO_CLUSTER,
            &mut undecoded,
            VideoCluster::decode,
        );
        media.video_maps = decoded(
            model,
            configuration,
            DescriptorType::VIDEO_MAP,
            &mut undecoded,
            VideoMap::decode,
        );
        media.undecoded = undecoded;
        media
    }

    /// Takes `mappings` as the dynamic mappings of a stream port, as
    /// GET_AUDIO_MAP gave them.
    pub fn set_audio_mappings(
        &mut self,
        direction: Direction,
        port: u16,
        mappings: Vec<AudioMapping>,
    ) {
        self.dynamic_audio
            .retain(|(set, index, _)| (*set, *index) != (direction, port));
        self.dynamic_audio.push((direction, port, mappings));
    }

    /// Takes `mappings` as the dynamic mappings of a stream port, as
    /// GET_VIDEO_MAP gave them.
    pub fn set_video_mappings(
        &mut self,
        direction: Direction,
        port: u16,
        mappings: Vec<VideoMapping>,
    ) {
        self.dynamic_video
            .retain(|(set, index, _)| (*set, *index) != (direction, port));
        self.dynamic_video.push((direction, port, mappings));
    }

    pub fn stream(&self, direction: Direction, index: u16) -> Option<&MediaStream> {
        self.streams.iter().find(|stream| {
            stream.descriptor_type == direction.stream_type() && stream.index == index
        })
    }

    pub fn port(&self, direction: Direction, index: u16) -> Option<&StreamPort> {
        self.ports
            .iter()
            .find(|port| port.direction == direction && port.index == index)
    }

    pub fn audio_cluster(&self, index: u16) -> Option<&AudioCluster> {
        self.audio_clusters
            .iter()
            .find(|cluster| cluster.index == index)
    }

    pub fn video_cluster(&self, index: u16) -> Option<&VideoCluster> {
        self.video_clusters
            .iter()
            .find(|cluster| cluster.index == index)
    }

    /// The stream ports of the units of `media` in `direction`, by unit.
    pub fn unit_ports(&self, media: Media, direction: Direction) -> Vec<UnitPort> {
        let units: Vec<(u16, Range<u16>)> = match media {
            Media::Audio => self
                .audio_units
                .iter()
                .map(|unit| (unit.index, unit.ports(direction)))
                .collect(),
            Media::Video => self
                .video_units
                .iter()
                .map(|unit| (unit.index, unit.ports(direction)))
                .collect(),
        };
        units
            .into_iter()
            .flat_map(|(unit, ports)| ports.map(move |port| (unit, port)))
            .filter_map(|(unit, port)| {
                self.port(direction, port).map(|port| UnitPort {
                    media,
                    unit,
                    port: port.clone(),
                })
            })
            .collect()
    }

    /// The mappings of an audio stream port: those of its AUDIO_MAPs, or
    /// its dynamic ones as [`set_audio_mappings`](Self::set_audio_mappings)
    /// has them.
    pub fn audio_mappings(&self, port: &StreamPort) -> Vec<AudioMapping> {
        if port.has_dynamic_mappings() {
            return self
                .dynamic_audio
                .iter()
                .filter(|(direction, index, _)| {
                    (*direction, *index) == (port.direction, port.index)
                })
                .flat_map(|(_, _, mappings)| mappings.iter().copied())
                .collect();
        }
        self.audio_maps
            .iter()
            .filter(|map| port.maps.contains(&map.index))
            .flat_map(|map| map.mappings.iter().copied())
            .collect()
    }

    /// The mappings of a video stream port, as
    /// [`audio_mappings`](Self::audio_mappings) gives an audio port's.
    pub fn video_mappings(&self, port: &StreamPort) -> Vec<VideoMapping> {
        if port.has_dynamic_mappings() {
            return self
                .dynamic_video
                .iter()
                .filter(|(direction, index, _)| {
                    (*direction, *index) == (port.direction, port.index)
                })
                .flat_map(|(_, _, mappings)| mappings.iter().copied())
                .collect();
        }
        self.video_maps
            .iter()
            .filter(|map| port.maps.contains(&map.index))
            .flat_map(|map| map.mappings.iter().copied())
            .collect()
    }

    /// The clusters a stream is carried with: those its stream port's
    /// mappings name, or else, where no mapping names the stream, the only
    /// cluster of its current format's codec in its direction. `None` when
    /// neither settles it.
    pub fn stream_clusters(&self, direction: Direction, stream: u16) -> Option<StreamClusters> {
        let described = self.stream(direction, stream)?;
        let media = if described.is_video() {
            Media::Video
        } else {
            Media::Audio
        };
        let unit_ports = self.unit_ports(media, direction);
        for UnitPort { unit, port, .. } in &unit_ports {
            let offsets: Vec<u16> = match media {
                Media::Audio => self
                    .audio_mappings(port)
                    .iter()
                    .filter(|mapping| mapping.stream_index == stream)
                    .map(|mapping| mapping.cluster_offset)
                    .collect(),
                Media::Video => self
                    .video_mappings(port)
                    .iter()
                    .filter(|mapping| mapping.stream_index == stream)
                    .map(|mapping| mapping.cluster_offset)
                    .collect(),
            };
            let mut clusters: Vec<u16> = offsets
                .into_iter()
                .filter_map(|offset| port.cluster_at(offset))
                .collect();
            clusters.sort_unstable();
            clusters.dedup();
            if !clusters.is_empty() {
                return Some(StreamClusters {
                    media,
                    unit: *unit,
                    port: port.index,
                    clusters,
                    mapped: true,
                });
            }
        }
        let mut of_codec = unit_ports.iter().flat_map(|UnitPort { unit, port, .. }| {
            port.clusters
                .clone()
                .filter(|index| self.carries(media, *index, described.current_format))
                .map(move |index| (*unit, port.index, index))
        });
        let (unit, port, cluster) = of_codec.next()?;
        of_codec.next().is_none().then(|| StreamClusters {
            media,
            unit,
            port,
            clusters: vec![cluster],
            mapped: false,
        })
    }

    /// Whether cluster `index` has the codec of a stream in `format`.
    fn carries(&self, media: Media, index: u16, format: StreamFormat) -> bool {
        match media {
            Media::Audio => self
                .audio_cluster(index)
                .is_some_and(|cluster| audio_codec(cluster.format, format)),
            Media::Video => self.video_cluster(index).is_some_and(|cluster| {
                VideoClusterFormat::of_stream(format) == Some(cluster.format)
            }),
        }
    }

    /// The streams of the unit `unit` of `media` in `direction`.
    pub fn unit_streams(&self, media: Media, unit: u16, direction: Direction) -> Vec<u16> {
        self.streams
            .iter()
            .filter(|stream| stream.descriptor_type == direction.stream_type())
            .filter(|stream| {
                self.stream_clusters(direction, stream.index)
                    .is_some_and(|found| (found.media, found.unit) == (media, unit))
            })
            .map(|stream| stream.index)
            .collect()
    }

    /// The AUDIO_UNITs and VIDEO_UNITs of one index with streams in one
    /// direction, by index and direction.
    pub fn unit_pairs(&self) -> Vec<UnitPair> {
        let mut pairs = Vec::new();
        for video_unit in &self.video_units {
            let index = video_unit.index;
            if !self.audio_units.iter().any(|unit| unit.index == index) {
                continue;
            }
            for direction in Direction::BOTH {
                let audio_streams = self.unit_streams(Media::Audio, index, direction);
                let video_streams = self.unit_streams(Media::Video, index, direction);
                if !audio_streams.is_empty() && !video_streams.is_empty() {
                    pairs.push(UnitPair {
                        index,
                        direction,
                        audio_streams,
                        video_streams,
                    });
                }
            }
        }
        pairs
    }
}

/// Whether an AUDIO_CLUSTER of `cluster` format carries a stream in
/// `format`: AAF and 61883-6 samples are MBLA, and AM824 can be IEC 60958
/// too.
fn audio_codec(cluster: AudioClusterFormat, format: StreamFormat) -> bool {
    match format.kind() {
        FormatKind::Aaf(_) => cluster == AudioClusterFormat::MBLA,
        FormatKind::Iec61883_6(iec) if iec.packing == Packing::Am824 => {
            let [iec_60958, mbla, midi, smpte] = iec.labels;
            match cluster {
                AudioClusterFormat::IEC_60958 => iec_60958 > 0,
                AudioClusterFormat::MBLA => mbla > 0,
                AudioClusterFormat::MIDI => midi > 0,
                AudioClusterFormat::SMPTE => smpte > 0,
                _ => false,
            }
        }
        FormatKind::Iec61883_6(_) => cluster == AudioClusterFormat::MBLA,
        _ => false,
    }
}

/// The descriptors of `descriptor_type` in `configuration` that decode;
/// the others go in `undecoded`.
fn decoded<T>(
    model: &EntityModel,
    configuration: u16,
    descriptor_type: DescriptorType,
    undecoded: &mut Vec<(DescriptorType, u16, DecodeError)>,
    decode: impl Fn(&[u8]) -> Result<T, DecodeError>,
) -> Vec<T> {
    model
        .descriptors(configuration, descriptor_type)
        .filter_map(|(index, octets)| match decode(octets) {
            Ok(descriptor) => Some(descriptor),
            Err(error) => {
                undecoded.push((descriptor_type, index, error));
                None
            }
        })
        .collect()
}
