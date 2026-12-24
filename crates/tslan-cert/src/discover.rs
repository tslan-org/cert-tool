//! `tslan-cert discover`: what the DUT shows of itself on the cable, and
//! the PICS that follows from it, for the operator to check and correct
//! before a run.
//!
//! It answers the DUT's gPTP as a neighbor would, so that the DUT goes on
//! as it does on a network, and for a while it watches: ATDECC (its
//! ENTITY_AVAILABLE, and its ENTITY, CONFIGURATION and stream descriptors,
//! read), gPTP (the domains
//! its messages are in) and MSRP (the SR classes it declares, and whether
//! it declares talkers and listeners). What it sees goes into the PICS.
//! What it cannot see stays as a run without a PICS would take it, and
//! the PICS says so in a comment.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::aem::{self, ReadDescriptorResponse};
use atdecc::descriptor::{
    ConfigurationDescriptor, EntityDescriptor, StreamDescriptor, StreamFlags,
};
use atdecc::{
    AdpMessageType, Adpdu, AemCommandType, ControllerCapabilities, DescriptorType, EntityId,
    ListenerCapabilities, TalkerCapabilities,
};
use avb_mrp::msrp::{self, Domain};
use avb_mrp::{mrpdu, mvrp};
use tslan_cert_engine::atdecc::{ADP_DESTINATION, Atdecc, ETHERTYPE as ATDECC_ETHERTYPE};
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent};
use tslan_cert_engine::pics::{Pics, ProfileClaim, Role, SrClass, StreamPortPics};
use tslan_cert_engine::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, Received};

/// What discovery found on the cable, item by item.
#[derive(Debug, Default)]
pub struct Findings {
    /// The rate of the port's link in Mb/s, if the port gives one.
    pub link_rate_mbps: Option<u32>,
    /// The entities that answered ENTITY_DISCOVER, by entity ID.
    pub entities: BTreeMap<u64, (MacAddress, Adpdu)>,
    /// The ENTITY descriptor of the one entity, if it could be read.
    pub entity_name: Option<String>,
    pub firmware: Option<String>,
    pub serial: Option<String>,
    /// Why the ENTITY descriptor could not be read.
    pub descriptor_error: Option<String>,
    /// The streams its entity model describes, if they could be read.
    pub streams: Option<StreamsFound>,
    /// Why they could not.
    pub streams_error: Option<String>,
    /// The gPTP domains of the messages the DUT sent.
    pub gptp_domains: BTreeSet<u8>,
    /// gPTP messages from the DUT, by message type's name.
    pub gptp_messages: BTreeMap<String, u32>,
    /// SR class IDs of the MSRP Domain declarations seen.
    pub msrp_classes: BTreeSet<u8>,
    /// Talker Advertise declarations seen, by stream ID.
    pub talker_streams: BTreeSet<u64>,
    /// Listener declarations seen, by stream ID.
    pub listener_streams: BTreeSet<u64>,
    /// VLANs declared through MVRP.
    pub vlans: BTreeSet<u16>,
}

/// The streams of the DUT's current configuration, in descriptor order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StreamsFound {
    pub outputs: Vec<StreamFound>,
    pub inputs: Vec<StreamFound>,
}

/// A STREAM_OUTPUT or STREAM_INPUT, as its descriptor says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamFound {
    /// The SR class its stream_flags give, if they give one.
    pub class: Option<SrClass>,
    /// Its current_format.
    pub format: u64,
}

/// The most stream descriptors of each kind discovery reads.
const MAX_STREAMS: u16 = 256;

/// A line of the proposal's explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// It was seen on the cable, rather than assumed.
    pub seen: bool,
    pub text: String,
}

/// The PICS proposed, with how each item came about.
#[derive(Debug)]
pub struct Proposal {
    pub pics: Pics,
    pub notes: Vec<Note>,
}

/// Asks for the DUT's entity, then watches the cable at `port` for
/// `watch`, answering the DUT's gPTP meanwhile, then reads the entity's
/// ENTITY descriptor and its streams if there is one entity.
pub fn discover(
    harness: &mut dyn Harness,
    port: PortIndex,
    watch: Nanos,
) -> Result<Findings, HarnessError> {
    let mut findings = Findings {
        link_rate_mbps: harness.link_rate_mbps(port),
        ..Findings::default()
    };
    send_entity_discover(harness, port)?;
    let mut peer = GptpPeer::new(harness, port);
    let deadline = harness.now() + watch;
    peer.run_until(harness, deadline, &mut |event| {
        match event {
            PeerEvent::Message { message, .. } => {
                findings.gptp_domains.insert(message.header.domain);
                *findings
                    .gptp_messages
                    .entry(format!("{:?}", message.message_type()))
                    .or_default() += 1;
            }
            PeerEvent::Other { received } => note_frame(&mut findings, received),
            PeerEvent::Requested { .. } | PeerEvent::Answered { .. } => {}
        }
        Control::Continue
    })?;
    if findings.entities.len() == 1 {
        read_entity_model(harness, port, &mut findings);
    }
    Ok(findings)
}

fn send_entity_discover(harness: &mut dyn Harness, port: PortIndex) -> Result<(), HarnessError> {
    let discover = Adpdu {
        message_type: AdpMessageType::ENTITY_DISCOVER,
        entity_id: EntityId(0),
        ..Adpdu::default()
    };
    let payload = discover
        .to_bytes()
        .map_err(|_| HarnessError::Io("ENTITY_DISCOVER does not encode".to_owned()))?;
    harness.send(
        port,
        &Frame {
            destination: ADP_DESTINATION,
            source: harness.mac(port),
            ethertype: ATDECC_ETHERTYPE,
            payload: payload.to_vec(),
        },
    )?;
    Ok(())
}

/// Takes what a frame from the DUT says about it.
fn note_frame(findings: &mut Findings, received: &Received) {
    let frame = &received.frame;
    match frame.ethertype {
        ATDECC_ETHERTYPE => {
            if let Ok(adpdu) = Adpdu::decode(&frame.payload)
                && adpdu.message_type == AdpMessageType::ENTITY_AVAILABLE
            {
                findings
                    .entities
                    .insert(adpdu.entity_id.0, (frame.source, adpdu));
            }
        }
        avb_mrp::ETHERTYPE_MSRP => {
            for value in mrpdu::decode(&frame.payload, &msrp::FORMAT).values {
                let stream_id = value
                    .value
                    .get(..8)
                    .and_then(|octets| octets.try_into().ok())
                    .map(u64::from_be_bytes);
                match value.attribute_type {
                    msrp::attribute::DOMAIN => {
                        if let Some(domain) = Domain::decode(&value.value) {
                            findings.msrp_classes.insert(domain.class_id);
                        }
                    }
                    msrp::attribute::TALKER_ADVERTISE => {
                        findings.talker_streams.extend(stream_id);
                    }
                    msrp::attribute::LISTENER => {
                        findings.listener_streams.extend(stream_id);
                    }
                    _ => {}
                }
            }
        }
        avb_mrp::ETHERTYPE_MVRP => {
            for value in mrpdu::decode(&frame.payload, &mvrp::FORMAT).values {
                if let [high, low, ..] = value.value[..] {
                    findings
                        .vlans
                        .insert(u16::from_be_bytes([high, low]) & 0x0fff);
                }
            }
        }
        _ => {}
    }
}

/// Reads one descriptor of the DUT's entity, from its type on.
fn read_descriptor(
    controller: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    configuration: u16,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Vec<u8>, String> {
    let payload = controller
        .command(
            harness,
            port,
            "READ_DESCRIPTOR",
            AemCommandType::READ_DESCRIPTOR,
            &|addressing, out| {
                aem::encode_read_descriptor(addressing, configuration, descriptor_type, index, out)
            },
        )
        .map_err(|error| error.to_string())?;
    let response = ReadDescriptorResponse::decode(&payload)
        .map_err(|_| "its READ_DESCRIPTOR response does not decode".to_owned())?;
    Ok(response.descriptor.to_vec())
}

/// Reads the one entity's ENTITY descriptor, for its name, firmware
/// version and serial number, then the stream descriptors of its current
/// configuration.
fn read_entity_model(harness: &mut dyn Harness, port: PortIndex, findings: &mut Findings) {
    let mut controller = Atdecc::new(harness);
    let entity = match read_descriptor(&mut controller, harness, port, 0, DescriptorType::ENTITY, 0)
    {
        Ok(entity) => entity,
        Err(error) => {
            findings.descriptor_error = Some(error);
            return;
        }
    };
    let Ok(descriptor) = EntityDescriptor::decode(&entity) else {
        findings.descriptor_error = Some("its ENTITY descriptor does not decode".to_owned());
        return;
    };
    findings.entity_name = Some(descriptor.entity_name.to_owned());
    findings.firmware = Some(descriptor.firmware_version.to_owned());
    findings.serial = Some(descriptor.serial_number.to_owned());
    let configuration = descriptor.current_configuration;
    match read_streams(&mut controller, harness, port, configuration) {
        Ok(streams) => findings.streams = Some(streams),
        Err(error) => findings.streams_error = Some(error),
    }
}

/// Reads the STREAM_OUTPUT and STREAM_INPUT descriptors that the
/// CONFIGURATION descriptor counts.
fn read_streams(
    controller: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    configuration: u16,
) -> Result<StreamsFound, String> {
    let bytes = read_descriptor(
        controller,
        harness,
        port,
        configuration,
        DescriptorType::CONFIGURATION,
        configuration,
    )?;
    let counts: Vec<(DescriptorType, u16)> = ConfigurationDescriptor::decode(&bytes)
        .map_err(|_| "its CONFIGURATION descriptor does not decode".to_owned())?
        .descriptor_counts()
        .collect();
    let mut found = StreamsFound::default();
    for (descriptor_type, count) in counts {
        let (name, streams) = if descriptor_type == DescriptorType::STREAM_OUTPUT {
            ("STREAM_OUTPUT", &mut found.outputs)
        } else if descriptor_type == DescriptorType::STREAM_INPUT {
            ("STREAM_INPUT", &mut found.inputs)
        } else {
            continue;
        };
        for index in 0..count.min(MAX_STREAMS) {
            let bytes = read_descriptor(
                controller,
                harness,
                port,
                configuration,
                descriptor_type,
                index,
            )?;
            let stream = StreamDescriptor::decode(&bytes)
                .map_err(|_| format!("its {name} {index} descriptor does not decode"))?;
            streams.push(StreamFound {
                class: stream_class(stream.stream_flags),
                format: stream.current_format.0,
            });
        }
    }
    Ok(found)
}

/// The SR class a stream's flags give; Class A when it supports both.
fn stream_class(flags: StreamFlags) -> Option<SrClass> {
    if flags.contains(StreamFlags::CLASS_A) {
        Some(SrClass::A)
    } else if flags.contains(StreamFlags::CLASS_B) {
        Some(SrClass::B)
    } else {
        None
    }
}

/// The PICS entries for `streams`, and a note of what they are.
fn stream_entries(streams: &[StreamFound]) -> (Vec<StreamPortPics>, String) {
    let entries = streams
        .iter()
        .map(|stream| StreamPortPics {
            class: stream.class,
            format: format!("0x{:016x}", stream.format),
        })
        .collect();
    let formats: BTreeSet<String> = streams
        .iter()
        .map(|stream| format!("0x{:016x}", stream.format))
        .collect();
    let formats: Vec<String> = formats.into_iter().collect();
    (entries, formats.join(", "))
}

/// The version of a profile in the catalog, which a claim names.
fn catalog_version(key: &str) -> Option<String> {
    tslan_cert_catalog::builtin()
        .ok()?
        .into_iter()
        .find(|profile| profile.key == key)
        .map(|profile| profile.version)
}

fn claim(pics: &mut Pics, key: &str) {
    if let Some(version) = catalog_version(key) {
        pics.profiles.push(ProfileClaim {
            key: key.to_owned(),
            version,
        });
    }
}

fn seen(notes: &mut Vec<Note>, text: String) {
    notes.push(Note { seen: true, text });
}

fn assumed(notes: &mut Vec<Note>, text: String) {
    notes.push(Note { seen: false, text });
}

/// The PICS that follows from what discovery found.
pub fn propose(findings: &Findings) -> Proposal {
    let mut pics = Pics::default();
    let mut notes = Vec::new();
    claim(&mut pics, "avb_core");
    assumed(
        &mut notes,
        "claims the AVB Core Profile: every tsLAN device does; add the other profiles it claims"
            .to_owned(),
    );

    let entity = (findings.entities.len() == 1)
        .then(|| findings.entities.values().next())
        .flatten();
    match findings.entities.len() {
        0 => assumed(
            &mut notes,
            "no ATDECC entity answered: the roles come from MSRP, if it declared any".to_owned(),
        ),
        1 => {}
        count => assumed(
            &mut notes,
            format!(
                "{count} ATDECC entities answered, so the DUT is not alone on the cable: \
                 cable it on its own and run discover again"
            ),
        ),
    }

    if let Some((mac, adpdu)) = entity {
        pics.device.entity_id = format!("{:016x}", adpdu.entity_id.0);
        seen(
            &mut notes,
            format!(
                "ATDECC entity {:016x} from {mac}, entity model {:016x}",
                adpdu.entity_id.0, adpdu.entity_model_id.0
            ),
        );
        if adpdu
            .talker_capabilities
            .contains(TalkerCapabilities::IMPLEMENTED)
            && adpdu.talker_stream_sources > 0
        {
            pics.roles.insert(Role::Talker);
            seen(
                &mut notes,
                format!(
                    "talker: {} stream sources (ADP)",
                    adpdu.talker_stream_sources
                ),
            );
        }
        if adpdu
            .listener_capabilities
            .contains(ListenerCapabilities::IMPLEMENTED)
            && adpdu.listener_stream_sinks > 0
        {
            pics.roles.insert(Role::Listener);
            seen(
                &mut notes,
                format!(
                    "listener: {} stream sinks (ADP)",
                    adpdu.listener_stream_sinks
                ),
            );
        }
        if adpdu
            .controller_capabilities
            .contains(ControllerCapabilities::IMPLEMENTED)
        {
            pics.roles.insert(Role::Controller);
            seen(&mut notes, "controller (ADP)".to_owned());
        }
        let audio = adpdu
            .talker_capabilities
            .contains(TalkerCapabilities::AUDIO_SOURCE)
            || adpdu
                .listener_capabilities
                .contains(ListenerCapabilities::AUDIO_SINK);
        let video = adpdu
            .talker_capabilities
            .contains(TalkerCapabilities::VIDEO_SOURCE)
            || adpdu
                .listener_capabilities
                .contains(ListenerCapabilities::VIDEO_SINK);
        if audio {
            claim(&mut pics, "audio_basic");
            assumed(
                &mut notes,
                "claims the Basic Audio Profile, as its ADP capabilities say it sends or \
                 receives audio; remove it if it does not claim the profile"
                    .to_owned(),
            );
        }
        if video {
            claim(&mut pics, "video_basic");
            assumed(
                &mut notes,
                "claims the Basic Video Profile, as its ADP capabilities say it sends or \
                 receives video; remove it if it does not claim the profile"
                    .to_owned(),
            );
            if let Some(rate) = findings.link_rate_mbps {
                pics.video.link_rate_mbps = rate;
                seen(&mut notes, format!("link rate: {rate} Mb/s, the port's"));
            }
        }
    }

    match (&findings.entity_name, &findings.descriptor_error) {
        (Some(name), _) => {
            pics.device.name.clone_from(name);
            pics.device.firmware = findings.firmware.clone().unwrap_or_default();
            seen(
                &mut notes,
                format!(
                    "named \"{name}\", firmware \"{}\" (ENTITY descriptor)",
                    pics.device.firmware
                ),
            );
        }
        (None, Some(error)) => assumed(
            &mut notes,
            format!("its name and firmware are left blank: {error}"),
        ),
        (None, None) => {}
    }

    match (&findings.streams, &findings.streams_error) {
        (Some(streams), _) => {
            if !streams.outputs.is_empty() {
                pics.roles.insert(Role::Talker);
                let (entries, formats) = stream_entries(&streams.outputs);
                pics.streams.outputs = entries;
                seen(
                    &mut notes,
                    format!(
                        "talker: {} stream output(s), format {formats} (STREAM_OUTPUT descriptors)",
                        streams.outputs.len()
                    ),
                );
            }
            if !streams.inputs.is_empty() {
                pics.roles.insert(Role::Listener);
                let (entries, formats) = stream_entries(&streams.inputs);
                pics.streams.inputs = entries;
                seen(
                    &mut notes,
                    format!(
                        "listener: {} stream input(s), format {formats} (STREAM_INPUT descriptors)",
                        streams.inputs.len()
                    ),
                );
            }
            let declared_nothing = findings.msrp_classes.is_empty()
                && findings.talker_streams.is_empty()
                && findings.listener_streams.is_empty();
            if declared_nothing && !(streams.outputs.is_empty() && streams.inputs.is_empty()) {
                assumed(
                    &mut notes,
                    "it declared nothing through MSRP while watched; if its streams are \
                     statically provisioned, say statically_provisioned = true under [streams]"
                        .to_owned(),
                );
            }
        }
        (None, Some(error)) => assumed(
            &mut notes,
            format!(
                "its streams are left out: {error}; list them under [[streams.outputs]] and \
                 [[streams.inputs]]"
            ),
        ),
        (None, None) => {}
    }

    if !findings.talker_streams.is_empty() {
        pics.roles.insert(Role::Talker);
        seen(
            &mut notes,
            format!(
                "talker: declared {} stream(s) with Talker Advertise (MSRP)",
                findings.talker_streams.len()
            ),
        );
    }
    if !findings.listener_streams.is_empty() {
        pics.roles.insert(Role::Listener);
        seen(
            &mut notes,
            format!(
                "listener: declared Listener for {} stream(s) (MSRP)",
                findings.listener_streams.len()
            ),
        );
    }
    if pics.roles.is_empty() {
        pics.roles = [Role::Talker, Role::Listener].into();
        assumed(
            &mut notes,
            "a talker and listener: it showed no role; if it is a bridge, say roles = [\"bridge\"]"
                .to_owned(),
        );
    }

    for class_id in &findings.msrp_classes {
        match class_id {
            6 => pics.sr_classes.insert(SrClass::A),
            5 => pics.sr_classes.insert(SrClass::B),
            4 => pics.sr_classes.insert(SrClass::C),
            _ => false,
        };
    }
    if pics.sr_classes.is_empty() {
        pics.sr_classes = [SrClass::A, SrClass::B].into();
        assumed(
            &mut notes,
            "Classes A and B: it declared no MSRP Domain while watched".to_owned(),
        );
    } else {
        seen(
            &mut notes,
            format!(
                "SR classes {:?} (its MSRP Domain declarations)",
                pics.sr_classes
            ),
        );
    }
    if !findings.vlans.is_empty() {
        seen(
            &mut notes,
            format!("declared VLANs {:?} through MVRP", findings.vlans),
        );
    }

    if findings.gptp_messages.is_empty() {
        assumed(
            &mut notes,
            "it sent no gPTP: check that gPTP is on and the cable is in the right port".to_owned(),
        );
    } else {
        let messages: Vec<String> = findings
            .gptp_messages
            .iter()
            .map(|(name, count)| format!("{count} {name}"))
            .collect();
        seen(
            &mut notes,
            format!(
                "gPTP in domain(s) {:?}: {}",
                findings.gptp_domains,
                messages.join(", ")
            ),
        );
    }
    if findings.gptp_domains.contains(&1) {
        pics.working_clock = true;
        seen(
            &mut notes,
            "runs the Working Clock: it sent gPTP in domain 1".to_owned(),
        );
    } else {
        assumed(
            &mut notes,
            "no Working Clock: it sent nothing in gPTP domain 1; say working_clock = true if it \
             runs one"
                .to_owned(),
        );
    }
    assumed(
        &mut notes,
        "avb_lite = false: discovery cannot tell; say true if it implements the AVB Lite Profile"
            .to_owned(),
    );
    assumed(
        &mut notes,
        "restart = \"none\": say \"atdecc-reboot\" if it restarts on ATDECC REBOOT, or \
         \"operator\" if you will power-cycle it when asked, so the restart tests can run"
            .to_owned(),
    );
    Proposal { pics, notes }
}

impl Proposal {
    /// The PICS file, with the notes as comments above it.
    pub fn to_toml(&self, port: &str) -> Result<String, String> {
        let body = self
            .pics
            .to_toml()
            .map_err(|error| format!("the PICS does not write: {error}"))?;
        let mut text = format!(
            "# PICS proposed by `tslan-cert discover` on {port}.\n\
             # Check every item against the device, correct what is wrong, and\n\
             # fill in what discovery cannot see. A run takes it with --pics.\n#\n"
        );
        for (label, wanted) in [("Seen on the cable:", true), ("Assumed:", false)] {
            text.push_str(&format!("# {label}\n"));
            for note in self.notes.iter().filter(|note| note.seen == wanted) {
                text.push_str(&format!("#   - {}\n", note.text));
            }
        }
        text.push('\n');
        text.push_str(&body);
        Ok(text)
    }
}

/// `tslan-cert discover`: discovers the DUT on `port`, or the simulated
/// one when there is none, prints what it found, and writes the PICS it
/// proposes to `out`.
pub fn command(
    port: Option<&str>,
    fault: Option<tslan_faulty_dut::Fault>,
    seconds: u32,
    out: &std::path::Path,
    force: bool,
) -> Result<std::process::ExitCode, String> {
    if out.exists() && !force {
        return Err(format!(
            "{} is already there: name another file with --out, or replace it with --force",
            out.display()
        ));
    }
    let watch = Nanos::from(seconds) * tslan_cert_engine::SECOND;
    let (findings, place) = match port {
        None => {
            let device = tslan_faulty_dut::device(&Pics::endpoint(), fault, false);
            let mut harness = tslan_cert_engine::sim::SimHarness::new(
                device,
                tslan_cert_engine::sim::SimConfig::default(),
            );
            say!("watching the simulated DUT for {seconds} s");
            let findings = discover(&mut harness, 0, watch)
                .map_err(|error| format!("discovery stopped: {error}"))?;
            (findings, "the simulated DUT".to_owned())
        }
        Some(interface) => {
            say!("watching the DUT cabled to {interface} for {seconds} s");
            (on_port(interface, watch)?, interface.to_owned())
        }
    };
    let proposal = propose(&findings);
    for (label, wanted) in [("seen", true), ("assumed", false)] {
        for note in proposal.notes.iter().filter(|note| note.seen == wanted) {
            say!("  {label:<8} {}", note.text);
        }
    }
    let text = proposal.to_toml(&place)?;
    std::fs::write(out, text)
        .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
    say!(
        "\nwrote the proposed PICS to {}: check it, then run with --pics {}",
        out.display(),
        out.display()
    );
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(target_os = "linux")]
fn on_port(interface: &str, watch: Nanos) -> Result<Findings, String> {
    let mut harness = tslan_cert_engine::port::PortHarness::open(&[interface])
        .map_err(|error| format!("cannot open {interface}: {error}"))?;
    discover(&mut harness, 0, watch).map_err(|error| format!("discovery stopped: {error}"))
}

#[cfg(not(target_os = "linux"))]
fn on_port(_interface: &str, _watch: Nanos) -> Result<Findings, String> {
    Err("network ports need Linux for now".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tslan_cert_engine::SECOND;
    use tslan_cert_engine::sim::{SimConfig, SimHarness};

    fn findings_from_simulated_dut() -> Findings {
        let device = tslan_faulty_dut::device(&Pics::endpoint(), None, false);
        let mut harness = SimHarness::new(device, SimConfig::default());
        discover(&mut harness, 0, 5 * SECOND).unwrap()
    }

    #[test]
    fn finds_the_simulated_dut() {
        let findings = findings_from_simulated_dut();
        assert_eq!(findings.entities.len(), 1);
        assert!(findings.gptp_domains.contains(&0));
        assert!(findings.gptp_messages.contains_key("PdelayReq"));
    }

    #[test]
    fn proposes_a_pics_that_reads_back() {
        let findings = findings_from_simulated_dut();
        let proposal = propose(&findings);
        assert!(proposal.pics.claims("avb_core"));
        assert!(proposal.pics.is_endpoint());
        assert_eq!(proposal.pics.device.entity_id.len(), 16);
        let text = proposal.to_toml("veth0").unwrap();
        assert!(text.starts_with("# PICS proposed"));
        assert_eq!(Pics::from_toml(&text).unwrap(), proposal.pics);
    }

    #[test]
    fn takes_the_classes_and_roles_msrp_declares() {
        let findings = Findings {
            msrp_classes: [6, 4].into(),
            talker_streams: [1].into(),
            ..Findings::default()
        };
        let proposal = propose(&findings);
        assert_eq!(proposal.pics.sr_classes, [SrClass::A, SrClass::C].into());
        assert_eq!(proposal.pics.roles, [Role::Talker].into());
        assert!(proposal.notes.iter().any(|note| note.seen));
    }

    #[test]
    fn proposes_the_ports_rate_for_a_video_device() {
        let device = tslan_faulty_dut::device(&tslan_faulty_dut::video_talker(), None, false);
        let config = SimConfig {
            link_rate_mbps: Some(1_000),
            ..SimConfig::default()
        };
        let mut harness = SimHarness::new(device, config);
        let proposal = propose(&discover(&mut harness, 0, 5 * SECOND).unwrap());
        assert!(proposal.pics.claims("video_basic"));
        assert_eq!(proposal.pics.video.link_rate_mbps, 1_000);
    }

    #[test]
    fn reads_the_streams_from_the_entity_model() {
        let device = tslan_faulty_dut::device(&tslan_faulty_dut::stream_endpoint(), None, false);
        let mut harness = SimHarness::new(device, SimConfig::default());
        let findings = discover(&mut harness, 0, 5 * SECOND).unwrap();
        let streams = findings.streams.clone().unwrap();
        assert_eq!(streams.outputs.len(), 2);
        assert_eq!(streams.inputs.len(), 2);
        let proposal = propose(&findings);
        assert_eq!(proposal.pics.streams.outputs.len(), 2);
        assert_eq!(proposal.pics.streams.outputs[0].class, Some(SrClass::A));
        assert!(proposal.pics.streams.outputs[0].format.starts_with("0x"));
        assert_eq!(proposal.pics.roles, [Role::Talker, Role::Listener].into());
        let text = proposal.to_toml("veth0").unwrap();
        assert_eq!(Pics::from_toml(&text).unwrap(), proposal.pics);
    }

    #[test]
    fn says_what_it_assumed_when_it_saw_nothing() {
        let proposal = propose(&Findings::default());
        assert!(proposal.pics.is_endpoint());
        assert!(proposal.notes.iter().all(|note| !note.seen));
        assert!(!proposal.pics.working_clock);
    }
}
