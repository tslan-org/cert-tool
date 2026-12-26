//! The tests that need the operator, on the simulated DUT, which plays the operator.

use tslan_cert_engine::playback::AudioRecording;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{
    Frame, Harness, HarnessError, MacAddress, Nanos, OperatorTask, Outcome, PortIndex, Received,
    Verdict,
};
use tslan_cert_suites::Role;
use tslan_cert_suites::audio::PLAYBACK;
use tslan_cert_suites::calling::OPERATOR_TESTS;
use tslan_cert_suites::calling::{ACTION_TESTS, PERSON_TESTS};
use tslan_cert_suites::entity_model::RESTART_OPTIONAL;
use tslan_cert_suites::voice::{EVENT_TESTS, LOCAL_SOUND};
use tslan_cert_suites::{OperatorNeed, Pics, RESTART_TESTS, Restart, TestCase};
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

    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        self.inner.link_rate_mbps(port)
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
        if ACTION_TESTS.contains(&case.id) || PERSON_TESTS.contains(&case.id) {
            continue;
        }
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

/// A simulated Basic Video listener at 1 Gb/s.
fn video_listener() -> Pics {
    tslan_faulty_dut::video_listener()
}

#[test]
fn the_picture_tests_ask_the_operator_about_each_clip() {
    let pics = video_listener();
    for (id, clips) in [("BV-21.1", 3), ("BV-56.1", 1)] {
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &pics, 0),
            Some(OperatorNeed::WatchPictures)
        );
        let (outcome, asked) = run(id, &pics, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, clips, "{id}");
        let (outcome, asked) = run(id, &pics, false);
        assert_eq!(outcome.verdict, Verdict::Inconclusive, "{id}");
        assert!(
            outcome.summary.contains("no operator"),
            "{id}: {}",
            outcome.summary
        );
        assert_eq!(asked, 1, "{id}");
    }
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

/// A simulated DUT that restart test `id` applies to, which only the operator restarts.
fn restarted_by_operator(id: &str) -> Pics {
    let mut pics = tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| (case(id).applies)(pics).is_none())
        .unwrap_or_else(|| panic!("no simulated DUT that {id} applies to"));
    pics.restart = Restart::Operator;
    pics
}

#[test]
fn the_operator_restarts_a_dut_with_no_reboot() {
    for id in RESTART_TESTS {
        let pics = restarted_by_operator(id);
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &pics, 0),
            Some(OperatorNeed::RestartDut),
            "{id}"
        );
        let (outcome, asked) = run(id, &pics, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 1, "{id}");
        assert!(
            outcome
                .evidence
                .iter()
                .any(|evidence| evidence.note == "asks the operator to restart the DUT"),
            "{id} does not note that it asked the operator"
        );
    }
}

#[test]
fn with_no_operator_a_restart_is_inconclusive() {
    for id in RESTART_TESTS {
        let (outcome, asked) = run(id, &restarted_by_operator(id), false);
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
fn a_dut_that_cannot_restart_skips_the_restart_tests() {
    for id in RESTART_TESTS {
        let mut pics = restarted_by_operator(id);
        pics.restart = Restart::None;
        assert_eq!(tslan_cert_suites::operator_need(case(id), &pics, 0), None);
        if RESTART_OPTIONAL.contains(id) {
            let (outcome, asked) = run(id, &pics, false);
            assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
            assert_eq!(asked, 0, "{id}");
            continue;
        }
        assert!((case(id).applies)(&pics).is_some(), "{id}");
    }
}

/// The simulated voice endpoint.
fn voice_endpoint() -> Pics {
    tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.has_role(Role::VoiceEndpoint))
        .expect("a simulated voice endpoint")
}

/// Whether a test noted that it asked the operator something.
fn asked_operator(outcome: &Outcome) -> bool {
    outcome
        .evidence
        .iter()
        .any(|evidence| evidence.note.starts_with("asks the operator: "))
}

#[test]
fn the_operator_plays_the_voice_endpoints_own_sound() {
    let pics = voice_endpoint();
    assert_eq!(
        tslan_cert_suites::operator_need(case(LOCAL_SOUND), &pics, 0),
        Some(OperatorNeed::VoiceActions)
    );
    let (outcome, asked) = run(LOCAL_SOUND, &pics, true);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 4);
    assert!(asked_operator(&outcome));
    assert!(
        outcome.summary.ends_with("as the operator says"),
        "{}",
        outcome.summary
    );
}

#[test]
fn with_an_audio_input_the_ducking_is_recorded() {
    let (outcome, asked) = run_on(LOCAL_SOUND, &voice_endpoint(), None, true, 1);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 2);
    assert!(
        outcome.summary.ends_with("as recorded"),
        "{}",
        outcome.summary
    );
}

#[test]
fn with_no_operator_the_own_sound_test_is_inconclusive() {
    let (outcome, asked) = run(LOCAL_SOUND, &voice_endpoint(), false);
    assert_eq!(asked, 1);
    assert_eq!(outcome.verdict, Verdict::Inconclusive);
    assert!(
        outcome.summary.contains("no operator"),
        "{}",
        outcome.summary
    );
}

#[test]
fn an_endpoint_that_ignores_duck_local_fails_either_way() {
    let fault = Fault::from_name("ignores-duck-local").unwrap();
    let pics = fault.pics();
    let (asked_outcome, _) = run_on(LOCAL_SOUND, &pics, Some(fault), true, 0);
    assert_eq!(asked_outcome.verdict, Verdict::Fail);
    assert!(
        asked_outcome.summary.starts_with("the operator says"),
        "{}",
        asked_outcome.summary
    );
    let (recorded_outcome, _) = run_on(LOCAL_SOUND, &pics, Some(fault), true, 1);
    assert_eq!(recorded_outcome.verdict, Verdict::Fail);
    assert!(
        recorded_outcome.summary.contains("with DUCK_LOCAL set"),
        "{}",
        recorded_outcome.summary
    );
}

#[test]
fn a_mute_control_causes_voice_events_with_no_operator() {
    let pics = voice_endpoint();
    assert!(pics.voice.mute_control.is_some());
    for id in EVENT_TESTS {
        assert_eq!(tslan_cert_suites::operator_need(case(id), &pics, 0), None);
        let (outcome, asked) = run(id, &pics, false);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 0, "{id}");
    }
}

#[test]
fn without_a_mute_control_the_operator_causes_voice_events() {
    let mut pics = voice_endpoint();
    pics.voice.mute_control = None;
    for id in EVENT_TESTS {
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &pics, 0),
            Some(OperatorNeed::VoiceActions),
            "{id}"
        );
        let (outcome, asked) = run(id, &pics, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 1, "{id}");
        assert!(asked_operator(&outcome), "{id}");
        let (outcome, asked) = run(id, &pics, false);
        assert_eq!(asked, 1, "{id}");
        assert_eq!(outcome.verdict, Verdict::Inconclusive, "{id}");
        assert!(
            outcome.summary.contains("no operator"),
            "{id}: {}",
            outcome.summary
        );
    }
}

/// A simulated access point that the AVB Wireless restart test applies to,
/// which only the operator restarts.
fn access_point_restarted_by_operator() -> Pics {
    let mut pics = tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| {
            tslan_cert_suites::wireless::RESTART_TESTS
                .iter()
                .all(|id| (case(id).applies)(pics).is_none())
        })
        .expect("a simulated access point that the wireless restart test applies to");
    pics.restart = Restart::Operator;
    pics
}

#[test]
fn the_operator_restarts_an_access_point_with_no_reboot() {
    let pics = access_point_restarted_by_operator();
    for id in tslan_cert_suites::wireless::RESTART_TESTS {
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &pics, 0),
            Some(OperatorNeed::RestartDut),
            "{id}"
        );
        let (outcome, asked) = run(id, &pics, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 1, "{id}");
        assert!(
            outcome
                .evidence
                .iter()
                .any(|evidence| evidence.note == "asks the operator to restart the DUT"),
            "{id} does not note that it asked the operator"
        );
    }
}

#[test]
fn with_no_operator_an_access_point_restart_is_inconclusive() {
    let pics = access_point_restarted_by_operator();
    for id in tslan_cert_suites::wireless::RESTART_TESTS {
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
fn an_access_point_that_cannot_restart_skips_its_restart_test() {
    let mut pics = access_point_restarted_by_operator();
    pics.restart = Restart::None;
    for id in tslan_cert_suites::wireless::RESTART_TESTS {
        assert!((case(id).applies)(&pics).is_some(), "{id}");
        assert_eq!(tslan_cert_suites::operator_need(case(id), &pics, 0), None);
    }
}

/// The simulated call endpoint that answers tslan-cert's calls alone, and
/// the one a person answers.
fn call_endpoints() -> [Pics; 2] {
    let alone = tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.calling.places_calls && pics.calling.answers_alone())
        .expect("a simulated call endpoint that answers alone");
    [alone, tslan_faulty_dut::person_answered_pics()]
}

#[test]
fn the_operator_places_ends_and_declines_calls_in_the_action_tests() {
    for pics in call_endpoints() {
        for id in ACTION_TESTS {
            if (case(id).applies)(&pics).is_some() {
                continue;
            }
            assert_eq!(
                tslan_cert_suites::operator_need(case(id), &pics, 0),
                Some(OperatorNeed::PlaceCalls),
                "{id}"
            );
            let (outcome, asked) = run(id, &pics, true);
            assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
            assert!(asked > 0, "{id} did not ask the operator");
            assert!(
                outcome
                    .evidence
                    .iter()
                    .any(|evidence| evidence.note.starts_with("asks the operator to ")),
                "{id} does not note that it asked the operator"
            );
        }
    }
}

#[test]
fn with_no_operator_the_action_tests_are_inconclusive() {
    for pics in call_endpoints() {
        for id in ACTION_TESTS {
            if (case(id).applies)(&pics).is_some() {
                continue;
            }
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
}

#[test]
fn the_operator_answers_the_person_tests_of_a_dut_a_person_answers() {
    let [alone, person] = call_endpoints();
    for id in PERSON_TESTS {
        assert!((case(id).applies)(&alone).is_some(), "{id}");
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &person, 0),
            Some(OperatorNeed::AnswerCalls),
            "{id}"
        );
        let (outcome, asked) = run(id, &person, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 1, "{id}");
        let (outcome, asked) = run(id, &person, false);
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

/// A simulated AVB Lite listener, which both media VLAN tests apply to.
fn lite_listener() -> Pics {
    tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| {
            tslan_cert_suites::lite::OPERATOR_TESTS
                .iter()
                .all(|id| (case(id).applies)(pics).is_none())
        })
        .expect("a simulated DUT that both media VLAN tests apply to")
}

#[test]
fn the_operator_sets_the_media_vlan() {
    let pics = lite_listener();
    for id in tslan_cert_suites::lite::OPERATOR_TESTS {
        assert_eq!(
            tslan_cert_suites::operator_need(case(id), &pics, 0),
            Some(OperatorNeed::SetMediaVlan),
            "{id}"
        );
        let (outcome, asked) = run(id, &pics, true);
        assert_eq!(outcome.verdict, Verdict::Pass, "{id}: {}", outcome.summary);
        assert_eq!(asked, 2, "{id}");
        assert!(
            outcome
                .evidence
                .iter()
                .any(|evidence| evidence.note == "asks the operator to set the media VLAN to 0"),
            "{id} does not note that it asked the operator"
        );
    }
}

#[test]
fn with_no_operator_the_media_vlan_tests_are_inconclusive() {
    let pics = lite_listener();
    for id in tslan_cert_suites::lite::OPERATOR_TESTS {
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

/// A simulated zonal endpoint, whose joint a separate device drives.
fn zonal_endpoint() -> Pics {
    tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.robotics.separate_drive)
        .expect("a simulated zonal endpoint")
}

#[test]
fn the_operator_disconnects_the_drive_of_a_zonal_endpoint_only() {
    let mut pics = zonal_endpoint();
    let id = "ROBO-29.1";
    assert_eq!(
        tslan_cert_suites::operator_need(case(id), &pics, 0),
        Some(OperatorNeed::ConnectDrive)
    );
    let (outcome, asked) = run(id, &pics, true);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 2);
    let (outcome, asked) = run(id, &pics, false);
    assert_eq!(outcome.verdict, Verdict::Inconclusive);
    assert_eq!(asked, 1);
    assert!(
        outcome.summary.contains("no operator"),
        "{}",
        outcome.summary
    );

    pics.robotics.separate_drive = false;
    assert_eq!(tslan_cert_suites::operator_need(case(id), &pics, 0), None);
    let (outcome, asked) = run(id, &pics, false);
    assert_eq!(outcome.verdict, Verdict::Pass, "{}", outcome.summary);
    assert_eq!(asked, 0);
}
