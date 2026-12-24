//! The entity's commands and descriptors, with frames sent straight to
//! the simulated device.

use ::atdecc::acmp::{AcmpMessageType, AcmpStatus, Acmpdu};
use ::atdecc::{AdpMessageType, VendorUniquePdu};
use tslan_cert_engine::sim::SimDevice;
use tslan_cert_engine::srp::{ACMP_DESTINATION, ETHERTYPE_AVTP};
use tslan_cert_engine::{Frame, OperatorTask};

use super::*;
use crate::calling::CallFault;
use crate::robotics::RoboticsFault;
use crate::{Fault, sample_pics, stream_endpoint, subtype};

const FIRST: EntityId = EntityId(0x0000_0000_0000_00a1);
const SECOND_ONE: EntityId = EntityId(0x0000_0000_0000_00a2);
const THIRD: EntityId = EntityId(0x0000_0000_0000_00a3);
const DUT: EntityId = EntityId(0x0200_5eff_fe10_0001);

/// The address of a controller of these tests.
fn mac_of(controller: EntityId) -> MacAddress {
    MacAddress([0x02, 0, 0, 0, 1, controller.0 as u8])
}

/// A simulated device, and the time.
struct Bench {
    device: Box<dyn SimDevice>,
    now: Nanos,
}

/// An AEM message that the DUT sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    destination: MacAddress,
    header: AecpHeader,
    command_type: AemCommandType,
    unsolicited: bool,
    payload: Vec<u8>,
}

fn sent(out: &[Emission]) -> Vec<Sent> {
    out.iter()
        .filter(|emission| emission.frame.payload.first() == Some(&subtype::AECP))
        .filter_map(|emission| {
            let pdu = AemPdu::decode(&emission.frame.payload).ok()?;
            let vendor = pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE;
            (!vendor).then(|| Sent {
                destination: emission.frame.destination,
                header: pdu.header,
                command_type: pdu.command_type,
                unsolicited: pdu.unsolicited,
                payload: pdu.payload.to_vec(),
            })
        })
        .collect()
}

impl Bench {
    fn new(pics: &Pics, fault: Option<Fault>) -> Self {
        let mut bench = Self {
            device: crate::device(pics, fault, false),
            now: 0,
        };
        bench.device.set_link(0, 0, true);
        bench.run_until(SECOND);
        bench
    }

    /// Runs the device's timers up to `end`, and gives what it sent.
    fn run_until(&mut self, end: Nanos) -> Vec<Emission> {
        let mut out = Vec::new();
        while let Some(due) = self.device.poll_timeout().filter(|due| *due <= end) {
            self.now = self.now.max(due) + 1;
            self.device.handle_timeout(self.now, &mut out);
        }
        self.now = self.now.max(end);
        out
    }

    fn deliver(&mut self, source: MacAddress, payload: Vec<u8>) -> Vec<Emission> {
        let mut out = Vec::new();
        let frame = Frame {
            destination: self.device.mac(0),
            source,
            ethertype: ETHERTYPE,
            payload,
        };
        self.now += MILLISECOND;
        self.device.handle_frame(self.now, 0, &frame, &mut out);
        out
    }

    /// Sends an AEM message as `controller`, and gives every AEM message
    /// the DUT sent for it.
    fn send(
        &mut self,
        controller: EntityId,
        message_type: AecpMessageType,
        (command_type, payload): (AemCommandType, &[u8]),
    ) -> Vec<Sent> {
        let (target_entity_id, controller_entity_id) =
            if message_type == AecpMessageType::AEM_RESPONSE {
                (controller, DUT)
            } else {
                (DUT, controller)
            };
        let message = AemPdu {
            header: AecpHeader {
                message_type,
                status: 0,
                target_entity_id,
                controller_entity_id,
                sequence_id: 7,
            },
            unsolicited: false,
            controller_request: false,
            command_type,
            payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
        let length = message.encode(&mut bytes).expect("an AEM message");
        bytes.truncate(length);
        sent(&self.deliver(mac_of(controller), bytes))
    }

    /// Sends a command, and gives the response and the notifications.
    fn command_with_notices(
        &mut self,
        controller: EntityId,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>, Vec<Sent>) {
        let mut messages = self.send(
            controller,
            AecpMessageType::AEM_COMMAND,
            (command_type, payload),
        );
        let at = messages
            .iter()
            .position(|message| !message.unsolicited)
            .expect("a response");
        let response = messages.remove(at);
        assert_eq!(response.command_type, command_type);
        assert_eq!(response.header.controller_entity_id, controller);
        (
            AemStatus(response.header.status),
            response.payload,
            messages,
        )
    }

    fn command(
        &mut self,
        controller: EntityId,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let (status, payload, _) = self.command_with_notices(controller, command_type, payload);
        (status, payload)
    }

    fn read(&mut self, descriptor_type: DescriptorType, index: u16) -> Option<Vec<u8>> {
        let mut payload = vec![0; 4];
        payload.extend_from_slice(&address(descriptor_type, index));
        let (status, answer) = self.command(FIRST, AemCommandType::READ_DESCRIPTOR, &payload);
        (status == AemStatus::SUCCESS).then(|| answer[4..].to_vec())
    }

    fn register(&mut self, controller: EntityId) -> AemStatus {
        self.command(
            controller,
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION,
            &[0; 4],
        )
        .0
    }

    fn set_entity_name(&mut self, controller: EntityId, name: &str) -> (AemStatus, Vec<Sent>) {
        let payload = name_payload((DescriptorType::ENTITY, 0), 0, name);
        let (status, _, notices) =
            self.command_with_notices(controller, AemCommandType::SET_NAME, &payload);
        (status, notices)
    }

    fn lock(&mut self, controller: EntityId, flags: u32) -> (AemStatus, u64) {
        let mut payload = vec![0; 16];
        put_u32(&mut payload, 0, flags);
        let (status, answer) = self.command(controller, AemCommandType::LOCK_ENTITY, &payload);
        (status, get_u64(&answer, 4).expect("a locked_id"))
    }

    /// Sends an ACMP command to the DUT's stream input 0.
    fn acmp(&mut self, controller: EntityId, message_type: AcmpMessageType) -> Vec<Emission> {
        let command = Acmpdu::command(
            message_type,
            controller,
            (EntityId(0x0200_00ff_fe00_0099), 0),
            (DUT, 0),
            3,
        );
        let mut bytes = vec![0; command.encoded_len()];
        let length = command.encode(&mut bytes).expect("an ACMP command");
        bytes.truncate(length);
        let frame = Frame {
            destination: ACMP_DESTINATION,
            source: mac_of(controller),
            ethertype: ETHERTYPE_AVTP,
            payload: bytes,
        };
        self.now += MILLISECOND;
        let mut out = Vec::new();
        self.device.handle_frame(self.now, 0, &frame, &mut out);
        out
    }

    fn restart(&mut self) {
        let (status, _) = self.command(FIRST, AemCommandType::REBOOT, &[0; 4]);
        assert_eq!(status, AemStatus::SUCCESS);
        self.run_until(self.now + 5 * SECOND);
    }
}

/// A descriptor's type and index, as most commands start.
fn address(descriptor_type: DescriptorType, index: u16) -> Vec<u8> {
    let mut bytes = descriptor_type.0.to_be_bytes().to_vec();
    bytes.extend_from_slice(&index.to_be_bytes());
    bytes
}

fn name_payload(
    (descriptor_type, index): (DescriptorType, u16),
    which: u16,
    name: &str,
) -> Vec<u8> {
    let mut payload = address(descriptor_type, index);
    payload.extend_from_slice(&which.to_be_bytes());
    payload.resize(8 + NAME_LENGTH, 0);
    put_name(&mut payload, 8, name);
    payload
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .to_owned()
}

/// Every kind of simulated DUT with an entity of its own, with the faults
/// that are tried on it, but for those that break the entity model itself.
fn every_entity() -> Vec<(Pics, Option<Fault>)> {
    let samples = sample_pics().into_iter().map(|pics| (pics, None));
    let faulty = Fault::all()
        .into_iter()
        .filter(|fault| !["CORE-45", "CORE-46"].contains(&fault.requirement()))
        .map(|fault| (fault.pics(), Some(fault)));
    samples
        .chain(faulty)
        .filter(|(pics, _)| !pics.has_role(Role::Bridge))
        .collect()
}

/// The descriptor counts of a CONFIGURATION.
fn counts(configuration: &[u8]) -> Vec<(DescriptorType, u16)> {
    let count = usize::from(get_u16(configuration, 70).expect("a count"));
    (0..count)
        .map(|slot| {
            (
                DescriptorType(get_u16(configuration, 74 + 4 * slot).expect("a type")),
                get_u16(configuration, 76 + 4 * slot).expect("a count"),
            )
        })
        .collect()
}

#[test]
fn every_entity_model_meets_the_core_profile() {
    for (pics, fault) in every_entity() {
        let case = format!("{} {:?} {fault:?}", pics.device.name, pics.roles);
        let mut bench = Bench::new(&pics, fault);
        let entity = bench.read(DescriptorType::ENTITY, 0).expect("an ENTITY");
        assert_eq!(bench.read(DescriptorType::ENTITY, 1), None, "{case}");
        let configuration = bench
            .read(DescriptorType::CONFIGURATION, 0)
            .expect("a CONFIGURATION");
        let counted = counts(&configuration);
        for (descriptor_type, count) in &counted {
            for index in 0..*count {
                assert!(
                    bench.read(*descriptor_type, index).is_some(),
                    "{case}: {descriptor_type:?} {index} of {count} does not read"
                );
            }
            assert_eq!(
                bench.read(*descriptor_type, *count),
                None,
                "{case}: {descriptor_type:?} {count} is not counted"
            );
        }
        for kind in 0..0x30 {
            let descriptor_type = DescriptorType(kind);
            let known = kind < 2 || counted.iter().any(|(counted, _)| counted.0 == kind);
            assert_eq!(
                bench.read(descriptor_type, 0).is_some(),
                known,
                "{case}: {descriptor_type:?}"
            );
        }
        let count_of = |wanted: DescriptorType| {
            counted
                .iter()
                .find(|(descriptor_type, _)| *descriptor_type == wanted)
                .map_or(0, |(_, count)| *count)
        };
        let inputs = count_of(DescriptorType::STREAM_INPUT);
        let outputs = count_of(DescriptorType::STREAM_OUTPUT);
        assert_eq!(get_u16(&entity, 24), Some(outputs), "{case}");
        assert_eq!(get_u16(&entity, 28), Some(inputs), "{case}");
        if pics.is_endpoint() {
            assert!(inputs + outputs > 0, "{case}: no stream");
        }
        if pics.has_role(Role::Talker) {
            assert!(outputs > 0, "{case}: a talker with no output");
        }
        for index in 0..inputs {
            let stream = bench
                .read(DescriptorType::STREAM_INPUT, index)
                .expect("an input");
            assert!(
                get_u32(&stream, BUFFER_LENGTH_AT) >= Some(2_126_000),
                "{case}"
            );
        }
        let domain = bench
            .read(DescriptorType::CLOCK_DOMAIN, 0)
            .expect("a CLOCK_DOMAIN");
        let sources = count_of(DescriptorType::CLOCK_SOURCE);
        assert_eq!(get_u16(&domain, 74), Some(sources), "{case}");
        for source in 0..sources {
            let bytes = bench
                .read(DescriptorType::CLOCK_SOURCE, source)
                .expect("a CLOCK_SOURCE");
            let source_type = ClockSourceType(get_u16(&bytes, 72).expect("a type"));
            assert_eq!(
                source_type == ClockSourceType::INTERNAL,
                source == 0,
                "{case}"
            );
        }

        let discover = Adpdu {
            message_type: AdpMessageType::ENTITY_DISCOVER,
            ..Adpdu::default()
        };
        let out = bench.deliver(
            mac_of(FIRST),
            discover.to_bytes().expect("an ADPDU").to_vec(),
        );
        let available = out
            .iter()
            .find_map(|emission| Adpdu::decode(&emission.frame.payload).ok())
            .expect("ENTITY_AVAILABLE");
        assert_eq!(
            Some(available.entity_model_id.0),
            get_u64(&entity, 12),
            "{case}"
        );
        let capabilities = EntityCapabilities(get_u32(&entity, 20).expect("capabilities"));
        if fault == Some(Fault::Calling(CallFault::NoVendorUniqueCapability)) {
            assert!(capabilities.contains(EntityCapabilities::VENDOR_UNIQUE_SUPPORTED));
            assert!(
                !available
                    .entity_capabilities
                    .contains(EntityCapabilities::VENDOR_UNIQUE_SUPPORTED)
            );
        } else {
            assert_eq!(available.entity_capabilities, capabilities, "{case}");
        }
        for (class, flag) in [
            (SrClass::A, EntityCapabilities::CLASS_A_SUPPORTED),
            (SrClass::B, EntityCapabilities::CLASS_B_SUPPORTED),
        ] {
            assert_eq!(
                capabilities.contains(flag),
                pics.sr_classes.contains(&class),
                "{case}"
            );
        }
    }
}

#[test]
fn every_entity_answers_the_commands_of_the_core_profile() {
    for pics in sample_pics() {
        if pics.has_role(Role::Bridge) {
            continue;
        }
        let case = format!("{} {:?}", pics.device.name, pics.roles);
        let mut bench = Bench::new(&pics, None);
        let configuration = bench
            .read(DescriptorType::CONFIGURATION, 0)
            .expect("a CONFIGURATION");
        let mut commands = vec![
            (AemCommandType::ENTITY_AVAILABLE, Vec::new()),
            (AemCommandType::GET_CONFIGURATION, Vec::new()),
            (AemCommandType::GET_DYNAMIC_INFO, Vec::new()),
        ];
        for (descriptor_type, count) in counts(&configuration) {
            for index in 0..count {
                let target = address(descriptor_type, index);
                if descriptor_type.has_object_name() {
                    let mut payload = target.clone();
                    payload.extend_from_slice(&[0; 4]);
                    commands.push((AemCommandType::GET_NAME, payload));
                }
                let stream = descriptor_type == DescriptorType::STREAM_INPUT
                    || descriptor_type == DescriptorType::STREAM_OUTPUT;
                if stream {
                    commands.push((AemCommandType::GET_STREAM_INFO, target.clone()));
                }
                if descriptor_type == DescriptorType::STREAM_OUTPUT {
                    commands.push((AemCommandType::GET_MAX_TRANSIT_TIME, target.clone()));
                }
                if descriptor_type == DescriptorType::STREAM_INPUT {
                    commands.push((AemCommandType::START_STREAMING, target.clone()));
                    commands.push((AemCommandType::STOP_STREAMING, target.clone()));
                }
                if descriptor_type == DescriptorType::AVB_INTERFACE {
                    commands.push((AemCommandType::GET_AVB_INFO, target.clone()));
                    let mut payload = index.to_be_bytes().to_vec();
                    payload.extend_from_slice(&[0, 0]);
                    commands.push((AemCommandType::GET_AS_PATH, payload));
                }
                if descriptor_type == DescriptorType::CLOCK_DOMAIN {
                    commands.push((AemCommandType::GET_CLOCK_SOURCE, target.clone()));
                }
                if stream
                    || descriptor_type == DescriptorType::AVB_INTERFACE
                    || descriptor_type == DescriptorType::CLOCK_DOMAIN
                {
                    commands.push((AemCommandType::GET_COUNTERS, target));
                }
            }
        }
        for (command_type, payload) in commands {
            let (status, _) = bench.command(FIRST, command_type, &payload);
            assert_eq!(
                status,
                AemStatus::SUCCESS,
                "{case}: {command_type:?} {payload:?}"
            );
        }
    }
}

#[test]
fn names_outlast_a_restart_and_read_in_their_descriptors() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    let names = [
        ((DescriptorType::ENTITY, 0), 0, "stage left"),
        ((DescriptorType::ENTITY, 0), 1, "the hall"),
        ((DescriptorType::STREAM_OUTPUT, 1), 0, "keys"),
    ];
    for (target, which, name) in names {
        let payload = name_payload(target, which, name);
        let (status, answer) = bench.command(FIRST, AemCommandType::SET_NAME, &payload);
        assert_eq!((status, answer), (AemStatus::SUCCESS, payload));
    }
    bench.restart();
    for (target, which, name) in names {
        let payload = &name_payload(target, which, "")[..8];
        let (status, answer) = bench.command(FIRST, AemCommandType::GET_NAME, payload);
        assert_eq!(status, AemStatus::SUCCESS);
        assert_eq!(text(&answer[8..]), name);
    }
    let entity = bench.read(DescriptorType::ENTITY, 0).expect("an ENTITY");
    assert_eq!(text(&entity[ENTITY_NAME_AT..][..NAME_LENGTH]), "stage left");
    assert_eq!(text(&entity[GROUP_NAME_AT..][..NAME_LENGTH]), "the hall");
    let output = bench
        .read(DescriptorType::STREAM_OUTPUT, 1)
        .expect("an output");
    assert_eq!(text(&output[OBJECT_NAME_AT..][..NAME_LENGTH]), "keys");

    let no_such_name = name_payload((DescriptorType::ENTITY, 0), 2, "x");
    let (status, _) = bench.command(FIRST, AemCommandType::SET_NAME, &no_such_name);
    assert_eq!(status, AemStatus::BAD_ARGUMENTS);
    let no_such_stream = name_payload((DescriptorType::STREAM_OUTPUT, 9), 0, "x");
    let (status, _) = bench.command(FIRST, AemCommandType::SET_NAME, &no_such_stream);
    assert_eq!(status, AemStatus::NO_SUCH_DESCRIPTOR);
}

#[test]
fn a_lock_refuses_other_controllers_until_it_ends() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    assert_eq!(bench.lock(FIRST, 0), (AemStatus::SUCCESS, FIRST.0));
    assert_eq!(
        bench.lock(SECOND_ONE, 0),
        (AemStatus::ENTITY_LOCKED, FIRST.0)
    );
    assert_eq!(
        bench.lock(SECOND_ONE, UNLOCK),
        (AemStatus::ENTITY_LOCKED, FIRST.0)
    );
    let refused = name_payload((DescriptorType::ENTITY, 0), 0, "mine");
    let (status, answer) = bench.command(SECOND_ONE, AemCommandType::SET_NAME, &refused);
    assert_eq!(status, AemStatus::ENTITY_LOCKED);
    assert_eq!(text(&answer[8..]), "tslan faulty dut");
    for command_type in [
        AemCommandType::REBOOT,
        AemCommandType::STOP_STREAMING,
        AemCommandType::SET_CLOCK_SOURCE,
        AemCommandType::SET_CONFIGURATION,
        AemCommandType::SET_STREAM_FORMAT,
    ] {
        let (status, _) = bench.command(SECOND_ONE, command_type, &[0; 12]);
        assert_eq!(status, AemStatus::ENTITY_LOCKED, "{command_type:?}");
    }
    let out = bench.acmp(SECOND_ONE, AcmpMessageType::CONNECT_RX_COMMAND);
    let answer = out
        .iter()
        .find_map(|emission| Acmpdu::decode(&emission.frame.payload).ok())
        .expect("an ACMP response");
    assert_eq!(answer.status, AcmpStatus::CONTROLLER_NOT_AUTHORIZED);
    assert_eq!(answer.connection_count, 0);

    let (_, available) = bench.command(SECOND_ONE, AemCommandType::ENTITY_AVAILABLE, &[]);
    assert_eq!(get_u32(&available, 0), Some(ENTITY_LOCKED_FLAG));
    assert_eq!(get_u64(&available, 12), Some(FIRST.0));
    assert_eq!(
        bench.set_entity_name(FIRST, "the holder's").0,
        AemStatus::SUCCESS
    );
    assert_eq!(bench.lock(FIRST, UNLOCK), (AemStatus::SUCCESS, 0));
    assert_eq!(
        bench.set_entity_name(SECOND_ONE, "free").0,
        AemStatus::SUCCESS
    );

    assert_eq!(bench.lock(FIRST, 0).0, AemStatus::SUCCESS);
    bench.run_until(bench.now + 59 * SECOND);
    assert_eq!(bench.lock(SECOND_ONE, 0).0, AemStatus::ENTITY_LOCKED);
    bench.run_until(bench.now + 2 * SECOND);
    assert_eq!(
        bench.set_entity_name(SECOND_ONE, "time is up").0,
        AemStatus::SUCCESS
    );

    assert_eq!(bench.lock(FIRST, 0).0, AemStatus::SUCCESS);
    bench.restart();
    assert_eq!(
        bench.set_entity_name(SECOND_ONE, "restarted").0,
        AemStatus::SUCCESS
    );
}

#[test]
fn only_the_entity_locks_and_nothing_is_acquired() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    let mut payload = vec![0; 16];
    put_u16(&mut payload, 12, DescriptorType::CONFIGURATION.0);
    let (status, _) = bench.command(FIRST, AemCommandType::LOCK_ENTITY, &payload);
    assert_eq!(status, AemStatus::NOT_SUPPORTED);
    for flags in [0, 1] {
        let mut payload = vec![0; 16];
        put_u32(&mut payload, 0, flags);
        let (status, _) = bench.command(FIRST, AemCommandType::ACQUIRE_ENTITY, &payload);
        assert_eq!(status, AemStatus::NOT_SUPPORTED);
    }
}

#[test]
fn sixteen_controllers_register_until_a_restart() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    for number in 0..16 {
        assert_eq!(bench.register(EntityId(0x100 + number)), AemStatus::SUCCESS);
    }
    assert_eq!(bench.register(FIRST), AemStatus::NO_RESOURCES);
    assert_eq!(bench.register(EntityId(0x100)), AemStatus::SUCCESS);
    let (_, notices) = bench.set_entity_name(FIRST, "one");
    assert_eq!(notices.len(), 16);
    let (status, _) = bench.command(
        EntityId(0x100),
        AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION,
        &[],
    );
    assert_eq!(status, AemStatus::SUCCESS);
    assert_eq!(bench.register(FIRST), AemStatus::SUCCESS);
    bench.restart();
    let (_, notices) = bench.set_entity_name(SECOND_ONE, "two");
    assert_eq!(notices, Vec::new());
}

#[test]
fn a_change_reaches_every_controller_but_the_one_that_made_it() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    for controller in [FIRST, SECOND_ONE] {
        assert_eq!(bench.register(controller), AemStatus::SUCCESS);
    }
    bench.set_entity_name(SECOND_ONE, "zero");
    assert_eq!(bench.register(THIRD), AemStatus::SUCCESS);
    let mut sequences = Vec::new();
    for name in ["one", "two"] {
        let (_, notices) = bench.set_entity_name(THIRD, name);
        for notice in &notices {
            assert!(notice.unsolicited);
            assert_eq!(notice.command_type, AemCommandType::SET_NAME);
            assert_eq!(notice.header.message_type, AecpMessageType::AEM_RESPONSE);
            assert_eq!(notice.header.target_entity_id, DUT);
            assert_eq!(
                notice.destination,
                mac_of(notice.header.controller_entity_id)
            );
            assert_eq!(text(&notice.payload[8..]), name);
            sequences.push((
                notice.header.controller_entity_id,
                notice.header.sequence_id,
            ));
        }
    }
    assert_eq!(
        sequences,
        [(FIRST, 1), (SECOND_ONE, 0), (FIRST, 2), (SECOND_ONE, 1)]
    );
    let (_, unchanged) = bench.set_entity_name(THIRD, "two");
    assert_eq!(unchanged, Vec::new());
}

#[test]
fn a_binding_is_reported_with_get_stream_info() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    for controller in [FIRST, SECOND_ONE] {
        bench.register(controller);
    }
    bench.command(FIRST, AemCommandType::ENTITY_AVAILABLE, &[]);
    for (message_type, connected) in [
        (AcmpMessageType::CONNECT_RX_COMMAND, true),
        (AcmpMessageType::DISCONNECT_RX_COMMAND, false),
    ] {
        let notices = sent(&bench.acmp(SECOND_ONE, message_type));
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].header.controller_entity_id, FIRST);
        assert_eq!(notices[0].command_type, AemCommandType::GET_STREAM_INFO);
        assert_eq!(
            target(&notices[0].payload),
            Some((DescriptorType::STREAM_INPUT, 0))
        );
        let flags = StreamInfoFlags(get_u32(&notices[0].payload, 4).expect("flags"));
        assert_eq!(flags.contains(StreamInfoFlags::CONNECTED), connected);
    }
}

#[test]
fn a_silent_controller_is_asked_twice_and_dropped() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    bench.register(FIRST);
    bench.register(SECOND_ONE);
    let registered = bench.now;
    let early = sent(&bench.run_until(registered + 39 * SECOND));
    assert_eq!(early, Vec::new());
    let asked = sent(&bench.run_until(registered + 40 * SECOND + 100 * MILLISECOND));
    assert_eq!(asked.len(), 2);
    for (message, controller) in asked.iter().zip([FIRST, SECOND_ONE]) {
        assert_eq!(message.header.message_type, AecpMessageType::AEM_COMMAND);
        assert_eq!(message.command_type, AemCommandType::CONTROLLER_AVAILABLE);
        assert_eq!(message.header.target_entity_id, controller);
        assert_eq!(message.header.controller_entity_id, DUT);
        assert_eq!(message.destination, mac_of(controller));
        assert!(message.payload.is_empty());
    }
    let answer = (AemCommandType::CONTROLLER_AVAILABLE, &[][..]);
    let after = bench.send(FIRST, AecpMessageType::AEM_RESPONSE, answer);
    assert_eq!(after, Vec::new());
    let again = sent(&bench.run_until(registered + 45 * SECOND));
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].header.target_entity_id, SECOND_ONE);
    assert_eq!(again[0].header.sequence_id, asked[1].header.sequence_id);
    let (_, notices) = bench.set_entity_name(THIRD, "who is there");
    let told: Vec<EntityId> = notices
        .iter()
        .map(|notice| notice.header.controller_entity_id)
        .collect();
    assert_eq!(told, [FIRST]);
}

#[test]
fn a_time_limited_registration_ends() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    let (status, _) = bench.command(
        FIRST,
        AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION,
        &TIME_LIMITED.to_be_bytes(),
    );
    assert_eq!(status, AemStatus::SUCCESS);
    for _ in 0..9 {
        bench.run_until(bench.now + 30 * SECOND);
        bench.command(FIRST, AemCommandType::ENTITY_AVAILABLE, &[]);
    }
    let last = sent(&bench.run_until(bench.now + 35 * SECOND));
    assert_eq!(last.len(), 1);
    assert!(last[0].unsolicited);
    assert_eq!(
        last[0].command_type,
        AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION
    );
    let (_, notices) = bench.set_entity_name(SECOND_ONE, "gone");
    assert_eq!(notices, Vec::new());
}

#[test]
fn streams_in_use_refuse_the_configuration_and_the_transit_time() {
    let mut dut = FaultyDut::for_pics(&stream_endpoint(), None, false);
    let sender = Sender {
        controller: FIRST,
        mac: mac_of(FIRST),
    };
    let output = address(DescriptorType::STREAM_OUTPUT, 0);
    let transit = |time: u64| {
        let mut payload = output.clone();
        payload.extend_from_slice(&time.to_be_bytes());
        payload
    };
    let set = |dut: &mut FaultyDut, command_type, payload: &[u8]| {
        let (status, answer, _) = dut.carry_out(0, sender, command_type, payload);
        (status, answer)
    };
    let set_transit = AemCommandType::SET_MAX_TRANSIT_TIME;
    let set_configuration = AemCommandType::SET_CONFIGURATION;
    assert_eq!(
        set(&mut dut, set_transit, &transit(1_000_000)),
        (AemStatus::SUCCESS, transit(1_000_000))
    );
    assert_eq!(
        set(&mut dut, set_transit, &transit(9_000_000)),
        (AemStatus::BAD_ARGUMENTS, transit(1_000_000))
    );
    assert_eq!(
        set(&mut dut, set_configuration, &[0; 4]).0,
        AemStatus::SUCCESS
    );
    assert_eq!(
        set(&mut dut, set_configuration, &[0, 0, 0, 1]).0,
        AemStatus::NO_SUCH_DESCRIPTOR
    );
    assert!(dut.start_stream_output(0, 0));
    assert_eq!(
        set(&mut dut, set_transit, &transit(0)),
        (AemStatus::STREAM_IS_RUNNING, transit(1_000_000))
    );
    assert_eq!(
        set(&mut dut, set_configuration, &[0; 4]).0,
        AemStatus::STREAM_IS_RUNNING
    );
    assert!(dut.stop_stream_output(0));
    assert_eq!(
        set(&mut dut, set_transit, &transit(0)),
        (AemStatus::SUCCESS, transit(DEFAULT_TRANSIT_TIME))
    );
}

#[test]
fn a_bound_input_stops_and_starts() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    bench.register(SECOND_ONE);
    bench.acmp(FIRST, AcmpMessageType::CONNECT_RX_COMMAND);
    let (status, _) = bench.command(FIRST, AemCommandType::SET_CONFIGURATION, &[0; 4]);
    assert_eq!(status, AemStatus::STREAM_IS_RUNNING);
    let input = address(DescriptorType::STREAM_INPUT, 0);
    let waits = |bench: &mut Bench| {
        let (_, info) = bench.command(FIRST, AemCommandType::GET_STREAM_INFO, &input);
        StreamInfoFlags(get_u32(&info, 4).expect("flags")).contains(StreamInfoFlags::STREAMING_WAIT)
    };
    for (command_type, stopped) in [
        (AemCommandType::STOP_STREAMING, true),
        (AemCommandType::START_STREAMING, false),
    ] {
        let (status, _, notices) = bench.command_with_notices(FIRST, command_type, &input);
        assert_eq!(status, AemStatus::SUCCESS);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].command_type, command_type);
        assert_eq!(waits(&mut bench), stopped);
        let output = address(DescriptorType::STREAM_OUTPUT, 0);
        let (status, _) = bench.command(FIRST, command_type, &output);
        assert_eq!(status, AemStatus::NOT_SUPPORTED);
    }
}

#[test]
fn the_clock_source_is_set_among_those_it_has() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    let mut payload = address(DescriptorType::CLOCK_DOMAIN, 0);
    payload.extend_from_slice(&[0, 1, 0, 0]);
    let (status, answer) = bench.command(FIRST, AemCommandType::SET_CLOCK_SOURCE, &payload);
    assert_eq!((status, answer), (AemStatus::SUCCESS, payload.clone()));
    let domain = bench
        .read(DescriptorType::CLOCK_DOMAIN, 0)
        .expect("a CLOCK_DOMAIN");
    assert_eq!(get_u16(&domain, 70), Some(1));
    let (_, counters) = bench.command(
        FIRST,
        AemCommandType::GET_COUNTERS,
        &address(DescriptorType::CLOCK_DOMAIN, 0),
    );
    assert_eq!(get_u32(&counters, 4), Some(0b11));
    assert_eq!(
        (get_u32(&counters, 8), get_u32(&counters, 12)),
        (Some(1), Some(1))
    );
    let mut unknown = payload.clone();
    unknown[5] = 9;
    let (status, answer) = bench.command(FIRST, AemCommandType::SET_CLOCK_SOURCE, &unknown);
    assert_eq!((status, answer), (AemStatus::BAD_ARGUMENTS, payload));
}

#[test]
fn the_time_path_ends_at_the_dut() {
    let mut bench = Bench::new(&Pics::endpoint(), None);
    let (status, path) = bench.command(FIRST, AemCommandType::GET_AS_PATH, &[0; 4]);
    assert_eq!(status, AemStatus::SUCCESS);
    assert_eq!(get_u16(&path, 2), Some(1));
    assert_eq!(get_u64(&path, 4), Some(DUT.0));
    let (status, _) = bench.command(FIRST, AemCommandType::GET_AS_PATH, &[0, 1, 0, 0]);
    assert_eq!(status, AemStatus::NO_SUCH_DESCRIPTOR);
}

/// One element of a GET_DYNAMIC_INFO command.
fn dynamic(command_type: AemCommandType, data: &[u8]) -> Vec<u8> {
    let mut bytes = u16::try_from(data.len())
        .expect("a length")
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&command_type.0.to_be_bytes());
    bytes.extend_from_slice(data);
    bytes
}

#[test]
fn dynamic_info_answers_each_command_that_fits() {
    let mut bench = Bench::new(&stream_endpoint(), None);
    let output = address(DescriptorType::STREAM_OUTPUT, 0);
    let mut payload = dynamic(AemCommandType::GET_STREAM_INFO, &output);
    payload.extend(dynamic(AemCommandType::GET_ASSOCIATION_ID, &[]));
    payload.extend(dynamic(
        AemCommandType::GET_CLOCK_SOURCE,
        &address(DescriptorType::CLOCK_DOMAIN, 7),
    ));
    for _ in 0..4 {
        payload.extend(dynamic(AemCommandType::GET_COUNTERS, &output));
    }
    let (status, answer) = bench.command(FIRST, AemCommandType::GET_DYNAMIC_INFO, &payload);
    assert_eq!(status, AemStatus::SUCCESS);
    assert!(answer.len() <= MOST_DYNAMIC_INFO);
    let mut rest = &answer[..];
    let mut found = Vec::new();
    while !rest.is_empty() {
        let length = usize::from(get_u16(rest, 0).expect("a length"));
        found.push((
            AemCommandType(get_u16(rest, 6).expect("a command")),
            AemStatus(rest[4] >> 3),
            length,
        ));
        rest = &rest[INFO_HEADER + length..];
    }
    assert_eq!(
        found,
        [
            (AemCommandType::GET_STREAM_INFO, AemStatus::SUCCESS, 48),
            (
                AemCommandType::GET_ASSOCIATION_ID,
                AemStatus::NOT_SUPPORTED,
                0
            ),
            (
                AemCommandType::GET_CLOCK_SOURCE,
                AemStatus::NO_SUCH_DESCRIPTOR,
                4
            ),
            (AemCommandType::GET_COUNTERS, AemStatus::SUCCESS, 136),
            (AemCommandType::GET_COUNTERS, AemStatus::SUCCESS, 136),
            (AemCommandType::GET_COUNTERS, AemStatus::SUCCESS, 136),
        ]
    );
    let variable = dynamic(AemCommandType::GET_AS_PATH, &[0; 4]);
    let (status, _) = bench.command(FIRST, AemCommandType::GET_DYNAMIC_INFO, &variable);
    assert_eq!(status, AemStatus::BAD_ARGUMENTS);
    let (status, _) = bench.command(FIRST, AemCommandType::GET_DYNAMIC_INFO, &[0, 9, 0]);
    assert_eq!(status, AemStatus::BAD_ARGUMENTS);
}

/// Sends a vendor unique command as `controller`, and gives the status of
/// the response.
fn vendor_unique(
    bench: &mut Bench,
    controller: EntityId,
    protocol_id: [u8; 6],
    payload: &[u8],
) -> u8 {
    let command = VendorUniquePdu {
        header: AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: DUT,
            controller_entity_id: controller,
            sequence_id: 1,
        },
        protocol_id,
        payload,
    };
    let mut bytes = vec![0; AecpHeader::LEN + 6 + payload.len()];
    let length = command.encode(&mut bytes).expect("a command");
    bytes.truncate(length);
    bench
        .deliver(mac_of(controller), bytes)
        .iter()
        .find_map(|emission| VendorUniquePdu::decode(&emission.frame.payload).ok())
        .expect("a response")
        .header
        .status
}

#[test]
fn a_lock_covers_the_vendor_unique_sets() {
    let lite = (
        ::atdecc::lite::STATUS_PROTOCOL_ID,
        ::atdecc::lite::LiteCommandType::SET_LITE_CONFIG.0,
        vec![0, 0, 1, 0, 0, 0],
        crate::lite::sample_pics().remove(0),
    );
    let wireless = (
        ::atdecc::wireless::WIRELESS_PROTOCOL_ID,
        ::atdecc::wireless::WirelessCommandType::SET_WIRELESS_CONFIG.0,
        vec![0, 1, 0, 0, 0, 0],
        crate::wireless::sample_pics().remove(0),
    );
    let mut voice_data = vec![0, 0];
    voice_data.extend(tslan_cert_engine::voice::State::default().encode());
    let voice = (
        tslan_cert_engine::voice::PROTOCOL_ID,
        tslan_cert_engine::voice::VoiceCommand::SET_VOICE_STATE.0,
        voice_data,
        crate::voice::voice_endpoint_pics(),
    );
    for (protocol_id, command, data, pics) in [lite, wireless, voice] {
        let mut bench = Bench::new(&pics, None);
        let mut payload = command.to_be_bytes().to_vec();
        payload.extend(data);
        assert_eq!(bench.lock(FIRST, 0).0, AemStatus::SUCCESS);
        for (controller, status) in [
            (SECOND_ONE, AemStatus::ENTITY_LOCKED),
            (FIRST, AemStatus::SUCCESS),
        ] {
            let answered = vendor_unique(&mut bench, controller, protocol_id, &payload);
            assert_eq!(AemStatus(answered), status, "{command:#06x}");
        }
    }
}

#[test]
fn a_robot_that_restarts_drops_its_registrations() {
    let pics = crate::robotics::actuator_pics();
    let mut bench = Bench::new(&pics, None);
    bench.register(SECOND_ONE);
    let (_, notices) = bench.set_entity_name(FIRST, "arm");
    assert_eq!(notices.len(), 1);
    assert!(
        bench
            .device
            .ask_operator(bench.now, OperatorTask::RestartDut)
    );
    bench.run_until(bench.now + 5 * SECOND);
    let (_, notices) = bench.set_entity_name(FIRST, "other arm");
    assert_eq!(notices, Vec::new());

    let fault = Fault::Robotics(RoboticsFault::NoUnsolicitedNotifications);
    let mut silent = Bench::new(&pics, Some(fault));
    silent.register(SECOND_ONE);
    let (_, notices) = silent.set_entity_name(FIRST, "arm");
    assert_eq!(notices, Vec::new());
}

#[test]
fn a_model_takes_each_descriptor_once() {
    let mut model = EntityModel::default();
    model.add(descriptor(74, DescriptorType::AUDIO_UNIT, 0, "first"));
    model.add(descriptor(74, DescriptorType::AUDIO_UNIT, 0, "second"));
    let kept = model.get(DescriptorType::AUDIO_UNIT, 0).expect("a unit");
    assert_eq!(text(&kept[OBJECT_NAME_AT..][..NAME_LENGTH]), "first");
    let configuration = model.configuration("units");
    assert_eq!(counts(&configuration), [(DescriptorType::AUDIO_UNIT, 1)]);
}
