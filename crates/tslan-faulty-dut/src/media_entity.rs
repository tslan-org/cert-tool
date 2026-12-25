//! The video part of the simulated DUT's entity model, as Basic Video §5
//! describes it: VIDEO_UNIT 0, and VIDEO_UNIT 1 for the inputs of a
//! device that also sends video, a stream port for each video stream, a
//! VIDEO_CLUSTER for each format the stream can carry, and its VIDEO_MAP,
//! or its answer to GET_VIDEO_MAP where it can carry several.

use std::collections::BTreeSet;

use atdecc::descriptor::{DescriptorType, SamplingRate};
use atdecc::{AemCommandType, AemStatus, StreamFormat};
use tslan_cert_engine::Nanos;
use tslan_cert_engine::media_model::{
    Direction, StreamPort, VideoCluster, VideoClusterFormat, VideoFormat,
};
use tslan_cert_engine::media_raw::RawFormat;
use tslan_cert_engine::media_video::{SIZE_720P, SIZE_1080P, mjpeg_format};

use crate::FaultyDut;
use crate::entity::{EntityModel, descriptor, put_u16, put_u32, target};
use crate::extended_h264;
use crate::extended_raw;
use crate::media::{MediaFault, fault};
use crate::media_audio_entity::{MediaModelFault, VideoChoice, model_fault};
use crate::media_raw::{self, raw_cluster_size};

/// The commands answered from its VIDEO_CLUSTERs and stream ports.
const VIDEO_COMMANDS: [AemCommandType; 5] = [
    AemCommandType::GET_SAMPLING_RATE,
    AemCommandType::SET_SAMPLING_RATE,
    AemCommandType::GET_VIDEO_FORMAT,
    AemCommandType::SET_VIDEO_FORMAT,
    AemCommandType::GET_VIDEO_MAP,
];

/// How long after a picture's presentation time its display shows it, in
/// nanoseconds.
const DISPLAY_LATENCY: u32 = 20_000_000;

/// How long its talker has a raw line before the line's first AVTPDU goes,
/// in nanoseconds.
const RAW_LATENCY: u32 = 1_000_000;

/// A run of descriptors of one type: how many, and the first one's index.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Run {
    pub count: u16,
    pub base: u16,
}

/// A STREAM_PORT_INPUT or STREAM_PORT_OUTPUT (IEEE 1722.1-2021, 7.2.13),
/// without controls.
pub(crate) fn stream_port(
    descriptor_type: DescriptorType,
    index: u16,
    clusters: Run,
    maps: Run,
) -> Vec<u8> {
    let mut bytes = vec![0; 20];
    put_u16(&mut bytes, 0, descriptor_type.0);
    put_u16(&mut bytes, 2, index);
    put_u16(&mut bytes, 12, clusters.count);
    put_u16(&mut bytes, 14, clusters.base);
    put_u16(&mut bytes, 16, maps.count);
    put_u16(&mut bytes, 18, maps.base);
    bytes
}

/// A VIDEO_UNIT (7.2.4) with stream ports alone.
fn video_unit(index: u16, inputs: Run, outputs: Run) -> Vec<u8> {
    let mut bytes = descriptor(136, DescriptorType::VIDEO_UNIT, index, "video");
    put_u16(&mut bytes, 72, inputs.count);
    put_u16(&mut bytes, 74, inputs.base);
    put_u16(&mut bytes, 76, outputs.count);
    put_u16(&mut bytes, 78, outputs.base);
    bytes
}

/// What a VIDEO_CLUSTER says beside its index.
struct ClusterShape {
    format: VideoClusterFormat,
    size: (u16, u16),
    sizes: Vec<(u16, u16)>,
    rate: u32,
    rates: Vec<u32>,
    /// Its current aspect ratio, and the only one it lists.
    aspect: u16,
    color_space: u16,
    path_latency: u32,
}

/// The aspect ratio of square pixels, and the one the
/// cluster-aspect-not-square fault gives.
const SQUARE: u16 = 0x0101;
const FOUR_TO_THREE: u16 = 0x0403;

fn frame_size((width, height): (u16, u16)) -> u32 {
    u32::from(width) << 16 | u32::from(height)
}

/// A VIDEO_CLUSTER (7.2.17) of a VIDEO_UNIT, without content protection.
fn video_cluster(index: u16, unit: u16, shape: &ClusterShape) -> Vec<u8> {
    let mut bytes = descriptor(
        VideoCluster::FIXED_LEN,
        DescriptorType::VIDEO_CLUSTER,
        index,
        &shape.format.name(),
    );
    put_u16(&mut bytes, 70, DescriptorType::VIDEO_UNIT.0);
    put_u16(&mut bytes, 72, unit);
    put_u32(&mut bytes, 76, shape.path_latency);
    put_u32(&mut bytes, 80, shape.path_latency);
    bytes[84] = shape.format.0;
    put_u32(&mut bytes, 93, SamplingRate(shape.rate).0);
    put_u16(&mut bytes, 101, shape.aspect);
    put_u32(&mut bytes, 107, frame_size(shape.size));
    put_u16(&mut bytes, 115, shape.color_space);
    let sizes: Vec<u8> = shape
        .sizes
        .iter()
        .flat_map(|size| frame_size(*size).to_be_bytes())
        .collect();
    let rates = shape.rates.iter();
    let rates = rates.flat_map(|rate| SamplingRate(*rate).0.to_be_bytes());
    let lists: [(usize, usize, Vec<u8>); 5] = [
        (89, 4, vec![0; 4]),
        (97, 4, rates.collect()),
        (103, 2, shape.aspect.to_be_bytes().to_vec()),
        (111, 4, sizes),
        (117, 2, shape.color_space.to_be_bytes().to_vec()),
    ];
    for (offset_at, entry_length, octets) in lists {
        let start = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        let count = u16::try_from(octets.len() / entry_length).unwrap_or(u16::MAX);
        put_u16(&mut bytes, offset_at, start);
        put_u16(&mut bytes, offset_at + 2, count);
        bytes.extend_from_slice(&octets);
    }
    bytes
}

/// The mapping of a stream to the cluster at `offset` from its port's
/// first.
fn video_mapping(stream: u16, offset: u16) -> [u8; 8] {
    let mut bytes = [0; 8];
    put_u16(&mut bytes, 0, stream);
    put_u16(&mut bytes, 6, offset);
    bytes
}

/// A VIDEO_MAP (7.2.20) of one mapping.
fn video_map(index: u16, mapping: [u8; 8]) -> Vec<u8> {
    let mut bytes = vec![0; 8];
    put_u16(&mut bytes, 0, DescriptorType::VIDEO_MAP.0);
    put_u16(&mut bytes, 2, index);
    put_u16(&mut bytes, 4, 8);
    put_u16(&mut bytes, 6, 1);
    bytes.extend_from_slice(&mapping);
    bytes
}

/// The formats of the clusters for a stream that lists `formats`, in the
/// order it lists them.
fn cluster_formats(formats: &[StreamFormat]) -> Vec<VideoClusterFormat> {
    let mut found = Vec::new();
    for format in formats
        .iter()
        .filter_map(|format| VideoClusterFormat::of_stream(*format))
    {
        if !found.contains(&format) {
            found.push(format);
        }
    }
    found
}

impl FaultyDut {
    /// The format a video stream has now, and those it lists.
    fn video_stream(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<(StreamFormat, Vec<StreamFormat>)> {
        let slot = usize::from(index);
        let current = if descriptor_type == DescriptorType::STREAM_OUTPUT {
            self.srp.outputs.get(slot)?.payload.format()
        } else {
            self.srp.inputs.get(slot)?.format
        };
        current
            .is_video()
            .then(|| (current, self.media_formats(descriptor_type, index, current)))
    }

    /// Its video streams of one type, in the order of their stream ports.
    pub(crate) fn video_streams(&self, descriptor_type: DescriptorType) -> Vec<u16> {
        let count = if descriptor_type == DescriptorType::STREAM_OUTPUT {
            self.srp.outputs.len()
        } else {
            self.srp.inputs.len()
        };
        (0..u16::try_from(count).unwrap_or(u16::MAX))
            .filter(|index| self.video_stream(descriptor_type, *index).is_some())
            .collect()
    }

    /// The VIDEO_UNIT of its video streams of one type: its inputs are in
    /// VIDEO_UNIT 1 where it also sends video.
    pub(crate) fn video_unit_of(&self, descriptor_type: DescriptorType) -> u16 {
        let second = descriptor_type == DescriptorType::STREAM_INPUT
            && !self.video_streams(DescriptorType::STREAM_OUTPUT).is_empty();
        u16::from(second)
    }

    /// The sizes the VIDEO_CLUSTER of `format` lists for a stream that
    /// lists `formats`.
    fn cluster_sizes(
        &self,
        format: VideoClusterFormat,
        formats: &[StreamFormat],
    ) -> Vec<(u16, u16)> {
        let mut sizes: Vec<(u16, u16)> = Vec::new();
        for listed in formats {
            let size = match format {
                VideoClusterFormat::MJPEG => {
                    mjpeg_format(*listed).map(|mjpeg| (mjpeg.width, mjpeg.height))
                }
                VideoClusterFormat::RVF => RawFormat::of(*listed).map(|raw| raw.size()),
                _ => None,
            };
            sizes.extend(size);
        }
        if format == VideoClusterFormat::H264 {
            sizes.extend(media_raw::sizes(&self.pics.video.h264_sizes));
        }
        let mut seen = BTreeSet::new();
        sizes.retain(|size| seen.insert(*size));
        sizes
    }

    /// The VIDEO_CLUSTER of `format` for stream `index`, which has
    /// `current` and lists `formats`.
    fn cluster_shape(
        &self,
        stream_type: DescriptorType,
        index: u16,
        format: VideoClusterFormat,
        (current, formats): (StreamFormat, &[StreamFormat]),
    ) -> ClusterShape {
        let broken = model_fault(self.fault);
        let talks = stream_type == DescriptorType::STREAM_OUTPUT;
        let choice = if talks {
            self.media_model.video_choice(index)
        } else {
            VideoChoice::default()
        };
        let high = talks && self.sends_high(index);
        let mut sizes = self.cluster_sizes(format, formats);
        if talks && format == VideoClusterFormat::H264 {
            sizes.retain(|size| (*size == extended_h264::HIGH_SIZE) == high);
        }
        let mjpeg = mjpeg_format(current).filter(|_| format == VideoClusterFormat::MJPEG);
        let is_raw = format == VideoClusterFormat::RVF;
        let raw = RawFormat::of(current).filter(|_| is_raw);
        let mut size = mjpeg
            .map(|mjpeg| (mjpeg.width, mjpeg.height))
            .or_else(|| raw.map(|raw| raw_cluster_size(raw, self.video_fault())))
            .or_else(|| choice.size.filter(|_| format == VideoClusterFormat::H264))
            .or_else(|| sizes.first().copied())
            .unwrap_or_default();
        if talks && mjpeg.is_some() && broken == Some(MediaModelFault::ClusterSizeDiffers) {
            size = if size == SIZE_720P {
                SIZE_1080P
            } else {
                SIZE_720P
            };
        }
        if !sizes.contains(&size) {
            sizes.push(size);
        }
        let (mut rate, mut rates) = if high {
            (extended_h264::HIGH_RATE, vec![extended_h264::HIGH_RATE])
        } else {
            self.cluster_rates(talks, format, current, formats)
        };
        let slowest = rates.first().copied().unwrap_or(rate).max(1);
        if !is_raw {
            if let Some(chosen) = choice.rate {
                rate = chosen;
            } else if fault(self.fault) == Some(MediaFault::WrongFrameRate) {
                rate = 60;
            }
            if !rates.contains(&rate) {
                rates.push(rate);
            }
        }
        let latency = match (talks, raw) {
            (true, Some(_)) => RAW_LATENCY,
            (true, None) if high => {
                extended_h264::periods_held(self.fault) * 1_000_000_000u32.div_ceil(slowest)
            }
            (true, None) => 1_000_000_000u32.div_ceil(slowest),
            (false, _) => DISPLAY_LATENCY + self.whole_picture_latency(rate, size.1),
        };
        let states_none = match broken {
            Some(MediaModelFault::VideoLatencyZero) => talks,
            Some(MediaModelFault::VideoListenerLatencyUnstated) => !talks,
            _ => false,
        };
        ClusterShape {
            format,
            size,
            sizes,
            rate,
            rates,
            aspect: if broken == Some(MediaModelFault::ClusterAspectNotSquare) {
                FOUR_TO_THREE
            } else {
                SQUARE
            },
            color_space: raw
                .or_else(|| formats.iter().find_map(|listed| RawFormat::of(*listed)))
                .filter(|_| is_raw)
                .map_or(0, |raw| extended_raw::cluster_color_space(raw, self.fault)),
            path_latency: if states_none { 0 } else { latency },
        }
    }

    /// Adds its VIDEO_UNITs to `model` with what they lead to, for a DUT
    /// with video streams that claims the Basic Video Profile. Its indexes
    /// follow those `model` has of the same type.
    pub(crate) fn add_video_descriptors(&self, model: &mut EntityModel) {
        if !self.pics.claims("video_basic") {
            return;
        }
        let maps_missing = model_fault(self.fault) == Some(MediaModelFault::NoVideoMap);
        let mut runs = [Run::default(); 2];
        for (run, direction) in runs.iter_mut().zip(Direction::BOTH) {
            let (stream_type, port_type) = (direction.stream_type(), direction.port_type());
            let unit = self.video_unit_of(stream_type);
            run.base = model.count(port_type);
            for stream in self.video_streams(stream_type) {
                let Some((current, formats)) = self.video_stream(stream_type, stream) else {
                    continue;
                };
                let found = cluster_formats(&formats);
                let clusters = Run {
                    count: u16::try_from(found.len()).unwrap_or(u16::MAX),
                    base: model.count(DescriptorType::VIDEO_CLUSTER),
                };
                for (index, format) in (clusters.base..).zip(&found) {
                    let shape =
                        self.cluster_shape(stream_type, stream, *format, (current, &formats));
                    model.add(video_cluster(index, unit, &shape));
                }
                let mut maps = Run::default();
                if found.len() == 1 && !maps_missing {
                    maps = Run {
                        count: 1,
                        base: model.count(DescriptorType::VIDEO_MAP),
                    };
                    model.add(video_map(maps.base, video_mapping(stream, 0)));
                }
                let port = run.base + run.count;
                model.add(stream_port(port_type, port, clusters, maps));
                run.count += 1;
            }
        }
        let [inputs, outputs] = runs;
        if self.video_unit_of(DescriptorType::STREAM_INPUT) == 0 {
            if inputs.count + outputs.count > 0 {
                model.add(video_unit(0, inputs, outputs));
            }
            return;
        }
        model.add(video_unit(0, Run::default(), outputs));
        if inputs.count > 0 {
            model.add(video_unit(1, inputs, Run::default()));
        }
    }

    /// The stream that a VIDEO_CLUSTER is for, and the cluster's format.
    fn video_cluster_stream(
        &self,
        cluster: u16,
    ) -> Option<(DescriptorType, u16, VideoClusterFormat)> {
        let mut before = 0;
        for direction in Direction::BOTH {
            let stream_type = direction.stream_type();
            for stream in self.video_streams(stream_type) {
                let found = cluster_formats(&self.video_stream(stream_type, stream)?.1);
                let offset = usize::from(cluster - before);
                if let Some(format) = found.get(offset) {
                    return Some((stream_type, stream, *format));
                }
                before += u16::try_from(found.len()).ok()?;
            }
        }
        None
    }

    /// SET_SAMPLING_RATE and SET_VIDEO_FORMAT of a VIDEO_CLUSTER: a
    /// talker's takes each rate and size it lists while its stream is
    /// stopped, and every cluster takes what it has.
    fn set_video_cluster(
        &mut self,
        now: Nanos,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let (_, index) = target(payload)?;
        let cluster = self
            .entity_model()
            .get(DescriptorType::VIDEO_CLUSTER, index)
            .and_then(|bytes| VideoCluster::decode(bytes).ok())?;
        let (stream_type, stream, format) = self.video_cluster_stream(index)?;
        let mut choice = self.media_model.video_choice(stream);
        let sets_rate = command_type == AemCommandType::SET_SAMPLING_RATE;
        let accepted = if sets_rate {
            let asked = payload.get(4..8)?.try_into().map(u32::from_be_bytes).ok()?;
            choice.rate = Some(asked);
            if format == VideoClusterFormat::RVF {
                cluster.current_sampling_rate == SamplingRate(asked)
            } else {
                cluster.sampling_rates.contains(&SamplingRate(asked))
            }
        } else {
            let asked = payload.get(4..).and_then(VideoFormat::decode)?;
            let size = (asked.frame_size.width, asked.frame_size.height);
            if format == VideoClusterFormat::H264 {
                choice.size = Some(size);
            }
            let same_but_size = VideoFormat {
                frame_size: cluster.current.frame_size,
                ..asked
            } == cluster.current;
            let sizes_change =
                format == VideoClusterFormat::H264 && stream_type == DescriptorType::STREAM_OUTPUT;
            asked == cluster.current
                || (same_but_size && sizes_change && cluster.sizes.contains(&asked.frame_size))
        };
        let refuses_rates =
            sets_rate && model_fault(self.fault) == Some(MediaModelFault::FrameRateChoiceRefused);
        let talks = stream_type == DescriptorType::STREAM_OUTPUT;
        let status = if refuses_rates {
            AemStatus::NOT_SUPPORTED
        } else if talks && self.stream_output_running(stream) {
            AemStatus::STREAM_IS_RUNNING
        } else if !accepted {
            AemStatus::BAD_ARGUMENTS
        } else {
            AemStatus::SUCCESS
        };
        if status == AemStatus::SUCCESS && talks {
            self.media_model.choose_video(stream, choice);
            self.rebuild_output(now, stream, None);
        }
        let reads = if sets_rate {
            AemCommandType::GET_SAMPLING_RATE
        } else {
            AemCommandType::GET_VIDEO_FORMAT
        };
        let (_, answer) = self.video_cluster_response(reads, payload)?;
        Some((status, answer))
    }

    /// Whether this module answers an AEM command.
    pub(crate) fn answers_video_command(
        &self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> bool {
        VIDEO_COMMANDS.contains(&command_type)
            && self.pics.claims("video_basic")
            && target(payload).is_some_and(|(descriptor_type, _)| {
                [
                    DescriptorType::VIDEO_CLUSTER,
                    DescriptorType::STREAM_PORT_INPUT,
                    DescriptorType::STREAM_PORT_OUTPUT,
                ]
                .contains(&descriptor_type)
            })
    }

    /// The answer to a command [`Self::answers_video_command`] takes.
    pub(crate) fn video_aem_response(
        &mut self,
        now: Nanos,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let answer = match command_type {
            AemCommandType::GET_VIDEO_MAP => self.video_map_response(payload),
            AemCommandType::SET_SAMPLING_RATE | AemCommandType::SET_VIDEO_FORMAT => {
                self.set_video_cluster(now, command_type, payload)
            }
            AemCommandType::GET_VIDEO_FORMAT
                if model_fault(self.fault) == Some(MediaModelFault::GetVideoFormatMissing) =>
            {
                Some((AemStatus::NOT_IMPLEMENTED, payload.to_vec()))
            }
            _ => self.video_cluster_response(command_type, payload),
        };
        answer.unwrap_or((AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()))
    }

    /// GET_SAMPLING_RATE and GET_VIDEO_FORMAT, as the descriptor says.
    fn video_cluster_response(
        &self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let model = self.entity_model();
        let cluster = VideoCluster::decode(model.get(descriptor_type, index)?).ok()?;
        let mut answer = payload.get(..4)?.to_vec();
        if command_type == AemCommandType::GET_SAMPLING_RATE {
            answer.extend_from_slice(&cluster.current_sampling_rate.0.to_be_bytes());
        } else {
            answer.extend_from_slice(&cluster.current.encode());
        }
        Some((AemStatus::SUCCESS, answer))
    }

    /// GET_VIDEO_MAP of a stream port: the cluster of its stream's current
    /// format.
    fn video_map_response(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (port_type, index) = target(payload)?;
        let model = self.entity_model();
        let port = StreamPort::decode(model.get(port_type, index)?).ok()?;
        let stream_type = if port_type == DescriptorType::STREAM_PORT_OUTPUT {
            DescriptorType::STREAM_OUTPUT
        } else {
            DescriptorType::STREAM_INPUT
        };
        let unit = model.get(DescriptorType::VIDEO_UNIT, self.video_unit_of(stream_type))?;
        let base_at = if stream_type == DescriptorType::STREAM_INPUT {
            74
        } else {
            78
        };
        let base = u16::from_be_bytes([unit[base_at], unit[base_at + 1]]);
        let streams = self.video_streams(stream_type);
        let stream = *streams.get(usize::from(index.checked_sub(base)?))?;
        let mut answer = vec![0; 12];
        answer[..6].copy_from_slice(payload.get(..6)?);
        put_u16(&mut answer, 6, 1);
        if answer[4..6] != [0, 0] {
            return Some((AemStatus::BAD_ARGUMENTS, answer));
        }
        let (current, formats) = self.video_stream(stream_type, stream)?;
        let current = VideoClusterFormat::of_stream(current)?;
        let offset = cluster_formats(&formats)
            .iter()
            .position(|format| *format == current)?;
        if port.clusters.len() > offset {
            put_u16(&mut answer, 8, 1);
            answer.extend_from_slice(&video_mapping(stream, u16::try_from(offset).ok()?));
        }
        Some((AemStatus::SUCCESS, answer))
    }
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_model::{
        AspectRatio, FrameSize, VideoFormat, VideoMap, VideoUnit,
    };

    use super::*;
    use crate::media::{video_listener, video_talker};

    fn command(descriptor_type: DescriptorType, index: u16) -> Vec<u8> {
        let mut payload = descriptor_type.0.to_be_bytes().to_vec();
        payload.extend_from_slice(&index.to_be_bytes());
        payload
    }

    #[test]
    fn a_talker_maps_each_stream_to_its_one_cluster() {
        let dut = FaultyDut::for_pics(&video_talker(), None, false);
        let model = dut.entity_model();
        let unit = VideoUnit::decode(model.get(DescriptorType::VIDEO_UNIT, 0).unwrap()).unwrap();
        assert_eq!(unit.output_ports, 0..4);
        assert!(unit.input_ports.is_empty());
        for (index, format) in [
            (0, VideoClusterFormat::MJPEG),
            (1, VideoClusterFormat::H264),
        ] {
            let port = model.get(DescriptorType::STREAM_PORT_OUTPUT, index);
            let port = StreamPort::decode(port.unwrap()).unwrap();
            assert_eq!(port.clusters, index..index + 1);
            assert_eq!(port.maps, index..index + 1);
            let map = VideoMap::decode(model.get(DescriptorType::VIDEO_MAP, index).unwrap());
            assert_eq!(map.unwrap().mappings[0].stream_index, index);
            let cluster = model.get(DescriptorType::VIDEO_CLUSTER, index).unwrap();
            let cluster = VideoCluster::decode(cluster).unwrap();
            assert_eq!(cluster.format, format);
            assert_eq!(cluster.current_sampling_rate, SamplingRate(30));
            assert_eq!(cluster.sampling_rates, [15, 30].map(SamplingRate));
            assert_eq!(cluster.path_latency, 66_666_667);
            let square = AspectRatio {
                width: 1,
                height: 1,
            };
            assert_eq!(cluster.current.aspect_ratio, square);
            assert_eq!(cluster.aspect_ratios, [square]);
            assert_eq!(cluster.format_specifics, [0]);
            assert!(cluster.sizes.contains(&cluster.current.frame_size));
        }
    }

    #[test]
    fn a_listener_of_two_formats_names_the_current_one() {
        let mut dut = FaultyDut::for_pics(&video_listener(), None, false);
        let model = dut.entity_model();
        assert_eq!(model.count(DescriptorType::STREAM_PORT_INPUT), 4);
        assert_eq!(model.count(DescriptorType::VIDEO_MAP), 0);
        for (port, stream, offset) in [(0, 1, 0), (1, 2, 1), (2, 3, 2)] {
            let mut request = command(DescriptorType::STREAM_PORT_INPUT, port);
            request.extend_from_slice(&[0; 4]);
            let (status, answer) =
                dut.video_aem_response(0, AemCommandType::GET_VIDEO_MAP, &request);
            assert_eq!(status, AemStatus::SUCCESS);
            assert_eq!(answer[12..], video_mapping(stream, offset));
        }
    }

    #[test]
    fn a_cluster_answers_as_its_descriptor_says() {
        let mut dut = FaultyDut::for_pics(&video_talker(), None, false);
        let request = command(DescriptorType::VIDEO_CLUSTER, 0);
        let (status, answer) =
            dut.video_aem_response(0, AemCommandType::GET_VIDEO_FORMAT, &request);
        assert_eq!(status, AemStatus::SUCCESS);
        let format = VideoFormat::decode(&answer[4..]).unwrap();
        let expected = FrameSize {
            width: 1280,
            height: 720,
        };
        assert_eq!(format.frame_size, expected);
        let absent = command(DescriptorType::VIDEO_CLUSTER, 4);
        let (status, _) = dut.video_aem_response(0, AemCommandType::GET_SAMPLING_RATE, &absent);
        assert_eq!(status, AemStatus::NO_SUCH_DESCRIPTOR);
    }

    #[test]
    fn a_stopped_talker_takes_each_rate_and_size_it_lists() {
        let mut dut = FaultyDut::for_pics(&video_talker(), None, false);
        let mut request = command(DescriptorType::VIDEO_CLUSTER, 1);
        request.extend_from_slice(&15u32.to_be_bytes());
        let set_rate = AemCommandType::SET_SAMPLING_RATE;
        let answer = dut.video_aem_response(0, set_rate, &request);
        assert_eq!(answer, (AemStatus::SUCCESS, request.clone()));
        request[7] = 50;
        let (status, answer) = dut.video_aem_response(0, set_rate, &request);
        assert_eq!((status, answer[7]), (AemStatus::BAD_ARGUMENTS, 15));

        let get = command(DescriptorType::VIDEO_CLUSTER, 1);
        let (_, answer) = dut.video_aem_response(0, AemCommandType::GET_VIDEO_FORMAT, &get);
        let mut format = VideoFormat::decode(&answer[4..]).unwrap();
        format.frame_size = FrameSize {
            width: 1920,
            height: 1080,
        };
        let request = [get, format.encode()].concat();
        let answer = dut.video_aem_response(0, AemCommandType::SET_VIDEO_FORMAT, &request);
        assert_eq!(answer, (AemStatus::SUCCESS, request));
    }
}
