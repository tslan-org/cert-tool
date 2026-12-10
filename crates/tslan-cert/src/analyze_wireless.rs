//! `tslan-cert analyze-wireless`: the AVB Wireless checks that read a
//! capture of the air, and of the access point's wired port if given,
//! rather than a run on a test port.
//!
//! The operator takes the capture with a monitor-mode card beside the
//! DUT; the guide says how. Each check prints as a test of `run` does,
//! timed from the first frame of the capture. With `--bundle`, the
//! results and the captures go into the bundle a run wrote, which
//! `verify` then checks with them.

use std::path::Path;
use std::process::ExitCode;

use tslan_cert_engine::wireless_capture;
use tslan_cert_engine::{SECOND, Verdict, plural};
use tslan_cert_report::{Knowledge, VERDICTS, air, bundle};
use tslan_cert_suites::Pics;

/// A capture shorter than this holds too few beacons and declarations for
/// most checks.
const SHORT_CAPTURE_SECONDS: i128 = 60;

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Where the checks' results go besides the terminal.
pub struct Destinations<'a> {
    /// A file for the results as JSON.
    pub out: Option<&'a Path>,
    /// A bundle a run wrote, which takes the results and the captures.
    pub bundle: Option<&'a Path>,
}

/// Runs the capture checks and prints them; then writes the results to
/// `destinations`.
pub fn command(
    capture_path: &Path,
    wired_path: Option<&Path>,
    pics: &Pics,
    destinations: &Destinations,
) -> Result<ExitCode, String> {
    let knowledge = Knowledge::builtin()?;
    let air_bytes = read(capture_path)?;
    let wired_bytes = wired_path.map(read).transpose()?;
    let capture = wireless_capture::read_capture(&air_bytes)
        .map_err(|error| format!("{}: {error}", capture_path.display()))?;
    let wired = match (wired_path, &wired_bytes) {
        (Some(path), Some(bytes)) => Some(
            wireless_capture::read_wired_capture(bytes)
                .map_err(|error| format!("{}: {error}", path.display()))?,
        ),
        _ => None,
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

    let air_name = air::bundle_name(air::AIR, &air_bytes);
    let results = air::results(
        &capture,
        wired.as_ref(),
        pics,
        &knowledge,
        destinations.bundle.map(|_| air_name.as_str()),
    );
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
    if let Some(out) = destinations.out {
        let json = serde_json::to_string_pretty(&results)
            .map_err(|error| format!("the results do not encode: {error}"))?;
        std::fs::write(out, json + "\n")
            .map_err(|error| format!("cannot write {}: {error}", out.display()))?;
        say!("results in {}", out.display());
    }
    if let Some(directory) = destinations.bundle {
        let mut captures = vec![(air_name, air_bytes)];
        if let Some(bytes) = wired_bytes {
            captures.push((air::bundle_name(air::WIRED, &bytes), bytes));
        }
        bundle::add_air_checks(directory, &results, &captures, &knowledge)?;
        say!(
            "added to the bundle in {}: the results, and {}",
            directory.display(),
            captures
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(" and ")
        );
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
