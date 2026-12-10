//! The folder a run writes: its bundle.
//!
//! ```text
//! manifest.json
//! results.json      the run's results
//! report.html       one self-contained page
//! junit.xml
//! pics.toml         the PICS the run used
//! captures/         one pcapng for each test that ran
//! ```
//!
//! `manifest.json` names the tool and its version, whether the run was a
//! certification run, what the DUT reported of itself, the profiles the
//! PICS claims, and the SHA-256 of every other file. A certification
//! submits the bundle as it is, and `tslan-cert verify` checks it.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tslan_cert_engine::Pics;

use crate::{FORMAT, Knowledge, RunReport, TOOL};

/// The folder of the captures, in the bundle.
pub const CAPTURES: &str = "captures";
pub const MANIFEST: &str = "manifest.json";
pub const RESULTS: &str = "results.json";
pub const REPORT: &str = "report.html";
pub const JUNIT: &str = "junit.xml";
pub const PICS: &str = "pics.toml";

/// The largest bundle `verify` accepts, in bytes: 50 MB, where GitHub
/// starts to warn.
pub const MOST_BYTES: u64 = 50_000_000;

/// What the manifest says of the DUT. Items it did not report are null.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestDut {
    /// What was tested, such as "the DUT cabled to enp5s0".
    pub description: String,
    pub entity_id: Option<String>,
    pub entity_name: Option<String>,
    pub firmware: Option<String>,
}

/// A profile and version the PICS claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestProfile {
    pub key: String,
    pub version: String,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub tool: String,
    pub tool_version: String,
    pub certify: bool,
    pub created: String,
    pub dut: ManifestDut,
    pub profiles: Vec<ManifestProfile>,
    /// Every file of the bundle but the manifest, by its path in the
    /// bundle, with `sha256:` and the lowercase hex SHA-256 of its bytes.
    pub files: std::collections::BTreeMap<String, String>,
}

impl Manifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| format!("{{\"error\": \"{error}\"}}"))
    }
}

/// The hash a manifest gives a file: `sha256:` and the lowercase hex
/// SHA-256 of its bytes.
pub fn file_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hash = String::with_capacity(7 + 64);
    hash.push_str("sha256:");
    for byte in digest {
        hash.push_str(&format!("{byte:02x}"));
    }
    hash
}

/// What a bundle holds before it is written.
pub struct Bundle<'a> {
    pub report: &'a RunReport,
    pub pics: &'a Pics,
    /// Each capture, by its path in the bundle, as the results name it.
    pub captures: &'a [(String, Vec<u8>)],
}

/// Removes what an earlier run left in `directory`: the bundle's own
/// files and the captures, and nothing else.
fn clear(directory: &Path) -> Result<(), String> {
    for name in [MANIFEST, RESULTS, REPORT, JUNIT, PICS] {
        let path = directory.join(name);
        if path.is_file() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        }
    }
    let captures = directory.join(CAPTURES);
    let Ok(entries) = std::fs::read_dir(&captures) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "pcapng")
            && path.is_file()
        {
            std::fs::remove_file(&path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        }
    }
    Ok(())
}

fn write(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = directory.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot make {}: {error}", parent.display()))?;
    }
    std::fs::write(&path, bytes)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// The files in a written bundle that are not its own, which `verify`
/// refuses: those another program left in its folder, such as a log.
/// A listing's `submission.toml` and `status.toml` are not counted.
pub fn foreign_files(directory: &Path, manifest: &Manifest) -> Vec<String> {
    let mut foreign = Vec::new();
    let mut folders = vec![directory.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
                continue;
            }
            let Ok(relative) = path.strip_prefix(directory) else {
                continue;
            };
            let name = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let own = name == MANIFEST
                || manifest.files.contains_key(&name)
                || crate::verify::LISTING_FILES.contains(&name.as_str());
            if !own {
                foreign.push(name);
            }
        }
    }
    foreign.sort();
    foreign
}

impl Bundle<'_> {
    /// The manifest of these files.
    fn manifest(&self, files: &[(String, Vec<u8>)]) -> Manifest {
        Manifest {
            format: FORMAT,
            tool: TOOL.to_owned(),
            tool_version: self.report.tool_version.clone(),
            certify: self.report.certify,
            created: self.report.created.clone(),
            dut: ManifestDut {
                description: self.report.dut.clone(),
                entity_id: self.report.dut_identity.entity_id.clone(),
                entity_name: self.report.dut_identity.entity_name.clone(),
                firmware: self.report.dut_identity.firmware.clone(),
            },
            profiles: self
                .pics
                .profiles
                .iter()
                .map(|claim| ManifestProfile {
                    key: claim.key.clone(),
                    version: claim.version.clone(),
                })
                .collect(),
            files: files
                .iter()
                .map(|(name, bytes)| (name.clone(), file_hash(bytes)))
                .collect(),
        }
    }

    /// Writes the bundle into `directory`, which it makes if need be,
    /// after removing what an earlier run left there. Gives back the
    /// manifest.
    pub fn write(&self, directory: &Path, knowledge: &Knowledge) -> Result<Manifest, String> {
        let pics_text = self
            .pics
            .to_toml()
            .map_err(|error| format!("cannot write the PICS: {error}"))?;
        let mut files: Vec<(String, Vec<u8>)> = vec![
            (RESULTS.to_owned(), self.report.to_json().into_bytes()),
            (
                REPORT.to_owned(),
                crate::html::render(self.report, self.pics, &pics_text, knowledge).into_bytes(),
            ),
            (
                JUNIT.to_owned(),
                crate::junit::render(self.report, knowledge).into_bytes(),
            ),
            (PICS.to_owned(), pics_text.into_bytes()),
        ];
        files.extend(self.captures.iter().cloned());

        std::fs::create_dir_all(directory)
            .map_err(|error| format!("cannot make {}: {error}", directory.display()))?;
        clear(directory)?;
        for (name, bytes) in &files {
            write(directory, name, bytes)?;
        }
        let manifest = self.manifest(&files);
        write(directory, MANIFEST, manifest.to_json().as_bytes())?;
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_as_sha256() {
        assert_eq!(
            file_hash(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            file_hash(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn writes_null_for_what_the_dut_did_not_report() {
        let report = RunReport::new(
            "the DUT cabled to enp5s0",
            crate::TimeStamps::Hardware,
            true,
        );
        let pics = Pics::endpoint();
        let bundle = Bundle {
            report: &report,
            pics: &pics,
            captures: &[],
        };
        let manifest = bundle.manifest(&[("results.json".to_owned(), b"{}".to_vec())]);
        let json: serde_json::Value = serde_json::from_str(&manifest.to_json()).unwrap();
        assert_eq!(json["format"], 1);
        assert_eq!(json["tool"], "tslan-cert");
        assert_eq!(json["certify"], true);
        assert!(json["dut"]["entity_id"].is_null());
        assert!(json["dut"]["firmware"].is_null());
        assert_eq!(json["dut"]["description"], "the DUT cabled to enp5s0");
        assert_eq!(json["profiles"][0]["key"], "avb_core");
        assert_eq!(json["profiles"][0]["version"], "0.9-draft");
        assert_eq!(
            json["files"]["results.json"],
            "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
        );
    }
}
