//! Bundles from runs against the simulated DUT, written to a temporary
//! folder and checked as `tslan-cert verify` checks them: a good one
//! passes, and each kind of damage fails the check it should, with the
//! exit status it should.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{Harness, Pics};
use tslan_cert_report::bundle::{Bundle, file_hash};
use tslan_cert_report::coverage::Covered;
use tslan_cert_report::verify::{Options, Verification, verify};
use tslan_cert_report::{Knowledge, RunReport, TimeStamps, run_recorded};

/// A fresh, empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("tslan-cert-bundle-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The tool as it is, but carrying only the requirements it covers, so a
/// bundle can pass `coverage` whatever tests other profiles still lack.
fn covered_knowledge() -> Knowledge {
    let mut knowledge = Knowledge::builtin().unwrap();
    let profiles = knowledge
        .profiles
        .iter()
        .map(|profile| {
            let mut profile = profile.clone();
            profile
                .requirements
                .retain(|requirement| knowledge.covered(&requirement.id) != Covered::NotYet);
            profile
        })
        .collect();
    knowledge.profiles = profiles;
    knowledge
}

/// A run's results, and its captures by their paths in the bundle.
type Run = (RunReport, Vec<(String, Vec<u8>)>);

/// Every test against a good simulated endpoint, with its captures: run
/// once, and shared by the tests here.
fn endpoint_run() -> &'static Run {
    static RUN: OnceLock<Run> = OnceLock::new();
    RUN.get_or_init(|| {
        let knowledge = Knowledge::builtin().unwrap();
        let pics = Pics::endpoint();
        let mut report = RunReport::new("simulated DUT, no fault", TimeStamps::Simulated, false);
        let mut captures = Vec::new();
        for case in &knowledge.tests {
            let device = tslan_faulty_dut::device(&pics, None, false);
            let mut harness = SimHarness::new(device, SimConfig::default());
            let ports: Vec<String> = (0..harness.port_count())
                .map(|port| format!("simulated port {port}"))
                .collect();
            let recorded = run_recorded(case, &mut harness, &pics, &knowledge, &ports);
            if let (Some(path), Some(bytes)) = (&recorded.result.capture, recorded.capture) {
                captures.push((path.clone(), bytes));
            }
            report.results.push(recorded.result);
        }
        report.add_untested(&pics, &knowledge);
        (report, captures)
    })
}

/// Writes a bundle of the endpoint run into a new folder. `certify` makes
/// it read as a certification run on hardware time stamps, which a test
/// has no hardware for.
fn write_bundle(name: &str, certify: bool, knowledge: &Knowledge) -> PathBuf {
    let (report, captures) = endpoint_run();
    let mut report = report.clone();
    if certify {
        report.certify = true;
        report.time_stamps = TimeStamps::Hardware;
        report.dut = "the DUT cabled to enp5s0".to_owned();
    }
    let directory = folder(name);
    let pics = Pics::endpoint();
    Bundle {
        report: &report,
        pics: &pics,
        captures,
    }
    .write(&directory, knowledge)
    .unwrap();
    directory
}

fn check(directory: &Path, knowledge: &Knowledge, allow_unreleased: bool) -> Verification {
    verify(directory, knowledge, &Options { allow_unreleased })
}

fn detail<'a>(verification: &'a Verification, name: &str) -> &'a str {
    &verification.check(name).unwrap().detail
}

fn assert_only_failed(verification: &Verification, names: &[&str]) {
    for check in &verification.checks {
        assert_eq!(
            check.passed,
            !names.contains(&check.name),
            "{}: {}\n{}",
            check.name,
            check.detail,
            verification.to_text()
        );
    }
    assert_eq!(verification.exit_code(), 1);
}

/// Changes `manifest.json` with `change`.
fn edit_manifest(directory: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    let path = directory.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    change(&mut manifest);
    std::fs::write(&path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
}

/// Changes a file of the bundle, then gives the manifest its new hash, so
/// only the checks that read the file's content can tell.
fn rewrite(directory: &Path, name: &str, change: impl FnOnce(String) -> String) {
    let path = directory.join(name);
    let changed = change(std::fs::read_to_string(&path).unwrap());
    std::fs::write(&path, &changed).unwrap();
    edit_manifest(directory, |manifest| {
        manifest["files"][name] = serde_json::Value::String(file_hash(changed.as_bytes()));
    });
}

/// Changes the results with `change` and gives the manifest their new
/// hash.
fn rewrite_results(directory: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    rewrite(directory, "results.json", |text| {
        let mut results: serde_json::Value = serde_json::from_str(&text).unwrap();
        change(&mut results);
        serde_json::to_string_pretty(&results).unwrap()
    });
}

fn test_index(results: &serde_json::Value, test: &str) -> usize {
    results["results"]
        .as_array()
        .unwrap()
        .iter()
        .position(|result| result["test"] == test)
        .unwrap()
}

#[test]
fn a_good_bundle_passes() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("good", true, &knowledge);
    let verification = check(&directory, &knowledge, false);
    assert!(verification.passed, "{}", verification.to_text());
    assert_eq!(verification.exit_code(), 0);
    let names: Vec<&str> = verification.checks.iter().map(|check| check.name).collect();
    assert_eq!(
        names,
        [
            "manifest", "hashes", "release", "coverage", "verdicts", "evidence", "size"
        ]
    );
    assert!(detail(&verification, "evidence").contains("CORE-04.1"));
    assert!(
        verification
            .requirements
            .iter()
            .any(|requirement| requirement.id == "CORE-04" && requirement.verdict == "PASS")
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(directory.join("manifest.json")).unwrap())
            .unwrap();
    for name in [
        "results.json",
        "report.html",
        "junit.xml",
        "pics.toml",
        "captures/CORE-04.1.pcapng",
    ] {
        assert!(manifest["files"][name].is_string(), "{name} is not listed");
    }
    assert!(manifest["dut"]["firmware"].is_null());
}

#[test]
fn listing_files_are_seen_and_not_checked() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("listing", true, &knowledge);
    std::fs::write(
        directory.join("submission.toml"),
        "vendor = \"Example Audio\"\n",
    )
    .unwrap();
    std::fs::write(directory.join("status.toml"), "state = \"listed\"\n").unwrap();
    let verification = check(&directory, &knowledge, false);
    assert!(verification.passed, "{}", verification.to_text());
    assert_eq!(verification.unchecked, ["status.toml", "submission.toml"]);
    assert!(detail(&verification, "hashes").contains("seen and not checked"));
    let json: serde_json::Value = serde_json::from_str(&verification.to_json()).unwrap();
    assert_eq!(json["unchecked"][1], "submission.toml");
    assert!(verification.to_markdown().contains("`submission.toml`"));

    std::fs::write(
        directory.join("captures/status.toml"),
        "state = \"listed\"\n",
    )
    .unwrap();
    std::fs::write(directory.join("notes.txt"), "a file nobody listed\n").unwrap();
    let manifest: tslan_cert_report::bundle::Manifest =
        serde_json::from_str(&std::fs::read_to_string(directory.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(
        tslan_cert_report::bundle::foreign_files(&directory, &manifest),
        ["captures/status.toml", "notes.txt"]
    );
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["hashes"]);
    let hashes = detail(&verification, "hashes");
    assert!(
        hashes.contains("notes.txt is in the bundle but not in the manifest"),
        "{hashes}"
    );
    assert!(
        hashes.contains("captures/status.toml is in the bundle"),
        "{hashes}"
    );
}

#[test]
fn a_changed_file_fails_hashes() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("changed", true, &knowledge);
    let report = directory.join("report.html");
    let page = std::fs::read_to_string(&report).unwrap();
    std::fs::write(&report, page + "<!-- changed -->\n").unwrap();
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["hashes"]);
    assert_eq!(
        detail(&verification, "hashes"),
        "report.html does not match its hash"
    );
}

#[test]
fn a_missing_capture_fails_hashes_and_evidence() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("missing-capture", true, &knowledge);
    std::fs::remove_file(directory.join("captures/CORE-04.1.pcapng")).unwrap();
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["hashes", "evidence"]);
    assert!(
        detail(&verification, "hashes")
            .contains("captures/CORE-04.1.pcapng is in the manifest but not in the bundle")
    );
    assert!(
        detail(&verification, "evidence")
            .contains("CORE-04.1's capture captures/CORE-04.1.pcapng is missing")
    );
}

#[test]
fn an_unreleased_tool_fails_release() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("unreleased", true, &knowledge);
    rewrite_results(&directory, |results| {
        results["tool_version"] = "0.1.0-dev".into();
    });
    edit_manifest(&directory, |manifest| {
        manifest["tool_version"] = "0.1.0-dev".into();
    });

    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["release"]);
    assert_eq!(
        detail(&verification, "release"),
        "tslan-cert 0.1.0-dev is not a release, so it cannot certify"
    );
    let allowed = check(&directory, &knowledge, true);
    assert!(allowed.passed, "{}", allowed.to_text());
    assert_eq!(
        detail(&allowed, "release"),
        "not checked (--allow-unreleased)"
    );
}

#[test]
fn a_missing_requirement_fails_coverage() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("missing-requirement", true, &knowledge);
    rewrite_results(&directory, |results| {
        let index = test_index(results, "CORE-04.1");
        results["results"].as_array_mut().unwrap().remove(index);
    });
    std::fs::remove_file(directory.join("captures/CORE-04.1.pcapng")).unwrap();
    edit_manifest(&directory, |manifest| {
        manifest["files"]
            .as_object_mut()
            .unwrap()
            .remove("captures/CORE-04.1.pcapng");
    });

    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["coverage"]);
    assert_eq!(
        detail(&verification, "coverage"),
        "CORE-04.1 (CORE-04) has no result in results.json"
    );
    assert!(
        verification
            .requirements
            .iter()
            .any(|requirement| requirement.id == "CORE-04" && requirement.verdict == "NO RESULT")
    );
}

#[test]
fn a_claim_that_needs_another_profile_fails_coverage_without_it() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("extended-without-basic", true, &knowledge);
    rewrite(&directory, "pics.toml", |text| {
        let mut pics = Pics::from_toml(&text).unwrap();
        pics.profiles.push(tslan_cert_engine::pics::ProfileClaim {
            key: "video_extended".to_owned(),
            version: "1.0-draft".to_owned(),
        });
        pics.to_toml().unwrap()
    });
    let verification = check(&directory, &knowledge, false);
    let detail = detail(&verification, "coverage");
    assert!(
        detail.contains("EV-01 is the whole of video_basic, which the PICS does not claim"),
        "{detail}"
    );
    assert!(!detail.contains("EV-02 is the whole"), "{detail}");
}

#[test]
fn a_requirement_with_no_test_fails_coverage() {
    // The whole of AVB Core, with the requirements that have no test yet.
    let knowledge = Knowledge::builtin().unwrap();
    let core = knowledge.profile("avb_core").unwrap();
    let without = core
        .requirements
        .iter()
        .filter(|requirement| knowledge.covered(&requirement.id) == Covered::NotYet)
        .count();
    let directory = write_bundle("no-test", true, &knowledge);
    let verification = check(&directory, &knowledge, false);
    if without == 0 {
        assert!(verification.passed, "{}", verification.to_text());
        return;
    }
    assert_only_failed(&verification, &["coverage"]);
    assert!(
        detail(&verification, "coverage").contains(&format!(
            "avb_core 1.0-draft: {without} of its {} requirements have no test",
            core.requirements.len()
        )),
        "{}",
        detail(&verification, "coverage")
    );
}

#[test]
fn not_applicable_where_the_test_applies_fails_coverage() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("not-applicable", true, &knowledge);
    rewrite_results(&directory, |results| {
        let index = test_index(results, "CORE-06.1");
        results["results"][index]["verdict"] = "NOT APPLICABLE".into();
    });
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["coverage"]);
    assert!(detail(&verification, "coverage").contains("CORE-06.1 is NOT APPLICABLE"));
}

#[test]
fn a_result_its_capture_does_not_bear_out_fails_evidence() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("evidence", true, &knowledge);
    rewrite_results(&directory, |results| {
        let index = test_index(results, "CORE-04.1");
        let summary = results["results"][index]["summary"]
            .as_str()
            .unwrap()
            .to_owned();
        let changed = summary.replace("slowest in ", "slowest in 1");
        assert_ne!(summary, changed, "{summary}");
        results["results"][index]["summary"] = changed.into();
    });
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["evidence"]);
    assert!(
        detail(&verification, "evidence").contains("CORE-04.1: its capture gives"),
        "{}",
        detail(&verification, "evidence")
    );
}

#[test]
fn a_failure_fails_verdicts() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("verdicts", true, &knowledge);
    rewrite_results(&directory, |results| {
        let index = test_index(results, "CORE-03.1");
        results["results"][index]["verdict"] = "FAIL".into();
        let index = test_index(results, "CORE-05.1");
        results["results"][index]["verdict"] = "INCONCLUSIVE".into();
    });
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["verdicts"]);
    assert_eq!(
        detail(&verification, "verdicts"),
        "CORE-03.1 is FAIL; CORE-05.1 is INCONCLUSIVE, and CORE-05 is not a recommendation"
    );
}

#[test]
fn a_trial_run_fails_release_and_says_why() {
    let knowledge = covered_knowledge();
    let directory = write_bundle("trial", false, &knowledge);
    let verification = check(&directory, &knowledge, false);
    assert_only_failed(&verification, &["release"]);
    assert!(
        detail(&verification, "release").contains(
            "certify is false: the run was not `tslan-cert run --certify`, and it ran against the simulated device"
        ),
        "{}",
        detail(&verification, "release")
    );
}

#[test]
fn a_bundle_that_cannot_be_read_exits_2() {
    let knowledge = covered_knowledge();
    let missing = std::env::temp_dir().join("tslan-cert-no-such-bundle");
    assert_eq!(check(&missing, &knowledge, false).exit_code(), 2);

    let directory = write_bundle("unreadable", true, &knowledge);
    std::fs::write(directory.join("manifest.json"), "{ not json").unwrap();
    let verification = check(&directory, &knowledge, false);
    assert_eq!(verification.exit_code(), 2);
    assert!(detail(&verification, "manifest").starts_with("manifest.json is not JSON"));
    let json: serde_json::Value = serde_json::from_str(&verification.to_json()).unwrap();
    assert_eq!(json["passed"], false);

    std::fs::remove_file(directory.join("manifest.json")).unwrap();
    let verification = check(&directory, &knowledge, false);
    assert_eq!(verification.exit_code(), 2);
    assert_eq!(
        detail(&verification, "manifest"),
        "the bundle has no manifest.json"
    );

    let directory = write_bundle("unreadable-results", true, &knowledge);
    rewrite(&directory, "results.json", |_| "[]".to_owned());
    let verification = check(&directory, &knowledge, false);
    assert_eq!(verification.exit_code(), 2, "{}", verification.to_text());
}

/// Every test against the simulated endpoint, as a bundle, checked by the
/// tool as it is: everything passes but `release`, as this is no
/// certification run, and `coverage` while a requirement of AVB Core has
/// no test yet.
#[test]
fn a_whole_run_against_the_simulated_dut_verifies() {
    let knowledge = Knowledge::builtin().unwrap();
    let directory = write_bundle("whole-run", false, &knowledge);
    let verification = check(&directory, &knowledge, true);
    let complete = knowledge
        .profile("avb_core")
        .unwrap()
        .requirements
        .iter()
        .all(|requirement| knowledge.covered(&requirement.id) != Covered::NotYet);
    for check in &verification.checks {
        let expected = check.name != "coverage" || complete;
        assert_eq!(check.passed, expected, "{}: {}", check.name, check.detail);
    }
    assert_eq!(verification.exit_code(), if complete { 0 } else { 1 });

    let (report, captures) = endpoint_run();
    let ran = report
        .results
        .iter()
        .filter(|result| result.verdict != "NOT APPLICABLE")
        .count();
    assert_eq!(captures.len(), ran);
    for (name, bytes) in captures {
        let capture = tslan_cert_engine::record::read_pcapng(bytes).unwrap();
        assert!(!capture.ports.is_empty(), "{name} describes no interface");
    }
}
