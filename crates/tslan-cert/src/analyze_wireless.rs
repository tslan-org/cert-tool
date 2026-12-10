//! `tslan-cert analyze-wireless`: the AVB Wireless checks that read a
//! capture of the air, and of the access point's wired port if given,
//! rather than a run on a test port.
//!
//! The operator takes the capture with a monitor-mode card beside the
//! DUT; the guide says how. Each check prints as a test of `run` does,
//! timed from the first frame of the capture.

use std::path::Path;
use std::process::ExitCode;

use tslan_cert_engine::wireless_air::{self, AirCheck};
use tslan_cert_engine::wireless_capture::{self, Capture, WiredCapture};
use tslan_cert_engine::{SECOND, Verdict, plural};
use tslan_cert_report::{Knowledge, TestResult, VERDICTS};
use tslan_cert_suites::Pics;

/// A capture shorter than this holds too few beacons and declarations for
/// most checks.
const SHORT_CAPTURE_SECONDS: i128 = 60;

/// The checks' results, as `run` records a test's.
fn results(checks: &[AirCheck], capture: &Capture, knowledge: &Knowledge) -> Vec<TestResult> {
    let started = capture.frames.first().map_or(0, |frame| frame.time);
    checks
        .iter()
        .map(|check| {
            let requirement = knowledge
                .requirement(check.requirement)
                .map(|(_, requirement)| requirement);
            let mut result = TestResult::new(
                check.id,
                check.requirement,
                requirement.map_or("", |requirement| requirement.text.as_str()),
                requirement.map_or("", |requirement| requirement.reference.as_str()),
                check.title,
                started,
                &check.outcome,
            );
            result.seconds = capture.span() as f64 / SECOND as f64;
            result
        })
        .collect()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Runs the capture checks and prints them; with `out`, also writes the
/// results there as JSON.
pub fn command(
    capture_path: &Path,
    wired_path: Option<&Path>,
    pics: &Pics,
    out: Option<&Path>,
) -> Result<ExitCode, String> {
    let knowledge = Knowledge::builtin()?;
    let capture = wireless_capture::read_capture(&read(capture_path)?)
        .map_err(|error| format!("{}: {error}", capture_path.display()))?;
    let wired: Option<WiredCapture> = match wired_path {
        Some(path) => Some(
            wireless_capture::read_wired_capture(&read(path)?)
                .map_err(|error| format!("{}: {error}", path.display()))?,
        ),
        None => None,
    };
    let span = capture.span();
    say!(
        "{}: {}, {:.1} s; {} with a bad FCS, {} that do not decode",
        capture_path.display(),
        plural(capture.frames.len(), "frame", "frames"),
        span as f64 / SECOND as f64,
        capture.bad_fcs,
        capture.undecodable
    );
    if let (Some(path), Some(wired)) = (wired_path, &wired) {
        say!(
            "{}: {} of the wired port, {} that do not decode",
            path.display(),
            plural(wired.frames.len(), "frame", "frames"),
            wired.undecodable
        );
    }
    if span < SHORT_CAPTURE_SECONDS * SECOND {
        say!(
            "warning: the capture is under {SHORT_CAPTURE_SECONDS} s, too short for several checks: capture for a few minutes"
        );
    }
    if capture.frames.iter().any(|frame| frame.header.protected) {
        say!(
            "warning: the BSS is protected, so the checks see only frame headers and most end INCONCLUSIVE: capture an open BSS for testing"
        );
    }
    say!("");

    let checks = wireless_air::analyze_with_wired(&capture, wired.as_ref(), pics);
    let results = results(&checks, &capture, &knowledge);
    for result in &results {
        say!("{}", result.line());
        if result.verdict() != Some(Verdict::Pass)
            && result.verdict() != Some(Verdict::NotApplicable)
        {
            say!("{}", result.details().trim_end_matches('\n'));
        }
    }
    let totals: Vec<String> = VERDICTS
        .into_iter()
        .filter_map(|verdict| {
            let count = results
                .iter()
                .filter(|result| result.verdict() == Some(verdict))
                .count();
            (count > 0).then(|| format!("{count} {}", verdict.label()))
        })
        .collect();
    say!(
        "\n{}: {}",
        plural(results.len(), "check", "checks"),
        totals.join(", ")
    );
    if let Some(out) = out {
        let json = serde_json::to_string_pretty(&results)
            .map_err(|error| format!("the results do not encode: {error}"))?;
        std::fs::write(out, json + "\n")
            .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
        say!("results in {}", out.display());
    }
    let failed = results
        .iter()
        .any(|result| result.verdict() == Some(Verdict::Fail));
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
