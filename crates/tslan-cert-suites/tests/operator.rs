//! The call tests on a DUT whose calls a person answers: the operator is
//! asked to answer in the tests of `OPERATOR_TESTS` and in no others, and
//! with no operator to ask those tests are inconclusive.

use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{
    Frame, Harness, HarnessError, MacAddress, Nanos, OperatorTask, Outcome, PortIndex, Received,
    Verdict,
};
use tslan_cert_suites::Pics;
use tslan_cert_suites::calling::OPERATOR_TESTS;

/// The simulated DUT, behind a harness that counts what the operator is
/// asked, and that has no operator when `operator` is false.
struct Watched {
    inner: SimHarness,
    operator: bool,
    asked: usize,
}

impl Harness for Watched {
    fn now(&self) -> Nanos {
        self.inner.now()
    }

    fn port_count(&self) -> usize {
        self.inner.port_count()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.inner.mac(port)
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        self.inner.send(port, frame)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        self.inner.receive(deadline)
    }

    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
        self.inner.give_back(frames);
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        self.inner.set_link(port, up)
    }

    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        self.asked += 1;
        self.operator && self.inner.ask_operator(task)
    }
}

/// Runs a test on the DUT a person answers: its outcome, and how many
/// times the operator was asked.
fn run(id: &str, pics: &Pics, operator: bool) -> (Outcome, usize) {
    let case = tslan_cert_suites::all()
        .into_iter()
        .find(|case| case.id == id)
        .unwrap_or_else(|| panic!("{id} is not a test"));
    let device = tslan_faulty_dut::device(pics, None, false);
    let mut harness = Watched {
        inner: SimHarness::new(device, SimConfig::default()),
        operator,
        asked: 0,
    };
    let outcome = tslan_cert_suites::run(case, &mut harness, pics).outcome;
    (outcome, harness.asked)
}

#[test]
fn the_operator_answers_in_the_listed_tests_and_no_others() {
    let pics = tslan_faulty_dut::person_answered_pics();
    for case in tslan_cert_suites::all() {
        if (case.applies)(&pics).is_some() {
            assert!(
                !OPERATOR_TESTS.contains(&case.id),
                "{} needs the operator, and does not apply to a DUT a person answers",
                case.id
            );
            continue;
        }
        let (outcome, asked) = run(case.id, &pics, true);
        assert_eq!(
            outcome.verdict,
            Verdict::Pass,
            "{} on a DUT a person answers: {}",
            case.id,
            outcome.summary
        );
        let listed = OPERATOR_TESTS.contains(&case.id);
        assert_eq!(
            asked > 0,
            listed,
            "{} asked the operator {asked} times, and is {}in OPERATOR_TESTS",
            case.id,
            if listed { "" } else { "not " }
        );
        assert_eq!(
            tslan_cert_suites::operator_task(case, &pics).is_some(),
            listed,
            "{}",
            case.id
        );
        if listed {
            assert!(
                outcome
                    .evidence
                    .iter()
                    .any(|evidence| evidence.note == "asks the operator to answer the call"),
                "{} does not note that it asked the operator",
                case.id
            );
        }
    }
}

#[test]
fn a_dut_that_answers_alone_needs_no_operator() {
    let pics = tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.calling.auto_answer)
        .expect("a simulated DUT that answers calls alone");
    for id in OPERATOR_TESTS {
        assert_eq!(
            tslan_cert_suites::operator_task(
                tslan_cert_suites::all()
                    .into_iter()
                    .find(|case| case.id == *id)
                    .unwrap(),
                &pics
            ),
            None
        );
        let (outcome, asked) = run(id, &pics, false);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 0, "{id} asked the operator");
    }
}

#[test]
fn with_no_operator_the_calls_are_inconclusive() {
    let pics = tslan_faulty_dut::person_answered_pics();
    for id in OPERATOR_TESTS {
        let (outcome, asked) = run(id, &pics, false);
        assert_eq!(asked, 1, "{id}");
        assert_eq!(
            outcome.verdict,
            Verdict::Inconclusive,
            "{id}: {}",
            outcome.summary
        );
        assert!(
            outcome.summary.contains("no operator"),
            "{id}: {}",
            outcome.summary
        );
    }
}
