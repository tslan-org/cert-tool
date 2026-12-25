//! The Extended Video Profile's tests of H.264 in the Main and High
//! profiles (§1.2, and the H.264 control of §5).
//!
//! The wire tests take each of the DUT's H.264 stream outputs in turn and
//! judge those whose sequence parameter set says Main or High. The Basic
//! Video tests judge what §1.2 leaves as it is there.

use std::collections::BTreeSet;

use atdecc::DescriptorType;
use atdecc::control::ValueType;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::entity_model;
use tslan_cert_engine::h264::{
    Counted, LevelLimits, burst, fullest_buffer, interval_frames_for, picture_budget,
};
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_video::{
    self, CLASS_B_INTERVAL, MOST_AVTPDU, Sps, VideoReport, is_h264, size_name,
};
use tslan_cert_engine::pics::SrClass;
use tslan_cert_engine::srp::{TalkerDeclaration, class_domain, class_interval};
use tslan_cert_engine::video_extended::{
    H264_PROFILE_LEVEL, HIGH, HIGHEST_LEVEL, MAIN, StreamControl, controls, h264_option,
};
use tslan_cert_engine::video_limits::{LinkRow, level_name};
use tslan_cert_engine::{Evidence, Harness, HarnessError, Nanos, Outcome, Verdict};

use crate::audio::{CAPTURE, Finding, capture_output};
use crate::media_model::Parts;
use crate::video::{
    IDR_CAPTURE, Outputs, Reservation, Taken, nominal_rate, picture_size, received_note, run_wire,
};
use crate::video_extended::{extended_talkers, main_or_high};
use crate::video_listeners::H264_HEADER;
use crate::video_model::{VideoModel, link_row, read_video};
use crate::{Observes, Pics, Role, TestCase};

pub const TESTS: &[TestCase] = &[
    TestCase {
        id: "EV-27.1",
        requirement: "EV-27",
        title: "Main or High H.264 within its level",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that each sequence parameter set in the Main \
            or High profile says level 6.2 or lower, 4:2:0 with 8 bits and whole frames, and that \
            the level takes its picture size, and its frame rate by the VIDEO_CLUSTER or the \
            pictures that come, whichever is higher.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: main_or_high_talkers,
        ports: 1,
        run: run_level,
    },
    TestCase {
        id: "EV-29.1",
        requirement: "EV-29",
        title: "Main or High H.264 reservation and rate",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, \
            through MSRP, takes 2.2 s of it, and checks each in the Main or High profile: a \
            MaxFrameSize of at most 1500 octets, a reservation that carries the bit rate its HRD \
            parameters state, if any, and in a Class B interval takes at most 1 AVTPDU at \
            100 Mb/s, 4 at 1 Gb/s and 8 from 2.5 Gb/s, or 1 at 720p or smaller at up to 30 \
            frames a second, no more AVTPDUs in a class interval than \
            MaxIntervalFrames, no picture larger than the reservation carries in a frame period, \
            and every NAL unit counted, a bit rate and buffer within those of its profile and \
            level.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: main_or_high_talkers,
        ports: 1,
        run: run_reservation,
    },
    TestCase {
        id: "EV-31.1",
        requirement: "EV-31",
        title: "H.264 control of profile and level",
        purpose: "Reads the CONTROLs of type 0x8C1F6436C1000004 and checks that each is a \
            CONTROL_SELECTOR_UINT16 for an H.264 stream with options in the Main or High profile \
            at level 6.2 or lower. Takes 1 s of each of a talker's H.264 streams, and checks that \
            the control of one in the Main or High profile lists the profile and level it sends \
            and has them as its current value. A listener's control is read-only, with one option \
            for each profile and the greatest value as its current one.",
        observes: Observes::WireAndManagement,
        duration_seconds: 5,
        applies: main_or_high,
        ports: 1,
        run: run_control,
    },
    TestCase {
        id: "EV-36.1",
        requirement: "EV-36",
        title: "H.264 offered in Main or High",
        purpose: "Checks that a stream output of the DUT lists H.264 and has an H.264 control \
            whose options have the Main or the High profile. The profile recommends it without \
            requiring it, so a talker without gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: extended_talkers,
        ports: 1,
        run: run_offered,
    },
    TestCase {
        id: "EV-37.1",
        requirement: "EV-37",
        title: "No B pictures sent",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that no slice of one in the Main or High \
            profile has a slice_type of 1 or 6. The profile only recommends it, so B pictures \
            give WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: main_or_high_talkers,
        ports: 1,
        run: run_b_pictures,
    },
    TestCase {
        id: "EV-38.1",
        requirement: "EV-38",
        title: "No wider reservation than the bit rate needs",
        purpose: "Joins the stream of each of the DUT's H.264 stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that the MaxIntervalFrames of each in the \
            Main or High profile is no higher than the bit rate needs that its sequence parameter \
            set states in HRD parameters. Without them it compares with the highest rate of the \
            level, and is INCONCLUSIVE within that. The profile only recommends it, so a wider \
            reservation gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: main_or_high_talkers,
        ports: 1,
        run: run_spare_reservation,
    },
];

/// A test for talkers that offer H.264 in the Main or High profile.
fn main_or_high_talkers(pics: &Pics) -> Option<&'static str> {
    main_or_high(pics).or_else(|| extended_talkers(pics))
}

/// "High level 6.0", or the number of another profile.
fn describe(profile_idc: u8, level_idc: u8) -> String {
    let level = level_name(level_idc);
    match profile_idc {
        MAIN => format!("Main level {level}"),
        HIGH => format!("High level {level}"),
        other => format!("profile_idc {other} level {level}"),
    }
}

/// An option's profile_idc and level_idc.
fn describe_option(option: u16) -> String {
    let [profile_idc, level_idc] = option.to_be_bytes();
    describe(profile_idc, level_idc)
}

/// The sequence parameter sets in the Main or High profile, or the finding
/// for a stream with none.
fn main_or_high_sets(report: &VideoReport) -> Result<Vec<&Sps>, Finding> {
    let sets: Vec<&Sps> = report
        .sps
        .iter()
        .filter(|sps| sps.is_main_or_high())
        .collect();
    if !sets.is_empty() {
        return Ok(sets);
    }
    Err(if report.units == 0 {
        Finding::inconclusive("the tester received no CVF AVTPDU of the DUT's stream")
    } else if report.sps.is_empty() {
        Finding::inconclusive("no sequence parameter set the tester could read")
    } else {
        Finding::new(
            Verdict::NotApplicable,
            "sends no H.264 in the Main or High profile",
            vec![received_note(report)],
        )
    })
}

/// EV-27: the level, the sampling and whole frames, and a picture size and
/// frame rate that the level takes.
pub fn check_level(report: &VideoReport, cluster_rate: Option<u32>) -> Finding {
    let sets = match main_or_high_sets(report) {
        Ok(sets) => sets,
        Err(finding) => return finding,
    };
    let rate = report.frame_period().map(nominal_rate).max(cluster_rate);
    let mut failures = Vec::new();
    let mut notes = vec![received_note(report)];
    for sps in sets {
        let (width, height) = sps.size();
        let name = describe(sps.profile_idc, sps.level_idc);
        let rate_text = rate.map_or("an unknown rate".to_owned(), |rate| format!("{rate} fps"));
        notes.push(format!(
            "sequence parameter set: {name}, {width} × {height} in {} × {} macroblocks, at \
             {rate_text}",
            sps.macroblocks.0, sps.macroblocks.1
        ));
        if !sps.is_420_8_bit() {
            failures.push(format!(
                "chroma_format_idc {} with {} and {} bit samples, not 4:2:0 in 8 bits",
                sps.chroma_format_idc, sps.bit_depth_luma, sps.bit_depth_chroma
            ));
        }
        if !sps.frame_mbs_only {
            failures.push("a sequence parameter set codes fields, not whole frames".to_owned());
        }
        if sps.level_idc > HIGHEST_LEVEL {
            failures.push(format!("{name}, over level {}", level_name(HIGHEST_LEVEL)));
            continue;
        }
        let limits = LevelLimits::of(sps.profile_idc, sps.constraints, sps.level_idc);
        let Some(limits) = limits else {
            failures.push(format!(
                "a level_idc of {}, which is no level",
                sps.level_idc
            ));
            continue;
        };
        if !limits.takes_frame(sps.macroblocks) {
            failures.push(format!(
                "{name} for {width} × {height}, over the {} macroblocks of its largest frame",
                limits.macroblocks_a_frame
            ));
        } else if let Some(rate) = rate
            && !limits.takes_rate(sps.macroblocks, rate)
        {
            failures.push(format!(
                "{name} for {width} × {height} at {rate} fps, over its {} macroblocks a second",
                limits.macroblocks_a_second
            ));
        }
    }
    if failures.is_empty() && rate.is_none() {
        return Finding::new(
            Verdict::Inconclusive,
            "neither the VIDEO_CLUSTER nor the pictures give the frame rate",
            notes,
        );
    }
    Finding::judged(
        failures,
        "its level takes its picture size and frame rate, in 4:2:0 with 8 bits",
        notes,
    )
}

fn run_level(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, None, &|taken| {
        check_level(taken.report, taken.cluster_rate)
    })
}

/// The class a Talker Advertise's priority gives, or Class B for another
/// priority.
fn class_of(declaration: &TalkerDeclaration) -> SrClass {
    if declaration.priority == class_domain(SrClass::A).priority {
        SrClass::A
    } else {
        SrClass::B
    }
}

/// The highest bit rate of a stream, and whether its HRD states it or its
/// level allows it.
///
/// The rate is that of every NAL unit, as the AVTPDUs carry them all: 1.2
/// times that of the slices (H.264, Table A-2), where an HRD gives only it.
fn highest_rate(sps: &Sps, limits: &LevelLimits) -> (u64, bool) {
    let most = limits.bits_a_second(sps.profile_idc, Counted::EveryNal);
    let of_slices = sps.rest.vcl_hrd.map(|hrd| hrd.bit_rate * 6 / 5);
    let stated = sps.rest.nal_hrd.map(|hrd| hrd.bit_rate).or(of_slices);
    match stated {
        Some(stated) if stated <= most => (stated, true),
        _ => (most, false),
    }
}

/// The AVTPDUs a class interval needs for `rate`, each taken to carry as
/// much as this stream's do.
fn frames_needed(report: &VideoReport, rate: u64, interval: Nanos) -> u64 {
    let carried: usize = report.nal_octets.iter().map(|(_, octets)| octets).sum();
    interval_frames_for(rate, carried / report.units.max(1), interval)
}

/// EV-29: the reservation and its limit on a link of `row`, the pace, the
/// size of each picture, and the bit rate of the level.
pub fn check_high_reservation(
    report: &VideoReport,
    declaration: &TalkerDeclaration,
    row: LinkRow,
    precise: bool,
) -> Finding {
    let sets = match main_or_high_sets(report) {
        Ok(sets) => sets,
        Err(finding) => return finding,
    };
    let Some(period) = report.frame_period() else {
        return Finding::inconclusive("the stream's frames carry no times to give its frame rate");
    };
    let class = class_of(declaration);
    let interval = class_interval(class);
    let made = Reservation::of(declaration);
    let mut failures = Vec::new();
    let mut notes = vec![
        received_note(report),
        format!(
            "the Talker Advertise of stream {:#018x}, in Class {class:?}: MaxFrameSize {}, \
             MaxIntervalFrames {}",
            declaration.stream_id, declaration.max_frame_size, declaration.max_interval_frames
        ),
    ];
    if made.max_frame_size > MOST_AVTPDU {
        failures.push(format!(
            "a MaxFrameSize of {} octets, over {MOST_AVTPDU}",
            made.max_frame_size
        ));
    }
    let in_class_b = made.max_interval_frames * (CLASS_B_INTERVAL / interval) as usize;
    let rate = nominal_rate(period);
    let (most, picture) = match picture_size(report) {
        Some(size) => (
            row.interval_frames_for(size, rate),
            format!("{} at {rate} fps", size_name(size)),
        ),
        None => (row.most_interval_frames(), "a stream".to_owned()),
    };
    if in_class_b > usize::from(most) {
        failures.push(format!(
            "{in_class_b} AVTPDUs reserved in a Class B interval, over the {most} for {picture} \
             on a {} link",
            row.name()
        ));
    }
    for sps in sets {
        let name = describe(sps.profile_idc, sps.level_idc);
        let limits = LevelLimits::of(sps.profile_idc, sps.constraints, sps.level_idc);
        let Some(limits) = limits else {
            notes.push(format!("{name} is no level, so its bit rate is not judged"));
            continue;
        };
        if let (stated, true) = highest_rate(sps, &limits) {
            let room = made.max_frame_size.saturating_sub(H264_HEADER);
            let least = interval_frames_for(stated, room, interval);
            if (made.max_interval_frames as u64) < least {
                failures.push(format!(
                    "a MaxIntervalFrames of {}, where the {:.1} Mb/s of its HRD take {least} at \
                     least",
                    made.max_interval_frames,
                    stated as f64 / 1e6
                ));
            }
        }
        let rates = [
            (sps.rest.nal_hrd, Counted::EveryNal, "NAL"),
            (sps.rest.vcl_hrd, Counted::Slices, "VCL"),
        ];
        for (hrd, counted, kind) in rates {
            let most = limits.bits_a_second(sps.profile_idc, counted);
            if let Some(hrd) = hrd
                && hrd.bit_rate > most
            {
                failures.push(format!(
                    "its {kind} HRD states {} bits a second, over the {most} of {name}",
                    hrd.bit_rate
                ));
            }
        }
        let rate = limits.bits_a_second(sps.profile_idc, Counted::EveryNal);
        let buffer = limits.buffer_bits(sps.profile_idc, Counted::EveryNal);
        let fullest = fullest_buffer(&report.nal_octets, rate);
        notes.push(format!(
            "at {rate} bits a second, the most of {name}, its NAL units fill {fullest} of a \
             buffer of {buffer} bits"
        ));
        if fullest > buffer {
            failures.push(format!(
                "NAL units over the bit rate of {name}: {fullest} bits more than {rate} a second \
                 carries, where its buffer holds {buffer}"
            ));
        }
    }
    let budget = picture_budget(
        period,
        made.max_frame_size,
        made.max_interval_frames,
        interval,
    );
    let largest = report.frames.iter().map(|frame| frame.octets).max();
    let largest = largest.unwrap_or(0);
    notes.push(format!(
        "the largest picture takes {largest} of the {budget} octets reserved in a frame period"
    ));
    if largest > budget {
        failures.push(format!(
            "a picture of {largest} octets, where the reservation carries {budget} in a frame \
             period"
        ));
    }
    if let Some(found) = burst(&report.arrivals, made.max_interval_frames, interval) {
        let text = format!(
            "{} AVTPDUs within {} µs, where the reservation allows {} wherever the class intervals \
             begin",
            found.frames,
            found.intervals as Nanos * interval / 1_000,
            found.allowed
        );
        if precise {
            failures.push(text);
        } else if failures.is_empty() {
            return Finding::new(
                Verdict::Inconclusive,
                format!(
                    "{text}, seen on software time stamps, which cannot tell the DUT's bursts \
                     from the tester's"
                ),
                notes,
            );
        }
    }
    Finding::judged(
        failures,
        "it keeps within its reservation and the bit rate of its level",
        notes,
    )
}

fn run_reservation(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let row = match link_row(harness, pics) {
        Ok((_, row)) => row,
        Err(outcome) => return Ok(outcome),
    };
    run_wire(
        harness,
        Outputs::H264,
        IDR_CAPTURE,
        None,
        &|taken: &Taken| {
            check_high_reservation(taken.report, &taken.capture.declaration, row, taken.precise)
        },
    )
}

/// EV-38: no more AVTPDUs reserved than the highest bit rate needs, WARN
/// where there are more.
pub fn check_spare_reservation(report: &VideoReport, declaration: &TalkerDeclaration) -> Finding {
    let sets = match main_or_high_sets(report) {
        Ok(sets) => sets,
        Err(finding) => return finding,
    };
    let interval = class_interval(class_of(declaration));
    let reserved = u64::from(declaration.max_interval_frames);
    let mut notes = vec![received_note(report)];
    let mut most_needed = 0;
    let mut all_stated = true;
    for sps in sets {
        let limits = LevelLimits::of(sps.profile_idc, sps.constraints, sps.level_idc);
        let Some(limits) = limits else {
            return Finding::inconclusive(format!(
                "{} is no level, so its highest bit rate is unknown",
                describe(sps.profile_idc, sps.level_idc)
            ));
        };
        let (rate, stated) = highest_rate(sps, &limits);
        let needed = frames_needed(report, rate, interval);
        notes.push(format!(
            "the {:.1} Mb/s of {} take {needed} AVTPDUs in a class interval, and it reserves \
             {reserved}",
            rate as f64 / 1e6,
            if stated {
                "its HRD".to_owned()
            } else {
                format!("level {}", level_name(sps.level_idc))
            }
        ));
        most_needed = most_needed.max(needed);
        all_stated &= stated;
    }
    if reserved <= most_needed && !all_stated {
        return Finding::new(
            Verdict::Inconclusive,
            "its sequence parameter set states no bit rate, so whether it reserves more than it \
             needs cannot be seen",
            notes,
        );
    }
    let failures = (reserved > most_needed)
        .then(|| {
            format!("a MaxIntervalFrames of {reserved}, where its bit rate needs {most_needed}")
        })
        .into_iter()
        .collect();
    Finding::judged(
        failures,
        "it reserves no more than its highest bit rate needs",
        notes,
    )
    .recommended()
}

fn run_spare_reservation(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, None, &|taken: &Taken| {
        check_spare_reservation(taken.report, &taken.capture.declaration)
    })
}

/// EV-37: no B slice, WARN where there is one.
pub fn check_b_pictures(report: &VideoReport) -> Finding {
    let sets = match main_or_high_sets(report) {
        Ok(sets) => sets,
        Err(finding) => return finding,
    };
    let kinds: Vec<String> = report.slice_types.iter().map(u8::to_string).collect();
    let mut notes = vec![
        received_note(report),
        format!("slices of slice_type {}", kinds.join(", ")),
    ];
    let reordered = sets
        .iter()
        .filter_map(|sps| sps.rest.max_num_reorder_frames);
    notes.extend(reordered.map(|frames| format!("the VUI has max_num_reorder_frames {frames}")));
    if report.slice_types.is_empty() {
        return Finding::new(
            Verdict::Inconclusive,
            "the tester could read no slice",
            notes,
        );
    }
    let failures = (report.b_pictures > 0)
        .then(|| {
            format!(
                "{} of {} pictures are B pictures, which a listener has to put in order",
                report.b_pictures,
                report.frames.len()
            )
        })
        .into_iter()
        .collect();
    Finding::judged(failures, "no slice is of a B picture", notes).recommended()
}

fn run_b_pictures(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_wire(harness, Outputs::H264, CAPTURE, None, &|taken| {
        check_b_pictures(taken.report)
    })
}

/// The DUT's streams, and its H.264 controls.
struct Controlled {
    model: VideoModel,
    controls: Vec<StreamControl>,
}

fn read_controls(
    harness: &mut dyn Harness,
) -> Result<(Atdecc, Controlled, Vec<Evidence>), Outcome> {
    let (mut atdecc, model, mut evidence) = read_video(harness)?;
    match entity_model::read_model(&mut atdecc, harness, 0) {
        Ok(entity) => {
            let found = controls(&entity, model.streams.configuration, H264_PROFILE_LEVEL);
            evidence.push(Evidence {
                time: harness.now(),
                note: format!("CONTROLs for H.264: {}", found.len()),
            });
            let controls = found;
            Ok((atdecc, Controlled { model, controls }, evidence))
        }
        Err(error) => Err(Outcome::inconclusive(
            format!("the DUT's CONTROLs cannot be read: {error}"),
            evidence,
        )),
    }
}

/// "CONTROL 2, for STREAM_OUTPUT 3".
fn label(control: &StreamControl) -> String {
    let (stream_type, index) = control.stream;
    let stream = match stream_type {
        DescriptorType::STREAM_OUTPUT => "STREAM_OUTPUT".to_owned(),
        DescriptorType::STREAM_INPUT => "STREAM_INPUT".to_owned(),
        other => format!("a descriptor of type {:#06x}, index", other.0),
    };
    format!("CONTROL {}, for {stream} {index}", control.index)
}

/// The control's options in the Main and High profiles. Those of
/// Constrained Baseline, which the profile does not mention, are left out.
fn main_and_high(control: &StreamControl) -> Vec<u16> {
    let is_either = |option: &u16| matches!(option.to_be_bytes()[0], MAIN | HIGH);
    control.options.iter().copied().filter(is_either).collect()
}

/// What is wrong with a control whichever side it is on, `streams` those of
/// the DUT.
fn control_failures(control: &StreamControl, streams: &[&MediaStream]) -> Vec<String> {
    const BASELINE: u8 = 66;
    let label = label(control);
    let mut failures = Vec::new();
    if control.value_type != ValueType::SELECTOR_UINT16 {
        failures.push(format!(
            "{label} has the control_value_type {:#06x}, not CONTROL_SELECTOR_UINT16",
            control.value_type.0
        ));
        return failures;
    }
    let (stream_type, index) = control.stream;
    let h264 = streams.iter().any(|stream| {
        (stream.descriptor_type, stream.index) == (stream_type, index)
            && stream.formats.iter().any(|format| is_h264(*format))
    });
    if !h264 {
        failures.push(format!("{label}, which is no stream that lists H.264"));
    }
    if main_and_high(control).is_empty() {
        failures.push(format!(
            "{label}, has no option in the Main or High profile"
        ));
    }
    for option in &control.options {
        let [profile_idc, level_idc] = option.to_be_bytes();
        let allowed = level_idc <= HIGHEST_LEVEL
            && LevelLimits::of(profile_idc, 0, level_idc).is_some()
            && matches!(profile_idc, MAIN | HIGH);
        if profile_idc != BASELINE && !allowed {
            failures.push(format!(
                "{label}, has the option {option:#06x}, which is neither Main nor High at a \
                 level up to {}",
                level_name(HIGHEST_LEVEL)
            ));
        }
    }
    match control.current {
        Some(current) if control.options.contains(&current) => {}
        Some(current) => failures.push(format!(
            "{label}, has the current value {current:#06x}, which is not among its options"
        )),
        None => failures.push(format!("{label}, has no current value")),
    }
    failures
}

/// What is wrong with a listener's control beyond that: not read-only, a
/// profile listed twice, or a current value under the greatest option.
fn listener_failures(control: &StreamControl) -> Vec<String> {
    let label = label(control);
    let mut failures = Vec::new();
    if !control.read_only {
        failures.push(format!("{label}, is not read-only on a listener"));
    }
    let options = main_and_high(control);
    for profile_idc in [MAIN, HIGH] {
        let count = options
            .iter()
            .filter(|option| option.to_be_bytes()[0] == profile_idc)
            .count();
        if count > 1 {
            let name = if profile_idc == MAIN { "Main" } else { "High" };
            failures.push(format!(
                "{label}, lists {count} levels of the {name} profile, not the highest alone"
            ));
        }
    }
    if let Some(current) = control.current
        && options.iter().max() != Some(&current)
    {
        failures.push(format!(
            "{label}, has the current value {}, which is not the greatest it lists",
            describe_option(current)
        ));
    }
    failures
}

/// EV-31 for one of a talker's streams: its control lists what it sends,
/// and has it as its current value.
fn check_sent(report: &VideoReport, stream: &MediaStream, controls: &[StreamControl]) -> Finding {
    let sets = match main_or_high_sets(report) {
        Ok(sets) => sets,
        Err(finding) => return finding,
    };
    let own: Vec<&StreamControl> = controls
        .iter()
        .filter(|control| control.stream == (stream.descriptor_type, stream.index))
        .collect();
    let sent: BTreeSet<u16> = sets
        .iter()
        .map(|sps| h264_option(sps.profile_idc, sps.level_idc))
        .collect();
    let mut failures = Vec::new();
    let names: Vec<String> = sent.iter().map(|option| describe_option(*option)).collect();
    let names = names.join(" and ");
    if own.is_empty() {
        failures.push(format!("it sends {names} and has no H.264 control"));
    }
    for control in own {
        let label = label(control);
        for option in &sent {
            if !control.options.contains(option) {
                failures.push(format!(
                    "{label}, does not list {}, which the stream sends",
                    describe_option(*option)
                ));
            }
        }
        if let Some(current) = control.current
            && !sent.contains(&current)
        {
            failures.push(format!(
                "{label}, has the current value {}, and the stream sends {names}",
                describe_option(current)
            ));
        }
    }
    Finding::judged(
        failures,
        format!("its control lists {names}, which it sends"),
        vec![received_note(report)],
    )
}

/// EV-31 in what the descriptors say, for the roles the PICS gives.
fn check_controls(found: &Controlled, pics: &Pics) -> Parts {
    let mut parts = Parts::default();
    let streams = &found.model.streams;
    let all: Vec<&MediaStream> = streams.outputs.iter().chain(&streams.inputs).collect();
    for control in &found.controls {
        let options: Vec<String> = control
            .options
            .iter()
            .map(|option| describe_option(*option))
            .collect();
        parts.notes.push(format!(
            "{}: {}, current value {}{}",
            label(control),
            options.join(", "),
            control.current.map_or("none".to_owned(), describe_option),
            if control.read_only { ", read-only" } else { "" }
        ));
        parts.failures.extend(control_failures(control, &all));
        if control.stream.0 == DescriptorType::STREAM_INPUT {
            parts.failures.extend(listener_failures(control));
        }
    }
    for (role, stream_type, side) in [
        (Role::Talker, DescriptorType::STREAM_OUTPUT, "output"),
        (Role::Listener, DescriptorType::STREAM_INPUT, "input"),
    ] {
        let has = found
            .controls
            .iter()
            .any(|control| control.stream.0 == stream_type);
        if pics.has_role(role) && !has {
            parts.failures.push(format!(
                "no CONTROL of type {:#018x} is for a stream {side}",
                H264_PROFILE_LEVEL.0
            ));
        }
    }
    parts
}

fn run_control(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, mut found, mut evidence) = match read_controls(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let mut parts = check_controls(&found, pics);
    let outputs = found.model.streams.outputs.clone();
    let sends =
        |output: &&MediaStream| pics.has_role(Role::Talker) && is_h264(output.current_format);
    let mut judged = false;
    for output in outputs.iter().filter(sends) {
        let taken = capture_output(&mut atdecc, harness, output, CAPTURE, &mut evidence)?;
        let capture = match taken {
            Ok(capture) => capture,
            Err(outcome) => return Ok(outcome),
        };
        for control in &mut found.controls {
            if control.stream != (output.descriptor_type, output.index) {
                continue;
            }
            // The descriptor may hold the value from before the stream ran.
            match atdecc.control(harness, 0, control.index) {
                Ok(values) => control.current = control.value_in(&values).or(control.current),
                Err(AtdeccError::Harness(error)) => return Err(error),
                Err(error) => parts
                    .notes
                    .push(format!("GET_CONTROL of {}: {error}", label(control))),
            }
        }
        let report = media_video::check_video(&capture.pdus(media_video::SUBTYPE));
        let finding = check_sent(&report, output, &found.controls);
        let summary = format!("{}: {}", output.label(), finding.summary);
        parts.notes.extend(finding.notes);
        judged |= matches!(finding.verdict, Verdict::Pass | Verdict::Fail);
        match finding.verdict {
            Verdict::Fail => parts.failures.push(summary),
            Verdict::Inconclusive => parts.unjudged.push(summary),
            _ => parts.notes.push(summary),
        }
    }
    if pics.has_role(Role::Talker) && !judged && parts.unjudged.is_empty() {
        parts.unjudged.push(
            "no stream output sends H.264 in the Main or High profile, to compare with its control"
                .to_owned(),
        );
    }
    let finding = parts.finding("each H.264 control lists profiles and levels as §5 has them");
    Ok(finding.outcome(harness.now(), evidence))
}

/// EV-36: a stream output with H.264 whose control offers Main or High,
/// WARN without one.
fn check_offered(found: &Controlled) -> Finding {
    let outputs = &found.model.streams.outputs;
    if outputs.is_empty() {
        return Finding::inconclusive("the DUT lists no STREAM_OUTPUT");
    }
    let offered: Vec<String> = found
        .controls
        .iter()
        .filter(|control| {
            outputs.iter().any(|output| {
                control.stream == (output.descriptor_type, output.index)
                    && output.formats.iter().any(|format| is_h264(*format))
            })
        })
        .flat_map(main_and_high)
        .map(describe_option)
        .collect();
    let failures = offered
        .is_empty()
        .then(|| {
            "no STREAM_OUTPUT lists H.264 with an H.264 control that offers the Main or High \
             profile"
                .to_owned()
        })
        .into_iter()
        .collect();
    Finding::judged(
        failures,
        format!("its H.264 controls offer {}", offered.join(", ")),
        Vec::new(),
    )
    .recommended()
}

fn run_offered(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let (_, found, evidence) = match read_controls(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    Ok(check_offered(&found).outcome(harness.now(), evidence))
}

#[cfg(test)]
mod tests {
    use atdecc::descriptor::StreamFlags;
    use tslan_cert_engine::h264::Hrd;
    use tslan_cert_engine::media::MediaModel;
    use tslan_cert_engine::media_video::{
        SIZE_1080P, SpsShape, VideoContent, VideoPlan, check_video, h264_stream_format,
        video_stream,
    };

    use super::*;

    const STREAM: u64 = 0x0200_5e10_0001_0003;
    const SIZE_4320P: (u16, u16) = (7680, 4320);

    /// 2.2 s of H.264 of `shape` at 30 frames a second, two AVTPDUs a Class
    /// B interval, changed by `change`.
    fn sent(shape: SpsShape, change: impl Fn(&mut VideoPlan)) -> VideoReport {
        let mut plan = VideoPlan::h264(STREAM);
        plan.frames = 66;
        plan.spacing = 125_000;
        if let VideoContent::H264 { shape: own, .. } = &mut plan.content {
            *own = shape;
        }
        change(&mut plan);
        let stream = video_stream(&plan);
        let borrowed: Vec<(Nanos, &[u8])> = stream
            .iter()
            .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
            .collect();
        check_video(&borrowed)
    }

    fn high(level_idc: u8, size: (u16, u16)) -> SpsShape {
        SpsShape {
            profile_idc: HIGH,
            constraints: 0,
            level_idc,
            size,
            ..SpsShape::new()
        }
    }

    fn with_picture(plan: &mut VideoPlan, idr: usize, picture: usize) {
        if let VideoContent::H264 {
            idr_octets,
            picture_octets,
            ..
        } = &mut plan.content
        {
            (*idr_octets, *picture_octets) = (idr, picture);
        }
    }

    fn reserving(
        max_frame_size: u16,
        max_interval_frames: u16,
        class: SrClass,
    ) -> TalkerDeclaration {
        TalkerDeclaration {
            stream_id: STREAM,
            destination: ::atdecc::MacAddress([0x91, 0xe0, 0xf0, 0, 0, 1]),
            vlan_id: 2,
            max_frame_size,
            max_interval_frames,
            priority: class_domain(class).priority,
            rank: true,
            accumulated_latency: 50_000,
            failure: None,
            event: avb_mrp::Event::New,
        }
    }

    #[test]
    fn a_level_takes_its_pictures_or_fails() {
        let verdict =
            |level_idc, size, rate| check_level(&sent(high(level_idc, size), |_| {}), rate).verdict;
        assert_eq!(verdict(60, SIZE_4320P, None), Verdict::Pass);
        assert_eq!(verdict(60, SIZE_4320P, Some(60)), Verdict::Fail);
        assert_eq!(verdict(61, SIZE_4320P, Some(60)), Verdict::Pass);
        assert_eq!(verdict(52, SIZE_4320P, None), Verdict::Fail);
        // A level above the picture's need is allowed.
        assert_eq!(verdict(62, SIZE_1080P, None), Verdict::Pass);
        assert_eq!(verdict(31, SIZE_1080P, None), Verdict::Fail);
        assert_eq!(verdict(63, SIZE_1080P, None), Verdict::Fail);
        assert_eq!(verdict(45, SIZE_1080P, None), Verdict::Fail);
        let fields = SpsShape {
            progressive: false,
            ..high(51, SIZE_1080P)
        };
        assert_eq!(
            check_level(&sent(fields, |_| {}), None).verdict,
            Verdict::Fail
        );
        let baseline = sent(SpsShape::new(), |_| {});
        assert_eq!(check_level(&baseline, None).verdict, Verdict::NotApplicable);
        let nothing = check_video(&[]);
        assert_eq!(check_level(&nothing, None).verdict, Verdict::Inconclusive);
    }

    #[test]
    fn a_reservation_fits_the_bit_rate() {
        let stated = |bit_rate| SpsShape {
            hrd: Some(Hrd {
                bit_rate,
                buffer: bit_rate,
            }),
            ..high(51, SIZE_1080P)
        };
        let shape = high(51, SIZE_1080P);
        let verdict = |shape, frames| {
            let report = sent(shape, |plan| with_picture(plan, 60_000, 30_000));
            let declaration = reserving(1500, frames, SrClass::B);
            check_high_reservation(&report, &declaration, LinkRow::Gbps2_5, true).verdict
        };
        assert_eq!(verdict(shape, 2), Verdict::Pass);
        assert_eq!(verdict(shape, 8), Verdict::Pass);
        assert_eq!(verdict(shape, 9), Verdict::Fail);
        assert_eq!(verdict(stated(60_000_000), 2), Verdict::Pass);
        assert_eq!(verdict(stated(80_000_000), 1), Verdict::Fail);
        assert_eq!(verdict(stated(360_000_000), 8), Verdict::Pass);
        assert_eq!(verdict(stated(360_000_000), 7), Verdict::Fail);
        assert_eq!(verdict(stated(400_000_000), 8), Verdict::Fail);
        let spare = |shape, frames| {
            let report = sent(shape, |plan| with_picture(plan, 60_000, 30_000));
            check_spare_reservation(&report, &reserving(1500, frames, SrClass::B)).verdict
        };
        assert_eq!(spare(stated(60_000_000), 2), Verdict::Pass);
        assert_eq!(spare(stated(60_000_000), 4), Verdict::Warn);
        // Level 5.1 allows 360 Mb/s in High, which takes 8 AVTPDUs.
        assert_eq!(spare(shape, 8), Verdict::Inconclusive);
        assert_eq!(spare(shape, 12), Verdict::Warn);
        let report = sent(shape, |_| {});
        let long = reserving(1501, 2, SrClass::B);
        assert_eq!(
            check_high_reservation(&report, &long, LinkRow::Gbps2_5, true).verdict,
            Verdict::Fail
        );
    }

    #[test]
    fn a_reservation_keeps_within_the_links_limit() {
        let report = sent(high(60, SIZE_4320P), |plan| {
            with_picture(plan, 60_000, 30_000);
            plan.spacing = 250_000;
        });
        let verdict = |row, class, frames| {
            check_high_reservation(&report, &reserving(1500, frames, class), row, true).verdict
        };
        for (row, most) in [
            (LinkRow::Mbps100, 1),
            (LinkRow::Gbps1, 4),
            (LinkRow::Gbps2_5, 8),
        ] {
            assert_eq!(verdict(row, SrClass::B, most), Verdict::Pass, "{row:?}");
            assert_eq!(verdict(row, SrClass::B, most + 1), Verdict::Fail, "{row:?}");
        }
        // At 720p and 30 frames a second, 1 on any link.
        let small = |size, frame_rate: u32, frames| {
            let report = sent(high(51, size), |plan| {
                with_picture(plan, 12_000, 6_000);
                plan.period = 1_000_000_000 / Nanos::from(frame_rate);
                plan.spacing = 250_000;
            });
            let made = reserving(1500, frames, SrClass::B);
            check_high_reservation(&report, &made, LinkRow::Gbps2_5, true).verdict
        };
        assert_eq!(small((1280, 720), 30, 1), Verdict::Pass);
        assert_eq!(small((1280, 720), 30, 2), Verdict::Fail);
        assert_eq!(small((1280, 720), 60, 2), Verdict::Pass);
        assert_eq!(small(SIZE_1080P, 30, 2), Verdict::Pass);
        // A Class A interval is half as long.
        assert_eq!(verdict(LinkRow::Gbps2_5, SrClass::A, 4), Verdict::Pass);
        assert_eq!(verdict(LinkRow::Gbps2_5, SrClass::A, 5), Verdict::Fail);
    }

    #[test]
    fn pictures_and_bursts_keep_within_the_reservation() {
        let shape = high(60, SIZE_4320P);
        let two = reserving(1500, 2, SrClass::B);
        let bursty = sent(shape, |plan| {
            with_picture(plan, 60_000, 30_000);
            plan.spacing = 12_000;
        });
        let verdict = |report: &VideoReport, precise| {
            check_high_reservation(report, &two, LinkRow::Gbps2_5, precise).verdict
        };
        assert_eq!(verdict(&bursty, true), Verdict::Fail);
        assert_eq!(verdict(&bursty, false), Verdict::Inconclusive);
        // 400000 octets fit in a frame period, and these take 500000.
        let large = sent(shape, |plan| with_picture(plan, 500_000, 3_000));
        assert_eq!(verdict(&large, false), Verdict::Fail);
        // Two each 125 µs are Class A's pace, and twice Class B's.
        let fast = sent(shape, |plan| {
            with_picture(plan, 60_000, 30_000);
            plan.spacing = 62_500;
        });
        assert_eq!(verdict(&fast, true), Verdict::Fail);
        let class_a = reserving(1500, 2, SrClass::A);
        let finding = check_high_reservation(&fast, &class_a, LinkRow::Gbps2_5, true);
        assert_eq!(finding.verdict, Verdict::Pass, "{}", finding.summary);
    }

    #[test]
    fn a_stream_over_its_levels_bit_rate_fails() {
        // Level 1.1 in High allows 288 kb/s and a buffer of 750 kb.
        let report = |octets| {
            sent(high(11, (320, 240)), |plan| {
                with_picture(plan, octets, octets);
            })
        };
        let one = reserving(1500, 1, SrClass::B);
        let verdict = |octets| {
            let mut found = report(octets);
            // One AVTPDU an interval.
            for (place, time) in found.arrivals.iter_mut().enumerate() {
                *time = place as Nanos * 250_000;
            }
            check_high_reservation(&found, &one, LinkRow::Gbps2_5, true).verdict
        };
        assert_eq!(verdict(1_000), Verdict::Pass);
        assert_eq!(verdict(6_000), Verdict::Fail);
    }

    #[test]
    fn b_pictures_warn() {
        let shape = high(60, SIZE_4320P);
        let with_b = sent(shape, |plan| plan.b_pictures = true);
        assert_eq!(check_b_pictures(&with_b).verdict, Verdict::Warn);
        assert_eq!(
            check_b_pictures(&sent(shape, |_| {})).verdict,
            Verdict::Pass
        );
        assert_eq!(check_level(&with_b, None).verdict, Verdict::Pass);
    }

    fn stream(descriptor_type: DescriptorType, index: u16) -> MediaStream {
        MediaStream {
            descriptor_type,
            index,
            name: String::new(),
            flags: StreamFlags::CLASS_B,
            current_format: h264_stream_format(),
            formats: vec![h264_stream_format()],
        }
    }

    fn control(stream_type: DescriptorType, options: &[(u8, u8)]) -> StreamControl {
        let options: Vec<u16> = options
            .iter()
            .map(|(profile_idc, level_idc)| h264_option(*profile_idc, *level_idc))
            .collect();
        StreamControl {
            index: 0,
            control_type: H264_PROFILE_LEVEL,
            value_type: ValueType::SELECTOR_UINT16,
            read_only: true,
            stream: (stream_type, 0),
            current: options.last().copied(),
            options,
        }
    }

    fn found(controls: Vec<StreamControl>) -> Controlled {
        let streams = MediaModel {
            inputs: vec![stream(DescriptorType::STREAM_INPUT, 0)],
            outputs: vec![stream(DescriptorType::STREAM_OUTPUT, 0)],
            ..MediaModel::default()
        };
        Controlled {
            model: VideoModel {
                streams,
                ..VideoModel::default()
            },
            controls,
        }
    }

    fn listener_failures_of(change: impl Fn(&mut StreamControl)) -> usize {
        let mut pics = Pics::endpoint();
        pics.roles = [Role::Listener].into();
        let mut own = control(DescriptorType::STREAM_INPUT, &[(MAIN, 51), (HIGH, 51)]);
        change(&mut own);
        check_controls(&found(vec![own]), &pics).failures.len()
    }

    #[test]
    fn a_listeners_control_is_read_only_with_one_option_a_profile() {
        assert_eq!(listener_failures_of(|_| {}), 0);
        assert_eq!(listener_failures_of(|own| own.read_only = false), 1);
        assert_eq!(
            listener_failures_of(|own| own.options.push(h264_option(HIGH, 42))),
            1
        );
        assert_eq!(
            listener_failures_of(|own| {
                own.options = vec![h264_option(MAIN, 42), h264_option(HIGH, 51)];
                own.current = own.options.first().copied();
            }),
            1
        );
        // High at a lower level than Main has the greater value.
        for (place, failures) in [(0, 1), (1, 0)] {
            assert_eq!(
                listener_failures_of(|own| {
                    own.options = vec![h264_option(MAIN, 60), h264_option(HIGH, 51)];
                    own.current = Some(own.options[place]);
                }),
                failures
            );
        }
    }

    #[test]
    fn a_controls_type_stream_and_options_are_checked() {
        assert_eq!(
            listener_failures_of(|own| own.value_type = ValueType::SELECTOR_UINT8),
            1
        );
        assert_eq!(listener_failures_of(|own| own.stream.1 = 4), 1);
        assert_eq!(
            listener_failures_of(|own| own.options.insert(0, h264_option(MAIN, 63))),
            // It is a second level of Main too.
            2
        );
        assert_eq!(
            listener_failures_of(|own| own.options.insert(0, h264_option(110, 51))),
            1
        );
        assert_eq!(
            listener_failures_of(|own| own.options.insert(0, h264_option(66, 51))),
            0
        );
        assert_eq!(listener_failures_of(|own| own.current = Some(0x6400)), 2);
        let mut pics = Pics::endpoint();
        pics.roles = [Role::Listener].into();
        let none = check_controls(&found(Vec::new()), &pics);
        assert_eq!(none.failures.len(), 1);
    }

    #[test]
    fn a_talkers_control_lists_what_it_sends() {
        let output = stream(DescriptorType::STREAM_OUTPUT, 0);
        let report = sent(high(60, SIZE_4320P), |_| {});
        let verdict = |report: &VideoReport, options: &[(u8, u8)]| {
            let own = control(DescriptorType::STREAM_OUTPUT, options);
            check_sent(report, &output, &[own]).verdict
        };
        assert_eq!(verdict(&report, &[(MAIN, 60), (HIGH, 60)]), Verdict::Pass);
        assert_eq!(verdict(&report, &[(HIGH, 51)]), Verdict::Fail);
        // Listed, but not the current value.
        assert_eq!(verdict(&report, &[(HIGH, 60), (HIGH, 61)]), Verdict::Fail);
        assert_eq!(check_sent(&report, &output, &[]).verdict, Verdict::Fail);
        let baseline = sent(SpsShape::new(), |_| {});
        assert_eq!(verdict(&baseline, &[(HIGH, 60)]), Verdict::NotApplicable);
    }

    #[test]
    fn a_talker_without_main_or_high_warns() {
        let verdict = |controls| check_offered(&found(controls)).verdict;
        let output = DescriptorType::STREAM_OUTPUT;
        assert_eq!(verdict(vec![control(output, &[(MAIN, 40)])]), Verdict::Pass);
        assert_eq!(verdict(Vec::new()), Verdict::Warn);
        assert_eq!(verdict(vec![control(output, &[(66, 40)])]), Verdict::Warn);
        let input = control(DescriptorType::STREAM_INPUT, &[(HIGH, 51)]);
        assert_eq!(verdict(vec![input]), Verdict::Warn);
    }
}
