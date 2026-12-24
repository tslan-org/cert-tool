//! The AVB Wireless checks on a capture of the air, as results: what
//! `tslan-cert analyze-wireless` prints and adds to a bundle, and what
//! `verify` computes again from the bundle's own copy of the capture.
//!
//! In a bundle the captures sit in `wireless/`: `air.pcapng` or
//! `air.pcap`, as the operator took it, and `wired.pcapng` or
//! `wired.pcap` when a capture of the access point's wired port was
//! given. Each check's result names the capture of the air.

use tslan_cert_engine::wireless_air::{self, AIR_CHECKS};
use tslan_cert_engine::wireless_capture::{self, Capture, WiredCapture};
use tslan_cert_engine::{Pics, SECOND};

use crate::{Knowledge, TestResult};

/// The folder of the captures the air checks read, in the bundle.
pub const FOLDER: &str = "wireless";

/// The name, before its extension, of the capture of the air.
pub const AIR: &str = "air";

/// The name, before its extension, of the capture of the wired port.
pub const WIRED: &str = "wired";

/// The first bytes of a pcapng file: its Section Header Block's type.
const PCAPNG_MAGIC: [u8; 4] = [0x0a, 0x0d, 0x0d, 0x0a];

/// The path a capture takes in the bundle: `wireless/air.pcapng` or
/// `wireless/air.pcap` for `stem` [`AIR`], by the kind of file it is.
pub fn bundle_name(stem: &str, bytes: &[u8]) -> String {
    let extension = if bytes.starts_with(&PCAPNG_MAGIC) {
        "pcapng"
    } else {
        "pcap"
    };
    format!("{FOLDER}/{stem}.{extension}")
}

/// Whether a path in the bundle is one of the air checks' captures.
pub fn is_capture_name(name: &str) -> bool {
    [AIR, WIRED].into_iter().any(|stem| {
        ["pcapng", "pcap"]
            .into_iter()
            .any(|extension| name == format!("{FOLDER}/{stem}.{extension}"))
    })
}

/// Whether a test ID is an air check's.
pub fn is_air_check(test: &str) -> bool {
    AIR_CHECKS.iter().any(|check| check.id == test)
}

/// Reads the capture of the air and, if given, of the wired port.
pub fn read(air: &[u8], wired: Option<&[u8]>) -> Result<(Capture, Option<WiredCapture>), String> {
    let capture = wireless_capture::read_capture(air).map_err(|error| error.to_string())?;
    let wired = match wired {
        Some(bytes) => {
            Some(wireless_capture::read_wired_capture(bytes).map_err(|error| error.to_string())?)
        }
        None => None,
    };
    Ok((capture, wired))
}

/// Runs every air check on the captures, and gives their results as
/// `run` records a test's, timed from the first frame of the capture.
/// `capture_name` is the capture's path in a bundle, for the results
/// that go into one.
pub fn results(
    capture: &Capture,
    wired: Option<&WiredCapture>,
    pics: &Pics,
    knowledge: &Knowledge,
    capture_name: Option<&str>,
) -> Vec<TestResult> {
    let started = capture.frames.first().map_or(0, |frame| frame.time);
    wireless_air::analyze_with_wired(capture, wired, pics)
        .iter()
        .map(|check| {
            let requirement = knowledge
                .requirement(check.requirement)
                .map(|(_, requirement)| requirement);
            let mut result = TestResult::new(
                check.id,
                check.requirement,
                &requirement.map_or_else(String::new, |requirement| requirement.described()),
                requirement.map_or("", |requirement| requirement.reference.as_str()),
                check.title,
                started,
                &check.outcome,
            );
            result.seconds = capture.span() as f64 / SECOND as f64;
            result.capture = capture_name.map(str::to_owned);
            result
        })
        .collect()
}

/// Computes the air checks again from the captures and compares each
/// result in `recorded` with its own: the problems found, and the IDs of
/// the results that came out the same.
pub fn recheck(
    recorded: &[&TestResult],
    air: &[u8],
    wired: Option<&[u8]>,
    pics: &Pics,
    knowledge: &Knowledge,
) -> Result<Vec<String>, Vec<String>> {
    let (capture, wired) = read(air, wired)
        .map_err(|error| vec![format!("the capture of the air does not read: {error}")])?;
    let fresh = results(&capture, wired.as_ref(), pics, knowledge, None);
    let mut problems = Vec::new();
    let mut same = Vec::new();
    for result in recorded {
        match fresh.iter().find(|again| again.test == result.test) {
            None => problems.push(format!(
                "{} is not a capture check of tslan-cert {}",
                result.test, knowledge.tool_version
            )),
            Some(again) if again.verdict != result.verdict => problems.push(format!(
                "{} is {} in results.json, and {} when computed again from the capture",
                result.test, result.verdict, again.verdict
            )),
            Some(again) if again.summary != result.summary => problems.push(format!(
                "{} says \"{}\" in results.json, and \"{}\" when computed again from the capture",
                result.test, result.summary, again.summary
            )),
            Some(_) => same.push(result.test.clone()),
        }
    }
    if problems.is_empty() {
        Ok(same)
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_capture_by_its_kind() {
        assert_eq!(
            bundle_name(AIR, &[0x0a, 0x0d, 0x0d, 0x0a, 0, 0]),
            "wireless/air.pcapng"
        );
        assert_eq!(
            bundle_name(WIRED, &[0xd4, 0xc3, 0xb2, 0xa1]),
            "wireless/wired.pcap"
        );
        assert!(is_capture_name("wireless/air.pcap"));
        assert!(is_capture_name("wireless/wired.pcapng"));
        assert!(!is_capture_name("wireless/other.pcap"));
        assert!(!is_capture_name("captures/air.pcap"));
    }
}
