//! The judging of an entity model, against one written out here.

use atdecc::MacAddress;
use tslan_cert_engine::call_model::{CallModel, CallOutput, fresh_model_id, plain_model};
use tslan_cert_engine::calling::{MJPEG_720P, SOUND_CLASS_B};

use tslan_cert_engine::pics::ProfileClaim;

use super::*;

const ID: EntityId = EntityId(0x0200_00ff_fe00_0001);

/// A camera with sound: one configuration, an internal clock and two
/// stream outputs.
fn camera() -> EntityModel {
    let output = |format| CallOutput {
        format,
        class: SrClass::B,
    };
    let model = CallModel {
        entity: ID,
        model_id: fresh_model_id(1),
        mac: MacAddress([2, 0, 0, 0, 0, 1]),
        sound: output(SOUND_CLASS_B),
        picture: Some(output(MJPEG_720P)),
    };
    let model = model.descriptors();
    let entity = model.entity().expect("an ENTITY");
    let capabilities = entity.entity_capabilities | EntityCapabilities::VENDOR_UNIQUE_SUPPORTED;
    with(
        &model,
        DescriptorType::ENTITY,
        20,
        &capabilities.0.to_be_bytes(),
    )
}

fn octets_of(model: &EntityModel) -> Vec<(u16, Vec<u8>)> {
    model
        .iter()
        .map(|(key, octets)| (key.configuration, octets.to_vec()))
        .collect()
}

/// `model` with `value` at `at` in the descriptor `kind` 0.
fn with(model: &EntityModel, kind: DescriptorType, at: usize, value: &[u8]) -> EntityModel {
    let mut octets = octets_of(model);
    for (_, descriptor) in &mut octets {
        if descriptor[..4] == [&kind.0.to_be_bytes()[..], &[0, 0]].concat() {
            descriptor[at..at + value.len()].copy_from_slice(value);
        }
    }
    EntityModel::from_descriptors(octets)
}

fn without(model: &EntityModel, kind: DescriptorType) -> EntityModel {
    let mut octets = octets_of(model);
    octets.retain(|(_, descriptor)| descriptor[..2] != kind.0.to_be_bytes());
    EntityModel::from_descriptors(octets)
}

/// The camera with a second configuration of the same descriptors, its
/// AVB_INTERFACE at `interface`.
fn two_configurations(interface: u16) -> EntityModel {
    let first = with(&camera(), DescriptorType::ENTITY, 308, &[0, 2]);
    let mut octets = octets_of(&first);
    let second: Vec<(u16, Vec<u8>)> = first
        .iter()
        .filter(|(key, _)| key.descriptor_type != DescriptorType::ENTITY)
        .map(|(key, descriptor)| {
            let mut descriptor = descriptor.to_vec();
            match key.descriptor_type {
                DescriptorType::CONFIGURATION => {
                    descriptor[2..4].copy_from_slice(&[0, 1]);
                    (0, descriptor)
                }
                DescriptorType::AVB_INTERFACE => {
                    descriptor[2..4].copy_from_slice(&interface.to_be_bytes());
                    (1, descriptor)
                }
                _ => (1, descriptor),
            }
        })
        .collect();
    octets.extend(second);
    EntityModel::from_descriptors(octets)
}

#[test]
fn a_whole_model_misses_nothing() {
    let none: Vec<String> = Vec::new();
    assert_eq!(structure_misses(&camera()), none);
    assert_eq!(structure_misses(&two_configurations(0)), none);
    assert_eq!(value_misses(&camera(), &Pics::endpoint()), none);
}

#[test]
fn each_missing_descriptor_is_told() {
    for kind in [
        DescriptorType::STREAM_OUTPUT,
        DescriptorType::AVB_INTERFACE,
        DescriptorType::CLOCK_DOMAIN,
        DescriptorType::CLOCK_SOURCE,
        DescriptorType::CONFIGURATION,
        DescriptorType::ENTITY,
    ] {
        let misses = structure_misses(&without(&camera(), kind));
        assert!(!misses.is_empty(), "without {kind:?}");
    }
    let plain = structure_misses(&plain_model(ID));
    assert_eq!(plain.len(), 3, "{plain:?}");
}

#[test]
fn an_output_needs_an_internal_clock_source() {
    // CLOCK_SOURCE's type EXTERNAL, then INPUT_STREAM from no input.
    for kind in [1_u16, 2] {
        let model = with(
            &camera(),
            DescriptorType::CLOCK_SOURCE,
            72,
            &kind.to_be_bytes(),
        );
        let misses = structure_misses(&model);
        assert!(
            misses.iter().any(|miss| miss.contains("INTERNAL")),
            "{misses:?}"
        );
    }
}

#[test]
fn an_interface_keeps_its_index_in_every_configuration() {
    let misses = structure_misses(&two_configurations(1));
    assert_eq!(misses.len(), 1, "{misses:?}");
    assert!(misses[0].contains("network interface"), "{misses:?}");
}

#[test]
fn the_entity_states_what_it_is() {
    let good = camera();
    let entity = good.entity().expect("an ENTITY");
    let capabilities = entity.entity_capabilities;
    let set =
        |flags: EntityCapabilities| with(&good, DescriptorType::ENTITY, 20, &flags.0.to_be_bytes());
    let pics = Pics::endpoint();
    let model_id = |id: u64| with(&good, DescriptorType::ENTITY, 12, &id.to_be_bytes());
    let no_vendor_unique =
        EntityCapabilities(capabilities.0 & !EntityCapabilities::VENDOR_UNIQUE_SUPPORTED.0);
    let no_class_a = EntityCapabilities(capabilities.0 & !EntityCapabilities::CLASS_A_SUPPORTED.0);
    for (what, model) in [
        ("a zero model ID", model_id(0)),
        ("a model ID of ones", model_id(u64::MAX)),
        ("CLASS_A_SUPPORTED clear", set(no_class_a)),
        ("VENDOR_UNIQUE_SUPPORTED clear", set(no_vendor_unique)),
        (
            "ENTITY_NOT_READY set",
            set(capabilities | EntityCapabilities::ENTITY_NOT_READY),
        ),
        (
            "three stream sources",
            with(&good, DescriptorType::ENTITY, 24, &[0, 3]),
        ),
        (
            "no stream sources",
            with(&good, DescriptorType::ENTITY, 24, &[0, 0]),
        ),
    ] {
        let misses = value_misses(&model, &pics);
        assert_eq!(misses.len(), 1, "{what}: {misses:?}");
    }
    let mut class_b = pics;
    class_b.sr_classes = [SrClass::B].into();
    assert!(value_misses(&set(no_class_a), &class_b).is_empty());
}

#[test]
fn a_gap_in_a_controllers_sequence_is_found() {
    let notified = |sequence_id| Unsolicited {
        time: 0,
        entity: ID,
        controller: EntityId(1),
        sequence_id,
        status: AemStatus::SUCCESS,
        command_type: AemCommandType::SET_NAME,
        payload: Vec::new(),
    };
    let gap = |notifications: &[(u16, usize)]| {
        let inbox = Inbox {
            notifications: notifications
                .iter()
                .map(|(sequence_id, others)| (notified(*sequence_id), *others))
                .collect(),
            vendor_unique: 0,
        };
        inbox.gap()
    };
    assert_eq!(gap(&[(0xffff, 0), (0, 0), (1, 0)]), None);
    assert_eq!(gap(&[(4, 0), (6, 0)]), Some((4, 6)));
    assert_eq!(gap(&[(4, 0), (4, 0)]), Some((4, 4)));
    // One vendor-unique notification between them may have taken 5.
    assert_eq!(gap(&[(4, 0), (6, 1)]), None);
    assert_eq!(gap(&[(4, 0), (7, 1)]), Some((4, 7)));
}

/// A talker and listener's PICS that claims these profiles at 1.0-draft.
fn claiming(keys: &[&str]) -> Pics {
    Pics {
        profiles: keys
            .iter()
            .map(|key| ProfileClaim {
                key: (*key).to_owned(),
                version: "1.0-draft".to_owned(),
            })
            .collect(),
        ..Pics::endpoint()
    }
}

fn entry(profile: u8, flags: u8) -> Entry {
    Entry {
        profile,
        version_major: 1,
        version_minor: 0,
        flags,
    }
}

#[test]
fn every_profile_has_a_number() {
    for profile in tslan_cert_catalog::builtin().expect("the profiles") {
        let number = profiles_query::number(&profile.key).expect("a number");
        assert_eq!(profiles_query::key(number), Some(profile.key.as_str()));
        let claim = ProfileClaim {
            key: profile.key.clone(),
            version: profile.version.clone(),
        };
        let entry = Entry::of(&claim, 0).expect("an entry");
        assert_eq!(entry.version(), profile.version);
    }
}

#[test]
fn the_profiles_listed_are_those_claimed() {
    let pics = claiming(&["avb_core", "audio_basic"]);
    // DRAFT, TALKER and LISTENER.
    let both = 0x83;
    let none: Vec<String> = Vec::new();
    let good = Profiles::new(vec![entry(1, both), entry(4, both)]);
    assert_eq!(profile_misses(&good, &pics), none);
    let talker_only = Profiles::new(vec![entry(1, both), entry(4, 0x81)]);
    assert_eq!(profile_misses(&talker_only, &pics), none);
    let later = Profiles {
        protocol_version: 2,
        entry_length: 6,
        reserved: 1,
        entries: good.entries.clone(),
    };
    assert_eq!(profile_misses(&later, &pics), none);

    let empty = Profiles::new(Vec::new());
    assert_eq!(profile_misses(&empty, &claiming(&[])), none);
    assert_eq!(profile_misses(&empty, &pics).len(), 2);

    let listing = Profiles::new;
    for (what, listed) in [
        ("no Basic Audio", listing(vec![entry(1, both)])),
        (
            "another order",
            listing(vec![entry(4, both), entry(1, both)]),
        ),
        (
            "Basic Audio twice",
            listing(vec![entry(1, both), entry(4, both), entry(4, both)]),
        ),
        ("no DRAFT", listing(vec![entry(1, both), entry(4, 0x03)])),
        (
            "AVB Core as a talker",
            listing(vec![entry(1, 0x81), entry(4, both)]),
        ),
        (
            "Basic Audio with no role",
            listing(vec![entry(1, both), entry(4, 0x80)]),
        ),
        (
            "Basic Audio as a bridge",
            listing(vec![entry(1, both), entry(4, 0x8b)]),
        ),
        ("bit 4 set", listing(vec![entry(1, both), entry(4, 0x93)])),
        (
            "protocol_version 0",
            Profiles {
                protocol_version: 0,
                ..good.clone()
            },
        ),
        (
            "entries of 5 octets",
            Profiles {
                entry_length: 5,
                ..good.clone()
            },
        ),
        (
            "a reserved octet",
            Profiles {
                reserved: 1,
                ..good.clone()
            },
        ),
    ] {
        let misses = profile_misses(&listed, &pics);
        assert_eq!(misses.len(), 1, "{what}: {misses:?}");
    }
}

#[test]
fn a_profile_that_is_not_claimed_is_found() {
    let pics = claiming(&["avb_core"]);
    let listed = Profiles::new(vec![entry(1, 0x83), entry(6, 0x83), entry(200, 0x01)]);
    let numbers: Vec<u8> = unclaimed(&listed, &pics)
        .iter()
        .map(|entry| entry.profile)
        .collect();
    assert_eq!(numbers, [6, 200]);
}
