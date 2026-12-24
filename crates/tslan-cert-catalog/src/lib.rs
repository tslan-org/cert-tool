//! The requirements of each tsLAN profile version, by ID.
//!
//! Each requirement in a profile's Conformance section carries an ID made
//! of the profile's prefix and a number, such as `CORE-04`, in a table
//! with the columns ID, Requirement, Status and Reference. A row with no
//! ID and a bold requirement names the role the rows after it apply to.
//!
//! The profiles the tool knows are embedded, cut down to their title,
//! version and Conformance section, as copied from tslan-org/profiles by
//! `scripts/sync-profiles.sh`; `profiles/SOURCE` says from which commit.

use core::fmt;

/// How far a profile binds a device to a requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// `M`: binding whenever the condition its text names holds.
    Mandatory,
    /// `R`: a device that leaves it out gets a warning.
    Recommended,
    /// `O`: binding only on a device that claims the option.
    Optional,
}

impl Status {
    fn from_letter(letter: &str) -> Option<Self> {
        match letter {
            "M" => Some(Self::Mandatory),
            "R" => Some(Self::Recommended),
            "O" => Some(Self::Optional),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Mandatory => "mandatory",
            Self::Recommended => "recommended",
            Self::Optional => "optional",
        }
    }
}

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
    pub status: Status,
    /// The sections it refers to, such as "§2.2".
    pub reference: String,
}

impl Requirement {
    /// Its text, with its status unless it is mandatory.
    pub fn described(&self) -> String {
        match self.status {
            Status::Mandatory => self.text.clone(),
            status => format!("{} ({})", self.text, status.name()),
        }
    }
}

/// A profile version and its requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its file name without `.md`, such as `avb_core`.
    pub key: String,
    /// Its title, such as "AVB Core Profile".
    pub name: String,
    /// Its version, such as "1.0-draft".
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
    /// A requirement whose status is not M, R or O.
    BadStatus(String),
    /// A table without the named column.
    NoColumn(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTitle => write!(formatter, "the profile has no title"),
            Self::NoVersion => write!(formatter, "the profile has no Version line"),
            Self::NoConformance => write!(formatter, "the profile has no Conformance section"),
            Self::MissingId(line) => write!(formatter, "the requirement at line {line} has no ID"),
            Self::DuplicateId(id) => write!(formatter, "{id} is used twice"),
            Self::BadStatus(id) => write!(formatter, "the status of {id} is not M, R or O"),
            Self::NoColumn(name) => write!(formatter, "a table has no {name} column"),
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

/// `cell` with each Markdown link reduced to its text.
fn without_links(cell: &str) -> String {
    let mut plain = String::new();
    let mut rest = cell;
    while let Some(start) = rest.find('[') {
        let link = rest[start..].find("](").and_then(|middle| {
            let target = start + middle + 2;
            let end = rest[target..].find(')')?;
            Some((start + middle, target + end + 1))
        });
        let Some((text_end, link_end)) = link else {
            break;
        };
        plain.push_str(&rest[..start]);
        plain.push_str(&rest[start + 1..text_end]);
        rest = &rest[link_end..];
    }
    plain.push_str(rest);
    plain
}

/// Where a table's header puts each column the catalog reads.
struct Columns {
    id: usize,
    requirement: usize,
    status: usize,
    reference: usize,
}

impl Columns {
    fn of(header: &[String]) -> Result<Self, ParseError> {
        let column = |name: &'static str| {
            header
                .iter()
                .position(|cell| cell == name)
                .ok_or(ParseError::NoColumn(name))
        };
        Ok(Self {
            id: column("ID")?,
            requirement: column("Requirement")?,
            status: column("Status")?,
            reference: column("Reference")?,
        })
    }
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
    let mut columns: Option<Columns> = None;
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
            let Some(columns) = &columns else {
                columns = Some(Columns::of(&row)?);
                continue;
            };
            let cell = |index: usize| row.get(index).cloned().unwrap_or_default();
            let id = cell(columns.id);
            let text = cell(columns.requirement);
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
            let Some(status) = Status::from_letter(&cell(columns.status)) else {
                return Err(ParseError::BadStatus(id));
            };
            requirements.push(Requirement {
                id,
                role: role.clone(),
                text,
                status,
                reference: without_links(&cell(columns.reference)),
            });
        } else {
            columns = None;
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
    (
        "video_extended",
        include_str!("../profiles/video_extended.md"),
    ),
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
        | ID | Requirement | Status | Reference |\n|----|----|----|----|\n\
        | | **All devices** | | |\n\
        | SAMP-01 | Sends `a \\|\\| b` | M | §2.2 |\n\
        | SAMP-02 | Keeps it | R | [§2.3](#23-keep), [Next](#next) |\n\n\
        ## 4. Next\n\n| SAMP-09 | Not read | M | |\n";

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
        assert_eq!(first.status, Status::Mandatory);
        assert_eq!(profile.requirements[1].status, Status::Recommended);
        assert_eq!(profile.requirements[1].reference, "§2.3, Next");
        assert_eq!(first.described(), first.text);
        assert_eq!(
            profile.requirements[1].described(),
            "Keeps it (recommended)"
        );
    }

    #[test]
    fn refuses_an_unknown_status_or_a_table_without_one() {
        assert_eq!(
            parse_profile("sample", &SAMPLE.replace("| R |", "| X |")),
            Err(ParseError::BadStatus("SAMP-02".to_owned()))
        );
        assert_eq!(
            parse_profile("sample", &SAMPLE.replace("Status", "State")),
            Err(ParseError::NoColumn("Status"))
        );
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
        assert_eq!(core.requirements.len(), 54);
        assert_eq!(core.requirement("CORE-04").unwrap().reference, "§2.2");
        assert_eq!(core.requirement("CORE-33").unwrap().reference, "§2.5");

        let count = |key: &str| {
            profiles
                .iter()
                .find(|profile| profile.key == key)
                .map(|profile| profile.requirements.len())
        };
        assert_eq!(count("audio_basic"), Some(19));
        assert_eq!(count("audio_extended"), Some(4));
        assert_eq!(count("video_basic"), Some(65));
        assert_eq!(count("video_extended"), Some(22));
        assert_eq!(count("avb_lite"), Some(18));
        assert_eq!(count("avb_wireless"), Some(56));
        assert_eq!(count("av_calling"), Some(57));
        assert_eq!(count("voice_assistant"), Some(26));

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
