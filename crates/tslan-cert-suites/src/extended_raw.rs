//! The Extended Video Profile's tests of raw video: its sample packings
//! and header fields, the formats a talker offers and a listener takes at
//! each link rate, the 75 % of the link a stream may reserve, SR Class A,
//! and the transfer function in `evt` and in its CONTROL.
//!
//! A test that needs a stream in another format sets it with
//! SET_STREAM_FORMAT, and sets the first one back at the end. A stream
//! taken or sent is a few whole frames long and within 75 % of the link.

use atdecc::control::ValueType;
use atdecc::descriptor::{DescriptorType, StreamFlags};
use atdecc::{AemCommandType, EntityId};
use avb_mrp::msrp::{Domain, ListenerState};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError, Unsolicited, collect_unsolicited};
use tslan_cert_engine::link_rate::link_rate_mbps;
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_raw::{
    AllowedPictures, RawCheck, RawFormat, RawHeader, SUBTYPE, color, depth, most_reserved,
    reserved_bits_per_second, sampling,
};
use tslan_cert_engine::media_video::{MOST_AVTPDU, SIZE_720P, size_name};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::pics::{Role, SrClass};
use tslan_cert_engine::raw_limits::{
    listener_raw, required_pictures, row_name, takes_every_sampling,
};
use tslan_cert_engine::raw_samples::{LineCollector, Packing, PackingCheck};
use tslan_cert_engine::srp::{SrpEvent, SrpPeer, TalkerDeclaration, avtp_stream_id, class_domain};
use tslan_cert_engine::video_extended::{StreamControl, TRANSFER_FUNCTION, controls, transfer};
use tslan_cert_engine::video_limits::pixels;
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, Verdict,
};

use crate::audio::Finding;
use crate::raw_video::{Joined, Lead, SAMPLE_FIELDS, Untaken, class_of, take_stream_in};
use crate::video::combine;
use crate::video_extended::{extended, extended_listeners, extended_talkers, high_dynamic_range};
use crate::video_formats::{YUV422_PACKED, describe_raw, raw_formats};
use crate::video_listeners::{
    COUNTERS_SETTLE, FRAMES_EACH, Session, counted, raw_builder_with, raw_listed, raw_stream,
    receive_raw,
};
use crate::video_model::{VideoModel, read_video, read_video_and_entity};
use crate::voice::OBSERVER;
use crate::{Observes, Pics, TestCase};

/// The color_space of 4:4:4 raw video (IEEE 1722.1-2021, Table 7-139).
const YUV444_PACKED: u16 = 6;
const RGB_PACKED: u16 = 7;

/// The link rates from which the profile asks for raw 720p, and for both
/// samplings of a listener.
const GBPS_1: u32 = 1_000;
const GBPS_2_5: u32 = 2_500;

/// The frame rate at or below which a talker offers raw 720p.
const BASE_RATE: u32 = 30;

/// Whole frames taken of a stream.
const FRAMES_TAKEN: usize = 4;

/// The slowest frame rate a test takes by choice.
const SLOWEST_CHOSEN: u32 = 10;

/// How long a talker has to advertise a stream it should not.
const ADVERTISE_WAIT: Nanos = 3 * SECOND;

/// How long a listener has to declare that it is ready for one.
const READY_WAIT: Nanos = 3 * SECOND;

/// How long the DUT has to tell a controller of a change.
const NOTIFICATION_WAIT: Nanos = SECOND;

const fn test(
    (id, requirement): (&'static str, &'static str),
    title: &'static str,
    purpose: &'static str,
    duration_seconds: u32,
    applies: crate::Applies,
    run: fn(&mut dyn Harness, &Pics) -> Result<Outcome, HarnessError>,
) -> TestCase {
    TestCase {
        id,
        requirement,
        title,
        purpose,
        observes: Observes::WireAndManagement,
        duration_seconds,
        applies,
        ports: 1,
        run,
    }
}

/// The tests here.
pub const TESTS: &[TestCase] = &[
    test(
        ("EV-04.1", "EV-04"),
        "Raw samples packed as RFC 4175 orders them",
        "Sets the DUT's raw video stream outputs to each sampling they list beyond 8-bit 4:2:2, \
         takes 4 frames of each as the listener, and checks that each line has the octets its \
         samples take, and by the statistics of the samples that they are in the order and the bit \
         order of the profile: neighboring samples of a component are close, and chroma is nearer \
         the middle of the scale than luma and varies less. A flat picture gives INCONCLUSIVE.",
        12,
        extended_talkers,
        run_packing,
    ),
    test(
        ("EV-05.1", "EV-05"),
        "No raw video sent beyond 75 % of the link",
        "Checks that the TSpec the DUT advertises for each of its raw video stream outputs takes at \
         most 75 % of the link. Then sets each to a raw format it lists that takes more, where there \
         is one, and checks that the DUT refuses it, or neither advertises the stream nor sends it.",
        16,
        extended_talkers,
        run_sends_within_link,
    ),
    test(
        ("EV-05.2", "EV-05"),
        "No Listener Ready for raw video beyond 75 % of the link",
        "Binds the DUT's raw video stream input to a stream that reserves what its format takes, and \
         then to one that reserves over 75 % of the link. Checks that the DUT declares Listener Ready \
         for the first and not for the second. Neither stream is sent.",
        10,
        extended_listeners,
        run_takes_within_link,
    ),
    test(
        ("EV-07.1", "EV-07"),
        "Raw video in SR Class A",
        "Checks that each of the DUT's streams now in raw video has CLASS_A among its stream_flags. \
         Declares the Class A Domain alone and checks that each raw stream output streams in Class A \
         with the MaxIntervalFrames of Class A, and that each raw stream input answers a Class A \
         Talker Advertise with Listener Ready.",
        10,
        extended,
        run_class_a,
    ),
    test(
        ("EV-08.1", "EV-08"),
        "Raw 720p offered from 1 Gb/s",
        "Checks that the DUT's video stream outputs list raw 1280 × 720 in 8-bit 4:2:2 and BT.709 at \
         24, 25 or 30 frames a second without the pull-down, and that their transfer function CONTROL, if they have one, \
         has the option of standard dynamic range. It does not apply below 1 Gb/s.",
        2,
        gigabit_talkers,
        run_720p_offered,
    ),
    test(
        ("EV-10.1", "EV-10"),
        "sRGB in 4:4:4 and BT.2020 at 10 bits only",
        "Checks that no raw format the DUT's video stream outputs list has sRGB in another sampling \
         than 4:4:4, or BT.2020 at another sample size than 10 bits, and that no AVTPDU they send \
         has, 4 frames in each sampling they list. BV-48.1 checks for the values that the profiles \
         leave out, and EV-12.1 for a header that is not its format's.",
        14,
        extended_talkers,
        run_color_pairs,
    ),
    test(
        ("EV-12.1", "EV-12"),
        "Raw header fields of each sampling",
        "Sets the DUT's raw video stream outputs to each sampling they list, takes 4 frames of each \
         as the listener, and checks that pixel_depth, pixel_format and colorspace in each AVTPDU \
         are those of the stream format, and that evt is 0 where the transfer function CONTROL says \
         standard dynamic range or there is none.",
        14,
        extended_talkers,
        run_sample_fields,
    ),
    test(
        ("EV-17.1", "EV-17"),
        "Raw formats accepted at the link rate",
        "Checks that the DUT's video stream inputs list raw video at 8 bits in 4:2:2 and 4:4:4 in \
         BT.709 and in 4:4:4 in sRGB, at every named picture size up to those of the \
         profile's table for the link rate, and at each of 24, 25, 30, 50, 60, 100 and 120 frames a \
         second up to the table's. Several inputs may share the formats out. It does not apply below 2.5 Gb/s, and \
         BV-54.1 checks 4:2:2 up to 1080p at 30.",
        2,
        fast_listeners,
        run_raw_accepted,
    ),
    test(
        ("EV-17.2", "EV-17"),
        "Raw video received in each sampling",
        "Leads gPTP domain 0 and sends the DUT's raw video stream input 3 frames of the largest \
         pictures and highest frame rates of the profile's table for the link rate, in 4:2:2 and \
         4:4:4 in BT.709 and in 4:4:4 in sRGB. Checks for Listener Ready, MEDIA_LOCKED, FRAMES_RX \
         within 10 % of the AVTPDUs sent, and no more UNSUPPORTED_FORMAT. It does not apply below \
         2.5 Gb/s, and BV-54.2 sends 4:2:2 at 30 frames a second.",
        24,
        fast_listeners,
        run_raw_received,
    ),
    test(
        ("EV-18.1", "EV-18"),
        "Unknown evt values taken as 0",
        "Leads gPTP domain 0 and sends the DUT's raw video stream input 3 frames with an evt of 5, \
         and to a DUT whose PICS lists neither HLG nor PQ also with 1 and with 2. Checks that \
         FRAMES_RX goes on, that UNSUPPORTED_FORMAT does not, and that a transfer function CONTROL \
         says standard dynamic range.",
        14,
        extended_listeners,
        run_unknown_event,
    ),
    test(
        ("EV-23.1", "EV-23"),
        "HLG and PQ sent in BT.2020 at 10 bits only",
        "Sets the DUT's raw video stream output to a format in BT.2020 at 10 bits and its transfer \
         function CONTROL to HLG and PQ, as it lists them, and checks that each AVTPDU has that evt. \
         Then asks for the same in 8-bit BT.709, which the DUT may refuse, and checks that no AVTPDU \
         has an evt of 1 or 2 there. evt may change only where a frame starts.",
        10,
        high_dynamic_range_talkers,
        run_high_dynamic_range,
    ),
    test(
        ("EV-25.1", "EV-25"),
        "A talker's transfer function CONTROL",
        "Checks that each raw video stream output of the DUT has a CONTROL of the profile's transfer \
         function type, a CONTROL_SELECTOR_UINT8 with the options of the PICS. Changes one with \
         SET_CONTROL, its stream in BT.2020 at 10 bits, and checks that another registered \
         controller is told within 1 s.",
        4,
        high_dynamic_range_talkers,
        run_talker_control,
    ),
    test(
        ("EV-25.2", "EV-25"),
        "A listener's transfer function CONTROL",
        "Checks that each raw video stream input of the DUT has a read-only CONTROL of the profile's \
         transfer function type, a CONTROL_SELECTOR_UINT8 with the options of the PICS. Leads gPTP \
         domain 0, sends 3 frames in standard dynamic range and 3 in HLG or PQ, and checks that the \
         current value follows evt and that a registered controller is told within 1 s.",
        14,
        high_dynamic_range_listeners,
        run_listener_control,
    ),
    test(
        ("EV-26.1", "EV-26"),
        "The source's largest raw video offered",
        "Checks that the DUT's video stream outputs list raw video, of any sampling the link \
         carries, at the largest picture sizes and the highest frame rates that the profile's \
         listener table has for the link rate, as far as the source in the PICS gives them. The \
         profile only recommends it, so less gives WARN. It does not apply below 2.5 Gb/s.",
        2,
        fast_talkers,
        run_largest_offered,
    ),
    test(
        ("EV-32.1", "EV-32"),
        "The raw cluster's color space",
        "Sets the DUT's raw video stream outputs to each sampling they list, and checks that the \
         current color space of the stream's RVF VIDEO_CLUSTER is YUV422_PACKED for 4:2:2, \
         YUV444_PACKED for 4:4:4 in BT.709 or BT.2020, and RGB_PACKED for sRGB, at 8 and 10 bits.",
        10,
        extended_talkers,
        run_cluster_color,
    ),
];

/// Whether the PICS gives a link under `mbps`.
fn slower_than(pics: &Pics, mbps: u32) -> bool {
    (1..mbps).contains(&pics.video.link_rate_mbps)
}

fn gigabit_talkers(pics: &Pics) -> Option<&'static str> {
    extended_talkers(pics).or_else(|| {
        slower_than(pics, GBPS_1).then_some("the profile asks for no raw 720p below 1 Gb/s")
    })
}

const NO_MORE_BELOW: &str = "the profile asks for no more than Basic Video below 2.5 Gb/s";

fn fast_talkers(pics: &Pics) -> Option<&'static str> {
    extended_talkers(pics).or_else(|| slower_than(pics, GBPS_2_5).then_some(NO_MORE_BELOW))
}

fn fast_listeners(pics: &Pics) -> Option<&'static str> {
    extended_listeners(pics).or_else(|| slower_than(pics, GBPS_2_5).then_some(NO_MORE_BELOW))
}

fn high_dynamic_range_talkers(pics: &Pics) -> Option<&'static str> {
    extended_talkers(pics).or_else(|| high_dynamic_range(pics))
}

fn high_dynamic_range_listeners(pics: &Pics) -> Option<&'static str> {
    extended_listeners(pics).or_else(|| high_dynamic_range(pics))
}

// ---------------------------------------------------------------------
// What the tests share

/// The DUT as a test found it, and the tester's controller.
struct Bench {
    atdecc: Atdecc,
    model: VideoModel,
    /// Its transfer function CONTROLs.
    controls: Vec<StreamControl>,
    link_mbps: u32,
    evidence: Vec<Evidence>,
}

/// Reads the DUT and the rate of its link.
fn open(harness: &mut dyn Harness, pics: &Pics) -> Result<Bench, Outcome> {
    let link_mbps = link_rate_mbps(harness, pics, 0)
        .map_err(|error| Outcome::inconclusive(error.to_string(), Vec::new()))?;
    let (atdecc, model, entity, evidence) = read_video_and_entity(harness)?;
    let controls = controls(&entity, model.streams.configuration, TRANSFER_FUNCTION);
    Ok(Bench {
        atdecc,
        model,
        controls,
        link_mbps,
        evidence,
    })
}

/// Opens a [`Bench`], or returns the outcome from the test.
macro_rules! open {
    ($harness:expr, $pics:expr) => {
        match open($harness, $pics) {
            Ok(bench) => bench,
            Err(outcome) => return Ok(outcome),
        }
    };
}

/// Whether the profile gives an order and a packing for `format`'s samples.
fn is_specified(format: &RawFormat) -> bool {
    let known_color = [color::SRGB, color::BT709, color::BT2020].contains(&format.color_space);
    format.pixel_group().is_some() && known_color && forbidden_pair(format).is_none()
}

/// The pair of values in `format` that the profile forbids: sRGB outside
/// 4:4:4, or BT.2020 at another size than 10 bits. User-defined codes pass.
fn forbidden_pair(format: &RawFormat) -> Option<String> {
    let in_444 = [sampling::YUV444, sampling::USER].contains(&format.pixel_format);
    let in_ten_bits = [depth::BITS_10, depth::USER].contains(&format.pixel_depth);
    match format.color_space {
        color::SRGB if !in_444 => {
            Some(format!("sRGB with pixel_format {:#x}", format.pixel_format))
        }
        color::BT2020 if !in_ten_bits => Some(format!(
            "BT.2020 with pixel_depth {:#x}",
            format.pixel_depth
        )),
        _ => None,
    }
}

/// Whether HLG and PQ may go in `format`.
fn takes_high_dynamic_range(format: &RawFormat) -> bool {
    is_specified(format) && format.color_space == color::BT2020
}

/// Whether streams reserve room for `format` on the link in either class.
fn has_room(format: &RawFormat, link_mbps: u32) -> bool {
    [SrClass::A, SrClass::B]
        .into_iter()
        .all(|class| format.reserves_within(class, link_mbps))
}

/// Of the formats of `listed` that `pick` takes and the link has room for,
/// the one of least bandwidth at 10 frames a second or more, or else of
/// any.
fn lightest(
    listed: &[RawFormat],
    link_mbps: u32,
    pick: impl Fn(&RawFormat) -> bool,
) -> Option<RawFormat> {
    listed
        .iter()
        .copied()
        .filter(|format| !format.interlaced && pick(format) && has_room(format, link_mbps))
        .min_by_key(|format| {
            let slow = format
                .nominal_rate()
                .is_none_or(|rate| rate < SLOWEST_CHOSEN);
            (slow, format.wire_bits_per_second().unwrap_or(u64::MAX))
        })
}

/// One format for each combination of sample size, sampling and color space
/// that `stream` lists, the link has room for and the profile specifies.
fn each_sampling(stream: &MediaStream, link_mbps: u32) -> Vec<RawFormat> {
    let listed = raw_listed(stream);
    let samples =
        |format: &RawFormat| (format.pixel_depth, format.pixel_format, format.color_space);
    let mut found: Vec<RawFormat> = Vec::new();
    for format in listed.iter().filter(|format| is_specified(format)) {
        if found.iter().any(|known| samples(known) == samples(format)) {
            continue;
        }
        let same = |other: &RawFormat| samples(other) == samples(format);
        found.extend(lightest(&listed, link_mbps, same));
    }
    found
}

/// The streams that list raw video.
fn raw_streams(streams: &[MediaStream]) -> Vec<MediaStream> {
    streams
        .iter()
        .filter(|stream| !raw_listed(stream).is_empty())
        .cloned()
        .collect()
}

/// The streams now in raw video, or else the first that lists it.
fn streams_in_raw(streams: &[MediaStream]) -> Vec<MediaStream> {
    let now: Vec<MediaStream> = streams
        .iter()
        .filter(|stream| RawFormat::of(stream.current_format).is_some())
        .cloned()
        .collect();
    if now.is_empty() {
        raw_streams(streams).into_iter().take(1).collect()
    } else {
        now
    }
}

const NO_RAW_OUTPUT: &str = "the DUT has no stream output that lists raw video";
const NO_RAW_INPUT: &str = "the DUT has no stream input that lists raw video";

impl Bench {
    fn note(&mut self, harness: &dyn Harness, note: impl Into<String>) {
        self.evidence.push(Evidence {
            time: harness.now(),
            note: note.into(),
        });
    }

    /// Sets `stream` to `format`, or says why it cannot be.
    fn set(
        &mut self,
        harness: &mut dyn Harness,
        stream: &MediaStream,
        format: &RawFormat,
    ) -> Result<(), String> {
        let (kind, index) = (stream.descriptor_type, stream.index);
        self.atdecc
            .set_stream_format(harness, 0, kind, index, format.stream_format())
            .map(|_| ())
            .map_err(|error| {
                format!(
                    "{} cannot be set to {}, which it lists: {error}",
                    stream.label(),
                    format.name()
                )
            })
    }

    /// Sets `stream` back to its format before the test, noting where the
    /// DUT refuses.
    fn restore(&mut self, harness: &mut dyn Harness, stream: &MediaStream) {
        let (kind, index) = (stream.descriptor_type, stream.index);
        let format = stream.current_format;
        if let Err(error) = self
            .atdecc
            .set_stream_format(harness, 0, kind, index, format)
        {
            let label = stream.label();
            self.note(harness, format!("{label} cannot be set back: {error}"));
        }
    }

    /// The transfer function CONTROL of a stream.
    fn control(&self, stream: &MediaStream) -> Option<StreamControl> {
        self.controls
            .iter()
            .find(|control| control.stream == (stream.descriptor_type, stream.index))
            .cloned()
    }

    /// The current value of `control`.
    fn value(&mut self, harness: &mut dyn Harness, control: &StreamControl) -> Result<u16, String> {
        let unread = |error: String| format!("CONTROL {} cannot be read: {error}", control.index);
        let values = self
            .atdecc
            .control(harness, 0, control.index)
            .map_err(|error| unread(error.to_string()))?;
        control
            .value_in(&values)
            .ok_or_else(|| unread(format!("its value is {} octets", values.len())))
    }

    /// Sets `control` to `value`: whether the DUT took it.
    fn set_value(
        &mut self,
        harness: &mut dyn Harness,
        control: &StreamControl,
        value: u16,
    ) -> Result<bool, String> {
        let values = control.value_octets(value);
        let answer = self
            .atdecc
            .set_control(harness, 0, control.index, &values)
            .map_err(|error| format!("CONTROL {} cannot be set: {error}", control.index))?;
        let taken = answer.succeeded();
        let answered = if taken { "took" } else { "refused" };
        let index = control.index;
        self.note(
            harness,
            format!(
                "the DUT {answered} {} in CONTROL {index}",
                transfer_name(value)
            ),
        );
        Ok(taken)
    }

    /// Takes 4 frames of `stream`, which is in `format`, as its listener.
    fn take(
        &mut self,
        harness: &mut dyn Harness,
        stream: &MediaStream,
        format: &RawFormat,
        domains: &[Domain],
        fold: &mut dyn FnMut(Nanos, &RawHeader, &[u8]),
    ) -> Result<Result<Joined, Untaken>, HarnessError> {
        let duration = format.frames_time(FRAMES_TAKEN).unwrap_or(SECOND);
        let mut count = 0;
        let taken = take_stream_in(
            &mut self.atdecc,
            harness,
            stream,
            domains,
            Lead::Neighbor,
            duration,
            &mut |_, time, avtpdu| {
                if let Some(header) = RawHeader::parse(avtpdu) {
                    count += 1;
                    fold(time, &header, avtpdu);
                }
            },
        )?;
        self.note(
            harness,
            format!(
                "took {count} raw AVTPDUs of {} in {}",
                stream.label(),
                format.name()
            ),
        );
        Ok(match taken {
            Ok(_) if count == 0 => Err(Untaken {
                reason: format!("the stream of {} carries no raw video", stream.label()),
                withheld: true,
            }),
            other => other,
        })
    }

    /// The outcome of what each stream or format gave.
    fn finish(self, harness: &dyn Harness, findings: Vec<(String, Finding)>) -> Outcome {
        combine(findings).outcome(harness.now(), self.evidence)
    }
}

const BOTH_CLASSES: [Domain; 2] = [Domain::CLASS_A, Domain::CLASS_B];

fn transfer_name(value: u16) -> String {
    match u8::try_from(value) {
        Ok(transfer::SDR) => "standard dynamic range".to_owned(),
        Ok(transfer::HLG) => "HLG".to_owned(),
        Ok(transfer::PQ) => "PQ".to_owned(),
        _ => format!("transfer function {value}"),
    }
}

/// Judges a stream output set to a format.
type FormatJudge =
    fn(&mut Bench, &mut dyn Harness, &MediaStream, RawFormat) -> Result<Finding, HarnessError>;

/// Sets each raw stream output to one format of each sampling it lists
/// that `pick` takes, judges it there and sets it back. `None` when none
/// lists any.
fn judge_each_sampling(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    pick: fn(&RawFormat) -> bool,
    judge: FormatJudge,
) -> Result<Vec<(String, Finding)>, HarnessError> {
    let mut findings = Vec::new();
    for stream in raw_streams(&bench.model.streams.outputs) {
        let formats: Vec<RawFormat> = each_sampling(&stream, bench.link_mbps)
            .into_iter()
            .filter(pick)
            .collect();
        for format in &formats {
            let finding = match bench.set(harness, &stream, format) {
                Ok(()) => judge(bench, harness, &stream, *format)?,
                Err(reason) => Finding::inconclusive(reason),
            };
            findings.push((format!("{}, {}", stream.label(), format.name()), finding));
        }
        if !formats.is_empty() {
            bench.restore(harness, &stream);
        }
    }
    Ok(findings)
}

// ---------------------------------------------------------------------
// EV-04, EV-10, EV-12 and EV-32: each sampling of a talker

fn run_packing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let beyond_basic = |format: &RawFormat| !format.is_basic();
    let findings = judge_each_sampling(&mut bench, harness, beyond_basic, judge_packing)?;
    if findings.is_empty() {
        let finding = Finding::new(
            Verdict::NotApplicable,
            "the DUT lists no raw video beyond 8-bit 4:2:2 in BT.709 that the link carries",
            Vec::new(),
        );
        return Ok(finding.outcome(harness.now(), bench.evidence));
    }
    Ok(bench.finish(harness, findings))
}

fn judge_packing(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    format: RawFormat,
) -> Result<Finding, HarnessError> {
    /// Every line would take a while to add up.
    const ONE_LINE_IN: u16 = 8;
    let Some(mut check) = PackingCheck::new(format) else {
        return Ok(Finding::inconclusive("the profile gives it no packing"));
    };
    let mut lines = LineCollector::default();
    let taken = bench.take(
        harness,
        stream,
        &format,
        &BOTH_CLASSES,
        &mut |_, header, avtpdu| {
            if let Some((number, octets)) = lines.take(header, avtpdu)
                && number % ONE_LINE_IN == 1
            {
                check.take(number, &octets);
            }
        },
    )?;
    if let Err(untaken) = taken {
        return Ok(Finding::inconclusive(untaken.reason));
    }
    let notes = vec![format!(
        "{} lines added up, {} samples in the codes BT.709 and BT.2020 keep for timing",
        check.lines, check.timing_codes
    )];
    Ok(match check.judge() {
        Packing::AsSpecified => Finding::judged(Vec::new(), "packed as specified", notes),
        Packing::Wrong(reason) => Finding::judged(vec![reason], String::new(), notes),
        Packing::Unclear(reason) => Finding::new(Verdict::Inconclusive, reason, notes),
    })
}

fn run_color_pairs(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let listed = raw_formats(&bench.model.streams.outputs);
    if listed.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    let failures: Vec<String> = listed
        .iter()
        .filter_map(|format| {
            let pair = forbidden_pair(format)?;
            Some(format!(
                "its STREAM_OUTPUTs list raw {} in {pair}",
                size_name(format.size())
            ))
        })
        .collect();
    let finding = Finding::judged(
        failures,
        "sRGB is listed in 4:4:4 only, and BT.2020 at 10 bits only",
        vec![describe_raw(&listed)],
    );
    if finding.verdict != Verdict::Pass {
        return Ok(finding.outcome(harness.now(), bench.evidence));
    }
    let mut findings = vec![("the STREAM_OUTPUTs".to_owned(), finding)];
    findings.extend(judge_each_sampling(
        &mut bench,
        harness,
        |_| true,
        judge_sent_pairs,
    )?);
    Ok(bench.finish(harness, findings))
}

fn judge_sent_pairs(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    format: RawFormat,
) -> Result<Finding, HarnessError> {
    let mut sent: Vec<String> = Vec::new();
    let taken = bench.take(
        harness,
        stream,
        &format,
        &BOTH_CLASSES,
        &mut |_, header, _| {
            let sent_as = header.format();
            // A header with another depth or sampling than its samples is EV-12's.
            let is_samples = sent_as.pixel_depth == format.pixel_depth
                && sent_as.pixel_format == format.pixel_format;
            if let Some(pair) = forbidden_pair(&sent_as).filter(|_| is_samples)
                && !sent.contains(&pair)
            {
                sent.push(pair);
            }
        },
    )?;
    Ok(match taken {
        Err(untaken) => Finding::inconclusive(untaken.reason),
        Ok(_) => Finding::judged(
            sent.iter().map(|pair| format!("it sends {pair}")).collect(),
            "no forbidden pair sent",
            Vec::new(),
        ),
    })
}

fn run_sample_fields(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let findings = judge_each_sampling(&mut bench, harness, |_| true, judge_sample_fields)?;
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    Ok(bench.finish(harness, findings))
}

fn judge_sample_fields(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    format: RawFormat,
) -> Result<Finding, HarnessError> {
    let is_standard = match bench.control(stream) {
        None => true,
        Some(control) => match bench.value(harness, &control) {
            Ok(value) => value == u16::from(transfer::SDR),
            Err(reason) => return Ok(Finding::inconclusive(reason)),
        },
    };
    let mut check = RawCheck::new(format, AllowedPictures::BASIC_AND_EXTENDED, None);
    let taken = bench.take(
        harness,
        stream,
        &format,
        &BOTH_CLASSES,
        &mut |time, _, avtpdu| {
            if avtpdu.first() == Some(&SUBTYPE) {
                check.take(time, avtpdu);
            }
        },
    )?;
    if let Err(untaken) = taken {
        return Ok(Finding::inconclusive(untaken.reason));
    }
    // EV-23 judges the evt of HLG and PQ.
    let judged = |field: &str| SAMPLE_FIELDS.contains(&field) && (is_standard || field != "evt");
    let problems = check.fields.problems_of(judged);
    Ok(Finding::judged(
        problems.into_iter().map(|problem| problem.note).collect(),
        "its header fields are the format's",
        Vec::new(),
    ))
}

fn run_cluster_color(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let findings = judge_each_sampling(&mut bench, harness, |_| true, judge_cluster_color)?;
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    Ok(bench.finish(harness, findings))
}

fn judge_cluster_color(
    _: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    format: RawFormat,
) -> Result<Finding, HarnessError> {
    let model = match read_video(harness) {
        Ok((_, model, _)) => model,
        Err(outcome) => return Ok(Finding::inconclusive(outcome.summary)),
    };
    let outputs = &model.streams.outputs;
    let now = outputs.iter().find(|output| output.index == stream.index);
    let Some(cluster) = now.and_then(|output| model.cluster(output)) else {
        let missing = "no RVF VIDEO_CLUSTER carries the stream".to_owned();
        return Ok(Finding::judged(vec![missing], String::new(), Vec::new()));
    };
    let (name, expected) = match (format.color_space, format.pixel_format) {
        (color::SRGB, _) => ("RGB_PACKED", RGB_PACKED),
        (_, sampling::YUV444) => ("YUV444_PACKED", YUV444_PACKED),
        _ => ("YUV422_PACKED", YUV422_PACKED),
    };
    let found = cluster.current.color_space;
    let failures = if found == expected {
        Vec::new()
    } else {
        vec![format!(
            "VIDEO_CLUSTER {} has color space {found}, not {name} ({expected})",
            cluster.index
        )]
    };
    Ok(Finding::judged(failures, name, Vec::new()))
}

// ---------------------------------------------------------------------
// EV-05: 75 % of the link

fn gigabits(bits_per_second: u64) -> String {
    format!("{:.2} Gb/s", bits_per_second as f64 / 1e9)
}

/// The bits a second a Talker Advertise reserves.
fn reserved(declaration: &TalkerDeclaration) -> u64 {
    let class = class_of(declaration).unwrap_or(SrClass::B);
    reserved_bits_per_second(
        declaration.max_frame_size,
        declaration.max_interval_frames,
        class,
    )
}

/// The outcome where the link is too slow to show what a port of 1 Gb/s
/// does.
fn too_slow(bench: &Bench) -> Option<Outcome> {
    (bench.link_mbps < GBPS_1).then(|| {
        Outcome::inconclusive(
            format!(
                "the link runs at {} Mb/s, and the profile asks for a port of 1 Gb/s or faster: \
                 cable the DUT's",
                bench.link_mbps
            ),
            bench.evidence.clone(),
        )
    })
}

fn run_sends_within_link(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    if let Some(outcome) = too_slow(&bench) {
        return Ok(outcome);
    }
    let link_mbps = bench.link_mbps;
    let mut findings = Vec::new();
    for stream in raw_streams(&bench.model.streams.outputs) {
        if RawFormat::of(stream.current_format).is_some() {
            let finding = judge_within_link(&mut bench, harness, &stream)?;
            findings.push((format!("{} as it is", stream.label()), finding));
        }
        let beyond: Vec<RawFormat> = raw_listed(&stream)
            .into_iter()
            .filter(|format| format.wire_bits_per_second().is_some() && !format.fits(link_mbps))
            .collect();
        let bits = |format: &&RawFormat| format.wire_bits_per_second();
        let mut chosen: Vec<RawFormat> = beyond
            .iter()
            .min_by_key(bits)
            .copied()
            .into_iter()
            .collect();
        chosen.extend(
            beyond
                .iter()
                .max_by_key(bits)
                .filter(|format| !chosen.contains(format)),
        );
        for format in &chosen {
            let finding = match bench.set(harness, &stream, format) {
                Err(refusal) => Finding::judged(Vec::new(), "refused", vec![refusal]),
                Ok(()) => judge_within_link(&mut bench, harness, &stream)?,
            };
            findings.push((format!("{}, {}", stream.label(), format.name()), finding));
        }
        if !chosen.is_empty() {
            bench.restore(harness, &stream);
        }
    }
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    Ok(bench.finish(harness, findings))
}

/// Joins `stream` in its format of the moment: its Talker Advertise takes
/// 75 % of the link or less, or there is none and no AVTPDU comes.
fn judge_within_link(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
) -> Result<Finding, HarnessError> {
    const LISTENS: Nanos = 200 * MILLISECOND;
    let (kind, index) = (stream.descriptor_type, stream.index);
    let entity = bench.atdecc.entity(harness, 0);
    let info = bench.atdecc.stream_info(harness, 0, kind, index);
    let (dut, stream_id) = match (entity, info) {
        (Ok(entity), Ok(info)) => (entity.id, info.stream_id.0),
        (Err(error), _) | (_, Err(error)) => {
            return Ok(Finding::inconclusive(format!(
                "the stream ID of {} cannot be read: {error}",
                stream.label()
            )));
        }
    };
    let mut peer = SrpPeer::new(harness, 0);
    for domain in BOTH_CLASSES {
        peer.declare_domain(harness.now(), domain);
    }
    peer.connect_dut_talker(harness, dut, index)?;
    let deadline = harness.now() + ADVERTISE_WAIT;
    let advertised = peer.wait_for_talker(harness, deadline, &mut |talker| {
        talker.stream_id == stream_id
    })?;
    peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
    let mut sent = 0;
    // A stream that reserves too much is wrong before it comes.
    let limit = most_reserved(bench.link_mbps);
    if advertised
        .as_ref()
        .is_none_or(|declaration| reserved(declaration) <= limit)
    {
        let deadline = harness.now() + LISTENS;
        peer.run_until(harness, deadline, &mut |event| {
            if let SrpEvent::Stream { inner, .. } = event
                && avtp_stream_id(inner.payload) == Some(stream_id)
            {
                sent += 1;
            }
            Control::Continue
        })?;
    }
    peer.disconnect_dut_talker(harness, dut, index)?;
    peer.finish(harness)?;
    let failures = match &advertised {
        Some(declaration) if reserved(declaration) > limit => vec![format!(
            "it advertises {} octets {} a class interval, {}, where the link has {} for streams",
            declaration.max_frame_size,
            declaration.max_interval_frames,
            gigabits(reserved(declaration)),
            gigabits(limit)
        )],
        None if sent > 0 => vec![format!(
            "it sends {sent} AVTPDUs without a Talker Advertise"
        )],
        _ => Vec::new(),
    };
    let passed = advertised.as_ref().map_or_else(
        || "neither advertised nor sent".to_owned(),
        |declaration| format!("it reserves {}", gigabits(reserved(declaration))),
    );
    Ok(Finding::judged(failures, passed, Vec::new()))
}

/// A raw stream input set to the lightest raw format, or left in the one
/// it has where the link has room for that.
fn raw_input(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
) -> Result<RawFormat, String> {
    let link_mbps = bench.link_mbps;
    let current = RawFormat::of(stream.current_format);
    if let Some(format) = current.filter(|format| has_room(format, link_mbps)) {
        return Ok(format);
    }
    let format = lightest(&raw_listed(stream), link_mbps, is_specified).ok_or_else(|| {
        format!(
            "{} lists no raw video the link has room for",
            stream.label()
        )
    })?;
    bench.set(harness, stream, &format)?;
    Ok(format)
}

/// The Listener state the DUT declares for a stream in `class` that takes
/// `frames` an interval, on `stream`.
fn answer_to(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    format: RawFormat,
    (unique_id, class, frames): (u16, SrClass, u16),
) -> Result<Result<Option<ListenerState>, String>, HarnessError> {
    let mut stream = raw_stream(session.peer.mac(), unique_id, format);
    let domain = class_domain(class);
    stream.declaration.priority = domain.priority;
    stream.declaration.vlan_id = domain.vlan_id;
    stream.declaration.max_interval_frames = frames;
    let stream_id = stream.stream_id();
    let state = session.bind(harness, input.index, stream, READY_WAIT)?;
    session.note(
        harness,
        format!(
            "{} bound to a stream of {} octets {frames} a Class {class:?} interval: {state:?}",
            input.label(),
            format.avtpdu_octets().unwrap_or(0),
        ),
    );
    session.unbind(harness, input.index, stream_id)?;
    Ok(state)
}

/// Whether a Listener state has the stream sent.
fn is_ready(state: Option<ListenerState>) -> bool {
    matches!(
        state,
        Some(ListenerState::Ready | ListenerState::ReadyFailed)
    )
}

fn run_takes_within_link(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    if let Some(outcome) = too_slow(&bench) {
        return Ok(outcome);
    }
    let link_mbps = bench.link_mbps;
    let inputs = streams_in_raw(&bench.model.streams.inputs);
    if inputs.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_INPUT, bench.evidence));
    }
    let mut chosen = Vec::new();
    for input in inputs {
        let format = raw_input(&mut bench, harness, &input);
        chosen.push((input, format));
    }
    let evidence = std::mem::take(&mut bench.evidence);
    let mut session = match Session::open(bench.atdecc, harness, false, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut findings = Vec::new();
    for (place, (input, format)) in (0u16..).zip(chosen) {
        let finding = match format {
            Ok(format) => judge_ready_within(
                &mut session,
                harness,
                &input,
                format,
                (link_mbps, 2 * place),
            )?,
            Err(reason) => Finding::inconclusive(reason),
        };
        session.restore(harness, &input);
        findings.push((input.label(), finding));
    }
    session.close(harness, combine(findings))
}

/// The first MaxIntervalFrames in Class B at which AVTPDUs of `octets`
/// take over 75 % of the link.
fn frames_beyond(octets: u16, link_mbps: u32) -> Option<u16> {
    let one = reserved_bits_per_second(octets, 1, SrClass::B);
    u16::try_from(most_reserved(link_mbps) / one + 1).ok()
}

fn judge_ready_within(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    format: RawFormat,
    (link_mbps, unique_id): (u32, u16),
) -> Result<Finding, HarnessError> {
    let octets = format.avtpdu_octets().unwrap_or(MOST_AVTPDU);
    let own = format.max_interval_frames(SrClass::B);
    let beyond = u16::try_from(octets)
        .ok()
        .and_then(|octets| frames_beyond(octets, link_mbps));
    let (Some(own), Some(beyond)) = (own, beyond) else {
        return Ok(Finding::inconclusive(format!(
            "{} has no reservation the tester can make too wide",
            format.name()
        )));
    };
    match answer_to(
        session,
        harness,
        input,
        format,
        (unique_id, SrClass::B, own),
    )? {
        Ok(state) if is_ready(state) => {}
        Ok(state) => {
            return Ok(Finding::inconclusive(format!(
                "it is not ready for a stream the link has room for either: {state:?}"
            )));
        }
        Err(reason) => return Ok(Finding::inconclusive(reason)),
    }
    let wide = (unique_id + 1, SrClass::B, beyond);
    Ok(match answer_to(session, harness, input, format, wide)? {
        Ok(state) if is_ready(state) => {
            let bits = reserved_bits_per_second(octets as u16, beyond, SrClass::B);
            Finding::judged(
                vec![format!(
                    "it declares Listener Ready for a raw stream of {}, over 75 % of a link of \
                     {link_mbps} Mb/s",
                    gigabits(bits)
                )],
                String::new(),
                Vec::new(),
            )
        }
        // A DUT that refuses CONNECT_RX for it does not receive it either.
        _ => Finding::judged(
            Vec::new(),
            "not ready for a raw stream over 75 % of the link",
            Vec::new(),
        ),
    })
}

// ---------------------------------------------------------------------
// EV-07: SR Class A

fn run_class_a(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let mut findings = Vec::new();
    if pics.has_role(Role::Talker) {
        let outputs = streams_in_raw(&bench.model.streams.outputs);
        if outputs.is_empty() {
            findings.push((
                "the STREAM_OUTPUTs".to_owned(),
                Finding::inconclusive(NO_RAW_OUTPUT),
            ));
        }
        for output in outputs {
            let finding = judge_class_a_output(&mut bench, harness, &output)?;
            findings.push((output.label(), finding));
        }
    }
    if pics.has_role(Role::Listener) {
        let inputs = streams_in_raw(&bench.model.streams.inputs);
        if inputs.is_empty() {
            findings.push((
                "the STREAM_INPUTs".to_owned(),
                Finding::inconclusive(NO_RAW_INPUT),
            ));
        }
        let mut chosen = Vec::new();
        for input in inputs {
            let format = raw_input(&mut bench, harness, &input);
            let flags = flags_now(&mut bench, harness, &input);
            chosen.push((input, format, flags));
        }
        if !chosen.is_empty() {
            let evidence = std::mem::take(&mut bench.evidence);
            let mut session = match Session::open(bench.atdecc, harness, false, evidence)? {
                Ok(session) => session,
                Err(outcome) => return Ok(outcome),
            };
            for (unique_id, (input, format, flags)) in (0u16..).zip(chosen) {
                let finding = match format.and_then(|format| Ok((format, flags?))) {
                    Ok((format, flags)) => {
                        let format = (format, flags);
                        judge_class_a_input(&mut session, harness, &input, format, unique_id)?
                    }
                    Err(reason) => Finding::inconclusive(reason),
                };
                session.restore(harness, &input);
                findings.push((input.label(), finding));
            }
            return session.close(harness, combine(findings));
        }
    }
    Ok(bench.finish(harness, findings))
}

/// The stream_flags of `stream` in its format of the moment.
fn flags_now(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
) -> Result<StreamFlags, String> {
    if RawFormat::of(stream.current_format).is_some() {
        return Ok(stream.flags);
    }
    let (kind, index) = (stream.descriptor_type, stream.index);
    let configuration = bench.model.streams.configuration;
    bench
        .atdecc
        .read_descriptor(harness, 0, configuration, kind, index)
        .ok()
        .and_then(|descriptor| MediaStream::from_descriptor(&descriptor))
        .map(|stream| stream.flags)
        .ok_or_else(|| format!("the descriptor of {} cannot be read", stream.label()))
}

fn lacks_class_a(flags: StreamFlags) -> Option<String> {
    (!flags.contains(StreamFlags::CLASS_A))
        .then(|| format!("its stream_flags {:#06x} leave out CLASS_A", flags.0))
}

fn judge_class_a_output(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
) -> Result<Finding, HarnessError> {
    let link_mbps = bench.link_mbps;
    let current = RawFormat::of(stream.current_format).filter(|format| has_room(format, link_mbps));
    let lightest = || lightest(&raw_listed(stream), link_mbps, is_specified);
    let Some(format) = current.or_else(lightest) else {
        return Ok(Finding::inconclusive(
            "it lists no raw video the link has room for",
        ));
    };
    let switched = format.stream_format() != stream.current_format;
    if switched && let Err(reason) = bench.set(harness, stream, &format) {
        return Ok(Finding::inconclusive(reason));
    }
    let flags = flags_now(bench, harness, stream);
    let taken = bench.take(
        harness,
        stream,
        &format,
        &[Domain::CLASS_A],
        &mut |_, _, _| {},
    )?;
    if switched {
        bench.restore(harness, stream);
    }
    let mut failures: Vec<String> = Vec::new();
    match flags {
        Ok(flags) => failures.extend(lacks_class_a(flags)),
        Err(reason) => return Ok(Finding::inconclusive(reason)),
    }
    match taken {
        Err(untaken) if untaken.withheld => {
            failures.push(format!(
                "with the tester in Class A alone, {}",
                untaken.reason
            ));
        }
        Err(untaken) if failures.is_empty() => {
            return Ok(Finding::inconclusive(untaken.reason));
        }
        Err(_) => {}
        Ok(joined) => {
            let declaration = &joined.declaration;
            let expected = format.max_interval_frames(SrClass::A);
            if class_of(declaration) != Some(SrClass::A) {
                failures.push(format!(
                    "it advertises raw video at priority {}, not Class A's",
                    declaration.priority
                ));
            } else if Some(declaration.max_interval_frames) != expected {
                failures.push(format!(
                    "it reserves {} frames a Class A interval, where {} takes {}",
                    declaration.max_interval_frames,
                    format.name(),
                    expected.unwrap_or(0)
                ));
            }
        }
    }
    Ok(Finding::judged(
        failures,
        "sends raw video in Class A",
        Vec::new(),
    ))
}

fn judge_class_a_input(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    (format, flags): (RawFormat, StreamFlags),
    unique_id: u16,
) -> Result<Finding, HarnessError> {
    let mut failures: Vec<String> = lacks_class_a(flags).into_iter().collect();
    let frames = format.max_interval_frames(SrClass::A).unwrap_or(1);
    let class_a = (unique_id, SrClass::A, frames);
    match answer_to(session, harness, input, format, class_a)? {
        Ok(state) if is_ready(state) => {}
        Ok(state) => failures.push(format!(
            "it declares no Listener Ready for {} in Class A: {state:?}",
            format.name()
        )),
        Err(reason) if failures.is_empty() => return Ok(Finding::inconclusive(reason)),
        Err(_) => {}
    }
    Ok(Finding::judged(
        failures,
        "ready for raw video in Class A",
        Vec::new(),
    ))
}

// ---------------------------------------------------------------------
// EV-08 and EV-26: what a talker offers

fn not_below(bench: Bench, harness: &dyn Harness, row: &str) -> Outcome {
    let asks = format!("the profile asks for this from {row}");
    Finding::new(Verdict::NotApplicable, asks, Vec::new()).outcome(harness.now(), bench.evidence)
}

fn run_720p_offered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let bench = open!(harness, pics);
    if bench.link_mbps < GBPS_1 {
        return Ok(not_below(bench, harness, "1 Gb/s"));
    }
    let outputs = &bench.model.streams.outputs;
    let is_720p = |format: &RawFormat| {
        format.is_basic() && format.size() == SIZE_720P && format.has_shared_rate()
    };
    let offering: Vec<&MediaStream> = outputs
        .iter()
        .filter(|stream| raw_listed(stream).iter().any(is_720p))
        .collect();
    let mut failures = Vec::new();
    if offering.is_empty() {
        failures.push(format!(
            "its STREAM_OUTPUTs list no raw 720p in 8-bit 4:2:2 and BT.709 at 24, 25 or 30 fps \
             without the pull-down, on a {} link",
            row_name(bench.link_mbps)
        ));
    }
    let standard = |stream: &&MediaStream| {
        bench
            .control(stream)
            .is_none_or(|control| control.options.contains(&u16::from(transfer::SDR)))
    };
    if !offering.is_empty() && !offering.iter().any(standard) {
        failures.push(
            "the transfer function CONTROL of its raw 720p has no option of standard dynamic range"
                .to_owned(),
        );
    }
    let finding = Finding::judged(
        failures,
        "raw 720p is offered in 8-bit 4:2:2 and BT.709, in standard dynamic range",
        vec![describe_raw(&raw_formats(outputs))],
    );
    Ok(finding.outcome(harness.now(), bench.evidence))
}

fn run_largest_offered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let bench = open!(harness, pics);
    if bench.link_mbps < GBPS_2_5 {
        return Ok(not_below(bench, harness, "2.5 Gb/s"));
    }
    let listed = raw_formats(&bench.model.streams.outputs);
    let finding = check_largest(&listed, pics, bench.link_mbps).recommended();
    Ok(finding.outcome(harness.now(), bench.evidence))
}

/// EV-26: raw video at each entry of the listener table, or at the source's
/// size and rate where they are smaller.
pub fn check_largest(listed: &[RawFormat], pics: &Pics, link_mbps: u32) -> Finding {
    let source_size = pics.video.source_max_size.map(|size| size.pixels());
    let source_rate = match pics.video.source_max_frame_rate {
        0 => u32::MAX,
        rate => rate,
    };
    let mut failures = Vec::new();
    for entry in listener_raw(link_mbps) {
        let size = source_size
            .filter(|source| pixels(*source) < pixels(entry.size))
            .unwrap_or(entry.size);
        let rate = entry.frame_rate.min(source_rate);
        let covers = |format: &RawFormat| {
            pixels(format.size()) >= pixels(size)
                && format.nominal_rate().is_some_and(|found| found >= rate)
                && format.fits(link_mbps)
        };
        if !listed.iter().any(covers) {
            failures.push(format!(
                "its STREAM_OUTPUTs list no raw {} at {rate} fps, on a {} link",
                size_name(size),
                row_name(link_mbps)
            ));
        }
    }
    Finding::judged(
        failures,
        "raw video is offered at the largest sizes and highest rates of its source for the link",
        vec![describe_raw(listed)],
    )
}

// ---------------------------------------------------------------------
// EV-17 and EV-18: what a listener takes

/// `plain`, a format of the Basic Video Profile, in each sampling a
/// listener takes from 2.5 Gb/s.
fn required_samplings(plain: RawFormat) -> [RawFormat; 3] {
    let in_444 = |color_space: u8| RawFormat {
        pixel_format: sampling::YUV444,
        color_space,
        ..plain
    };
    [plain, in_444(color::BT709), in_444(color::SRGB)]
}

/// Whether BV-54 checks `format`: raw video of the Basic Video Profile up
/// to 1080p at 30.
fn is_basic_requirement(format: &RawFormat) -> bool {
    let basic_row = tslan_cert_engine::video_limits::LinkRow::Gbps2_5.listener_raw();
    format.is_basic()
        && pixels(format.size()) <= pixels(basic_row.size)
        && format
            .nominal_rate()
            .is_some_and(|rate| rate <= basic_row.frame_rate)
}

/// What the samples of `format` are called.
fn sampling_name(format: &RawFormat) -> &'static str {
    match (format.color_space, format.pixel_format) {
        (color::SRGB, _) => "4:4:4 sRGB",
        (_, sampling::YUV444) => "4:4:4 BT.709",
        _ => "4:2:2 BT.709",
    }
}

/// EV-17: raw video at every picture size and required rate of the link's row,
/// in each sampling.
pub fn check_accepted(listed: &[RawFormat], link_mbps: u32) -> Finding {
    let mut missing: Vec<((u16, u16), &'static str, Vec<String>)> = Vec::new();
    for (size, rate) in required_pictures(link_mbps) {
        let Some(plain) = RawFormat::basic(size, rate) else {
            continue;
        };
        for format in required_samplings(plain) {
            if is_basic_requirement(&format) || listed.contains(&format) {
                continue;
            }
            let name = sampling_name(&format);
            let known = missing
                .iter_mut()
                .find(|(found, samples, _)| (*found, *samples) == (size, name));
            match known {
                Some((_, _, rates)) => rates.push(rate.to_string()),
                None => missing.push((size, name, vec![rate.to_string()])),
            }
        }
    }
    let failures = missing
        .into_iter()
        .map(|(size, name, rates)| {
            format!(
                "its STREAM_INPUTs do not list raw {} in 8-bit {name} at {} fps",
                size_name(size),
                rates.join(", ")
            )
        })
        .collect();
    Finding::judged(
        failures,
        format!(
            "raw video is accepted in 4:2:2, 4:4:4 and sRGB at each size and rate a {} link asks \
             for",
            row_name(link_mbps)
        ),
        vec![describe_raw(listed)],
    )
}

fn run_raw_accepted(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let bench = open!(harness, pics);
    if !takes_every_sampling(bench.link_mbps) {
        return Ok(not_below(bench, harness, "2.5 Gb/s"));
    }
    let listed = raw_formats(&bench.model.streams.inputs);
    let finding = check_accepted(&listed, bench.link_mbps);
    Ok(finding.outcome(harness.now(), bench.evidence))
}

fn run_raw_received(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let link_mbps = bench.link_mbps;
    if !takes_every_sampling(link_mbps) {
        return Ok(not_below(bench, harness, "2.5 Gb/s"));
    }
    let inputs = bench.model.streams.inputs.clone();
    let mut wanted: Vec<(&MediaStream, RawFormat)> = Vec::new();
    let mut failures = Vec::new();
    let formats = listener_raw(link_mbps)
        .iter()
        .filter_map(|entry| RawFormat::basic(entry.size, entry.frame_rate))
        .flat_map(required_samplings)
        .filter(|format| !is_basic_requirement(format) && has_room(format, link_mbps));
    for format in formats {
        match inputs
            .iter()
            .find(|input| raw_listed(input).contains(&format))
        {
            Some(input) => wanted.push((input, format)),
            None => failures.push(format!(
                "its STREAM_INPUTs do not list raw {} in 8-bit {} at {} fps",
                size_name(format.size()),
                sampling_name(&format),
                format.nominal_rate().unwrap_or(0)
            )),
        }
    }
    let evidence = std::mem::take(&mut bench.evidence);
    if wanted.is_empty() {
        let finding = Finding::judged(failures, String::new(), Vec::new());
        return Ok(finding.outcome(harness.now(), evidence));
    }
    let mut session = match Session::open(bench.atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut unjudged = None;
    let mut used: Vec<&MediaStream> = Vec::new();
    for (unique_id, (input, format)) in (0u16..).zip(&wanted) {
        if !used.iter().any(|known| known.index == input.index) {
            used.push(input);
        }
        match receive_raw(&mut session, harness, input, unique_id, *format)? {
            Ok(None) => {}
            Ok(Some(failure)) => failures.push(failure),
            Err(reason) => {
                unjudged = Some(reason);
                break;
            }
        }
    }
    for input in used {
        session.restore(harness, input);
    }
    let finding = match unjudged {
        Some(reason) if failures.is_empty() => Finding::inconclusive(reason),
        _ => Finding::judged(
            failures,
            format!(
                "takes raw video in each of the {} formats sent",
                wanted.len()
            ),
            Vec::new(),
        ),
    };
    session.close(harness, finding)
}

/// Whether the DUT is ready for `stream`, bound to `input`, or why that
/// leaves a test unjudged.
fn bind_ready(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    format: RawFormat,
) -> Result<Result<u64, String>, HarnessError> {
    let stream = raw_stream(session.peer.mac(), 0, format);
    let stream_id = stream.stream_id();
    let state = session.bind(harness, input.index, stream, READY_WAIT)?;
    Ok(match state {
        Ok(state) if is_ready(state) => Ok(stream_id),
        Ok(state) => Err(format!(
            "the DUT declared no Listener Ready for {}: {state:?}",
            format.name()
        )),
        Err(reason) => Err(reason),
    })
}

/// Sends 3 frames with `event` in `evt`, and gathers what the DUT tells the
/// observer meanwhile and for `after`: how many AVTPDUs went, and those.
fn send_event(
    session: &mut Session,
    harness: &mut dyn Harness,
    (stream_id, format, event): (u64, RawFormat, u8),
    after: Nanos,
) -> Result<(u64, Vec<Unsolicited>), HarnessError> {
    let sent = |peer: &mut SrpPeer| peer.stream_mut(stream_id).map_or(0, |stream| stream.sent);
    let before = sent(&mut session.peer);
    if let Some(stream) = session.peer.stream_mut(stream_id) {
        stream.builder = raw_builder_with(format, event);
    }
    let mut told = Vec::new();
    let mut listen = |event: &SrpEvent| {
        if let SrpEvent::Other { received } = event
            && let Some(notification) = tslan_cert_engine::atdecc::unsolicited(received)
            && notification.controller == OBSERVER
        {
            told.push(notification);
        }
        Control::Continue
    };
    session.peer.set_sending(harness.now(), stream_id, true);
    let end = harness.now() + format.frames_time(FRAMES_EACH).unwrap_or(SECOND);
    session.peer.run_until(harness, end, &mut listen)?;
    session.peer.set_sending(harness.now(), stream_id, false);
    let end = harness.now() + after;
    session.peer.run_until(harness, end, &mut listen)?;
    Ok((sent(&mut session.peer) - before, told))
}

/// The current value of `control`, read while a stream is bound.
fn value_in_session(
    session: &mut Session,
    harness: &mut dyn Harness,
    control: &StreamControl,
) -> Result<u16, String> {
    let index = control.index;
    let values = session
        .atdecc
        .control(harness, 0, index)
        .map_err(|error| format!("CONTROL {index} cannot be read: {error}"))?;
    control
        .value_in(&values)
        .ok_or_else(|| format!("CONTROL {index} has a value of {} octets", values.len()))
}

fn run_unknown_event(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const RESERVED: u8 = 5;
    let mut bench = open!(harness, pics);
    let link_mbps = bench.link_mbps;
    let plain = RawFormat::basic(SIZE_720P, BASE_RATE);
    let inputs = streams_in_raw(&bench.model.streams.inputs);
    let chosen = inputs.iter().find_map(|input| {
        let listed = raw_listed(input);
        let format = plain
            .filter(|format| listed.contains(format) && has_room(format, link_mbps))
            .or_else(|| lightest(&listed, link_mbps, RawFormat::is_basic))?;
        Some((input.clone(), format))
    });
    let Some((input, format)) = chosen else {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream input with raw video that fits the link",
            bench.evidence,
        ));
    };
    if let Err(reason) = bench.set(harness, &input, &format) {
        return Ok(Outcome::inconclusive(reason, bench.evidence));
    }
    let control = bench.control(&input);
    let evidence = std::mem::take(&mut bench.evidence);
    let mut session = match Session::open(bench.atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut events = vec![RESERVED];
    if pics.video_extended.hdr.is_empty() {
        events.extend([transfer::HLG, transfer::PQ]);
    }
    let bound = bind_ready(&mut session, harness, &input, format)?;
    let finding = match &bound {
        Ok(stream_id) => {
            let stream = (*stream_id, format);
            judge_events(
                &mut session,
                harness,
                &input,
                control.as_ref(),
                stream,
                &events,
            )?
        }
        Err(reason) => Finding::inconclusive(reason.clone()),
    };
    let stream_id = raw_stream(session.peer.mac(), 0, format).stream_id();
    session.unbind(harness, input.index, stream_id)?;
    session.restore(harness, &input);
    session.close(harness, finding)
}

/// EV-18: what the counters and the CONTROL say of each `evt` sent.
fn judge_events(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    control: Option<&StreamControl>,
    (stream_id, format): (u64, RawFormat),
    events: &[u8],
) -> Result<Finding, HarnessError> {
    let mut failures = Vec::new();
    for event in events {
        let before = session.counters(harness, input.index);
        let stream = (stream_id, format, *event);
        let (sent, _) = send_event(session, harness, stream, COUNTERS_SETTLE)?;
        let after = session.counters(harness, input.index);
        let (before, after) = match (before, after) {
            (Ok(before), Ok(after)) => (before, after),
            (Err(error), _) | (_, Err(error)) => {
                return Ok(Finding::inconclusive(format!(
                    "the counters of {} cannot be read: {error}",
                    input.label()
                )));
            }
        };
        session.note(
            harness,
            format!("evt {event}: {sent} AVTPDUs sent; counters {before:?} to {after:?}"),
        );
        let Some(received) = counted(before.frames_rx, after.frames_rx) else {
            return Ok(Finding::inconclusive(
                "the DUT does not report its stream input's FRAMES_RX, so what it takes cannot be \
                 seen",
            ));
        };
        if u64::from(received).abs_diff(sent) * 10 > sent {
            failures.push(format!(
                "FRAMES_RX counts {received} of {sent} AVTPDUs with an evt of {event}"
            ));
        }
        if let Some(refused @ 1..) = counted(before.unsupported_format, after.unsupported_format) {
            failures.push(format!(
                "UNSUPPORTED_FORMAT counts {refused} AVTPDUs with an evt of {event}"
            ));
        }
        if let Some(control) = control {
            match value_in_session(session, harness, control) {
                Ok(value) if value == u16::from(transfer::SDR) => {}
                Ok(value) => failures.push(format!(
                    "CONTROL {} says {} for an evt of {event}",
                    control.index,
                    transfer_name(value)
                )),
                Err(reason) => return Ok(Finding::inconclusive(reason)),
            }
        }
    }
    Ok(Finding::judged(
        failures,
        "raw video with an evt it does not know is taken as standard dynamic range",
        Vec::new(),
    ))
}

// ---------------------------------------------------------------------
// EV-23 and EV-25: the transfer function

/// `evt` over a stream's AVTPDUs.
#[derive(Debug, Default)]
struct Events {
    /// Each value, and how many AVTPDUs had it.
    seen: Vec<(u8, usize)>,
    previous: Option<RawHeader>,
    /// The first line in which it changed, not at the start of a frame.
    changed_within: Option<u16>,
}

impl Events {
    fn take(&mut self, header: &RawHeader) {
        match self
            .seen
            .iter_mut()
            .find(|(event, _)| *event == header.event)
        {
            Some((_, count)) => *count += 1,
            None => self.seen.push((header.event, 1)),
        }
        let previous = self.previous.replace(*header);
        if let Some(previous) = previous
            && header.line_number >= previous.line_number
            && header.sequence == previous.sequence.wrapping_add(1)
            && header.event != previous.event
        {
            self.changed_within.get_or_insert(header.line_number);
        }
    }

    /// The AVTPDUs whose `evt` is one `pick` takes.
    fn count(&self, pick: impl Fn(u8) -> bool) -> usize {
        self.seen
            .iter()
            .filter(|(event, _)| pick(*event))
            .map(|(_, count)| count)
            .sum()
    }
}

/// The options of `control` beside standard dynamic range.
fn high_options(control: &StreamControl) -> Vec<u16> {
    control
        .options
        .iter()
        .copied()
        .filter(|option| *option != u16::from(transfer::SDR))
        .collect()
}

fn run_high_dynamic_range(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let mut findings = Vec::new();
    for stream in raw_streams(&bench.model.streams.outputs) {
        let Some(control) = bench.control(&stream) else {
            let reason = "it has no transfer function CONTROL, which EV-25.1 checks";
            findings.push((stream.label(), Finding::inconclusive(reason)));
            continue;
        };
        let listed = raw_listed(&stream);
        let link_mbps = bench.link_mbps;
        let deep = lightest(&listed, link_mbps, takes_high_dynamic_range);
        let plain = lightest(&listed, link_mbps, RawFormat::is_basic);
        if deep.is_none() {
            let reason = "it lists no raw video in BT.2020 at 10 bits that the link has room for";
            findings.push((stream.label(), Finding::inconclusive(reason)));
        }
        for format in deep.into_iter().chain(plain) {
            let finding = match bench.set(harness, &stream, &format) {
                Ok(()) => judge_transfers(&mut bench, harness, &stream, &control, format)?,
                Err(reason) => Finding::inconclusive(reason),
            };
            findings.push((format!("{}, {}", stream.label(), format.name()), finding));
        }
        put_back(&mut bench, harness, &stream, &control);
    }
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    Ok(bench.finish(harness, findings))
}

/// Sets a stream's format and its transfer function back to what they were.
fn put_back(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    control: &StreamControl,
) {
    let first = control.current.unwrap_or(u16::from(transfer::SDR));
    let is_high = first != u16::from(transfer::SDR);
    if is_high {
        bench.restore(harness, stream);
    }
    if !control.read_only
        && let Err(reason) = bench.set_value(harness, control, first)
    {
        bench.note(harness, reason);
    }
    if !is_high {
        bench.restore(harness, stream);
    }
}

/// EV-23 in one format: each transfer function `control` lists, or the one
/// it has where it is read-only.
fn judge_transfers(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: &MediaStream,
    control: &StreamControl,
    format: RawFormat,
) -> Result<Finding, HarnessError> {
    let is_deep = takes_high_dynamic_range(&format);
    let mut failures = Vec::new();
    let mut notes = Vec::new();
    let mut judged = 0;
    for option in high_options(control) {
        if !control.read_only {
            match bench.set_value(harness, control, option) {
                Ok(true) => {}
                Ok(false) if is_deep => {
                    notes.push(format!("{} is refused", transfer_name(option)));
                    continue;
                }
                Ok(false) => {}
                Err(reason) => return Ok(Finding::inconclusive(reason)),
            }
        }
        // The DUT may have gone to another format to take the option.
        let now = bench
            .atdecc
            .stream_format(harness, 0, stream.descriptor_type, stream.index);
        let format = match now.map(RawFormat::of) {
            Ok(Some(format)) => format,
            Ok(None) => return Ok(Finding::inconclusive("it is no longer in raw video")),
            Err(error) => {
                return Ok(Finding::inconclusive(format!(
                    "its stream format cannot be read: {error}"
                )));
            }
        };
        let value = match bench.value(harness, control) {
            Ok(value) => value,
            Err(reason) => return Ok(Finding::inconclusive(reason)),
        };
        let mut events = Events::default();
        let taken = bench.take(
            harness,
            stream,
            &format,
            &BOTH_CLASSES,
            &mut |_, header, _| events.take(header),
        )?;
        if let Err(untaken) = taken {
            return Ok(Finding::inconclusive(untaken.reason));
        }
        judged += 1;
        failures.extend(event_failures(&events, &format, value));
        if control.read_only {
            break;
        }
    }
    if judged == 0 {
        return Ok(Finding::new(
            Verdict::Inconclusive,
            "the DUT took no transfer function of its CONTROL",
            notes,
        ));
    }
    let passed = if is_deep {
        "evt is what its CONTROL says"
    } else {
        "no HLG or PQ outside BT.2020 at 10 bits"
    };
    Ok(Finding::judged(failures, passed, notes))
}

/// What is wrong with the `evt` of a stream in `format` whose CONTROL says
/// `value`.
fn event_failures(events: &Events, format: &RawFormat, value: u16) -> Vec<String> {
    let mut failures = Vec::new();
    if let Some(line) = events.changed_within {
        failures.push(format!("evt changes on line {line}, within a frame"));
    }
    let high = events.count(|event| event == transfer::HLG || event == transfer::PQ);
    if !takes_high_dynamic_range(format) {
        if high > 0 {
            failures.push(format!(
                "{high} AVTPDUs have an evt of 1 or 2 in {}, which is not BT.2020 at 10 bits",
                format.name()
            ));
        }
        return failures;
    }
    let others = events.count(|event| u16::from(event) != value);
    if others > 0 {
        let seen: Vec<String> = events
            .seen
            .iter()
            .map(|(event, _)| event.to_string())
            .collect();
        failures.push(format!(
            "{others} AVTPDUs have another evt than the {value} of the CONTROL: {}",
            seen.join(", ")
        ));
    }
    failures
}

/// What is wrong with the CONTROL of `stream` (§5), if anything.
fn control_failures(
    stream: &MediaStream,
    control: Option<&StreamControl>,
    pics: &Pics,
) -> Vec<String> {
    let label = stream.label();
    let Some(control) = control else {
        return vec![format!(
            "{label} takes raw video, and no CONTROL of type {:#018x} is for it",
            TRANSFER_FUNCTION.0
        )];
    };
    let index = control.index;
    if control.value_type != ValueType::SELECTOR_UINT8 {
        return vec![format!(
            "CONTROL {index} has value type {:#06x}, not CONTROL_SELECTOR_UINT8",
            control.value_type.0
        )];
    }
    let mut expected = vec![u16::from(transfer::SDR)];
    expected.extend(
        pics.video_extended
            .hdr
            .iter()
            .map(|hdr| u16::from(hdr.code())),
    );
    let mut failures = Vec::new();
    for option in &expected {
        if !control.options.contains(option) {
            let name = transfer_name(*option);
            failures.push(format!("CONTROL {index} has no option of {name}"));
        }
    }
    for option in &control.options {
        if !expected.contains(option) {
            failures.push(format!(
                "CONTROL {index} has the option of {}, which the PICS does not give",
                transfer_name(*option)
            ));
        }
    }
    if stream.is_input() && !control.read_only {
        failures.push(format!(
            "CONTROL {index} of {label} is not read-only, though it is a listener's"
        ));
    }
    failures
}

/// The streams in raw video among `streams`, checked for their CONTROLs.
fn check_controls(bench: &Bench, streams: &[MediaStream], pics: &Pics) -> Finding {
    let failures = streams
        .iter()
        .flat_map(|stream| control_failures(stream, bench.control(stream).as_ref(), pics))
        .collect();
    let notes = bench
        .controls
        .iter()
        .map(|control| {
            let options: Vec<String> = control.options.iter().copied().map(transfer_name).collect();
            format!(
                "CONTROL {} is for {:?} {} and lists {}",
                control.index,
                control.stream.0,
                control.stream.1,
                options.join(", ")
            )
        })
        .collect();
    Finding::judged(
        failures,
        "each raw video stream has its transfer function CONTROL",
        notes,
    )
}

/// The tester's second controller, registered for the DUT's unsolicited
/// notifications.
fn observer(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Result<Atdecc, AtdeccError> {
    let entity = atdecc.entity(harness, 0)?;
    let mut observer = Atdecc::new(harness).with_controller(OBSERVER);
    observer.assume_entity(0, entity);
    observer.register_unsolicited(harness, 0)?;
    Ok(observer)
}

/// Whether a notification says that `control` is now `value`.
fn says(notification: &Unsolicited, dut: EntityId, control: &StreamControl, value: u16) -> bool {
    let commands = [AemCommandType::SET_CONTROL, AemCommandType::GET_CONTROL];
    let target = atdecc::aem::target_descriptor(&notification.payload);
    notification.entity == dut
        && commands.contains(&notification.command_type)
        && target == Some((DescriptorType::CONTROL, control.index))
        && notification
            .payload
            .get(4..)
            .and_then(|values| control.value_in(values))
            == Some(value)
}

fn run_talker_control(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let outputs = raw_streams(&bench.model.streams.outputs);
    if outputs.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_OUTPUT, bench.evidence));
    }
    let described = check_controls(&bench, &outputs, pics);
    if described.verdict != Verdict::Pass {
        return Ok(described.outcome(harness.now(), bench.evidence));
    }
    let link_mbps = bench.link_mbps;
    let chosen = outputs.iter().find_map(|stream| {
        let control = bench.control(stream).filter(|control| !control.read_only)?;
        let format = lightest(&raw_listed(stream), link_mbps, takes_high_dynamic_range)?;
        Some((stream, control, format))
    });
    let Some((stream, control, format)) = chosen else {
        let finding = Finding::new(
            Verdict::Inconclusive,
            "no transfer function CONTROL can be changed to see its notification: each is \
             read-only, or its stream lists no BT.2020 at 10 bits",
            described.notes,
        );
        return Ok(finding.outcome(harness.now(), bench.evidence));
    };
    let finding = match bench.set(harness, stream, &format) {
        Ok(()) => judge_talker_notification(&mut bench, harness, &control)?,
        Err(reason) => Finding::inconclusive(reason),
    };
    put_back(&mut bench, harness, stream, &control);
    let findings = vec![
        ("its CONTROLs".to_owned(), described),
        (stream.label(), finding),
    ];
    Ok(bench.finish(harness, findings))
}

/// EV-25: a change of `control` by the tester's own controller reaches its
/// second one.
fn judge_talker_notification(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    control: &StreamControl,
) -> Result<Finding, HarnessError> {
    let now = match bench.value(harness, control) {
        Ok(value) => value,
        Err(reason) => return Ok(Finding::inconclusive(reason)),
    };
    let Some(other) = control.options.iter().copied().find(|value| *value != now) else {
        return Ok(Finding::inconclusive("its CONTROL has one option only"));
    };
    let dut = match bench.atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => return Ok(Finding::inconclusive(error.to_string())),
    };
    let mut observer = match observer(&mut bench.atdecc, harness) {
        Ok(observer) => observer,
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => return Ok(Finding::inconclusive(error.to_string())),
    };
    let taken = bench.set_value(harness, control, other);
    let until = harness.now() + NOTIFICATION_WAIT;
    let told = collect_unsolicited(harness, 0, until, dut, &[OBSERVER])?.concat();
    if let Err(AtdeccError::Harness(error)) = observer.deregister_unsolicited(harness, 0) {
        return Err(error);
    }
    Ok(match taken {
        Err(reason) => Finding::inconclusive(reason),
        Ok(false) => Finding::inconclusive(format!(
            "the DUT refused {}, so no change could be made to see its notification",
            transfer_name(other)
        )),
        Ok(true) => judge_told(&told, dut, control, other),
    })
}

fn judge_told(told: &[Unsolicited], dut: EntityId, control: &StreamControl, value: u16) -> Finding {
    let failures = if told
        .iter()
        .any(|notification| says(notification, dut, control, value))
    {
        Vec::new()
    } else {
        vec![format!(
            "the DUT did not tell the registered controller within 1 s that CONTROL {} is now {}",
            control.index,
            transfer_name(value)
        )]
    };
    Finding::judged(
        failures,
        format!("a change to {} is notified", transfer_name(value)),
        Vec::new(),
    )
}

fn run_listener_control(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness, pics);
    let inputs = streams_in_raw(&bench.model.streams.inputs);
    if inputs.is_empty() {
        return Ok(Outcome::inconclusive(NO_RAW_INPUT, bench.evidence));
    }
    let described = check_controls(&bench, &inputs, pics);
    if described.verdict != Verdict::Pass {
        return Ok(described.outcome(harness.now(), bench.evidence));
    }
    let link_mbps = bench.link_mbps;
    let chosen = inputs.iter().find_map(|stream| {
        let control = bench.control(stream)?;
        let format = lightest(&raw_listed(stream), link_mbps, takes_high_dynamic_range)?;
        Some((stream, control, format))
    });
    let Some((input, control, format)) = chosen else {
        return Ok(Outcome::inconclusive(
            "no raw video stream input lists BT.2020 at 10 bits, to be sent HLG or PQ in",
            bench.evidence,
        ));
    };
    if let Err(reason) = bench.set(harness, input, &format) {
        return Ok(Outcome::inconclusive(reason, bench.evidence));
    }
    let evidence = std::mem::take(&mut bench.evidence);
    let mut session = match Session::open(bench.atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let finding = match bind_ready(&mut session, harness, input, format)? {
        Ok(stream_id) => judge_followed(&mut session, harness, &control, (stream_id, format))?,
        Err(reason) => Finding::inconclusive(reason),
    };
    let stream_id = raw_stream(session.peer.mac(), 0, format).stream_id();
    session.unbind(harness, input.index, stream_id)?;
    session.restore(harness, input);
    let findings = vec![
        ("its CONTROLs".to_owned(), described),
        (input.label(), finding),
    ];
    session.close(harness, combine(findings))
}

/// EV-25: a listener's CONTROL follows its stream from standard dynamic
/// range to HLG or PQ, and it tells the observer.
fn judge_followed(
    session: &mut Session,
    harness: &mut dyn Harness,
    control: &StreamControl,
    (stream_id, format): (u64, RawFormat),
) -> Result<Finding, HarnessError> {
    let dut = match session.atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => return Ok(Finding::inconclusive(error.to_string())),
    };
    let Some(high) = high_options(control).first().copied() else {
        return Ok(Finding::inconclusive("its CONTROL has one option only"));
    };
    let mut observer = match observer(&mut session.atdecc, harness) {
        Ok(observer) => observer,
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => return Ok(Finding::inconclusive(error.to_string())),
    };
    let mut failures = Vec::new();
    let mut unread = None;
    let mut last = Vec::new();
    for value in [u16::from(transfer::SDR), high] {
        let stream = (stream_id, format, value as u8);
        (_, last) = send_event(session, harness, stream, NOTIFICATION_WAIT)?;
        match value_in_session(session, harness, control) {
            Ok(found) if found == value => {}
            Ok(found) => failures.push(format!(
                "CONTROL {} says {} while the stream's evt says {}",
                control.index,
                transfer_name(found),
                transfer_name(value)
            )),
            Err(reason) => unread = Some(reason),
        }
    }
    if let Err(AtdeccError::Harness(error)) = observer.deregister_unsolicited(harness, 0) {
        return Err(error);
    }
    if let Some(reason) = unread {
        return Ok(Finding::inconclusive(reason));
    }
    if failures.is_empty() {
        return Ok(judge_told(&last, dut, control, high));
    }
    Ok(Finding::judged(failures, String::new(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_video::SIZE_1080P;
    use tslan_cert_engine::pics::PictureSize;
    use tslan_cert_engine::raw_limits::SIZE_4320P;

    use super::*;

    fn raw(size: (u16, u16), rate: u32) -> RawFormat {
        RawFormat::basic(size, rate).expect("a rate of Table 42")
    }

    /// Every format the profile asks for at `link_mbps`.
    fn every_format(link_mbps: u32) -> Vec<RawFormat> {
        required_pictures(link_mbps)
            .into_iter()
            .flat_map(|(size, rate)| required_samplings(raw(size, rate)))
            .collect()
    }

    #[test]
    fn a_listener_lists_its_whole_row() {
        for link_mbps in [2_500, 5_000, 10_000, 25_000, 40_000, 100_000, 200_000] {
            let formats = every_format(link_mbps);
            let verdict = |formats: &[RawFormat]| check_accepted(formats, link_mbps).verdict;
            assert_eq!(verdict(&formats), Verdict::Pass, "{link_mbps}");
            assert_eq!(verdict(&formats[1..]), Verdict::Pass, "{link_mbps}");
            assert_eq!(verdict(&formats[2..]), Verdict::Fail, "{link_mbps}");
        }
        assert_eq!(
            check_accepted(&every_format(2_500), 5_000).verdict,
            Verdict::Fail
        );
        let finding = check_accepted(
            &every_format(200_000)
                .into_iter()
                .filter(|format| format.size() != SIZE_4320P)
                .collect::<Vec<_>>(),
            200_000,
        );
        assert!(finding.summary.contains("4320"), "{}", finding.summary);
    }

    #[test]
    fn a_talkers_largest_raw_video_follows_its_source() {
        let mut pics = Pics::endpoint();
        let verdict =
            |pics: &Pics, listed: &[RawFormat]| check_largest(listed, pics, 2_500).verdict;
        let slow = [raw(SIZE_720P, 30)];
        let row = [raw(SIZE_1080P, 30), raw(SIZE_720P, 60)];
        assert_eq!(verdict(&pics, &slow), Verdict::Fail);
        assert_eq!(verdict(&pics, &row), Verdict::Pass);
        assert_eq!(verdict(&pics, &row[..1]), Verdict::Fail);
        assert_eq!(verdict(&pics, &[raw(SIZE_1080P, 60)]), Verdict::Fail);
        pics.video.source_max_frame_rate = 30;
        assert_eq!(verdict(&pics, &row[..1]), Verdict::Pass);
        pics.video.source_max_size = Some(PictureSize::Hd720);
        assert_eq!(verdict(&pics, &slow), Verdict::Pass);
    }

    #[test]
    fn the_forbidden_pairs_are_named() {
        let plain = raw(SIZE_720P, 30);
        let with = |pixel_depth: u8, pixel_format: u8, color_space: u8| RawFormat {
            pixel_depth,
            pixel_format,
            color_space,
            ..plain
        };
        for (format, forbidden) in [
            (plain, false),
            (with(depth::BITS_8, sampling::YUV422, color::SRGB), true),
            (with(depth::BITS_8, sampling::YUV444, color::SRGB), false),
            (with(depth::BITS_10, sampling::YUV444, color::SRGB), false),
            (with(depth::BITS_8, sampling::YUV444, color::BT2020), true),
            (with(depth::BITS_10, sampling::YUV422, color::BT2020), false),
            (with(depth::BITS_10, sampling::YUV422, color::BT709), false),
        ] {
            assert_eq!(forbidden_pair(&format).is_some(), forbidden, "{format:?}");
            assert_eq!(is_specified(&format), !forbidden, "{format:?}");
        }
    }

    #[test]
    fn evt_changes_where_a_frame_starts_only() {
        let format = RawFormat {
            pixel_depth: depth::BITS_10,
            color_space: color::BT2020,
            ..raw(SIZE_720P, 30)
        };
        let in_frame = format.avtpdus_per_frame().expect("a packing");
        let events = |change_at: usize| {
            let mut events = Events::default();
            let mut before = raw_builder_with(format, transfer::SDR);
            let mut after = raw_builder_with(format, transfer::HLG);
            for index in 0..2 * in_frame {
                let context = tslan_cert_engine::srp::FrameContext {
                    stream_id: 1,
                    sequence: index as u8,
                    timestamp: 0,
                    index: index as u64,
                };
                let avtpdus = [before(&context), after(&context)];
                let avtpdu = &avtpdus[usize::from(index >= change_at)];
                events.take(&RawHeader::parse(avtpdu).expect("a header"));
            }
            events
        };
        assert_eq!(events(in_frame).changed_within, None);
        assert_eq!(events(in_frame + 6).changed_within, Some(3));
        let hlg = events(0);
        assert!(event_failures(&hlg, &format, transfer::HLG.into()).is_empty());
        assert_eq!(event_failures(&hlg, &format, transfer::SDR.into()).len(), 1);
        let plain = raw(SIZE_720P, 30);
        assert_eq!(event_failures(&hlg, &plain, transfer::HLG.into()).len(), 1);
    }
}
