//! The raw video tests of the Extended Video Profile on devices the two
//! samples are not: other link rates, and no HLG or PQ.

use tslan_cert_engine::Verdict;
use tslan_cert_engine::pics::{HdrTransfer, PictureSize};
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_suites::Pics;
use tslan_faulty_dut::{Fault, extended_video_listener, extended_video_talker};

/// The verdict and the summary of test `id` on a DUT with `pics`.
fn run(id: &str, pics: &Pics, fault: Option<&str>) -> (Verdict, String) {
    let case = tslan_cert_suites::find(id).expect("a test");
    let fault = fault.map(|name| {
        let named = |fault: &Fault| fault.name() == name;
        Fault::all().into_iter().find(named).expect("a fault")
    });
    let device = tslan_faulty_dut::device(pics, fault, false);
    let mut harness = SimHarness::new(device, SimConfig::default());
    let outcome = tslan_cert_suites::run(case, &mut harness, pics).outcome;
    (outcome.verdict, outcome.summary)
}

fn assert_verdicts(pics: &Pics, expected: &[(&str, Verdict)]) {
    for (id, verdict) in expected {
        let (found, summary) = run(id, pics, None);
        assert_eq!(found, *verdict, "{id}: {summary}");
    }
}

#[test]
fn a_listener_without_hlg_or_pq_ignores_evt() {
    let mut pics = extended_video_listener();
    pics.video_extended.hdr.clear();
    assert_verdicts(
        &pics,
        &[
            ("EV-18.1", Verdict::Pass),
            ("EV-25.2", Verdict::NotApplicable),
        ],
    );
    let (verdict, summary) = run("EV-18.1", &pics, Some("rejects-unknown-evt"));
    assert_eq!(verdict, Verdict::Fail, "{summary}");
}

#[test]
fn a_talker_and_a_listener_of_pq_too_pass() {
    let hdr = [HdrTransfer::Hlg, HdrTransfer::Pq];
    let mut talker = extended_video_talker();
    talker.video_extended.hdr = hdr.into();
    assert_verdicts(
        &talker,
        &[("EV-23.1", Verdict::Pass), ("EV-25.1", Verdict::Pass)],
    );
    let mut listener = extended_video_listener();
    listener.video_extended.hdr = hdr.into();
    assert_verdicts(
        &listener,
        &[("EV-18.1", Verdict::Pass), ("EV-25.2", Verdict::Pass)],
    );
}

#[test]
fn a_gigabit_device_has_less_to_do() {
    let mut talker = extended_video_talker();
    talker.video.link_rate_mbps = 1_000;
    assert_verdicts(
        &talker,
        &[
            ("EV-04.1", Verdict::Pass),
            ("EV-05.1", Verdict::Pass),
            ("EV-07.1", Verdict::Pass),
            ("EV-08.1", Verdict::Pass),
            ("EV-26.1", Verdict::NotApplicable),
        ],
    );
    let mut listener = extended_video_listener();
    listener.video.link_rate_mbps = 1_000;
    listener.video.raw_sizes.remove(&PictureSize::Hd1080);
    assert_verdicts(
        &listener,
        &[
            ("EV-05.2", Verdict::Pass),
            ("EV-07.1", Verdict::Pass),
            ("EV-17.1", Verdict::NotApplicable),
            ("EV-17.2", Verdict::NotApplicable),
            ("EV-18.1", Verdict::Pass),
        ],
    );
}

#[test]
fn a_five_gigabit_listener_takes_more() {
    let mut listener = extended_video_listener();
    listener.video.link_rate_mbps = 5_000;
    assert_verdicts(
        &listener,
        &[("EV-17.1", Verdict::Pass), ("EV-05.2", Verdict::Pass)],
    );
}

#[test]
fn a_faster_listener_shares_its_formats_out_over_its_inputs() {
    for link_mbps in [10_000, 200_000] {
        let mut listener = extended_video_listener();
        listener.video.link_rate_mbps = link_mbps;
        assert_verdicts(
            &listener,
            &[
                ("BV-27.1", Verdict::Pass),
                ("BV-54.1", Verdict::Pass),
                ("EV-17.1", Verdict::Pass),
            ],
        );
    }
}

#[test]
fn a_slow_link_does_not_show_a_gigabit_port() {
    let mut talker = extended_video_talker();
    talker.video.link_rate_mbps = 100;
    let (verdict, summary) = run("EV-05.1", &talker, None);
    assert_eq!(verdict, Verdict::Inconclusive, "{summary}");
}
