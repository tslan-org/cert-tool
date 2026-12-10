//! The DUT's entity model for its streams: READ_DESCRIPTOR of its ENTITY,
//! CONFIGURATION, STREAM_INPUT, STREAM_OUTPUT, AVB_INTERFACE and
//! CLOCK_DOMAIN descriptors, GET_STREAM_INFO, GET_STREAM_FORMAT,
//! SET_STREAM_FORMAT, GET_COUNTERS and REBOOT.

use ::atdecc::aem::StreamInfoFlags;
use ::atdecc::descriptor::StreamFlags;
use ::atdecc::{
    AemCommandType, AemStatus, DescriptorType, EntityCapabilities, ListenerCapabilities,
    StreamFormat, TalkerCapabilities,
};
use tslan_cert_engine::Nanos;
use tslan_cert_engine::pics::{Role, SrClass};

use crate::FaultyDut;

/// Its entity model ID, as its ADP says.
const ENTITY_MODEL_ID: u64 = 0x0200_5e10_0000_0001;

/// The commands this module answers.
const STREAM_COMMANDS: [AemCommandType; 6] = [
    AemCommandType::READ_DESCRIPTOR,
    AemCommandType::GET_STREAM_INFO,
    AemCommandType::GET_STREAM_FORMAT,
    AemCommandType::SET_STREAM_FORMAT,
    AemCommandType::GET_COUNTERS,
    AemCommandType::REBOOT,
];

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
}

/// Writes a name into a 64-octet string field.
fn put_name(bytes: &mut [u8], offset: usize, name: &str) {
    let length = name.len().min(64);
    bytes[offset..offset + length].copy_from_slice(&name.as_bytes()[..length]);
}

/// A descriptor's first fields: its type, its index, and its name.
fn descriptor(length: usize, descriptor_type: DescriptorType, index: u16, name: &str) -> Vec<u8> {
    let mut bytes = vec![0; length];
    put_u16(&mut bytes, 0, descriptor_type.0);
    put_u16(&mut bytes, 2, index);
    put_name(&mut bytes, 4, name);
    put_u16(&mut bytes, 68, 0xffff);
    bytes
}

/// A descriptor's type and index from a command's payload.
fn target(payload: &[u8]) -> Option<(DescriptorType, u16)> {
    let [type_high, type_low, index_high, index_low, ..] = *payload else {
        return None;
    };
    Some((
        DescriptorType(u16::from_be_bytes([type_high, type_low])),
        u16::from_be_bytes([index_high, index_low]),
    ))
}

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
            AemCommandType::READ_DESCRIPTOR => self.read_descriptor(payload),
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

    fn read_descriptor(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload.get(4..)?)?;
        let configuration = u16::from_be_bytes([*payload.first()?, *payload.get(1)?]);
        let bytes = match descriptor_type {
            DescriptorType::ENTITY if index == 0 => self.entity_descriptor(),
            DescriptorType::CONFIGURATION if index == 0 => self.configuration_descriptor(),
            DescriptorType::STREAM_INPUT | DescriptorType::STREAM_OUTPUT => {
                self.stream_descriptor(descriptor_type, index)?
            }
            DescriptorType::AVB_INTERFACE if index == 0 => self.avb_interface_descriptor(),
            DescriptorType::CLOCK_DOMAIN if index == 0 => self.clock_domain_descriptor(),
            _ => return None,
        };
        let mut response = vec![0; 4];
        response[..2].copy_from_slice(&configuration.to_be_bytes());
        response.extend_from_slice(&bytes);
        Some((AemStatus::SUCCESS, response))
    }

    fn entity_descriptor(&self) -> Vec<u8> {
        let mut bytes = descriptor(312, DescriptorType::ENTITY, 0, "");
        bytes[4..70].fill(0);
        put_u64(&mut bytes, 4, self.entity_id().0);
        put_u64(&mut bytes, 12, ENTITY_MODEL_ID);
        let capabilities = EntityCapabilities::AEM_SUPPORTED
            | EntityCapabilities::GPTP_SUPPORTED
            | EntityCapabilities::AEM_INTERFACE_INDEX_VALID;
        put_u32(&mut bytes, 20, capabilities.0);
        let outputs = u16::try_from(self.srp.outputs.len()).unwrap_or(u16::MAX);
        let inputs = u16::try_from(self.srp.inputs.len()).unwrap_or(u16::MAX);
        put_u16(&mut bytes, 24, outputs);
        if self.pics.has_role(Role::Talker) {
            put_u16(&mut bytes, 26, TalkerCapabilities::IMPLEMENTED.0 | 0x4000);
        }
        put_u16(&mut bytes, 28, inputs);
        if self.pics.has_role(Role::Listener) {
            put_u16(&mut bytes, 30, ListenerCapabilities::IMPLEMENTED.0 | 0x4000);
        }
        put_name(&mut bytes, 48, "tslan faulty dut");
        put_u16(&mut bytes, 112, 0xffff);
        put_u16(&mut bytes, 114, 0xffff);
        put_name(&mut bytes, 116, "1");
        put_u16(&mut bytes, 308, 1);
        put_u16(&mut bytes, 310, 0);
        bytes
    }

    fn configuration_descriptor(&self) -> Vec<u8> {
        let counts = [
            (DescriptorType::STREAM_INPUT, self.srp.inputs.len()),
            (DescriptorType::STREAM_OUTPUT, self.srp.outputs.len()),
            (DescriptorType::AVB_INTERFACE, 1),
            (DescriptorType::CLOCK_DOMAIN, 1),
        ];
        let counts: Vec<_> = counts.into_iter().filter(|(_, count)| *count > 0).collect();
        let mut bytes = descriptor(
            74 + 4 * counts.len(),
            DescriptorType::CONFIGURATION,
            0,
            "streams",
        );
        put_u16(&mut bytes, 70, u16::try_from(counts.len()).unwrap_or(0));
        put_u16(&mut bytes, 72, 74);
        for (slot, (descriptor_type, count)) in counts.iter().enumerate() {
            put_u16(&mut bytes, 74 + 4 * slot, descriptor_type.0);
            put_u16(
                &mut bytes,
                76 + 4 * slot,
                u16::try_from(*count).unwrap_or(u16::MAX),
            );
        }
        bytes
    }

    /// The class and format of a STREAM_INPUT or STREAM_OUTPUT.
    fn stream_class_and_format(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<(SrClass, StreamFormat)> {
        let slot = usize::from(index);
        if descriptor_type == DescriptorType::STREAM_OUTPUT {
            let output = self.srp.outputs.get(slot)?;
            Some((output.class, output.payload.format()))
        } else {
            let input = self.srp.inputs.get(slot)?;
            Some((input.class, input.format))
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
        put_u32(&mut bytes, 128, 2_000_000);
        put_u64(&mut bytes, 132, format.0);
        Some(bytes)
    }

    fn avb_interface_descriptor(&self) -> Vec<u8> {
        let mut bytes = descriptor(98, DescriptorType::AVB_INTERFACE, 0, "port");
        bytes[70..76].copy_from_slice(&self.mac.0);
        put_u16(&mut bytes, 76, 0x0007);
        put_u64(&mut bytes, 78, self.gptp.own.clock.0);
        bytes[86] = 248;
        bytes[87] = 248;
        put_u16(&mut bytes, 88, 0x436a);
        bytes[90] = 0xfe;
        bytes[91] = 248;
        bytes[93] = (-3i8) as u8;
        bytes[95] = 0;
        put_u16(&mut bytes, 96, 1);
        bytes
    }

    /// Its one CLOCK_DOMAIN, with one clock source.
    fn clock_domain_descriptor(&self) -> Vec<u8> {
        let mut bytes = descriptor(78, DescriptorType::CLOCK_DOMAIN, 0, "media clock");
        put_u16(&mut bytes, 70, 0);
        put_u16(&mut bytes, 72, 76);
        put_u16(&mut bytes, 74, 1);
        put_u16(&mut bytes, 76, 0);
        bytes
    }

    fn get_stream_info(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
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
            if let Some(vlan) = input.vlan {
                flags |= StreamInfoFlags::STREAM_VLAN_ID_VALID;
                put_u16(&mut bytes, 44, vlan);
            }
        }
        put_u32(&mut bytes, 4, flags.0);
        Some((AemStatus::SUCCESS, bytes))
    }

    fn get_stream_format(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let (_, format) = self.stream_class_and_format(descriptor_type, index)?;
        let mut bytes = vec![0; 12];
        bytes[..4].copy_from_slice(&payload[..4]);
        put_u64(&mut bytes, 4, format.0);
        Some((AemStatus::SUCCESS, bytes))
    }

    /// SET_STREAM_FORMAT: each stream has one format, so asking for
    /// another is refused, with the format it keeps.
    fn set_stream_format(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let (_, format) = self.stream_class_and_format(descriptor_type, index)?;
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

    fn get_counters(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let mut bytes = vec![0; 136];
        bytes[..4].copy_from_slice(&payload[..4]);
        if descriptor_type == DescriptorType::STREAM_INPUT {
            let input = self.srp.inputs.get(usize::from(index))?;
            let counters = [
                (0, input.counters.media_locked),
                (1, input.counters.media_unlocked),
                (8, input.counters.unsupported_format),
                (11, input.counters.frames_rx),
            ];
            let mut valid = 0u32;
            for (position, value) in counters {
                valid |= 1 << position;
                put_u32(&mut bytes, 8 + 4 * position, value);
            }
            put_u32(&mut bytes, 4, valid);
        } else if descriptor_type != DescriptorType::STREAM_OUTPUT
            && descriptor_type != DescriptorType::AVB_INTERFACE
        {
            return None;
        }
        Some((AemStatus::SUCCESS, bytes))
    }
}
