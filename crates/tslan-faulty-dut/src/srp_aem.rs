//! The DUT's reserved streams in its entity: their descriptors,
//! GET_STREAM_INFO, GET_STREAM_FORMAT, SET_STREAM_FORMAT, GET_COUNTERS and
//! REBOOT.

use ::atdecc::aem::StreamInfoFlags;
use ::atdecc::descriptor::StreamFlags;
use ::atdecc::{AemCommandType, AemStatus, DescriptorType, StreamFormat};
use tslan_cert_engine::Nanos;
use tslan_cert_engine::pics::SrClass;

use crate::FaultyDut;
use crate::entity::{EntityModel, descriptor, put_u16, put_u32, put_u64, target};

/// The commands this module answers.
const STREAM_COMMANDS: [AemCommandType; 5] = [
    AemCommandType::GET_STREAM_INFO,
    AemCommandType::GET_STREAM_FORMAT,
    AemCommandType::SET_STREAM_FORMAT,
    AemCommandType::GET_COUNTERS,
    AemCommandType::REBOOT,
];

impl FaultyDut {
    /// Whether this module answers `command_type`.
    pub(crate) fn answers_stream_command(&self, command_type: AemCommandType) -> bool {
        STREAM_COMMANDS.contains(&command_type)
    }

    /// The status and payload it answers a stream command with.
    pub(crate) fn stream_aem_response(
        &mut self,
        now: Nanos,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let answer = match command_type {
            AemCommandType::GET_STREAM_INFO => self.get_stream_info(payload),
            AemCommandType::GET_STREAM_FORMAT => self.get_stream_format(payload),
            AemCommandType::SET_STREAM_FORMAT => self.set_stream_format(payload),
            AemCommandType::GET_COUNTERS => self.get_counters(payload),
            AemCommandType::REBOOT => {
                self.schedule_restart(now);
                Some((AemStatus::SUCCESS, payload.to_vec()))
            }
            _ => None,
        };
        answer.unwrap_or((AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()))
    }

    /// The class and format of a STREAM_INPUT or STREAM_OUTPUT.
    fn stream_class_and_format(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<(SrClass, StreamFormat)> {
        let slot = usize::from(index);
        match descriptor_type {
            DescriptorType::STREAM_OUTPUT => {
                let output = self.srp.outputs.get(slot)?;
                Some((output.class, output.payload.format()))
            }
            DescriptorType::STREAM_INPUT => {
                let input = self.srp.inputs.get(slot)?;
                Some((input.class, input.format))
            }
            _ => None,
        }
    }

    /// The format of a stream, reserved or static.
    fn current_format(&self, descriptor_type: DescriptorType, index: u16) -> Option<StreamFormat> {
        self.stream_class_and_format(descriptor_type, index)
            .map(|(_, format)| format)
            .or_else(|| self.static_format(descriptor_type, index))
    }

    /// Adds the descriptors of its reserved streams to `model`.
    pub(crate) fn add_stream_descriptors(&self, model: &mut EntityModel) {
        for (descriptor_type, count) in [
            (DescriptorType::STREAM_INPUT, self.srp.inputs.len()),
            (DescriptorType::STREAM_OUTPUT, self.srp.outputs.len()),
        ] {
            for index in 0..u16::try_from(count).unwrap_or(u16::MAX) {
                if let Some(bytes) = self.stream_descriptor(descriptor_type, index) {
                    model.add(bytes);
                }
            }
        }
    }

    fn stream_descriptor(&self, descriptor_type: DescriptorType, index: u16) -> Option<Vec<u8>> {
        let (class, format) = self.stream_class_and_format(descriptor_type, index)?;
        let mut bytes = descriptor(140, descriptor_type, index, "stream");
        put_u16(&mut bytes, 70, 0);
        let flags = match class {
            SrClass::B => StreamFlags::CLASS_B,
            _ => StreamFlags::CLASS_A,
        };
        put_u16(&mut bytes, 72, flags.0);
        put_u64(&mut bytes, 74, format.0);
        put_u16(&mut bytes, 82, 132);
        put_u16(&mut bytes, 84, 1);
        put_u16(&mut bytes, 126, 0);
        put_u64(&mut bytes, 132, format.0);
        Some(bytes)
    }

    fn get_stream_info(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let info = self
            .stream_info(descriptor_type, index)
            .or_else(|| self.static_stream_info(descriptor_type, index))?;
        Some((AemStatus::SUCCESS, info))
    }

    /// GET_STREAM_INFO's response for a stream it has no reservation for,
    /// its addresses provisioned.
    fn static_stream_info(&self, descriptor_type: DescriptorType, index: u16) -> Option<Vec<u8>> {
        let format = self.static_format(descriptor_type, index)?;
        let mut flags = StreamInfoFlags::STREAM_FORMAT_VALID | StreamInfoFlags::NO_SRP;
        let mut bytes = vec![0; 48];
        put_u16(&mut bytes, 0, descriptor_type.0);
        put_u16(&mut bytes, 2, index);
        put_u64(&mut bytes, 8, format.0);
        if let Some((stream_id, destination)) = self.static_stream(descriptor_type, index) {
            flags |= StreamInfoFlags::STREAM_ID_VALID
                | StreamInfoFlags::STREAM_DEST_MAC_VALID
                | StreamInfoFlags::CONNECTED;
            put_u64(&mut bytes, 16, stream_id);
            bytes[28..34].copy_from_slice(&destination.0);
        }
        put_u32(&mut bytes, 4, flags.0);
        Some(bytes)
    }

    /// GET_STREAM_INFO's response for a reserved stream.
    pub(crate) fn stream_info(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<Vec<u8>> {
        let (class, format) = self.stream_class_and_format(descriptor_type, index)?;
        let slot = usize::from(index);
        let mut flags = StreamInfoFlags::STREAM_FORMAT_VALID;
        if class == SrClass::B {
            flags |= StreamInfoFlags::CLASS_B;
        }
        let mut bytes = vec![0; 48];
        put_u16(&mut bytes, 0, descriptor_type.0);
        put_u16(&mut bytes, 2, index);
        put_u64(&mut bytes, 8, format.0);
        if descriptor_type == DescriptorType::STREAM_OUTPUT {
            let output = &self.srp.outputs[slot];
            flags |= StreamInfoFlags::STREAM_ID_VALID
                | StreamInfoFlags::STREAM_DEST_MAC_VALID
                | StreamInfoFlags::STREAM_VLAN_ID_VALID;
            if output.streaming {
                flags |= StreamInfoFlags::CONNECTED;
            }
            put_u64(&mut bytes, 16, self.stream_id(index));
            bytes[28..34].copy_from_slice(&output.destination.0);
            put_u16(&mut bytes, 44, output.tag.vlan);
        } else {
            let input = &self.srp.inputs[slot];
            if let Some(binding) = input.binding {
                flags |= StreamInfoFlags::CONNECTED;
                if binding.stream_id != 0 {
                    flags |= StreamInfoFlags::STREAM_ID_VALID;
                    put_u64(&mut bytes, 16, binding.stream_id);
                }
            }
            if let Some(destination) = input.destination {
                flags |= StreamInfoFlags::STREAM_DEST_MAC_VALID;
                bytes[28..34].copy_from_slice(&destination.0);
            }
            if input.stopped {
                flags |= StreamInfoFlags::STREAMING_WAIT;
            }
            if let Some(vlan) = input.vlan {
                flags |= StreamInfoFlags::STREAM_VLAN_ID_VALID;
                put_u16(&mut bytes, 44, vlan);
            }
        }
        put_u32(&mut bytes, 4, flags.0);
        Some(bytes)
    }

    fn get_stream_format(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let format = self.current_format(descriptor_type, index)?;
        let mut bytes = vec![0; 12];
        bytes[..4].copy_from_slice(&payload[..4]);
        put_u64(&mut bytes, 4, format.0);
        Some((AemStatus::SUCCESS, bytes))
    }

    /// SET_STREAM_FORMAT: each stream has one format, so asking for
    /// another is refused, with the format it keeps.
    fn set_stream_format(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let format = self.current_format(descriptor_type, index)?;
        let asked = payload
            .get(4..12)
            .and_then(|octets| octets.try_into().ok())
            .map(u64::from_be_bytes);
        let status = if asked == Some(format.0) {
            AemStatus::SUCCESS
        } else {
            AemStatus::BAD_ARGUMENTS
        };
        let mut bytes = vec![0; 12];
        bytes[..4].copy_from_slice(&payload[..4]);
        put_u64(&mut bytes, 4, format.0);
        Some((status, bytes))
    }

    /// GET_COUNTERS of a stream, an AVB_INTERFACE or the CLOCK_DOMAIN.
    fn get_counters(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        self.entity_model().get(descriptor_type, index)?;
        let entity = &self.entity.counters;
        let counters = match descriptor_type {
            DescriptorType::STREAM_INPUT => {
                self.srp
                    .inputs
                    .get(usize::from(index))
                    .map_or_else(Vec::new, |input| {
                        vec![
                            (0, input.counters.media_locked),
                            (1, input.counters.media_unlocked),
                            (8, input.counters.unsupported_format),
                            (11, input.counters.frames_rx),
                        ]
                    })
            }
            DescriptorType::STREAM_OUTPUT => {
                let (starts, stops) = entity.outputs.get(&index).copied().unwrap_or_default();
                vec![(0, starts), (1, stops)]
            }
            DescriptorType::AVB_INTERFACE if index == 0 => vec![
                (0, entity.link_up),
                (1, entity.link_down),
                (5, entity.grandmaster_changes),
            ],
            DescriptorType::AVB_INTERFACE => Vec::new(),
            DescriptorType::CLOCK_DOMAIN => {
                vec![(0, entity.clock_locked), (1, entity.clock_unlocked)]
            }
            _ => return None,
        };
        let mut bytes = vec![0; 136];
        bytes[..4].copy_from_slice(&payload[..4]);
        let mut valid = 0u32;
        for (position, value) in counters {
            valid |= 1 << position;
            put_u32(&mut bytes, 8 + 4 * position, value);
        }
        put_u32(&mut bytes, 4, valid);
        Some((AemStatus::SUCCESS, bytes))
    }
}
