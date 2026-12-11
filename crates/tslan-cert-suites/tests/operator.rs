//! The tests that need the operator, on the simulated DUT, which plays the operator.

use tslan_cert_engine::playback::AudioRecording;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{
    Frame, Harness, HarnessError, MacAddress, Nanos, OperatorTask, Outcome, PortIndex, Received,
    Verdict,
};
use tslan_cert_suites::audio::PLAYBACK;
use tslan_cert_suites::calling::OPERATOR_TESTS;
use tslan_cert_suites::{OperatorNeed, Pics, TestCase};
use tslan_faulty_dut::Fault;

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

    fn operator_answer(&mut self) -> Option<bool> {
        self.inner.operator_answer()
    }

    fn audio_inputs(&self) -> u16 {
        self.inner.audio_inputs()
    }

    fn start_recording(&mut self) -> Result<(), HarnessError> {
        self.inner.start_recording()
    }

    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        self.inner.stop_recording()
    }
}

fn case(id: &str) -> &'static TestCase {
    tslan_cert_suites::all()
        .into_iter()
        .find(|case| case.id == id)
        .unwrap_or_else(|| panic!("{id} is not a test"))
}

/// Runs a test on the simulated DUT: its outcome, and how often the operator was asked.
fn run_on(
    id: &str,
    pics: &Pics,
    fault: Option<Fault>,
    operator: bool,
    audio_inputs: u16,
) -> (Outcome, usize) {
    let device = tslan_faulty_dut::device(pics, fault, false);
    let mut inner = SimHarness::new(device, SimConfig::default());
    inner.set_audio_inputs(audio_inputs);
    let mut harness = Watched {
        inner,
        operator,
        asked: 0,
    };
    let outcome = tslan_cert_suites::run(case(id), &mut harness, pics).outcome;
    (outcome, harness.asked)
}

/// Runs a test on the good simulated DUT, with no audio input.
fn run(id: &str, pics: &Pics, operator: bool) -> (Outcome, usize) {
    run_on(id, pics, None, operator, 0)
}

/// A simulated Basic Audio listener with stereo outputs.
fn audio_listener() -> Pics {
    tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.claims("audio_basic") && pics.audio.listener_channels == 2)
        .expect("a simulated audio listener with stereo outputs")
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
            tslan_cert_suites::operator_need(case, &pics, 0),
            listed.then_some(OperatorNeed::AnswerCalls),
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
        assert_eq!(tslan_cert_suites::operator_need(case(id), &pics, 0), None);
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

#[test]
fn the_playback_test_asks_the_operator_about_each_output() {
    let pics = audio_listener();
    assert_eq!(
        tslan_cert_suites::operator_need(case(PLAYBACK), &pics, 0),
        Some(OperatorNeed::ListenToOutputs)
    );
    let (outcome, asked) = run(PLAYBACK, &pics, true);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 2);
    assert_eq!(
        outcome.summary,
        "the operator hears channels 1 to 2 at outputs 1 to 2, each tone from its own output alone"
    );
}

#[test]
fn with_an_audio_input_the_playback_test_asks_no_one() {
    let pics = audio_listener();
    assert_eq!(
        tslan_cert_suites::operator_need(case(PLAYBACK), &pics, 2),
        None
    );
    let (outcome, asked) = run_on(PLAYBACK, &pics, None, false, 2);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 0);
    assert!(
        outcome
            .evidence
            .iter()
            .any(|evidence| evidence.note.starts_with("output 1: -20.0 dBFS in all;")),
        "{:?}",
        outcome.evidence
    );
}

#[test]
fn with_neither_the_playback_test_is_inconclusive() {
    let (outcome, asked) = run(PLAYBACK, &audio_listener(), false);
    assert_eq!(asked, 1);
    assert_eq!(outcome.verdict, Verdict::Inconclusive);
    assert!(
        outcome.summary.contains("no operator"),
        "{}",
        outcome.summary
    );
}

#[test]
fn a_listener_that_skips_its_first_channel_fails_either_way() {
    let fault = Fault::from_name("listener-skips-first-channel").unwrap();
    let pics = fault.pics();
    let (asked_outcome, _) = run_on(PLAYBACK, &pics, Some(fault), true, 0);
    assert_eq!(asked_outcome.verdict, Verdict::Fail);
    assert!(
        asked_outcome.summary.starts_with(
            "the operator says the tone of channel 1 does not play from output 1 alone"
        ),
        "{}",
        asked_outcome.summary
    );
    let (recorded_outcome, _) = run_on(PLAYBACK, &pics, Some(fault), false, 2);
    assert_eq!(recorded_outcome.verdict, Verdict::Fail);
    assert!(
        recorded_outcome
            .summary
            .starts_with("output 1 plays channel 2's 700 Hz tone, not channel 1's 500 Hz tone"),
        "{}",
        recorded_outcome.summary
    );
}
