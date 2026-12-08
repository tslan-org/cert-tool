//! Every test against the simulated DUT: it must pass a good one, fail
//! one with a fault that breaks its requirement, and pass one with any
//! other fault.

use tslan_cert_engine::Verdict;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_suites::{Pics, TestCase};
use tslan_faulty_dut::{Fault, FaultyDut};

fn verdict(case: &TestCase, fault: Option<Fault>) -> (Verdict, String) {
    let mut harness = SimHarness::new(Box::new(FaultyDut::new(fault)), SimConfig::default());
    let test_run = tslan_cert_suites::run(case, &mut harness, &Pics::default());
    (test_run.outcome.verdict, test_run.outcome.summary)
}

#[test]
fn every_test_passes_a_good_dut() {
    for case in tslan_cert_suites::all() {
        let (verdict, summary) = verdict(case, None);
        assert_eq!(
            verdict,
            Verdict::Pass,
            "{} on a good DUT: {summary}",
            case.id
        );
    }
}

#[test]
fn each_fault_fails_its_own_tests_and_no_others() {
    for fault in Fault::ALL {
        let mut failed = 0;
        for case in tslan_cert_suites::all() {
            let (verdict, summary) = verdict(case, Some(fault));
            if case.requirement == fault.requirement() {
                assert_eq!(
                    verdict,
                    Verdict::Fail,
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
fn the_same_run_gives_the_same_result() {
    for case in tslan_cert_suites::all() {
        assert_eq!(verdict(case, None), verdict(case, None), "{}", case.id);
    }
}
