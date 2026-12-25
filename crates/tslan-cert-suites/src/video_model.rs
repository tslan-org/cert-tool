//! What the Basic Video tests read of the DUT before they judge it: its
//! streams with the VIDEO_CLUSTERs they lead to, and the row of the
//! profile's link rate tables it is on.

use atdecc::descriptor::SamplingRate;
use atdecc::stream_format::StreamFormat;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::entity_model::{self, EntityModel};
use tslan_cert_engine::link_rate::link_rate_mbps;
use tslan_cert_engine::media::{self, MediaModel, MediaStream};
use tslan_cert_engine::media_model::{
    Direction, FrameSize, Media, MediaDescriptors, VideoCluster, VideoClusterFormat,
};
use tslan_cert_engine::video_limits::LinkRow;
use tslan_cert_engine::{Evidence, Harness, Outcome};

use crate::Pics;

/// The DUT's streams and the clusters of its VIDEO_UNITs.
#[derive(Debug, Clone, Default)]
pub struct VideoModel {
    pub streams: MediaModel,
    pub media: MediaDescriptors,
}

impl VideoModel {
    /// The model `media` gives, of the configuration it was read from.
    pub fn of(configuration: u16, media: MediaDescriptors) -> Self {
        let (inputs, outputs) = media
            .streams
            .iter()
            .cloned()
            .partition(MediaStream::is_input);
        Self {
            streams: MediaModel {
                configuration,
                inputs,
                outputs,
                ..MediaModel::default()
            },
            media,
        }
    }

    /// The VIDEO_CLUSTER `stream` is carried with in its current format.
    pub fn cluster(&self, stream: &MediaStream) -> Option<&VideoCluster> {
        let format = VideoClusterFormat::of_stream(stream.current_format)?;
        let found = self
            .media
            .stream_clusters(direction_of(stream), stream.index)?;
        found
            .clusters
            .iter()
            .filter_map(|index| self.media.video_cluster(*index))
            .find(|cluster| cluster.format == format)
    }

    /// The VIDEO_CLUSTERs of `format` that its video stream ports lead to
    /// in `direction`.
    pub fn clusters(&self, direction: Direction, format: VideoClusterFormat) -> Vec<&VideoCluster> {
        self.media
            .unit_ports(Media::Video, direction)
            .into_iter()
            .flat_map(|port| port.port.clusters)
            .filter_map(|index| self.media.video_cluster(index))
            .filter(|cluster| cluster.format == format)
            .collect()
    }
}

/// Whether `stream` is an input or an output.
pub(crate) fn direction_of(stream: &MediaStream) -> Direction {
    if stream.is_input() {
        Direction::Input
    } else {
        Direction::Output
    }
}

/// Whether `cluster` lists `size`.
pub(crate) fn lists_size(cluster: &VideoCluster, (width, height): (u16, u16)) -> bool {
    cluster.sizes.contains(&FrameSize { width, height })
}

/// Frames per second, `None` for a rate of 0.
pub(crate) fn frames_per_second(rate: SamplingRate) -> Option<f64> {
    (rate.base_frequency() != 0).then(|| media::sampling_rate_hertz(rate))
}

/// Whether `cluster` lists a frame rate that `wanted` picks.
pub(crate) fn lists_rate(cluster: &VideoCluster, wanted: impl Fn(f64) -> bool) -> bool {
    cluster
        .sampling_rates
        .iter()
        .filter_map(|rate| frames_per_second(*rate))
        .any(wanted)
}

/// Every format the streams list, each once.
pub(crate) fn all_formats(streams: &[MediaStream]) -> Vec<StreamFormat> {
    let mut formats: Vec<StreamFormat> = Vec::new();
    for format in streams.iter().flat_map(|stream| &stream.formats) {
        if !formats.contains(format) {
            formats.push(*format);
        }
    }
    formats
}

fn read(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
) -> Result<(VideoModel, EntityModel), AtdeccError> {
    let model = entity_model::read_model(atdecc, harness, 0)?;
    let configuration = model
        .entity()
        .map_or(0, |entity| entity.current_configuration);
    let mut media = model.media(configuration);
    for direction in Direction::BOTH {
        for port in media.unit_ports(Media::Video, direction) {
            if !port.port.has_dynamic_mappings() {
                continue;
            }
            let read = atdecc.video_maps(harness, 0, direction.port_type(), port.port.index);
            if let Ok(maps) = read {
                media.set_video_mappings(direction, port.port.index, maps.concat());
            }
        }
    }
    Ok((VideoModel::of(configuration, media), model))
}

/// Reads the DUT's streams and their clusters through its ATDECC entity,
/// or gives the outcome that says why they cannot be read.
pub(crate) fn read_video(
    harness: &mut dyn Harness,
) -> Result<(Atdecc, VideoModel, Vec<Evidence>), Outcome> {
    let (atdecc, model, _, evidence) = read_video_and_entity(harness)?;
    Ok((atdecc, model, evidence))
}

/// [`read_video`] with every descriptor, for a test that needs others too.
pub(crate) fn read_video_and_entity(
    harness: &mut dyn Harness,
) -> Result<(Atdecc, VideoModel, EntityModel, Vec<Evidence>), Outcome> {
    let mut atdecc = Atdecc::new(harness);
    match read(&mut atdecc, harness) {
        Ok((model, entity)) => {
            let evidence = vec![Evidence {
                time: harness.now(),
                note: format!(
                    "read the entity model: {} stream inputs, {} stream outputs and {} \
                     VIDEO_CLUSTERs",
                    model.streams.inputs.len(),
                    model.streams.outputs.len(),
                    model.media.video_clusters.len()
                ),
            }];
            Ok((atdecc, model, entity, evidence))
        }
        Err(error) => Err(Outcome::inconclusive(
            format!("the DUT's entity model cannot be read: {error}"),
            Vec::new(),
        )),
    }
}

/// The link rate in Mb/s and its row, or the outcome when it is not
/// settled.
pub(crate) fn link_row(harness: &dyn Harness, pics: &Pics) -> Result<(u32, LinkRow), Outcome> {
    link_rate_mbps(harness, pics, 0)
        .map(|rate| (rate, LinkRow::of(rate)))
        .map_err(|error| Outcome::inconclusive(error.to_string(), Vec::new()))
}
