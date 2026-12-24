//! The DUT's ATDECC entity model, and the commands every entity answers
//! (AVB Core §5).
//!
//! Each module adds its descriptors to one [`EntityModel`], with
//! [`EntityModel::add`]: the streams, the media formats, the voice
//! controls, the robot's streams, clusters and memory objects, and the
//! wireless port's AVB_INTERFACE. The ENTITY, the CONFIGURATION and its
//! counts, AVB_INTERFACE 0, CLOCK_DOMAIN 0 and its CLOCK_SOURCEs follow
//! from them, and READ_DESCRIPTOR is answered from the result.
//!
//! The entity keeps the names controllers set, over restarts too; the
//! lock, which every command that changes its state asks first; and the
//! controllers registered for unsolicited notifications, each with its own
//! sequence ID. It asks a controller that falls silent whether it is still
//! there, and drops one that does not answer.

use std::collections::{BTreeMap, BTreeSet};

use ::atdecc::aem::{AvbInfoFlags, StreamInfoFlags};
use ::atdecc::descriptor::{ClockSourceFlags, ClockSourceType, InterfaceFlags};
use ::atdecc::{
    Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, DescriptorType,
    EntityCapabilities, EntityId, EntityModelId, ListenerCapabilities, TalkerCapabilities,
};
use tslan_cert_engine::pics::{Pics, Role, SrClass, StreamPortPics};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND};

use crate::atdecc::ETHERTYPE;
use crate::{FaultyDut, earliest};

/// The least `buffer_length` of a STREAM_INPUT, in nanoseconds (AVB Core
/// §5.1), which every stream descriptor gives.
const BUFFER_LENGTH: u32 = 2_126_000;

/// The max transit time of a stream output that no controller has set,
/// and the longest it takes, which every listener buffers.
const DEFAULT_TRANSIT_TIME: u64 = 2_000_000;

/// How long LOCK_ENTITY locks the entity for (IEEE 1722.1-2021, 7.4.2).
const LOCK_TIME: Nanos = 60 * SECOND;

/// How many controllers may register on each AVB interface.
const PLACES: usize = 16;

/// How long a registered controller may be silent before the DUT asks
/// whether it is still there (AVB Core §5.3 gives 30 s to 60 s).
const SILENCE: Nanos = 40 * SECOND;

/// How long it waits for an answer to CONTROLLER_AVAILABLE, and how many
/// times it sends it.
const ANSWER_WAIT: Nanos = 250 * MILLISECOND;
const MOST_ASKED: u8 = 2;

/// How long a registration with TIME_LIMITED lasts (IEEE 1722.1-2021,
/// 7.4.37.2), and the flag.
const LIMITED_TIME: Nanos = 300 * SECOND;
const TIME_LIMITED: u32 = 1;

/// How long the DUT takes to send a notification: after the response to
/// the command that made the change.
const NOTIFY_DELAY: Nanos = 400 * MICROSECOND;

/// LOCK_ENTITY's UNLOCK flag, and ENTITY_AVAILABLE's ENTITY_LOCKED.
const UNLOCK: u32 = 1;
const ENTITY_LOCKED_FLAG: u32 = 2;

/// The most octets of a GET_DYNAMIC_INFO response, and of the fields
/// before each of its answers.
const MOST_DYNAMIC_INFO: usize = ::atdecc::aem::MAX_AEM_PAYLOAD;
const INFO_HEADER: usize = 8;

/// Where the fields that the entity fills in lie in their descriptors.
const OBJECT_NAME_AT: usize = 4;
const ENTITY_NAME_AT: usize = 48;
const GROUP_NAME_AT: usize = 180;
const CURRENT_FORMAT_AT: usize = 74;
const BUFFER_LENGTH_AT: usize = 128;
const NAME_LENGTH: usize = 64;

/// The AVTP subtype of a TSCF stream, the first octet of its format,
/// which has no media clock.
const TSCF_FORMAT: u8 = 0x05;

/// The commands that set a value, each of which the command one higher
/// reads.
const SET_COMMANDS: [AemCommandType; 16] = [
    AemCommandType::SET_CONFIGURATION,
    AemCommandType::SET_STREAM_FORMAT,
    AemCommandType::SET_VIDEO_FORMAT,
    AemCommandType::SET_SENSOR_FORMAT,
    AemCommandType::SET_STREAM_INFO,
    AemCommandType::SET_NAME,
    AemCommandType::SET_ASSOCIATION_ID,
    AemCommandType::SET_SAMPLING_RATE,
    AemCommandType::SET_CLOCK_SOURCE,
    AemCommandType::SET_CONTROL,
    AemCommandType::SET_SIGNAL_SELECTOR,
    AemCommandType::SET_MIXER,
    AemCommandType::SET_MATRIX,
    AemCommandType::SET_MEMORY_OBJECT_LENGTH,
    AemCommandType::SET_STREAM_BACKUP,
    AemCommandType::SET_MAX_TRANSIT_TIME,
];

/// The other commands that change the entity's state.
const ACTION_COMMANDS: [AemCommandType; 14] = [
    AemCommandType::WRITE_DESCRIPTOR,
    AemCommandType::INCREMENT_CONTROL,
    AemCommandType::DECREMENT_CONTROL,
    AemCommandType::START_STREAMING,
    AemCommandType::STOP_STREAMING,
    AemCommandType::REBOOT,
    AemCommandType::ADD_AUDIO_MAPPINGS,
    AemCommandType::REMOVE_AUDIO_MAPPINGS,
    AemCommandType::ADD_VIDEO_MAPPINGS,
    AemCommandType::REMOVE_VIDEO_MAPPINGS,
    AemCommandType::ADD_SENSOR_MAPPINGS,
    AemCommandType::REMOVE_SENSOR_MAPPINGS,
    AemCommandType::START_OPERATION,
    AemCommandType::ABORT_OPERATION,
];

/// The commands GET_DYNAMIC_INFO may carry (IEEE 1722.1-2021, 7.4.76.2).
const DYNAMIC_COMMANDS: [AemCommandType; 13] = [
    AemCommandType::GET_CONFIGURATION,
    AemCommandType::GET_STREAM_FORMAT,
    AemCommandType::GET_VIDEO_FORMAT,
    AemCommandType::GET_SENSOR_FORMAT,
    AemCommandType::GET_STREAM_INFO,
    AemCommandType::GET_NAME,
    AemCommandType::GET_ASSOCIATION_ID,
    AemCommandType::GET_SAMPLING_RATE,
    AemCommandType::GET_CLOCK_SOURCE,
    AemCommandType::GET_SIGNAL_SELECTOR,
    AemCommandType::GET_COUNTERS,
    AemCommandType::GET_MEMORY_OBJECT_LENGTH,
    AemCommandType::GET_STREAM_BACKUP,
];

pub(crate) fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

pub(crate) fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

pub(crate) fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
}

fn get_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let octets = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([octets[0], octets[1]]))
}

fn get_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let octets = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(octets.try_into().ok()?))
}

fn get_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let octets = bytes.get(offset..offset + 8)?;
    Some(u64::from_be_bytes(octets.try_into().ok()?))
}

/// Writes a name into a 64-octet string field.
fn put_name(bytes: &mut [u8], offset: usize, name: &str) {
    let length = name.len().min(NAME_LENGTH);
    bytes[offset..offset + length].copy_from_slice(&name.as_bytes()[..length]);
}

/// A descriptor of `length` octets with its first fields: its type, its
/// index, its name and no localized description.
pub(crate) fn descriptor(
    length: usize,
    descriptor_type: DescriptorType,
    index: u16,
    name: &str,
) -> Vec<u8> {
    let mut bytes = vec![0; length];
    put_u16(&mut bytes, 0, descriptor_type.0);
    put_u16(&mut bytes, 2, index);
    put_name(&mut bytes, OBJECT_NAME_AT, name);
    put_u16(&mut bytes, 68, 0xffff);
    bytes
}

/// The descriptor type and index at the start of `payload`.
pub(crate) fn target(payload: &[u8]) -> Option<(DescriptorType, u16)> {
    Some((DescriptorType(get_u16(payload, 0)?), get_u16(payload, 2)?))
}

/// An entity's descriptors in its one configuration.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntityModel {
    descriptors: BTreeMap<(u16, u16), Vec<u8>>,
}

impl EntityModel {
    /// Adds a descriptor, whose type and index are its first four octets.
    /// One that is there already stays.
    pub(crate) fn add(&mut self, descriptor: Vec<u8>) {
        if let Some((descriptor_type, index)) = target(&descriptor) {
            self.descriptors
                .entry((descriptor_type.0, index))
                .or_insert(descriptor);
        }
    }

    /// The descriptor of this type and index.
    pub(crate) fn get(&self, descriptor_type: DescriptorType, index: u16) -> Option<&[u8]> {
        self.descriptors
            .get(&(descriptor_type.0, index))
            .map(Vec::as_slice)
    }

    /// The descriptors of one type, in order of index.
    pub(crate) fn of_type(
        &self,
        descriptor_type: DescriptorType,
    ) -> impl Iterator<Item = (u16, &[u8])> {
        self.descriptors
            .range((descriptor_type.0, 0)..=(descriptor_type.0, u16::MAX))
            .map(|((_, index), bytes)| (*index, bytes.as_slice()))
    }

    /// How many descriptors of one type it has.
    pub(crate) fn count(&self, descriptor_type: DescriptorType) -> u16 {
        u16::try_from(self.of_type(descriptor_type).count()).unwrap_or(u16::MAX)
    }

    /// The types it has descriptors of.
    fn types(&self) -> BTreeSet<u16> {
        self.descriptors.keys().map(|(kind, _)| *kind).collect()
    }

    /// Gives every stream the buffer length of AVB Core §5.1.
    fn set_buffer_lengths(&mut self) {
        for ((kind, _), bytes) in &mut self.descriptors {
            let stream =
                *kind == DescriptorType::STREAM_INPUT.0 || *kind == DescriptorType::STREAM_OUTPUT.0;
            if stream && bytes.len() >= BUFFER_LENGTH_AT + 4 {
                put_u32(bytes, BUFFER_LENGTH_AT, BUFFER_LENGTH);
            }
        }
    }

    /// Adds CLOCK_SOURCE 0, INTERNAL, one INPUT_STREAM for each media
    /// stream input, and CLOCK_DOMAIN 0, which can use them all and now
    /// uses `current`.
    fn add_clocks(&mut self, mac: MacAddress, current: u16) {
        let mut locations = vec![(ClockSourceType::INTERNAL, DescriptorType::ENTITY, 0)];
        locations.extend(
            self.of_type(DescriptorType::STREAM_INPUT)
                .filter(|(_, stream)| stream.get(CURRENT_FORMAT_AT) != Some(&TSCF_FORMAT))
                .map(|(index, _)| {
                    (
                        ClockSourceType::INPUT_STREAM,
                        DescriptorType::STREAM_INPUT,
                        index,
                    )
                }),
        );
        let mut domain = descriptor(76, DescriptorType::CLOCK_DOMAIN, 0, "media clock");
        put_u16(&mut domain, 70, current);
        put_u16(&mut domain, 72, 76);
        put_u16(
            &mut domain,
            74,
            u16::try_from(locations.len()).unwrap_or(u16::MAX),
        );
        for (source, (source_type, location, location_index)) in (0u16..).zip(locations) {
            let internal = source_type == ClockSourceType::INTERNAL;
            let name = if internal {
                "internal".to_owned()
            } else {
                format!("stream input {location_index}")
            };
            let mut bytes = descriptor(86, DescriptorType::CLOCK_SOURCE, source, &name);
            if !internal {
                put_u16(&mut bytes, 70, ClockSourceFlags::LOCAL_ID.0);
            }
            put_u16(&mut bytes, 72, source_type.0);
            bytes[74..80].copy_from_slice(&mac.0);
            put_u16(&mut bytes, 80, source);
            put_u16(&mut bytes, 82, location.0);
            put_u16(&mut bytes, 84, location_index);
            self.add(bytes);
            domain.extend_from_slice(&source.to_be_bytes());
        }
        self.add(domain);
    }

    /// The CONFIGURATION descriptor, which counts every other descriptor.
    fn configuration(&self, name: &str) -> Vec<u8> {
        let types = self.types();
        let mut bytes = descriptor(74, DescriptorType::CONFIGURATION, 0, name);
        put_u16(&mut bytes, 70, u16::try_from(types.len()).unwrap_or(0));
        put_u16(&mut bytes, 72, 74);
        for kind in types {
            bytes.extend_from_slice(&kind.to_be_bytes());
            bytes.extend_from_slice(&self.count(DescriptorType(kind)).to_be_bytes());
        }
        bytes
    }

    /// What its streams of one type carry, as the bits that
    /// `talker_capabilities` and `listener_capabilities` share.
    fn stream_kinds(&self, descriptor_type: DescriptorType) -> u16 {
        self.of_type(descriptor_type)
            .map(|(_, stream)| match stream.get(CURRENT_FORMAT_AT) {
                Some(&(0x00 | 0x02)) => TalkerCapabilities::AUDIO_SOURCE.0,
                Some(&(0x03 | 0x07)) => TalkerCapabilities::VIDEO_SOURCE.0,
                Some(&TSCF_FORMAT) => TalkerCapabilities::CONTROL_SOURCE.0,
                _ => TalkerCapabilities::OTHER_SOURCE.0,
            })
            .fold(0, |kinds, kind| kinds | kind)
    }

    /// An `entity_model_id` that is another for another model: a hash of
    /// its descriptors, in the DUT's own range.
    fn model_id(&self) -> u64 {
        let hash = self
            .descriptors
            .values()
            .flatten()
            .fold(0xcbf2_9ce4_8422_2325u64, |hash, octet| {
                (hash ^ u64::from(*octet)).wrapping_mul(0x0000_0100_0000_01b3)
            });
        0x0200_5e00_0000_0000 | (hash & 0x0000_00ff_ffff_ffff)
    }
}

/// A PICS as the simulated DUT streams by it: a talker with no stream
/// output, and an endpoint with no stream at all, gets one output, as
/// every endpoint has a stream (AVB Core §5.1).
pub(crate) fn with_a_stream(pics: &Pics, described_streams: bool) -> Pics {
    let mut pics = pics.clone();
    let lacks_output = pics.has_role(Role::Talker)
        || (pics.has_role(Role::Listener) && pics.streams.inputs.is_empty());
    if lacks_output && pics.streams.outputs.is_empty() && !described_streams {
        pics.streams.outputs = vec![StreamPortPics::default()];
    }
    pics
}

/// The controller that sent a command, and its MAC address.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sender {
    pub(crate) controller: EntityId,
    pub(crate) mac: MacAddress,
}

/// A controller registered for unsolicited notifications.
#[derive(Debug, Clone)]
struct Registration {
    controller: EntityId,
    mac: MacAddress,
    /// The sequence ID of its next notification.
    sequence: u16,
    /// When its last command came.
    heard: Nanos,
    /// The CONTROLLER_AVAILABLE commands it has not answered, and how long
    /// it has for the last.
    asked: u8,
    answer_by: Nanos,
    /// When a time-limited registration ends.
    expires: Option<Nanos>,
}

impl Registration {
    /// When it is next to be asked, or dropped.
    fn due(&self) -> Nanos {
        let due = if self.asked == 0 {
            self.heard + SILENCE
        } else {
            self.answer_by
        };
        self.expires.map_or(due, |expires| due.min(expires))
    }
}

/// State whose changes the entity reports with a GET command's response:
/// the command, its response, and the part of it that counts.
type Report = (AemCommandType, Vec<u8>, Vec<u8>);

/// What the entity counts for GET_COUNTERS.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntityCounters {
    pub(crate) link_up: u32,
    pub(crate) link_down: u32,
    pub(crate) grandmaster_changes: u32,
    pub(crate) clock_locked: u32,
    pub(crate) clock_unlocked: u32,
    /// Each stream output's starts and stops.
    pub(crate) outputs: BTreeMap<u16, (u32, u32)>,
}

/// What the counters last saw.
#[derive(Debug, Clone, Default)]
struct Seen {
    link_up: bool,
    grandmaster: Option<u64>,
    clock_locked: bool,
    streaming: BTreeSet<u16>,
}

/// What the entity keeps beside its descriptors.
#[derive(Default)]
pub(crate) struct EntityState {
    model_id: u64,
    /// The names controllers set, by descriptor type, index and name
    /// index, kept across restarts.
    names: BTreeMap<(u16, u16, u16), [u8; NAME_LENGTH]>,
    /// The controller that locked it, and until when.
    lock: Option<(EntityId, Nanos)>,
    registrations: Vec<Registration>,
    /// The sequence ID of its next CONTROLLER_AVAILABLE.
    command_sequence: u16,
    clock_source: u16,
    /// The max transit times controllers set, by stream output.
    transit_times: BTreeMap<u16, u64>,
    pub(crate) counters: EntityCounters,
    seen: Seen,
    /// What it last reported, while a controller is registered.
    reported: Option<Vec<Report>>,
    /// The controller whose command it is carrying out.
    actor: Option<EntityId>,
}

impl EntityState {
    /// Drops what a restart ends: the lock and the registrations.
    pub(crate) fn restart(&mut self) {
        self.lock = None;
        self.registrations.clear();
        self.reported = None;
        self.actor = None;
    }

    /// Notes the controller whose command changes state now, which gets no
    /// notification of that.
    pub(crate) fn acts_for(&mut self, controller: EntityId) {
        self.actor = Some(controller);
    }

    /// A command, or an answer to CONTROLLER_AVAILABLE, came from
    /// `controller`.
    pub(crate) fn hear(&mut self, now: Nanos, controller: EntityId) {
        for registration in &mut self.registrations {
            if registration.controller == controller {
                registration.heard = now;
                registration.asked = 0;
            }
        }
    }

    /// Whether a controller other than `controller` holds a lock at `now`:
    /// every command that changes state asks this first.
    pub(crate) fn locked_against(&self, now: Nanos, controller: EntityId) -> bool {
        self.holder(now).is_some_and(|holder| holder != controller)
    }

    fn holder(&self, now: Nanos) -> Option<EntityId> {
        self.lock
            .filter(|(_, until)| *until > now)
            .map(|(holder, _)| holder)
    }

    /// The max transit time of stream output `index`, in nanoseconds.
    pub(crate) fn transit_time(&self, index: u16) -> u64 {
        self.transit_times
            .get(&index)
            .copied()
            .unwrap_or(DEFAULT_TRANSIT_TIME)
    }

    fn register(&mut self, now: Nanos, sender: Sender, payload: &[u8]) -> AemStatus {
        let limited = get_u32(payload, 0).is_some_and(|flags| flags & TIME_LIMITED != 0);
        let expires = limited.then_some(now + LIMITED_TIME);
        let known = self
            .registrations
            .iter_mut()
            .find(|registration| registration.controller == sender.controller);
        if let Some(registration) = known {
            registration.mac = sender.mac;
            registration.expires = expires;
            return AemStatus::SUCCESS;
        }
        if self.registrations.len() >= PLACES {
            return AemStatus::NO_RESOURCES;
        }
        self.registrations.push(Registration {
            controller: sender.controller,
            mac: sender.mac,
            sequence: 0,
            heard: now,
            asked: 0,
            answer_by: now,
            expires,
        });
        AemStatus::SUCCESS
    }

    /// LOCK_ENTITY from `controller`: its status, and the response's
    /// payload, which names the controller that holds the lock.
    fn lock_entity(
        &mut self,
        now: Nanos,
        controller: EntityId,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let mut answer = payload.to_vec();
        answer.resize(16, 0);
        if target(&answer[12..]) != Some((DescriptorType::ENTITY, 0)) {
            return (AemStatus::NOT_SUPPORTED, answer);
        }
        let refused = self.locked_against(now, controller);
        if !refused {
            let unlock = get_u32(&answer, 0).is_some_and(|flags| flags & UNLOCK != 0);
            self.lock = (!unlock).then_some((controller, now + LOCK_TIME));
        }
        let holder = self.holder(now).map_or(0, |holder| holder.0);
        put_u64(&mut answer, 4, holder);
        let status = if refused {
            AemStatus::ENTITY_LOCKED
        } else {
            AemStatus::SUCCESS
        };
        (status, answer)
    }
}

impl FaultyDut {
    /// Its descriptors, but for the names controllers have set.
    pub(crate) fn entity_model(&self) -> EntityModel {
        let mut model = EntityModel::default();
        self.add_robotics_descriptors(&mut model);
        self.add_voice_descriptors(&mut model);
        self.add_media_descriptors(&mut model);
        self.add_stream_descriptors(&mut model);
        model.add(self.avb_interface_descriptor());
        crate::wireless::add_descriptors(&self.pics, &self.gptp.own, &mut model);
        model.set_buffer_lengths();
        model.add_clocks(self.mac, self.entity.clock_source);
        let robot = self.is_described_robot();
        model.add(model.configuration(if robot { "robot" } else { "streams" }));
        model.add(self.entity_descriptor(
            &model,
            if robot {
                "tslan robot part"
            } else {
                "tslan faulty dut"
            },
        ));
        model
    }

    /// Sets its `entity_model_id` from its model, once, as it is made.
    pub(crate) fn number_entity_model(&mut self) {
        self.entity.model_id = self.entity_model().model_id();
    }

    /// Whether it answers any vendor unique query of tsLAN's.
    fn answers_vendor_unique(&self) -> bool {
        self.voice.is_some()
            || self.calling.is_some()
            || self.answers_lite_status()
            || self.answers_working_clock_status()
            || self.pics.has_role(Role::AccessPoint)
            || self.pics.has_role(Role::Station)
    }

    /// The `entity_capabilities` of its ENTITY descriptor.
    pub(crate) fn entity_capabilities(&self) -> EntityCapabilities {
        let mut capabilities = EntityCapabilities::AEM_SUPPORTED
            | EntityCapabilities::GPTP_SUPPORTED
            | EntityCapabilities::AEM_INTERFACE_INDEX_VALID;
        if self.pics.sr_classes.contains(&SrClass::A) {
            capabilities |= EntityCapabilities::CLASS_A_SUPPORTED;
        }
        if self.pics.sr_classes.contains(&SrClass::B) {
            capabilities |= EntityCapabilities::CLASS_B_SUPPORTED;
        }
        if self.answers_vendor_unique() {
            capabilities |= EntityCapabilities::VENDOR_UNIQUE_SUPPORTED;
        }
        capabilities
    }

    /// The ENTITY descriptor over `model`.
    fn entity_descriptor(&self, model: &EntityModel, name: &str) -> Vec<u8> {
        let mut bytes = vec![0; 312];
        put_u16(&mut bytes, 0, DescriptorType::ENTITY.0);
        put_u64(&mut bytes, 4, self.entity_id().0);
        put_u64(&mut bytes, 12, self.entity.model_id);
        put_u32(&mut bytes, 20, self.entity_capabilities().0);
        let sources = model.count(DescriptorType::STREAM_OUTPUT);
        put_u16(&mut bytes, 24, sources);
        if sources > 0 {
            let kinds = model.stream_kinds(DescriptorType::STREAM_OUTPUT);
            put_u16(&mut bytes, 26, TalkerCapabilities::IMPLEMENTED.0 | kinds);
        }
        let sinks = model.count(DescriptorType::STREAM_INPUT);
        put_u16(&mut bytes, 28, sinks);
        if sinks > 0 {
            let kinds = model.stream_kinds(DescriptorType::STREAM_INPUT);
            put_u16(&mut bytes, 30, ListenerCapabilities::IMPLEMENTED.0 | kinds);
        }
        put_name(&mut bytes, ENTITY_NAME_AT, name);
        put_u16(&mut bytes, 112, 0xffff);
        put_u16(&mut bytes, 114, 0xffff);
        put_name(&mut bytes, 116, "1.0.0");
        put_u16(&mut bytes, 308, 1);
        bytes
    }

    /// AVB_INTERFACE 0, its one wired port.
    fn avb_interface_descriptor(&self) -> Vec<u8> {
        interface_descriptor(0, "port", self.mac.0, self.gptp.own.clock.0, 1)
    }

    /// Fills in the fields of its ADP that its ENTITY gives too.
    pub(crate) fn describe_in_adp(&self, adpdu: &mut Adpdu) {
        let model = self.entity_model();
        let Some(entity) = model.get(DescriptorType::ENTITY, 0) else {
            return;
        };
        adpdu.entity_model_id = EntityModelId(self.entity.model_id);
        adpdu.entity_capabilities = self.advertised_capabilities();
        adpdu.talker_stream_sources = get_u16(entity, 24).unwrap_or(0);
        adpdu.talker_capabilities = TalkerCapabilities(get_u16(entity, 26).unwrap_or(0));
        adpdu.listener_stream_sinks = get_u16(entity, 28).unwrap_or(0);
        adpdu.listener_capabilities = ListenerCapabilities(get_u16(entity, 30).unwrap_or(0));
    }

    /// READ_DESCRIPTOR: any descriptor of its model, with the names
    /// controllers have set.
    fn read_descriptor(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let configuration = get_u16(payload, 0)?;
        let (descriptor_type, index) = target(payload.get(4..)?)?;
        let mut bytes = self
            .entity_model()
            .get(descriptor_type, index)
            .filter(|_| in_configuration(descriptor_type, configuration))?
            .to_vec();
        for ((kind, number, name_index), name) in &self.entity.names {
            if (*kind, *number) == (descriptor_type.0, index)
                && let Some(offset) = name_offset(descriptor_type, *name_index)
            {
                bytes[offset..offset + NAME_LENGTH].copy_from_slice(name);
            }
        }
        let mut response = payload.get(..4)?.to_vec();
        response.extend_from_slice(&bytes);
        Some((AemStatus::SUCCESS, response))
    }

    /// GET_NAME and SET_NAME of any name in its descriptors.
    fn name_response(&mut self, sets: bool, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        let name_index = get_u16(payload, 4)?;
        let configuration = get_u16(payload, 6)?;
        let model = self.entity_model();
        let bytes = model
            .get(descriptor_type, index)
            .filter(|_| in_configuration(descriptor_type, configuration))?;
        let Some(offset) = name_offset(descriptor_type, name_index) else {
            return Some((AemStatus::BAD_ARGUMENTS, payload.to_vec()));
        };
        let key = (descriptor_type.0, index, name_index);
        let mut status = AemStatus::SUCCESS;
        if sets {
            match payload
                .get(8..8 + NAME_LENGTH)
                .and_then(|name| name.try_into().ok())
            {
                Some(name) => {
                    self.entity.names.insert(key, name);
                }
                None => status = AemStatus::BAD_ARGUMENTS,
            }
        }
        let name = match self.entity.names.get(&key) {
            Some(name) => &name[..],
            None => bytes.get(offset..offset + NAME_LENGTH)?,
        };
        let mut response = payload.get(..8)?.to_vec();
        response.extend_from_slice(name);
        Some((status, response))
    }

    /// GET_CONFIGURATION and SET_CONFIGURATION: it has one configuration,
    /// and refuses to set it while a stream is in use.
    fn configuration_response(&self, sets: bool, payload: &[u8]) -> (AemStatus, Vec<u8>) {
        let status = if !sets {
            AemStatus::SUCCESS
        } else {
            match get_u16(payload, 2) {
                None => AemStatus::BAD_ARGUMENTS,
                Some(0) if self.streams_in_use() => AemStatus::STREAM_IS_RUNNING,
                Some(0) => AemStatus::SUCCESS,
                Some(_) => AemStatus::NO_SUCH_DESCRIPTOR,
            }
        };
        (status, vec![0; 4])
    }

    /// Whether a stream input is bound, or a stream output is streaming.
    fn streams_in_use(&self) -> bool {
        self.srp.inputs.iter().any(|input| input.binding.is_some())
            || self
                .entity_model()
                .of_type(DescriptorType::STREAM_OUTPUT)
                .any(|(index, _)| self.output_streams(index))
    }

    /// Whether stream output `index` is streaming, a static one always.
    fn output_streams(&self, index: u16) -> bool {
        self.stream_output_running(index)
            || self
                .static_stream(DescriptorType::STREAM_OUTPUT, index)
                .is_some()
    }

    /// GET_CLOCK_SOURCE and SET_CLOCK_SOURCE of its CLOCK_DOMAIN.
    fn clock_source_response(
        &mut self,
        sets: bool,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        if target(payload)? != (DescriptorType::CLOCK_DOMAIN, 0) {
            return None;
        }
        let mut status = AemStatus::SUCCESS;
        if sets {
            let model = self.entity_model();
            match get_u16(payload, 4) {
                Some(source) if model.get(DescriptorType::CLOCK_SOURCE, source).is_some() => {
                    self.entity.clock_source = source;
                }
                _ => status = AemStatus::BAD_ARGUMENTS,
            }
        }
        let mut response = payload.get(..4)?.to_vec();
        response.extend_from_slice(&self.entity.clock_source.to_be_bytes());
        response.extend_from_slice(&[0, 0]);
        Some((status, response))
    }

    /// START_STREAMING and STOP_STREAMING: of a bound stream input. A
    /// stream output starts and stops with its reservation.
    fn streaming_response(&mut self, starts: bool, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        self.entity_model().get(descriptor_type, index)?;
        let status = match descriptor_type {
            DescriptorType::STREAM_INPUT => {
                if let Some(input) = self.srp.inputs.get_mut(usize::from(index))
                    && input.binding.is_some()
                {
                    input.stopped = !starts;
                    input.locked &= starts;
                }
                AemStatus::SUCCESS
            }
            DescriptorType::STREAM_OUTPUT => AemStatus::NOT_SUPPORTED,
            _ => AemStatus::BAD_ARGUMENTS,
        };
        Some((status, payload.to_vec()))
    }

    /// GET_MAX_TRANSIT_TIME and SET_MAX_TRANSIT_TIME of a stream output,
    /// 0 setting the default again.
    fn transit_time_response(
        &mut self,
        sets: bool,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload)?;
        if descriptor_type != DescriptorType::STREAM_OUTPUT {
            return None;
        }
        self.entity_model().get(descriptor_type, index)?;
        let mut status = AemStatus::SUCCESS;
        if sets {
            match get_u64(payload, 4) {
                Some(_) if self.output_streams(index) => status = AemStatus::STREAM_IS_RUNNING,
                Some(0) => {
                    self.entity.transit_times.remove(&index);
                }
                Some(time) if time <= DEFAULT_TRANSIT_TIME => {
                    self.entity.transit_times.insert(index, time);
                }
                _ => status = AemStatus::BAD_ARGUMENTS,
            }
        }
        let mut response = payload.get(..4)?.to_vec();
        response.extend_from_slice(&self.entity.transit_time(index).to_be_bytes());
        Some((status, response))
    }

    /// GET_AS_PATH's response for one of its AVB interfaces.
    fn as_path(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let index = get_u16(payload, 0)?;
        self.entity_model()
            .get(DescriptorType::AVB_INTERFACE, index)?;
        Some((AemStatus::SUCCESS, self.as_path_payload(index)))
    }

    fn as_path_payload(&self, index: u16) -> Vec<u8> {
        let path = self.time_path();
        let mut response = index.to_be_bytes().to_vec();
        response.extend_from_slice(&u16::try_from(path.len()).unwrap_or(u16::MAX).to_be_bytes());
        for clock in path {
            response.extend_from_slice(&clock.to_be_bytes());
        }
        response
    }

    /// ENTITY_AVAILABLE's response: whether it is locked, and by whom.
    fn availability(&self, now: Nanos) -> Vec<u8> {
        let mut response = vec![0; 20];
        if let Some(holder) = self.entity.holder(now) {
            put_u32(&mut response, 0, ENTITY_LOCKED_FLAG);
            put_u64(&mut response, 12, holder.0);
        }
        response
    }

    /// GET_DYNAMIC_INFO: each command in it answered as if it came alone,
    /// as many as fit.
    fn dynamic_info(&mut self, now: Nanos, sender: Sender, payload: &[u8]) -> (AemStatus, Vec<u8>) {
        let mut commands = Vec::new();
        let mut rest = payload;
        while !rest.is_empty() {
            let command = get_u16(rest, 0).and_then(|length| {
                let end = INFO_HEADER + usize::from(length);
                let command_type = AemCommandType(get_u16(rest, 6)? & 0x7fff);
                Some((command_type, rest.get(INFO_HEADER..end)?, end))
            });
            match command {
                Some((command_type, data, end)) if DYNAMIC_COMMANDS.contains(&command_type) => {
                    commands.push((command_type, data));
                    rest = &rest[end..];
                }
                _ => return (AemStatus::BAD_ARGUMENTS, payload.to_vec()),
            }
        }
        let mut response = Vec::new();
        for (command_type, data) in commands {
            let (status, answer) = self.aem_response(now, sender, command_type, data);
            if response.len() + INFO_HEADER + answer.len() > MOST_DYNAMIC_INFO {
                continue;
            }
            let status = if status == AemStatus::NOT_IMPLEMENTED {
                AemStatus::NOT_SUPPORTED
            } else {
                status
            };
            let length = u16::try_from(answer.len()).unwrap_or(u16::MAX);
            response.extend_from_slice(&length.to_be_bytes());
            response.extend_from_slice(&[0, 0, status.0 << 3, 0]);
            response.extend_from_slice(&command_type.0.to_be_bytes());
            response.extend_from_slice(&answer);
        }
        (AemStatus::SUCCESS, response)
    }

    /// The answer to a command that every entity takes, or `None` for any
    /// other command.
    pub(crate) fn entity_aem_response(
        &mut self,
        now: Nanos,
        sender: Sender,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let answer = match command_type {
            AemCommandType::ACQUIRE_ENTITY => Some((AemStatus::NOT_SUPPORTED, payload.to_vec())),
            AemCommandType::LOCK_ENTITY => {
                Some(self.entity.lock_entity(now, sender.controller, payload))
            }
            AemCommandType::ENTITY_AVAILABLE => Some((AemStatus::SUCCESS, self.availability(now))),
            AemCommandType::READ_DESCRIPTOR => self.read_descriptor(payload),
            AemCommandType::GET_CONFIGURATION | AemCommandType::SET_CONFIGURATION => {
                let sets = command_type == AemCommandType::SET_CONFIGURATION;
                Some(self.configuration_response(sets, payload))
            }
            AemCommandType::GET_NAME | AemCommandType::SET_NAME => {
                self.name_response(command_type == AemCommandType::SET_NAME, payload)
            }
            AemCommandType::GET_CLOCK_SOURCE | AemCommandType::SET_CLOCK_SOURCE => self
                .clock_source_response(command_type == AemCommandType::SET_CLOCK_SOURCE, payload),
            AemCommandType::START_STREAMING | AemCommandType::STOP_STREAMING => {
                self.streaming_response(command_type == AemCommandType::START_STREAMING, payload)
            }
            AemCommandType::GET_MAX_TRANSIT_TIME | AemCommandType::SET_MAX_TRANSIT_TIME => self
                .transit_time_response(
                    command_type == AemCommandType::SET_MAX_TRANSIT_TIME,
                    payload,
                ),
            AemCommandType::GET_AS_PATH => self.as_path(payload),
            AemCommandType::GET_DYNAMIC_INFO => Some(self.dynamic_info(now, sender, payload)),
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                Some((self.entity.register(now, sender, payload), payload.to_vec()))
            }
            AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                self.entity
                    .registrations
                    .retain(|registration| registration.controller != sender.controller);
                Some((AemStatus::SUCCESS, payload.to_vec()))
            }
            _ => return None,
        };
        Some(answer.unwrap_or((AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec())))
    }

    /// The state that `command_type` with `payload` changes, as the
    /// command that reads it answers.
    fn state_before(
        &mut self,
        now: Nanos,
        sender: Sender,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Vec<u8> {
        if SET_COMMANDS.contains(&command_type) {
            let reads = AemCommandType(command_type.0 + 1);
            return self.aem_response(now, sender, reads, payload).1;
        }
        payload.to_vec()
    }

    /// What START_STREAMING, STOP_STREAMING and LOCK_ENTITY change, which
    /// no GET command reads.
    fn unread_state(&self, now: Nanos) -> (Option<EntityId>, Vec<bool>) {
        let stopped = self.srp.inputs.iter().map(|input| input.stopped).collect();
        (self.entity.holder(now), stopped)
    }

    /// Carries out an AEM command: refuses one that changes state while
    /// another controller holds the lock. Gives its answer, and whether it
    /// changed state that the other controllers are to hear of.
    pub(crate) fn carry_out(
        &mut self,
        now: Nanos,
        sender: Sender,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>, bool) {
        let changes = SET_COMMANDS.contains(&command_type)
            || ACTION_COMMANDS.contains(&command_type)
            || command_type == AemCommandType::LOCK_ENTITY;
        if !changes {
            let (status, answer) = self.aem_response(now, sender, command_type, payload);
            return (status, answer, false);
        }
        let before = self.state_before(now, sender, command_type, payload);
        let refused = command_type != AemCommandType::LOCK_ENTITY
            && self.entity.locked_against(now, sender.controller);
        if refused {
            return (AemStatus::ENTITY_LOCKED, before, false);
        }
        self.entity.acts_for(sender.controller);
        let unread = self.unread_state(now);
        let (status, answer) = self.aem_response(now, sender, command_type, payload);
        let changed = self.state_before(now, sender, command_type, payload) != before
            || self.unread_state(now) != unread;
        (status, answer, changed && status == AemStatus::SUCCESS)
    }

    /// The header of one notification to each registered controller but
    /// `except`, with that controller's next sequence ID, and the address
    /// it goes to.
    pub(crate) fn notification_headers(
        &mut self,
        message_type: AecpMessageType,
        except: Option<EntityId>,
    ) -> Vec<(MacAddress, AecpHeader)> {
        if self.robotics_mutes_notifications() {
            return Vec::new();
        }
        let target_entity_id = self.entity_id();
        self.entity
            .registrations
            .iter_mut()
            .filter(|registration| Some(registration.controller) != except)
            .map(|registration| {
                let header = AecpHeader {
                    message_type,
                    status: AemStatus::SUCCESS.0,
                    target_entity_id,
                    controller_entity_id: registration.controller,
                    sequence_id: registration.sequence,
                };
                registration.sequence = registration.sequence.wrapping_add(1);
                (registration.mac, header)
            })
            .collect()
    }

    /// Tells each registered controller but `except` of a change: the
    /// unsolicited response of `command_type` with `payload`.
    pub(crate) fn notify(
        &mut self,
        command_type: AemCommandType,
        payload: &[u8],
        except: Option<EntityId>,
        out: &mut Vec<Emission>,
    ) {
        for (mac, header) in self.notification_headers(AecpMessageType::AEM_RESPONSE, except) {
            self.emit_aem(mac, header, (command_type, payload), true, out);
        }
    }

    /// Sends one AEM message of the entity's own.
    fn emit_aem(
        &self,
        destination: MacAddress,
        header: AecpHeader,
        (command_type, payload): (AemCommandType, &[u8]),
        unsolicited: bool,
        out: &mut Vec<Emission>,
    ) {
        let message = AemPdu {
            header,
            unsolicited,
            controller_request: false,
            command_type,
            payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
        if let Ok(length) = message.encode(&mut bytes) {
            bytes.truncate(length);
            self.emit(destination, ETHERTYPE, bytes, NOTIFY_DELAY, None, out);
        }
    }

    /// When the lock ends, or a registered controller is to be asked or
    /// dropped.
    pub(crate) fn entity_poll_timeout(&self) -> Option<Nanos> {
        let registrations = self.entity.registrations.iter().map(Registration::due);
        earliest(
            self.entity.lock.map(|(_, until)| until),
            registrations.min(),
        )
    }

    /// Ends a lock whose time is up, asks the controllers that have been
    /// silent whether they are there, and drops those that did not answer.
    pub(crate) fn handle_entity_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self.entity.lock.is_some_and(|(_, until)| until <= now) {
            self.entity.lock = None;
            let mut payload = vec![0; 16];
            put_u32(&mut payload, 0, UNLOCK);
            self.notify(AemCommandType::LOCK_ENTITY, &payload, None, out);
        }
        let own = self.entity_id();
        let mut registrations = std::mem::take(&mut self.entity.registrations);
        registrations.retain_mut(|registration| {
            if registration.expires.is_some_and(|expires| expires <= now) {
                let header = AecpHeader {
                    message_type: AecpMessageType::AEM_RESPONSE,
                    status: AemStatus::SUCCESS.0,
                    target_entity_id: own,
                    controller_entity_id: registration.controller,
                    sequence_id: registration.sequence,
                };
                let command = AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION;
                self.emit_aem(registration.mac, header, (command, &[]), true, out);
                return false;
            }
            if registration.due() > now {
                return true;
            }
            if registration.asked >= MOST_ASKED {
                return false;
            }
            if registration.asked == 0 {
                self.entity.command_sequence = self.entity.command_sequence.wrapping_add(1);
            }
            registration.asked += 1;
            registration.answer_by = now + ANSWER_WAIT;
            let header = AecpHeader {
                message_type: AecpMessageType::AEM_COMMAND,
                status: AemStatus::SUCCESS.0,
                target_entity_id: registration.controller,
                controller_entity_id: own,
                sequence_id: self.entity.command_sequence,
            };
            let command = AemCommandType::CONTROLLER_AVAILABLE;
            self.emit_aem(registration.mac, header, (command, &[]), false, out);
            true
        });
        self.entity.registrations = registrations;
    }

    /// Counts what has changed since the last event, and tells the
    /// registered controllers of changes that no command reports: a stream
    /// bound, started or registered, another grandmaster, and asCapable.
    pub(crate) fn follow_entity_state(&mut self, out: &mut Vec<Emission>) {
        self.count_entity_events();
        let actor = self.entity.actor.take();
        if self.entity.registrations.is_empty() {
            self.entity.reported = None;
            return;
        }
        let reports = self.reports();
        let Some(before) = self.entity.reported.replace(reports.clone()) else {
            return;
        };
        for ((command_type, payload, part), (.., part_before)) in reports.iter().zip(&before) {
            if part != part_before {
                self.notify(*command_type, payload, actor, out);
            }
        }
    }

    /// The state it reports of its own accord.
    fn reports(&self) -> Vec<Report> {
        let mut reports = Vec::new();
        let outputs = (0..self.srp.outputs.len()).map(|slot| (DescriptorType::STREAM_OUTPUT, slot));
        let inputs = (0..self.srp.inputs.len()).map(|slot| (DescriptorType::STREAM_INPUT, slot));
        for (descriptor_type, slot) in outputs.chain(inputs) {
            let index = u16::try_from(slot).unwrap_or(u16::MAX);
            let Some(info) = self.stream_info(descriptor_type, index) else {
                continue;
            };
            let mut part = info.clone();
            // SET_STREAM_FORMAT and STOP_STREAMING have notifications of their own.
            part[8..16].fill(0);
            let flags = get_u32(&part, 4).unwrap_or(0) & !StreamInfoFlags::STREAMING_WAIT.0;
            put_u32(&mut part, 4, flags);
            reports.push((AemCommandType::GET_STREAM_INFO, info, part));
        }
        let info = self.avb_info();
        let mut part = info[4..12].to_vec();
        part.push(info[17] & AvbInfoFlags::AS_CAPABLE.0);
        reports.push((AemCommandType::GET_AVB_INFO, info, part));
        let path = self.as_path_payload(0);
        reports.push((AemCommandType::GET_AS_PATH, path.clone(), path));
        reports
    }

    fn count_entity_events(&mut self) {
        let source = self.entity.clock_source;
        let clock_locked = source == 0
            || self
                .clock_input(source)
                .and_then(|index| self.srp.inputs.get(usize::from(index)))
                .is_some_and(|input| input.locked);
        let seen = Seen {
            link_up: self.srp_link_up(),
            grandmaster: self.grandmaster(),
            clock_locked,
            streaming: self
                .srp
                .outputs
                .iter()
                .filter(|output| output.streaming)
                .map(|output| output.index)
                .collect(),
        };
        let before = std::mem::replace(&mut self.entity.seen, seen);
        let EntityState { counters, seen, .. } = &mut self.entity;
        let count = |counter: &mut u32| *counter = counter.wrapping_add(1);
        if seen.link_up != before.link_up {
            count(if seen.link_up {
                &mut counters.link_up
            } else {
                &mut counters.link_down
            });
        }
        if before.grandmaster.is_some() && seen.grandmaster != before.grandmaster {
            count(&mut counters.grandmaster_changes);
        }
        if seen.clock_locked != before.clock_locked {
            count(if seen.clock_locked {
                &mut counters.clock_locked
            } else {
                &mut counters.clock_unlocked
            });
        }
        for index in seen.streaming.difference(&before.streaming) {
            count(&mut counters.outputs.entry(*index).or_default().0);
        }
        for index in before.streaming.difference(&seen.streaming) {
            count(&mut counters.outputs.entry(*index).or_default().1);
        }
    }

    /// The stream input that CLOCK_SOURCE `source` takes its clock from.
    fn clock_input(&self, source: u16) -> Option<u16> {
        let model = self.entity_model();
        let bytes = model.get(DescriptorType::CLOCK_SOURCE, source)?;
        (get_u16(bytes, 82)? == DescriptorType::STREAM_INPUT.0).then(|| get_u16(bytes, 84))?
    }
}

/// An AVB_INTERFACE descriptor of a port with these addresses.
pub(crate) fn interface_descriptor(
    index: u16,
    name: &str,
    mac: [u8; 6],
    clock_identity: u64,
    port_number: u16,
) -> Vec<u8> {
    let mut bytes = descriptor(98, DescriptorType::AVB_INTERFACE, index, name);
    bytes[70..76].copy_from_slice(&mac);
    let flags = InterfaceFlags::GPTP_GRANDMASTER_SUPPORTED
        | InterfaceFlags::GPTP_SUPPORTED
        | InterfaceFlags::SRP_SUPPORTED;
    put_u16(&mut bytes, 76, flags.0);
    put_u64(&mut bytes, 78, clock_identity);
    bytes[86] = 248;
    bytes[87] = 248;
    put_u16(&mut bytes, 88, 0x436a);
    bytes[90] = 0xfe;
    bytes[91] = 248;
    bytes[93] = (-3i8) as u8;
    put_u16(&mut bytes, 96, port_number);
    bytes
}

/// Whether a descriptor of this type is there in `configuration`: ENTITY
/// and CONFIGURATION belong to none, and the others to its only one.
fn in_configuration(descriptor_type: DescriptorType, configuration: u16) -> bool {
    configuration == 0
        || descriptor_type == DescriptorType::ENTITY
        || descriptor_type == DescriptorType::CONFIGURATION
}

/// Where name `name_index` lies in a descriptor of this type, if it has
/// such a name.
fn name_offset(descriptor_type: DescriptorType, name_index: u16) -> Option<usize> {
    match (descriptor_type, name_index) {
        (DescriptorType::ENTITY, 0) => Some(ENTITY_NAME_AT),
        (DescriptorType::ENTITY, 1) => Some(GROUP_NAME_AT),
        (_, 0) if descriptor_type.has_object_name() => Some(OBJECT_NAME_AT),
        _ => None,
    }
}

#[cfg(test)]
#[path = "entity_tests.rs"]
mod tests;
