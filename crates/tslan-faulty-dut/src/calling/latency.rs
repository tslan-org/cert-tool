//! The DUT as a controller of its own (AV Calling Profile, §2.4): it
//! reads the model of the entity with the other side's outputs, and in it
//! the `path_latency` of their clusters, once that side states them and
//! so before it plays them. A model it has read, by its
//! `entity_model_id`, it does not read again.

use std::collections::{BTreeSet, VecDeque};

use ::atdecc::{Adpdu, AemCommandType, AemPdu, DescriptorType};
use tslan_cert_engine::entity_model::{DescriptorKey, leads_to};

use super::*;

/// An entity it has seen in ADP.
#[derive(Debug, Clone, Copy)]
struct Seen {
    entity: EntityId,
    mac: MacAddress,
    model_id: u64,
}

/// A descriptor to read, and the type of the one that led to it.
type Wanted = (DescriptorKey, Option<DescriptorType>);

/// A model it is reading, one descriptor at a time.
#[derive(Debug, Clone)]
struct Reading {
    of: Seen,
    current: Wanted,
    sequence_id: u16,
    queue: VecDeque<Wanted>,
    asked: BTreeSet<DescriptorKey>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LatencyReader {
    seen: Vec<Seen>,
    reading: Option<Reading>,
    /// The entity model IDs of the models it has read.
    read: Vec<u64>,
}

impl LatencyReader {
    pub(super) fn see(&mut self, adpdu: &Adpdu, mac: MacAddress) {
        self.seen.retain(|seen| seen.entity != adpdu.entity_id);
        self.seen.push(Seen {
            entity: adpdu.entity_id,
            mac,
            model_id: adpdu.entity_model_id.0,
        });
    }

    /// The first of `entities` whose model it can read and has not, while
    /// it reads no other.
    fn next_model(&self, entities: &[EntityId]) -> Option<Seen> {
        if self.reading.is_some() {
            return None;
        }
        self.seen
            .iter()
            .find(|seen| entities.contains(&seen.entity) && !self.read.contains(&seen.model_id))
            .copied()
    }
}

impl FaultyDut {
    /// Starts to read the model of the entity whose outputs the other side
    /// of a call stated.
    pub(super) fn read_path_latency(&mut self, out: &mut Vec<Emission>) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        if side.fault == Some(CallFault::IgnoresPathLatency) {
            return;
        }
        let stated = side.calls.iter().filter_map(|call| call.caller_streams);
        let entities: Vec<EntityId> = stated
            .chain(side.placed_bound())
            .map(|streams| streams.streams.entity)
            .collect();
        let Some(of) = side.latency.next_model(&entities) else {
            return;
        };
        let entity = DescriptorKey::new(0, DescriptorType::ENTITY, 0);
        side.latency.reading = Some(Reading {
            of,
            current: (entity, None),
            sequence_id: 0,
            queue: VecDeque::new(),
            asked: BTreeSet::from([entity]),
        });
        self.send_read(out);
    }

    /// Sends READ_DESCRIPTOR for the descriptor it is at.
    fn send_read(&mut self, out: &mut Vec<Emission>) {
        let controller = self.call_controller();
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        side.sequence = side.sequence.wrapping_add(1);
        let Some(reading) = side.latency.reading.as_mut() else {
            return;
        };
        reading.sequence_id = side.sequence;
        let (key, _) = reading.current;
        let of = reading.of;
        let mut payload = Vec::with_capacity(8);
        for field in [key.configuration, 0, key.descriptor_type.0, key.index] {
            payload.extend_from_slice(&field.to_be_bytes());
        }
        let header = AecpHeader {
            message_type: AecpMessageType::AEM_COMMAND,
            status: 0,
            target_entity_id: of.entity,
            controller_entity_id: controller,
            sequence_id: side.sequence,
        };
        let command = (AemCommandType::READ_DESCRIPTOR, payload.as_slice());
        self.emit_aem(of.mac, header, command, false, out);
    }

    /// Takes the answer to its READ_DESCRIPTOR, and goes on to the next.
    pub(super) fn take_descriptor(&mut self, frame: &Frame, out: &mut Vec<Emission>) {
        let controller = self.call_controller();
        let Ok(answer) = AemPdu::decode(&frame.payload) else {
            return;
        };
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let reader = &mut side.latency;
        let Some(reading) = reader.reading.as_mut().filter(|reading| {
            answer.header.message_type == AecpMessageType::AEM_RESPONSE
                && answer.command_type == AemCommandType::READ_DESCRIPTOR
                && answer.header.controller_entity_id == controller
                && answer.header.target_entity_id == reading.of.entity
                && answer.header.sequence_id == reading.sequence_id
        }) else {
            return;
        };
        let (key, unit) = reading.current;
        if answer.header.status == 0
            && let Some(octets) = answer.payload.get(4..)
        {
            let (configuration, below) = match key.descriptor_type {
                DescriptorType::ENTITY => (0, vec![(DescriptorType::CONFIGURATION, 0, 1)]),
                DescriptorType::CONFIGURATION => {
                    (key.index, leads_to(unit, key.descriptor_type, octets))
                }
                _ => (
                    key.configuration,
                    leads_to(unit, key.descriptor_type, octets),
                ),
            };
            for (child, base, count) in below {
                for index in (base..).take(usize::from(count)) {
                    let child = DescriptorKey::new(configuration, child, index);
                    if reading.asked.insert(child) {
                        reading.queue.push_back((child, Some(key.descriptor_type)));
                    }
                }
            }
        }
        match reading.queue.pop_front() {
            Some(next) => {
                reading.current = next;
                self.send_read(out);
            }
            None => {
                let model_id = reading.of.model_id;
                reader.read.push(model_id);
                reader.reading = None;
            }
        }
    }
}
