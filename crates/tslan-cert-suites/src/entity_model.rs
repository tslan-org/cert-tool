//! AVB Core Profile: the ATDECC entity that every talker and listener
//! has, CORE-45 to CORE-55 (§5): its descriptors, names and lock, its
//! notifications, the commands it answers, and the profiles it lists.
//!
//! A test changes a name, sees what comes of it, and sets the name back.
//! The commands of one kind of stream, such as SET_STREAM_FORMAT, are for
//! that stream's profile, and no test here sends them.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::acmp::{AcmpMessageType, AcmpStatus, Acmpdu};
use atdecc::aem::{self, DynamicQuery, NAME_LENGTH, SetName, StreamInfo};
use atdecc::descriptor::{
    AvbInterfaceDescriptor, ClockDomainDescriptor, ClockSourceDescriptor, ClockSourceType,
    InterfaceFlags, StreamDescriptor,
};
use atdecc::{
    Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, DescriptorType,
    EntityCapabilities, EntityId, EntityModelId,
};
use tslan_cert_engine::atdecc::{
    ADP_DESTINATION, AemAnswer, Atdecc, AtdeccError, Controllers, ETHERTYPE, Entity, Unsolicited,
    collect_unsolicited, status_name, unsolicited,
};
use tslan_cert_engine::atdecc_commands::{
    ACQUIRE_PERSISTENT, ACQUIRE_RELEASE, Availability, owner,
};
use tslan_cert_engine::entity_model::{DescriptorKey, EntityModel, read_model};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::profiles_query::{self, Entry, Profiles, flags, role_names};
use tslan_cert_engine::restart;
use tslan_cert_engine::srp::{SrpEvent, SrpPeer, class_domain};
use tslan_cert_engine::{
    Evidence, Frame, Harness, HarnessError, MILLISECOND, Nanos, Outcome, Received, SECOND, Verdict,
    milliseconds, voice,
};

use crate::srp::{
    bind_input, dut_entity, input_to_bind, neighbor, start_dut_stream, stream_listeners,
    stream_talkers, tester_stream, tidy_input, tidy_talker,
};
use crate::voice::{COMMANDER, OBSERVER};
use crate::{Observes, Pics, SrClass, TestCase, endpoints};

/// The restart tests that apply to a DUT that cannot be restarted too, and
/// then leave out what a restart shows.
pub const RESTART_OPTIONAL: &[&str] = &["CORE-51.1"];

/// The entity model tests.
pub static TESTS: [TestCase; 11] = [
    TestCase {
        id: "CORE-45.1",
        requirement: "CORE-45",
        title: "Descriptors of every endpoint",
        purpose: "Reads the DUT's whole entity model. It must have one ENTITY, and in each \
            configuration a stream, an AVB_INTERFACE and a CLOCK_DOMAIN, with the same \
            AVB_INTERFACE index for the same MAC address in every configuration. Each clock \
            domain must have a CLOCK_SOURCE that reads, one of type INTERNAL where the \
            configuration has a stream output, and each INPUT_STREAM source must name a stream \
            input that exists.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: endpoints,
        ports: 1,
        run: descriptors,
    },
    TestCase {
        id: "CORE-46.1",
        requirement: "CORE-46",
        title: "Values of the ENTITY and its streams",
        purpose: "Checks the values AVB Core §5.1 gives: entity_model_id, the same in ADP; \
            entity_capabilities, against the PICS's SR classes; the stream counts, against its configurations; \
            interface_flags of each AVB_INTERFACE; and buffer_length of each STREAM_INPUT, at \
            least 2 126 000 ns.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: endpoints,
        ports: 1,
        run: values,
    },
    TestCase {
        id: "CORE-47.1",
        requirement: "CORE-47",
        title: "Names kept over a restart",
        purpose: "Sets the DUT's entity name, group name and the name of one stream with \
            SET_NAME, restarts the DUT as the PICS says, and reads them back with GET_NAME. \
            Sets the names it had again.",
        observes: Observes::Wire,
        duration_seconds: 70,
        applies: restartable_endpoints,
        ports: 1,
        run: names_kept,
    },
    TestCase {
        id: "CORE-48.1",
        requirement: "CORE-48",
        title: "LOCK_ENTITY and UNLOCK",
        purpose: "Locks the DUT from one controller. SET_NAME and LOCK_ENTITY from a second \
            controller must be refused with ENTITY_LOCKED and change nothing, and the first \
            controller's SET_NAME must pass. Once it unlocks the DUT, the second controller's \
            SET_NAME must pass. LOCK_ENTITY of a CONFIGURATION must be answered NOT_SUPPORTED.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: endpoints,
        ports: 1,
        run: locking,
    },
    TestCase {
        id: "CORE-49.1",
        requirement: "CORE-49",
        title: "ACQUIRE_ENTITY never succeeds",
        purpose: "Sends ACQUIRE_ENTITY, plain and with PERSISTENT, and checks that neither is \
            answered SUCCESS. Releases the DUT if it was.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: endpoints,
        ports: 1,
        run: not_acquired,
    },
    TestCase {
        id: "CORE-50.1",
        requirement: "CORE-50",
        title: "ACQUIRE_ENTITY gets NOT_SUPPORTED",
        purpose: "Sends ACQUIRE_ENTITY, plain and with PERSISTENT, and checks that each is \
            answered NOT_SUPPORTED, as AVB Core §5.2 recommends.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: endpoints,
        ports: 1,
        run: acquire_not_supported,
    },
    TestCase {
        id: "CORE-51.1",
        requirement: "CORE-51",
        title: "Registers 16 controllers",
        purpose: "Registers controllers for unsolicited notifications until the DUT answers \
            NO_RESOURCES, or 64 are registered: at least 16 must be. A name that another \
            controller changes must then reach each of them. Restarts the DUT as the PICS says, \
            after which a changed name must reach none; without a restart that part is left \
            out.",
        observes: Observes::Wire,
        duration_seconds: 75,
        applies: endpoints,
        ports: 1,
        run: registrations,
    },
    TestCase {
        id: "CORE-52.1",
        requirement: "CORE-52",
        title: "Notifications of each change",
        purpose: "Registers three controllers, one of which changes the entity name twice. The \
            two others must each be told within 1 s, with sequence IDs one apart, and the one \
            that made the change must not. On a listener, a stream input bound with CONNECT_RX \
            must also send each of them an unsolicited GET_STREAM_INFO within 1 s.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: endpoints,
        ports: 1,
        run: notifications,
    },
    TestCase {
        id: "CORE-53.1",
        requirement: "CORE-53",
        title: "CONTROLLER_AVAILABLE, then removed",
        purpose: "Registers two controllers and sends nothing more from them. The DUT must send \
            each CONTROLLER_AVAILABLE 30 to 60 s later. The tester answers for the first and \
            not for the second; 3 s on, a name that a third controller changes must reach the \
            first and not the second.",
        observes: Observes::Wire,
        duration_seconds: 70,
        applies: endpoints,
        ports: 1,
        run: silent_controller,
    },
    TestCase {
        id: "CORE-54.1",
        requirement: "CORE-54",
        title: "Commands every endpoint answers",
        purpose: "Sends each command of AVB Core §5.4 to every target in the DUT's model, the \
            SET commands with the value the DUT has: each must get SUCCESS, and START_STREAMING \
            and STOP_STREAMING of a stream output NOT_SUPPORTED. While a stream output streams \
            to the tester, SET_CONFIGURATION and SET_MAX_TRANSIT_TIME must get \
            STREAM_IS_RUNNING; while a stream input is bound, SET_CONFIGURATION must, and \
            START_STREAMING and STOP_STREAMING of it get SUCCESS.",
        observes: Observes::Wire,
        duration_seconds: 30,
        applies: endpoints,
        ports: 1,
        run: commands,
    },
    TestCase {
        id: "CORE-55.1",
        requirement: "CORE-55",
        title: "GET_PROFILES lists what the PICS claims",
        purpose: "Sends GET_PROFILES to the ENTITY. The DUT must list each profile the PICS \
            claims once, in ascending order of profile number, with the version, the DRAFT flag \
            and the roles the PICS gives, and give the same answer again at the end. A profile \
            listed that the PICS does not claim makes the test INCONCLUSIVE, as no test here \
            shows that the DUT meets it. GET_PROFILES of ENTITY 1 and of CONFIGURATION 0 must \
            get NO_SUCH_DESCRIPTOR.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: endpoints,
        ports: 1,
        run: profiles,
    },
];

/// A talker or listener that can be restarted during the run.
fn restartable_endpoints(pics: &Pics) -> Option<&'static str> {
    endpoints(pics).or_else(|| restart::restartable(pics.restart))
}

// ---------------------------------------------------------------------
// Shared steps

/// Why a test's steps end before the last.
#[derive(Debug)]
enum Stop {
    Judged(Verdict, String),
    Harness(HarnessError),
}

impl From<HarnessError> for Stop {
    fn from(error: HarnessError) -> Self {
        Self::Harness(error)
    }
}

/// An exchange that is not what a test judges, and did not work.
impl From<AtdeccError> for Stop {
    fn from(error: AtdeccError) -> Self {
        match error {
            AtdeccError::Harness(error) => Self::Harness(error),
            error => inconclusive(error.to_string()),
        }
    }
}

type Steps<T> = Result<T, Stop>;

fn fail(summary: impl Into<String>) -> Stop {
    Stop::Judged(Verdict::Fail, summary.into())
}

fn inconclusive(summary: impl Into<String>) -> Stop {
    Stop::Judged(Verdict::Inconclusive, summary.into())
}

/// The outcome of steps that, if they reach their end, pass with a summary.
fn conclude(steps: Steps<String>, evidence: Vec<Evidence>) -> Result<Outcome, HarnessError> {
    match steps {
        Ok(summary) => Ok(Outcome::pass(summary, evidence)),
        Err(Stop::Judged(verdict, summary)) => Ok(Outcome::new(verdict, summary, evidence)),
        Err(Stop::Harness(error)) => Err(error),
    }
}

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// Fails with every miss in one summary, if there is one, and lists them
/// in the evidence.
fn judge(misses: &[String], now: Nanos, evidence: &mut Vec<Evidence>) -> Steps<()> {
    let Some(first) = misses.first() else {
        return Ok(());
    };
    evidence.extend(misses.iter().map(|miss| note(now, miss.clone())));
    Err(fail(match misses.len() {
        1 => first.clone(),
        count => format!("{first}, and {} more, in the evidence", count - 1),
    }))
}

/// Where a name is in the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NamePlace {
    key: DescriptorKey,
    name_index: u16,
}

impl NamePlace {
    const ENTITY_NAME: Self = Self::entity(0);
    const GROUP_NAME: Self = Self::entity(1);

    const fn entity(name_index: u16) -> Self {
        Self {
            key: DescriptorKey {
                configuration: 0,
                descriptor_type: DescriptorType::ENTITY,
                index: 0,
            },
            name_index,
        }
    }

    fn of(key: DescriptorKey) -> Self {
        Self { key, name_index: 0 }
    }

    fn describe(self) -> String {
        match self {
            Self::ENTITY_NAME => "the entity name".to_owned(),
            Self::GROUP_NAME => "the group name".to_owned(),
            Self { key, .. } => format!("the name of {key}"),
        }
    }

    fn get(
        self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
    ) -> Result<[u8; NAME_LENGTH], AtdeccError> {
        atdecc.name(
            harness,
            0,
            self.key.configuration,
            self.key.descriptor_type,
            self.key.index,
            self.name_index,
        )
    }

    fn set(
        self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        name: [u8; NAME_LENGTH],
    ) -> Result<AemAnswer, AtdeccError> {
        atdecc.set_name(
            harness,
            0,
            &SetName {
                descriptor_type: self.key.descriptor_type,
                index: self.key.index,
                name_index: self.name_index,
                configuration: self.key.configuration,
                name,
            },
        )
    }

    /// Sets the name as a step of a test that judges something else.
    fn change(
        self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        name: [u8; NAME_LENGTH],
    ) -> Steps<Nanos> {
        let answer = self.set(atdecc, harness, name)?;
        if !answer.succeeded() {
            return Err(inconclusive(format!(
                "the DUT answered SET_NAME of {} with {}",
                self.describe(),
                status_name(answer.status)
            )));
        }
        Ok(answer.time)
    }
}

/// `text` as a name's 64 octets.
fn name_octets(text: &str) -> [u8; NAME_LENGTH] {
    let mut octets = [0; NAME_LENGTH];
    for (octet, letter) in octets.iter_mut().zip(text.bytes()) {
        *octet = letter;
    }
    octets
}

/// A name as text, for the evidence.
fn shown(name: &[u8]) -> String {
    let end = name.iter().position(|octet| *octet == 0);
    let text = String::from_utf8_lossy(&name[..end.unwrap_or(name.len())]);
    format!("\"{text}\"")
}

/// The octets of a name in a SET_NAME notification that is of `place`.
fn notified_name(notification: &Unsolicited, place: NamePlace) -> Option<[u8; NAME_LENGTH]> {
    if notification.command_type != AemCommandType::SET_NAME {
        return None;
    }
    let change = SetName::decode(&notification.payload).ok()?;
    let there = (change.descriptor_type, change.index, change.name_index)
        == (place.key.descriptor_type, place.key.index, place.name_index);
    there.then_some(change.name)
}

/// Whether any of `notifications` says the entity name is now `name`.
fn told_of(notifications: &[Unsolicited], name: &[u8; NAME_LENGTH]) -> bool {
    notifications
        .iter()
        .any(|notification| notified_name(notification, NamePlace::ENTITY_NAME) == Some(*name))
}

/// A list of controllers' entity IDs, in words.
fn ids(controllers: &[EntityId]) -> String {
    let ids: Vec<String> = controllers
        .iter()
        .map(|controller| format!("{:016x}", controller.0))
        .collect();
    ids.join(", ")
}

/// Takes a controller off the DUT's list if it is on it, whatever the DUT
/// answers.
pub(crate) fn deregister(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
) -> Result<(), HarnessError> {
    match atdecc.deregister_unsolicited(harness, 0) {
        Err(AtdeccError::Harness(error)) => Err(error),
        _ => Ok(()),
    }
}

/// Sets back the names a test changed, whatever the DUT answers.
fn restore(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    names: &[(NamePlace, [u8; NAME_LENGTH])],
) -> Result<(), HarnessError> {
    for (place, name) in names {
        if let Err(AtdeccError::Harness(error)) = place.set(atdecc, harness, *name) {
            return Err(error);
        }
    }
    Ok(())
}

/// Reads the DUT's entity model; a descriptor that got no answer, or a
/// model cut short, ends the test.
fn whole_model(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Steps<EntityModel> {
    let model = read_model(atdecc, harness, 0)?;
    evidence.push(note(
        harness.now(),
        format!(
            "read {} descriptors, and {} did not read",
            model.iter().count(),
            model.failed.len()
        ),
    ));
    let unanswered = model
        .failed
        .iter()
        .find(|failed| matches!(failed.error, AtdeccError::NoResponse(_)));
    if let Some(failed) = unanswered {
        return Err(inconclusive(format!(
            "the DUT did not answer READ_DESCRIPTOR of {}; CORE-54.1 judges that",
            failed.key
        )));
    }
    if model.cut_short {
        return Err(inconclusive(
            "the DUT counts more descriptors than tslan-cert reads",
        ));
    }
    Ok(model)
}

// ---------------------------------------------------------------------
// CORE-45.1

fn descriptors(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = descriptors_steps(harness, &mut evidence);
    conclude(steps, evidence)
}

fn descriptors_steps(harness: &mut dyn Harness, evidence: &mut Vec<Evidence>) -> Steps<String> {
    let mut atdecc = Atdecc::new(harness);
    let model = whole_model(&mut atdecc, harness, evidence)?;
    let mut misses = structure_misses(&model);
    match atdecc.read_descriptor(harness, 0, 0, DescriptorType::ENTITY, 1) {
        Ok(_) => misses.push("it has a second ENTITY descriptor, ENTITY 1".to_owned()),
        Err(AtdeccError::Harness(error)) => return Err(error.into()),
        Err(_) => {}
    }
    judge(&misses, harness.now(), evidence)?;
    let configurations = configurations(&model);
    Ok(format!(
        "one ENTITY and {configurations} configuration{}, each with a stream, an AVB_INTERFACE, \
         and a CLOCK_DOMAIN with its CLOCK_SOURCEs",
        if configurations == 1 { "" } else { "s" }
    ))
}

/// How many configurations the ENTITY counts.
fn configurations(model: &EntityModel) -> u16 {
    model
        .entity()
        .map_or(0, |entity| entity.configurations_count)
}

/// What a model lacks of AVB Core §5.1's descriptors.
fn structure_misses(model: &EntityModel) -> Vec<String> {
    if model.entity().is_none() {
        return vec!["its ENTITY descriptor does not read".to_owned()];
    }
    let mut misses = Vec::new();
    if configurations(model) == 0 {
        misses.push("its ENTITY counts no configuration".to_owned());
    }
    // Each network interface's indices, by configuration.
    let mut interfaces: BTreeMap<[u8; 6], BTreeMap<u16, BTreeSet<u16>>> = BTreeMap::new();
    for configuration in 0..configurations(model) {
        if model.configuration(configuration).is_none() {
            misses.push(format!("CONFIGURATION {configuration} does not read"));
            continue;
        }
        let there = |descriptor_type| model.descriptors(configuration, descriptor_type).count();
        let streams =
            there(DescriptorType::STREAM_INPUT) + there(DescriptorType::STREAM_OUTPUT) > 0;
        for (found, what) in [
            (streams, "STREAM_INPUT or STREAM_OUTPUT"),
            (there(DescriptorType::AVB_INTERFACE) > 0, "AVB_INTERFACE"),
            (there(DescriptorType::CLOCK_DOMAIN) > 0, "CLOCK_DOMAIN"),
        ] {
            if !found {
                misses.push(format!(
                    "configuration {configuration} has no {what} that reads"
                ));
            }
        }
        for (index, octets) in model.descriptors(configuration, DescriptorType::AVB_INTERFACE) {
            match AvbInterfaceDescriptor::decode(octets) {
                Ok(interface) => {
                    interfaces
                        .entry(interface.mac_address.0)
                        .or_default()
                        .entry(configuration)
                        .or_default()
                        .insert(index);
                }
                Err(_) => misses.push(format!(
                    "AVB_INTERFACE {index} of configuration {configuration} does not decode"
                )),
            }
        }
        clock_misses(model, configuration, &mut misses);
    }
    for (mac, places) in &interfaces {
        let mut places = places.iter();
        let Some((first, indices)) = places.next() else {
            continue;
        };
        if let Some((other, moved)) = places.find(|(_, moved)| *moved != indices) {
            misses.push(format!(
                "the network interface {} is AVB_INTERFACE {} in configuration {first} and {} in \
                 configuration {other}",
                tslan_cert_engine::MacAddress(*mac),
                numbers(indices),
                numbers(moved)
            ));
        }
    }
    misses
}

fn numbers(indices: &BTreeSet<u16>) -> String {
    let indices: Vec<String> = indices.iter().map(u16::to_string).collect();
    indices.join(" and ")
}

/// What the clock domains of a configuration lack.
fn clock_misses(model: &EntityModel, configuration: u16, misses: &mut Vec<String>) {
    let has_output = model
        .descriptors(configuration, DescriptorType::STREAM_OUTPUT)
        .next()
        .is_some();
    for (index, octets) in model.descriptors(configuration, DescriptorType::CLOCK_DOMAIN) {
        let domain = format!("CLOCK_DOMAIN {index} of configuration {configuration}");
        let Ok(descriptor) = ClockDomainDescriptor::decode(octets) else {
            misses.push(format!("{domain} does not decode"));
            continue;
        };
        let mut sources = 0;
        let mut internal = false;
        for source in descriptor.clock_sources() {
            sources += 1;
            let read = model
                .descriptor(configuration, DescriptorType::CLOCK_SOURCE, source)
                .and_then(|octets| ClockSourceDescriptor::decode(octets).ok());
            let Some(read) = read else {
                misses.push(format!(
                    "{domain} names CLOCK_SOURCE {source}, which does not read"
                ));
                continue;
            };
            internal |= read.clock_source_type == ClockSourceType::INTERNAL;
            let input = read.location_type == DescriptorType::STREAM_INPUT
                && model
                    .descriptor(
                        configuration,
                        DescriptorType::STREAM_INPUT,
                        read.location_index,
                    )
                    .is_some();
            if read.clock_source_type == ClockSourceType::INPUT_STREAM && !input {
                misses.push(format!(
                    "CLOCK_SOURCE {source} of configuration {configuration} is an INPUT_STREAM \
                     from {:?} {}, which is no stream input it has",
                    read.location_type, read.location_index
                ));
            }
        }
        if sources == 0 {
            misses.push(format!("{domain} has no CLOCK_SOURCE"));
        } else if has_output && !internal {
            misses.push(format!(
                "{domain} has no CLOCK_SOURCE of type INTERNAL, and the configuration has a \
                 stream output"
            ));
        }
    }
}

// ---------------------------------------------------------------------
// CORE-46.1

/// The least `buffer_length` of a stream input, in nanoseconds.
const LEAST_BUFFER: u32 = 2_126_000;

fn values(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = values_steps(harness, pics, &mut evidence);
    conclude(steps, evidence)
}

fn values_steps(
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    let mut atdecc = Atdecc::new(harness);
    let entity = atdecc.entity(harness, 0)?;
    let model = whole_model(&mut atdecc, harness, evidence)?;
    let mut misses = value_misses(&model, pics);
    let advertised = advertised_model_id(harness, &entity)?;
    if let (Some(advertised), Some(described)) = (advertised, model.entity())
        && advertised != described.entity_model_id
    {
        misses.push(format!(
            "its entity_model_id is {:016x} in ADP and {:016x} in its ENTITY",
            advertised.0, described.entity_model_id.0
        ));
    }
    if advertised.is_none() {
        evidence.push(note(
            harness.now(),
            "no ENTITY_AVAILABLE came to compare its entity_model_id with",
        ));
    }
    evidence.push(note(
        harness.now(),
        "taken as declared: the entity_model_id changes whenever the static model does, such as \
         after a firmware update",
    ));
    judge(&misses, harness.now(), evidence)?;
    let model_id = model.entity().map_or(0, |entity| entity.entity_model_id.0);
    Ok(format!(
        "entity_model_id {model_id:016x}, and the capabilities, stream counts, interface_flags \
         and buffer_length of AVB Core §5.1"
    ))
}

/// The `entity_model_id` the DUT gives in ADP, asked with ENTITY_DISCOVER.
fn advertised_model_id(
    harness: &mut dyn Harness,
    entity: &Entity,
) -> Result<Option<EntityModelId>, HarnessError> {
    const WAIT: Nanos = 3 * SECOND;
    let Ok(discover) = Adpdu::discover(entity.id).to_bytes() else {
        return Ok(None);
    };
    let source = harness.mac(0);
    harness.send(
        0,
        &Frame {
            destination: ADP_DESTINATION,
            source,
            ethertype: ETHERTYPE,
            payload: discover.to_vec(),
        },
    )?;
    let deadline = harness.now() + WAIT;
    while let Some((_, received)) = harness.receive(deadline)? {
        if received.frame.ethertype != ETHERTYPE {
            continue;
        }
        if let Ok(adpdu) = Adpdu::decode(&received.frame.payload)
            && adpdu.message_type == atdecc::AdpMessageType::ENTITY_AVAILABLE
            && adpdu.entity_id == entity.id
        {
            return Ok(Some(adpdu.entity_model_id));
        }
    }
    Ok(None)
}

/// The largest number of a type's descriptors any configuration counts.
fn most(model: &EntityModel, descriptor_type: DescriptorType) -> u16 {
    (0..configurations(model))
        .map(|configuration| model.count(configuration, descriptor_type))
        .max()
        .unwrap_or(0)
}

/// Which values of a model are not those of AVB Core §5.1.
fn value_misses(model: &EntityModel, pics: &Pics) -> Vec<String> {
    let Some(entity) = model.entity() else {
        return vec!["its ENTITY descriptor does not read".to_owned()];
    };
    let mut misses = Vec::new();
    if [0, u64::MAX].contains(&entity.entity_model_id.0) {
        misses.push(format!(
            "its entity_model_id is {:016x}, no valid EUI-64",
            entity.entity_model_id.0
        ));
    }
    let class = |class| pics.sr_classes.contains(&class);
    let required = [
        (
            true,
            EntityCapabilities::AEM_SUPPORTED,
            "AEM_SUPPORTED",
            String::new(),
        ),
        (
            true,
            EntityCapabilities::GPTP_SUPPORTED,
            "GPTP_SUPPORTED",
            String::new(),
        ),
        (
            class(SrClass::A),
            EntityCapabilities::CLASS_A_SUPPORTED,
            "CLASS_A_SUPPORTED",
            ", and the PICS lists Class A".to_owned(),
        ),
        (
            class(SrClass::B),
            EntityCapabilities::CLASS_B_SUPPORTED,
            "CLASS_B_SUPPORTED",
            ", and the PICS lists Class B".to_owned(),
        ),
        (
            true,
            EntityCapabilities::VENDOR_UNIQUE_SUPPORTED,
            "VENDOR_UNIQUE_SUPPORTED",
            String::new(),
        ),
    ];
    for (needed, flag, name, reason) in required {
        if needed && !entity.entity_capabilities.contains(flag) {
            misses.push(format!(
                "its entity_capabilities leave {name} clear{reason}"
            ));
        }
    }
    for (flag, name) in [
        (
            EntityCapabilities::AEM_PERSISTENT_ACQUIRE_SUPPORTED,
            "AEM_PERSISTENT_ACQUIRE_SUPPORTED",
        ),
        (
            EntityCapabilities::GENERAL_CONTROLLER_IGNORE,
            "GENERAL_CONTROLLER_IGNORE",
        ),
        (EntityCapabilities::ENTITY_NOT_READY, "ENTITY_NOT_READY"),
    ] {
        if entity.entity_capabilities.contains(flag) {
            misses.push(format!("its entity_capabilities set {name}"));
        }
    }
    for (field, stated, descriptor_type) in [
        (
            "talker_stream_sources",
            entity.talker_stream_sources,
            DescriptorType::STREAM_OUTPUT,
        ),
        (
            "listener_stream_sinks",
            entity.listener_stream_sinks,
            DescriptorType::STREAM_INPUT,
        ),
    ] {
        let largest = most(model, descriptor_type);
        if stated > largest || (stated == 0 && largest > 0) {
            misses.push(format!(
                "its {field} is {stated}, and its largest configuration has {largest} \
                 {descriptor_type:?}"
            ));
        }
    }
    for (key, octets) in model.iter() {
        match key.descriptor_type {
            DescriptorType::AVB_INTERFACE => {
                let Ok(interface) = AvbInterfaceDescriptor::decode(octets) else {
                    misses.push(format!("{key} does not decode"));
                    continue;
                };
                let reserves = !pics.streams.statically_provisioned;
                for (needed, flag, name) in [
                    (true, InterfaceFlags::GPTP_SUPPORTED, "GPTP_SUPPORTED"),
                    (reserves, InterfaceFlags::SRP_SUPPORTED, "SRP_SUPPORTED"),
                ] {
                    if needed && !interface.interface_flags.contains(flag) {
                        misses.push(format!("the interface_flags of {key} leave {name} clear"));
                    }
                }
            }
            DescriptorType::STREAM_INPUT => match StreamDescriptor::decode(octets) {
                Ok(stream) if stream.buffer_length < LEAST_BUFFER => misses.push(format!(
                    "the buffer_length of {key} is {} ns, below {LEAST_BUFFER} ns",
                    stream.buffer_length
                )),
                Ok(_) => {}
                Err(_) => misses.push(format!("{key} does not decode")),
            },
            _ => {}
        }
    }
    misses
}

// ---------------------------------------------------------------------
// CORE-47.1

fn names_kept(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut before = Vec::new();
    let steps = names_steps(&mut atdecc, harness, pics, &mut before, &mut evidence);
    restore(&mut atdecc, harness, &before)?;
    conclude(steps, evidence)
}

/// The names CORE-47.1 sets: the entity's two, and the first stream's in
/// the current configuration.
fn names_to_set(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Steps<Vec<NamePlace>> {
    let configuration = atdecc.current_configuration(harness, 0)?;
    let mut places = vec![NamePlace::ENTITY_NAME, NamePlace::GROUP_NAME];
    for descriptor_type in [DescriptorType::STREAM_OUTPUT, DescriptorType::STREAM_INPUT] {
        match atdecc.read_descriptor(harness, 0, configuration, descriptor_type, 0) {
            Ok(_) => {
                let stream = DescriptorKey::new(configuration, descriptor_type, 0);
                places.push(NamePlace::of(stream));
                break;
            }
            Err(AtdeccError::Harness(error)) => return Err(error.into()),
            Err(_) => {}
        }
    }
    Ok(places)
}

fn names_steps(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    before: &mut Vec<(NamePlace, [u8; NAME_LENGTH])>,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    let places = names_to_set(atdecc, harness)?;
    if places.len() == 2 {
        evidence.push(note(
            harness.now(),
            "unchecked: the name of a stream, as the DUT describes none",
        ));
    }
    let mut set = Vec::new();
    for (number, place) in places.into_iter().enumerate() {
        let had = place.get(atdecc, harness)?;
        let text = format!("tslan-cert name {}", number + 1);
        let alternative = format!("tslan-cert other name {}", number + 1);
        let name = if had == name_octets(&text) {
            name_octets(&alternative)
        } else {
            name_octets(&text)
        };
        before.push((place, had));
        let time = place.change(atdecc, harness, name)?;
        evidence.push(note(
            time,
            format!(
                "SET_NAME of {}, {}, to {}",
                place.describe(),
                shown(&had),
                shown(&name)
            ),
        ));
        set.push((place, name));
    }
    restart_and_note(atdecc, harness, pics, evidence)?;
    let mut misses = Vec::new();
    for (place, name) in &set {
        let kept = place.get(atdecc, harness)?;
        if kept != *name {
            misses.push(format!(
                "{} is {} after the restart, and was set to {}",
                place.describe(),
                shown(&kept),
                shown(name)
            ));
        }
    }
    judge(&misses, harness.now(), evidence)?;
    Ok(format!("kept {} names over a restart", set.len()))
}

/// Restarts the DUT and waits until its entity answers again.
fn restart_and_note(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Steps<()> {
    let restarted = restart::restart_and_wait(atdecc, harness, 0, pics.restart)
        .map_err(|error| inconclusive(error.to_string()))?;
    let restarting = restarted.restarting;
    evidence.push(note(restarting.asked, restarting.how));
    let Some(gone) = restarted.gone else {
        return Err(inconclusive(
            "the DUT went on answering, so tslan-cert saw no restart",
        ));
    };
    evidence.push(note(gone, "the DUT's entity is gone"));
    let Some(back) = restarted.back else {
        return Err(inconclusive(format!(
            "the DUT's entity did not answer again within {}",
            restarting.limit()
        )));
    };
    evidence.push(note(back, "the DUT's entity answers again"));
    Ok(())
}

// ---------------------------------------------------------------------
// CORE-48.1

fn locking(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut controllers = Controllers::new(harness, 2);
    let mut before = Vec::new();
    let steps = locking_steps(&mut controllers, harness, &mut before, &mut evidence);
    if !before.is_empty() {
        for controller in controllers.iter_mut() {
            if let Err(AtdeccError::Harness(error)) =
                controller.lock_entity(harness, 0, DescriptorType::ENTITY, 0, true)
            {
                return Err(error);
            }
        }
        restore(&mut controllers[0], harness, &before)?;
    }
    conclude(steps, evidence)
}

fn locking_steps(
    controllers: &mut Controllers,
    harness: &mut dyn Harness,
    before: &mut Vec<(NamePlace, [u8; NAME_LENGTH])>,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    const PLACE: NamePlace = NamePlace::ENTITY_NAME;
    const LOCK: &str = "LOCK_ENTITY";
    controllers.entity(harness, 0)?;
    let holder = controllers[0].controller_id();
    let had = PLACE.get(&mut controllers[0], harness)?;
    let locked = match controllers[0].lock_entity(harness, 0, DescriptorType::ENTITY, 0, false) {
        Err(AtdeccError::NoResponse(_)) => return Err(fail("the DUT does not answer LOCK_ENTITY")),
        answer => answer?,
    };
    if locked.status == AemStatus::ENTITY_LOCKED || locked.status == AemStatus::ENTITY_ACQUIRED {
        return Err(inconclusive(format!(
            "another controller, {}, holds the DUT",
            ids(&owner(&locked.payload).into_iter().collect::<Vec<_>>())
        )));
    }
    before.push((PLACE, had));
    if !locked.succeeded() {
        return Err(fail(format!(
            "answered {LOCK} of its ENTITY with {}",
            status_name(locked.status)
        )));
    }
    evidence.push(note(
        locked.time,
        format!("controller {:016x} locks the DUT", holder.0),
    ));
    let mut misses = Vec::new();
    if owner(&locked.payload) != Some(holder) {
        misses.push(format!(
            "its SUCCESS to {LOCK} does not name the controller"
        ));
    }

    let refused = name_octets("tslan-cert refused");
    let answer = PLACE.set(&mut controllers[1], harness, refused)?;
    evidence.push(note(
        answer.time,
        format!(
            "SET_NAME from the second controller: {}",
            status_name(answer.status)
        ),
    ));
    if answer.status != AemStatus::ENTITY_LOCKED {
        misses.push(format!(
            "while locked, it answered another controller's SET_NAME with {}, not ENTITY_LOCKED",
            status_name(answer.status)
        ));
    }
    if PLACE.get(&mut controllers[1], harness)? != had {
        misses.push("while locked, it took another controller's SET_NAME".to_owned());
    }
    let answer = controllers[1].lock_entity(harness, 0, DescriptorType::ENTITY, 0, false)?;
    if answer.status != AemStatus::ENTITY_LOCKED {
        misses.push(format!(
            "while locked, it answered another controller's {LOCK} with {}, not ENTITY_LOCKED",
            status_name(answer.status)
        ));
    } else if owner(&answer.payload) != Some(holder) {
        misses.push(format!(
            "its ENTITY_LOCKED to another controller's {LOCK} does not name the one that holds it"
        ));
    }
    judge(&misses, harness.now(), evidence)?;

    let answer = PLACE.set(&mut controllers[0], harness, name_octets("tslan-cert lock"))?;
    if !answer.succeeded() {
        misses.push(format!(
            "it answered SET_NAME from the controller that holds the lock with {}",
            status_name(answer.status)
        ));
    }
    let answer = controllers[0].lock_entity(harness, 0, DescriptorType::CONFIGURATION, 0, false)?;
    if answer.status != AemStatus::NOT_SUPPORTED {
        misses.push(format!(
            "it answered {LOCK} of CONFIGURATION 0 with {}, not NOT_SUPPORTED",
            status_name(answer.status)
        ));
    }
    let answer = controllers[0].lock_entity(harness, 0, DescriptorType::ENTITY, 0, true)?;
    evidence.push(note(
        answer.time,
        format!("UNLOCK: {}", status_name(answer.status)),
    ));
    if !answer.succeeded() {
        misses.push(format!(
            "it answered UNLOCK from the controller that holds the lock with {}",
            status_name(answer.status)
        ));
    }
    let answer = PLACE.set(
        &mut controllers[1],
        harness,
        name_octets("tslan-cert unlocked"),
    )?;
    if !answer.succeeded() {
        misses.push(format!(
            "once unlocked, it answered another controller's SET_NAME with {}",
            status_name(answer.status)
        ));
    }
    evidence.push(note(
        harness.now(),
        "unchecked: changes by other means while it is locked, such as a front panel, and the \
         end of a lock by time or at a restart",
    ));
    judge(&misses, harness.now(), evidence)?;
    Ok("locked for one controller, refused another's changes, and let go on UNLOCK".to_owned())
}

// ---------------------------------------------------------------------
// CORE-49.1 and CORE-50.1

/// What the DUT answers ACQUIRE_ENTITY with, plain and persistent: `None`
/// for no answer. An entity that was acquired is released.
fn acquire(
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Steps<Vec<(&'static str, Option<AemStatus>)>> {
    const TARGET: DescriptorType = DescriptorType::ENTITY;
    let mut atdecc = Atdecc::new(harness);
    atdecc.entity(harness, 0)?;
    let mut answers = Vec::new();
    for (name, flags) in [
        ("ACQUIRE_ENTITY", 0),
        ("ACQUIRE_ENTITY with PERSISTENT", ACQUIRE_PERSISTENT),
    ] {
        let status = match atdecc.acquire_entity(harness, 0, TARGET, 0, flags) {
            Ok(answer) => Some(answer.status),
            Err(AtdeccError::NoResponse(_)) => None,
            Err(error) => return Err(error.into()),
        };
        evidence.push(note(
            harness.now(),
            format!(
                "{name}: {}",
                status.map_or_else(|| "no answer".to_owned(), status_name)
            ),
        ));
        if status == Some(AemStatus::SUCCESS)
            && let Err(AtdeccError::Harness(error)) =
                atdecc.acquire_entity(harness, 0, TARGET, 0, ACQUIRE_RELEASE)
        {
            return Err(error.into());
        }
        answers.push((name, status));
    }
    Ok(answers)
}

fn not_acquired(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = acquire(harness, &mut evidence).and_then(|answers| {
        let taken = answers
            .iter()
            .find(|(_, status)| *status == Some(AemStatus::SUCCESS));
        match taken {
            Some((name, _)) => Err(fail(format!("answered {name} with SUCCESS"))),
            None => Ok("cannot be acquired, plainly or persistently".to_owned()),
        }
    });
    conclude(steps, evidence)
}

fn acquire_not_supported(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = acquire(harness, &mut evidence).and_then(|answers| {
        let other = answers
            .iter()
            .find(|(_, status)| *status != Some(AemStatus::NOT_SUPPORTED));
        match other {
            Some((name, Some(status))) => Err(Stop::Judged(
                Verdict::Warn,
                format!(
                    "answered {name} with {}, not NOT_SUPPORTED",
                    status_name(*status)
                ),
            )),
            Some((name, None)) => Err(Stop::Judged(
                Verdict::Warn,
                format!("gave {name} no answer, not NOT_SUPPORTED"),
            )),
            None => Ok("answered ACQUIRE_ENTITY with NOT_SUPPORTED".to_owned()),
        }
    });
    conclude(steps, evidence)
}

// ---------------------------------------------------------------------
// CORE-51.1

/// How many controllers each AVB interface must be able to register.
const LEAST_REGISTERED: usize = 16;

/// How many the tester registers at most, looking for NO_RESOURCES.
const MOST_REGISTERED: u16 = 64;

/// How long a notification may take.
const NOTICE: Nanos = SECOND;

fn registrations(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut controllers = Controllers::new(harness, MOST_REGISTERED + 1);
    let mut before = Vec::new();
    let steps = registration_steps(&mut controllers, harness, pics, &mut before, &mut evidence);
    if !before.is_empty() {
        for controller in controllers.iter_mut() {
            deregister(controller, harness)?;
        }
        restore(
            &mut controllers[usize::from(MOST_REGISTERED)],
            harness,
            &before,
        )?;
    }
    conclude(steps, evidence)
}

/// Takes every controller the suites register off the DUT's list, so that
/// none left over from another test holds a place.
fn clear_registrations(controllers: &mut Controllers, harness: &mut dyn Harness) -> Steps<()> {
    let entity = controllers.entity(harness, 0)?;
    for controller in controllers.iter_mut() {
        deregister(controller, harness)?;
    }
    let mut silent = Controllers::silent(harness, 2);
    silent.assume_entity(0, entity);
    for controller in silent.iter_mut() {
        deregister(controller, harness)?;
    }
    let own = Atdecc::new(harness).controller_id();
    for id in [own, COMMANDER, OBSERVER] {
        let mut controller = Atdecc::new(harness).with_controller(id);
        controller.assume_entity(0, entity);
        deregister(&mut controller, harness)?;
    }
    Ok(())
}

fn registration_steps(
    controllers: &mut Controllers,
    harness: &mut dyn Harness,
    pics: &Pics,
    before: &mut Vec<(NamePlace, [u8; NAME_LENGTH])>,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    const PLACE: NamePlace = NamePlace::ENTITY_NAME;
    let changer = usize::from(MOST_REGISTERED);
    let entity = controllers.entity(harness, 0)?;
    let had = PLACE.get(&mut controllers[changer], harness)?;
    before.push((PLACE, had));
    clear_registrations(controllers, harness)?;

    let mut registered = Vec::new();
    let mut full = false;
    for number in 0..changer {
        match controllers[number].register_unsolicited(harness, 0) {
            Ok(()) => registered.push(controllers[number].controller_id()),
            Err(AtdeccError::Harness(error)) => return Err(error.into()),
            Err(AtdeccError::Refused { status, .. })
                if AemStatus(status) == AemStatus::NO_RESOURCES =>
            {
                full = true;
                break;
            }
            Err(error) => {
                return Err(fail(format!(
                    "registered {} controllers, and for the next, {error}, where NO_RESOURCES \
                     says that it can register no more",
                    registered.len()
                )));
            }
        }
    }
    let count = registered.len();
    evidence.push(note(
        harness.now(),
        if full {
            format!("registered {count} controllers, and then answered NO_RESOURCES")
        } else {
            format!("registered {count} controllers, where tslan-cert stops")
        },
    ));
    if count < LEAST_REGISTERED {
        return Err(fail(format!(
            "registered {count} controllers for unsolicited notifications, not \
             {LEAST_REGISTERED}, before NO_RESOURCES"
        )));
    }
    let first = name_octets("tslan-cert registered");
    PLACE.change(&mut controllers[changer], harness, first)?;
    let until = harness.now() + NOTICE;
    let told = collect_unsolicited(harness, 0, until, entity.id, &registered)?;
    let untold: Vec<EntityId> = registered
        .iter()
        .zip(&told)
        .filter(|(_, notifications)| !told_of(notifications, &first))
        .map(|(id, _)| *id)
        .collect();
    if !untold.is_empty() {
        return Err(fail(format!(
            "answered {count} registrations with SUCCESS, and told {} of them nothing of a \
             changed name: {}",
            untold.len(),
            ids(&untold)
        )));
    }
    if restart::restartable(pics.restart).is_some() {
        evidence.push(note(
            harness.now(),
            "unchecked: registrations over a restart, as the PICS gives no way to restart the DUT",
        ));
        return Ok(format!("registered {count} controllers and told each"));
    }

    restart_and_note(&mut controllers[changer], harness, pics, evidence)?;
    let second = name_octets("tslan-cert restarted");
    PLACE.change(&mut controllers[changer], harness, second)?;
    let until = harness.now() + NOTICE;
    let told = collect_unsolicited(harness, 0, until, entity.id, &registered)?;
    let kept: Vec<EntityId> = registered
        .iter()
        .zip(&told)
        .filter(|(_, notifications)| !notifications.is_empty())
        .map(|(id, _)| *id)
        .collect();
    if !kept.is_empty() {
        return Err(fail(format!(
            "kept {} registrations over a restart: {}",
            kept.len(),
            ids(&kept)
        )));
    }
    Ok(format!(
        "registered {count} controllers, told each, and kept none over a restart"
    ))
}

// ---------------------------------------------------------------------
// CORE-52.1

/// What the entity sent one controller unasked: its AEM notifications, and
/// how many vendor-unique ones came before each.
#[derive(Debug, Clone, Default)]
struct Inbox {
    notifications: Vec<(Unsolicited, usize)>,
    vendor_unique: usize,
}

impl Inbox {
    /// Takes a frame `entity` sent `controller` unasked. Each vendor-unique
    /// response is one, as this test sends no such command.
    fn take(&mut self, received: &Received, entity: EntityId, controller: EntityId) {
        if let Some(notification) = unsolicited(received) {
            if notification.entity == entity && notification.controller == controller {
                self.notifications.push((notification, self.vendor_unique));
            }
            return;
        }
        if received.frame.ethertype == ETHERTYPE
            && let Ok((header, _)) = AecpHeader::decode(&received.frame.payload)
            && header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE
            && header.target_entity_id == entity
            && header.controller_entity_id == controller
        {
            self.vendor_unique += 1;
        }
    }

    /// The first two sequence IDs that do not follow on, if there are any.
    /// Vendor-unique notifications may or may not be in the same sequence.
    fn gap(&self) -> Option<(u16, u16)> {
        self.notifications.windows(2).find_map(|pair| {
            let (before, others_before) = &pair[0];
            let (after, others_after) = &pair[1];
            let step = usize::from(after.sequence_id.wrapping_sub(before.sequence_id));
            let most = 1 + others_after - others_before;
            (!(1..=most).contains(&step)).then_some((before.sequence_id, after.sequence_id))
        })
    }

    fn told_name(&self, name: &[u8; NAME_LENGTH]) -> bool {
        self.notifications.iter().any(|(notification, _)| {
            notified_name(notification, NamePlace::ENTITY_NAME) == Some(*name)
        })
    }
}

/// Gives each inbox the frames for its controller that arrive by `until`.
fn fill(
    inboxes: &mut [(EntityId, Inbox)],
    harness: &mut dyn Harness,
    entity: EntityId,
    until: Nanos,
) -> Result<(), HarnessError> {
    while let Some((_, received)) = harness.receive(until)? {
        for (controller, inbox) in inboxes.iter_mut() {
            inbox.take(&received, entity, *controller);
        }
    }
    Ok(())
}

fn notifications(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut controllers = Controllers::new(harness, 3);
    let mut before = Vec::new();
    let steps = notification_steps(&mut controllers, harness, pics, &mut before, &mut evidence);
    if !before.is_empty() {
        for controller in controllers.iter_mut() {
            deregister(controller, harness)?;
        }
        restore(&mut controllers[2], harness, &before)?;
    }
    conclude(steps, evidence)
}

fn notification_steps(
    controllers: &mut Controllers,
    harness: &mut dyn Harness,
    pics: &Pics,
    before: &mut Vec<(NamePlace, [u8; NAME_LENGTH])>,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    const PLACE: NamePlace = NamePlace::ENTITY_NAME;
    const CHANGER: usize = 2;
    let entity = controllers.entity(harness, 0)?;
    let had = PLACE.get(&mut controllers[CHANGER], harness)?;
    before.push((PLACE, had));
    for controller in controllers.iter_mut() {
        controller.register_unsolicited(harness, 0)?;
    }
    let mut inboxes: Vec<(EntityId, Inbox)> = controllers
        .ids()
        .into_iter()
        .map(|id| (id, Inbox::default()))
        .collect();
    let mut misses = Vec::new();
    for text in ["tslan-cert first change", "tslan-cert second change"] {
        let name = name_octets(text);
        let changed = PLACE.change(&mut controllers[CHANGER], harness, name)?;
        evidence.push(note(
            changed,
            format!(
                "a registered controller sets the entity name to {}",
                shown(&name)
            ),
        ));
        fill(&mut inboxes, harness, entity.id, changed + NOTICE)?;
        for (number, (id, inbox)) in inboxes.iter().enumerate() {
            let told = inbox.told_name(&name);
            if number == CHANGER && told {
                misses.push(format!(
                    "it sent controller {:016x} a notification of its own SET_NAME",
                    id.0
                ));
            } else if number != CHANGER && !told {
                misses.push(format!(
                    "it sent registered controller {:016x} no unsolicited SET_NAME within 1 s of \
                     another controller's",
                    id.0
                ));
            }
        }
    }
    let binds = stream_listeners(pics).is_none();
    if binds {
        bind_told(
            &mut controllers[CHANGER],
            harness,
            pics,
            entity.id,
            &mut inboxes,
            &mut misses,
            evidence,
        )?;
    }
    for (id, inbox) in &inboxes {
        if let Some((earlier, later)) = inbox.gap() {
            misses.push(format!(
                "its notifications to controller {:016x} have sequence IDs {earlier} and then \
                 {later}",
                id.0
            ));
        }
        evidence.push(note(
            harness.now(),
            format!(
                "controller {:016x} was sent {} notifications",
                id.0,
                inbox.notifications.len()
            ),
        ));
    }
    judge(&misses, harness.now(), evidence)?;
    Ok(format!(
        "told each registered controller but the one that made the change{}, in a sequence of its \
         own",
        if binds { ", and all of a binding" } else { "" }
    ))
}

/// Binds a stream input with CONNECT_RX, and checks that every registered
/// controller is told with GET_STREAM_INFO. A DUT that does not take the
/// binding leaves this unchecked.
fn bind_told(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    dut: EntityId,
    inboxes: &mut [(EntityId, Inbox)],
    misses: &mut Vec<String>,
    evidence: &mut Vec<Evidence>,
) -> Steps<()> {
    /// How long CONNECT_RX has to be answered (IEEE 1722.1-2021, 8.2.2).
    const ANSWER: Nanos = 4500 * MILLISECOND;
    let input = input_to_bind(atdecc, harness, pics);
    let mut peer = neighbor(harness, pics);
    let vlan = class_domain(SrClass::A).vlan_id;
    let stream = tester_stream(&peer, atdecc, harness, pics, input, vlan);
    peer.add_stream(harness.now(), stream, true);
    let command = Acmpdu::command(
        AcmpMessageType::CONNECT_RX_COMMAND,
        peer.entity(),
        (peer.entity(), 0),
        (dut, input),
        0,
    );
    let sent_from: Vec<usize> = inboxes
        .iter()
        .map(|(_, inbox)| inbox.notifications.len())
        .collect();
    let sequence = peer.send_acmp(harness, command)?;
    let mut answer = None;
    let deadline = harness.now() + ANSWER;
    peer.run_until(harness, deadline, &mut |event| match event {
        SrpEvent::Acmp { pdu, time }
            if pdu.message_type == AcmpMessageType::CONNECT_RX_RESPONSE
                && pdu.sequence_id == sequence =>
        {
            answer = Some((pdu.status, *time));
            Control::Stop
        }
        event => take_into(inboxes, event, dut),
    })?;
    let bound = match answer {
        Some((AcmpStatus::SUCCESS, time)) => time,
        other => {
            tidy_input(&mut peer, harness, dut, input)?;
            return Err(inconclusive(match other {
                Some((status, _)) => format!("the DUT refused CONNECT_RX with status {}", status.0),
                None => "the DUT did not answer CONNECT_RX".to_owned(),
            }));
        }
    };
    evidence.push(note(
        bound,
        format!("bound the DUT's stream input {input} with CONNECT_RX"),
    ));
    peer.run_until(harness, bound + NOTICE, &mut |event| {
        take_into(inboxes, event, dut)
    })?;
    for ((id, inbox), from) in inboxes.iter().zip(sent_from) {
        let told = inbox.notifications[from..].iter().any(|(notification, _)| {
            notification.command_type == AemCommandType::GET_STREAM_INFO
                && StreamInfo::decode(&notification.payload).is_ok_and(|info| {
                    (info.descriptor_type, info.index) == (DescriptorType::STREAM_INPUT, input)
                })
        });
        if !told {
            misses.push(format!(
                "it sent registered controller {:016x} no unsolicited GET_STREAM_INFO within 1 s \
                 of its stream input {input} being bound",
                id.0
            ));
        }
    }
    tidy_input(&mut peer, harness, dut, input)?;
    Ok(())
}

/// Gives the inboxes a frame the peer passes on.
fn take_into(inboxes: &mut [(EntityId, Inbox)], event: &SrpEvent, entity: EntityId) -> Control {
    if let SrpEvent::Other { received } = event {
        for (controller, inbox) in inboxes.iter_mut() {
            inbox.take(received, entity, *controller);
        }
    }
    Control::Continue
}

// ---------------------------------------------------------------------
// CORE-53.1

/// How long after its last command a controller is to be asked, with 1 s
/// of slack each way.
const EARLIEST_ASK: Nanos = 29 * SECOND;
const LATEST_ASK: Nanos = 61 * SECOND;

/// How long the DUT has to remove a controller that does not answer.
const REMOVED_WITHIN: Nanos = 3 * SECOND;

fn silent_controller(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let mut silent = Controllers::silent(harness, 2);
    let mut changer = Controllers::new(harness, 1);
    let mut before = Vec::new();
    let steps = silent_steps(
        &mut silent,
        &mut changer[0],
        harness,
        &mut before,
        &mut evidence,
    );
    if !before.is_empty() {
        for controller in silent.iter_mut() {
            deregister(controller, harness)?;
        }
        restore(&mut changer[0], harness, &before)?;
    }
    conclude(steps, evidence)
}

/// The controller a frame asks CONTROLLER_AVAILABLE of, if it does.
fn asked_available(received: &Received, entity: EntityId) -> Option<EntityId> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let command = AemPdu::decode(&received.frame.payload).ok()?;
    let asks = command.header.message_type == AecpMessageType::AEM_COMMAND
        && command.command_type == AemCommandType::CONTROLLER_AVAILABLE
        && command.header.controller_entity_id == entity;
    asks.then_some(command.header.target_entity_id)
}

/// Answers a CONTROLLER_AVAILABLE with SUCCESS.
fn answer_available(harness: &mut dyn Harness, received: &Received) -> Result<(), HarnessError> {
    let Ok(command) = AemPdu::decode(&received.frame.payload) else {
        return Ok(());
    };
    let mut payload = vec![0; AecpHeader::LEN + 2 + command.payload.len()];
    let Ok(length) = aem::encode_response(&command, AemStatus::SUCCESS, &mut payload) else {
        return Ok(());
    };
    payload.truncate(length);
    let source = harness.mac(0);
    harness.send(
        0,
        &Frame {
            destination: received.frame.source,
            source,
            ethertype: ETHERTYPE,
            payload,
        },
    )?;
    Ok(())
}

/// Receives until `until`, or until `done`, answering for the first of
/// two controllers, and logs when each was first asked.
fn watch_asks(
    harness: &mut dyn Harness,
    entity: EntityId,
    controllers: [EntityId; 2],
    asked: &mut [Option<Nanos>; 2],
    until: Nanos,
    done: impl Fn(&[Option<Nanos>; 2]) -> bool,
) -> Result<(), HarnessError> {
    while !done(asked) {
        let Some((_, received)) = harness.receive(until)? else {
            break;
        };
        let Some(controller) = asked_available(&received, entity) else {
            continue;
        };
        if controller == controllers[0] {
            answer_available(harness, &received)?;
        }
        if let Some(slot) = controllers.iter().position(|known| *known == controller) {
            asked[slot].get_or_insert(received.time);
        }
    }
    Ok(())
}

fn silent_steps(
    silent: &mut Controllers,
    changer: &mut Atdecc,
    harness: &mut dyn Harness,
    before: &mut Vec<(NamePlace, [u8; NAME_LENGTH])>,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    const PLACE: NamePlace = NamePlace::ENTITY_NAME;
    let entity = silent.entity(harness, 0)?;
    changer.assume_entity(0, entity);
    let had = PLACE.get(changer, harness)?;
    before.push((PLACE, had));
    let mut heard = [0; 2];
    for (controller, time) in silent.iter_mut().zip(&mut heard) {
        controller.register_unsolicited(harness, 0)?;
        *time = harness.now();
    }
    let controllers = [silent[0].controller_id(), silent[1].controller_id()];
    let mut asked = [None; 2];
    let until = heard[1] + LATEST_ASK;
    watch_asks(
        harness,
        entity.id,
        controllers,
        &mut asked,
        until,
        |asked| asked.iter().all(Option::is_some),
    )?;
    let mut waits = Vec::new();
    for ((id, asked), heard) in controllers.iter().zip(asked).zip(heard) {
        let Some(time) = asked else {
            return Err(fail(format!(
                "sent registered controller {:016x} no CONTROLLER_AVAILABLE in the {:.0} s after \
                 its last command",
                id.0,
                milliseconds(harness.now() - heard) / 1000.0
            )));
        };
        let wait = time - heard;
        let seconds = milliseconds(wait) / 1000.0;
        evidence.push(note(
            time,
            format!(
                "CONTROLLER_AVAILABLE to controller {:016x}, {seconds:.1} s after its last \
                 command",
                id.0
            ),
        ));
        if !(EARLIEST_ASK..=LATEST_ASK).contains(&wait) {
            return Err(fail(format!(
                "sent CONTROLLER_AVAILABLE {seconds:.1} s after a controller's last command, not \
                 30 s to 60 s"
            )));
        }
        waits.push(seconds);
    }
    let unanswered = asked[1].unwrap_or(heard[1]);
    watch_asks(
        harness,
        entity.id,
        controllers,
        &mut asked,
        unanswered + REMOVED_WITHIN,
        |_| false,
    )?;
    let name = name_octets("tslan-cert after silence");
    PLACE.change(changer, harness, name)?;
    let until = harness.now() + NOTICE;
    let told = collect_unsolicited(harness, 0, until, entity.id, &controllers)?;
    if !told_of(&told[0], &name) {
        return Err(fail(format!(
            "removed controller {:016x}, which answered CONTROLLER_AVAILABLE: a changed name did \
             not reach it",
            controllers[0].0
        )));
    }
    if !told[1].is_empty() {
        return Err(fail(format!(
            "kept controller {:016x}, which left CONTROLLER_AVAILABLE unanswered: a changed name \
             reached it {} s later",
            controllers[1].0,
            REMOVED_WITHIN / SECOND
        )));
    }
    Ok(format!(
        "sent CONTROLLER_AVAILABLE {:.0} s after a controller's last command, kept the one that \
         answered and removed the one that did not",
        waits[0]
    ))
}

// ---------------------------------------------------------------------
// CORE-54.1

fn commands(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = commands_steps(harness, pics, &mut evidence);
    conclude(steps, evidence)
}

/// The commands sent and what was wrong with their answers.
#[derive(Default)]
struct Answers {
    sent: usize,
    misses: Vec<String>,
}

impl Answers {
    /// Judges an answer to a command that is to get one of `wanted`.
    fn status(
        &mut self,
        command: String,
        answer: Result<AemAnswer, AtdeccError>,
        wanted: &[AemStatus],
    ) -> Steps<()> {
        self.sent += 1;
        match answer {
            Ok(answer) if wanted.contains(&answer.status) => {}
            Ok(answer) if answer.status == AemStatus::ENTITY_LOCKED => {
                return Err(inconclusive("another controller holds the DUT's lock"));
            }
            Ok(answer) => self.misses.push(format!(
                "it answered {command} with {}, not {}",
                status_name(answer.status),
                wanted
                    .iter()
                    .copied()
                    .map(status_name)
                    .collect::<Vec<_>>()
                    .join(" or ")
            )),
            Err(AtdeccError::Harness(error)) => return Err(error.into()),
            Err(AtdeccError::NoResponse(_)) => {
                self.misses.push(format!("it gave {command} no answer"));
            }
            Err(error) => self.misses.push(format!("{command}: {error}")),
        }
        Ok(())
    }

    /// Judges a command that reads something: what it read, if it did.
    fn read<T>(&mut self, command: String, answer: Result<T, AtdeccError>) -> Steps<Option<T>> {
        self.sent += 1;
        match answer {
            Ok(value) => Ok(Some(value)),
            Err(AtdeccError::Harness(error)) => Err(error.into()),
            Err(AtdeccError::NoResponse(_)) => {
                self.misses.push(format!("it gave {command} no answer"));
                Ok(None)
            }
            Err(error) => {
                self.misses.push(format!("{command}: {error}"));
                Ok(None)
            }
        }
    }
}

fn commands_steps(
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    let mut atdecc = Atdecc::new(harness);
    atdecc.entity(harness, 0)?;
    let mut answers = Answers::default();
    let available = atdecc.entity_available(harness, 0);
    if let Ok(answer) = &available
        && let Some(holder) = Availability::decode(&answer.payload)
        && holder.flags & Availability::ENTITY_LOCKED != 0
    {
        return Err(inconclusive(format!(
            "another controller, {:016x}, holds the DUT's lock",
            holder.locked_by.0
        )));
    }
    answers.status(
        "ENTITY_AVAILABLE".to_owned(),
        available,
        &[AemStatus::SUCCESS],
    )?;
    let model = read_model(&mut atdecc, harness, 0)?;
    answers.sent += model.iter().count() + model.failed.len();
    answers.misses.extend(
        model
            .failed
            .iter()
            .map(|failed| format!("READ_DESCRIPTOR of {}: {}", failed.key, failed.error)),
    );
    let configuration = answers
        .read(
            "GET_CONFIGURATION".to_owned(),
            atdecc.configuration(harness, 0),
        )?
        .unwrap_or(0);
    idle_commands(
        &mut atdecc,
        harness,
        pics,
        &model,
        configuration,
        &mut answers,
    )?;
    evidence.push(note(
        harness.now(),
        format!("sent {} commands with no stream started", answers.sent),
    ));
    judge(&answers.misses, harness.now(), evidence)?;
    if model.cut_short {
        return Err(inconclusive(
            "the DUT counts more descriptors than tslan-cert reads",
        ));
    }

    let streams = stream_talkers(pics).is_none();
    if streams {
        while_streaming(
            &mut atdecc,
            harness,
            pics,
            configuration,
            &mut answers,
            evidence,
        )?;
    } else {
        evidence.push(note(
            harness.now(),
            "unchecked: commands while a stream output streams, as the PICS lists none that \
             tslan-cert can start",
        ));
    }
    let binds = stream_listeners(pics).is_none();
    if binds {
        while_bound(
            &mut atdecc,
            harness,
            pics,
            configuration,
            &mut answers,
            evidence,
        )?;
    } else {
        evidence.push(note(
            harness.now(),
            "unchecked: commands while a stream input is bound, as the PICS lists none that \
             tslan-cert can bind",
        ));
    }
    judge(&answers.misses, harness.now(), evidence)?;
    Ok(format!(
        "answered {} commands as AVB Core §5.4 says{}",
        answers.sent,
        match (streams, binds) {
            (true, true) => ", also while streaming and while bound",
            (true, false) => ", also while streaming",
            (false, true) => ", also while bound",
            (false, false) => "",
        }
    ))
}

/// Sends every command of AVB Core §5.4 but READ_DESCRIPTOR,
/// ENTITY_AVAILABLE and GET_CONFIGURATION, with no stream the tester
/// started. A stream already in use may refuse SET_CONFIGURATION and
/// SET_MAX_TRANSIT_TIME.
fn idle_commands(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    model: &EntityModel,
    configuration: u16,
    answers: &mut Answers,
) -> Steps<()> {
    const DONE: &[AemStatus] = &[AemStatus::SUCCESS];
    const MAY_RUN: &[AemStatus] = &[AemStatus::SUCCESS, AemStatus::STREAM_IS_RUNNING];
    let indices = |descriptor_type| -> Vec<u16> {
        model
            .descriptors(configuration, descriptor_type)
            .map(|(index, _)| index)
            .collect()
    };
    let mut in_use = pics.streams.statically_provisioned;
    for descriptor_type in [DescriptorType::STREAM_INPUT, DescriptorType::STREAM_OUTPUT] {
        for index in indices(descriptor_type) {
            let info = answers.read(
                format!("GET_STREAM_INFO of {descriptor_type:?} {index}"),
                atdecc.stream_info(harness, 0, descriptor_type, index),
            )?;
            in_use |= info.is_some_and(|info| info.bound());
        }
    }
    let settable = if in_use { MAY_RUN } else { DONE };
    answers.status(
        format!("SET_CONFIGURATION to {configuration}"),
        atdecc.set_configuration(harness, 0, configuration),
        settable,
    )?;
    let mut places = vec![NamePlace::ENTITY_NAME, NamePlace::GROUP_NAME];
    places.extend(
        model
            .iter()
            .map(|(key, _)| key)
            .filter(|key| {
                key.descriptor_type.has_object_name() && key.descriptor_type.name().is_some()
            })
            .map(NamePlace::of),
    );
    for place in places {
        let name = answers.read(
            format!("GET_NAME of {}", place.describe()),
            place.get(atdecc, harness),
        )?;
        if let Some(name) = name {
            answers.status(
                format!("SET_NAME of {}", place.describe()),
                place.set(atdecc, harness, name),
                DONE,
            )?;
        }
    }
    let domains = indices(DescriptorType::CLOCK_DOMAIN);
    for domain in &domains {
        let source = answers.read(
            format!("GET_CLOCK_SOURCE of CLOCK_DOMAIN {domain}"),
            atdecc.clock_source(harness, 0, *domain),
        )?;
        if let Some(source) = source {
            answers.status(
                format!("SET_CLOCK_SOURCE of CLOCK_DOMAIN {domain} to {source}"),
                atdecc.set_clock_source(harness, 0, *domain, source),
                DONE,
            )?;
        }
    }
    for output in indices(DescriptorType::STREAM_OUTPUT) {
        for (start, command) in [(true, "START_STREAMING"), (false, "STOP_STREAMING")] {
            answers.status(
                format!("{command} of STREAM_OUTPUT {output}"),
                atdecc.set_streaming(harness, 0, DescriptorType::STREAM_OUTPUT, output, start),
                &[AemStatus::NOT_SUPPORTED],
            )?;
        }
        let transit_time = answers.read(
            format!("GET_MAX_TRANSIT_TIME of STREAM_OUTPUT {output}"),
            atdecc.max_transit_time(harness, 0, output),
        )?;
        if let Some(transit_time) = transit_time {
            answers.status(
                format!("SET_MAX_TRANSIT_TIME of STREAM_OUTPUT {output}"),
                atdecc.set_max_transit_time(harness, 0, output, transit_time),
                settable,
            )?;
        }
    }
    for interface in indices(DescriptorType::AVB_INTERFACE) {
        answers.read(
            format!("GET_AVB_INFO of AVB_INTERFACE {interface}"),
            atdecc.avb_info_of(harness, 0, interface),
        )?;
        answers.read(
            format!("GET_AS_PATH of AVB_INTERFACE {interface}"),
            atdecc.as_path(harness, 0, interface),
        )?;
    }
    for descriptor_type in [
        DescriptorType::AVB_INTERFACE,
        DescriptorType::CLOCK_DOMAIN,
        DescriptorType::STREAM_INPUT,
        DescriptorType::STREAM_OUTPUT,
    ] {
        for index in indices(descriptor_type) {
            answers.read(
                format!("GET_COUNTERS of {descriptor_type:?} {index}"),
                atdecc.counters(harness, 0, descriptor_type, index),
            )?;
        }
    }
    dynamic_info(atdecc, harness, configuration, &domains, answers)
}

/// Asks GET_DYNAMIC_INFO for the entity name and each clock domain's
/// source, which must all be in the answer.
fn dynamic_info(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    configuration: u16,
    domains: &[u16],
    answers: &mut Answers,
) -> Steps<()> {
    let mut queries = vec![DynamicQuery::Name {
        descriptor_type: DescriptorType::ENTITY,
        index: 0,
        name_index: 0,
    }];
    queries.extend(
        domains
            .iter()
            .take(1)
            .map(|domain| DynamicQuery::ClockSource { domain: *domain }),
    );
    let infos = answers.read(
        "GET_DYNAMIC_INFO".to_owned(),
        atdecc.dynamic_info(harness, 0, configuration, &queries),
    )?;
    for query in queries.iter().filter(|_| infos.is_some()) {
        let answered = infos.iter().flatten().any(|info| {
            info.command_type == query.command_type() && info.status == AemStatus::SUCCESS
        });
        if !answered {
            answers.misses.push(format!(
                "its answer to GET_DYNAMIC_INFO has no {:?} with SUCCESS",
                query.command_type()
            ));
        }
    }
    Ok(())
}

/// What ends a part that needs a stream the DUT did not give.
fn stopped(outcome: Outcome) -> Stop {
    Stop::Judged(outcome.verdict, outcome.summary)
}

/// Has the DUT stream output 0 to the tester, and checks what it then
/// refuses.
fn while_streaming(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    configuration: u16,
    answers: &mut Answers,
    evidence: &mut Vec<Evidence>,
) -> Steps<()> {
    const RUNNING: &[AemStatus] = &[AemStatus::STREAM_IS_RUNNING];
    let dut = dut_entity(atdecc, harness).map_err(stopped)?;
    let mut peer = neighbor(harness, pics);
    let mut run = |peer: &mut SrpPeer, harness: &mut dyn Harness| -> Steps<()> {
        start_dut_stream(peer, harness, dut, evidence)?.map_err(stopped)?;
        let transit_time = atdecc.max_transit_time(harness, 0, 0)?;
        answers.status(
            format!("SET_CONFIGURATION to {configuration}, while it streams,"),
            atdecc.set_configuration(harness, 0, configuration),
            RUNNING,
        )?;
        answers.status(
            "SET_MAX_TRANSIT_TIME of STREAM_OUTPUT 0, while it streams,".to_owned(),
            atdecc.set_max_transit_time(harness, 0, 0, transit_time),
            RUNNING,
        )
    };
    let steps = run(&mut peer, harness);
    tidy_talker(&mut peer, harness, dut)?;
    steps
}

/// Binds a stream input of the DUT to the tester's stream, and checks
/// what it then refuses, and that it stops and starts the input.
fn while_bound(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    configuration: u16,
    answers: &mut Answers,
    evidence: &mut Vec<Evidence>,
) -> Steps<()> {
    let dut = dut_entity(atdecc, harness).map_err(stopped)?;
    let input = input_to_bind(atdecc, harness, pics);
    let mut peer = neighbor(harness, pics);
    let vlan = class_domain(SrClass::A).vlan_id;
    let stream = tester_stream(&peer, atdecc, harness, pics, input, vlan);
    peer.add_stream(harness.now(), stream, true);
    let mut run = |peer: &mut SrpPeer, harness: &mut dyn Harness| -> Steps<()> {
        bind_input(peer, harness, dut, input, evidence)?.map_err(stopped)?;
        answers.status(
            format!("SET_CONFIGURATION to {configuration}, with a stream input bound,"),
            atdecc.set_configuration(harness, 0, configuration),
            &[AemStatus::STREAM_IS_RUNNING],
        )?;
        for (start, command) in [(false, "STOP_STREAMING"), (true, "START_STREAMING")] {
            answers.status(
                format!("{command} of STREAM_INPUT {input}, which is bound,"),
                atdecc.set_streaming(harness, 0, DescriptorType::STREAM_INPUT, input, start),
                &[AemStatus::SUCCESS],
            )?;
        }
        Ok(())
    };
    let steps = run(&mut peer, harness);
    tidy_input(&mut peer, harness, dut, input)?;
    steps
}

// ---------------------------------------------------------------------
// CORE-55.1

fn profiles(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut evidence = Vec::new();
    let steps = profiles_steps(harness, pics, &mut evidence);
    conclude(steps, evidence)
}

/// Sends GET_PROFILES of a descriptor, twice if the first goes
/// unanswered, and gives the answer.
fn get_profiles(
    controller: &mut voice::Controller,
    harness: &mut dyn Harness,
    entity: &Entity,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Option<voice::Answer>, HarnessError> {
    const WAIT: Nanos = 250 * MILLISECOND;
    const TRIES: usize = 2;
    let command = profiles_query::command(descriptor_type, index);
    for _ in 0..TRIES {
        let exchange = controller.vendor_unique(
            harness,
            0,
            entity,
            profiles_query::PROTOCOL_ID,
            &command,
            WAIT,
        )?;
        if let Some(answer) = exchange.last() {
            return Ok(Some(answer.clone()));
        }
    }
    Ok(None)
}

/// The profiles the DUT lists.
fn listed_profiles(
    controller: &mut voice::Controller,
    harness: &mut dyn Harness,
    entity: &Entity,
) -> Steps<Profiles> {
    let answer = get_profiles(controller, harness, entity, DescriptorType::ENTITY, 0)?
        .ok_or_else(|| fail("the DUT gave GET_PROFILES no answer"))?;
    if answer.status() != AemStatus::SUCCESS.0 {
        return Err(fail(format!(
            "the DUT answered GET_PROFILES with {}",
            answer.status_name()
        )));
    }
    Profiles::decode(&answer.payload).map_err(fail)
}

fn profiles_steps(
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Steps<String> {
    let entity = Atdecc::new(harness).entity(harness, 0)?;
    let mut controller = voice::Controller::new(COMMANDER, 0x5501);
    let listed = listed_profiles(&mut controller, harness, &entity)?;
    let names: Vec<String> = listed.entries.iter().map(Entry::to_string).collect();
    let names = if names.is_empty() {
        "no profile".to_owned()
    } else {
        names.join(", ")
    };
    evidence.push(note(harness.now(), format!("GET_PROFILES lists {names}")));
    let mut misses = profile_misses(&listed, pics);
    for (descriptor_type, index) in [
        (DescriptorType::ENTITY, 1),
        (DescriptorType::CONFIGURATION, 0),
    ] {
        let answer = get_profiles(&mut controller, harness, &entity, descriptor_type, index)?;
        let answered = answer.map(|answer| AemStatus(answer.status()));
        if answered != Some(AemStatus::NO_SUCH_DESCRIPTOR) {
            misses.push(format!(
                "it gave GET_PROFILES of {descriptor_type:?} {index} {}, not \
                 NO_SUCH_DESCRIPTOR",
                answered.map_or_else(|| "no answer".to_owned(), status_name)
            ));
        }
    }
    if listed_profiles(&mut controller, harness, &entity)? != listed {
        misses.push("its answer to GET_PROFILES changed while it ran".to_owned());
    }
    judge(&misses, harness.now(), evidence)?;
    let unclaimed: Vec<String> = unclaimed(&listed, pics)
        .iter()
        .map(Entry::to_string)
        .collect();
    if !unclaimed.is_empty() {
        return Err(inconclusive(format!(
            "the DUT lists {}, which the PICS does not claim, so no test here shows that it \
             meets it",
            unclaimed.join(", ")
        )));
    }
    Ok(format!("lists {names}, as the PICS claims"))
}

/// The entries of profiles the PICS does not claim.
fn unclaimed(listed: &Profiles, pics: &Pics) -> Vec<Entry> {
    let claimed =
        |entry: &Entry| profiles_query::key(entry.profile).is_some_and(|key| pics.claims(key));
    listed
        .entries
        .iter()
        .copied()
        .filter(|entry| !claimed(entry))
        .collect()
}

/// Whether a profile has only the roles of AVB Core, so that an entry for
/// it flags one of them at least.
fn has_core_roles_only(key: &str) -> bool {
    [
        "avb_core",
        "avb_lite",
        "audio_basic",
        "audio_extended",
        "video_basic",
        "video_extended",
    ]
    .contains(&key)
}

/// What is wrong with the profiles a DUT lists, against its PICS.
fn profile_misses(listed: &Profiles, pics: &Pics) -> Vec<String> {
    let mut misses = Vec::new();
    match listed.protocol_version {
        0 => misses.push("its protocol_version is 0".to_owned()),
        profiles_query::PROTOCOL_VERSION => {
            if listed.entry_length != profiles_query::ENTRY_LENGTH {
                misses.push(format!(
                    "its entry_length is {} in protocol_version 1, not {}",
                    listed.entry_length,
                    profiles_query::ENTRY_LENGTH
                ));
            }
            if listed.reserved != 0 {
                misses.push("its reserved octet is not 0".to_owned());
            }
            for entry in &listed.entries {
                if entry.flags & flags::RESERVED != 0 {
                    misses.push(format!(
                        "the flags of {entry} are {:#04x}, with a bit from 4 to 6 set",
                        entry.flags
                    ));
                }
            }
        }
        _ => {}
    }
    for pair in listed.entries.windows(2) {
        if pair[0].profile == pair[1].profile {
            misses.push(format!("it lists {} twice", pair[1]));
        } else if pair[0].profile > pair[1].profile {
            misses.push(format!(
                "it lists {} after {}, not in ascending order of profile number",
                pair[1], pair[0]
            ));
        }
    }
    let roles = profiles_query::role_flags(pics);
    for claim in &pics.profiles {
        let Some(wanted) = Entry::of(claim, roles) else {
            continue;
        };
        let Some(entry) = listed
            .entries
            .iter()
            .find(|entry| entry.profile == wanted.profile)
        else {
            misses.push(format!(
                "it does not list {}, which the PICS claims",
                claim.key
            ));
            continue;
        };
        if entry.version() != wanted.version() {
            misses.push(format!(
                "it lists {} at version {}, and the PICS claims {}",
                claim.key,
                entry.version(),
                claim.version
            ));
        }
        let extra = entry.roles() & !roles;
        let left_out = claim.key == "avb_core" && entry.roles() != roles;
        let none = has_core_roles_only(&claim.key) && entry.roles() == 0;
        if extra != 0 || left_out || none {
            misses.push(format!(
                "it lists {} as {}, and the PICS gives {}",
                claim.key,
                role_names(entry.roles()),
                role_names(roles)
            ));
        }
    }
    misses
}

#[cfg(test)]
#[path = "entity_model_tests.rs"]
mod tests;
