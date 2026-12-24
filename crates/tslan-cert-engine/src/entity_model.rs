//! The DUT's whole entity model (IEEE 1722.1-2021, clause 7), as the
//! tester's ATDECC controller reads it: every configuration, and in each
//! every descriptor its CONFIGURATION counts and every one those lead to.
//!
//! [`EntityModel`] keeps the octets, so that a test can judge what a
//! decoder leaves out, and [`media`](EntityModel::media) decodes the
//! units, stream ports, clusters and maps.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::descriptor::{
    ClockDomainDescriptor, ConfigurationDescriptor, EntityDescriptor, LocaleDescriptor,
    StreamPortDescriptor, header,
};
use atdecc::{DescriptorType, EntityId};

use crate::atdecc::{Atdecc, AtdeccError};
use crate::media_model::MediaDescriptors;
use crate::{Harness, PortIndex};

/// The most descriptors of one type that one descriptor may lead to and
/// the tester reads.
const MOST_OF_A_TYPE: u16 = 1024;

/// How many reads in a row may go unanswered before the tester stops
/// reading.
const MOST_UNANSWERED: u32 = 8;

/// Where an AUDIO_UNIT, VIDEO_UNIT or SENSOR_UNIT counts the descriptors
/// of a type it owns (Tables 7-5 to 7-7); the first's index follows.
const UNIT_CHILDREN: [(usize, DescriptorType); 16] = [
    (72, DescriptorType::STREAM_PORT_INPUT),
    (76, DescriptorType::STREAM_PORT_OUTPUT),
    (80, DescriptorType::EXTERNAL_PORT_INPUT),
    (84, DescriptorType::EXTERNAL_PORT_OUTPUT),
    (88, DescriptorType::INTERNAL_PORT_INPUT),
    (92, DescriptorType::INTERNAL_PORT_OUTPUT),
    (96, DescriptorType::CONTROL),
    (100, DescriptorType::SIGNAL_SELECTOR),
    (104, DescriptorType::MIXER),
    (108, DescriptorType::MATRIX),
    (112, DescriptorType::SIGNAL_SPLITTER),
    (116, DescriptorType::SIGNAL_COMBINER),
    (120, DescriptorType::SIGNAL_DEMULTIPLEXER),
    (124, DescriptorType::SIGNAL_MULTIPLEXER),
    (128, DescriptorType::SIGNAL_TRANSCODER),
    (132, DescriptorType::CONTROL_BLOCK),
];

/// A descriptor's place in the model. The ENTITY and the CONFIGURATIONs
/// are in configuration 0, as READ_DESCRIPTOR asks for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DescriptorKey {
    pub configuration: u16,
    pub descriptor_type: DescriptorType,
    pub index: u16,
}

impl DescriptorKey {
    pub fn new(configuration: u16, descriptor_type: DescriptorType, index: u16) -> Self {
        let configuration = match descriptor_type {
            DescriptorType::ENTITY | DescriptorType::CONFIGURATION => 0,
            _ => configuration,
        };
        Self {
            configuration,
            descriptor_type,
            index,
        }
    }
}

impl core::fmt::Display for DescriptorKey {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{:?} {}", self.descriptor_type, self.index)?;
        if self.configuration != 0 {
            write!(formatter, " of configuration {}", self.configuration)?;
        }
        Ok(())
    }
}

/// A descriptor the model leads to that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRead {
    pub key: DescriptorKey,
    pub error: AtdeccError,
}

/// An entity's descriptors, by configuration, type and index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntityModel {
    descriptors: BTreeMap<DescriptorKey, Vec<u8>>,
    /// The descriptors it leads to that could not be read.
    pub failed: Vec<FailedRead>,
    /// Whether the tester stopped before it had read everything, as the
    /// DUT stopped answering or counts more descriptors than the tester
    /// reads.
    pub cut_short: bool,
}

impl EntityModel {
    /// A model of the descriptors given, each with its configuration and
    /// its octets from descriptor_type on. One too short to name itself is
    /// left out.
    pub fn from_descriptors(descriptors: impl IntoIterator<Item = (u16, Vec<u8>)>) -> Self {
        let mut model = Self::default();
        for (configuration, octets) in descriptors {
            if let Ok((descriptor_type, index)) = header(&octets) {
                let key = DescriptorKey::new(configuration, descriptor_type, index);
                model.descriptors.insert(key, octets);
            }
        }
        model
    }

    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    /// Every descriptor it has, with its octets.
    pub fn iter(&self) -> impl Iterator<Item = (DescriptorKey, &[u8])> {
        self.descriptors
            .iter()
            .map(|(key, octets)| (*key, octets.as_slice()))
    }

    /// A descriptor's octets from descriptor_type on.
    pub fn descriptor(
        &self,
        configuration: u16,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<&[u8]> {
        self.descriptors
            .get(&DescriptorKey::new(configuration, descriptor_type, index))
            .map(Vec::as_slice)
    }

    /// The descriptors of a type in a configuration, by index.
    pub fn descriptors(
        &self,
        configuration: u16,
        descriptor_type: DescriptorType,
    ) -> impl Iterator<Item = (u16, &[u8])> {
        let first = DescriptorKey::new(configuration, descriptor_type, 0);
        let last = DescriptorKey::new(configuration, descriptor_type, u16::MAX);
        self.descriptors
            .range(first..=last)
            .map(|(key, octets)| (key.index, octets.as_slice()))
    }

    /// The ENTITY descriptor, if it was read and decodes.
    pub fn entity(&self) -> Option<EntityDescriptor<'_>> {
        EntityDescriptor::decode(self.descriptor(0, DescriptorType::ENTITY, 0)?).ok()
    }

    /// The CONFIGURATION descriptor `index`, if it was read and decodes.
    pub fn configuration(&self, index: u16) -> Option<ConfigurationDescriptor<'_>> {
        ConfigurationDescriptor::decode(self.descriptor(0, DescriptorType::CONFIGURATION, index)?)
            .ok()
    }

    /// How many descriptors of a type its CONFIGURATION counts.
    pub fn count(&self, configuration: u16, descriptor_type: DescriptorType) -> u16 {
        self.configuration(configuration).map_or(0, |descriptor| {
            descriptor
                .descriptor_counts()
                .filter(|(counted, _)| *counted == descriptor_type)
                .map(|(_, count)| count)
                .sum()
        })
    }

    /// The units, stream ports, clusters, maps and streams of a
    /// configuration.
    pub fn media(&self, configuration: u16) -> MediaDescriptors {
        MediaDescriptors::of(self, configuration)
    }
}

/// The descriptors `octets` leads to: a type, the first's index and how
/// many.
fn children(descriptor_type: DescriptorType, octets: &[u8]) -> Vec<(DescriptorType, u16, u16)> {
    let field = |at: usize| {
        octets
            .get(at..at + 2)
            .map_or(0, |field| u16::from_be_bytes([field[0], field[1]]))
    };
    match descriptor_type {
        DescriptorType::CONFIGURATION => ConfigurationDescriptor::decode(octets)
            .map(|configuration| {
                configuration
                    .descriptor_counts()
                    .map(|(counted, count)| (counted, 0, count))
                    .collect()
            })
            .unwrap_or_default(),
        DescriptorType::AUDIO_UNIT | DescriptorType::VIDEO_UNIT | DescriptorType::SENSOR_UNIT => {
            UNIT_CHILDREN
                .iter()
                .map(|(at, child)| (*child, field(at + 2), field(*at)))
                .collect()
        }
        DescriptorType::CLOCK_DOMAIN => ClockDomainDescriptor::decode(octets)
            .map(|domain| {
                domain
                    .clock_sources()
                    .map(|source| (DescriptorType::CLOCK_SOURCE, source, 1))
                    .collect()
            })
            .unwrap_or_default(),
        DescriptorType::LOCALE => LocaleDescriptor::decode(octets)
            .map(|locale| {
                vec![(
                    DescriptorType::STRINGS,
                    locale.base_strings,
                    locale.number_of_strings,
                )]
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The controls, clusters and maps of a stream port of a unit of
/// `unit_type`, as [`children`] gives a descriptor's.
fn port_children(unit_type: DescriptorType, octets: &[u8]) -> Vec<(DescriptorType, u16, u16)> {
    let (cluster, map) = match unit_type {
        DescriptorType::AUDIO_UNIT => (DescriptorType::AUDIO_CLUSTER, DescriptorType::AUDIO_MAP),
        DescriptorType::VIDEO_UNIT => (DescriptorType::VIDEO_CLUSTER, DescriptorType::VIDEO_MAP),
        DescriptorType::SENSOR_UNIT => (DescriptorType::SENSOR_CLUSTER, DescriptorType::SENSOR_MAP),
        _ => return Vec::new(),
    };
    StreamPortDescriptor::decode(octets)
        .map(|port| {
            vec![
                (
                    DescriptorType::CONTROL,
                    port.base_control,
                    port.number_of_controls,
                ),
                (cluster, port.base_cluster, port.number_of_clusters),
                (map, port.base_map, port.number_of_maps),
            ]
        })
        .unwrap_or_default()
}

/// Whether a descriptor is one of a unit's stream ports.
fn is_stream_port(descriptor_type: DescriptorType) -> bool {
    matches!(
        descriptor_type,
        DescriptorType::STREAM_PORT_INPUT | DescriptorType::STREAM_PORT_OUTPUT
    )
}

/// The descriptors a descriptor leads to: a type, the first's index and
/// how many. `unit` is the type of the descriptor that led to it, which
/// says whose clusters and maps a stream port has.
pub fn leads_to(
    unit: Option<DescriptorType>,
    descriptor_type: DescriptorType,
    octets: &[u8],
) -> Vec<(DescriptorType, u16, u16)> {
    match unit {
        Some(unit) if is_stream_port(descriptor_type) => port_children(unit, octets),
        _ => children(descriptor_type, octets),
    }
}

/// A model being read.
struct Reading<'a> {
    atdecc: &'a mut Atdecc,
    harness: &'a mut dyn Harness,
    port: PortIndex,
    model: EntityModel,
    asked: BTreeSet<DescriptorKey>,
    unanswered: u32,
}

impl Reading<'_> {
    /// Reads a descriptor not read before and all it leads to. `unit` is
    /// the type of the unit it belongs to, for a stream port.
    fn read(
        &mut self,
        key: DescriptorKey,
        unit: Option<DescriptorType>,
    ) -> Result<(), AtdeccError> {
        if self.unanswered >= MOST_UNANSWERED {
            self.model.cut_short = true;
            return Ok(());
        }
        if !self.asked.insert(key) {
            return Ok(());
        }
        let DescriptorKey {
            configuration,
            descriptor_type,
            index,
        } = key;
        let read = self.atdecc.read_descriptor(
            self.harness,
            self.port,
            configuration,
            descriptor_type,
            index,
        );
        let octets = match read {
            Ok(octets) => octets,
            Err(AtdeccError::Harness(error)) => return Err(AtdeccError::Harness(error)),
            Err(error) => {
                self.unanswered = match error {
                    AtdeccError::NoResponse(_) => self.unanswered + 1,
                    _ => 0,
                };
                self.model.failed.push(FailedRead { key, error });
                return Ok(());
            }
        };
        self.unanswered = 0;
        let below = leads_to(unit, descriptor_type, &octets);
        self.model.descriptors.insert(key, octets);
        let configuration = match descriptor_type {
            DescriptorType::CONFIGURATION => index,
            _ => configuration,
        };
        for (child, base, count) in below {
            self.model.cut_short |= count > MOST_OF_A_TYPE;
            for offset in 0..count.min(MOST_OF_A_TYPE) {
                let Some(child_index) = base.checked_add(offset) else {
                    break;
                };
                let key = DescriptorKey::new(configuration, child, child_index);
                self.read(key, Some(descriptor_type))?;
            }
        }
        Ok(())
    }
}

/// Reads the DUT's whole entity model: the ENTITY, every CONFIGURATION,
/// each descriptor a configuration counts, and those its units, stream
/// ports, clock domains and locales lead to. A descriptor that does not
/// read is in the model's `failed`; an error is only for a DUT with no
/// entity to ask, or a harness that failed.
pub fn read_model(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<EntityModel, AtdeccError> {
    atdecc.entity(harness, port)?;
    let mut reading = Reading {
        atdecc,
        harness,
        port,
        model: EntityModel::default(),
        asked: BTreeSet::new(),
        unanswered: 0,
    };
    reading.read(DescriptorKey::new(0, DescriptorType::ENTITY, 0), None)?;
    let configurations = reading
        .model
        .entity()
        .map_or(0, |entity| entity.configurations_count);
    reading.model.cut_short |= configurations > MOST_OF_A_TYPE;
    for index in 0..configurations.min(MOST_OF_A_TYPE) {
        reading.read(
            DescriptorKey::new(0, DescriptorType::CONFIGURATION, index),
            None,
        )?;
    }
    Ok(reading.model)
}

/// What the DUT's ENTITY and current CONFIGURATION descriptors say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSummary {
    pub entity_id: EntityId,
    pub entity_name: String,
    pub configuration: u16,
    /// How many descriptors of each type the configuration has.
    pub counts: Vec<(DescriptorType, u16)>,
}

impl ModelSummary {
    /// How many descriptors of `descriptor_type` the configuration has.
    pub fn count(&self, descriptor_type: DescriptorType) -> u16 {
        self.counts
            .iter()
            .filter(|(kind, _)| *kind == descriptor_type)
            .map(|(_, count)| *count)
            .sum()
    }
}

/// Reads the DUT's ENTITY descriptor and its current CONFIGURATION, and
/// nothing else of its model.
pub fn read_summary(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<ModelSummary, AtdeccError> {
    let octets = atdecc.read_descriptor(harness, port, 0, DescriptorType::ENTITY, 0)?;
    let entity = EntityDescriptor::decode(&octets).map_err(|_| AtdeccError::Malformed("ENTITY"))?;
    let configuration = entity.current_configuration;
    let counts = atdecc.read_descriptor(
        harness,
        port,
        0,
        DescriptorType::CONFIGURATION,
        configuration,
    )?;
    let descriptor = ConfigurationDescriptor::decode(&counts)
        .map_err(|_| AtdeccError::Malformed("CONFIGURATION"))?;
    Ok(ModelSummary {
        entity_id: entity.entity_id,
        entity_name: entity.entity_name.to_owned(),
        configuration,
        counts: descriptor.descriptor_counts().collect(),
    })
}
