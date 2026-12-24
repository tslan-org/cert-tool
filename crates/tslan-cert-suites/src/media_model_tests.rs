use atdecc::aem::AudioMapping;
use atdecc::descriptor::StreamFlags;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{SECOND, Verdict};

use super::*;

/// The simulated sample that claims just these media profiles, in the
/// roles given.
pub(crate) fn sample(profiles: &[&str], roles: &[Role]) -> Pics {
    let media = ["audio_basic", "audio_extended", "video_basic"];
    tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| {
            media
                .iter()
                .all(|key| pics.claims(key) == profiles.contains(key))
                && roles.iter().all(|role| pics.has_role(*role))
                && pics.roles.len() == roles.len()
        })
        .expect("a simulated sample")
}

pub(crate) fn read(pics: &Pics) -> MediaRead {
    let device = tslan_faulty_dut::device(pics, None, false);
    let mut harness = SimHarness::new(device, SimConfig::default());
    harness.wait_until(SECOND).expect("the harness works");
    let mut atdecc = Atdecc::new(&harness);
    read_media(&mut atdecc, &mut harness, 0).expect("the DUT's media")
}

fn audio() -> (Pics, MediaRead) {
    let pics = sample(&["audio_basic"], &[Role::Talker, Role::Listener]);
    let read = read(&pics);
    (pics, read)
}

fn both() -> (Pics, MediaRead) {
    let pics = sample(
        &["audio_basic", "video_basic"],
        &[Role::Talker, Role::Listener],
    );
    let read = read(&pics);
    (pics, read)
}

fn says(finding: &Finding, verdict: Verdict, words: &str) {
    assert_eq!(finding.verdict, verdict, "{}", finding.summary);
    assert!(finding.summary.contains(words), "{}", finding.summary);
}

#[test]
fn a_model_without_audio_or_video_cannot_be_judged() {
    let (pics, mut read) = both();
    read.media = Default::default();
    for finding in [
        check_audio_latency(&read, Direction::Output),
        check_stream_flags(&read, &pics),
        check_audio_units(&read, &pics),
        check_output_maps(&read),
        check_video_units(&read, &pics),
        check_video_clusters(&read, &pics),
        check_video_latency(&read, Direction::Input),
        check_unit_indexes(&read, &pics),
    ] {
        assert_eq!(
            finding.verdict,
            Verdict::Inconclusive,
            "{}",
            finding.summary
        );
    }
}

#[test]
fn a_cluster_that_does_not_read_leaves_its_latency_open() {
    let (_, mut read) = audio();
    read.media.audio_clusters.clear();
    let finding = check_audio_latency(&read, Direction::Output);
    says(&finding, Verdict::Inconclusive, "cannot be read");
}

#[test]
fn every_audio_stream_needs_class_b_and_its_current_format() {
    let (pics, read) = audio();
    let finding = check_stream_flags(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);

    let mut changed = read.clone();
    for stream in &mut changed.media.streams {
        stream.flags = StreamFlags(stream.flags.0 & !StreamFlags::CLASS_B.0);
    }
    let finding = check_stream_flags(&changed, &pics);
    says(&finding, Verdict::Fail, "does not set CLASS_B");

    let mut changed = read;
    for stream in &mut changed.media.streams {
        let current = stream.current_format;
        stream.formats.retain(|format| *format != current);
    }
    let finding = check_stream_flags(&changed, &pics);
    says(&finding, Verdict::Fail, "does not list its current format");
}

#[test]
fn audio_units_need_their_rate_ports_and_clusters() {
    let (mut pics, read) = audio();
    let finding = check_audio_units(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);

    let mut changed = read.clone();
    for unit in &mut changed.media.audio_units {
        unit.clock_domain += 1;
    }
    let finding = check_audio_units(&changed, &pics);
    says(&finding, Verdict::Fail, "no AUDIO_UNIT that lists 48 kHz");

    let mut changed = read.clone();
    changed.media.ports.clear();
    let finding = check_audio_units(&changed, &pics);
    says(&finding, Verdict::Fail, "has no STREAM_PORT");

    let mut changed = read.clone();
    changed.media.audio_clusters[0].channel_count = 2;
    let finding = check_audio_units(&changed, &pics);
    says(&finding, Verdict::Fail, "has 2 channels, not 1");

    pics.audio.listener_channels = 200;
    let finding = check_audio_units(&read, &pics);
    says(&finding, Verdict::Fail, "for the 200 channels of the PICS");
}

#[test]
fn no_channel_of_an_output_is_mapped_twice() {
    let (_, mut read) = audio();
    let finding = check_output_maps(&read);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);
    let map = read
        .media
        .audio_maps
        .iter_mut()
        .find(|map| !map.mappings.is_empty())
        .expect("an AUDIO_MAP");
    let first = map.mappings[0];
    map.mappings.push(AudioMapping {
        cluster_offset: first.cluster_offset + 1,
        ..first
    });
    let finding = check_output_maps(&read);
    says(&finding, Verdict::Fail, "two mappings");
}

#[test]
fn a_video_stream_needs_a_port_and_a_cluster_of_its_codec() {
    let (pics, read) = both();
    let finding = check_video_units(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);

    let mut changed = read.clone();
    changed.media.video_units.clear();
    let finding = check_video_units(&changed, &pics);
    says(&finding, Verdict::Fail, "no stream port of a VIDEO_UNIT");

    let mut changed = read;
    for cluster in &mut changed.media.video_clusters {
        cluster.format = VideoClusterFormat::RVF;
    }
    let finding = check_video_units(&changed, &pics);
    says(&finding, Verdict::Fail, "has no VIDEO_CLUSTER for the");
}

#[test]
fn a_video_cluster_states_its_fields_sizes_and_rates() {
    let (pics, read) = both();
    let finding = check_video_clusters(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);
    type Change = fn(&mut VideoCluster);
    let changes: [(Change, &str); 4] = [
        (
            |cluster| cluster.current.format_specific = 1,
            "not of the common layout",
        ),
        (|cluster| cluster.sizes.clear(), "which its stream lists"),
        (
            |cluster| cluster.current_sampling_rate = SamplingRate(7),
            "does not list its current frame rate",
        ),
        (
            |cluster| cluster.sampling_rates = vec![SamplingRate(15)],
            "no frame rate of 30",
        ),
    ];
    for (change, words) in changes {
        let mut changed = read.clone();
        changed.media.video_clusters.iter_mut().for_each(change);
        let finding = check_video_clusters(&changed, &pics);
        says(&finding, Verdict::Fail, words);
    }
}

#[test]
fn the_content_protection_of_the_common_layout_has_four_kinds() {
    assert!(common_layout(0));
    assert!(common_layout(0x3000_0000));
    assert!(!common_layout(0x4000_0000));
    assert!(!common_layout(0x0000_0001));
}

#[test]
fn a_talker_holds_a_frame_in_its_path_latency() {
    let (_, mut read) = both();
    for cluster in &mut read.media.video_clusters {
        cluster.current_sampling_rate = SamplingRate(30);
        cluster.path_latency = 33_333_333;
    }
    let output = |read: &MediaRead| check_video_latency(read, Direction::Output);
    assert_eq!(output(&read).verdict, Verdict::Pass);
    for cluster in &mut read.media.video_clusters {
        cluster.path_latency = 33_333_332;
    }
    says(&output(&read), Verdict::Fail, "less than the 33333333 ns");
    let input = check_video_latency(&read, Direction::Input);
    assert_eq!(input.verdict, Verdict::Pass);
    for cluster in &mut read.media.video_clusters {
        cluster.format = VideoClusterFormat::RVF;
    }
    assert_eq!(output(&read).verdict, Verdict::Pass);
}

#[test]
fn audio_beside_video_is_aaf_in_a_stream_the_dut_has() {
    let (mut pics, mut read) = both();
    let finding = check_paired_audio(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);
    let paired = pics.video.paired_audio.clone();
    pics.video.paired_audio[0].audio_streams = vec![9];
    let finding = check_paired_audio(&read, &pics);
    says(&finding, Verdict::Fail, "which the PICS pairs with video");
    pics.video.paired_audio = paired;
    let video_format = read
        .media
        .stream(Direction::Output, 1)
        .expect("a video output")
        .current_format;
    for stream in &mut read.media.streams {
        if stream.index == 0 {
            stream.current_format = video_format;
        }
    }
    let finding = check_paired_audio(&read, &pics);
    says(&finding, Verdict::Fail, "is not an AAF stream of its own");
}

#[test]
fn audio_that_accompanies_no_video_keeps_away_from_its_units() {
    let (mut pics, read) = both();
    let finding = check_unit_indexes(&read, &pics);
    assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);
    pics.video.paired_audio.clear();
    let finding = check_unit_indexes(&read, &pics);
    says(&finding, Verdict::Fail, "accompanies no video by the PICS");
}

#[test]
fn an_association_id_is_flagged_and_the_same_in_both_places() {
    const OWN: u64 = 0x0200_5e00_0000_0001;
    let flags = EntityCapabilities(
        EntityCapabilities::ASSOCIATION_ID_SUPPORTED.0 | EntityCapabilities::ASSOCIATION_ID_VALID.0,
    );
    let judge = |capabilities, advertised, described| {
        check_association_id(OWN, capabilities, advertised, described)
    };
    assert_eq!(judge(flags, OWN, Some(OWN)).verdict, Verdict::Pass);
    let supported = EntityCapabilities::ASSOCIATION_ID_SUPPORTED;
    let finding = judge(supported, OWN, Some(OWN));
    says(&finding, Verdict::Warn, "ASSOCIATION_ID_VALID");
    assert_eq!(judge(flags, 1, Some(OWN)).verdict, Verdict::Warn);
    assert_eq!(judge(flags, OWN, Some(1)).verdict, Verdict::Warn);
    assert_eq!(judge(flags, OWN, None).verdict, Verdict::Warn);
}
