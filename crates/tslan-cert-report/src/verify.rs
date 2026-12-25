//! The checks `tslan-cert verify` makes of a bundle, without the DUT.
//!
//! Each check has a name, as the bundle contract gives them:
//!
//! - `manifest`: `manifest.json` reads and has format 1.
//! - `hashes`: every file listed matches its hash, and no other file is
//!   present but `manifest.json` and, at the bundle's root, a listing's
//!   own `submission.toml` and `status.toml`, which are seen and not
//!   checked.
//! - `release`: the tool version is a release, and the run was a
//!   certification run, on hardware time stamps.
//! - `coverage`: every requirement of every profile the PICS claims is
//!   covered: each of its tests has a result, each of its checks on a
//!   capture of the air that applies has one, or it is declared or not
//!   testable.
//! - `verdicts`: no FAIL, and no INCONCLUSIVE in a requirement that is
//!   not a recommendation.
//! - `evidence`: every test that ran has its capture, which reads, holds
//!   only frames of the test's own time, and, where the test says how,
//!   gives the same values again; the checks on a capture of the air come
//!   out the same when computed again from the bundle's capture.
//! - `size`: the bundle is under 50 MB.
//!
//! A bundle that cannot be read at all (not a folder, no manifest,
//! `manifest.json` or `results.json` that is not JSON of the right form)
//! is unreadable, which `tslan-cert verify` exits 2 for.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tslan_cert_engine::record::{Direction, read_pcapng};
use tslan_cert_engine::wireless_air::AIR_CHECKS;
use tslan_cert_engine::{Nanos, Pics, SECOND, Verdict};

use crate::bundle::{MANIFEST, MOST_BYTES, Manifest, PICS, RESULTS, file_hash};
use crate::coverage::Covered;
use crate::escape::markdown_cell;
use crate::{FORMAT, Knowledge, RunReport, TOOL, TimeStamps, evidence};

/// The files a listing in the certifications repository adds beside a
/// bundle's own, at its root, which `verify` sees and does not check.
pub const LISTING_FILES: [&str; 2] = ["submission.toml", "status.toml"];

/// The most problems a check's detail names before it counts the rest.
const MOST_NAMED: usize = 6;

/// One check and its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// A requirement and its verdict in the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementVerdict {
    pub id: String,
    pub verdict: String,
}

/// What `verify` may let pass.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Skips the `release` check, for testing.
    pub allow_unreleased: bool,
}

/// The result of checking a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verification {
    /// Whether the bundle could be read at all.
    #[serde(skip)]
    pub readable: bool,
    pub passed: bool,
    pub checks: Vec<Check>,
    pub requirements: Vec<RequirementVerdict>,
    /// Files seen in the bundle and not checked: a listing's own.
    pub unchecked: Vec<String>,
}

impl Verification {
    fn new(checks: Vec<Check>, readable: bool) -> Self {
        let passed = readable && checks.iter().all(|check| check.passed);
        Self {
            readable,
            passed,
            checks,
            requirements: Vec::new(),
            unchecked: Vec::new(),
        }
    }

    /// The exit status of `tslan-cert verify`: 0 when every check
    /// passed, 1 when one failed, 2 when the bundle could not be read.
    pub fn exit_code(&self) -> u8 {
        if !self.readable {
            2
        } else if self.passed {
            0
        } else {
            1
        }
    }

    /// The check with this name.
    pub fn check(&self, name: &str) -> Option<&Check> {
        self.checks.iter().find(|check| check.name == name)
    }

    fn failed_names(&self) -> Vec<&'static str> {
        self.checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.name)
            .collect()
    }

    fn closing_line(&self) -> String {
        if self.passed {
            format!("the bundle passes all {} checks", self.checks.len())
        } else if !self.readable {
            "the bundle cannot be read".to_owned()
        } else {
            let failed = self.failed_names();
            format!(
                "the bundle fails {} of {} checks: {}",
                failed.len(),
                self.checks.len(),
                failed.join(", ")
            )
        }
    }

    /// One line per check, then one per requirement with its verdict.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for check in &self.checks {
            text.push_str(&format!(
                "{:<4}  {:<9} {}\n",
                if check.passed { "PASS" } else { "FAIL" },
                check.name,
                check.detail
            ));
        }
        if !self.unchecked.is_empty() {
            text.push_str(&format!(
                "seen and not checked, a listing's own: {}\n",
                self.unchecked.join(", ")
            ));
        }
        if !self.requirements.is_empty() {
            text.push('\n');
            for requirement in &self.requirements {
                text.push_str(&format!("{:<10} {}\n", requirement.id, requirement.verdict));
            }
        }
        text.push('\n');
        text.push_str(&self.closing_line());
        text.push('\n');
        text
    }

    /// `{"passed", "checks", "requirements"}`, and `unchecked`, the
    /// listing files seen and not checked.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| format!("{{\"passed\": false, \"error\": \"{error}\"}}"))
    }

    /// A Markdown summary, for `$GITHUB_STEP_SUMMARY`.
    pub fn to_markdown(&self) -> String {
        let mut markdown = format!(
            "## tslan-cert verify: {}\n\n{}\n\n| Check | Result | Detail |\n|---|---|---|\n",
            if self.passed { "passed" } else { "failed" },
            markdown_cell(&self.closing_line())
        );
        for check in &self.checks {
            markdown.push_str(&format!(
                "| {} | {} | {} |\n",
                check.name,
                if check.passed { "PASS" } else { "**FAIL**" },
                markdown_cell(&check.detail)
            ));
        }
        if !self.unchecked.is_empty() {
            markdown.push_str(&format!(
                "\nSeen and not checked, a listing's own files: {}.\n",
                self.unchecked
                    .iter()
                    .map(|name| format!("`{}`", markdown_cell(name)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !self.requirements.is_empty() {
            markdown.push_str("\n### Requirements\n\n| Requirement | Verdict |\n|---|---|\n");
            for requirement in &self.requirements {
                markdown.push_str(&format!(
                    "| {} | {} |\n",
                    markdown_cell(&requirement.id),
                    markdown_cell(&requirement.verdict)
                ));
            }
        }
        markdown
    }
}

fn passed(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        passed: true,
        detail: detail.into(),
    }
}

fn failed(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        passed: false,
        detail: detail.into(),
    }
}

/// A check from its problems: passed with `detail` when there are none,
/// or failed, naming the first few.
fn from_problems(name: &'static str, problems: &[String], detail: String) -> Check {
    if problems.is_empty() {
        return passed(name, detail);
    }
    let mut text = problems[..problems.len().min(MOST_NAMED)].join("; ");
    if problems.len() > MOST_NAMED {
        text.push_str(&format!("; and {} more", problems.len() - MOST_NAMED));
    }
    failed(name, text)
}

/// Every file under `directory`, by its path from it with `/` between
/// folders, sorted, and whether it is a link.
fn files_under(directory: &Path) -> Result<Vec<(String, PathBuf, bool)>, String> {
    let mut found = Vec::new();
    let mut folders = vec![directory.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = std::fs::read_dir(&folder)
            .map_err(|error| format!("cannot read {}: {error}", folder.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", folder.display()))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(directory)
                .map_err(|_| format!("{} is outside the bundle", path.display()))?
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            found.push((relative, path, kind.is_symlink()));
        }
    }
    found.sort();
    Ok(found)
}

/// Whether a manifest's path names a file inside the bundle.
fn is_bundle_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn is_hash(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .chars()
                .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character))
    })
}

/// A version that is a release: numbers and dots, three of them, with no
/// pre-release (`-dev`) or build (`+...`) part.
pub fn is_release(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.chars().all(|character| character.is_ascii_digit())
        })
}

fn read_manifest(bundle: &Path) -> Result<Manifest, String> {
    let path = bundle.join(MANIFEST);
    let text = std::fs::read_to_string(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "the bundle has no manifest.json".to_owned()
        } else {
            format!("cannot read manifest.json: {error}")
        }
    })?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("manifest.json is not JSON: {error}"))?;
    let format = value.get("format").and_then(serde_json::Value::as_u64);
    if format != Some(u64::from(FORMAT)) {
        return Err(match format {
            Some(format) => {
                format!("manifest.json has format {format}, and this tool reads format {FORMAT}")
            }
            None => "manifest.json has no format".to_owned(),
        });
    }
    serde_json::from_value(value).map_err(|error| format!("manifest.json does not read: {error}"))
}

fn manifest_check(manifest: &Manifest, report: Option<&RunReport>) -> Check {
    let mut problems = Vec::new();
    if manifest.tool != TOOL {
        problems.push(format!(
            "the manifest names the tool {}, not {TOOL}",
            manifest.tool
        ));
    }
    if let Some(report) = report {
        if report.tool_version != manifest.tool_version {
            problems.push(format!(
                "results.json was written by version {}, and the manifest says {}",
                report.tool_version, manifest.tool_version
            ));
        }
        if report.certify != manifest.certify {
            problems.push(format!(
                "results.json says certify is {}, and the manifest {}",
                report.certify, manifest.certify
            ));
        }
    }
    from_problems(
        "manifest",
        &problems,
        format!(
            "format {FORMAT}, {} {}, made {}, {} files listed",
            manifest.tool,
            manifest.tool_version,
            manifest.created,
            manifest.files.len()
        ),
    )
}

/// The `hashes` check, and the listing files seen and not checked.
fn hashes_check(bundle: &Path, manifest: &Manifest) -> (Check, Vec<String>) {
    let mut problems = Vec::new();
    let mut unchecked = Vec::new();
    let present = match files_under(bundle) {
        Ok(present) => present,
        Err(error) => return (failed("hashes", error), unchecked),
    };
    for (relative, _, link) in &present {
        if relative == MANIFEST {
            continue;
        }
        if LISTING_FILES.contains(&relative.as_str()) {
            unchecked.push(relative.clone());
            continue;
        }
        if *link {
            problems.push(format!("{relative} is a link, not a file"));
        } else if !manifest.files.contains_key(relative) {
            problems.push(format!(
                "{relative} is in the bundle but not in the manifest"
            ));
        }
    }
    let mut matched = 0;
    for (name, hash) in &manifest.files {
        if !is_bundle_path(name) || name == MANIFEST || LISTING_FILES.contains(&name.as_str()) {
            problems.push(format!(
                "the manifest lists {name}, which a bundle cannot hold"
            ));
            continue;
        }
        if !is_hash(hash) {
            problems.push(format!(
                "the manifest gives {name} the hash {hash}, not sha256: and 64 lowercase hex digits"
            ));
            continue;
        }
        let Some((_, path, false)) = present.iter().find(|(relative, ..)| relative == name) else {
            if !present.iter().any(|(relative, ..)| relative == name) {
                problems.push(format!("{name} is in the manifest but not in the bundle"));
            }
            continue;
        };
        match std::fs::read(path) {
            Ok(bytes) if file_hash(&bytes) == *hash => matched += 1,
            Ok(_) => problems.push(format!("{name} does not match its hash")),
            Err(error) => problems.push(format!("cannot read {name}: {error}")),
        }
    }
    let mut detail = format!("{matched} files match their hashes, and no other file is present");
    if !unchecked.is_empty() {
        detail.push_str(&format!(
            "; {} seen and not checked, a listing's own",
            unchecked.join(" and ")
        ));
    }
    (from_problems("hashes", &problems, detail), unchecked)
}

fn release_check(manifest: &Manifest, report: Option<&RunReport>, options: &Options) -> Check {
    if options.allow_unreleased {
        return passed("release", "not checked (--allow-unreleased)");
    }
    let mut problems = Vec::new();
    if !is_release(&manifest.tool_version) {
        problems.push(format!(
            "tslan-cert {} is not a release, so it cannot certify",
            manifest.tool_version
        ));
    }
    let time_stamps = report.map(|report| report.time_stamps);
    if !manifest.certify {
        let why = match time_stamps {
            Some(TimeStamps::Software) => {
                ", and it ran on software time stamps, which cannot certify: run it on a port with a hardware clock"
            }
            Some(TimeStamps::Simulated) => {
                ", and it ran against the simulated device, which cannot certify"
            }
            _ => "",
        };
        problems.push(format!(
            "certify is false: the run was not `tslan-cert run --certify`{why}"
        ));
    } else if let Some(time_stamps) = time_stamps
        && time_stamps != TimeStamps::Hardware
    {
        problems.push(format!(
            "certify is true, yet results.json says the run used {} time stamps",
            time_stamps.describe()
        ));
    }
    from_problems(
        "release",
        &problems,
        format!(
            "tslan-cert {} is a release, and the run was a certification run on hardware time stamps",
            manifest.tool_version
        ),
    )
}

fn coverage_check(report: &RunReport, pics: Result<&Pics, &str>, knowledge: &Knowledge) -> Check {
    let pics = match pics {
        Ok(pics) => pics,
        Err(reason) => {
            return failed(
                "coverage",
                format!("cannot tell what the DUT claims: {reason}"),
            );
        }
    };
    let mut problems = Vec::new();
    let mut counted = Vec::new();
    if pics.profiles.is_empty() {
        problems.push("the PICS claims no profile".to_owned());
    }
    for claim in &pics.profiles {
        let Some(profile) = knowledge.profile(&claim.key) else {
            problems.push(format!(
                "the PICS claims {}, a profile tslan-cert {} does not carry",
                claim.key, knowledge.tool_version
            ));
            continue;
        };
        if profile.version != claim.version {
            problems.push(format!(
                "the PICS claims {} {}, and tslan-cert {} carries {}",
                claim.key, claim.version, knowledge.tool_version, profile.version
            ));
            continue;
        }
        let mut tested = 0;
        let mut captured = 0;
        let mut included = 0;
        let mut untested = 0;
        let mut without = Vec::new();
        for requirement in &profile.requirements {
            match knowledge.covered(&requirement.id) {
                Covered::Tests(tests) => {
                    tested += 1;
                    for test in tests {
                        let result = report.results.iter().find(|result| result.test == test);
                        match result {
                            None => problems.push(format!(
                                "{test} ({}) has no result in results.json",
                                requirement.id
                            )),
                            Some(result) if result.verdict() == Some(Verdict::NotApplicable) => {
                                let applies = knowledge
                                    .test(test)
                                    .is_some_and(|case| (case.applies)(pics).is_none());
                                if applies {
                                    problems.push(format!(
                                        "{test} is NOT APPLICABLE in results.json, yet applies to the PICS"
                                    ));
                                }
                            }
                            Some(_) => {}
                        }
                    }
                }
                Covered::Captures(checks) => {
                    captured += 1;
                    for check in checks {
                        let applies = AIR_CHECKS
                            .iter()
                            .find(|info| info.id == check)
                            .is_some_and(|info| (info.applies)(pics).is_none());
                        let result = report.results.iter().find(|result| result.test == check);
                        match result {
                            None if applies => problems.push(format!(
                                "{check} ({}) has no result: add the capture checks to the bundle with tslan-cert analyze-wireless --bundle",
                                requirement.id
                            )),
                            Some(result)
                                if applies
                                    && result.verdict() == Some(Verdict::NotApplicable) =>
                            {
                                problems.push(format!(
                                    "{check} is NOT APPLICABLE in results.json, yet applies to the PICS"
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                Covered::Profile(key) => {
                    included += 1;
                    let needed = knowledge
                        .included_by(&requirement.id)
                        .is_some_and(|entry| (entry.when)(pics).is_none());
                    if needed && !pics.claims(key) {
                        problems.push(format!(
                            "{} is the whole of {key}, which the PICS does not claim",
                            requirement.id
                        ));
                    }
                }
                Covered::Declared(_) | Covered::NotTestable(_) => untested += 1,
                Covered::NotYet => without.push(requirement.id.as_str()),
            }
        }
        if !without.is_empty() {
            problems.push(format!(
                "{} {}: {} of its {} requirements have no test in tslan-cert {}, and no reason why not: {}",
                claim.key,
                claim.version,
                without.len(),
                profile.requirements.len(),
                knowledge.tool_version,
                without.join(", ")
            ));
        }
        let captured = if captured > 0 {
            format!(", {captured} by capture checks")
        } else {
            String::new()
        };
        let included = if included > 0 {
            format!(", {included} by another profile")
        } else {
            String::new()
        };
        counted.push(format!(
            "{} {}: {} requirements, {tested} tested{captured}{included}, {untested} declared or not testable",
            claim.key,
            claim.version,
            profile.requirements.len()
        ));
    }
    let mut check = from_problems("coverage", &problems, counted.join("; "));
    if report.tool_version != knowledge.tool_version {
        check.detail = format!(
            "{} (checked against the tests of tslan-cert {}; the bundle was made with {})",
            check.detail, knowledge.tool_version, report.tool_version
        );
    }
    check
}

fn verdicts_check(report: &RunReport, knowledge: &Knowledge) -> Check {
    let blocking = report.blocking(knowledge);
    let warnings = report.count(Verdict::Warn);
    from_problems(
        "verdicts",
        &blocking,
        format!(
            "no FAIL, and no INCONCLUSIVE in a requirement that is not a recommendation; {warnings} WARN"
        ),
    )
}

/// The checks on a capture of the air, computed again from the bundle's
/// captures with its PICS: the problems found, and how many came out the
/// same.
fn air_evidence(
    bundle: &Path,
    report: &RunReport,
    manifest: &Manifest,
    pics: Option<&Pics>,
    knowledge: &Knowledge,
) -> (Vec<String>, usize) {
    let recorded: Vec<&crate::TestResult> = report
        .results
        .iter()
        .filter(|result| crate::air::is_air_check(&result.test))
        .collect();
    let Some(first) = recorded.first() else {
        return (Vec::new(), 0);
    };
    let Some(air_name) = &first.capture else {
        return (
            vec![format!(
                "{} is a capture check, and names no capture of the air",
                first.test
            )],
            0,
        );
    };
    if let Some(other) = recorded
        .iter()
        .find(|result| result.capture.as_ref() != Some(air_name))
    {
        return (
            vec![format!(
                "{} and {} name different captures of the air",
                first.test, other.test
            )],
            0,
        );
    }
    if !crate::air::is_capture_name(air_name) {
        return (
            vec![format!(
                "the capture checks name {air_name}, not wireless/air.pcapng or wireless/air.pcap"
            )],
            0,
        );
    }
    let Some(pics) = pics else {
        return (
            vec!["cannot compute the capture checks again without the PICS".to_owned()],
            0,
        );
    };
    let air = match std::fs::read(bundle.join(air_name)) {
        Ok(bytes) => bytes,
        Err(error) => return (vec![format!("cannot read {air_name}: {error}")], 0),
    };
    let wired_name = manifest
        .files
        .keys()
        .find(|name| crate::air::is_capture_name(name) && name.starts_with("wireless/wired."));
    let wired = match wired_name {
        Some(name) => match std::fs::read(bundle.join(name)) {
            Ok(bytes) => Some(bytes),
            Err(error) => return (vec![format!("cannot read {name}: {error}")], 0),
        },
        None => None,
    };
    match crate::air::recheck(&recorded, &air, wired.as_deref(), pics, knowledge) {
        Ok(same) => (Vec::new(), same.len()),
        Err(problems) => (problems, 0),
    }
}

fn evidence_check(
    bundle: &Path,
    report: &RunReport,
    manifest: &Manifest,
    pics: Option<&Pics>,
    knowledge: &Knowledge,
) -> Check {
    const SLACK: Nanos = 1_000;
    let (mut problems, air_checks) = air_evidence(bundle, report, manifest, pics, knowledge);
    let mut read = 0;
    let mut recomputed = Vec::new();
    for result in &report.results {
        if crate::air::is_air_check(&result.test) {
            continue;
        }
        let ran = result.verdict() != Some(Verdict::NotApplicable);
        let Some(name) = &result.capture else {
            if ran {
                problems.push(format!("{} ran, and names no capture", result.test));
            }
            continue;
        };
        if !is_bundle_path(name) {
            problems.push(format!(
                "{} names the capture {name}, outside the bundle",
                result.test
            ));
            continue;
        }
        let bytes = match std::fs::read(bundle.join(name)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                problems.push(format!("{}'s capture {name} is missing", result.test));
                continue;
            }
            Err(error) => {
                problems.push(format!("cannot read {name}: {error}"));
                continue;
            }
        };
        let capture = match read_pcapng(&bytes) {
            Ok(capture) => capture,
            Err(error) => {
                problems.push(format!(
                    "{}'s capture {name} does not read: {error}",
                    result.test
                ));
                continue;
            }
        };
        read += 1;
        let duration = (result.seconds * SECOND as f64).round() as Nanos;
        for line in &result.evidence {
            if (line.seconds * SECOND as f64).round() as Nanos > duration + SLACK {
                problems.push(format!(
                    "{} cites evidence at {:.3} s, after it ended at {:.3} s",
                    result.test, line.seconds, result.seconds
                ));
                break;
            }
        }
        if let Some(started) = result.started_ns.map(Nanos::from) {
            let ended = started + duration;
            let outside = capture.frames.iter().find(|recorded| {
                recorded.time > ended + SLACK
                    || (recorded.direction == Direction::Sent && recorded.time < started - SLACK)
            });
            if let Some(recorded) = outside {
                problems.push(format!(
                    "{}'s capture has a frame {} at {:.3} s, outside the test",
                    result.test,
                    recorded.direction.comment(),
                    (recorded.time - started) as f64 / SECOND as f64
                ));
                continue;
            }
        }
        let comparable = matches!(result.verdict(), Some(Verdict::Pass | Verdict::Fail));
        if let Some(recompute) = evidence::recompute(&result.test).filter(|_| comparable) {
            match evidence::check(recompute, &capture, result) {
                Ok(_) => recomputed.push(result.test.as_str()),
                Err(problem) => problems.push(problem),
            }
        }
    }
    let mut detail = format!("{read} captures read, each within its test's time");
    if !recomputed.is_empty() {
        detail.push_str(&format!(
            "; the values of {} computed again from their captures, and the same",
            recomputed.join(", ")
        ));
    }
    if air_checks > 0 {
        detail.push_str(&format!(
            "; the {air_checks} capture checks computed again from the capture of the air, and the same"
        ));
    }
    from_problems("evidence", &problems, detail)
}

fn size_check(bundle: &Path, limit: u64) -> Check {
    let total: u64 = match files_under(bundle) {
        Ok(files) => files
            .iter()
            .filter_map(|(_, path, _)| std::fs::symlink_metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum(),
        Err(error) => return failed("size", error),
    };
    let megabytes = |bytes: u64| bytes as f64 / 1_000_000.0;
    let detail = format!(
        "{:.1} MB, of the {:.0} MB a bundle may take",
        megabytes(total),
        megabytes(limit)
    );
    if total < limit {
        passed("size", detail)
    } else {
        failed("size", format!("{detail}: too large"))
    }
}

/// Each requirement of the claimed profiles, then any other a test of
/// which ran, with its verdict.
fn requirement_verdicts(
    report: &RunReport,
    pics: Option<&Pics>,
    knowledge: &Knowledge,
) -> Vec<RequirementVerdict> {
    let mut verdicts: Vec<RequirementVerdict> = Vec::new();
    if let Some(pics) = pics {
        for claim in &pics.profiles {
            let Some(profile) = knowledge.profile(&claim.key) else {
                continue;
            };
            for requirement in &profile.requirements {
                verdicts.push(RequirementVerdict {
                    id: requirement.id.clone(),
                    verdict: knowledge.requirement_verdict(&requirement.id, &report.results, pics),
                });
            }
        }
    }
    let mut others: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for result in &report.results {
        if result.verdict() == Some(Verdict::NotApplicable)
            || verdicts
                .iter()
                .any(|listed| listed.id == result.requirement)
        {
            continue;
        }
        others
            .entry(result.requirement.as_str())
            .or_default()
            .push(result.verdict.as_str());
    }
    for (requirement, labels) in others {
        let verdict = ["FAIL", "INCONCLUSIVE", "WARN", "PASS", "DECLARED"]
            .into_iter()
            .find(|label| labels.contains(label))
            .unwrap_or("NO RESULT");
        verdicts.push(RequirementVerdict {
            id: requirement.to_owned(),
            verdict: verdict.to_owned(),
        });
    }
    verdicts
}

/// Checks the bundle in `bundle` against what `knowledge` says this tool
/// tests.
pub fn verify(bundle: &Path, knowledge: &Knowledge, options: &Options) -> Verification {
    if !bundle.is_dir() {
        return Verification::new(
            vec![failed(
                "manifest",
                format!("{} is not a folder", bundle.display()),
            )],
            false,
        );
    }
    let manifest = match read_manifest(bundle) {
        Ok(manifest) => manifest,
        Err(reason) => return Verification::new(vec![failed("manifest", reason)], false),
    };
    let report = match std::fs::read_to_string(bundle.join(RESULTS)) {
        Ok(text) => RunReport::from_json(&text)
            .map_err(|error| format!("results.json does not read: {error}")),
        Err(error) => Err(format!("cannot read results.json: {error}")),
    };
    let pics = std::fs::read_to_string(bundle.join(PICS))
        .map_err(|error| format!("cannot read pics.toml: {error}"))
        .and_then(|text| {
            Pics::from_toml(&text).map_err(|error| format!("pics.toml does not read: {error}"))
        });

    let (hashes, unchecked) = hashes_check(bundle, &manifest);
    let mut checks = vec![
        manifest_check(&manifest, report.as_ref().ok()),
        hashes,
        release_check(&manifest, report.as_ref().ok(), options),
    ];
    let readable = report.is_ok();
    let requirements = match &report {
        Ok(report) => {
            checks.push(coverage_check(
                report,
                pics.as_ref().map_err(String::as_str),
                knowledge,
            ));
            checks.push(verdicts_check(report, knowledge));
            checks.push(evidence_check(
                bundle,
                report,
                &manifest,
                pics.as_ref().ok(),
                knowledge,
            ));
            requirement_verdicts(report, pics.as_ref().ok(), knowledge)
        }
        Err(reason) => {
            for name in ["coverage", "verdicts", "evidence"] {
                checks.push(failed(name, format!("not checked: {reason}")));
            }
            Vec::new()
        }
    };
    checks.push(size_check(bundle, MOST_BYTES));
    let mut verification = Verification::new(checks, readable);
    verification.requirements = requirements;
    verification.unchecked = unchecked;
    verification
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_a_release() {
        assert!(is_release("0.1.0"));
        assert!(is_release("1.12.3"));
        assert!(!is_release("0.1.0-dev"));
        assert!(!is_release("0.1.0+local"));
        assert!(!is_release("0.1"));
        assert!(!is_release("v0.1.0"));
    }

    #[test]
    fn tells_a_path_inside_a_bundle() {
        assert!(is_bundle_path("captures/CORE-04.1.pcapng"));
        assert!(!is_bundle_path("../secret"));
        assert!(!is_bundle_path("/etc/passwd"));
        assert!(!is_bundle_path("captures//x"));
        assert!(!is_bundle_path("captures\\x"));
        assert!(!is_bundle_path(""));
    }

    #[test]
    fn refuses_a_bundle_too_large() {
        let directory =
            std::env::temp_dir().join(format!("tslan-cert-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("captures")).unwrap();
        std::fs::write(directory.join("captures/a.pcapng"), [0u8; 600]).unwrap();
        std::fs::write(directory.join("results.json"), [0u8; 400]).unwrap();
        assert!(size_check(&directory, 1001).passed);
        let check = size_check(&directory, 1000);
        assert!(!check.passed);
        assert!(check.detail.ends_with("too large"), "{}", check.detail);
    }

    #[test]
    fn tells_a_hash() {
        assert!(is_hash(&file_hash(b"abc")));
        assert!(!is_hash("sha256:ABC"));
        assert!(!is_hash(&file_hash(b"abc").to_uppercase()));
    }

    #[test]
    fn writes_the_json_the_contract_gives() {
        let mut verification = Verification::new(
            vec![passed("manifest", "ok"), failed("hashes", "x | y")],
            true,
        );
        verification.requirements.push(RequirementVerdict {
            id: "CORE-04".to_owned(),
            verdict: "PASS".to_owned(),
        });
        let json: serde_json::Value = serde_json::from_str(&verification.to_json()).unwrap();
        assert_eq!(json["passed"], false);
        assert_eq!(json["checks"][1]["name"], "hashes");
        assert_eq!(json["checks"][1]["passed"], false);
        assert_eq!(json["checks"][1]["detail"], "x | y");
        assert_eq!(json["requirements"][0]["id"], "CORE-04");
        assert_eq!(json["requirements"][0]["verdict"], "PASS");
        assert_eq!(verification.exit_code(), 1);
        let markdown = verification.to_markdown();
        assert!(markdown.contains("| hashes | **FAIL** | x \\| y |"));
        assert!(markdown.contains("| CORE-04 | PASS |"));
    }
}
