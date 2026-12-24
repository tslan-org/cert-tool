//! Tests of the Basic Video Profile that read what the DUT lists: the raw
//! video formats, picture sizes and frame rates of its streams, and the
//! VIDEO_CLUSTERs that carry them, against the profile's tables for the
//! rate of its link.

use atdecc::descriptor::SamplingRate;
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_model::{Direction, VideoCluster, VideoClusterFormat};
use tslan_cert_engine::media_raw::{AllowedPictures, FRAME_RATES, RawFormat};
use tslan_cert_engine::media_video::{MjpegFormat, SIZE_720P, SIZE_1080P, mjpeg_format, size_name};
use tslan_cert_engine::video_limits::{LinkRow, NAMED_SIZES, SIZE_240P, SIZE_2160P, pixels};
use tslan_cert_engine::{Harness, HarnessError, Nanos, Outcome, SECOND, Verdict};

use crate::audio::Finding;
use crate::video::{h264_talkers, video_endpoints, video_listeners, video_talkers};
use crate::video_model::{
    VideoModel, all_formats, frames_per_second, link_row, lists_rate, lists_size, read_video,
};
use crate::{Observes, Pics, Role, TestCase};

/// The color_space of 8-bit 4:2:2 raw video (IEEE 1722.1-2021, Table
/// 7-139).
const YUV422_PACKED: u16 = 5;

/// The highest frame rate a listener takes raw video at, and a talker
/// must offer each required size at or below.
const BASE_RATE: u32 = 30;

const fn listed(
    id: &'static str,
    requirement: &'static str,
    title: &'static str,
    purpose: &'static str,
    applies: crate::Applies,
    run: fn(&mut dyn Harness, &Pics) -> Result<Outcome, HarnessError>,
) -> TestCase {
    TestCase {
        id,
        requirement,
        title,
        purpose,
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies,
        ports: 1,
        run,
    }
}

/// The tests here.
pub static TESTS: [TestCase; 12] = [
    listed(
        "BV-07.2",
        "BV-07",
        "H.264 offered at 720p or 1080p",
        "Reads the H264 VIDEO_CLUSTERs of the DUT's video stream outputs and checks that they list \
         1280 × 720 or 1920 × 1080, and each H.264 size the PICS gives.",
        h264_talkers,
        |harness, pics| run_check(harness, pics, check_h264_sizes),
    ),
    listed(
        "BV-17.1",
        "BV-17",
        "VIDEO_CLUSTER reports the frame rate",
        "Reads the current sampling rate of each VIDEO_CLUSTER that carries one of the DUT's MJPEG \
         or H.264 stream outputs from its descriptor, and checks that one reports a frame rate, the \
         one the PICS gives where it gives one.",
        video_talkers,
        |harness, pics| run_check(harness, pics, check_frame_rate),
    ),
    listed(
        "BV-38.1",
        "BV-38",
        "Raw rates accepted without gaps",
        "Checks that at each picture size the DUT's video stream inputs list in raw video, they list \
         every frame rate of IEEE 1722 up to the highest they list there.",
        video_listeners,
        |harness, pics| run_check(harness, pics, check_rate_gaps),
    ),
    listed(
        "BV-43.1",
        "BV-43",
        "Raw formats and their VIDEO_CLUSTERs",
        "Checks that each raw format the DUT's streams list is an RVF stream format, that they lead \
         to a VIDEO_CLUSTER of format RVF, and that a stream now in raw video has the cluster's \
         current size, frame rate and, for 8-bit 4:2:2, color space YUV422_PACKED.",
        video_endpoints,
        |harness, pics| run_check(harness, pics, check_raw_clusters),
    ),
    listed(
        "BV-44.1",
        "BV-44",
        "Raw 8-bit 4:2:2 in BT.709 offered",
        "Checks that the DUT's video stream outputs list raw video, progressive, in 8-bit 4:2:2 and \
         BT.709. The order of the samples and their colour show only in the picture.",
        video_talkers,
        |harness, pics| run_check(harness, pics, check_basic_raw),
    ),
    listed(
        "BV-45.1",
        "BV-45",
        "Raw 240p offered at up to 30 fps",
        "Checks that the DUT's video stream outputs list raw video at 320 × 240 at 30 frames a \
         second or fewer, whatever its sampling.",
        video_talkers,
        |harness, pics| run_check(harness, pics, check_raw_240p),
    ),
    listed(
        "BV-46.1",
        "BV-46",
        "Compressed 1080p offered from 1 Gb/s",
        "Checks that the DUT's video stream outputs offer MJPEG or H.264 at 1920 × 1080, by the MJPEG \
         formats they list and the sizes of their VIDEO_CLUSTERs, and from 2.5 Gb/s at up to 60 \
         frames a second, unless the PICS gives a source of less. It does not apply below 1 Gb/s.",
        fast_talkers,
        |harness, pics| run_row_check(harness, pics, check_1080p_offered),
    ),
    listed(
        "BV-47.1",
        "BV-47",
        "Smaller sizes offered with larger ones",
        "Checks that where the DUT's video stream outputs offer raw video or H.264 at 1080p or 2160p, \
         they offer it at each smaller size down to 720p too.",
        video_talkers,
        |harness, pics| run_check(harness, pics, check_smaller_sizes),
    ),
    listed(
        "BV-54.1",
        "BV-54",
        "Raw sizes and rates accepted",
        "Checks that the DUT's video stream inputs list progressive 8-bit 4:2:2 BT.709 raw video at \
         every picture size the profile asks for at its link rate, 240p at 100 Mb/s, up to 720p at \
         1 Gb/s and up to 1080p from 2.5 Gb/s, at every frame rate of IEEE 1722 up to 30.",
        video_listeners,
        |harness, pics| run_row_check(harness, pics, check_raw_accepted),
    ),
    listed(
        "BV-55.1",
        "BV-55",
        "Compressed sizes and rates accepted",
        "Checks that the DUT's video stream inputs list both MJPEG types at 240p, and at 1080p from \
         1 Gb/s, and that their MJPEG and H264 VIDEO_CLUSTERs list the frame rate, and the H264 ones \
         the sizes, that the profile asks for at the link rate. BV-20.1 checks MJPEG at 720p.",
        video_listeners,
        |harness, pics| run_row_check(harness, pics, check_compressed_accepted),
    ),
    listed(
        "BV-61.1",
        "BV-61",
        "Whole pictures counted in path_latency",
        "For a listener the PICS says presents whole pictures (whole_pictures), checks that the \
         path_latency of each RVF VIDEO_CLUSTER of its video stream inputs is at least a frame period \
         less a line, at its current size and frame rate.",
        whole_picture_listeners,
        |harness, pics| run_check(harness, pics, check_whole_picture_latency),
    ),
    listed(
        "BV-02.1",
        "BV-02",
        "Progressive video at up to 30 fps listed",
        "Checks that every MJPEG and raw format the DUT's video stream outputs list is progressive, \
         and that each compressed picture size the profile asks for at the link rate is in a \
         VIDEO_CLUSTER with a frame rate of 30 or lower.",
        video_talkers,
        |harness, pics| run_row_check(harness, pics, check_progressive),
    ),
];

/// A talker on a link the profile asks for 1080p on, as far as the PICS
/// says.
fn fast_talkers(pics: &Pics) -> Option<&'static str> {
    video_talkers(pics).or_else(|| {
        let rate = pics.video.link_rate_mbps;
        if rate != 0 && LinkRow::of(rate) == LinkRow::Mbps100 {
            return Some("the profile asks for no 1080p below 1 Gb/s");
        }
        pics.video
            .source_max_size
            .is_some_and(|largest| pixels(largest.pixels()) < pixels(SIZE_1080P))
            .then_some("the PICS says the DUT's video source gives no 1080p")
    })
}

fn whole_picture_listeners(pics: &Pics) -> Option<&'static str> {
    video_listeners(pics).or_else(|| {
        (!pics.video.whole_pictures)
            .then_some("the PICS does not say the DUT presents whole pictures")
    })
}

/// The raw formats among those `streams` list.
pub(crate) fn raw_formats(streams: &[MediaStream]) -> Vec<RawFormat> {
    all_formats(streams)
        .into_iter()
        .filter_map(RawFormat::of)
        .collect()
}

fn mjpeg_formats(streams: &[MediaStream]) -> Vec<MjpegFormat> {
    all_formats(streams)
        .into_iter()
        .filter_map(mjpeg_format)
        .collect()
}

/// What `formats` are, for the evidence, in the fewest words.
pub(crate) fn describe_raw(formats: &[RawFormat]) -> String {
    let mut sizes: Vec<(RawFormat, Vec<String>)> = Vec::new();
    for format in formats {
        let rate = format
            .nominal_rate()
            .map_or_else(|| "?".to_owned(), |rate| rate.to_string());
        let same = |known: &RawFormat| {
            RawFormat {
                frame_rate: format.frame_rate,
                ..*known
            } == *format
        };
        match sizes.iter_mut().find(|(known, _)| same(known)) {
            Some((_, rates)) => rates.push(rate),
            None => sizes.push((*format, vec![rate])),
        }
    }
    if sizes.is_empty() {
        return "no raw video".to_owned();
    }
    let described: Vec<String> = sizes
        .iter()
        .map(|(format, rates)| {
            let kind = if format.is_basic() {
                String::new()
            } else {
                format!(
                    " (pixel_depth {:#x}, pixel_format {:#x}, colorspace {:#x}{})",
                    format.pixel_depth,
                    format.pixel_format,
                    format.color_space,
                    if format.interlaced {
                        ", interlaced"
                    } else {
                        ""
                    }
                )
            };
            format!(
                "{}{kind} at {} fps",
                size_name(format.size()),
                rates.join(", ")
            )
        })
        .collect();
    format!("raw video: {}", described.join("; "))
}

fn describe_cluster(cluster: &VideoCluster) -> String {
    let sizes: Vec<String> = cluster
        .sizes
        .iter()
        .map(|size| size_name((size.width, size.height)))
        .collect();
    let rates: Vec<String> = cluster
        .sampling_rates
        .iter()
        .map(|rate| rate_name(*rate))
        .collect();
    format!(
        "VIDEO_CLUSTER {} ({}) lists {} at {}",
        cluster.index,
        cluster.format.name(),
        sizes.join(", "),
        rates.join(", ")
    )
}

/// "30 fps" or "29.97 fps".
pub(crate) fn rate_name(rate: SamplingRate) -> String {
    let hertz = frames_per_second(rate).unwrap_or(0.0);
    if hertz.fract() == 0.0 {
        format!("{hertz:.0} fps")
    } else {
        format!("{hertz:.2} fps")
    }
}

/// A side with no video stream, which a test cannot check.
fn no_video(streams: &[MediaStream], side: &str) -> Option<Finding> {
    (!streams.iter().any(MediaStream::is_video)).then(|| {
        Finding::inconclusive(format!(
            "the DUT lists no video {side}, so it cannot be checked"
        ))
    })
}

const OUTPUT: &str = "STREAM_OUTPUT";
const INPUT: &str = "STREAM_INPUT";

/// The compressed clusters of its outputs.
fn compressed_clusters(model: &VideoModel, direction: Direction) -> Vec<&VideoCluster> {
    [VideoClusterFormat::MJPEG, VideoClusterFormat::H264]
        .into_iter()
        .flat_map(|format| model.clusters(direction, format))
        .collect()
}

/// BV-02: only progressive formats listed, and each compressed size the
/// profile asks for at 30 frames a second or fewer.
pub fn check_progressive(model: &VideoModel, pics: &Pics, row: LinkRow) -> Finding {
    let outputs = &model.streams.outputs;
    if let Some(finding) = no_video(outputs, OUTPUT) {
        return finding;
    }
    let mut failures = Vec::new();
    for stream in outputs {
        for mjpeg in stream
            .formats
            .iter()
            .filter_map(|format| mjpeg_format(*format))
        {
            if !mjpeg.progressive {
                failures.push(format!(
                    "{} lists MJPEG type {} at {} as interlaced fields",
                    stream.label(),
                    mjpeg.kind,
                    size_name((mjpeg.width, mjpeg.height))
                ));
            }
        }
        for raw in stream
            .formats
            .iter()
            .filter_map(|format| RawFormat::of(*format))
        {
            if raw.interlaced {
                failures.push(format!("{} lists {}", stream.label(), raw.name()));
            }
        }
    }
    let clusters = compressed_clusters(model, Direction::Output);
    let largest = pixels(row.talker_compressed().size);
    for size in [SIZE_720P, SIZE_1080P] {
        let offered: Vec<&&VideoCluster> = clusters
            .iter()
            .filter(|cluster| lists_size(cluster, size))
            .collect();
        let slow = |cluster: &&&VideoCluster| {
            lists_rate(cluster, |rate| rate.round() <= f64::from(BASE_RATE))
        };
        if pixels(size) <= largest && !offered.is_empty() && !offered.iter().any(slow) {
            failures.push(format!(
                "no VIDEO_CLUSTER with {} lists a frame rate of {BASE_RATE} or lower",
                size_name(size)
            ));
        }
    }
    let mut notes: Vec<String> = clusters
        .iter()
        .map(|cluster| describe_cluster(cluster))
        .collect();
    notes.push(format!(
        "{} link, frame_rate {} in the PICS",
        row.name(),
        pics.video.frame_rate
    ));
    Finding::judged(
        failures,
        "every format listed is progressive, and each compressed size comes at 30 fps or fewer",
        notes,
    )
}

/// BV-07: the H264 clusters of its outputs list 720p or 1080p.
pub fn check_h264_sizes(model: &VideoModel, pics: &Pics) -> Finding {
    let clusters = model.clusters(Direction::Output, VideoClusterFormat::H264);
    if clusters.is_empty() {
        return Finding::inconclusive(
            "no video stream output leads to an H264 VIDEO_CLUSTER, which would list its sizes",
        );
    }
    let lists = |size| clusters.iter().any(|cluster| lists_size(cluster, size));
    let mut failures = Vec::new();
    if !lists(SIZE_720P) && !lists(SIZE_1080P) {
        failures.push("its H264 VIDEO_CLUSTERs list neither 720p nor 1080p".to_owned());
    }
    for size in &pics.video.h264_sizes {
        if !lists(size.pixels()) {
            failures.push(format!(
                "the PICS gives H.264 at {}, which no H264 VIDEO_CLUSTER lists",
                size.name()
            ));
        }
    }
    Finding::judged(
        failures,
        "its H264 VIDEO_CLUSTERs list 720p or 1080p",
        clusters
            .iter()
            .map(|cluster| describe_cluster(cluster))
            .collect(),
    )
}

/// BV-17: the current frame rate of the clusters that carry its MJPEG and
/// H.264 outputs.
pub fn check_frame_rate(model: &VideoModel, pics: &Pics) -> Finding {
    let rates: Vec<(u16, SamplingRate)> = model
        .streams
        .outputs
        .iter()
        .filter(|stream| RawFormat::of(stream.current_format).is_none())
        .filter_map(|stream| model.cluster(stream))
        .map(|cluster| (cluster.index, cluster.current_sampling_rate))
        .collect();
    let notes: Vec<String> = rates
        .iter()
        .map(|(index, rate)| format!("VIDEO_CLUSTER {index} reports {}", rate_name(*rate)))
        .collect();
    let mut failures = Vec::new();
    if rates.is_empty() {
        failures.push(
            "no VIDEO_CLUSTER carries an MJPEG or H.264 stream output, to report its frame rate"
                .to_owned(),
        );
    }
    for (index, rate) in &rates {
        if frames_per_second(*rate).is_none() {
            failures.push(format!("VIDEO_CLUSTER {index} reports a frame rate of 0"));
        }
    }
    let wanted = pics.video.frame_rate;
    if wanted > 0
        && !rates.is_empty()
        && !rates.iter().any(|(_, rate)| {
            frames_per_second(*rate).is_some_and(|rate| rate.round() as u32 == wanted)
        })
    {
        failures.push(format!(
            "the PICS gives {wanted} fps, but no VIDEO_CLUSTER reports it"
        ));
    }
    let passed = notes.first().cloned().unwrap_or_default();
    Finding::judged(failures, passed, notes)
}

/// BV-38: at each raw size, every slower rate than one listed.
pub fn check_rate_gaps(model: &VideoModel, _pics: &Pics) -> Finding {
    let inputs = &model.streams.inputs;
    if let Some(finding) = no_video(inputs, INPUT) {
        return finding;
    }
    let listed = raw_formats(inputs);
    if listed.is_empty() {
        return Finding::inconclusive(
            "its STREAM_INPUTs list no raw video, whose rates this test checks",
        );
    }
    let mut failures = Vec::new();
    let mut judged: Vec<RawFormat> = Vec::new();
    for format in &listed {
        // The same picture at any nominal rate.
        let at_rate = |code: u8| RawFormat {
            pulled_down: false,
            frame_rate: code,
            ..*format
        };
        if judged.contains(&at_rate(0)) {
            continue;
        }
        judged.push(at_rate(0));
        let lists = |code: u8| listed.contains(&at_rate(code));
        let Some((_, highest)) = FRAME_RATES.iter().rev().find(|(code, _)| lists(*code)) else {
            continue;
        };
        let missing: Vec<String> = FRAME_RATES
            .iter()
            .filter(|(code, rate)| rate < highest && !lists(*code))
            .map(|(_, rate)| rate.to_string())
            .collect();
        if !missing.is_empty() {
            failures.push(format!(
                "raw {} is listed at {highest} fps, but not at {}",
                size_name(format.size()),
                missing.join(", ")
            ));
        }
    }
    Finding::judged(
        failures,
        "each raw picture size is listed at every frame rate up to its highest",
        vec![describe_raw(&listed)],
    )
}

/// What is wrong with the cluster of a stream now in raw video.
fn raw_cluster_failures(
    stream: &MediaStream,
    format: &RawFormat,
    cluster: Option<&VideoCluster>,
) -> Vec<String> {
    let label = stream.label();
    let Some(cluster) = cluster else {
        return vec![format!(
            "{label} is in raw video, but no RVF VIDEO_CLUSTER carries it"
        )];
    };
    let mut failures = Vec::new();
    let size = (
        cluster.current.frame_size.width,
        cluster.current.frame_size.height,
    );
    if size != format.size() {
        failures.push(format!(
            "VIDEO_CLUSTER {} is now at {}, and {label} at {}",
            cluster.index,
            size_name(size),
            size_name(format.size())
        ));
    }
    if let Some(nominal) = format.nominal_rate() {
        let nominal = f64::from(nominal);
        let same = frames_per_second(cluster.current_sampling_rate).is_some_and(|rate| {
            (rate - nominal).abs() < 1e-3
                || (format.pulled_down && (rate - nominal * 1000.0 / 1001.0).abs() < 1e-3)
        });
        if !same {
            failures.push(format!(
                "VIDEO_CLUSTER {} is now at {}, and {label} at {nominal:.0} fps",
                cluster.index,
                rate_name(cluster.current_sampling_rate)
            ));
        }
    }
    if format.is_basic() && cluster.current.color_space != YUV422_PACKED {
        failures.push(format!(
            "VIDEO_CLUSTER {} has color space {}, not YUV422_PACKED ({YUV422_PACKED})",
            cluster.index, cluster.current.color_space
        ));
    }
    failures
}

/// BV-43: raw formats as RVF stream formats, with RVF clusters that agree
/// with their streams.
pub fn check_raw_clusters(model: &VideoModel, pics: &Pics) -> Finding {
    let mut failures = Vec::new();
    let mut notes = Vec::new();
    let mut raw_streams = 0;
    for (role, direction, streams) in [
        (Role::Talker, Direction::Output, &model.streams.outputs),
        (Role::Listener, Direction::Input, &model.streams.inputs),
    ] {
        if !pics.has_role(role) {
            continue;
        }
        let raw: Vec<&MediaStream> = streams
            .iter()
            .filter(|stream| {
                stream
                    .formats
                    .iter()
                    .any(|format| RawFormat::of(*format).is_some())
            })
            .collect();
        raw_streams += raw.len();
        for stream in &raw {
            for format in &stream.formats {
                let Some(read) = RawFormat::of(*format) else {
                    continue;
                };
                if read.stream_format() != *format || read.width == 0 || read.height == 0 {
                    failures.push(format!(
                        "{} lists {:#018x}, which is not a raw video stream format",
                        stream.label(),
                        format.0
                    ));
                }
            }
            if let Some(format) = RawFormat::of(stream.current_format) {
                notes.push(format!("{} is in {}", stream.label(), format.name()));
                failures.extend(raw_cluster_failures(stream, &format, model.cluster(stream)));
            }
        }
        let clusters = model.clusters(direction, VideoClusterFormat::RVF);
        if !raw.is_empty() && clusters.is_empty() {
            failures.push(format!(
                "{} list raw video, but no RVF VIDEO_CLUSTER",
                raw.iter()
                    .map(|stream| stream.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        notes.extend(clusters.iter().map(|cluster| describe_cluster(cluster)));
    }
    if raw_streams == 0 {
        return Finding::inconclusive("the DUT's streams list no raw video to check");
    }
    Finding::judged(
        failures,
        "raw video is listed in RVF stream formats, and its VIDEO_CLUSTERs agree with its streams",
        notes,
    )
}

/// BV-44: progressive 8-bit 4:2:2 in BT.709 offered.
pub fn check_basic_raw(model: &VideoModel, _pics: &Pics) -> Finding {
    let outputs = &model.streams.outputs;
    if let Some(finding) = no_video(outputs, OUTPUT) {
        return finding;
    }
    let listed = raw_formats(outputs);
    let failures = if listed.iter().any(RawFormat::is_basic) {
        Vec::new()
    } else {
        vec![
            "its STREAM_OUTPUTs list no progressive raw video in 8-bit 4:2:2 and BT.709".to_owned(),
        ]
    };
    Finding::judged(
        failures,
        "the video stream outputs list raw video in 8-bit 4:2:2 and BT.709",
        vec![describe_raw(&listed)],
    )
}

/// BV-45: raw 240p offered at 30 frames a second or fewer.
pub fn check_raw_240p(model: &VideoModel, _pics: &Pics) -> Finding {
    let outputs = &model.streams.outputs;
    if let Some(finding) = no_video(outputs, OUTPUT) {
        return finding;
    }
    let listed = raw_formats(outputs);
    let offered = listed.iter().any(|format| {
        format.size() == SIZE_240P && format.nominal_rate().is_some_and(|rate| rate <= BASE_RATE)
    });
    let failures = if offered {
        Vec::new()
    } else {
        vec!["its STREAM_OUTPUTs list no raw video at 320 × 240 at 30 fps or fewer".to_owned()]
    };
    Finding::judged(
        failures,
        "the video stream outputs list raw 320 × 240 at 30 fps or fewer",
        vec![describe_raw(&listed)],
    )
}

/// BV-46: compressed video at 1080p from 1 Gb/s, up to 60 frames a second
/// from 2.5 Gb/s, as far as the source gives it.
pub fn check_1080p_offered(model: &VideoModel, pics: &Pics, row: LinkRow) -> Finding {
    if row == LinkRow::Mbps100 {
        return Finding::new(
            Verdict::NotApplicable,
            "the profile asks for no 1080p below 1 Gb/s",
            Vec::new(),
        );
    }
    let outputs = &model.streams.outputs;
    if let Some(finding) = no_video(outputs, OUTPUT) {
        return finding;
    }
    let clusters: Vec<&VideoCluster> = compressed_clusters(model, Direction::Output)
        .into_iter()
        .filter(|cluster| lists_size(cluster, SIZE_1080P))
        .collect();
    let mjpeg = mjpeg_formats(outputs)
        .iter()
        .any(|format| (format.width, format.height) == SIZE_1080P);
    let mut failures = Vec::new();
    if clusters.is_empty() && !mjpeg {
        failures.push(format!(
            "its STREAM_OUTPUTs offer neither MJPEG nor H.264 at 1080p on a {} link",
            row.name()
        ));
    }
    let required = row.talker_compressed().frame_rate;
    let wanted = match pics.video.source_max_frame_rate {
        0 => required,
        source => required.min(source),
    };
    let fast = clusters
        .iter()
        .any(|cluster| lists_rate(cluster, |rate| rate.round() >= f64::from(wanted)));
    if failures.is_empty() && wanted > BASE_RATE && !fast {
        failures.push(format!(
            "no VIDEO_CLUSTER with 1080p lists {wanted} fps, on a {} link",
            row.name()
        ));
    }
    Finding::judged(
        failures,
        format!(
            "compressed video is offered at 1080p on a {} link",
            row.name()
        ),
        clusters
            .iter()
            .map(|cluster| describe_cluster(cluster))
            .collect(),
    )
}

/// BV-47: a size over 720p offered with each smaller one.
pub fn check_smaller_sizes(model: &VideoModel, _pics: &Pics) -> Finding {
    let outputs = &model.streams.outputs;
    if let Some(finding) = no_video(outputs, OUTPUT) {
        return finding;
    }
    let raw = raw_formats(outputs);
    let h264 = model.clusters(Direction::Output, VideoClusterFormat::H264);
    let offers_raw = |size| raw.iter().any(|format| format.size() == size);
    let offers_h264 = |size| h264.iter().any(|cluster| lists_size(cluster, size));
    let mut failures = Vec::new();
    for (larger, smaller) in [
        (SIZE_1080P, SIZE_720P),
        (SIZE_2160P, SIZE_720P),
        (SIZE_2160P, SIZE_1080P),
    ] {
        for (codec, lacks) in [
            ("raw video", offers_raw(larger) && !offers_raw(smaller)),
            ("H.264", offers_h264(larger) && !offers_h264(smaller)),
        ] {
            if lacks {
                failures.push(format!(
                    "{codec} is offered at {} and not at {}",
                    size_name(larger),
                    size_name(smaller)
                ));
            }
        }
    }
    let mut notes = vec![describe_raw(&raw)];
    notes.extend(h264.iter().map(|cluster| describe_cluster(cluster)));
    Finding::judged(
        failures,
        "raw video and H.264 come at each smaller size down to 720p",
        notes,
    )
}

/// BV-48 in the formats listed: no picture codes the profiles leave out.
pub fn check_listed_pictures(model: &VideoModel) -> Finding {
    let listed = raw_formats(&model.streams.outputs);
    let failures = listed
        .iter()
        .filter_map(|format| {
            let refused = AllowedPictures::BASIC_AND_EXTENDED.refused(
                format.pixel_depth,
                format.pixel_format,
                format.color_space,
            );
            (!refused.is_empty()).then(|| format!("its STREAM_OUTPUTs list {}", format.name()))
        })
        .collect();
    Finding::judged(
        failures,
        "each raw format listed has a depth, sampling and colorspace the profiles specify",
        vec![describe_raw(&listed)],
    )
}

/// The rates a listener takes a raw size at.
fn missing_rates(listed: &[RawFormat], size: (u16, u16)) -> Vec<String> {
    FRAME_RATES
        .iter()
        .filter(|(_, rate)| *rate <= BASE_RATE)
        .filter(|(_, rate)| {
            RawFormat::basic(size, *rate).is_none_or(|wanted| !listed.contains(&wanted))
        })
        .map(|(_, rate)| rate.to_string())
        .collect()
}

/// BV-54: raw video at each size of the link's row, at every rate to 30.
pub fn check_raw_accepted(model: &VideoModel, _pics: &Pics, row: LinkRow) -> Finding {
    let inputs = &model.streams.inputs;
    if let Some(finding) = no_video(inputs, INPUT) {
        return finding;
    }
    let listed = raw_formats(inputs);
    let failures = raw_sizes_required(row)
        .filter_map(|size| {
            let missing = missing_rates(&listed, size);
            (!missing.is_empty()).then(|| {
                format!(
                    "its STREAM_INPUTs do not list raw {} at {} fps",
                    size_name(size),
                    missing.join(", ")
                )
            })
        })
        .collect();
    Finding::judged(
        failures,
        format!(
            "raw video is accepted at each size a {} link asks for, at every rate up to 30 fps",
            row.name()
        ),
        vec![describe_raw(&listed)],
    )
}

/// The raw picture sizes a listener takes on a link of `row`.
pub(crate) fn raw_sizes_required(row: LinkRow) -> impl Iterator<Item = (u16, u16)> {
    let largest = pixels(row.listener_raw().size);
    NAMED_SIZES
        .into_iter()
        .filter(move |size| pixels(*size) <= largest)
}

/// BV-55: compressed video at each size and rate of the link's row.
pub fn check_compressed_accepted(model: &VideoModel, pics: &Pics, row: LinkRow) -> Finding {
    let inputs = &model.streams.inputs;
    if let Some(finding) = no_video(inputs, INPUT) {
        return finding;
    }
    let mjpeg = mjpeg_formats(inputs);
    let largest = pixels(row.listener_largest());
    let mut failures = Vec::new();
    for size in [SIZE_240P, SIZE_1080P] {
        if pixels(size) > largest {
            continue;
        }
        for kind in [0, 1] {
            let lists = mjpeg
                .iter()
                .any(|format| (format.width, format.height, format.kind) == (size.0, size.1, kind));
            if !lists {
                failures.push(format!(
                    "its STREAM_INPUTs list no MJPEG of type {kind} at {}",
                    size_name(size)
                ));
            }
        }
    }
    let h264 = model.clusters(Direction::Input, VideoClusterFormat::H264);
    let codecs = [
        (
            "MJPEG",
            model.clusters(Direction::Input, VideoClusterFormat::MJPEG),
        ),
        ("H264", h264.clone()),
    ];
    let rate = row.listener_top_rate();
    let mut notes = Vec::new();
    for (name, clusters) in codecs {
        if name == "H264" && !pics.video.h264 {
            continue;
        }
        let reaches = |cluster: &&VideoCluster| {
            lists_rate(cluster, |listed| listed.round() >= f64::from(rate))
        };
        if !clusters.iter().any(reaches) {
            failures.push(format!(
                "no {name} VIDEO_CLUSTER of its STREAM_INPUTs lists {rate} fps"
            ));
        }
        notes.extend(clusters.iter().map(|cluster| describe_cluster(cluster)));
    }
    if pics.video.h264 {
        let named = pics.video.h264_sizes.iter().map(|size| size.pixels());
        let required = NAMED_SIZES
            .into_iter()
            .filter(|size| *size != SIZE_240P && pixels(*size) <= largest);
        let mut sizes: Vec<(u16, u16)> = required.chain(named).collect();
        sizes.sort_unstable();
        sizes.dedup();
        for size in sizes {
            if !h264.iter().any(|cluster| lists_size(cluster, size)) {
                failures.push(format!(
                    "no H264 VIDEO_CLUSTER of its STREAM_INPUTs lists {}",
                    size_name(size)
                ));
            }
        }
    }
    notes.sort();
    notes.dedup();
    Finding::judged(
        failures,
        format!(
            "compressed video is accepted at the sizes and rates a {} link asks for",
            row.name()
        ),
        notes,
    )
}

/// BV-61: a frame period less a line within the latency of a listener of
/// whole pictures.
pub fn check_whole_picture_latency(model: &VideoModel, _pics: &Pics) -> Finding {
    let clusters = model.clusters(Direction::Input, VideoClusterFormat::RVF);
    if clusters.is_empty() {
        return Finding::inconclusive(
            "no video stream input leads to an RVF VIDEO_CLUSTER, whose path_latency this test \
             checks",
        );
    }
    let mut failures = Vec::new();
    let mut notes = Vec::new();
    for cluster in clusters {
        let height = cluster.current.frame_size.height;
        let Some(rate) = frames_per_second(cluster.current_sampling_rate).filter(|_| height > 0)
        else {
            return Finding::inconclusive(format!(
                "VIDEO_CLUSTER {} gives no current size or frame rate",
                cluster.index
            ));
        };
        let period = (SECOND as f64 / rate) as Nanos;
        let least = period - period / Nanos::from(height);
        let note = format!(
            "VIDEO_CLUSTER {} has a path_latency of {:.3} ms at {height} lines and {}",
            cluster.index,
            tslan_cert_engine::milliseconds(cluster.path_latency.into()),
            rate_name(cluster.current_sampling_rate)
        );
        if Nanos::from(cluster.path_latency) < least {
            failures.push(format!(
                "{note}, under the {:.3} ms of a frame period less a line",
                tslan_cert_engine::milliseconds(least)
            ));
        }
        notes.push(note);
    }
    Finding::judged(
        failures,
        "the path_latency of each RVF VIDEO_CLUSTER counts a frame period less a line",
        notes,
    )
}

/// Runs a check on what the DUT lists.
fn run_check(
    harness: &mut dyn Harness,
    pics: &Pics,
    check: fn(&VideoModel, &Pics) -> Finding,
) -> Result<Outcome, HarnessError> {
    let (_, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    Ok(check(&model, pics).outcome(harness.now(), evidence))
}

/// Runs a check that depends on the link rate.
fn run_row_check(
    harness: &mut dyn Harness,
    pics: &Pics,
    check: fn(&VideoModel, &Pics, LinkRow) -> Finding,
) -> Result<Outcome, HarnessError> {
    let row = match link_row(harness, pics) {
        Ok((_, row)) => row,
        Err(outcome) => return Ok(outcome),
    };
    let (_, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    Ok(check(&model, pics, row).outcome(harness.now(), evidence))
}

#[cfg(test)]
mod tests {
    use atdecc::descriptor::{DescriptorType, StreamFlags};
    use atdecc::stream_format::StreamFormat;
    use tslan_cert_engine::media::MediaModel;
    use tslan_cert_engine::media_raw::sampling;

    use super::*;

    fn raw(size: (u16, u16), rate: u32) -> RawFormat {
        RawFormat::basic(size, rate).expect("a rate of Table 42")
    }

    fn stream(kind: DescriptorType, formats: &[RawFormat]) -> MediaStream {
        let formats: Vec<StreamFormat> = formats.iter().map(RawFormat::stream_format).collect();
        MediaStream {
            descriptor_type: kind,
            index: 0,
            name: String::new(),
            flags: StreamFlags::CLASS_B,
            current_format: formats[0],
            formats,
        }
    }

    fn talker(formats: &[RawFormat]) -> VideoModel {
        VideoModel {
            streams: MediaModel {
                outputs: vec![stream(DescriptorType::STREAM_OUTPUT, formats)],
                ..MediaModel::default()
            },
            ..VideoModel::default()
        }
    }

    fn listener(formats: &[RawFormat]) -> VideoModel {
        VideoModel {
            streams: MediaModel {
                inputs: vec![stream(DescriptorType::STREAM_INPUT, formats)],
                ..MediaModel::default()
            },
            ..VideoModel::default()
        }
    }

    /// Every rate of IEEE 1722 up to `highest` at `size`.
    fn every_rate(size: (u16, u16), highest: u32) -> Vec<RawFormat> {
        FRAME_RATES
            .iter()
            .filter(|(_, rate)| *rate <= highest)
            .map(|(_, rate)| raw(size, *rate))
            .collect()
    }

    #[test]
    fn a_listeners_raw_rates_have_no_gaps() {
        let pics = Pics::endpoint();
        let mut formats = every_rate(SIZE_720P, 60);
        assert_eq!(
            check_rate_gaps(&listener(&formats), &pics).verdict,
            Verdict::Pass
        );
        formats.retain(|format| format.nominal_rate() != Some(50));
        let finding = check_rate_gaps(&listener(&formats), &pics);
        assert_eq!(finding.verdict, Verdict::Fail);
        assert_eq!(
            finding.summary,
            "raw 720p is listed at 60 fps, but not at 50"
        );
    }

    #[test]
    fn a_listeners_raw_sizes_follow_the_link() {
        let pics = Pics::endpoint();
        let mut formats = every_rate(SIZE_240P, 30);
        let verdict =
            |formats: &[RawFormat], row| check_raw_accepted(&listener(formats), &pics, row).verdict;
        assert_eq!(verdict(&formats, LinkRow::Mbps100), Verdict::Pass);
        assert_eq!(verdict(&formats, LinkRow::Gbps1), Verdict::Fail);
        formats.extend(every_rate(SIZE_720P, 30));
        assert_eq!(verdict(&formats, LinkRow::Gbps1), Verdict::Pass);
        assert_eq!(verdict(&formats, LinkRow::Gbps2_5), Verdict::Fail);
        assert_eq!(verdict(&formats[1..], LinkRow::Mbps100), Verdict::Fail);
    }

    #[test]
    fn a_talkers_raw_formats_are_judged_one_field_at_a_time() {
        let pics = Pics::endpoint();
        let basic = raw(SIZE_240P, 30);
        let in_420 = RawFormat {
            pixel_format: sampling::YUV420,
            ..basic
        };
        let user_defined = RawFormat {
            pixel_format: sampling::USER,
            ..basic
        };
        let pictures = |format| check_listed_pictures(&talker(&[basic, format])).verdict;
        assert_eq!(pictures(basic), Verdict::Pass);
        assert_eq!(pictures(user_defined), Verdict::Pass);
        assert_eq!(pictures(in_420), Verdict::Fail);
        assert_eq!(
            check_basic_raw(&talker(&[in_420]), &pics).verdict,
            Verdict::Fail
        );
        assert_eq!(
            check_raw_240p(&talker(&[in_420]), &pics).verdict,
            Verdict::Pass
        );
        let fast = talker(&[raw(SIZE_240P, 60)]);
        assert_eq!(check_raw_240p(&fast, &pics).verdict, Verdict::Fail);
        let gap = talker(&[raw(SIZE_1080P, 30), basic]);
        assert_eq!(check_smaller_sizes(&gap, &pics).verdict, Verdict::Fail);
    }

    #[test]
    fn a_rate_with_the_pull_down_shows_as_such() {
        assert_eq!(rate_name(SamplingRate(30)), "30 fps");
        assert_eq!(rate_name(SamplingRate((1 << 29) | 30)), "29.97 fps");
        assert_eq!(frames_per_second(SamplingRate(0)), None);
    }
}
