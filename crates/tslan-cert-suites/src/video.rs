//! Tests of the Basic Video Profile (BV).
//!
//! The tests here read the DUT's stream outputs, if it is a talker, and
//! its stream inputs, if it is a listener, through its ATDECC entity, and
//! check the video formats they list: SR Class B in the stream flags,
//! progressive MJPEG of type 0 or 1, 720p, the formats the PICS says the
//! DUT offers or accepts, and, for a talker, H.264 beside MJPEG and the
//! frame rate its VIDEO_CLUSTER reports. As in the audio tests, each check is a function
//! over what was read.
//!
//! The rest take the DUT's talker's streams as their listener, through
//! MSRP, one stream output after another, and check what comes: the scan
//! and frame rate, the MJPEG tables and types, the H.264 profile, its
//! parameter sets, IDR pictures, colour and pixel shape, the AVTPDUs'
//! size and packets, the reservation, at 720p too, and the pacing, and
//! that the format sent is one the output lists.

use std::collections::BTreeSet;

use atdecc::AemStatus;
use atdecc::descriptor::{SamplingRate, StreamFlags};
use atdecc::stream_format::StreamFormat;
use tslan_cert_engine::atdecc::AtdeccError;
use tslan_cert_engine::media::{self, MediaModel, MediaStream};
use tslan_cert_engine::media_audio::Problem;
use tslan_cert_engine::media_video::{
    self, CodecName, FASTEST_PERIOD, MOST_AVTPDU, MjpegFormat, RESTART_TYPES, SIZE_720P,
    SIZE_1080P, VideoReport, mjpeg_format, size_name,
};
use tslan_cert_engine::srp::TalkerDeclaration;
use tslan_cert_engine::{Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, Verdict};

use crate::audio::{CAPTURE, Capture, Check, Finding, Side, capture_output, read_streams, sides};
use crate::{Observes, Pics, Role, TestCase, Untested, UntestedRequirement};

/// Requirements covered without a test, and why.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "BV-15",
        how: Untested::NotTestable(
            "when the encoder has a complete frame is not on the wire, and the tester keeps \
             no gPTP time with the DUT to bound it by arrival times",
        ),
    },
    UntestedRequirement {
        requirement: "BV-18",
        how: Untested::Declared(
            "only the pictures a listener presents show that it takes both MJPEG types; \
             BV-27.1 checks that it lists them",
        ),
    },
    UntestedRequirement {
        requirement: "BV-19",
        how: Untested::Declared(
            "only decoding shows that a listener accepts each Q value, and the tester sees \
             no picture",
        ),
    },
    UntestedRequirement {
        requirement: "BV-21",
        how: Untested::Declared(
            "decoding Constrained Baseline at both picture sizes shows only in the pictures \
             the listener presents",
        ),
    },
    UntestedRequirement {
        requirement: "BV-22",
        how: Untested::Declared(
            "only the pictures a listener presents show that it takes each H.264 packet type",
        ),
    },
    UntestedRequirement {
        requirement: "BV-23",
        how: Untested::Declared("the colour a listener presents is not on the wire"),
    },
    UntestedRequirement {
        requirement: "BV-24",
        how: Untested::Declared(
            "only the pictures a listener presents show that it takes any stream within the \
             reservation",
        ),
    },
    UntestedRequirement {
        requirement: "BV-25",
        how: Untested::Declared(
            "when a listener presents a frame, and whether it drops an incomplete one, shows \
             only on its display",
        ),
    },
    UntestedRequirement {
        requirement: "BV-26",
        how: Untested::Declared("the picture size a listener handles is not on the wire"),
    },
];

/// The tests of the Basic Video Profile.
pub static TESTS: [TestCase; 24] = [
    TestCase {
        id: "BV-01.1",
        requirement: "BV-01",
        title: "Video streams flag SR Class B",
        purpose: "Reads each video stream input and output the DUT's roles use and checks that \
            its stream_flags include CLASS_B.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_endpoints,
        ports: 1,
        run: run_class_b_flags,
    },
    TestCase {
        id: "BV-02.1",
        requirement: "BV-02",
        title: "Listed MJPEG formats are progressive",
        purpose: "Checks that every MJPEG format the DUT's video stream outputs list has the \
            p flag set: whole frames, not interlaced fields.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_progressive,
    },
    TestCase {
        id: "BV-02.2",
        requirement: "BV-02",
        title: "Video on the wire is progressive",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that its frames are progressive, not fields, and \
            come at most 30 a second, as each H.264 sequence parameter set says too.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_wire_scan,
    },
    TestCase {
        id: "BV-03.1",
        requirement: "BV-03",
        title: "MJPEG type 0 or 1 offered",
        purpose: "Checks that the DUT's video stream outputs list an MJPEG format of RFC 2435 \
            type 0 or type 1.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_mjpeg_offered,
    },
    TestCase {
        id: "BV-04.1",
        requirement: "BV-04",
        title: "MJPEG tables in each frame's first",
        purpose: "Joins the stream of each of the DUT's MJPEG stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that the first AVTPDU of each frame carries \
            the quantization tables, with a Q value from 128 to 255 and a non-zero Length.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_tables,
    },
    TestCase {
        id: "BV-05.1",
        requirement: "BV-05",
        title: "No MJPEG types 64 and 65 sent",
        purpose: "Joins the stream of each of the DUT's MJPEG stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that it sends no MJPEG of type 64 or 65, \
            which the tester, as a listener of types 0 and 1 only, does not list.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: restart_talkers,
        ports: 1,
        run: run_restart_types,
    },
    TestCase {
        id: "BV-06.1",
        requirement: "BV-06",
        title: "MJPEG 720p offered",
        purpose: "Checks that the DUT's video stream outputs list MJPEG at 1280 × 720, \
            whatever other sizes they list.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_720p_offered,
    },
    TestCase {
        id: "BV-07.1",
        requirement: "BV-07",
        title: "H.264 Constrained Baseline up to 4.0",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that each sequence parameter set says \
            Constrained Baseline, level 4.0 or lower, 4:2:0 in 8 bits, at 720p or 1080p.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: h264_talkers,
        ports: 1,
        run: run_sps,
    },
    TestCase {
        id: "BV-08.1",
        requirement: "BV-08",
        title: "H.264 parameter sets, IDR each second",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, through \
            MSRP, takes 2.2 s of it, and checks that its sequence and picture \
            parameter sets come before every IDR picture, and an IDR picture at least once a \
            second.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: h264_talkers,
        ports: 1,
        run: run_idr,
    },
    TestCase {
        id: "BV-09.1",
        requirement: "BV-09",
        title: "H.264 colour BT.709 or described",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that its VUI describes its colour, or leaves \
            it to BT.709 in limited range.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: h264_talkers,
        ports: 1,
        run: run_colour,
    },
    TestCase {
        id: "BV-10.1",
        requirement: "BV-10",
        title: "Video AVTPDUs at most 1500 octets",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that every AVTPDU is at most 1500 octets.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_avtpdu_size,
    },
    TestCase {
        id: "BV-11.1",
        requirement: "BV-11",
        title: "MJPEG fragments, M bit and tv",
        purpose: "Joins the stream of each of the DUT's MJPEG stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that each frame comes in order as RFC 2435 \
            fragments it, with the M bit, tv and the presentation time in its last AVTPDU only.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_mjpeg_packets,
    },
    TestCase {
        id: "BV-12.1",
        requirement: "BV-12",
        title: "H.264 packet types, marks and times",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that it uses only single NAL unit packets, \
            STAP-A and FU-A, with the M bit at the end of each access unit, tv and one \
            presentation time where a NAL unit ends, and ptv and h264_timestamp in every \
            AVTPDU.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: h264_talkers,
        ports: 1,
        run: run_h264_packets,
    },
    TestCase {
        id: "BV-13.1",
        requirement: "BV-13",
        title: "Video reserves one 1500-octet AVTPDU",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that its Talker Advertise reserves at most \
            one AVTPDU of up to 1500 octets a Class B interval.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_reservation,
    },
    TestCase {
        id: "BV-14.1",
        requirement: "BV-14",
        title: "Video paced within its reservation",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that no 8 Class B intervals carry more \
            AVTPDUs than its Talker Advertise reserves, give or take two, and that no frame \
            holds more than its reservation carries in a frame period.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_pacing,
    },
    TestCase {
        id: "BV-16.1",
        requirement: "BV-16",
        title: "PICS formats listed as outputs",
        purpose: "Checks that the DUT's video stream outputs list each format its PICS says it \
            offers: MJPEG of type 0 or 1 at each picture size, H.264, and the restart types \
            64 or 65.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_offered_listed,
    },
    TestCase {
        id: "BV-16.2",
        requirement: "BV-16",
        title: "Video sent in a listed format",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that the MJPEG type and picture size it \
            sends, or H.264, are among the formats the stream output lists.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_wire_format,
    },
    TestCase {
        id: "BV-17.1",
        requirement: "BV-17",
        title: "VIDEO_CLUSTER reports the frame rate",
        purpose: "Asks each VIDEO_CLUSTER for its current sampling rate with GET_SAMPLING_RATE \
            and checks that one reports a frame rate, the one the PICS gives where it gives \
            one. Content protection is not read.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_frame_rate,
    },
    TestCase {
        id: "BV-17.2",
        requirement: "BV-17",
        title: "VIDEO_CLUSTER rate matches the stream",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, through \
            MSRP, takes 1 s of it, and checks that a VIDEO_CLUSTER reports the frame rate \
            it sends, within 1 %.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_wire_rate,
    },
    TestCase {
        id: "BV-20.1",
        requirement: "BV-20",
        title: "MJPEG 720p accepted",
        purpose: "Checks that the DUT's video stream inputs list MJPEG at 1280 × 720, whatever \
            other sizes they list.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_listeners,
        ports: 1,
        run: run_720p_accepted,
    },
    TestCase {
        id: "BV-27.1",
        requirement: "BV-27",
        title: "Both MJPEG types at each size",
        purpose: "Checks that the DUT's video stream inputs list MJPEG of both type 0 and \
            type 1 at each picture size they list, and each format its PICS says it accepts.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_listeners,
        ports: 1,
        run: run_accepted_listed,
    },
    TestCase {
        id: "BV-28.1",
        requirement: "BV-28",
        title: "H.264 offered beside MJPEG",
        purpose: "Checks that the DUT's video stream outputs list H.264 as well as MJPEG. The \
            profile recommends H.264 without requiring it, so a talker of MJPEG alone gives \
            WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_h264_offered,
    },
    TestCase {
        id: "BV-29.1",
        requirement: "BV-29",
        title: "H.264 sent with square pixels",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that each sequence parameter set gives \
            a sample aspect ratio of 1:1, or none. MJPEG carries no pixel shape, so it is \
            not judged.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: h264_talkers,
        ports: 1,
        run: run_square_pixels,
    },
    TestCase {
        id: "BV-30.1",
        requirement: "BV-30",
        title: "Under 1500 octets reserved at 720p",
        purpose: "Joins the stream of each of the DUT's video stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that a stream at 720p, by its MJPEG \
            format or its H.264 sequence parameter set, reserves a MaxFrameSize under 1500 \
            octets. The profile only recommends the smaller reservation, so the full 1500 \
            octets gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: run_720p_reservation,
    },
];

/// A test for a talker or listener of the Basic Video Profile.
pub fn video_endpoints(pics: &Pics) -> Option<&'static str> {
    if !pics.claims("video_basic") {
        return Some("the DUT does not claim the Basic Video Profile");
    }
    crate::endpoints(pics)
}

/// A test for a talker of the Basic Video Profile.
pub fn video_talkers(pics: &Pics) -> Option<&'static str> {
    video_endpoints(pics).or_else(|| crate::talkers(pics))
}

/// A test for a talker of the Basic Video Profile that offers H.264.
pub fn h264_talkers(pics: &Pics) -> Option<&'static str> {
    video_talkers(pics)
        .or_else(|| (!pics.video.h264).then_some("the PICS says the DUT offers no H.264"))
}

/// A test for a talker of the Basic Video Profile that offers MJPEG with
/// restart markers, types 64 and 65: BV-05 is about where it sends them.
pub fn restart_talkers(pics: &Pics) -> Option<&'static str> {
    video_talkers(pics).or_else(|| {
        (!pics.video.mjpeg_restart_markers)
            .then_some("the PICS says the DUT offers no MJPEG with restart markers")
    })
}

/// A test for a listener of the Basic Video Profile.
pub fn video_listeners(pics: &Pics) -> Option<&'static str> {
    video_endpoints(pics).or_else(|| crate::listeners(pics))
}

/// The video formats `formats` list, such as "MJPEG type 1 at 720p,
/// H.264".
pub fn describe_video(formats: &[StreamFormat]) -> String {
    let mut names: Vec<String> = Vec::new();
    for format in formats {
        let name = if let Some(mjpeg) = mjpeg_format(*format) {
            let scan = if mjpeg.progressive { "" } else { " interlaced" };
            format!(
                "MJPEG type {} at {}{scan}",
                mjpeg.kind,
                size_name((mjpeg.width, mjpeg.height))
            )
        } else if media_video::is_h264(*format) {
            "H.264".to_owned()
        } else {
            continue;
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "no video format".to_owned()
    } else {
        names.join(", ")
    }
}

/// The MJPEG formats among `formats`.
fn mjpeg_formats(formats: &[StreamFormat]) -> Vec<MjpegFormat> {
    formats
        .iter()
        .filter_map(|format| mjpeg_format(*format))
        .collect()
}

/// Whether `formats` list MJPEG of a type among `kinds` at `size`.
fn lists_mjpeg(formats: &[StreamFormat], size: (u16, u16), kinds: &[u8]) -> bool {
    mjpeg_formats(formats)
        .iter()
        .any(|mjpeg| (mjpeg.width, mjpeg.height) == size && kinds.contains(&mjpeg.kind))
}

/// Checks the video streams of the sides `pick` chooses with `check`:
/// INCONCLUSIVE where a side has no video stream to check.
fn judge_video(
    model: &MediaModel,
    pics: &Pics,
    pick: Option<Role>,
    passed: &str,
    check: impl Fn(&Side) -> Vec<String>,
) -> Finding {
    let all = sides(model, pics, MediaStream::is_video);
    let chosen: Vec<&Side> = all
        .iter()
        .filter(|side| match pick {
            Some(Role::Talker) => side.role == "talker",
            Some(Role::Listener) => side.role == "listener",
            _ => true,
        })
        .collect();
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for side in &chosen {
        if side.streams.is_empty() {
            return Finding::inconclusive(format!(
                "the DUT lists no video {}, so it cannot be checked as a {}",
                side.descriptor, side.role
            ));
        }
        let labels: Vec<String> = side.streams.iter().map(|stream| stream.label()).collect();
        notes.push(format!(
            "as a {}, {} list {}",
            side.role,
            labels.join(", "),
            describe_video(&side.formats())
        ));
        failures.extend(
            check(side)
                .into_iter()
                .map(|failure| format!("as a {}, {failure}", side.role)),
        );
    }
    if chosen.is_empty() {
        return Finding::inconclusive("the PICS gives the DUT no role this test checks");
    }
    Finding::judged(failures, passed, notes)
}

/// BV-01: every video stream sets CLASS_B in its stream_flags.
pub fn check_class_b_flags(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        None,
        "every video stream sets CLASS_B in its stream_flags",
        |side| {
            side.streams
                .iter()
                .filter(|stream| !stream.flags.contains(StreamFlags::CLASS_B))
                .map(|stream| {
                    format!(
                        "{} does not set CLASS_B in its stream_flags",
                        stream.label()
                    )
                })
                .collect()
        },
    )
}

/// BV-02: every MJPEG format a talker lists is progressive.
pub fn check_progressive(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Talker),
        "every MJPEG format listed is progressive",
        |side| {
            let mut failures = Vec::new();
            for stream in &side.streams {
                for mjpeg in mjpeg_formats(&stream.formats) {
                    if !mjpeg.progressive {
                        failures.push(format!(
                            "{} lists MJPEG type {} at {} as interlaced fields",
                            stream.label(),
                            mjpeg.kind,
                            size_name((mjpeg.width, mjpeg.height))
                        ));
                    }
                }
            }
            failures
        },
    )
}

/// BV-03: a talker lists MJPEG of type 0 or type 1.
pub fn check_mjpeg_offered(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Talker),
        "the video stream outputs list MJPEG of type 0 or 1",
        |side| {
            let offered = mjpeg_formats(&side.formats())
                .iter()
                .any(|mjpeg| mjpeg.kind <= 1);
            (!offered)
                .then(|| {
                    format!(
                        "its {}s list no MJPEG format of type 0 or type 1",
                        side.descriptor
                    )
                })
                .into_iter()
                .collect()
        },
    )
}

/// Whether a side lists MJPEG of any type at 720p, or what it lacks.
fn lacks_720p(side: &Side) -> Vec<String> {
    let kinds = [0, 1, RESTART_TYPES, RESTART_TYPES + 1];
    (!lists_mjpeg(&side.formats(), SIZE_720P, &kinds))
        .then(|| format!("its {}s list no MJPEG format at 720p", side.descriptor))
        .into_iter()
        .collect()
}

/// BV-06: a talker lists MJPEG at 720p.
pub fn check_720p_offered(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Talker),
        "the video stream outputs list MJPEG at 720p",
        lacks_720p,
    )
}

/// BV-20: a listener lists MJPEG at 720p.
pub fn check_720p_accepted(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Listener),
        "the video stream inputs list MJPEG at 720p",
        lacks_720p,
    )
}

/// The formats the PICS says a side lists that it does not, with the
/// MJPEG types `kinds` required at each picture size.
fn lacks_pics_formats(side: &Side, pics: &Pics, kinds: &[&[u8]]) -> Vec<String> {
    let formats = side.formats();
    let mut failures = Vec::new();
    for size in &pics.video.mjpeg_sizes {
        for wanted in kinds {
            if !lists_mjpeg(&formats, size.pixels(), wanted) {
                let types: Vec<String> = wanted.iter().map(u8::to_string).collect();
                failures.push(format!(
                    "the PICS gives MJPEG at {}, but its {}s list no MJPEG of type {} there",
                    size.name(),
                    side.descriptor,
                    types.join(", ")
                ));
            }
        }
    }
    if pics.video.h264 && !formats.iter().any(|format| media_video::is_h264(*format)) {
        failures.push(format!(
            "the PICS gives H.264, but its {}s list no H.264 format",
            side.descriptor
        ));
    }
    if pics.video.mjpeg_restart_markers
        && !mjpeg_formats(&formats)
            .iter()
            .any(|mjpeg| mjpeg.kind & !1 == RESTART_TYPES)
    {
        failures.push(format!(
            "the PICS gives MJPEG with restart markers, but its {}s list no MJPEG of type 64 \
             or 65",
            side.descriptor
        ));
    }
    failures
}

/// BV-16: a talker lists each format its PICS says it offers.
pub fn check_offered_listed(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Talker),
        "the video stream outputs list each format the PICS gives",
        |side| {
            let any_type = [0, 1, RESTART_TYPES, RESTART_TYPES + 1];
            lacks_pics_formats(side, pics, &[&any_type])
        },
    )
}

/// BV-27: a listener lists both MJPEG types at each picture size it
/// lists, and each format its PICS says it accepts.
pub fn check_accepted_listed(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Listener),
        "the video stream inputs list both MJPEG types at each size, and each format the \
         PICS gives",
        |side| {
            let formats = side.formats();
            let sizes: BTreeSet<(u16, u16)> = mjpeg_formats(&formats)
                .iter()
                .map(|mjpeg| (mjpeg.width, mjpeg.height))
                .collect();
            let mut failures = Vec::new();
            if sizes.is_empty() {
                failures.push(format!("its {}s list no MJPEG format", side.descriptor));
            }
            for size in sizes {
                for kind in [0, 1] {
                    if !lists_mjpeg(&formats, size, &[kind]) {
                        failures.push(format!(
                            "its {}s list MJPEG at {} but not of type {kind}",
                            side.descriptor,
                            size_name(size)
                        ));
                    }
                }
            }
            failures.extend(lacks_pics_formats(side, pics, &[&[0], &[1]]));
            failures
        },
    )
}

/// "30 fps" or "29.97 fps".
fn rate_name(rate: SamplingRate) -> String {
    let hertz = media::sampling_rate_hertz(rate);
    if hertz.fract() == 0.0 {
        format!("{hertz:.0} fps")
    } else {
        format!("{hertz:.2} fps")
    }
}

/// BV-17: the frame rates the VIDEO_CLUSTERs report, as GET_SAMPLING_RATE
/// answered.
pub fn check_frame_rate(
    rates: &Result<Vec<(u16, SamplingRate)>, AtdeccError>,
    pics: &Pics,
) -> Finding {
    let rates = match rates {
        Ok(rates) => rates,
        Err(error @ AtdeccError::Refused { status, .. })
            if *status == AemStatus::NOT_IMPLEMENTED.0
                || *status == AemStatus::NO_SUCH_DESCRIPTOR.0 =>
        {
            return Finding::new(
                Verdict::Fail,
                format!("VIDEO_CLUSTER 0 reports no frame rate: {error}"),
                Vec::new(),
            );
        }
        Err(error) => {
            return Finding::inconclusive(format!(
                "the frame rate of the DUT's VIDEO_CLUSTERs cannot be read: {error}"
            ));
        }
    };
    let notes: Vec<String> = rates
        .iter()
        .map(|(index, rate)| format!("VIDEO_CLUSTER {index} reports {}", rate_name(*rate)))
        .collect();
    let mut failures = Vec::new();
    if rates.is_empty() {
        failures.push("the DUT has no VIDEO_CLUSTER that reports a frame rate".to_owned());
    }
    for (index, rate) in rates {
        if rate.base_frequency() == 0 {
            failures.push(format!("VIDEO_CLUSTER {index} reports a frame rate of 0"));
        }
    }
    let wanted = pics.video.frame_rate;
    if wanted > 0
        && !rates.is_empty()
        && !rates
            .iter()
            .any(|(_, rate)| media::sampling_rate_hertz(*rate).round() as u32 == wanted)
    {
        failures.push(format!(
            "the PICS gives {wanted} fps, but no VIDEO_CLUSTER reports it"
        ));
    }
    let passed = match rates.first() {
        Some((index, rate)) => format!("VIDEO_CLUSTER {index} reports {}", rate_name(*rate)),
        None => String::new(),
    };
    Finding::judged(failures, passed, notes)
}

/// The checks on a captured stream need some of it: INCONCLUSIVE where
/// the tester received none, or none in `codec`.
fn received(report: &VideoReport, codec: Option<CodecName>) -> Option<Finding> {
    if report.units == 0 {
        return Some(Finding::inconclusive(
            "the tester received no CVF AVTPDU of the DUT's stream",
        ));
    }
    match codec {
        Some(codec) if !report.codecs.contains(&codec) => Some(Finding::inconclusive(format!(
            "the stream the tester received carries no {}",
            codec_name(codec)
        ))),
        _ => None,
    }
}

fn codec_name(codec: CodecName) -> &'static str {
    match codec {
        CodecName::Mjpeg => "MJPEG",
        CodecName::H264 => "H.264",
    }
}

/// What the tester received, for the evidence.
fn received_note(report: &VideoReport) -> String {
    let codecs: Vec<&str> = report
        .codecs
        .iter()
        .map(|codec| codec_name(*codec))
        .collect();
    format!(
        "received {} AVTPDUs of {}: {} frames, the longest AVTPDU {} octets",
        report.units,
        codecs.join(" and "),
        report.frames.len(),
        report.largest_avtpdu
    )
}

/// The notes of `problems`, as failures.
fn problem_notes(problems: &[Problem]) -> Vec<String> {
    problems
        .iter()
        .map(|problem| problem.note.clone())
        .collect()
}

/// BV-02 on the wire: progressive frames, at most 30 a second.
pub fn check_wire_scan(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let Some(period) = report.frame_period() else {
        return Finding::inconclusive("the stream's frames carry no times to give its frame rate");
    };
    let mut failures = problem_notes(&report.interlaced);
    for sps in &report.sps {
        if !sps.frame_mbs_only {
            failures.push("a sequence parameter set codes fields, not whole frames".to_owned());
        }
    }
    // A frame period a hundredth short of 1/30 s is still 30 frames a
    // second, as 29.97 is.
    if period < FASTEST_PERIOD - FASTEST_PERIOD / 100 {
        failures.push(format!(
            "frames {:.1} ms apart, {:.1} a second",
            tslan_cert_engine::milliseconds(period),
            SECOND as f64 / period as f64
        ));
    }
    Finding::judged(
        failures,
        format!(
            "progressive frames {:.1} ms apart",
            tslan_cert_engine::milliseconds(period)
        ),
        vec![received_note(report)],
    )
}

/// BV-04: the quantization tables in every MJPEG frame's first AVTPDU.
pub fn check_tables(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::Mjpeg)) {
        return finding;
    }
    Finding::judged(
        problem_notes(&report.tables),
        "every MJPEG frame starts with its tables, Q 128 to 255 and a non-zero Length",
        vec![received_note(report)],
    )
}

/// BV-05: no restart types to a listener, the tester, that lists only
/// types 0 and 1.
pub fn check_restart_types(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::Mjpeg)) {
        return finding;
    }
    let failures: Vec<String> = report
        .mjpeg_kinds
        .iter()
        .filter(|kind| **kind >= RESTART_TYPES)
        .map(|kind| format!("MJPEG of type {kind} to a listener that lists types 0 and 1 only"))
        .collect();
    let kinds: Vec<String> = report.mjpeg_kinds.iter().map(u8::to_string).collect();
    Finding::judged(
        failures,
        format!("MJPEG of type {} only", kinds.join(" and ")),
        vec![received_note(report)],
    )
}

/// BV-07: Constrained Baseline, level 4.0 or lower, 4:2:0 in 8 bits, at
/// 720p or 1080p.
pub fn check_sps(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::H264)) {
        return finding;
    }
    if report.sps.is_empty() {
        return Finding::inconclusive(if report.unparsed_sps > 0 {
            "no sequence parameter set the tester could read"
        } else {
            "no sequence parameter set in the stream"
        });
    }
    let mut failures = Vec::new();
    let mut notes = vec![received_note(report)];
    for sps in &report.sps {
        let (width, height) = sps.size();
        notes.push(format!(
            "sequence parameter set: profile_idc {}, constraint flags {:#04x}, level_idc {}, \
             {width} × {height}",
            sps.profile_idc, sps.constraints, sps.level_idc
        ));
        if !sps.is_constrained_baseline() {
            failures.push(format!(
                "profile_idc {} with constraint flags {:#04x}, not Constrained Baseline",
                sps.profile_idc, sps.constraints
            ));
        }
        if !sps.level_at_most_4() {
            failures.push(format!("level_idc {}, over level 4.0", sps.level_idc));
        }
        if !sps.is_420_8_bit() {
            failures.push(format!(
                "chroma_format_idc {} with {} and {} bit samples, not 4:2:0 in 8 bits",
                sps.chroma_format_idc, sps.bit_depth_luma, sps.bit_depth_chroma
            ));
        }
        let size = (width as u16, height as u16);
        if size != SIZE_720P && size != SIZE_1080P {
            failures.push(format!("pictures of {width} × {height}, not 720p or 1080p"));
        }
    }
    Finding::judged(
        failures,
        "Constrained Baseline at level 4.0 or lower, 4:2:0 in 8 bits, at 720p or 1080p",
        notes,
    )
}

/// The shortest capture that shows whether IDR pictures come once a
/// second: wherever the IDR pictures of a slower stream fall in it, one
/// gap is over a second.
pub const IDR_CAPTURE: Nanos = 2200 * MILLISECOND;

/// BV-08: parameter sets before every IDR picture, and an IDR picture at
/// least once a second.
pub fn check_idr(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::H264)) {
        return finding;
    }
    let (Some(first), Some(last)) = (report.frames.first(), report.frames.last()) else {
        return Finding::inconclusive("the stream the tester received holds no whole frame");
    };
    let (start, end) = (first.first_arrival, last.last_arrival);
    if end - start < SECOND {
        return Finding::inconclusive(format!(
            "the frames received span {:.0} ms, under the second an IDR picture must come in",
            tslan_cert_engine::milliseconds(end - start)
        ));
    }
    let idr: Vec<Nanos> = report
        .frames
        .iter()
        .filter(|frame| frame.idr)
        .map(|frame| frame.first_arrival)
        .collect();
    let mut bounds = vec![start];
    bounds.extend(&idr);
    bounds.push(end);
    let longest = bounds
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .max()
        .unwrap_or(0);
    let mut failures = problem_notes(&report.idr_without_parameter_sets);
    // Frames arrive spread over a frame period, so a gap may look that much
    // longer, and twice that for safety.
    let allowed = SECOND + 2 * FASTEST_PERIOD;
    if longest > allowed {
        failures.push(format!(
            "{:.0} ms without an IDR picture",
            tslan_cert_engine::milliseconds(longest)
        ));
    }
    let note = format!(
        "{} IDR pictures in {:.0} ms, at most {:.0} ms apart",
        idr.len(),
        tslan_cert_engine::milliseconds(end - start),
        tslan_cert_engine::milliseconds(longest)
    );
    Finding::judged(
        failures,
        "SPS and PPS before every IDR picture, and an IDR picture each second",
        vec![received_note(report), note],
    )
}

/// BV-09: BT.709 limited range described, or another colour described.
pub fn check_colour(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::H264)) {
        return finding;
    }
    if report.sps.is_empty() {
        return Finding::inconclusive("no sequence parameter set the tester could read");
    }
    let mut failures = Vec::new();
    let mut unknown = false;
    for sps in &report.sps {
        match (sps.colour, sps.full_range) {
            (Some(_), _) => {}
            (None, Some(true)) => failures.push(
                "the VUI says full range but does not describe the colour, which is then not \
                 BT.709 limited range"
                    .to_owned(),
            ),
            (None, _) => unknown = true,
        }
    }
    if failures.is_empty() && unknown {
        return Finding::new(
            Verdict::Inconclusive,
            "the VUI does not describe the colour, so only the picture shows whether it is \
             BT.709 limited range",
            vec![received_note(report)],
        );
    }
    let described: Vec<String> = report
        .sps
        .iter()
        .filter_map(|sps| sps.colour)
        .map(|(primaries, transfer, matrix)| {
            format!(
                "colour_primaries {primaries}, transfer_characteristics {transfer}, \
                 matrix_coefficients {matrix}"
            )
        })
        .collect();
    Finding::judged(
        failures,
        format!("the VUI describes the colour: {}", described.join("; ")),
        vec![received_note(report)],
    )
}

/// BV-10: AVTPDUs of at most 1500 octets.
pub fn check_avtpdu_size(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    Finding::judged(
        problem_notes(&report.oversize),
        format!(
            "every AVTPDU is at most {MOST_AVTPDU} octets, the longest {}",
            report.largest_avtpdu
        ),
        vec![received_note(report)],
    )
}

/// BV-11: MJPEG fragmented in order, the M bit, `tv` and the presentation
/// time in each frame's last AVTPDU only.
pub fn check_mjpeg_packets(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::Mjpeg)) {
        return finding;
    }
    if report.frames.is_empty() {
        return Finding::inconclusive("the stream the tester received holds no whole frame");
    }
    let mut failures = problem_notes(&report.fragmentation);
    failures.extend(problem_notes(&report.timestamps));
    Finding::judged(
        failures,
        format!(
            "{} frames fragmented in order, each marked and timed in its last AVTPDU only",
            report.frames.len()
        ),
        vec![received_note(report)],
    )
}

/// BV-12: H.264 in single NAL unit packets, STAP-A and FU-A, with the M
/// bit, `tv`, `ptv` and the timestamps where they belong.
pub fn check_h264_packets(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::H264)) {
        return finding;
    }
    if report.frames.is_empty() {
        return Finding::inconclusive("the stream the tester received holds no whole frame");
    }
    let mut failures = problem_notes(&report.forbidden_packets);
    failures.extend(problem_notes(&report.without_ptv));
    failures.extend(problem_notes(&report.fragmentation));
    failures.extend(problem_notes(&report.timestamps));
    let kinds: Vec<String> = report.packet_types.iter().map(u8::to_string).collect();
    Finding::judged(
        failures,
        format!(
            "{} access units in packets of types {}, marked and timed as RFC 6184 and IEEE \
             1722 say",
            report.frames.len(),
            kinds.join(", ")
        ),
        vec![received_note(report)],
    )
}

/// A stream's reservation: its TSpec's MaxFrameSize and
/// MaxIntervalFrames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    pub max_frame_size: usize,
    pub max_interval_frames: usize,
}

impl Reservation {
    /// The largest a video stream may reserve (BV-13).
    pub const LARGEST: Self = Self {
        max_frame_size: MOST_AVTPDU,
        max_interval_frames: 1,
    };
}

/// BV-14: no more AVTPDUs a Class B interval than the reservation allows,
/// and no frame larger than it carries in a frame period. `precise` says
/// whether the arrival times are the tester's hardware time stamps: on
/// software ones a burst may be the tester's own, so it cannot fail.
pub fn check_pacing(report: &VideoReport, reservation: Reservation, precise: bool) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let Some(period) = report.frame_period() else {
        return Finding::inconclusive("the stream's frames carry no times to give its frame rate");
    };
    let paced = media_video::pacing(&report.arrivals, reservation.max_interval_frames);
    let budget = media_video::frame_budget(
        period,
        reservation.max_frame_size,
        reservation.max_interval_frames,
    );
    let mut failures = Vec::new();
    let mut unclear = None;
    if paced.most_in_window > paced.allowed {
        let burst = format!(
            "{} AVTPDUs within {} Class B intervals, where the reservation allows {}",
            paced.most_in_window,
            media_video::PACING_WINDOW,
            paced.allowed
        );
        if precise {
            failures.push(burst);
        } else {
            unclear = Some(burst);
        }
    }
    let largest = report
        .frames
        .iter()
        .map(|frame| frame.octets)
        .max()
        .unwrap_or(0);
    if largest > budget {
        failures.push(format!(
            "a frame of {largest} octets, where the reservation carries {budget} in a frame \
             period"
        ));
    }
    let note = format!(
        "reservation of {} octets {} a Class B interval; at most {} AVTPDUs in {} intervals; \
         the largest frame {largest} octets of {budget}",
        reservation.max_frame_size,
        reservation.max_interval_frames,
        paced.most_in_window,
        media_video::PACING_WINDOW
    );
    if let Some(burst) = unclear
        && failures.is_empty()
    {
        return Finding::new(
            Verdict::Inconclusive,
            format!(
                "{burst}, seen on software time stamps, which cannot tell the DUT's bursts \
                 from the tester's"
            ),
            vec![received_note(report), note],
        );
    }
    Finding::judged(
        failures,
        "the stream keeps within its reservation in each interval and each frame",
        vec![received_note(report), note],
    )
}

/// How far a presentation time may stray from the rule before BV-15
/// fails: the tester's and the DUT's gPTP clocks, and arrival times.
pub const PRESENTATION_TOLERANCE: Nanos = 2 * MILLISECOND;

/// BV-15: each frame due a frame period and the max transit time after
/// its encoder has it. `offset` turns the tester's times into gPTP time.
pub fn check_presentation(report: &VideoReport, transit: Nanos, offset: Nanos) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let Some(period) = report.frame_period() else {
        return Finding::inconclusive("the stream's frames carry no presentation times");
    };
    let problems = media_video::presentation_problems(
        &report.frames,
        period,
        transit,
        PRESENTATION_TOLERANCE,
        offset,
    );
    let note = format!(
        "frame period {:.1} ms, max transit time {:.1} ms",
        tslan_cert_engine::milliseconds(period),
        tslan_cert_engine::milliseconds(transit)
    );
    Finding::judged(
        problems.into_iter().map(|problem| problem.note).collect(),
        "every frame is due a frame period and the max transit time after it is ready",
        vec![received_note(report), note],
    )
}

/// BV-16 on the wire: the stream's format is among those its
/// STREAM_OUTPUT lists.
pub fn check_wire_format(report: &VideoReport, listed: &[StreamFormat]) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let mut failures = Vec::new();
    for (kind, width, height) in &report.mjpeg_formats {
        let size = (*width, *height);
        if !lists_mjpeg(listed, size, &[*kind]) {
            failures.push(format!(
                "MJPEG of type {kind} at {}, which the STREAM_OUTPUT does not list",
                size_name(size)
            ));
        }
    }
    if report.codecs.contains(&CodecName::H264)
        && !listed.iter().any(|format| media_video::is_h264(*format))
    {
        failures.push("H.264, which the STREAM_OUTPUT does not list".to_owned());
    }
    Finding::judged(
        failures,
        "the stream's format is among those its STREAM_OUTPUT lists",
        vec![
            received_note(report),
            format!("the STREAM_OUTPUT lists {}", describe_video(listed)),
        ],
    )
}

/// BV-17 on the wire: a VIDEO_CLUSTER reports the stream's frame rate.
pub fn check_wire_rate(report: &VideoReport, rates: &[(u16, SamplingRate)]) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let Some(period) = report.frame_period() else {
        return Finding::inconclusive("the stream's frames carry no times to give its frame rate");
    };
    let sent = SECOND as f64 / period as f64;
    let matches = rates.iter().any(|(_, rate)| {
        let reported = media::sampling_rate_hertz(*rate);
        (reported - sent).abs() <= sent / 100.0
    });
    let reported: Vec<String> = rates
        .iter()
        .map(|(index, rate)| format!("VIDEO_CLUSTER {index} reports {}", rate_name(*rate)))
        .collect();
    let failures = if matches {
        Vec::new()
    } else {
        vec![format!(
            "the stream sends {sent:.2} frames a second, which no VIDEO_CLUSTER reports"
        )]
    };
    let mut notes = vec![received_note(report)];
    notes.extend(reported);
    Finding::judged(
        failures,
        format!("a VIDEO_CLUSTER reports the {sent:.2} frames a second the stream sends"),
        notes,
    )
}

/// BV-13: a video stream reserves at most one AVTPDU of up to 1500
/// octets a Class B interval.
pub fn check_reservation(declaration: &TalkerDeclaration) -> Finding {
    let mut failures = Vec::new();
    if usize::from(declaration.max_frame_size) > MOST_AVTPDU {
        failures.push(format!(
            "a MaxFrameSize of {} octets, over {MOST_AVTPDU}",
            declaration.max_frame_size
        ));
    }
    if declaration.max_interval_frames > 1 {
        failures.push(format!(
            "a MaxIntervalFrames of {}, over 1",
            declaration.max_interval_frames
        ));
    }
    Finding::judged(
        failures,
        format!(
            "it reserves {} AVTPDU of up to {} octets a Class B interval",
            declaration.max_interval_frames, declaration.max_frame_size
        ),
        vec![format!(
            "the Talker Advertise of stream {:#018x}: MaxFrameSize {}, MaxIntervalFrames {}",
            declaration.stream_id, declaration.max_frame_size, declaration.max_interval_frames
        )],
    )
}

/// BV-28: a talker lists H.264 as well as MJPEG, WARN where it does not.
pub fn check_h264_offered(model: &MediaModel, pics: &Pics) -> Finding {
    judge_video(
        model,
        pics,
        Some(Role::Talker),
        "the video stream outputs list H.264 beside MJPEG",
        |side| {
            let h264 = side
                .formats()
                .iter()
                .any(|format| media_video::is_h264(*format));
            (!h264)
                .then(|| format!("its {}s list no H.264", side.descriptor))
                .into_iter()
                .collect()
        },
    )
    .recommended()
}

/// BV-29: every H.264 sequence parameter set gives square pixels, or no
/// sample aspect ratio.
pub fn check_square_pixels(report: &VideoReport) -> Finding {
    if let Some(finding) = received(report, Some(CodecName::H264)) {
        return finding;
    }
    if report.sps.is_empty() {
        return Finding::inconclusive("no sequence parameter set the tester could read");
    }
    let mut failures = Vec::new();
    let mut notes = vec![received_note(report)];
    for sps in &report.sps {
        let shape = match sps.sample_aspect {
            None => "no sample aspect ratio".to_owned(),
            Some((0, 0)) => "a reserved aspect_ratio_idc".to_owned(),
            Some((width, height)) => format!("a sample aspect ratio of {width}:{height}"),
        };
        notes.push(format!("sequence parameter set: {shape}"));
        if !sps.square_pixels() {
            failures.push(format!(
                "a sequence parameter set gives {shape}, not square pixels"
            ));
        }
    }
    Finding::judged(
        failures,
        "every sequence parameter set gives square pixels, or no sample aspect ratio",
        notes,
    )
}

/// BV-30: a stream at 720p reserves AVTPDUs under 1500 octets, WARN where
/// it reserves the full 1500. NOT APPLICABLE to a stream at another size,
/// which [`combine`] passes over.
pub fn check_720p_reservation(
    report: &VideoReport,
    current_format: StreamFormat,
    declaration: &TalkerDeclaration,
) -> Finding {
    let size = if let Some(mjpeg) = mjpeg_format(current_format) {
        (u32::from(mjpeg.width), u32::from(mjpeg.height))
    } else {
        if let Some(finding) = received(report, Some(CodecName::H264)) {
            return finding;
        }
        let Some(sps) = report.sps.first() else {
            return Finding::inconclusive(
                "no sequence parameter set the tester could read, to give the picture size",
            );
        };
        sps.size()
    };
    let note = format!(
        "pictures of {} × {}; the Talker Advertise of stream {:#018x}: MaxFrameSize {}, \
         MaxIntervalFrames {}",
        size.0,
        size.1,
        declaration.stream_id,
        declaration.max_frame_size,
        declaration.max_interval_frames
    );
    if size != (u32::from(SIZE_720P.0), u32::from(SIZE_720P.1)) {
        return Finding::new(
            Verdict::NotApplicable,
            format!("sends {} × {}, not 720p", size.0, size.1),
            vec![note],
        );
    }
    let failures: Vec<String> = (usize::from(declaration.max_frame_size) >= MOST_AVTPDU)
        .then(|| {
            format!(
                "it reserves AVTPDUs of {} octets at 720p, not less than {MOST_AVTPDU}",
                declaration.max_frame_size
            )
        })
        .into_iter()
        .collect();
    Finding::judged(
        failures,
        format!(
            "it reserves AVTPDUs of {} octets at 720p",
            declaration.max_frame_size
        ),
        vec![note],
    )
    .recommended()
}

/// The stream outputs a wire test takes, by the codec of their current
/// format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outputs {
    Video,
    Mjpeg,
    H264,
}

impl Outputs {
    fn takes(self, stream: &MediaStream) -> bool {
        let format = stream.current_format;
        match self {
            Self::Video => mjpeg_format(format).is_some() || media_video::is_h264(format),
            Self::Mjpeg => mjpeg_format(format).is_some(),
            Self::H264 => media_video::is_h264(format),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Video => "MJPEG or H.264",
            Self::Mjpeg => "MJPEG",
            Self::H264 => "H.264",
        }
    }
}

/// What a wire check is given of one stream: what the tester read in it,
/// the capture, with the output and its Talker Advertise, the frame rates
/// the VIDEO_CLUSTERs report, where the test reads them, and whether the
/// arrival times are precise enough to judge bursts.
struct Taken<'a> {
    report: &'a VideoReport,
    capture: &'a Capture,
    rates: &'a [(u16, SamplingRate)],
    precise: bool,
}

/// One finding from the findings on several stream outputs, each named by
/// its output: FAIL if any failed, else INCONCLUSIVE if any was, else
/// WARN if any warned, else PASS. A NOT APPLICABLE finding, on an output
/// the check is not about, counts for nothing, and INCONCLUSIVE comes of
/// nothing else.
pub(crate) fn combine(findings: Vec<(String, Finding)>) -> Finding {
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    let mut inconclusive = None;
    let mut passed = Vec::new();
    let mut passed_over = Vec::new();
    for (label, finding) in findings {
        notes.extend(finding.notes.iter().map(|note| format!("{label}: {note}")));
        let summary = format!("{label}: {}", finding.summary);
        match finding.verdict {
            Verdict::Fail => failures.push(summary),
            Verdict::Warn => warnings.push(summary),
            Verdict::Pass => passed.push(summary),
            Verdict::NotApplicable => passed_over.push(summary),
            _ => {
                inconclusive.get_or_insert(summary);
            }
        }
    }
    if !failures.is_empty() {
        return Finding::judged(failures, String::new(), notes);
    }
    if let Some(summary) = inconclusive {
        return Finding::new(Verdict::Inconclusive, summary, notes);
    }
    if !warnings.is_empty() {
        return Finding::judged(warnings, String::new(), notes).recommended();
    }
    if passed.is_empty() && !passed_over.is_empty() {
        return Finding::new(Verdict::Inconclusive, passed_over.join("; "), notes);
    }
    Finding::judged(Vec::new(), passed.join("; "), notes)
}

/// Takes `duration` of the stream of each of the DUT's stream outputs
/// that `outputs` names, one after another, and checks each with `check`.
fn run_wire(
    harness: &mut dyn Harness,
    outputs: Outputs,
    duration: Nanos,
    with_rates: bool,
    check: &dyn Fn(&Taken) -> Finding,
) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, mut evidence) = match read_streams(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let chosen: Vec<MediaStream> = model
        .outputs
        .iter()
        .filter(|stream| outputs.takes(stream))
        .cloned()
        .collect();
    if chosen.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT has no stream output whose current format is {}",
                outputs.name()
            ),
            evidence,
        ));
    }
    let rates = if with_rates {
        match media::video_cluster_rates(&mut atdecc, harness, 0) {
            Ok(rates) => rates,
            Err(error) => {
                return Ok(Outcome::inconclusive(
                    format!("the frame rates of the DUT's VIDEO_CLUSTERs cannot be read: {error}"),
                    evidence,
                ));
            }
        }
    } else {
        Vec::new()
    };
    let mut findings = Vec::new();
    for output in &chosen {
        let capture = match capture_output(&mut atdecc, harness, output, duration, &mut evidence)? {
            Ok(capture) => capture,
            Err(outcome) => return Ok(outcome),
        };
        let report = media_video::check_video(&capture.pdus(media_video::SUBTYPE));
        let finding = check(&Taken {
            report: &report,
            capture: &capture,
            rates: &rates,
            precise: harness.precise_time_stamps(),
        });
        findings.push((output.label(), finding));
    }
    Ok(combine(findings).outcome(harness.now(), evidence))
}

fn run_wire_scan(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        check_wire_scan(taken.report)
    })
}

fn run_tables(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Mjpeg, CAPTURE, false, &|taken| {
        check_tables(taken.report)
    })
}

fn run_restart_types(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Mjpeg, CAPTURE, false, &|taken| {
        check_restart_types(taken.report)
    })
}

fn run_sps(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, false, &|taken| {
        check_sps(taken.report)
    })
}

fn run_idr(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, IDR_CAPTURE, false, &|taken| {
        check_idr(taken.report)
    })
}

fn run_colour(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, false, &|taken| {
        check_colour(taken.report)
    })
}

fn run_avtpdu_size(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        check_avtpdu_size(taken.report)
    })
}

fn run_mjpeg_packets(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Mjpeg, CAPTURE, false, &|taken| {
        check_mjpeg_packets(taken.report)
    })
}

fn run_h264_packets(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, false, &|taken| {
        check_h264_packets(taken.report)
    })
}

fn run_reservation(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        check_reservation(&taken.capture.declaration)
    })
}

fn run_pacing(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        let declaration = &taken.capture.declaration;
        check_pacing(
            taken.report,
            Reservation {
                max_frame_size: usize::from(declaration.max_frame_size),
                max_interval_frames: usize::from(declaration.max_interval_frames),
            },
            taken.precise,
        )
    })
}

fn run_square_pixels(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, false, &|taken| {
        check_square_pixels(taken.report)
    })
}

fn run_720p_reservation(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        check_720p_reservation(
            taken.report,
            taken.capture.output.current_format,
            &taken.capture.declaration,
        )
    })
}

fn run_wire_format(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, false, &|taken| {
        check_wire_format(taken.report, &taken.capture.output.formats)
    })
}

fn run_wire_rate(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::Video, CAPTURE, true, &|taken| {
        check_wire_rate(taken.report, taken.rates)
    })
}

/// Runs a check over the DUT's streams.
fn run_check(
    harness: &mut dyn Harness,
    pics: &Pics,
    check: Check,
) -> Result<Outcome, HarnessError> {
    let (_, model, evidence) = match read_streams(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    Ok(check(&model, pics).outcome(harness.now(), evidence))
}

fn run_class_b_flags(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_class_b_flags)
}

fn run_h264_offered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_h264_offered)
}

fn run_progressive(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_progressive)
}

fn run_mjpeg_offered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_mjpeg_offered)
}

fn run_720p_offered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_720p_offered)
}

fn run_offered_listed(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_offered_listed)
}

fn run_720p_accepted(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_720p_accepted)
}

fn run_accepted_listed(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_accepted_listed)
}

fn run_frame_rate(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, _, evidence) = match read_streams(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let rates = media::video_cluster_rates(&mut atdecc, harness, 0);
    Ok(check_frame_rate(&rates, pics).outcome(harness.now(), evidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atdecc::descriptor::DescriptorType;
    use tslan_cert_engine::media_video::{SIZE_1080P, h264_stream_format, mjpeg_stream_format};
    use tslan_cert_engine::pics::{PictureSize, ProfileClaim, VideoPics};

    fn both_sizes() -> BTreeSet<PictureSize> {
        [PictureSize::Hd720, PictureSize::Hd1080].into()
    }

    fn stream(input: bool, formats: Vec<StreamFormat>) -> MediaStream {
        MediaStream {
            descriptor_type: if input {
                DescriptorType::STREAM_INPUT
            } else {
                DescriptorType::STREAM_OUTPUT
            },
            index: 0,
            name: String::new(),
            flags: StreamFlags::CLASS_B,
            current_format: formats[0],
            formats,
        }
    }

    /// Both types at both sizes, and H.264.
    fn good() -> Vec<StreamFormat> {
        let mut formats = Vec::new();
        for size in [SIZE_720P, SIZE_1080P] {
            for kind in [0, 1] {
                formats.push(mjpeg_stream_format(kind, size));
            }
        }
        formats.push(h264_stream_format());
        formats
    }

    fn model(outputs: Vec<StreamFormat>, inputs: Vec<StreamFormat>) -> MediaModel {
        MediaModel {
            inputs: vec![stream(true, inputs)],
            outputs: vec![stream(false, outputs)],
            ..MediaModel::default()
        }
    }

    fn pics() -> Pics {
        Pics {
            profiles: vec![ProfileClaim {
                key: "video_basic".to_owned(),
                version: "1.0-draft".to_owned(),
            }],
            video: VideoPics {
                mjpeg_sizes: both_sizes(),
                h264: true,
                mjpeg_restart_markers: false,
                frame_rate: 30,
            },
            ..Pics::endpoint()
        }
    }

    const CHECKS: [(&str, Check); 8] = [
        ("BV-01", check_class_b_flags),
        ("BV-02", check_progressive),
        ("BV-03", check_mjpeg_offered),
        ("BV-06", check_720p_offered),
        ("BV-16", check_offered_listed),
        ("BV-20", check_720p_accepted),
        ("BV-27", check_accepted_listed),
        ("BV-28", check_h264_offered),
    ];

    fn failing(model: &MediaModel, pics: &Pics) -> Vec<&'static str> {
        CHECKS
            .iter()
            .filter(|(_, check)| check(model, pics).verdict != Verdict::Pass)
            .map(|(requirement, _)| *requirement)
            .collect()
    }

    fn only(formats: Vec<StreamFormat>, keep: impl Fn(&MjpegFormat) -> bool) -> Vec<StreamFormat> {
        formats
            .into_iter()
            .filter(|format| mjpeg_format(*format).is_none_or(|mjpeg| keep(&mjpeg)))
            .collect()
    }

    #[test]
    fn a_good_device_passes_every_check() {
        let model = model(good(), good());
        assert_eq!(failing(&model, &pics()), Vec::<&str>::new());
        let finding = check_720p_offered(&model, &pics());
        assert!(
            finding.notes[0].contains("MJPEG type 0 at 720p, MJPEG type 1 at 720p"),
            "{finding:?}"
        );
    }

    #[test]
    fn each_broken_device_fails_its_own_check_only() {
        let mut class_a = model(good(), good());
        class_a.inputs[0].flags = StreamFlags::CLASS_A;
        let mut interlaced = good();
        let mut octets = interlaced[0].0.to_be_bytes();
        octets[3] &= !0x80;
        interlaced.push(StreamFormat(u64::from_be_bytes(octets)));
        let restart_only: Vec<StreamFormat> = good()
            .into_iter()
            .map(|format| match mjpeg_format(format) {
                Some(mjpeg) => {
                    mjpeg_stream_format(mjpeg.kind + RESTART_TYPES, (mjpeg.width, mjpeg.height))
                }
                None => format,
            })
            .collect();
        let mut only_1080p = pics();
        only_1080p.video.mjpeg_sizes = [PictureSize::Hd1080].into();
        let mut without_h264 = pics();
        without_h264.video.h264 = false;
        let cases = [
            ("BV-01", class_a, pics()),
            ("BV-02", model(interlaced, good()), pics()),
            ("BV-03", model(restart_only, good()), pics()),
            (
                "BV-06",
                model(only(good(), |mjpeg| mjpeg.height == 1080), good()),
                only_1080p.clone(),
            ),
            (
                "BV-16",
                model(only(good(), |mjpeg| mjpeg.height == 720), good()),
                pics(),
            ),
            (
                "BV-20",
                model(good(), only(good(), |mjpeg| mjpeg.height == 1080)),
                only_1080p,
            ),
            (
                "BV-27",
                model(
                    good(),
                    only(good(), |mjpeg| mjpeg.height == 720 || mjpeg.kind == 1),
                ),
                pics(),
            ),
            (
                "BV-28",
                model(
                    good()
                        .into_iter()
                        .filter(|format| !media_video::is_h264(*format))
                        .collect(),
                    good(),
                ),
                without_h264.clone(),
            ),
        ];
        for (requirement, model, pics) in cases {
            assert_eq!(failing(&model, &pics), vec![requirement], "{requirement}");
        }
        let mjpeg_only = model(good()[..4].to_vec(), good());
        assert_eq!(
            check_h264_offered(&mjpeg_only, &without_h264).verdict,
            Verdict::Warn
        );
    }

    #[test]
    fn the_frame_rate_is_read_from_the_video_clusters() {
        let thirty = SamplingRate(30);
        let finding = check_frame_rate(&Ok(vec![(0, thirty)]), &pics());
        assert_eq!(finding.verdict, Verdict::Pass, "{finding:?}");
        assert_eq!(finding.summary, "VIDEO_CLUSTER 0 reports 30 fps");
        let mut sixty = pics();
        sixty.video.frame_rate = 60;
        assert_eq!(
            check_frame_rate(&Ok(vec![(0, thirty)]), &sixty).verdict,
            Verdict::Fail
        );
        assert_eq!(
            check_frame_rate(&Ok(Vec::new()), &pics()).verdict,
            Verdict::Fail
        );
        let refused = Err(AtdeccError::Refused {
            command: "GET_SAMPLING_RATE",
            status: AemStatus::NOT_IMPLEMENTED.0,
        });
        assert_eq!(check_frame_rate(&refused, &pics()).verdict, Verdict::Fail);
        assert_eq!(
            check_frame_rate(&Err(AtdeccError::NoResponse("GET_SAMPLING_RATE")), &pics()).verdict,
            Verdict::Inconclusive
        );
        // 29.97 with a pull of 1.
        let pulled = SamplingRate((1 << 29) | 30);
        assert_eq!(rate_name(pulled), "29.97 fps");
    }

    use tslan_cert_engine::media_video::{
        CLASS_B_TRANSIT, H264Packing, JpegPacking, SpsShape, VideoContent, VideoPlan, check_video,
        video_stream,
    };

    const STREAM: u64 = 0x0200_5e10_0001_0002;

    /// AVTPDUs with the times they arrived.
    type Captured = Vec<(Nanos, Vec<u8>)>;

    fn report_of(stream: &[(Nanos, Vec<u8>)]) -> VideoReport {
        let borrowed: Vec<(Nanos, &[u8])> = stream
            .iter()
            .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
            .collect();
        check_video(&borrowed)
    }

    /// Every format a good talker lists: both types and the restart types
    /// at both sizes, and H.264.
    fn listed() -> Vec<StreamFormat> {
        let mut formats = good();
        for size in [SIZE_720P, SIZE_1080P] {
            for kind in [RESTART_TYPES, RESTART_TYPES + 1] {
                formats.push(mjpeg_stream_format(kind, size));
            }
        }
        formats
    }

    /// The wire checks that do not pass on `stream`, by requirement.
    fn wire_failures(
        stream: &[(Nanos, Vec<u8>)],
        listed: &[StreamFormat],
        rate: u32,
    ) -> Vec<&'static str> {
        let report = report_of(stream);
        let rates = [(0, SamplingRate(rate))];
        let mut checks = vec![
            ("BV-02", check_wire_scan(&report)),
            ("BV-10", check_avtpdu_size(&report)),
            ("BV-14", check_pacing(&report, Reservation::LARGEST, true)),
            ("BV-15", check_presentation(&report, CLASS_B_TRANSIT, 0)),
            ("BV-16", check_wire_format(&report, listed)),
            ("BV-17", check_wire_rate(&report, &rates)),
        ];
        if report.codecs.contains(&CodecName::Mjpeg) {
            checks.push(("BV-04", check_tables(&report)));
            checks.push(("BV-05", check_restart_types(&report)));
            checks.push(("BV-11", check_mjpeg_packets(&report)));
        } else {
            checks.push(("BV-07", check_sps(&report)));
            checks.push(("BV-08", check_idr(&report)));
            checks.push(("BV-09", check_colour(&report)));
            checks.push(("BV-12", check_h264_packets(&report)));
            checks.push(("BV-29", check_square_pixels(&report)));
        }
        checks
            .into_iter()
            .filter(|(_, finding)| finding.verdict != Verdict::Pass)
            .map(|(requirement, _)| requirement)
            .collect()
    }

    fn mjpeg(change: impl Fn(&mut JpegPacking)) -> VideoPlan {
        let mut packing = JpegPacking::new(20_000);
        change(&mut packing);
        VideoPlan {
            content: VideoContent::Mjpeg(packing),
            ..VideoPlan::mjpeg(STREAM)
        }
    }

    /// 2.2 s of H.264, enough for BV-08.
    fn h264(shape: SpsShape, packing: H264Packing, idr_every: usize) -> VideoPlan {
        VideoPlan {
            content: VideoContent::H264 {
                shape,
                packing,
                idr_every,
                sets_each_idr: true,
                idr_octets: 12_000,
                picture_octets: 3_000,
            },
            frames: 66,
            ..VideoPlan::h264(STREAM)
        }
    }

    #[test]
    fn good_streams_pass_every_wire_check() {
        for plan in [
            VideoPlan::mjpeg(STREAM),
            h264(SpsShape::new(), H264Packing::SingleAndFuA, 30),
            h264(SpsShape::new(), H264Packing::StapA, 30),
        ] {
            let stream = video_stream(&plan);
            assert_eq!(
                wire_failures(&stream, &listed(), 30),
                Vec::<&str>::new(),
                "{plan:?}"
            );
        }
        let short = video_stream(&VideoPlan::h264(STREAM));
        assert_eq!(
            check_idr(&report_of(&short[..40])).verdict,
            Verdict::Inconclusive
        );
        assert_eq!(
            check_tables(&report_of(&short)).verdict,
            Verdict::Inconclusive
        );
        assert_eq!(
            check_wire_scan(&report_of(&[])).verdict,
            Verdict::Inconclusive
        );
    }

    #[test]
    fn each_broken_stream_fails_its_own_wire_check_only() {
        let tv_everywhere = {
            let mut stream = video_stream(&VideoPlan::mjpeg(STREAM));
            for (_, avtpdu) in &mut stream {
                avtpdu[1] |= 0x01;
            }
            stream
        };
        let only_720p: Vec<StreamFormat> = listed()
            .into_iter()
            .filter(|format| mjpeg_format(*format).is_none_or(|mjpeg| mjpeg.height == 720))
            .collect();
        let high = SpsShape {
            profile_idc: 100,
            constraints: 0,
            level_idc: 42,
            ..SpsShape::new()
        };
        let full_range = SpsShape {
            colour: false,
            full_range: true,
            ..SpsShape::new()
        };
        let anamorphic = SpsShape {
            sample_aspect: Some((4, 3)),
            ..SpsShape::new()
        };
        let cases: Vec<(&str, Captured, Vec<StreamFormat>, u32)> = vec![
            (
                "BV-02",
                video_stream(&VideoPlan {
                    fields: true,
                    ..VideoPlan::mjpeg(STREAM)
                }),
                listed(),
                30,
            ),
            (
                "BV-04",
                video_stream(&mjpeg(|packing| packing.q = 50)),
                listed(),
                30,
            ),
            (
                "BV-05",
                video_stream(&mjpeg(|packing| packing.kind = 65)),
                listed(),
                30,
            ),
            (
                "BV-07",
                video_stream(&h264(high, H264Packing::SingleAndFuA, 30)),
                listed(),
                30,
            ),
            (
                "BV-08",
                video_stream(&h264(SpsShape::new(), H264Packing::SingleAndFuA, 60)),
                listed(),
                30,
            ),
            (
                "BV-09",
                video_stream(&h264(full_range, H264Packing::SingleAndFuA, 30)),
                listed(),
                30,
            ),
            (
                "BV-10",
                video_stream(&mjpeg(|packing| packing.room = 1600)),
                listed(),
                30,
            ),
            ("BV-11", tv_everywhere, listed(), 30),
            (
                "BV-12",
                video_stream(&h264(SpsShape::new(), H264Packing::StapB, 30)),
                listed(),
                30,
            ),
            (
                "BV-14",
                video_stream(&VideoPlan {
                    spacing: 12_000,
                    ..VideoPlan::mjpeg(STREAM)
                }),
                listed(),
                30,
            ),
            (
                "BV-15",
                video_stream(&VideoPlan {
                    transit: 10 * MILLISECOND,
                    ..VideoPlan::mjpeg(STREAM)
                }),
                listed(),
                30,
            ),
            (
                "BV-16",
                video_stream(&mjpeg(|packing| packing.size = SIZE_1080P)),
                only_720p,
                30,
            ),
            (
                "BV-17",
                video_stream(&VideoPlan::mjpeg(STREAM)),
                listed(),
                25,
            ),
            (
                "BV-29",
                video_stream(&h264(anamorphic, H264Packing::SingleAndFuA, 30)),
                listed(),
                30,
            ),
        ];
        for (requirement, stream, listed, rate) in cases {
            assert_eq!(
                wire_failures(&stream, &listed, rate),
                vec![requirement],
                "{requirement}"
            );
        }
    }

    #[test]
    fn a_full_reservation_at_720p_warns() {
        let declaration = |max_frame_size| TalkerDeclaration {
            stream_id: STREAM,
            destination: ::atdecc::MacAddress([0x91, 0xe0, 0xf0, 0, 0, 1]),
            vlan_id: 2,
            max_frame_size,
            max_interval_frames: 1,
            priority: 2,
            rank: true,
            accumulated_latency: 50_000,
            failure: None,
            event: avb_mrp::Event::New,
        };
        let mjpeg = report_of(&video_stream(&VideoPlan::mjpeg(STREAM)));
        let at_720p = mjpeg_stream_format(1, SIZE_720P);
        let verdict = |report: &VideoReport, format, size| {
            check_720p_reservation(report, format, &declaration(size)).verdict
        };
        assert_eq!(verdict(&mjpeg, at_720p, 1000), Verdict::Pass);
        assert_eq!(verdict(&mjpeg, at_720p, 1500), Verdict::Warn);
        let at_1080p = mjpeg_stream_format(1, SIZE_1080P);
        assert_eq!(verdict(&mjpeg, at_1080p, 1500), Verdict::NotApplicable);
        let h264 = report_of(&video_stream(&VideoPlan::h264(STREAM)));
        assert_eq!(verdict(&h264, h264_stream_format(), 1500), Verdict::Warn);
        let finding = |verdict| Finding::new(verdict, "", Vec::new());
        let combined = |verdicts: &[Verdict]| {
            combine(
                verdicts
                    .iter()
                    .map(|verdict| ("output".to_owned(), finding(*verdict)))
                    .collect(),
            )
            .verdict
        };
        assert_eq!(
            combined(&[Verdict::NotApplicable, Verdict::Pass]),
            Verdict::Pass
        );
        assert_eq!(
            combined(&[Verdict::NotApplicable, Verdict::Warn]),
            Verdict::Warn
        );
        assert_eq!(combined(&[Verdict::Warn, Verdict::Fail]), Verdict::Fail);
        assert_eq!(combined(&[Verdict::NotApplicable]), Verdict::Inconclusive);
    }

    #[test]
    fn software_time_stamps_leave_a_burst_unjudged() {
        let bursty = report_of(&video_stream(&VideoPlan {
            spacing: 12_000,
            ..VideoPlan::mjpeg(STREAM)
        }));
        assert_eq!(
            check_pacing(&bursty, Reservation::LARGEST, true).verdict,
            Verdict::Fail
        );
        assert_eq!(
            check_pacing(&bursty, Reservation::LARGEST, false).verdict,
            Verdict::Inconclusive
        );
        // A frame too large for the reservation fails on any time stamps.
        // 133 intervals of 100 octets, for frames of 20000.
        let small = Reservation {
            max_frame_size: 100,
            max_interval_frames: 1,
        };
        let steady = report_of(&video_stream(&VideoPlan::mjpeg(STREAM)));
        assert_eq!(check_pacing(&steady, small, false).verdict, Verdict::Fail);
    }

    #[test]
    fn a_talker_that_advertises_only_when_probed_is_taken() {
        use tslan_cert_engine::pics::Advertise;
        use tslan_cert_engine::sim::{SimConfig, SimHarness};
        let mut pics = tslan_faulty_dut::sample_pics()
            .into_iter()
            .find(|pics| pics.claims("video_basic") && pics.has_role(Role::Talker))
            .expect("the video talker sample");
        pics.streams.advertise = Advertise::WhenProbed;
        let device = tslan_faulty_dut::device(&pics, None, false);
        let mut harness = SimHarness::new(device, SimConfig::default());
        let case = TESTS
            .iter()
            .find(|case| case.id == "BV-10.1")
            .expect("BV-10.1");
        let test_run = crate::run(case, &mut harness, &pics);
        assert_eq!(
            test_run.outcome.verdict,
            Verdict::Pass,
            "{}",
            test_run.outcome.summary
        );
    }

    #[test]
    fn the_tests_apply_to_the_roles_claimed() {
        assert!(video_endpoints(&Pics::endpoint()).is_some());
        let mut listener = pics();
        listener.roles = [Role::Listener].into();
        assert!(video_talkers(&listener).is_some());
        assert!(video_listeners(&listener).is_none());
    }
}
