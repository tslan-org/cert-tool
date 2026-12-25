//! The AEM commands of the tester's ATDECC controller ([`Atdecc`]), each
//! with its payload written and its answer read (IEEE 1722.1-2021, 7.4).
//!
//! A command that reads something gives back what it read, and any status
//! but SUCCESS is [`AtdeccError::Refused`]. A command that changes
//! something gives back the whole [`AemAnswer`], as a test of it judges
//! the status and the payload that comes with a refusal.

use atdecc::aem::{
    self, AudioMapping, Counters, DynamicQuery, MappingChange, MaxTransitTime, NAME_LENGTH,
    SetClockSource, SetName, SetSamplingRate, SetStreamFormat, StreamInfo,
};
use atdecc::descriptor::{SamplingRate, StreamDescriptor};
use atdecc::{AemCommandType, AemStatus, ClockIdentity, DescriptorType, EntityId, StreamFormat};

use crate::atdecc::{AemAnswer, Atdecc, AtdeccError};
use crate::media_model::{VideoFormat, VideoMapping};
use crate::{Harness, PortIndex};

/// ACQUIRE_ENTITY's PERSISTENT flag (Table 7-142).
pub const ACQUIRE_PERSISTENT: u32 = 0x0000_0001;

/// ACQUIRE_ENTITY's RELEASE flag (Table 7-142).
pub const ACQUIRE_RELEASE: u32 = 0x8000_0000;

/// LOCK_ENTITY's UNLOCK flag (7.4.2).
pub const LOCK_UNLOCK: u32 = 0x0000_0001;

/// The most parts of a stream port's mappings the tester reads.
const MOST_MAPS: u16 = 256;

/// A descriptor's type and index, as most commands' payloads start.
fn target(descriptor_type: DescriptorType, index: u16) -> [u8; 4] {
    let mut payload = [0; 4];
    payload[..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
    payload[2..].copy_from_slice(&index.to_be_bytes());
    payload
}

/// ACQUIRE_ENTITY's and LOCK_ENTITY's command specific data (7.4.1 and
/// 7.4.2), with the owner or locker zero, as a command has it.
fn ownership(flags: u32, descriptor_type: DescriptorType, index: u16) -> [u8; 16] {
    let mut payload = [0; 16];
    payload[..4].copy_from_slice(&flags.to_be_bytes());
    payload[12..].copy_from_slice(&target(descriptor_type, index));
    payload
}

/// The entity ID in an answer to ACQUIRE_ENTITY or LOCK_ENTITY: the
/// controller that holds the entity, 0 when none does.
pub fn owner(payload: &[u8]) -> Option<EntityId> {
    let octets = payload.get(4..12)?.try_into().ok()?;
    Some(EntityId(u64::from_be_bytes(octets)))
}

/// What ENTITY_AVAILABLE answers (7.4.3): who holds the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Availability {
    pub flags: u32,
    pub acquired_by: EntityId,
    pub locked_by: EntityId,
}

impl Availability {
    pub const ENTITY_ACQUIRED: u32 = 0x0000_0001;
    pub const ENTITY_LOCKED: u32 = 0x0000_0002;
    pub const SUBENTITY_ACQUIRED: u32 = 0x0000_0004;
    pub const SUBENTITY_LOCKED: u32 = 0x0000_0008;

    /// Reads the response's fields; `None` when it has none, as IEEE
    /// 1722.1-2013's has.
    pub fn decode(payload: &[u8]) -> Option<Self> {
        let octets = payload.get(..20)?;
        let identity = |at: usize| {
            let mut id = [0; 8];
            id.copy_from_slice(&octets[at..at + 8]);
            EntityId(u64::from_be_bytes(id))
        };
        Some(Self {
            flags: u32::from_be_bytes([octets[0], octets[1], octets[2], octets[3]]),
            acquired_by: identity(4),
            locked_by: identity(12),
        })
    }

    /// The response's fields, as [`decode`](Self::decode) reads them.
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = self.flags.to_be_bytes().to_vec();
        payload.extend_from_slice(&self.acquired_by.0.to_be_bytes());
        payload.extend_from_slice(&self.locked_by.0.to_be_bytes());
        payload
    }
}

/// One answer in a GET_DYNAMIC_INFO response: how its GET went and the GET
/// response's data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicAnswer {
    pub status: AemStatus,
    pub command_type: AemCommandType,
    pub data: Vec<u8>,
}

impl Atdecc {
    /// Sends a command with `payload`, and gives back the payload of its
    /// SUCCESS response.
    fn read(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        name: &'static str,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Result<Vec<u8>, AtdeccError> {
        self.exchange_payload(harness, port, command_type, payload)?
            .success(name)
    }

    /// The DUT's STREAM_OUTPUT or STREAM_INPUT descriptor `index` in its
    /// current configuration, handed to `read`, as [`StreamDescriptor`]
    /// borrows the octets.
    pub fn with_stream_descriptor<T>(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        read: impl FnOnce(&StreamDescriptor) -> T,
    ) -> Result<T, AtdeccError> {
        let configuration = self.current_configuration(harness, port)?;
        let octets = self.read_descriptor(harness, port, configuration, descriptor_type, index)?;
        let descriptor = StreamDescriptor::decode(&octets)
            .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?;
        Ok(read(&descriptor))
    }

    /// GET_STREAM_INFO of a STREAM_OUTPUT or STREAM_INPUT.
    pub fn stream_info(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<StreamInfo, AtdeccError> {
        const NAME: &str = "GET_STREAM_INFO";
        let payload = self.command(
            harness,
            port,
            NAME,
            AemCommandType::GET_STREAM_INFO,
            &|addressing, out| aem::encode_get_stream_info(addressing, descriptor_type, index, out),
        )?;
        StreamInfo::decode(&payload).map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// GET_STREAM_FORMAT of a STREAM_OUTPUT or STREAM_INPUT.
    pub fn stream_format(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<StreamFormat, AtdeccError> {
        const NAME: &str = "GET_STREAM_FORMAT";
        let payload = self.read(
            harness,
            port,
            NAME,
            AemCommandType::GET_STREAM_FORMAT,
            &target(descriptor_type, index),
        )?;
        SetStreamFormat::decode(&payload)
            .map(|answer| answer.format)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// SET_STREAM_FORMAT of a STREAM_OUTPUT or STREAM_INPUT: the format the
    /// DUT now has, or its refusal.
    pub fn set_stream_format(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        format: StreamFormat,
    ) -> Result<StreamFormat, AtdeccError> {
        const NAME: &str = "SET_STREAM_FORMAT";
        let request = SetStreamFormat {
            descriptor_type,
            index,
            format,
        };
        let payload = self.command(
            harness,
            port,
            NAME,
            AemCommandType::SET_STREAM_FORMAT,
            &|addressing, out| request.encode(addressing, out),
        )?;
        SetStreamFormat::decode(&payload)
            .map(|answer| answer.format)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// GET_COUNTERS of a descriptor, such as a STREAM_INPUT.
    pub fn counters(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<Counters, AtdeccError> {
        const NAME: &str = "GET_COUNTERS";
        let payload = self.command(
            harness,
            port,
            NAME,
            AemCommandType::GET_COUNTERS,
            &|addressing, out| aem::encode_get_counters(addressing, descriptor_type, index, out),
        )?;
        Counters::decode(&payload).map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// GET_SAMPLING_RATE of an AUDIO_UNIT, VIDEO_CLUSTER or SENSOR_CLUSTER:
    /// for a VIDEO_CLUSTER, its frame rate.
    pub fn sampling_rate(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<SamplingRate, AtdeccError> {
        const NAME: &str = "GET_SAMPLING_RATE";
        let payload = self.read(
            harness,
            port,
            NAME,
            AemCommandType::GET_SAMPLING_RATE,
            &target(descriptor_type, index),
        )?;
        SetSamplingRate::decode(&payload)
            .map(|answer| answer.rate)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// SET_SAMPLING_RATE of an AUDIO_UNIT, VIDEO_CLUSTER or SENSOR_CLUSTER.
    pub fn set_sampling_rate(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        rate: SamplingRate,
    ) -> Result<AemAnswer, AtdeccError> {
        let request = SetSamplingRate {
            descriptor_type,
            index,
            rate,
        };
        self.exchange(
            harness,
            port,
            "SET_SAMPLING_RATE",
            AemCommandType::SET_SAMPLING_RATE,
            &|addressing, out| request.encode(addressing, out),
        )
    }

    /// GET_MAX_TRANSIT_TIME of a stream output, in nanoseconds.
    pub fn max_transit_time(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        output: u16,
    ) -> Result<u64, AtdeccError> {
        const NAME: &str = "GET_MAX_TRANSIT_TIME";
        let payload = self.command(
            harness,
            port,
            NAME,
            AemCommandType::GET_MAX_TRANSIT_TIME,
            &|addressing, out| aem::encode_get_max_transit_time(addressing, output, out),
        )?;
        MaxTransitTime::decode(&payload)
            .map(|answer| answer.nanoseconds)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// SET_MAX_TRANSIT_TIME of a stream output.
    pub fn set_max_transit_time(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        output: u16,
        nanoseconds: u64,
    ) -> Result<AemAnswer, AtdeccError> {
        let request = MaxTransitTime {
            output,
            nanoseconds,
        };
        self.exchange(
            harness,
            port,
            "SET_MAX_TRANSIT_TIME",
            AemCommandType::SET_MAX_TRANSIT_TIME,
            &|addressing, out| request.encode(addressing, out),
        )
    }

    /// GET_NAME: the 64 octets of the name `name_index` of a descriptor of
    /// `configuration`, 0 for an ENTITY or CONFIGURATION.
    pub fn name(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        configuration: u16,
        descriptor_type: DescriptorType,
        index: u16,
        name_index: u16,
    ) -> Result<[u8; NAME_LENGTH], AtdeccError> {
        const NAME: &str = "GET_NAME";
        let mut request = target(descriptor_type, index).to_vec();
        request.extend_from_slice(&name_index.to_be_bytes());
        request.extend_from_slice(&configuration.to_be_bytes());
        let payload = self.read(harness, port, NAME, AemCommandType::GET_NAME, &request)?;
        SetName::decode(&payload)
            .map(|answer| answer.name)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// SET_NAME of a descriptor.
    pub fn set_name(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        request: &SetName,
    ) -> Result<AemAnswer, AtdeccError> {
        self.exchange(
            harness,
            port,
            "SET_NAME",
            AemCommandType::SET_NAME,
            &|addressing, out| request.encode(addressing, out),
        )
    }

    /// GET_CONTROL: the current values of CONTROL `index`, as its value
    /// type lays them out.
    pub fn control(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        index: u16,
    ) -> Result<Vec<u8>, AtdeccError> {
        const NAME: &str = "GET_CONTROL";
        let payload = self.read(
            harness,
            port,
            NAME,
            AemCommandType::GET_CONTROL,
            &target(DescriptorType::CONTROL, index),
        )?;
        payload
            .get(4..)
            .map(<[u8]>::to_vec)
            .ok_or(AtdeccError::Malformed(NAME))
    }

    /// SET_CONTROL: `values` as CONTROL `index`'s value type lays them
    /// out.
    pub fn set_control(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        index: u16,
        values: &[u8],
    ) -> Result<AemAnswer, AtdeccError> {
        let mut payload = target(DescriptorType::CONTROL, index).to_vec();
        payload.extend_from_slice(values);
        self.exchange_payload(harness, port, AemCommandType::SET_CONTROL, &payload)
    }

    /// GET_CONFIGURATION: the current configuration.
    pub fn configuration(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<u16, AtdeccError> {
        const NAME: &str = "GET_CONFIGURATION";
        let payload = self.read(harness, port, NAME, AemCommandType::GET_CONFIGURATION, &[])?;
        aem::configuration_of(&payload).ok_or(AtdeccError::Malformed(NAME))
    }

    /// SET_CONFIGURATION.
    pub fn set_configuration(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        configuration: u16,
    ) -> Result<AemAnswer, AtdeccError> {
        self.exchange(
            harness,
            port,
            "SET_CONFIGURATION",
            AemCommandType::SET_CONFIGURATION,
            &|addressing, out| aem::encode_set_configuration(addressing, configuration, out),
        )
    }

    /// LOCK_ENTITY, or with `unlock` its UNLOCK, of any descriptor: ENTITY 0
    /// is the whole entity.
    pub fn lock_entity(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        unlock: bool,
    ) -> Result<AemAnswer, AtdeccError> {
        let flags = if unlock { LOCK_UNLOCK } else { 0 };
        self.exchange_payload(
            harness,
            port,
            AemCommandType::LOCK_ENTITY,
            &ownership(flags, descriptor_type, index),
        )
    }

    /// ACQUIRE_ENTITY of a descriptor, with [`ACQUIRE_PERSISTENT`] or
    /// [`ACQUIRE_RELEASE`] in `flags`, or neither.
    pub fn acquire_entity(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        flags: u32,
    ) -> Result<AemAnswer, AtdeccError> {
        self.exchange_payload(
            harness,
            port,
            AemCommandType::ACQUIRE_ENTITY,
            &ownership(flags, descriptor_type, index),
        )
    }

    /// ENTITY_AVAILABLE, whose answer [`Availability`] reads.
    pub fn entity_available(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<AemAnswer, AtdeccError> {
        self.exchange_payload(harness, port, AemCommandType::ENTITY_AVAILABLE, &[])
    }

    /// GET_CLOCK_SOURCE: the CLOCK_SOURCE a CLOCK_DOMAIN uses.
    pub fn clock_source(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        domain: u16,
    ) -> Result<u16, AtdeccError> {
        const NAME: &str = "GET_CLOCK_SOURCE";
        let payload = self.read(
            harness,
            port,
            NAME,
            AemCommandType::GET_CLOCK_SOURCE,
            &target(DescriptorType::CLOCK_DOMAIN, domain),
        )?;
        SetClockSource::decode(&payload)
            .map(|answer| answer.source)
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// SET_CLOCK_SOURCE of a CLOCK_DOMAIN.
    pub fn set_clock_source(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        domain: u16,
        source: u16,
    ) -> Result<AemAnswer, AtdeccError> {
        let request = SetClockSource { domain, source };
        self.exchange(
            harness,
            port,
            "SET_CLOCK_SOURCE",
            AemCommandType::SET_CLOCK_SOURCE,
            &|addressing, out| request.encode(addressing, out),
        )
    }

    /// START_STREAMING, or without `start` STOP_STREAMING, of a
    /// STREAM_INPUT or STREAM_OUTPUT.
    pub fn set_streaming(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
        start: bool,
    ) -> Result<AemAnswer, AtdeccError> {
        let command_type = if start {
            AemCommandType::START_STREAMING
        } else {
            AemCommandType::STOP_STREAMING
        };
        self.exchange_payload(harness, port, command_type, &target(descriptor_type, index))
    }

    /// GET_AS_PATH of an AVB_INTERFACE: the clocks from the grandmaster to
    /// the DUT.
    pub fn as_path(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
    ) -> Result<Vec<ClockIdentity>, AtdeccError> {
        const NAME: &str = "GET_AS_PATH";
        let payload = self.command(
            harness,
            port,
            NAME,
            AemCommandType::GET_AS_PATH,
            &|addressing, out| aem::encode_get_as_path(addressing, interface, out),
        )?;
        aem::AsPath::decode(&payload)
            .map(|path| path.clock_identities().collect())
            .map_err(|_| AtdeccError::Malformed(NAME))
    }

    /// GET_DYNAMIC_INFO of `queries`, with names in `configuration`: the
    /// answers the DUT gave, in its order.
    pub fn dynamic_info(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        configuration: u16,
        queries: &[DynamicQuery],
    ) -> Result<Vec<DynamicAnswer>, AtdeccError> {
        let payload = self.command(
            harness,
            port,
            "GET_DYNAMIC_INFO",
            AemCommandType::GET_DYNAMIC_INFO,
            &|addressing, out| {
                aem::encode_get_dynamic_info(addressing, configuration, queries, out)
            },
        )?;
        Ok(aem::dynamic_infos(&payload)
            .map(|info| DynamicAnswer {
                status: info.status,
                command_type: info.command_type,
                data: info.data.to_vec(),
            })
            .collect())
    }

    /// GET_AUDIO_MAP of a stream port, over every `map_index`: the mappings
    /// of each part, so their count is the DUT's `number_of_maps`.
    pub fn audio_maps(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<Vec<Vec<AudioMapping>>, AtdeccError> {
        const NAME: &str = "GET_AUDIO_MAP";
        let mut maps = Vec::new();
        let mut number_of_maps = 1;
        while maps.len() < usize::from(number_of_maps) {
            let map_index = maps.len() as u16;
            let payload = self.command(
                harness,
                port,
                NAME,
                AemCommandType::GET_AUDIO_MAP,
                &|addressing, out| {
                    aem::encode_get_audio_map(addressing, descriptor_type, index, map_index, out)
                },
            )?;
            let map = aem::AudioMap::decode(&payload).map_err(|_| AtdeccError::Malformed(NAME))?;
            number_of_maps = map.number_of_maps.min(MOST_MAPS);
            if number_of_maps == 0 {
                break;
            }
            maps.push(map.mappings().collect());
        }
        Ok(maps)
    }

    /// ADD_AUDIO_MAPPINGS or REMOVE_AUDIO_MAPPINGS of a stream port.
    pub fn change_audio_mappings(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        change: MappingChange,
        descriptor_type: DescriptorType,
        index: u16,
        mappings: &[AudioMapping],
    ) -> Result<AemAnswer, AtdeccError> {
        let name = match change {
            MappingChange::Add => "ADD_AUDIO_MAPPINGS",
            MappingChange::Remove => "REMOVE_AUDIO_MAPPINGS",
        };
        self.exchange(
            harness,
            port,
            name,
            change.command_type(),
            &|addressing, out| {
                aem::encode_audio_mappings(
                    addressing,
                    change,
                    descriptor_type,
                    index,
                    mappings,
                    out,
                )
            },
        )
    }

    /// GET_VIDEO_MAP of a stream port, over every `map_index`, as
    /// [`audio_maps`](Self::audio_maps) reads an audio port's.
    pub fn video_maps(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<Vec<Vec<VideoMapping>>, AtdeccError> {
        const NAME: &str = "GET_VIDEO_MAP";
        let mut maps = Vec::new();
        let mut number_of_maps = 1;
        while maps.len() < usize::from(number_of_maps) {
            let mut request = target(descriptor_type, index).to_vec();
            request.extend_from_slice(&(maps.len() as u16).to_be_bytes());
            request.extend_from_slice(&[0; 2]);
            let payload =
                self.read(harness, port, NAME, AemCommandType::GET_VIDEO_MAP, &request)?;
            let field = |at: usize| {
                payload
                    .get(at..at + 2)
                    .map(|octets| u16::from_be_bytes([octets[0], octets[1]]))
                    .ok_or(AtdeccError::Malformed(NAME))
            };
            number_of_maps = field(6)?.min(MOST_MAPS);
            if number_of_maps == 0 {
                break;
            }
            let end = 12 + VideoMapping::LEN * usize::from(field(8)?);
            let mappings = payload.get(12..end).ok_or(AtdeccError::Malformed(NAME))?;
            maps.push(VideoMapping::decode_all(mappings));
        }
        Ok(maps)
    }

    /// GET_VIDEO_FORMAT of a VIDEO_CLUSTER.
    pub fn video_format(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        cluster: u16,
    ) -> Result<VideoFormat, AtdeccError> {
        const NAME: &str = "GET_VIDEO_FORMAT";
        let payload = self.read(
            harness,
            port,
            NAME,
            AemCommandType::GET_VIDEO_FORMAT,
            &target(DescriptorType::VIDEO_CLUSTER, cluster),
        )?;
        payload
            .get(4..)
            .and_then(VideoFormat::decode)
            .ok_or(AtdeccError::Malformed(NAME))
    }

    /// SET_VIDEO_FORMAT of a VIDEO_CLUSTER.
    pub fn set_video_format(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        cluster: u16,
        format: &VideoFormat,
    ) -> Result<AemAnswer, AtdeccError> {
        let mut request = target(DescriptorType::VIDEO_CLUSTER, cluster).to_vec();
        request.extend_from_slice(&format.encode());
        self.exchange_payload(harness, port, AemCommandType::SET_VIDEO_FORMAT, &request)
    }
}
