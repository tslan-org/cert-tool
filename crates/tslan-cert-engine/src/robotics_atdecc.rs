//! The DUT's sensor model, as the robotics tests read it over ATDECC:
//! its streams, SENSOR_CLUSTERs and SENSOR_MAPs.

use atdecc::DescriptorType;
use atdecc::descriptor::{StreamDescriptor, StreamPortDescriptor};

use crate::atdecc::{Atdecc, AtdeccError};
use crate::entity_model::read_summary;
use crate::tscf::{SensorCluster, SensorMapping, decode_sensor_map};
use crate::{Harness, PortIndex};

/// Which side of the DUT's entity model a sensor model describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// STREAM_OUTPUT and STREAM_PORT_OUTPUT: what it sends.
    Output,
    /// STREAM_INPUT and STREAM_PORT_INPUT: what it takes.
    Input,
}

impl Side {
    fn stream_type(self) -> DescriptorType {
        match self {
            Self::Output => DescriptorType::STREAM_OUTPUT,
            Self::Input => DescriptorType::STREAM_INPUT,
        }
    }

    fn port_type(self) -> DescriptorType {
        match self {
            Self::Output => DescriptorType::STREAM_PORT_OUTPUT,
            Self::Input => DescriptorType::STREAM_PORT_INPUT,
        }
    }

    /// The descriptor names, for messages.
    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Output => ("STREAM_OUTPUT", "STREAM_PORT_OUTPUT"),
            Self::Input => ("STREAM_INPUT", "STREAM_PORT_INPUT"),
        }
    }
}

/// A STREAM_INPUT or STREAM_OUTPUT, the fields the sensor tests use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorStream {
    pub index: u16,
    pub current_format: u64,
    pub formats: Vec<u64>,
}

/// A mapping of a cluster to a stream signal, its cluster resolved to a
/// SENSOR_CLUSTER index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedMapping {
    pub stream_index: u16,
    pub signal: u16,
    /// The SENSOR_CLUSTER, or none if the cluster offset lies outside its
    /// stream port's clusters.
    pub cluster: Option<u16>,
}

/// One side of the DUT's sensor model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SensorModel {
    pub streams: Vec<SensorStream>,
    /// The SENSOR_CLUSTERs of the side's stream ports.
    pub clusters: Vec<SensorCluster>,
    pub mappings: Vec<ResolvedMapping>,
}

impl SensorModel {
    /// The SENSOR_CLUSTER with this index, if the side has it.
    pub fn cluster(&self, index: u16) -> Option<&SensorCluster> {
        self.clusters.iter().find(|cluster| cluster.index == index)
    }

    /// The cluster mapped to `signal` of stream `stream_index`.
    pub fn cluster_for(&self, stream_index: u16, signal: u16) -> Option<&SensorCluster> {
        self.mappings
            .iter()
            .find(|mapping| mapping.stream_index == stream_index && mapping.signal == signal)
            .and_then(|mapping| mapping.cluster)
            .and_then(|index| self.cluster(index))
    }

    /// The mappings of stream `stream_index`.
    pub fn mappings_of(&self, stream_index: u16) -> Vec<ResolvedMapping> {
        self.mappings
            .iter()
            .filter(|mapping| mapping.stream_index == stream_index)
            .copied()
            .collect()
    }

    /// The stream with this index, if the side has it.
    pub fn stream(&self, index: u16) -> Option<&SensorStream> {
        self.streams.iter().find(|stream| stream.index == index)
    }
}

/// Reads one side of the DUT's sensor model: every stream of the side,
/// and the SENSOR_CLUSTERs and SENSOR_MAPs of each of its stream ports.
pub fn read_sensor_model(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    side: Side,
) -> Result<SensorModel, AtdeccError> {
    let summary = read_summary(atdecc, harness, port)?;
    let configuration = summary.configuration;
    let mut model = SensorModel::default();
    for index in 0..summary.count(side.stream_type()) {
        let octets =
            atdecc.read_descriptor(harness, port, configuration, side.stream_type(), index)?;
        let stream = StreamDescriptor::decode(&octets)
            .map_err(|_| AtdeccError::Malformed(side.names().0))?;
        model.streams.push(SensorStream {
            index,
            current_format: stream.current_format.0,
            formats: stream.formats().map(|format| format.0).collect(),
        });
    }
    for index in 0..summary.count(side.port_type()) {
        let octets =
            atdecc.read_descriptor(harness, port, configuration, side.port_type(), index)?;
        let stream_port = StreamPortDescriptor::decode(&octets)
            .map_err(|_| AtdeccError::Malformed(side.names().1))?;
        let clusters = stream_port.base_cluster
            ..stream_port
                .base_cluster
                .saturating_add(stream_port.number_of_clusters);
        for cluster_index in clusters.clone() {
            let octets = atdecc.read_descriptor(
                harness,
                port,
                configuration,
                DescriptorType::SENSOR_CLUSTER,
                cluster_index,
            )?;
            let cluster = SensorCluster::decode(&octets)
                .map_err(|_| AtdeccError::Malformed("SENSOR_CLUSTER"))?;
            model.clusters.push(cluster);
        }
        let maps = stream_port.base_map
            ..stream_port
                .base_map
                .saturating_add(stream_port.number_of_maps);
        for map_index in maps {
            let octets = atdecc.read_descriptor(
                harness,
                port,
                configuration,
                DescriptorType::SENSOR_MAP,
                map_index,
            )?;
            let mappings =
                decode_sensor_map(&octets).map_err(|_| AtdeccError::Malformed("SENSOR_MAP"))?;
            model
                .mappings
                .extend(mappings.iter().map(|mapping| resolve(mapping, &clusters)));
        }
    }
    Ok(model)
}

/// A mapping with its cluster offset turned into a SENSOR_CLUSTER index.
fn resolve(mapping: &SensorMapping, clusters: &core::ops::Range<u16>) -> ResolvedMapping {
    let cluster = clusters
        .start
        .checked_add(mapping.cluster_offset)
        .filter(|index| clusters.contains(index));
    ResolvedMapping {
        stream_index: mapping.stream_index,
        signal: mapping.stream_signal,
        cluster,
    }
}
