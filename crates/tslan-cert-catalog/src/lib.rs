//! The requirements of each tsLAN profile version, by ID.
//!
//! Each requirement in a profile's Conformance section carries an ID made
//! of the profile's prefix and a number, such as `CORE-04`, written beside
//! it: in a table whose first column is `ID`, or at the start of a list
//! item, as `- LITE-01: ...`. A table row with no ID and a bold
//! requirement names the role the rows after it apply to.
//!
//! The profiles the tool knows are embedded, cut down to their title,
//! version and Conformance section, as copied from tslan-org/profiles by
//! `scripts/sync-profiles.sh`; `profiles/SOURCE` says from which commit.

use core::fmt;

/// One requirement of a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// Its ID, such as `CORE-04`.
    pub id: String,
    /// The role it applies to, as the profile names it, such as "All
    /// devices", if the profile groups its requirements by role.
    pub role: Option<String>,
    /// The requirement as the profile states it.
    pub text: String,
    /// The sections it refers to, such as "§2.2".
    pub reference: String,
}

/// A profile version and its requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its file name without `.md`, such as `avb_core`.
    pub key: String,
    /// Its title, such as "AVB Core Profile".
    pub name: String,
    /// Its version, such as "0.9-draft".
    pub version: String,
    pub requirements: Vec<Requirement>,
}

impl Profile {
    pub fn requirement(&self, id: &str) -> Option<&Requirement> {
        self.requirements
            .iter()
            .find(|requirement| requirement.id == id)
    }
}

/// Why a profile could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    NoTitle,
    NoVersion,
    NoConformance,
    /// A requirement with no ID, at a line counted from 1.
    MissingId(usize),
    DuplicateId(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTitle => write!(formatter, "the profile has no title"),
            Self::NoVersion => write!(formatter, "the profile has no Version line"),
            Self::NoConformance => write!(formatter, "the profile has no Conformance section"),
            Self::MissingId(line) => write!(formatter, "the requirement at line {line} has no ID"),
            Self::DuplicateId(id) => write!(formatter, "{id} is used twice"),
        }
    }
}

impl std::error::Error for ParseError {}

/// The cells of a Markdown table row, an escaped `\|` kept inside its cell.
fn cells(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut characters = inner.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' if characters.peek() == Some(&'|') => {
                cell.push('|');
                characters.next();
            }
            '|' => cells.push(std::mem::take(&mut cell).trim().to_owned()),
            _ => cell.push(character),
        }
    }
    cells.push(cell.trim().to_owned());
    cells
}

fn is_requirement_id(text: &str) -> bool {
    text.split_once('-').is_some_and(|(prefix, number)| {
        !prefix.is_empty()
            && prefix
                .chars()
                .all(|character| character.is_ascii_uppercase())
            && number.len() >= 2
            && number.chars().all(|character| character.is_ascii_digit())
    })
}

fn is_conformance_heading(line: &str) -> bool {
    line.strip_prefix("## ")
        .and_then(|heading| heading.split_once(". "))
        .is_some_and(|(number, title)| {
            number.chars().all(|character| character.is_ascii_digit())
                && title.trim() == "Conformance"
        })
}

/// Reads a profile's title, version and requirements from its Markdown.
pub fn parse_profile(key: &str, markdown: &str) -> Result<Profile, ParseError> {
    let name = markdown
        .lines()
        .find_map(|line| line.strip_prefix("# "))
        .ok_or(ParseError::NoTitle)?
        .trim()
        .to_owned();
    let version = markdown
        .lines()
        .find_map(|line| line.strip_prefix("Version:"))
        .ok_or(ParseError::NoVersion)?
        .trim()
        .to_owned();

    let mut requirements: Vec<Requirement> = Vec::new();
    let mut in_section = false;
    let mut found_section = false;
    let mut header_seen = false;
    let mut role = None;
    for (index, line) in markdown.lines().enumerate() {
        if is_conformance_heading(line) {
            in_section = true;
            found_section = true;
            continue;
        }
        if !in_section {
            continue;
        }
        if line.starts_with("## ") {
            break;
        }
        let line_number = index + 1;
        if line.starts_with('|') {
            let row = cells(line);
            if row
                .iter()
                .all(|cell| cell.chars().all(|character| "-: ".contains(character)))
            {
                continue;
            }
            if !header_seen {
                header_seen = true;
                continue;
            }
            let id = row.first().cloned().unwrap_or_default();
            let text = row.get(1).cloned().unwrap_or_default();
            let reference = row.get(2).cloned().unwrap_or_default();
            if id.is_empty() {
                match text
                    .strip_prefix("**")
                    .and_then(|inner| inner.strip_suffix("**"))
                {
                    Some(heading) => role = Some(heading.to_owned()),
                    None => return Err(ParseError::MissingId(line_number)),
                }
                continue;
            }
            if !is_requirement_id(&id) {
                return Err(ParseError::MissingId(line_number));
            }
            requirements.push(Requirement {
                id,
                role: role.clone(),
                text,
                reference,
            });
        } else if let Some(item) = line.strip_prefix("- ") {
            let Some((id, text)) = item
                .split_once(": ")
                .filter(|(id, _)| is_requirement_id(id))
            else {
                return Err(ParseError::MissingId(line_number));
            };
            requirements.push(Requirement {
                id: id.to_owned(),
                role: None,
                text: text.trim().to_owned(),
                reference: String::new(),
            });
        } else {
            header_seen = false;
        }
    }
    if !found_section {
        return Err(ParseError::NoConformance);
    }
    for (index, requirement) in requirements.iter().enumerate() {
        if requirements[..index]
            .iter()
            .any(|earlier| earlier.id == requirement.id)
        {
            return Err(ParseError::DuplicateId(requirement.id.clone()));
        }
    }
    Ok(Profile {
        key: key.to_owned(),
        name,
        version,
        requirements,
    })
}

/// The profiles embedded in the tool, as `(key, Markdown)`.
pub const EMBEDDED: &[(&str, &str)] = &[
    ("avb_core", include_str!("../profiles/avb_core.md")),
    ("audio_basic", include_str!("../profiles/audio_basic.md")),
    (
        "audio_extended",
        include_str!("../profiles/audio_extended.md"),
    ),
    ("video_basic", include_str!("../profiles/video_basic.md")),
    ("avb_lite", include_str!("../profiles/avb_lite.md")),
    ("avb_wireless", include_str!("../profiles/avb_wireless.md")),
    (
        "voice_assistant",
        include_str!("../profiles/voice_assistant.md"),
    ),
    ("av_calling", include_str!("../profiles/av_calling.md")),
    ("robotics", include_str!("../profiles/robotics.md")),
    (
        "robotics_tscf",
        include_str!("../profiles/robotics_tscf.md"),
    ),
];

/// Where the embedded profiles were copied from.
pub const SOURCE: &str = include_str!("../profiles/SOURCE");

/// The embedded profiles, read.
pub fn builtin() -> Result<Vec<Profile>, ParseError> {
    EMBEDDED
        .iter()
        .map(|(key, markdown)| parse_profile(key, markdown))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Sample Profile\n\nVersion: 1.0-draft\n\n## 3. Conformance\n\n\
        | ID | Requirement | Reference |\n|----|-------------|-----------|\n\
        | | **All devices** | |\n\
        | SAMP-01 | Sends `a \\|\\| b` | §2.2 |\n\
        | SAMP-02 | Keeps it | §2.3 |\n\n## 4. Next\n\n| SAMP-09 | Not read | |\n";

    #[test]
    fn reads_a_table() {
        let profile = parse_profile("sample", SAMPLE).unwrap();
        assert_eq!(profile.name, "Sample Profile");
        assert_eq!(profile.version, "1.0-draft");
        assert_eq!(profile.requirements.len(), 2);
        let first = &profile.requirements[0];
        assert_eq!(first.id, "SAMP-01");
        assert_eq!(first.role.as_deref(), Some("All devices"));
        assert_eq!(first.text, "Sends `a || b`");
        assert_eq!(first.reference, "§2.2");
    }

    #[test]
    fn reads_a_list() {
        let markdown = "# Lite\n\nVersion: 1.0\n\n## 10. Conformance\n\nA device conforms if it:\n\n\
            - LITE-01: Implements it ([§5](#5)).\n- LITE-02: Marks it.\n";
        let profile = parse_profile("lite", markdown).unwrap();
        assert_eq!(profile.requirements.len(), 2);
        assert_eq!(profile.requirements[1].text, "Marks it.");
    }

    #[test]
    fn refuses_a_requirement_without_an_id() {
        let markdown = SAMPLE.replace("| SAMP-02 |", "| |");
        assert_eq!(
            parse_profile("sample", &markdown),
            Err(ParseError::MissingId(11))
        );
    }

    #[test]
    fn refuses_a_repeated_id() {
        let markdown = SAMPLE.replace("SAMP-02", "SAMP-01");
        assert_eq!(
            parse_profile("sample", &markdown),
            Err(ParseError::DuplicateId("SAMP-01".to_owned()))
        );
    }

    #[test]
    fn reads_the_embedded_profiles() {
        let profiles = builtin().unwrap();
        let core = profiles
            .iter()
            .find(|profile| profile.key == "avb_core")
            .unwrap();
        assert_eq!(core.requirements.len(), 33);
        assert_eq!(core.requirement("CORE-04").unwrap().reference, "§2.2");
        assert_eq!(core.requirement("CORE-33").unwrap().reference, "§2.5");

        let count = |key: &str| {
            profiles
                .iter()
                .find(|profile| profile.key == key)
                .map(|profile| profile.requirements.len())
        };
        assert_eq!(count("audio_basic"), Some(7));
        assert_eq!(count("audio_extended"), Some(4));
        assert_eq!(count("video_basic"), Some(27));

        let video = profiles
            .iter()
            .find(|profile| profile.key == "video_basic")
            .unwrap();
        assert_eq!(
            video.requirement("BV-01").unwrap().role.as_deref(),
            Some("Talker and listener")
        );
        assert_eq!(
            video.requirement("BV-02").unwrap().role.as_deref(),
            Some("Talker")
        );
        assert_eq!(video.requirement("BV-27").unwrap().reference, "§5");
    }
}
