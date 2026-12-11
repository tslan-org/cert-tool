//! Every test against the simulated DUT: it must pass a good one of each
//! kind it applies to, fail one with a fault that breaks its requirement
//! (or warn, when the fault leaves out a recommendation), and pass one
//! with any other fault.

use tslan_cert_engine::Verdict;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_suites::{Pics, TestCase};
use tslan_faulty_dut::Fault;

fn verdict(case: &TestCase, pics: &Pics, fault: Option<Fault>) -> (Verdict, String) {
    let device = tslan_faulty_dut::device(pics, fault, false);
    let mut harness = SimHarness::new(device, SimConfig::default());
    let test_run = tslan_cert_suites::run(case, &mut harness, pics);
    (test_run.outcome.verdict, test_run.outcome.summary)
}

fn applies(case: &TestCase, pics: &Pics) -> bool {
    (case.applies)(pics).is_none()
}

#[test]
fn every_test_passes_a_good_dut() {
    for pics in tslan_faulty_dut::sample_pics() {
        for case in tslan_cert_suites::all() {
            let (verdict, summary) = verdict(case, &pics, None);
            let expected = if applies(case, &pics) {
                Verdict::Pass
            } else {
                Verdict::NotApplicable
            };
            assert_eq!(
                verdict, expected,
                "{} on a good DUT with roles {:?}: {summary}",
                case.id, pics.roles
            );
        }
    }
}

#[test]
fn every_test_applies_to_a_simulated_dut() {
    let samples = tslan_faulty_dut::sample_pics();
    for case in tslan_cert_suites::all() {
        assert!(
            samples.iter().any(|pics| applies(case, pics)),
            "{} applies to no simulated DUT, so nothing tests it",
            case.id
        );
    }
}

#[test]
fn each_fault_fails_its_own_tests_and_no_others() {
    for fault in Fault::all() {
        let pics = fault.pics();
        let mut failed = 0;
        for case in tslan_cert_suites::all() {
            if !applies(case, &pics) {
                continue;
            }
            let (verdict, summary) = verdict(case, &pics, Some(fault));
            if case.requirement == fault.requirement() {
                assert_eq!(
                    verdict,
                    fault.verdict(),
                    "{} with {}: {summary}",
                    case.id,
                    fault.name()
                );
                failed += 1;
            } else {
                assert_eq!(
                    verdict,
                    Verdict::Pass,
                    "{} with {}: {summary}",
                    case.id,
                    fault.name()
                );
            }
        }
        assert!(
            failed > 0,
            "no test checks {} ({})",
            fault.requirement(),
            fault.name()
        );
    }
}

#[test]
fn a_fault_that_warns_leaves_out_a_recommendation() {
    let profiles = tslan_cert_catalog::builtin().unwrap();
    for fault in Fault::all() {
        if fault.verdict() == Verdict::Fail {
            continue;
        }
        assert_eq!(fault.verdict(), Verdict::Warn, "{}", fault.name());
        let text = profiles
            .iter()
            .find_map(|profile| profile.requirement(fault.requirement()))
            .map(|requirement| requirement.text.as_str())
            .unwrap_or_default();
        assert!(
            text.contains("(recommended)"),
            "{} warns, and {} recommends nothing: {text}",
            fault.name(),
            fault.requirement()
        );
    }
}

#[test]
fn every_test_checks_a_requirement_of_its_profile() {
    let profiles = tslan_cert_catalog::builtin().unwrap();
    for case in tslan_cert_suites::all() {
        assert!(
            profiles
                .iter()
                .any(|profile| profile.requirement(case.requirement).is_some()),
            "{} checks {}, which no profile has",
            case.id,
            case.requirement
        );
        assert!(
            case.id.starts_with(&format!("{}.", case.requirement)),
            "{}'s ID does not start with its requirement's",
            case.id
        );
    }
}

#[test]
fn test_ids_are_unique() {
    let mut seen = std::collections::BTreeSet::new();
    for case in tslan_cert_suites::all() {
        assert!(seen.insert(case.id), "{} is used twice", case.id);
    }
}

#[test]
fn the_same_run_gives_the_same_result() {
    let pics = Pics::endpoint();
    for case in tslan_cert_suites::all() {
        assert_eq!(
            verdict(case, &pics, None),
            verdict(case, &pics, None),
            "{}",
            case.id
        );
    }
}
