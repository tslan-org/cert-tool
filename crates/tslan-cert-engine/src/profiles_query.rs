//! The profiles query (AVB Core Profile §5.5): which tsLAN profiles a
//! device follows, in which version and roles.
//!
//! It is an AECP VENDOR_UNIQUE_COMMAND, GET_PROFILES, to the ENTITY. The
//! response repeats the command and gives, after the descriptor, its
//! protocol version, the length of an entry, their number, a reserved
//! octet, and an entry for each profile. A later version of the query only
//! adds fields at the end of an entry or of the response.

use core::fmt;

use atdecc::{AecpMessageType, DescriptorType, VendorUniquePdu};

use crate::pics::{Pics, ProfileClaim, Role};

/// The query's protocol ID: the tsLAN MA-S `8C-1F-64-36-C` with the
/// sub-protocol `0x00B`.
pub const PROTOCOL_ID: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x0b];

/// GET_PROFILES' command type.
pub const GET_PROFILES: u16 = 0x0000;

/// The version of the query this tester implements.
pub const PROTOCOL_VERSION: u8 = 1;

/// The length of an entry in that version.
pub const ENTRY_LENGTH: u8 = 4;

/// The length of the command after the protocol ID.
pub const COMMAND_LENGTH: usize = 6;

/// The length of the response's fields before its entries.
const HEAD_LENGTH: usize = 10;

/// Each profile's key and its number, from the README of the profiles.
pub const NUMBERS: [(&str, u8); 11] = [
    ("avb_core", 1),
    ("avb_lite", 2),
    ("avb_wireless", 3),
    ("audio_basic", 4),
    ("audio_extended", 5),
    ("video_basic", 6),
    ("video_extended", 7),
    ("voice_assistant", 8),
    ("av_calling", 9),
    ("robotics", 10),
    ("robotics_tscf", 11),
];

/// The number of the profile `key`.
pub fn number(key: &str) -> Option<u8> {
    NUMBERS
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, number)| *number)
}

/// The key of the profile with this number.
pub fn key(number: u8) -> Option<&'static str> {
    NUMBERS
        .iter()
        .find(|(_, known)| *known == number)
        .map(|(key, _)| *key)
}

/// The flags of an entry.
pub mod flags {
    pub const TALKER: u8 = 0x01;
    pub const LISTENER: u8 = 0x02;
    pub const CONTROLLER: u8 = 0x04;
    pub const BRIDGE: u8 = 0x08;
    /// The four roles.
    pub const ROLES: u8 = TALKER | LISTENER | CONTROLLER | BRIDGE;
    /// Bits 4 to 6, which are zero.
    pub const RESERVED: u8 = 0x70;
    /// The version of the profile was a draft.
    pub const DRAFT: u8 = 0x80;
}

/// One profile that a device follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// The profile's number.
    pub profile: u8,
    pub version_major: u8,
    pub version_minor: u8,
    /// Its roles and whether the version is a draft, as [`flags`].
    pub flags: u8,
}

impl Entry {
    /// The entry of a claim by a device with the role flags `roles`;
    /// `None` for a profile with no number, or a version not of the form
    /// `1.0` or `1.0-draft`.
    pub fn of(claim: &ProfileClaim, roles: u8) -> Option<Self> {
        let (numbers, draft) = match claim.version.strip_suffix("-draft") {
            Some(numbers) => (numbers, flags::DRAFT),
            None => (claim.version.as_str(), 0),
        };
        let (major, minor) = numbers.split_once('.')?;
        Some(Self {
            profile: number(&claim.key)?,
            version_major: major.parse().ok()?,
            version_minor: minor.parse().ok()?,
            flags: roles | draft,
        })
    }

    /// Its version, such as `1.0-draft`.
    pub fn version(&self) -> String {
        let draft = if self.flags & flags::DRAFT == 0 {
            ""
        } else {
            "-draft"
        };
        format!("{}.{}{draft}", self.version_major, self.version_minor)
    }

    /// The four roles it flags.
    pub fn roles(&self) -> u8 {
        self.flags & flags::ROLES
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match key(self.profile) {
            Some(key) => write!(formatter, "{key}")?,
            None => write!(formatter, "profile {}", self.profile)?,
        }
        write!(
            formatter,
            " {} ({})",
            self.version(),
            role_names(self.roles())
        )
    }
}

/// The roles of a device's entries that its PICS gives.
pub fn role_flags(pics: &Pics) -> u8 {
    [
        (Role::Talker, flags::TALKER),
        (Role::Listener, flags::LISTENER),
        (Role::Controller, flags::CONTROLLER),
        (Role::Bridge, flags::BRIDGE),
    ]
    .into_iter()
    .filter(|(role, _)| pics.has_role(*role))
    .fold(0, |set, (_, flag)| set | flag)
}

/// The names of role flags, such as `talker and listener`.
pub fn role_names(roles: u8) -> String {
    let names: Vec<&str> = [
        (flags::TALKER, "talker"),
        (flags::LISTENER, "listener"),
        (flags::CONTROLLER, "controller"),
        (flags::BRIDGE, "bridge"),
    ]
    .into_iter()
    .filter(|(flag, _)| roles & flag != 0)
    .map(|(_, name)| name)
    .collect();
    if names.is_empty() {
        "no role".to_owned()
    } else {
        names.join(" and ")
    }
}

/// The command after its protocol ID, for a descriptor.
pub fn command(descriptor_type: DescriptorType, index: u16) -> [u8; COMMAND_LENGTH] {
    let mut payload = [0; COMMAND_LENGTH];
    payload[..2].copy_from_slice(&GET_PROFILES.to_be_bytes());
    payload[2..4].copy_from_slice(&descriptor_type.0.to_be_bytes());
    payload[4..].copy_from_slice(&index.to_be_bytes());
    payload
}

/// Whether an AECPDU is this query's command.
pub fn is_command(payload: &[u8]) -> bool {
    VendorUniquePdu::decode(payload).is_ok_and(|pdu| {
        pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_COMMAND
            && pdu.protocol_id == PROTOCOL_ID
            && pdu.payload.len() >= COMMAND_LENGTH
            && pdu.payload[..2] == GET_PROFILES.to_be_bytes()
    })
}

/// The fields of a SUCCESS response after its descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profiles {
    pub protocol_version: u8,
    pub entry_length: u8,
    pub reserved: u8,
    pub entries: Vec<Entry>,
}

impl Profiles {
    /// `entries` in this tester's version of the query.
    pub fn new(entries: Vec<Entry>) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            entry_length: ENTRY_LENGTH,
            reserved: 0,
            entries,
        }
    }

    /// The response after its protocol ID, to the ENTITY's command.
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = command(DescriptorType::ENTITY, 0).to_vec();
        payload.extend([
            self.protocol_version,
            self.entry_length,
            self.entries.len() as u8,
            self.reserved,
        ]);
        for entry in &self.entries {
            payload.extend([
                entry.profile,
                entry.version_major,
                entry.version_minor,
                entry.flags,
            ]);
        }
        payload
    }

    /// Reads a response after its protocol ID, or says what is wrong with
    /// it.
    pub fn decode(payload: &[u8]) -> Result<Self, String> {
        let Some(head) = payload.get(..HEAD_LENGTH) else {
            return Err(format!(
                "its response has {} octets after the protocol_id, below the {HEAD_LENGTH} \
                 before the entries",
                payload.len()
            ));
        };
        if head[..COMMAND_LENGTH] != command(DescriptorType::ENTITY, 0) {
            return Err(
                "its response does not begin with the command's fields: u 0, GET_PROFILES, \
                 ENTITY 0"
                    .to_owned(),
            );
        }
        let (entry_length, count) = (head[7], usize::from(head[8]));
        if entry_length < ENTRY_LENGTH {
            return Err(format!(
                "its entry_length is {entry_length}, below {ENTRY_LENGTH}"
            ));
        }
        let entries: Vec<Entry> = payload[HEAD_LENGTH..]
            .chunks_exact(usize::from(entry_length))
            .take(count)
            .map(|octets| Entry {
                profile: octets[0],
                version_major: octets[1],
                version_minor: octets[2],
                flags: octets[3],
            })
            .collect();
        if entries.len() < count {
            return Err(format!(
                "its profile_count is {count}, and its response has room for {}",
                entries.len()
            ));
        }
        Ok(Self {
            protocol_version: head[6],
            entry_length,
            reserved: head[9],
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(key: &str, version: &str) -> ProfileClaim {
        ProfileClaim {
            key: key.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn a_response_reads_back_as_written() {
        let core = Entry::of(&claim("avb_core", "1.0-draft"), flags::TALKER).expect("an entry");
        let audio = Entry::of(&claim("audio_basic", "2.11"), flags::LISTENER).expect("an entry");
        let profiles = Profiles::new(vec![core, audio]);
        let payload = profiles.encode();
        assert_eq!(
            payload,
            [0, 0, 0, 0, 0, 0, 1, 4, 2, 0, 1, 1, 0, 0x81, 4, 2, 11, 0x02]
        );
        assert_eq!(Profiles::decode(&payload), Ok(profiles));
        assert_eq!(core.to_string(), "avb_core 1.0-draft (talker)");
        assert_eq!(audio.to_string(), "audio_basic 2.11 (listener)");
    }

    #[test]
    fn longer_entries_of_a_later_version_are_read() {
        let payload = [
            0, 0, 0, 0, 0, 0, 2, 6, 2, 0, 1, 1, 0, 1, 9, 9, 4, 1, 0, 2, 9, 9, 7,
        ];
        let profiles = Profiles::decode(&payload).expect("a response");
        let numbers: Vec<u8> = profiles.entries.iter().map(|entry| entry.profile).collect();
        assert_eq!(numbers, [1, 4]);
    }

    #[test]
    fn a_response_that_does_not_fit_is_told() {
        let short_entries = [0, 0, 0, 0, 0, 0, 1, 3, 1, 0, 1, 1, 0];
        let cut_off = [0, 0, 0, 0, 0, 0, 1, 4, 2, 0, 1, 1, 0, 1];
        let other_descriptor = [0, 0, 0, 1, 0, 0, 1, 4, 0, 0];
        let unsolicited = [0x80, 0, 0, 0, 0, 0, 1, 4, 0, 0];
        for payload in [
            &[0, 0, 0, 0, 0, 0][..],
            &short_entries,
            &cut_off,
            &other_descriptor,
            &unsolicited,
        ] {
            assert!(Profiles::decode(payload).is_err(), "{payload:?}");
        }
    }

    #[test]
    fn a_version_of_another_form_has_no_entry() {
        for version in ["1", "1.0-beta", "1.0.0", "300.0"] {
            assert_eq!(Entry::of(&claim("avb_core", version), 0), None, "{version}");
        }
        assert_eq!(Entry::of(&claim("another", "1.0"), 0), None);
    }
}
