//! The audio part of the simulated DUT's entity model, as Basic Audio §5
//! describes it: AUDIO_UNITs with a stream port each way, an
//! AUDIO_CLUSTER for each of its channels, an AUDIO_MAP for outputs whose
//! mappings never change, and dynamic mappings for the others. It also
//! carries out the commands that change them, SET_STREAM_FORMAT among
//! them, keeps what they set over a restart, and gives the entity its
//! association ID.
//!
//! An endpoint with audio streams has AUDIO_UNITs where it claims Basic
//! Audio, or a profile that asks for Basic Audio's units: Extended Audio,
//! Basic Video, which pairs them with its VIDEO_UNITs, Voice Assistant
//! for its voice endpoints and AV Calling for its call endpoints.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::aem::{AudioMapping, AudioMappings};
use atdecc::descriptor::{DescriptorType, SamplingRate, StreamFlags};
use atdecc::stream_format::FormatKind;
use atdecc::{AemCommandType, AemStatus, EntityCapabilities, StreamFormat};
use tslan_cert_engine::media_audio::{AafFormat, BASIC_RATE, aaf_24_in_32};
use tslan_cert_engine::media_model::{AudioClusterFormat, AudioUnit, Direction};
use tslan_cert_engine::pics::{Pics, Role, SrClass};
use tslan_cert_engine::{Nanos, Verdict};

use crate::entity::{EntityModel, descriptor, put_u16, put_u32, put_u64, target};
use crate::extended_h264;
use crate::media::{self, media_profiles, tone_payload};
use crate::media_entity::{Run, stream_port};
use crate::{Fault, FaultKind, FaultyDut};

/// A requirement on the media entity model, or on what it changes, broken
/// on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaModelFault {
    /// BA-01: AAF at 48 kHz in 24-bit samples only.
    No32BitSamples,
    /// BA-01: AAF at 48 kHz in 32-bit samples for 2 channels only.
    Stereo32BitOnly,
    /// EA-02: AAF at 96 and 192 kHz in 24-bit samples only.
    No32BitAtHighRates,
    /// BA-09: output AUDIO_CLUSTERs with a `path_latency` of 0.
    TalkerLatencyZero,
    /// BA-10: input AUDIO_CLUSTERs with a `path_latency` of 0.
    ListenerLatencyUnstated,
    /// BA-11: audio streams with Class A formats flagged Class B only.
    ClassAFlagMissing,
    /// BA-12: AUDIO_CLUSTERs of the IEC 60958 format.
    ClusterNotMbla,
    /// BA-13: a STREAM_PORT_INPUT with an AUDIO_MAP.
    InputAudioMap,
    /// BA-13: mappings of an input refused while it is bound.
    MappingRefusedWhileBound,
    /// BA-14: an AUDIO_MAP of 4 channels for a stream that lists 2.
    MapBeyondSmallestFormat,
    /// BA-15: no SET_SAMPLING_RATE for its AUDIO_UNIT.
    SetSamplingRateMissing,
    /// BA-16: the format of a bound or streaming stream changed.
    FormatSetWhileStreaming,
    /// BA-16: a format accepted that lacks a mapped channel.
    FormatDropsMappedChannel,
    /// BA-17: the valid ones of refused mappings added.
    PartialMappingAdded,
    /// BA-17: mapping commands accepted where an AUDIO_MAP is.
    StaticMapTakesMappings,
    /// BA-18: as many maps as the mappings of the moment need, or none.
    MapsCountFollowsMappings,
    /// BA-19: dynamic mappings lost over a restart.
    ForgetsAudioMappings,
    /// BV-31: streams of one codec without a VIDEO_MAP.
    NoVideoMap,
    /// BV-32: VIDEO_CLUSTERs with a 4:3 pixel aspect ratio.
    ClusterAspectNotSquare,
    /// BV-33: no GET_VIDEO_FORMAT.
    GetVideoFormatMissing,
    /// BV-36: two frame rates listed, and SET_SAMPLING_RATE refused.
    FrameRateChoiceRefused,
    /// BV-37: an MJPEG cluster whose size is not its stream format's.
    ClusterSizeDiffers,
    /// BV-41: a talker's VIDEO_CLUSTERs with a `path_latency` of 0.
    VideoLatencyZero,
    /// BV-42: a listener's VIDEO_CLUSTERs with a `path_latency` of 0.
    VideoListenerLatencyUnstated,
    /// BV-58: audio that accompanies video, and no claim of Basic Audio.
    PairedAudioUnclaimed,
    /// BV-62: the audio that accompanies its video sent from the
    /// AUDIO_UNIT of another index.
    PairedAudioWrongIndex,
    /// BV-63: ASSOCIATION_ID_VALID clear.
    AssociationIdNotValid,
    /// BV-66: the audio stopped while the video it accompanies streams.
    PairNotTogether,
}

impl MediaModelFault {
    /// Every media model fault.
    pub const ALL: [Self; 28] = [
        Self::No32BitSamples,
        Self::Stereo32BitOnly,
        Self::No32BitAtHighRates,
        Self::TalkerLatencyZero,
        Self::ListenerLatencyUnstated,
        Self::ClassAFlagMissing,
        Self::ClusterNotMbla,
        Self::InputAudioMap,
        Self::MappingRefusedWhileBound,
        Self::MapBeyondSmallestFormat,
        Self::SetSamplingRateMissing,
        Self::FormatSetWhileStreaming,
        Self::FormatDropsMappedChannel,
        Self::PartialMappingAdded,
        Self::StaticMapTakesMappings,
        Self::MapsCountFollowsMappings,
        Self::ForgetsAudioMappings,
        Self::NoVideoMap,
        Self::ClusterAspectNotSquare,
        Self::GetVideoFormatMissing,
        Self::FrameRateChoiceRefused,
        Self::ClusterSizeDiffers,
        Self::VideoLatencyZero,
        Self::VideoListenerLatencyUnstated,
        Self::PairedAudioUnclaimed,
        Self::PairedAudioWrongIndex,
        Self::AssociationIdNotValid,
        Self::PairNotTogether,
    ];

    /// Its name, the requirement it breaks, and what the DUT does.
    fn about(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::No32BitSamples => (
                "no-32-bit-samples",
                "BA-01",
                "lists AAF at 48 kHz in 24-bit samples only",
            ),
            Self::Stereo32BitOnly => (
                "32-bit-stereo-only",
                "BA-01",
                "lists AAF at 48 kHz in 32-bit samples for 2 channels only",
            ),
            Self::No32BitAtHighRates => (
                "no-32-bit-at-high-rates",
                "EA-02",
                "lists 96 and 192 kHz in 24-bit samples only",
            ),
            Self::TalkerLatencyZero => (
                "talker-latency-zero",
                "BA-09",
                "gives its output AUDIO_CLUSTERs a path_latency of 0",
            ),
            Self::ListenerLatencyUnstated => (
                "listener-latency-unstated",
                "BA-10",
                "gives its input AUDIO_CLUSTERs a path_latency of 0",
            ),
            Self::ClassAFlagMissing => (
                "class-a-flag-missing",
                "BA-11",
                "lists Class A audio formats without CLASS_A in stream_flags",
            ),
            Self::ClusterNotMbla => (
                "audio-cluster-not-mbla",
                "BA-12",
                "gives its AUDIO_CLUSTERs the IEC 60958 format",
            ),
            Self::InputAudioMap => (
                "input-audio-map",
                "BA-13",
                "maps its stream input with an AUDIO_MAP",
            ),
            Self::MappingRefusedWhileBound => (
                "mapping-refused-while-bound",
                "BA-13",
                "refuses to change the mappings of a bound stream input",
            ),
            Self::MapBeyondSmallestFormat => (
                "map-beyond-smallest-format",
                "BA-14",
                "maps 4 channels in the AUDIO_MAP of a stream that lists 2 too",
            ),
            Self::SetSamplingRateMissing => (
                "set-sampling-rate-not-implemented",
                "BA-15",
                "answers SET_SAMPLING_RATE of its AUDIO_UNIT with NOT_IMPLEMENTED",
            ),
            Self::FormatSetWhileStreaming => (
                "format-set-while-streaming",
                "BA-16",
                "changes the format of a stream in use",
            ),
            Self::FormatDropsMappedChannel => (
                "format-drops-mapped-channel",
                "BA-16",
                "accepts a stream format without a channel it has mapped",
            ),
            Self::PartialMappingAdded => (
                "partial-mapping-added",
                "BA-17",
                "adds the valid mappings of a command it refuses",
            ),
            Self::StaticMapTakesMappings => (
                "static-map-takes-mappings",
                "BA-17",
                "accepts mapping commands for a port with an AUDIO_MAP",
            ),
            Self::MapsCountFollowsMappings => (
                "maps-count-follows-mappings",
                "BA-18",
                "gives a number_of_maps of 0 once a port has no mappings",
            ),
            Self::ForgetsAudioMappings => (
                "forgets-audio-mappings",
                "BA-19",
                "loses its dynamic mappings when it restarts",
            ),
            Self::NoVideoMap => (
                "no-video-map",
                "BV-31",
                "gives a stream of one codec no VIDEO_MAP",
            ),
            Self::ClusterAspectNotSquare => (
                "cluster-aspect-not-square",
                "BV-32",
                "gives its VIDEO_CLUSTERs a 4:3 pixel aspect ratio",
            ),
            Self::GetVideoFormatMissing => (
                "get-video-format-not-implemented",
                "BV-33",
                "answers GET_VIDEO_FORMAT with NOT_IMPLEMENTED",
            ),
            Self::FrameRateChoiceRefused => (
                "frame-rate-choice-refused",
                "BV-36",
                "lists two frame rates and refuses SET_SAMPLING_RATE",
            ),
            Self::ClusterSizeDiffers => (
                "cluster-size-differs",
                "BV-37",
                "gives its MJPEG VIDEO_CLUSTER another size than the stream's",
            ),
            Self::VideoLatencyZero => (
                "video-latency-zero",
                "BV-41",
                "gives a talker's VIDEO_CLUSTERs a path_latency of 0",
            ),
            Self::VideoListenerLatencyUnstated => (
                "video-listener-latency-unstated",
                "BV-42",
                "gives a listener's VIDEO_CLUSTERs a path_latency of 0",
            ),
            Self::PairedAudioUnclaimed => (
                "paired-audio-unclaimed",
                "BV-58",
                "sends audio with its video and claims no audio profile",
            ),
            Self::PairedAudioWrongIndex => (
                "paired-audio-wrong-index",
                "BV-62",
                "sends its video's audio from the AUDIO_UNIT of another index",
            ),
            Self::AssociationIdNotValid => (
                "association-id-not-valid",
                "BV-63",
                "leaves ASSOCIATION_ID_VALID clear",
            ),
            Self::PairNotTogether => (
                "pair-not-together",
                "BV-66",
                "stops its audio while the video it accompanies streams",
            ),
        }
    }
}

impl FaultKind for MediaModelFault {
    fn name(&self) -> &'static str {
        self.about().0
    }

    fn requirement(&self) -> &'static str {
        self.about().1
    }

    fn describe(&self) -> &'static str {
        self.about().2
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::ListenerLatencyUnstated
            | Self::VideoListenerLatencyUnstated
            | Self::AssociationIdNotValid => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::No32BitAtHighRates => media::extended_audio(),
            Self::MapBeyondSmallestFormat => {
                let eight = aaf_24_in_32(BASIC_RATE, SrClass::B, 8);
                let stereo = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
                let mut pics = media::basic_audio_with(SrClass::B, eight, stereo);
                pics.audio.talker_channels = 4;
                pics
            }
            Self::NoVideoMap
            | Self::ClusterAspectNotSquare
            | Self::GetVideoFormatMissing
            | Self::FrameRateChoiceRefused
            | Self::ClusterSizeDiffers
            | Self::VideoLatencyZero => media::video_talker(),
            Self::VideoListenerLatencyUnstated => {
                let mut pics = media::video_listener();
                pics.video.whole_pictures = false;
                pics
            }
            Self::AssociationIdNotValid => media::video_listener(),
            Self::PairedAudioUnclaimed => {
                let mut pics = media::av_endpoint();
                pics.profiles.retain(|claim| claim.key != "audio_basic");
                pics
            }
            Self::PairedAudioWrongIndex | Self::PairNotTogether => media::av_endpoint(),
            _ => media::basic_audio(),
        }
    }
}

/// The DUT's own media model fault, if its fault is one.
pub(crate) fn model_fault(fault: Option<Fault>) -> Option<MediaModelFault> {
    match fault {
        Some(Fault::MediaModel(fault)) => Some(fault),
        _ => None,
    }
}

/// `formats` without the 32-bit samples a fault leaves out.
pub(crate) fn listed_depths(
    formats: Vec<StreamFormat>,
    fault: Option<MediaModelFault>,
) -> Vec<StreamFormat> {
    let left_out = |found: &AafFormat| {
        let basic = found.rate == BASIC_RATE;
        found.is_32_bit()
            && match fault {
                Some(MediaModelFault::No32BitSamples) => basic,
                Some(MediaModelFault::Stereo32BitOnly) => basic && found.channels != 2,
                Some(MediaModelFault::No32BitAtHighRates) => !basic,
                _ => false,
            }
    };
    formats
        .into_iter()
        .filter(|format| !AafFormat::of(*format).is_some_and(|found| left_out(&found)))
        .collect()
}

/// The `stream_flags` of an audio stream that lists `formats`: Class B,
/// and Class A where one of them is of it.
pub(crate) fn audio_flags(formats: &[StreamFormat], fault: Option<MediaModelFault>) -> StreamFlags {
    let class_a = formats
        .iter()
        .filter_map(|format| AafFormat::of(*format))
        .any(|format| format.class() == Some(SrClass::A));
    if class_a && fault != Some(MediaModelFault::ClassAFlagMissing) {
        StreamFlags::CLASS_A | StreamFlags::CLASS_B
    } else {
        StreamFlags::CLASS_B
    }
}

/// The dynamic mappings of its audio stream ports, by the type and index
/// of the port.
pub(crate) type PortMappings = BTreeMap<(u16, u16), Vec<AudioMapping>>;

/// The frame rate, and for H.264 the picture size, a controller chose for
/// a stopped video output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VideoChoice {
    pub rate: Option<u32>,
    pub size: Option<(u16, u16)>,
}

/// What controllers set of its media, kept over a restart.
#[derive(Debug, Clone, Default)]
pub(crate) struct MediaModelState {
    mappings: PortMappings,
    /// The sampling rates of its AUDIO_UNITs.
    rates: BTreeMap<u16, u32>,
    video: BTreeMap<u16, VideoChoice>,
}

impl MediaModelState {
    pub(crate) fn mappings(&self) -> &PortMappings {
        &self.mappings
    }

    pub(crate) fn video_choice(&self, output: u16) -> VideoChoice {
        self.video.get(&output).copied().unwrap_or_default()
    }

    pub(crate) fn choose_video(&mut self, output: u16, choice: VideoChoice) {
        self.video.insert(output, choice);
    }
}

/// How long after its presentation time a sample is heard, and how long
/// before its timestamp one is taken, in nanoseconds.
const PLAYBACK_LATENCY: u32 = 1_500_000;
const CAPTURE_LATENCY: u32 = 1_000_000;

/// The octets of an AUDIO_UNIT before its sampling rates, and of an
/// AUDIO_CLUSTER.
const AUDIO_UNIT_LEN: usize = 144;
const AUDIO_CLUSTER_LEN: usize = 90;

/// An audio stream port, by what its PICS and claims give it.
#[derive(Debug, Clone)]
struct AudioPort {
    unit: u16,
    direction: Direction,
    index: u16,
    /// Its audio streams.
    streams: Vec<u16>,
    /// How many AUDIO_CLUSTERs it has, one a channel of the device.
    clusters: u16,
    /// The mappings of its AUDIO_MAP; `None` when they are dynamic.
    fixed: Option<Vec<AudioMapping>>,
}

impl AudioPort {
    fn key(&self) -> (u16, u16) {
        (self.direction.port_type().0, self.index)
    }
}

/// The mapping of a stream's channel to the cluster at `cluster_offset`.
fn mapping(stream_index: u16, stream_channel: u16, cluster_offset: u16) -> AudioMapping {
    AudioMapping {
        stream_index,
        stream_channel,
        cluster_offset,
        cluster_channel: 0,
    }
}

/// An AUDIO_UNIT (7.2.3) with stream ports alone.
fn audio_unit(index: u16, inputs: Run, outputs: Run, current: u32, rates: &[u32]) -> Vec<u8> {
    let mut bytes = descriptor(AUDIO_UNIT_LEN, DescriptorType::AUDIO_UNIT, index, "audio");
    put_u16(&mut bytes, 72, inputs.count);
    put_u16(&mut bytes, 74, inputs.base);
    put_u16(&mut bytes, 76, outputs.count);
    put_u16(&mut bytes, 78, outputs.base);
    put_u32(&mut bytes, 136, SamplingRate(current).0);
    put_u16(&mut bytes, 140, 144);
    put_u16(&mut bytes, 142, u16::try_from(rates.len()).unwrap_or(0));
    for rate in rates {
        bytes.extend_from_slice(&SamplingRate(*rate).0.to_be_bytes());
    }
    bytes
}

/// An AUDIO_CLUSTER (7.2.16) of one channel, whose signal is its unit's.
fn audio_cluster(index: u16, unit: u16, latency: u32, format: AudioClusterFormat) -> Vec<u8> {
    let name = format!("channel {index}");
    let mut bytes = descriptor(
        AUDIO_CLUSTER_LEN,
        DescriptorType::AUDIO_CLUSTER,
        index,
        &name,
    );
    put_u16(&mut bytes, 70, DescriptorType::AUDIO_UNIT.0);
    put_u16(&mut bytes, 72, unit);
    put_u32(&mut bytes, 76, latency);
    put_u32(&mut bytes, 80, latency);
    put_u16(&mut bytes, 84, 1);
    bytes[86] = format.0;
    bytes
}

/// The octets of a mapping in an AUDIO_MAP and in the mapping commands.
fn mapping_octets(mapping: &AudioMapping) -> [u8; 8] {
    let mut bytes = [0; 8];
    put_u16(&mut bytes, 0, mapping.stream_index);
    put_u16(&mut bytes, 2, mapping.stream_channel);
    put_u16(&mut bytes, 4, mapping.cluster_offset);
    put_u16(&mut bytes, 6, mapping.cluster_channel);
    bytes
}

/// An AUDIO_MAP (7.2.19).
fn audio_map(index: u16, mappings: &[AudioMapping]) -> Vec<u8> {
    let mut bytes = vec![0; 8];
    put_u16(&mut bytes, 0, DescriptorType::AUDIO_MAP.0);
    put_u16(&mut bytes, 2, index);
    put_u16(&mut bytes, 4, 8);
    put_u16(&mut bytes, 6, u16::try_from(mappings.len()).unwrap_or(0));
    bytes.extend(mappings.iter().flat_map(mapping_octets));
    bytes
}

/// The channels of an AAF stream format, 0 of any other.
fn channels_of(format: StreamFormat) -> u16 {
    AafFormat::of(format).map_or(0, |found| found.channels)
}

impl FaultyDut {
    /// Whether one of its profiles asks for AUDIO_UNITs.
    fn needs_audio_units(&self) -> bool {
        media_profiles(&self.pics)
            || (self.pics.claims("voice_assistant") && self.pics.has_role(Role::VoiceEndpoint))
            || (self.pics.claims("av_calling") && self.pics.has_role(Role::CallEndpoint))
    }

    /// Its audio streams of one direction, each with its PICS's format.
    fn audio_streams(&self, direction: Direction) -> Vec<(u16, StreamFormat)> {
        let ports = match direction {
            Direction::Input => &self.pics.streams.inputs,
            Direction::Output => &self.pics.streams.outputs,
        };
        (0u16..)
            .zip(ports)
            .filter_map(|(index, port)| Some((index, port.stream_format(&self.pics.audio)?)))
            .filter(|(_, format)| matches!(format.kind(), FormatKind::Aaf(_)))
            .collect()
    }

    /// The format a stream has now.
    fn stream_format_now(&self, direction: Direction, index: u16) -> Option<StreamFormat> {
        let slot = usize::from(index);
        match direction {
            Direction::Input => self.srp.inputs.get(slot).map(|input| input.format),
            Direction::Output => self
                .srp
                .outputs
                .get(slot)
                .map(|output| output.payload.format()),
        }
    }

    /// The AUDIO_UNIT of an audio stream: that of the index of the
    /// VIDEO_UNIT of the video it accompanies, or else the first of an
    /// index that no VIDEO_UNIT with streams in its direction has.
    fn audio_unit_of(&self, direction: Direction, stream: u16) -> u16 {
        let stream_type = direction.stream_type();
        let video = self.pics.claims("video_basic") && !self.video_streams(stream_type).is_empty();
        if !video {
            return 0;
        }
        let video_unit = self.video_unit_of(stream_type);
        let paired = self
            .pics
            .video
            .paired_audio
            .iter()
            .any(|pair| pair.direction == direction && pair.audio_streams.contains(&stream));
        let misplaced = direction == Direction::Output
            && model_fault(self.fault) == Some(MediaModelFault::PairedAudioWrongIndex);
        if paired && !misplaced {
            video_unit
        } else {
            u16::from(video_unit == 0)
        }
    }

    /// The mappings of a port as it is delivered: an input's first stream
    /// to its channels in order, an output's channels to each stream.
    fn first_mappings(
        &self,
        direction: Direction,
        streams: &[(u16, StreamFormat)],
        clusters: u16,
    ) -> Vec<AudioMapping> {
        let mapped_streams = if direction == Direction::Input {
            &streams[..streams.len().min(1)]
        } else {
            streams
        };
        mapped_streams
            .iter()
            .flat_map(|(stream, format)| {
                (0..clusters.min(channels_of(*format)))
                    .map(|channel| mapping(*stream, channel, channel))
            })
            .collect()
    }

    /// Whether an output port's mappings are dynamic: a camera's are, and
    /// those of a device with more channels than its smallest stream.
    fn maps_outputs_dynamically(&self, streams: &[(u16, StreamFormat)], clusters: u16) -> bool {
        if model_fault(self.fault) == Some(MediaModelFault::MapBeyondSmallestFormat) {
            return false;
        }
        let smallest = streams
            .iter()
            .flat_map(|(index, format)| {
                if media_profiles(&self.pics) {
                    self.media_formats(DescriptorType::STREAM_OUTPUT, *index, *format)
                } else {
                    vec![*format]
                }
            })
            .map(channels_of)
            .min()
            .unwrap_or(0);
        self.pics.claims("video_basic") || clusters > smallest
    }

    /// Its audio stream ports, one for each AUDIO_UNIT and direction that
    /// has audio streams, in order of unit.
    fn audio_ports(&self) -> Vec<AudioPort> {
        let mut ports = Vec::new();
        if !self.needs_audio_units() {
            return ports;
        }
        for direction in Direction::BOTH {
            let streams = self.audio_streams(direction);
            let video = if self.pics.claims("video_basic") {
                self.video_streams(direction.stream_type()).len()
            } else {
                0
            };
            let units: BTreeSet<u16> = streams
                .iter()
                .map(|(stream, _)| self.audio_unit_of(direction, *stream))
                .collect();
            for (place, unit) in units.into_iter().enumerate() {
                let own: Vec<(u16, StreamFormat)> = streams
                    .iter()
                    .filter(|(stream, _)| self.audio_unit_of(direction, *stream) == unit)
                    .copied()
                    .collect();
                let stated = match direction {
                    Direction::Input => self.pics.audio.listener_channels,
                    Direction::Output => self.pics.audio.talker_channels,
                };
                let clusters = if stated > 0 {
                    stated
                } else {
                    own.first()
                        .map_or(1, |(_, format)| channels_of(*format))
                        .max(1)
                };
                let dynamic = match direction {
                    Direction::Input => {
                        model_fault(self.fault) != Some(MediaModelFault::InputAudioMap)
                    }
                    Direction::Output => self.maps_outputs_dynamically(&own, clusters),
                };
                let fixed = (!dynamic).then(|| self.first_mappings(direction, &own, clusters));
                ports.push(AudioPort {
                    unit,
                    direction,
                    index: u16::try_from(video + place).unwrap_or(u16::MAX),
                    streams: own.iter().map(|(stream, _)| *stream).collect(),
                    clusters,
                    fixed,
                });
            }
        }
        ports
    }

    fn audio_port(&self, payload: &[u8]) -> Option<AudioPort> {
        let (descriptor_type, index) = target(payload)?;
        self.audio_ports()
            .into_iter()
            .find(|port| port.key() == (descriptor_type.0, index))
    }

    /// The mappings a port has now.
    fn port_mappings(&self, port: &AudioPort) -> Vec<AudioMapping> {
        port.fixed.clone().unwrap_or_else(|| {
            self.media_model
                .mappings
                .get(&port.key())
                .cloned()
                .unwrap_or_default()
        })
    }

    /// The mappings of the streams of one direction.
    fn mappings_of(&self, direction: Direction) -> Vec<AudioMapping> {
        self.audio_ports()
            .iter()
            .filter(|port| port.direction == direction)
            .flat_map(|port| self.port_mappings(port))
            .collect()
    }

    /// Gives its dynamic ports the mappings it is delivered with.
    pub(crate) fn start_media_model(&mut self) {
        let mut mappings = PortMappings::new();
        for port in self.audio_ports() {
            if port.fixed.is_some() {
                continue;
            }
            let streams: Vec<(u16, StreamFormat)> = self
                .audio_streams(port.direction)
                .into_iter()
                .filter(|(stream, _)| port.streams.contains(stream))
                .collect();
            let first = self.first_mappings(port.direction, &streams, port.clusters);
            mappings.insert(port.key(), first);
        }
        self.media_model.mappings = mappings;
    }

    /// Comes back from a restart with what controllers set, but for the
    /// mappings with the forgets-audio-mappings fault.
    pub(crate) fn restore_media_model(&mut self, now: Nanos) {
        if model_fault(self.fault) == Some(MediaModelFault::ForgetsAudioMappings) {
            self.start_media_model();
            self.follow_output_mappings(now);
        }
    }

    /// The channel of stream input `stream` that each of its first
    /// `outputs` audio outputs plays, if any.
    pub(crate) fn played_channels(&self, stream: u16, outputs: usize) -> Vec<Option<usize>> {
        let mappings = self.mappings_of(Direction::Input);
        (0..outputs)
            .map(|output| {
                mappings
                    .iter()
                    .find(|found| {
                        found.stream_index == stream && usize::from(found.cluster_offset) == output
                    })
                    .map(|found| usize::from(found.stream_channel))
            })
            .collect()
    }

    /// Adds its AUDIO_UNITs to `model` with what they lead to. Their
    /// stream ports follow those of its VIDEO_UNITs.
    pub(crate) fn add_audio_descriptors(&self, model: &mut EntityModel) {
        let ports = self.audio_ports();
        let Some(last) = ports.iter().map(|port| port.unit).max() else {
            return;
        };
        let broken = model_fault(self.fault);
        let mut runs: BTreeMap<u16, [Run; 2]> =
            (0..=last).map(|unit| (unit, [Run::default(); 2])).collect();
        let format = if broken == Some(MediaModelFault::ClusterNotMbla) {
            AudioClusterFormat::IEC_60958
        } else {
            AudioClusterFormat::MBLA
        };
        for port in &ports {
            let latency = match (port.direction, broken) {
                (Direction::Output, Some(MediaModelFault::TalkerLatencyZero))
                | (Direction::Input, Some(MediaModelFault::ListenerLatencyUnstated)) => 0,
                (Direction::Output, _) => CAPTURE_LATENCY,
                (Direction::Input, _) => PLAYBACK_LATENCY,
            };
            let clusters = Run {
                count: port.clusters,
                base: model.count(DescriptorType::AUDIO_CLUSTER),
            };
            for index in clusters.base..clusters.base + clusters.count {
                model.add(audio_cluster(index, port.unit, latency, format));
            }
            let mut maps = Run::default();
            if let Some(mappings) = &port.fixed {
                maps = Run {
                    count: 1,
                    base: model.count(DescriptorType::AUDIO_MAP),
                };
                model.add(audio_map(maps.base, mappings));
            }
            let port_type = port.direction.port_type();
            model.add(stream_port(port_type, port.index, clusters, maps));
            if let Some([inputs, outputs]) = runs.get_mut(&port.unit) {
                let run = match port.direction {
                    Direction::Input => inputs,
                    Direction::Output => outputs,
                };
                *run = Run {
                    count: 1,
                    base: port.index,
                };
            }
        }
        let mut rates: Vec<u32> = self.pics.audio.sample_rates.iter().copied().collect();
        if rates.is_empty() {
            rates.push(BASIC_RATE);
        }
        for (unit, [inputs, outputs]) in runs {
            let current = self.media_model.rates.get(&unit).copied();
            let current = current.unwrap_or(BASIC_RATE);
            model.add(audio_unit(unit, inputs, outputs, current, &rates));
        }
    }

    /// Whether this module answers an AEM command.
    pub(crate) fn answers_media_command(
        &self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> bool {
        let Some((descriptor_type, index)) = target(payload) else {
            return false;
        };
        match command_type {
            AemCommandType::GET_AUDIO_MAP
            | AemCommandType::ADD_AUDIO_MAPPINGS
            | AemCommandType::REMOVE_AUDIO_MAPPINGS => self.audio_port(payload).is_some(),
            AemCommandType::GET_SAMPLING_RATE | AemCommandType::SET_SAMPLING_RATE => {
                descriptor_type == DescriptorType::AUDIO_UNIT && self.needs_audio_units()
            }
            AemCommandType::SET_STREAM_FORMAT => {
                media_profiles(&self.pics)
                    && Direction::BOTH.into_iter().any(|direction| {
                        direction.stream_type() == descriptor_type
                            && self.stream_format_now(direction, index).is_some()
                    })
            }
            _ => false,
        }
    }

    /// The answer to a command [`Self::answers_media_command`] takes.
    pub(crate) fn media_aem_response(
        &mut self,
        now: Nanos,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let answer = match command_type {
            AemCommandType::GET_AUDIO_MAP => self.audio_map_response(payload),
            AemCommandType::ADD_AUDIO_MAPPINGS | AemCommandType::REMOVE_AUDIO_MAPPINGS => self
                .change_mappings(
                    now,
                    command_type == AemCommandType::ADD_AUDIO_MAPPINGS,
                    payload,
                ),
            AemCommandType::SET_STREAM_FORMAT => self.set_media_format(now, payload),
            _ => {
                self.unit_rate_response(command_type == AemCommandType::SET_SAMPLING_RATE, payload)
            }
        };
        answer.unwrap_or((AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()))
    }

    /// GET_AUDIO_MAP of a stream port without an AUDIO_MAP, whose mappings
    /// always fit one map.
    fn audio_map_response(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let port = self.audio_port(payload)?;
        let mut answer = vec![0; 12];
        answer[..6].copy_from_slice(payload.get(..6)?);
        if port.fixed.is_some() {
            return Some((AemStatus::NOT_SUPPORTED, answer));
        }
        let mappings = self.port_mappings(&port);
        let follows = model_fault(self.fault) == Some(MediaModelFault::MapsCountFollowsMappings);
        put_u16(&mut answer, 6, u16::from(!(follows && mappings.is_empty())));
        if answer[4..6] != [0, 0] {
            return Some((AemStatus::BAD_ARGUMENTS, answer));
        }
        put_u16(&mut answer, 8, u16::try_from(mappings.len()).ok()?);
        answer.extend(mappings.iter().flat_map(mapping_octets));
        Some((AemStatus::SUCCESS, answer))
    }

    /// Whether `mappings` may all be those of `port`: each of a channel its
    /// stream has and a cluster the port has, no two into one cluster of an
    /// input, or into one stream channel of an output.
    fn valid_mappings(&self, port: &AudioPort, mappings: &[AudioMapping]) -> bool {
        let mut fed = BTreeSet::new();
        mappings.iter().all(|mapping| {
            let channels = self
                .stream_format_now(port.direction, mapping.stream_index)
                .map_or(0, channels_of);
            let destination = match port.direction {
                Direction::Input => (mapping.cluster_offset, mapping.cluster_channel),
                Direction::Output => (mapping.stream_index, mapping.stream_channel),
            };
            port.streams.contains(&mapping.stream_index)
                && mapping.stream_channel < channels
                && mapping.cluster_offset < port.clusters
                && mapping.cluster_channel == 0
                && fed.insert(destination)
        })
    }

    /// ADD_AUDIO_MAPPINGS and REMOVE_AUDIO_MAPPINGS: all of a command's
    /// mappings, or none.
    fn change_mappings(
        &mut self,
        now: Nanos,
        adds: bool,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let port = self.audio_port(payload)?;
        let broken = model_fault(self.fault);
        let answer = |status| Some((status, payload.to_vec()));
        let Ok(asked) = AudioMappings::decode(payload) else {
            return answer(AemStatus::BAD_ARGUMENTS);
        };
        let asked: Vec<AudioMapping> = asked.mappings().collect();
        if port.fixed.is_some() {
            return answer(if broken == Some(MediaModelFault::StaticMapTakesMappings) {
                AemStatus::SUCCESS
            } else {
                AemStatus::NOT_SUPPORTED
            });
        }
        let bound = port.direction == Direction::Input
            && port.streams.iter().any(|stream| {
                let input = self.srp.inputs.get(usize::from(*stream));
                input.is_some_and(|input| input.binding.is_some())
            });
        if bound && broken == Some(MediaModelFault::MappingRefusedWhileBound) {
            return answer(AemStatus::STREAM_IS_RUNNING);
        }
        let before = self.port_mappings(&port);
        let mut after = before.clone();
        let accepted = if adds {
            for mapping in &asked {
                if !after.contains(mapping) {
                    after.push(*mapping);
                }
            }
            self.valid_mappings(&port, &after)
        } else {
            after.retain(|mapping| !asked.contains(mapping));
            asked.iter().all(|mapping| before.contains(mapping))
        };
        if !accepted {
            if !adds || broken != Some(MediaModelFault::PartialMappingAdded) {
                return answer(AemStatus::BAD_ARGUMENTS);
            }
            after = before;
            for mapping in asked {
                let mut more = after.clone();
                more.push(mapping);
                if self.valid_mappings(&port, &more) {
                    after = more;
                }
            }
        }
        self.media_model.mappings.insert(port.key(), after);
        if port.direction == Direction::Output {
            self.follow_output_mappings(now);
        }
        answer(if accepted {
            AemStatus::SUCCESS
        } else {
            AemStatus::BAD_ARGUMENTS
        })
    }

    /// GET_SAMPLING_RATE and SET_SAMPLING_RATE of an AUDIO_UNIT.
    fn unit_rate_response(&mut self, sets: bool, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let unit = AudioUnit::decode(self.entity_model().get(descriptor_type, index)?).ok()?;
        let mut current = unit.current_sampling_rate;
        let mut status = AemStatus::SUCCESS;
        if sets {
            if model_fault(self.fault) == Some(MediaModelFault::SetSamplingRateMissing) {
                return Some((AemStatus::NOT_IMPLEMENTED, payload.to_vec()));
            }
            let asked = payload.get(4..8)?.try_into().map(u32::from_be_bytes).ok()?;
            if unit.sampling_rates.contains(&SamplingRate(asked)) {
                current = SamplingRate(asked);
                self.media_model.rates.insert(index, asked);
            } else {
                status = AemStatus::BAD_ARGUMENTS;
            }
        }
        let mut answer = payload.get(..4)?.to_vec();
        answer.extend_from_slice(&current.0.to_be_bytes());
        Some((status, answer))
    }

    /// SET_STREAM_FORMAT of an audio or video stream: a format it lists,
    /// or the one its PICS gives, that has every channel mapped, while the
    /// stream is neither bound nor streaming.
    fn set_media_format(&mut self, now: Nanos, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let direction = Direction::BOTH
            .into_iter()
            .find(|direction| direction.stream_type() == descriptor_type)?;
        let current = self.stream_format_now(direction, index)?;
        let asked = payload.get(4..12)?.try_into().map(u64::from_be_bytes);
        let asked = StreamFormat(asked.ok()?);
        let broken = model_fault(self.fault);
        let slot = usize::from(index);
        let (in_use, port) = match direction {
            Direction::Input => (
                self.srp.inputs.get(slot)?.binding.is_some(),
                self.pics.streams.inputs.get(slot),
            ),
            Direction::Output => (
                self.stream_output_running(index),
                self.pics.streams.outputs.get(slot),
            ),
        };
        let delivered = port.and_then(|port| port.stream_format(&self.pics.audio));
        let listed = self
            .media_formats(descriptor_type, index, current)
            .contains(&asked)
            || delivered == Some(asked);
        let keeps_mapped = asked.is_video()
            || self
                .mappings_of(direction)
                .iter()
                .filter(|mapping| mapping.stream_index == index)
                .all(|mapping| mapping.stream_channel < channels_of(asked));
        let beyond_link = direction == Direction::Output
            && port.is_some_and(|port| self.raw_beyond_link(asked, port.sr_class()));
        let status = if in_use && broken != Some(MediaModelFault::FormatSetWhileStreaming) {
            AemStatus::STREAM_IS_RUNNING
        } else if !listed
            || beyond_link
            || (!keeps_mapped && broken != Some(MediaModelFault::FormatDropsMappedChannel))
        {
            AemStatus::BAD_ARGUMENTS
        } else {
            AemStatus::SUCCESS
        };
        if status == AemStatus::SUCCESS && asked != current {
            match direction {
                Direction::Input => {
                    let input = self.srp.inputs.get_mut(slot)?;
                    input.format = asked;
                    input.locked = false;
                    input.played.clear();
                }
                Direction::Output => self.rebuild_output(now, index, Some(asked)),
            }
        }
        let mut answer = vec![0; 12];
        answer[..4].copy_from_slice(&payload[..4]);
        put_u64(&mut answer, 4, self.stream_format_now(direction, index)?.0);
        Some((status, answer))
    }

    /// Gives stream output `index` a payload of `format`, or of the format
    /// it has, with the mappings and the video choice of the moment, and
    /// advertises it anew.
    pub(crate) fn rebuild_output(&mut self, now: Nanos, index: u16, format: Option<StreamFormat>) {
        let Some(current) = self.stream_format_now(Direction::Output, index) else {
            return;
        };
        let format = format.unwrap_or(current);
        let payload = if self.sends_high(index) {
            Some(Box::new(extended_h264::high_payload(format, self.fault)) as Box<_>)
        } else if format.is_video() {
            let choice = self.media_model.video_choice(index);
            media::video_payload(&self.pics, format, choice, self.fault)
        } else {
            let channels: Vec<u16> = self
                .mappings_of(Direction::Output)
                .iter()
                .filter(|mapping| mapping.stream_index == index)
                .map(|mapping| mapping.stream_channel)
                .collect();
            tone_payload(format, channels, self.fault)
        };
        if let Some(payload) = payload
            && let Some(output) = self.srp.outputs.get_mut(usize::from(index))
        {
            output.payload = payload;
            self.apply_transfer(index);
            self.update_srp(now);
        }
    }

    /// Has the tone of each media audio output follow its mappings.
    fn follow_output_mappings(&mut self, now: Nanos) {
        if !media_profiles(&self.pics) {
            return;
        }
        for (stream, _) in self.audio_streams(Direction::Output) {
            self.rebuild_output(now, stream, None);
        }
    }

    /// Whether the pair-not-together fault keeps audio output `index`
    /// silent, as the video it accompanies is listened to.
    pub(crate) fn holds_back_pair(&self, index: u16) -> bool {
        model_fault(self.fault) == Some(MediaModelFault::PairNotTogether)
            && self.pics.video.paired_audio.iter().any(|pair| {
                pair.direction == Direction::Output
                    && pair.audio_streams.contains(&index)
                    && self.listener_ready(pair.video_stream)
            })
    }

    /// The association ID its PICS gives, 0 without one.
    pub(crate) fn association_id(&self) -> u64 {
        self.pics.video.association().unwrap_or(0)
    }

    /// The entity capabilities its association ID gives it.
    pub(crate) fn association_capabilities(&self) -> EntityCapabilities {
        if self.association_id() == 0 {
            EntityCapabilities(0)
        } else if model_fault(self.fault) == Some(MediaModelFault::AssociationIdNotValid) {
            EntityCapabilities::ASSOCIATION_ID_SUPPORTED
        } else {
            EntityCapabilities::ASSOCIATION_ID_SUPPORTED | EntityCapabilities::ASSOCIATION_ID_VALID
        }
    }
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_audio::at_bit_depth;
    use tslan_cert_engine::media_model::{AudioCluster, AudioMap, StreamPort};

    use super::*;

    const INPUT: DescriptorType = DescriptorType::STREAM_PORT_INPUT;
    const OUTPUT: DescriptorType = DescriptorType::STREAM_PORT_OUTPUT;

    fn dut(pics: &Pics) -> FaultyDut {
        FaultyDut::for_pics(pics, None, false)
    }

    /// Sends a mapping command and gives its status.
    fn change(dut: &mut FaultyDut, adds: bool, port: u16, mappings: &[AudioMapping]) -> AemStatus {
        let mut payload = vec![0; 8];
        put_u16(&mut payload, 0, INPUT.0);
        put_u16(&mut payload, 2, port);
        put_u16(&mut payload, 4, u16::try_from(mappings.len()).unwrap());
        payload.extend(mappings.iter().flat_map(mapping_octets));
        let command = if adds {
            AemCommandType::ADD_AUDIO_MAPPINGS
        } else {
            AemCommandType::REMOVE_AUDIO_MAPPINGS
        };
        assert!(dut.answers_media_command(command, &payload));
        dut.media_aem_response(0, command, &payload).0
    }

    fn set_format(
        dut: &mut FaultyDut,
        stream_type: DescriptorType,
        format: StreamFormat,
    ) -> AemStatus {
        let mut payload = vec![0; 12];
        put_u16(&mut payload, 0, stream_type.0);
        put_u64(&mut payload, 4, format.0);
        dut.media_aem_response(0, AemCommandType::SET_STREAM_FORMAT, &payload)
            .0
    }

    #[test]
    fn an_audio_endpoint_describes_its_channels() {
        let dut = dut(&media::basic_audio());
        let model = dut.entity_model();
        let unit = AudioUnit::decode(model.get(DescriptorType::AUDIO_UNIT, 0).unwrap()).unwrap();
        assert_eq!((unit.input_ports, unit.output_ports), (0..1, 0..1));
        assert_eq!(unit.current_sampling_rate, SamplingRate(48_000));
        assert_eq!(unit.sampling_rates, [SamplingRate(48_000)]);
        let input = StreamPort::decode(model.get(INPUT, 0).unwrap()).unwrap();
        assert_eq!((input.clusters, input.maps.len()), (0..2, 0));
        let output = StreamPort::decode(model.get(OUTPUT, 0).unwrap()).unwrap();
        assert_eq!((output.clusters, output.maps), (2..3, 0..1));
        let map = AudioMap::decode(model.get(DescriptorType::AUDIO_MAP, 0).unwrap()).unwrap();
        assert_eq!(map.mappings, [mapping(0, 0, 0)]);
        let cluster = model.get(DescriptorType::AUDIO_CLUSTER, 2).unwrap();
        let cluster = AudioCluster::decode(cluster).unwrap();
        assert_eq!(cluster.format, AudioClusterFormat::MBLA);
        assert_eq!(
            (cluster.channel_count, cluster.path_latency),
            (1, 1_000_000)
        );
    }

    #[test]
    fn audio_takes_the_index_of_the_video_it_accompanies() {
        let units = |pics: &Pics| -> Vec<(core::ops::Range<u16>, core::ops::Range<u16>)> {
            dut(pics)
                .entity_model()
                .of_type(DescriptorType::AUDIO_UNIT)
                .map(|(_, bytes)| AudioUnit::decode(bytes).unwrap())
                .map(|unit| (unit.input_ports, unit.output_ports))
                .collect()
        };
        assert_eq!(units(&media::av_endpoint()), [(0..0, 4..5), (3..4, 0..0)]);
        assert_eq!(
            units(&media::video_listener()),
            [(0..0, 0..0), (3..4, 0..0)]
        );
        assert_eq!(units(&media::video_talker()), []);
        assert_eq!(units(&crate::voice::assistant_pics()), []);
        assert_eq!(units(&crate::voice::voice_endpoint_pics()).len(), 1);
        assert_eq!(units(&crate::calling::call_endpoint_pics()).len(), 1);
    }

    #[test]
    fn a_refused_mapping_command_adds_nothing() {
        let mut dut = dut(&media::basic_audio());
        assert_eq!(
            change(&mut dut, false, 0, &[mapping(0, 1, 1)]),
            AemStatus::SUCCESS
        );
        for wrong in [mapping(0, 2, 1), mapping(0, 1, 0), mapping(1, 0, 1)] {
            let status = change(&mut dut, true, 0, &[mapping(0, 1, 1), wrong]);
            assert_eq!(status, AemStatus::BAD_ARGUMENTS);
            assert_eq!(dut.mappings_of(Direction::Input), [mapping(0, 0, 0)]);
        }
        assert_eq!(dut.played_channels(0, 2), [Some(0), None]);
        assert_eq!(
            change(&mut dut, true, 0, &[mapping(0, 0, 1)]),
            AemStatus::SUCCESS
        );
        assert_eq!(dut.played_channels(0, 2), [Some(0), Some(0)]);
        let absent = change(&mut dut, false, 0, &[mapping(0, 1, 1)]);
        assert_eq!(absent, AemStatus::BAD_ARGUMENTS);
    }

    #[test]
    fn a_stream_takes_the_formats_it_lists_with_its_mapped_channels() {
        let mut dut = dut(&media::basic_audio());
        let input = DescriptorType::STREAM_INPUT;
        let stereo = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
        let eight = aaf_24_in_32(BASIC_RATE, SrClass::B, 8);
        let output = DescriptorType::STREAM_OUTPUT;
        assert_eq!(
            set_format(&mut dut, output, at_bit_depth(stereo, 32)),
            AemStatus::SUCCESS
        );
        let mono = aaf_24_in_32(BASIC_RATE, SrClass::B, 1);
        assert_eq!(set_format(&mut dut, output, mono), AemStatus::BAD_ARGUMENTS);
        assert_eq!(set_format(&mut dut, input, eight), AemStatus::SUCCESS);
        assert_eq!(
            change(&mut dut, false, 0, &[mapping(0, 1, 1)]),
            AemStatus::SUCCESS
        );
        assert_eq!(
            change(&mut dut, true, 0, &[mapping(0, 7, 1)]),
            AemStatus::SUCCESS
        );
        assert_eq!(
            set_format(&mut dut, input, stereo),
            AemStatus::BAD_ARGUMENTS
        );
        assert_eq!(dut.stream_format_now(Direction::Input, 0), Some(eight));
    }
}
