//! The tester as an ATDECC entity: it answers a controller's AEM commands
//! from a list of descriptors, and logs what the controller reads.
//!
//! [`ModelResponder`] answers READ_DESCRIPTOR, GET_NAME, ENTITY_AVAILABLE
//! and the registration for unsolicited notifications, and any other
//! command NOT_IMPLEMENTED. Advertising the entity in ADP, and anything
//! else it does, is its owner's.

use atdecc::aem::NAME_LENGTH;
use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    DescriptorType, EntityId,
};

use crate::atdecc::ETHERTYPE;
use crate::atdecc_commands::Availability;
use crate::entity_model::{DescriptorKey, EntityModel};
use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, Received};

/// A READ_DESCRIPTOR the entity answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRead {
    /// When the command came.
    pub time: Nanos,
    pub controller: EntityId,
    pub descriptor: DescriptorKey,
    /// What it was answered with.
    pub status: AemStatus,
}

/// An entity on a tester port, by its descriptors.
#[derive(Debug, Clone)]
pub struct ModelResponder {
    pub entity: EntityId,
    /// Its descriptors. With none, it has no model to read, and answers
    /// the commands about it NOT_IMPLEMENTED.
    pub model: EntityModel,
    /// Every READ_DESCRIPTOR addressed to it, in order.
    pub reads: Vec<ModelRead>,
    /// The controllers registered for its unsolicited notifications, each
    /// with the address it last registered from.
    registered: Vec<(EntityId, MacAddress)>,
}

fn field(payload: &[u8], at: usize) -> Option<u16> {
    let octets = payload.get(at..at + 2)?;
    Some(u16::from_be_bytes([octets[0], octets[1]]))
}

/// Where in a descriptor the name `name_index` is (IEEE 1722.1-2021,
/// 7.4.17): the ENTITY's entity name and group name, or an object name.
fn name_at(descriptor_type: DescriptorType, name_index: u16) -> Option<usize> {
    match (descriptor_type, name_index) {
        (DescriptorType::ENTITY, 0) => Some(48),
        (DescriptorType::ENTITY, 1) => Some(180),
        (other, 0) if other.has_object_name() => Some(4),
        _ => None,
    }
}

impl ModelResponder {
    pub fn new(entity: EntityId, model: EntityModel) -> Self {
        Self {
            entity,
            model,
            reads: Vec::new(),
            registered: Vec::new(),
        }
    }

    /// The controllers registered for its unsolicited notifications, each
    /// with the address it last registered from.
    pub fn registered(&self) -> &[(EntityId, MacAddress)] {
        &self.registered
    }

    pub fn is_registered(&self, controller: EntityId) -> bool {
        self.registered
            .iter()
            .any(|(registered, _)| *registered == controller)
    }

    fn descriptor(&self, key: DescriptorKey) -> Option<&[u8]> {
        self.model
            .descriptor(key.configuration, key.descriptor_type, key.index)
    }

    /// READ_DESCRIPTOR's status and response data (7.4.5).
    fn read(&mut self, time: Nanos, controller: EntityId, payload: &[u8]) -> (AemStatus, Vec<u8>) {
        let (Some(configuration), Some(descriptor_type), Some(index)) =
            (field(payload, 0), field(payload, 4), field(payload, 6))
        else {
            return (AemStatus::BAD_ARGUMENTS, payload.to_vec());
        };
        let key = DescriptorKey::new(configuration, DescriptorType(descriptor_type), index);
        let found = self.descriptor(key).map(|octets| {
            let mut answer = payload[..4].to_vec();
            answer.extend_from_slice(octets);
            answer
        });
        let (status, answer) = match found {
            Some(answer) => (AemStatus::SUCCESS, answer),
            None => (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()),
        };
        self.reads.push(ModelRead {
            time,
            controller,
            descriptor: key,
            status,
        });
        (status, answer)
    }

    /// Its ENTITY_AVAILABLE, with what its ENTITY descriptor says of it;
    /// `None` for an entity with no model.
    pub fn advertisement(&self, available_index: u32) -> Option<Adpdu> {
        let entity = self.model.entity()?;
        Some(Adpdu {
            message_type: AdpMessageType::ENTITY_AVAILABLE,
            valid_time: 10,
            entity_id: self.entity,
            entity_model_id: entity.entity_model_id,
            entity_capabilities: entity.entity_capabilities,
            talker_stream_sources: entity.talker_stream_sources,
            talker_capabilities: entity.talker_capabilities,
            available_index,
            ..Adpdu::default()
        })
    }

    /// GET_NAME's status and response data (7.4.18).
    fn name(&self, payload: &[u8]) -> (AemStatus, Vec<u8>) {
        let fields = (
            field(payload, 0),
            field(payload, 2),
            field(payload, 4),
            field(payload, 6),
        );
        let (Some(descriptor_type), Some(index), Some(name_index), Some(configuration)) = fields
        else {
            return (AemStatus::BAD_ARGUMENTS, payload.to_vec());
        };
        let descriptor_type = DescriptorType(descriptor_type);
        let key = DescriptorKey::new(configuration, descriptor_type, index);
        let Some(octets) = self.descriptor(key) else {
            return (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec());
        };
        let name = name_at(descriptor_type, name_index)
            .and_then(|start| octets.get(start..start + NAME_LENGTH));
        match name {
            Some(name) => {
                let mut answer = payload[..8].to_vec();
                answer.extend_from_slice(name);
                (AemStatus::SUCCESS, answer)
            }
            None => (AemStatus::BAD_ARGUMENTS, payload.to_vec()),
        }
    }

    /// The entity's response to an AEM command addressed to it, for the
    /// command's sender; `None` for any other frame.
    pub fn answer(&mut self, received: &Received) -> Option<Vec<u8>> {
        if received.frame.ethertype != ETHERTYPE {
            return None;
        }
        let command = AemPdu::decode(&received.frame.payload).ok()?;
        let for_it = command.header.message_type == AecpMessageType::AEM_COMMAND
            && command.header.target_entity_id == self.entity;
        if !for_it {
            return None;
        }
        let controller = command.header.controller_entity_id;
        let echoed = |status| (status, command.payload.to_vec());
        let (status, payload) = match command.command_type {
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                let sender = received.frame.source;
                match self
                    .registered
                    .iter_mut()
                    .find(|(registered, _)| *registered == controller)
                {
                    Some((_, address)) => *address = sender,
                    None => self.registered.push((controller, sender)),
                }
                echoed(AemStatus::SUCCESS)
            }
            AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                self.registered
                    .retain(|(registered, _)| *registered != controller);
                echoed(AemStatus::SUCCESS)
            }
            _ if self.model.is_empty() => echoed(AemStatus::NOT_IMPLEMENTED),
            AemCommandType::READ_DESCRIPTOR => {
                self.read(received.time, controller, command.payload)
            }
            AemCommandType::GET_NAME => self.name(command.payload),
            AemCommandType::ENTITY_AVAILABLE => {
                (AemStatus::SUCCESS, Availability::default().encode())
            }
            _ => echoed(AemStatus::NOT_IMPLEMENTED),
        };
        let response = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_RESPONSE,
                status: status.0,
                ..command.header
            },
            unsolicited: false,
            controller_request: false,
            command_type: command.command_type,
            payload: &payload,
        };
        let mut octets = vec![0; AecpHeader::LEN + 2 + payload.len()];
        let length = response.encode(&mut octets).ok()?;
        octets.truncate(length);
        Some(octets)
    }

    /// Answers a frame that came on `port` if it is an AEM command
    /// addressed to the entity, and gives back whether it was.
    pub fn handle(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        received: &Received,
    ) -> Result<bool, HarnessError> {
        let Some(payload) = self.answer(received) else {
            return Ok(false);
        };
        let source = harness.mac(port);
        harness.send(
            port,
            &Frame {
                destination: received.frame.source,
                source,
                ethertype: ETHERTYPE,
                payload,
            },
        )?;
        Ok(true)
    }
}
