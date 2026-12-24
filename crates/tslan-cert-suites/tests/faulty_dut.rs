//! Every test against the simulated DUT: it must pass a good one of each
//! kind it applies to, fail one with a fault that breaks its requirement
//! (or warn, when the fault leaves out a recommendation), and pass one
//! with any other fault.

use std::sync::atomic::{AtomicUsize, Ordering};

use tslan_cert_catalog::Status;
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

/// Calls `check` on every item, on as many threads as there are CPUs, up
/// to 12. Each check has a simulated clock of its own, so the order does
/// not matter.
fn check_all<T: Sync>(items: &[T], check: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(12));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check(item);
                }
            });
        }
    });
}

#[test]
fn each_fault_fails_its_own_tests_and_no_others() {
    check_all(&Fault::all(), |fault| check_fault(*fault));
}

fn check_fault(fault: Fault) {
    let pics = fault.pics();
    let mut failed = 0;
    for case in tslan_cert_suites::all() {
        if !applies(case, &pics) {
            continue;
        }
        let (verdict, summary) = verdict(case, &pics, Some(fault));
        if case.requirement == fault.requirement() && !fault.still_passes().contains(&case.id) {
            assert_eq!(
                verdict,
                fault.verdict(),
                "{} with {}: {summary}",
                case.id,
                fault.name()
            );
            failed += 1;
        } else {
            let expected = if fault.also_misses().contains(&case.requirement) {
                Verdict::Warn
            } else if verdict == Verdict::NotApplicable {
                self::verdict(case, &pics, None).0
            } else {
                Verdict::Pass
            };
            assert_eq!(
                verdict,
                expected,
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

#[test]
fn a_fault_that_warns_leaves_out_a_recommendation() {
    let profiles = tslan_cert_catalog::builtin().unwrap();
    let status = |id: &str| {
        profiles
            .iter()
            .find_map(|profile| profile.requirement(id))
            .map(|requirement| requirement.status)
    };
    for fault in Fault::all() {
        if fault.verdict() != Verdict::Fail {
            assert_eq!(fault.verdict(), Verdict::Warn, "{}", fault.name());
            assert_eq!(
                status(fault.requirement()),
                Some(Status::Recommended),
                "{} warns on {}",
                fault.name(),
                fault.requirement()
            );
        }
        for missed in fault.also_misses() {
            assert_eq!(
                status(missed),
                Some(Status::Recommended),
                "{} also misses {missed}",
                fault.name()
            );
        }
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
