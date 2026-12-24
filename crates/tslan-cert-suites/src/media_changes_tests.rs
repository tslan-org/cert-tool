use tslan_cert_engine::media_audio::{BASIC_RATE, aaf_24_in_32, at_both_depths};
use tslan_cert_engine::media_video::mjpeg_stream_format;

use super::*;
use crate::media_model::tests::{read, sample};

fn stream(formats: Vec<StreamFormat>) -> MediaStream {
    MediaStream {
        descriptor_type: DescriptorType::STREAM_INPUT,
        index: 0,
        name: String::new(),
        flags: Default::default(),
        current_format: formats[0],
        formats,
    }
}

fn aaf(class: SrClass, count: u16) -> StreamFormat {
    aaf_24_in_32(BASIC_RATE, class, count)
}

#[test]
fn an_input_mapping_moves_to_another_channel_of_its_stream() {
    let own = Mappings::from([mapping(0, 0, 0), mapping(0, 1, 1)]);
    let chosen = choose_move(Direction::Input, &own, |_| 2);
    let expected = Move {
        from: mapping(0, 0, 0),
        to: mapping(0, 1, 0),
    };
    assert_eq!(chosen, Some(expected));
    assert_eq!(choose_move(Direction::Input, &Mappings::new(), |_| 2), None);
}

#[test]
fn an_output_mapping_moves_to_a_free_channel_or_stays() {
    let own = Mappings::from([mapping(0, 0, 0), mapping(0, 1, 1)]);
    let to = |count| choose_move(Direction::Output, &own, |_| count).map(|chosen| chosen.to);
    assert_eq!(to(8), Some(mapping(0, 2, 0)));
    assert_eq!(to(2), Some(mapping(0, 0, 0)));
}

#[test]
fn another_format_is_the_other_bit_depth_first() {
    let narrow = aaf(SrClass::B, 2);
    let wide = at_bit_depth(narrow, 32);
    let both = stream(at_both_depths(vec![narrow]));
    assert_eq!(other_depth(&both), Some(wide));
    let mut from_wide = both.clone();
    from_wide.current_format = wide;
    assert_eq!(other_depth(&from_wide), Some(narrow));

    let eight = aaf(SrClass::B, 8);
    let sizes = stream(vec![narrow, aaf(SrClass::A, 8), eight]);
    assert_eq!(other_depth(&sizes), None);
    assert_eq!(another_format(&sizes), Some(eight));
    assert_eq!(format_of_size(&sizes, 8), Some(eight));
    assert_eq!(format_of_size(&sizes, 16), None);
    let from_eight = stream(vec![eight, narrow]);
    assert_eq!(another_format(&from_eight), None);
}

#[test]
fn another_mjpeg_size_keeps_the_type() {
    let formats = vec![
        mjpeg_stream_format(1, (1280, 720)),
        mjpeg_stream_format(0, (1920, 1080)),
        mjpeg_stream_format(1, (1920, 1080)),
    ];
    let output = stream(formats.clone());
    assert_eq!(another_mjpeg_size(&output), Some(formats[2]));
    let one_size = stream(formats[..1].to_vec());
    assert_eq!(other_video_formats(&one_size), []);
}

#[test]
fn raw_video_is_asked_for_another_size_and_another_rate() {
    let raw = |size, rate| {
        let format = RawFormat::basic(size, rate).expect("a raw format");
        format.stream_format()
    };
    let formats = vec![
        raw((320, 240), 30),
        raw((1280, 720), 25),
        raw((1280, 720), 30),
        raw((320, 240), 25),
    ];
    let output = stream(formats.clone());
    assert_eq!(other_video_formats(&output), [formats[1], formats[3]]);
}

#[test]
fn a_cluster_is_judged_by_the_codec_of_its_stream() {
    let read = read(&sample(&["video_basic"], &[Role::Talker]));
    let cluster = |format| {
        let found = read.media.video_clusters.iter();
        let mut found = found.filter(|cluster| cluster.format == format);
        found.next().cloned().expect("a cluster")
    };
    let mjpeg = cluster(VideoClusterFormat::MJPEG);
    let FrameSize { width, height } = mjpeg.current.frame_size;
    let format = mjpeg_stream_format(1, (width, height));
    let report = |kind| VideoReport {
        mjpeg_formats: [(kind, width, height)].into(),
        ..VideoReport::default()
    };
    let verdict = |cluster: &VideoCluster, format, report: &VideoReport| {
        check_cluster_on_the_wire(cluster, format, report).verdict
    };
    assert_eq!(verdict(&mjpeg, format, &report(1)), Verdict::Pass);
    assert_eq!(verdict(&mjpeg, format, &report(0)), Verdict::Fail);
    let nothing = VideoReport::default();
    assert_eq!(verdict(&mjpeg, format, &nothing), Verdict::Inconclusive);
    let other_size = mjpeg_stream_format(1, (width / 2, height));
    assert_eq!(verdict(&mjpeg, other_size, &report(1)), Verdict::Fail);

    let h264 = cluster(VideoClusterFormat::H264);
    assert_eq!(verdict(&h264, format, &report(1)), Verdict::Fail);
    let h264_format = tslan_cert_engine::media_video::h264_stream_format();
    assert_eq!(verdict(&h264, h264_format, &nothing), Verdict::Inconclusive);
}

#[test]
fn a_stream_of_a_pair_comes_from_the_start_to_the_end() {
    let every = |step: Nanos, until: Nanos| (0..until / step).map(|at| at * step).collect();
    let judge = |times: Vec<Nanos>| {
        let audio = ("audio".to_owned(), every(10 * MILLISECOND, SECOND));
        check_together(&[audio, ("video".to_owned(), times)], 0, SECOND).verdict
    };
    assert_eq!(judge(every(100 * MILLISECOND, SECOND)), Verdict::Pass);
    assert_eq!(judge(every(10 * MILLISECOND, SECOND / 2)), Verdict::Fail);
    assert_eq!(judge(vec![0, SECOND - 1]), Verdict::Fail);
    assert_eq!(judge(Vec::new()), Verdict::Fail);
}

#[test]
fn what_a_restart_loses_is_named() {
    let pics = sample(&["audio_basic"], &[Role::Talker, Role::Listener]);
    let device = tslan_faulty_dut::device(&pics, None, false);
    let config = tslan_cert_engine::sim::SimConfig::default();
    let mut harness = tslan_cert_engine::sim::SimHarness::new(device, config);
    let Ok(mut bench) = Bench::open(&mut harness) else {
        panic!("the simulated DUT reads");
    };
    let before = Kept {
        format: Some(aaf(SrClass::B, 2)),
        mappings: Some(Mappings::from([mapping(0, 1, 0)])),
        rates: [(0, SamplingRate(48_000))].into(),
    };
    compare_kept(&mut bench, &before, &before.clone());
    assert!(bench.parts.failures.is_empty());
    let after = Kept {
        format: Some(aaf(SrClass::B, 8)),
        mappings: Some(Mappings::new()),
        rates: [(0, SamplingRate(96_000))].into(),
    };
    compare_kept(&mut bench, &before, &after);
    assert_eq!(bench.parts.failures.len(), 3);
    assert!(bench.parts.failures[1].contains("channel 2 of stream 0 at cluster 0"));
}
