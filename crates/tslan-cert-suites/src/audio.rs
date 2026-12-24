//! Tests of the Basic Audio Profile (BA) and the Extended Audio Profile
//! (EA).
//!
//! Each reads the DUT's stream outputs, if it is a talker, and its stream
//! inputs, if it is a listener, through its ATDECC entity, and checks the
//! AAF formats they list: the bit depths and rate of the samples, the SR
//! classes, which follow from the samples a frame carries, the stream
//! sizes in each class, and that every frame fits one Ethernet frame.
//! The checks themselves are functions over what was read, so they are
//! tested here on made-up descriptors as well as against the simulated
//! DUT.
//!
//! Three tests take the DUT's talker's streams as their listener, through
//! MSRP: that its frames fit one Ethernet frame, that its audio takes the
//! stream's channels from the lowest up, and that it sends no Class B
//! stream at Class A's frame rate. The units, clusters and mappings behind
//! the streams are in [`crate::media_model`].

use std::collections::{BTreeMap, BTreeSet};

use atdecc::descriptor::DescriptorType;
use atdecc::stream_format::StreamFormat;
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::media::{self, MediaModel, MediaStream};
use tslan_cert_engine::media_audio::{
    self, AafFormat, AafReport, BASIC_RATE, BIT_DEPTHS, EXTENDED_RATES, MOST_AVTPDU, STREAM_SIZES,
    class_name, rate_name,
};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::playback::{self, APART, OPERATOR_TONE, OutputHeard, TONES, tone_builder};
use tslan_cert_engine::srp::{
    AafLayout, Domain, ListenerState, SrpEvent, SrpPeer, TalkerDeclaration, avtp_stream_id,
    class_domain,
};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, OperatorTask, Outcome, SECOND, Verdict,
};

use crate::{Observes, Pics, Role, SrClass, TestCase, UntestedRequirement};

/// Requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[];

/// The tests of both audio profiles.
pub static TESTS: [TestCase; 14] = [
    TestCase {
        id: "BA-01.1",
        requirement: "BA-01",
        title: "AAF of 24 and 32 bits at 48 kHz",
        purpose: "Reads each audio stream input and output the DUT's roles use and checks that \
            every stream size it lists at 48 kHz, in each SR class, is listed both in 24-bit and \
            in 32-bit samples in 32-bit integers.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_bit_depths,
    },
    TestCase {
        id: "BA-02.1",
        requirement: "BA-02",
        title: "Class B formats at 48 kHz",
        purpose: "Checks that the audio streams of each role the DUT plays list an AAF format \
            at 48 kHz with 12 samples a frame, one frame every 250 µs: SR Class B.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_class_b,
    },
    TestCase {
        id: "BA-03.1",
        requirement: "BA-03",
        title: "Class A formats where claimed",
        purpose: "For a DUT whose PICS claims SR Class A, checks that the audio streams of each \
            role it plays list an AAF format at 48 kHz with 6 samples a frame, one frame every \
            125 µs.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: claims_class_a,
        ports: 1,
        run: run_class_a,
    },
    TestCase {
        id: "BA-04.1",
        requirement: "BA-04",
        title: "2 and 8 channels in each class",
        purpose: "Checks that in each SR class the DUT's audio streams offer at 48 kHz, they \
            list both a 2-channel and an 8-channel AAF format.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_two_and_eight,
    },
    TestCase {
        id: "BA-05.1",
        requirement: "BA-05",
        title: "Every smaller stream size listed",
        purpose: "Finds the largest stream the DUT's audio streams list in each SR class at 48 \
            kHz, and checks that they list every smaller size of the table, 2, 8, 16 and 32 \
            channels, that fits one Ethernet frame.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_smaller_sizes,
    },
    TestCase {
        id: "BA-06.1",
        requirement: "BA-06",
        title: "No listed format over 1500 octets",
        purpose: "Works out the AVTPDU of every AAF format the DUT's audio streams list, from \
            its channels, samples a frame and sample size, and checks that none is over 1500 \
            octets.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_frame_size,
    },
    TestCase {
        id: "BA-06.2",
        requirement: "BA-06",
        title: "AAF frames on the wire within 1500",
        purpose: "Joins the stream of the DUT's first AAF stream output as its listener, \
            through MSRP, takes 1 s of it, and checks that every AVTPDU is at most 1500 octets.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: audio_talkers,
        ports: 1,
        run: run_stream_frame_size,
    },
    TestCase {
        id: "BA-07.1",
        requirement: "BA-07",
        title: "Audio from channel 1 up, the rest empty",
        purpose: "Joins the stream of the DUT's first AAF stream output as its listener, \
            through MSRP, takes 1 s of it, and checks that only the lowest channels carry \
            signal, as many as the PICS says the talker sends (talker_channels). The DUT \
            has to send sound, such as a test tone, for the channels in use to show.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: audio_talkers,
        ports: 1,
        run: run_channel_use,
    },
    TestCase {
        id: PLAYBACK,
        requirement: "BA-07",
        title: "Listener plays channels from 1 up",
        purpose: "Streams AAF to the DUT's first stream input, as its talker, and checks that \
            the listener plays the stream's channels from the lowest up: channel 1 at its audio \
            output 1, and so on, for the channels the PICS says it plays (listener_channels). \
            It puts a 1 kHz tone in one channel at a time and asks the operator whether it \
            plays from that output alone. With an audio input on the DUT's outputs \
            (--audio-in), it puts a tone of its own in each channel at once instead, records \
            the outputs and checks that each plays its own channel's tone.",
        observes: Observes::WireAndOutputs,
        duration_seconds: 10,
        applies: audio_listeners,
        ports: 1,
        run: run_playback,
    },
    TestCase {
        id: "BA-08.1",
        requirement: "BA-08",
        title: "No Class B stream at Class A's rate",
        purpose: "Joins the stream of each of the DUT's AAF stream outputs as its listener, \
            through MSRP, takes 1 s of it, and checks that none it sends in Class B, by the \
            priority of its Talker Advertise, comes at Class A's frame rate: 6-sample frames \
            at 48 kHz, 8000 a second. The profile only recommends against it, so such a \
            stream gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: audio_talkers,
        ports: 1,
        run: run_class_b_frame_rate,
    },
    TestCase {
        id: "EA-01.1",
        requirement: "EA-01",
        title: "Class A at 48 kHz, no exemption",
        purpose: "Checks that the audio streams of each role the DUT plays list an AAF format \
            at 48 kHz with 6 samples a frame, SR Class A, which the Extended Audio Profile \
            requires of every device.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: extended_endpoints,
        ports: 1,
        run: run_extended_class_a,
    },
    TestCase {
        id: "EA-02.1",
        requirement: "EA-02",
        title: "Both bit depths at 96 and 192 kHz",
        purpose: "Checks that the audio streams of each role the DUT plays list an AAF format of \
            24-bit samples and one of 32-bit samples, both in 32-bit integers, at 96 kHz and at \
            192 kHz.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: extended_endpoints,
        ports: 1,
        run: run_extended_rates,
    },
    TestCase {
        id: "EA-03.1",
        requirement: "EA-03",
        title: "Both classes at 96 and 192 kHz",
        purpose: "Checks that at 96 kHz and at 192 kHz the DUT's audio streams list AAF formats \
            in SR Class A and in Class B, with the table's samples a frame: 12 and 24 at 96 \
            kHz, 24 and 48 at 192 kHz.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: extended_endpoints,
        ports: 1,
        run: run_extended_classes,
    },
    TestCase {
        id: "EA-04.1",
        requirement: "EA-04",
        title: "2 and 8 channels at 96 and 192 kHz",
        purpose: "Checks that at 96 kHz and at 192 kHz, in each SR class the DUT's audio \
            streams offer, they list a 2-channel AAF format, and an 8-channel one where its \
            frames fit one Ethernet frame.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: extended_endpoints,
        ports: 1,
        run: run_extended_sizes,
    },
];

/// A test for an endpoint that claims either audio profile. The Extended
/// Audio Profile includes the Basic one (EA-01), so the Basic tests apply
/// to both.
pub fn audio_endpoints(pics: &Pics) -> Option<&'static str> {
    if !pics.claims("audio_basic") && !pics.claims("audio_extended") {
        return Some("the DUT claims neither audio profile");
    }
    crate::endpoints(pics)
}

/// A test for a talker of either audio profile.
pub fn audio_talkers(pics: &Pics) -> Option<&'static str> {
    audio_endpoints(pics).or_else(|| crate::talkers(pics))
}

/// A test for a listener of either audio profile.
pub fn audio_listeners(pics: &Pics) -> Option<&'static str> {
    audio_endpoints(pics).or_else(|| crate::listeners(pics))
}

/// The test of what the DUT's listener plays at its outputs.
pub const PLAYBACK: &str = "BA-07.2";

/// Whether `test` needs the operator to listen, with `audio_inputs` outputs recorded.
pub fn needs_operator(test: &str, audio_inputs: u16) -> bool {
    test == PLAYBACK && audio_inputs == 0
}

/// A test for an endpoint of the Extended Audio Profile.
pub fn extended_endpoints(pics: &Pics) -> Option<&'static str> {
    if !pics.claims("audio_extended") {
        return Some("the DUT does not claim the Extended Audio Profile");
    }
    crate::endpoints(pics)
}

/// BA-03's test, for a Basic Audio endpoint that claims SR Class A. An
/// Extended Audio endpoint must support Class A whatever it claims, which
/// EA-01's test checks.
fn claims_class_a(pics: &Pics) -> Option<&'static str> {
    audio_endpoints(pics).or_else(|| {
        if pics.claims("audio_extended") {
            Some("the DUT claims Extended Audio, whose EA-01 requires SR Class A of it")
        } else if !pics.sr_classes.contains(&SrClass::A) {
            Some("the DUT does not claim SR Class A")
        } else {
            None
        }
    })
}

/// A check over the DUT's streams, as its descriptors list them.
pub(crate) type Check = fn(&MediaModel, &Pics) -> Finding;

/// What a check found: its verdict, a summary, and the notes for its
/// evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// PASS, FAIL, WARN or INCONCLUSIVE.
    pub verdict: Verdict,
    /// One line, for the outcome's summary.
    pub summary: String,
    /// What was read or received, and every failure, for the evidence.
    pub notes: Vec<String>,
}

impl Finding {
    pub(crate) fn new(verdict: Verdict, summary: impl Into<String>, notes: Vec<String>) -> Self {
        Self {
            verdict,
            summary: summary.into(),
            notes,
        }
    }

    pub(crate) fn inconclusive(summary: impl Into<String>) -> Self {
        Self::new(Verdict::Inconclusive, summary, Vec::new())
    }

    /// PASS with `passed` where nothing failed, or FAIL with the first
    /// failure as its summary and every failure among the notes.
    pub(crate) fn judged(
        failures: Vec<String>,
        passed: impl Into<String>,
        notes: Vec<String>,
    ) -> Self {
        match failures.first() {
            None => Self::new(Verdict::Pass, passed, notes),
            Some(first) => {
                let summary = match failures.len() {
                    1 => first.clone(),
                    count => format!("{first}, and {} more", count - 1),
                };
                let mut all = notes;
                all.extend(failures);
                Self::new(Verdict::Fail, summary, all)
            }
        }
    }

    /// The same finding for a recommendation: WARN where it would FAIL.
    pub(crate) fn recommended(mut self) -> Self {
        if self.verdict == Verdict::Fail {
            self.verdict = Verdict::Warn;
        }
        self
    }

    /// The outcome, its notes added to `evidence` at `time`.
    pub(crate) fn outcome(self, time: Nanos, mut evidence: Vec<Evidence>) -> Outcome {
        evidence.extend(self.notes.into_iter().map(|note| Evidence { time, note }));
        Outcome::new(self.verdict, self.summary, evidence)
    }
}

/// Reads the DUT's streams through its ATDECC entity: the controller,
/// the streams and the evidence that names the entity, or the outcome
/// when they cannot be read.
pub(crate) fn read_streams(
    harness: &mut dyn Harness,
) -> Result<(Atdecc, MediaModel, Vec<Evidence>), Outcome> {
    let mut atdecc = Atdecc::new(harness);
    match media::read_model(&mut atdecc, harness, 0) {
        Ok(model) => {
            let entity = atdecc
                .entity(harness, 0)
                .map_or_else(|error| error.to_string(), |entity| entity.to_string());
            let note = format!(
                "read the descriptors of {entity}: {} stream inputs and {} stream outputs",
                model.inputs.len(),
                model.outputs.len()
            );
            let evidence = vec![Evidence {
                time: harness.now(),
                note,
            }];
            Ok((atdecc, model, evidence))
        }
        Err(error) => Err(Outcome::inconclusive(
            format!("the DUT's streams cannot be read: {error}"),
            Vec::new(),
        )),
    }
}

/// The streams one of the DUT's roles uses: its stream outputs as a
/// talker, its stream inputs as a listener.
pub(crate) struct Side<'a> {
    /// "talker" or "listener".
    pub(crate) role: &'static str,
    /// "STREAM_OUTPUT" or "STREAM_INPUT".
    pub(crate) descriptor: &'static str,
    pub(crate) streams: Vec<&'a MediaStream>,
}

impl Side<'_> {
    /// Every format its streams list, each once, in order.
    pub(crate) fn formats(&self) -> Vec<StreamFormat> {
        let mut formats: Vec<StreamFormat> = Vec::new();
        for format in self.streams.iter().flat_map(|stream| &stream.formats) {
            if !formats.contains(format) {
                formats.push(*format);
            }
        }
        formats
    }
}

/// The sides of the DUT its PICS claims, each with the streams `keep`
/// picks.
pub(crate) fn sides<'a>(
    model: &'a MediaModel,
    pics: &Pics,
    keep: fn(&MediaStream) -> bool,
) -> Vec<Side<'a>> {
    let mut sides = Vec::new();
    if pics.has_role(Role::Talker) {
        sides.push(Side {
            role: "talker",
            descriptor: "STREAM_OUTPUT",
            streams: model.outputs.iter().filter(|stream| keep(stream)).collect(),
        });
    }
    if pics.has_role(Role::Listener) {
        sides.push(Side {
            role: "listener",
            descriptor: "STREAM_INPUT",
            streams: model.inputs.iter().filter(|stream| keep(stream)).collect(),
        });
    }
    sides
}

/// The AAF formats `formats` list, by rate, class and bit depth, such as
/// "48 kHz Class A: 2, 8 ch of 24 and 32 bits; Class B: 2, 8 ch of 24 bits".
pub fn describe_aaf(formats: &[StreamFormat]) -> String {
    type Sizes = BTreeMap<(u16, bool), BTreeSet<String>>;
    let mut by_rate: BTreeMap<u32, BTreeMap<String, Sizes>> = BTreeMap::new();
    for format in formats.iter().filter_map(|format| AafFormat::of(*format)) {
        let class = format.class().map_or_else(
            || format!("{} samples a frame", format.samples_per_frame),
            |class| class_name(class).to_owned(),
        );
        let packing = if format.sample_format == avb_stream::aaf::sample_format::INT_32 {
            format.bit_depth.to_string()
        } else {
            format!("{} packed", format.bit_depth)
        };
        by_rate
            .entry(format.rate)
            .or_default()
            .entry(class)
            .or_default()
            .entry((format.channels, format.up_to))
            .or_default()
            .insert(packing);
    }
    if by_rate.is_empty() {
        return "no AAF format".to_owned();
    }
    by_rate
        .iter()
        .map(|(rate, classes)| {
            let classes: Vec<String> = classes
                .iter()
                .map(|(class, sizes)| format!("{class}: {}", describe_sizes(sizes)))
                .collect();
            format!("{} {}", rate_name(*rate), classes.join("; "))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The stream sizes of one class, those of the same bit depths together:
/// "2, 8 ch of 24 and 32 bits".
fn describe_sizes(sizes: &BTreeMap<(u16, bool), BTreeSet<String>>) -> String {
    let mut by_depths: BTreeMap<&BTreeSet<String>, Vec<String>> = BTreeMap::new();
    for ((count, up_to), depths) in sizes {
        let size = if *up_to {
            format!("up to {count}")
        } else {
            count.to_string()
        };
        by_depths.entry(depths).or_default().push(size);
    }
    by_depths
        .into_iter()
        .map(|(depths, sizes)| {
            let depths: Vec<&str> = depths.iter().map(String::as_str).collect();
            format!("{} ch of {} bits", sizes.join(", "), depths.join(" and "))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Checks each side's audio streams with `check`, which gives what it
/// found wrong: INCONCLUSIVE where a side has no audio stream to check.
fn judge_sides(
    model: &MediaModel,
    pics: &Pics,
    passed: &str,
    check: impl Fn(&Side) -> Vec<String>,
) -> Finding {
    let sides = sides(model, pics, MediaStream::is_audio);
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for side in &sides {
        if side.streams.is_empty() {
            return Finding::inconclusive(format!(
                "the DUT lists no audio {}, so it cannot be checked as a {}",
                side.descriptor, side.role
            ));
        }
        let labels: Vec<String> = side.streams.iter().map(|stream| stream.label()).collect();
        notes.push(format!(
            "as a {}, {} list {}",
            side.role,
            labels.join(", "),
            describe_aaf(&side.formats())
        ));
        failures.extend(
            check(side)
                .into_iter()
                .map(|failure| format!("as a {}, {failure}", side.role)),
        );
    }
    if sides.is_empty() {
        return Finding::inconclusive("the PICS claims neither talker nor listener");
    }
    Finding::judged(failures, passed, notes)
}

/// BA-01: every size and class an audio stream lists at 48 kHz, it lists in
/// 24-bit and in 32-bit samples in 32-bit integers.
pub fn check_bit_depths(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "every audio stream lists its sizes at 48 kHz in 24-bit and in 32-bit samples",
        |side| {
            side.streams
                .iter()
                .flat_map(|stream| {
                    media_audio::bit_depth_problems(&stream.formats, BASIC_RATE)
                        .into_iter()
                        .map(|problem| format!("{} {problem}", stream.label()))
                })
                .collect()
        },
    )
}

/// Whether a side lists AAF at `rate` in `class`, or what it lacks.
fn lacks_class(side: &Side, rate: u32, class: SrClass) -> Option<String> {
    let formats = side.formats();
    (!media_audio::classes_at(&formats, rate).contains(&class)).then(|| {
        format!(
            "its {}s list no {} AAF format at {}, {} samples a frame",
            side.descriptor,
            class_name(class),
            rate_name(rate),
            media_audio::samples_per_frame(rate, class)
        )
    })
}

/// BA-02: Class B at 48 kHz.
pub fn check_class_b(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list Class B at 48 kHz, 12 samples a frame",
        |side| {
            lacks_class(side, BASIC_RATE, SrClass::B)
                .into_iter()
                .collect()
        },
    )
}

/// BA-03 and EA-01: Class A at 48 kHz.
pub fn check_class_a(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list Class A at 48 kHz, 6 samples a frame",
        |side| {
            lacks_class(side, BASIC_RATE, SrClass::A)
                .into_iter()
                .collect()
        },
    )
}

/// The stream sizes of `required` a side lacks at `rate` in each class
/// it offers there, where they fit one Ethernet frame.
fn lacks_sizes(side: &Side, rate: u32, required: &[u16]) -> Vec<String> {
    let formats = side.formats();
    let mut failures = Vec::new();
    for class in media_audio::classes_at(&formats, rate) {
        for &size in required {
            if media_audio::fits(rate, class, size)
                && !media_audio::offers(&formats, rate, class, size)
            {
                failures.push(format!(
                    "its {}s list no {size}-channel {} AAF format at {}",
                    side.descriptor,
                    class_name(class),
                    rate_name(rate)
                ));
            }
        }
    }
    failures
}

/// BA-04: 2 and 8 channels in each class at 48 kHz.
pub fn check_two_and_eight(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list 2 and 8 channels in each class they offer at 48 kHz",
        |side| lacks_sizes(side, BASIC_RATE, &[2, 8]),
    )
}

/// BA-05: below the largest stream listed in each class at 48 kHz, every
/// smaller size of the table that fits.
pub fn check_smaller_sizes(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list every size of the table below their largest at 48 kHz",
        |side| {
            let formats = side.formats();
            let aaf = media_audio::aaf_formats(&formats);
            let mut failures = Vec::new();
            for class in media_audio::classes_at(&formats, BASIC_RATE) {
                let largest = aaf
                    .iter()
                    .filter(|format| format.rate == BASIC_RATE && format.class() == Some(class))
                    .map(|format| format.channels)
                    .max()
                    .unwrap_or(0);
                for size in STREAM_SIZES {
                    if size < largest
                        && media_audio::fits(BASIC_RATE, class, size)
                        && !media_audio::offers(&formats, BASIC_RATE, class, size)
                    {
                        failures.push(format!(
                            "its {}s list {largest} channels in {} at 48 kHz but not {size}",
                            side.descriptor,
                            class_name(class)
                        ));
                    }
                }
            }
            failures
        },
    )
}

/// BA-06: no AAF format listed whose AVTPDU is over 1500 octets.
pub fn check_frame_size(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "every AAF format listed fits an AVTPDU of 1500 octets",
        |side| {
            let mut failures = Vec::new();
            for stream in &side.streams {
                for format in stream
                    .formats
                    .iter()
                    .filter_map(|format| AafFormat::of(*format))
                {
                    let length = format.pdu_length();
                    if length > MOST_AVTPDU {
                        failures.push(format!(
                            "{} lists {} channels at {} with {} samples a frame, an AVTPDU of \
                             {length} octets",
                            stream.label(),
                            format.channels,
                            rate_name(format.rate),
                            format.samples_per_frame
                        ));
                    }
                }
            }
            failures
        },
    )
}

/// EA-02: AAF in 24-bit and in 32-bit samples at 96 and 192 kHz.
pub fn check_extended_rates(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list AAF of 24-bit and of 32-bit samples at 96 and 192 kHz",
        |side| {
            let formats = side.formats();
            let aaf = media_audio::aaf_formats(&formats);
            EXTENDED_RATES
                .into_iter()
                .flat_map(|rate| BIT_DEPTHS.map(|bit_depth| (rate, bit_depth)))
                .filter(|(rate, bit_depth)| {
                    !aaf.iter()
                        .any(|format| format.rate == *rate && format.is_at_depth(*bit_depth))
                })
                .map(|(rate, bit_depth)| {
                    format!(
                        "its {}s list no AAF format of {bit_depth}-bit samples in 32-bit integers \
                         at {}",
                        side.descriptor,
                        rate_name(rate)
                    )
                })
                .collect()
        },
    )
}

/// EA-03: Class A and Class B at 96 and 192 kHz.
pub fn check_extended_classes(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list Class A and Class B at 96 and 192 kHz",
        |side| {
            EXTENDED_RATES
                .into_iter()
                .flat_map(|rate| [(rate, SrClass::A), (rate, SrClass::B)])
                .filter_map(|(rate, class)| lacks_class(side, rate, class))
                .collect()
        },
    )
}

/// EA-04: 2 channels, and 8 where they fit, at 96 and 192 kHz.
pub fn check_extended_sizes(model: &MediaModel, pics: &Pics) -> Finding {
    judge_sides(
        model,
        pics,
        "the audio streams list 2 channels, and 8 where they fit, in each class at 96 and \
         192 kHz",
        |side| {
            EXTENDED_RATES
                .into_iter()
                .flat_map(|rate| lacks_sizes(side, rate, &[2, 8]))
                .collect()
        },
    )
}

/// BA-06 on the wire: every AVTPDU of the DUT's stream is at most 1500
/// octets.
pub fn check_stream_frame_size(report: &AafReport) -> Finding {
    if report.frames == 0 {
        return Finding::inconclusive("the tester received no AAF frame of the DUT's stream");
    }
    let note = format!(
        "received {} AAF frames, the longest AVTPDU {} octets",
        report.frames, report.largest_avtpdu
    );
    let failures = if report.largest_avtpdu > MOST_AVTPDU {
        vec![format!(
            "an AVTPDU of {} octets, over {MOST_AVTPDU}",
            report.largest_avtpdu
        )]
    } else {
        Vec::new()
    };
    Finding::judged(
        failures,
        format!(
            "every AVTPDU is at most {MOST_AVTPDU} octets, the longest {}",
            report.largest_avtpdu
        ),
        vec![note],
    )
}

/// BA-07: the talker's `talker_channels` channels take the stream's from
/// the lowest up, and the rest are empty.
pub fn check_channel_use(report: &AafReport, talker_channels: u16) -> Finding {
    if report.frames == 0 {
        return Finding::inconclusive("the tester received no AAF frame of the DUT's stream");
    }
    if talker_channels == 0 {
        return Finding::inconclusive(
            "the PICS does not give talker_channels, the channels the talker has to send, so \
             the unused channels are not known",
        );
    }
    let carried = report.active_channels.len();
    let used = usize::from(talker_channels).min(carried);
    let active: Vec<usize> = report
        .active_channels
        .iter()
        .enumerate()
        .filter(|(_, active)| **active)
        .map(|(channel, _)| channel + 1)
        .collect();
    let named: Vec<String> = active.iter().map(usize::to_string).collect();
    let note = format!(
        "{carried} channels in the stream, {talker_channels} to send; signal in channels {}",
        if named.is_empty() {
            "none".to_owned()
        } else {
            named.join(", ")
        }
    );
    if active.is_empty() {
        return Finding::new(
            Verdict::Inconclusive,
            "every channel is silent, so the channels in use cannot be seen",
            vec![note],
        );
    }
    let failures: Vec<String> = active
        .iter()
        .filter(|channel| **channel > used)
        .map(|channel| {
            format!(
                "channel {channel} of {carried} carries signal, though the talker sends \
                 {talker_channels}"
            )
        })
        .collect();
    Finding::judged(
        failures,
        format!("channels 1 to {used} carry the audio, and the rest are empty"),
        vec![note],
    )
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

fn run_bit_depths(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_bit_depths)
}

fn run_class_b(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_class_b)
}

fn run_class_a(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_class_a)
}

fn run_two_and_eight(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_two_and_eight)
}

fn run_smaller_sizes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_smaller_sizes)
}

fn run_frame_size(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_frame_size)
}

fn run_extended_class_a(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_class_a)
}

fn run_extended_rates(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_extended_rates)
}

fn run_extended_classes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_extended_classes)
}

fn run_extended_sizes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, pics, check_extended_sizes)
}

/// A stream of the DUT's talker, as the tester took it.
pub(crate) struct Capture {
    /// The stream output it came from.
    pub(crate) output: MediaStream,
    /// Its Talker Advertise, with its TSpec.
    pub(crate) declaration: TalkerDeclaration,
    /// Its AVTPDUs, each with the time it arrived.
    pub(crate) frames: Vec<(Nanos, Vec<u8>)>,
}

impl Capture {
    /// Its AVTPDUs of `subtype`, for the checks.
    pub(crate) fn pdus(&self, subtype: u8) -> Vec<(Nanos, &[u8])> {
        self.frames
            .iter()
            .filter(|(_, avtpdu)| avtpdu.first() == Some(&subtype))
            .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
            .collect()
    }
}

/// The longest the tester waits for the DUT to advertise a stream, and
/// then to send it.
pub const STREAM_WAIT: Nanos = 10 * SECOND;

/// How long the tester takes of a stream, unless a test needs more.
pub const CAPTURE: Nanos = SECOND;

/// Takes `duration` of the stream of the DUT's stream output `output`,
/// the tester its listener through MSRP, after a CONNECT_TX that probes
/// the talker: the capture, or the outcome when the DUT would not stream.
pub(crate) fn capture_output(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    duration: Nanos,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Capture, Outcome>, HarnessError> {
    let label = output.label();
    let info = match atdecc.stream_info(harness, 0, DescriptorType::STREAM_OUTPUT, output.index) {
        Ok(info) => info,
        Err(error) => {
            return Ok(Err(Outcome::inconclusive(
                format!("the stream ID of {label} cannot be read: {error}"),
                std::mem::take(evidence),
            )));
        }
    };
    let stream_id = info.stream_id.0;
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => {
            return Ok(Err(Outcome::inconclusive(
                format!("the DUT's entity cannot be read: {error}"),
                std::mem::take(evidence),
            )));
        }
    };
    let mut peer = SrpPeer::new(harness, 0);
    let now = harness.now();
    peer.declare_domain(now, Domain::CLASS_A);
    peer.declare_domain(now, Domain::CLASS_B);
    // CONNECT_TX is also a probe, so a talker that advertises only when
    // probed advertises now. What it answers does not matter here.
    peer.connect_dut_talker(harness, dut, output.index)?;
    let deadline = harness.now() + STREAM_WAIT;
    let Some(declaration) = peer.wait_for_talker(harness, deadline, &mut |talker| {
        talker.stream_id == stream_id
    })?
    else {
        peer.disconnect_dut_talker(harness, dut, output.index)?;
        peer.finish(harness)?;
        return Ok(Err(Outcome::inconclusive(
            format!("the DUT did not advertise the stream of {label} within 10 s"),
            std::mem::take(evidence),
        )));
    };
    peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
    // From the stream's first AVTPDU on, which may carry what the rest
    // need, such as H.264's parameter sets.
    let mut frames: Vec<(Nanos, Vec<u8>)> = Vec::new();
    peer.run_until(harness, deadline + duration, &mut |event| {
        if let SrpEvent::Stream { received, inner } = event
            && avtp_stream_id(inner.payload) == Some(stream_id)
        {
            if frames
                .first()
                .is_some_and(|(first, _)| received.time >= first + duration)
            {
                return Control::Stop;
            }
            frames.push((received.time, inner.payload.to_vec()));
        }
        Control::Continue
    })?;
    peer.disconnect_dut_talker(harness, dut, output.index)?;
    peer.finish(harness)?;
    let Some(&(first, _)) = frames.first() else {
        return Ok(Err(Outcome::inconclusive(
            format!("the DUT did not send the stream of {label} on Listener Ready"),
            std::mem::take(evidence),
        )));
    };
    evidence.push(Evidence {
        time: first,
        note: format!(
            "took {} AVTPDUs of {label}'s stream {stream_id:#018x} in {:.0} ms, its TSpec \
             {} octets {} a class interval",
            frames.len(),
            tslan_cert_engine::milliseconds(duration),
            declaration.max_frame_size,
            declaration.max_interval_frames
        ),
    });
    Ok(Ok(Capture {
        output: output.clone(),
        declaration,
        frames,
    }))
}

/// Takes 1 s of the DUT's first AAF stream and checks it with `check`.
fn run_aaf_check(
    harness: &mut dyn Harness,
    check: &dyn Fn(&AafReport) -> Finding,
) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, mut evidence) = match read_streams(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let Some(output) = model
        .outputs
        .iter()
        .find(|stream| AafFormat::of(stream.current_format).is_some())
    else {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream output whose current format is AAF",
            evidence,
        ));
    };
    let capture = match capture_output(&mut atdecc, harness, output, CAPTURE, &mut evidence)? {
        Ok(capture) => capture,
        Err(outcome) => return Ok(outcome),
    };
    let pdus = capture.pdus(avb_stream::aaf::SUBTYPE);
    let report = media_audio::check_aaf(&pdus, Some(capture.output.current_format));
    Ok(check(&report).outcome(harness.now(), evidence))
}

fn run_stream_frame_size(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_aaf_check(harness, &check_stream_frame_size)
}

fn run_channel_use(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let talker_channels = pics.audio.talker_channels;
    run_aaf_check(harness, &|report| {
        check_channel_use(report, talker_channels)
    })
}

/// BA-08: a stream in Class B, by its Talker Advertise's priority, that
/// comes at Class A's frame rate, as its samples a frame show, gives WARN.
pub fn check_class_b_frame_rate(report: &AafReport, declaration: &TalkerDeclaration) -> Finding {
    let Some(rate) = report.rate() else {
        return Finding::inconclusive("the tester received no AAF frame of the DUT's stream");
    };
    let class = match declaration.priority {
        priority if priority == Domain::CLASS_B.priority => Some(SrClass::B),
        priority if priority == Domain::CLASS_A.priority => Some(SrClass::A),
        _ => None,
    };
    let class_a_samples = media_audio::samples_per_frame(rate, SrClass::A);
    let samples: Vec<String> = report
        .samples_per_frame
        .iter()
        .map(u16::to_string)
        .collect();
    let note = format!(
        "{} frames at {} of {} samples, priority {}, {}",
        report.frames,
        rate_name(rate),
        samples.join(" and "),
        declaration.priority,
        class.map_or("neither Class A's nor Class B's", class_name)
    );
    let at_class_a_rate = report
        .samples_per_frame
        .iter()
        .any(|count| u32::from(*count) == class_a_samples);
    let failures: Vec<String> = (class == Some(SrClass::B) && at_class_a_rate)
        .then(|| {
            format!(
                "a Class B stream at {} in {class_a_samples}-sample frames, Class A's 8000 \
                 frames a second",
                rate_name(rate)
            )
        })
        .into_iter()
        .collect();
    Finding::judged(
        failures,
        format!(
            "{} samples a frame at {} in {}",
            samples.join(" and "),
            rate_name(rate),
            class.map_or("its priority's class", class_name)
        ),
        vec![note],
    )
    .recommended()
}

fn run_class_b_frame_rate(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, mut evidence) = match read_streams(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let outputs: Vec<MediaStream> = model
        .outputs
        .iter()
        .filter(|stream| AafFormat::of(stream.current_format).is_some())
        .cloned()
        .collect();
    if outputs.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream output whose current format is AAF",
            evidence,
        ));
    }
    let mut findings = Vec::new();
    for output in &outputs {
        let capture = match capture_output(&mut atdecc, harness, output, CAPTURE, &mut evidence)? {
            Ok(capture) => capture,
            Err(outcome) => return Ok(outcome),
        };
        let pdus = capture.pdus(avb_stream::aaf::SUBTYPE);
        let report = media_audio::check_aaf(&pdus, Some(capture.output.current_format));
        findings.push((
            output.label(),
            check_class_b_frame_rate(&report, &capture.declaration),
        ));
    }
    Ok(crate::video::combine(findings).outcome(harness.now(), evidence))
}

/// The longest the tester waits for the operator's answer to a question.
pub const ANSWER_WAIT: Nanos = 60 * SECOND;

/// How long a tone plays before it is asked about or recorded.
const SETTLE: Nanos = 500 * MILLISECOND;

/// How long the audio input records.
const RECORD: Nanos = 1500 * MILLISECOND;

/// Where the heard part of a recording starts, in seconds.
const HEARD_FROM: f64 = 0.3;
const HEARD_FOR: f64 = 1.0;

/// "channel 1 at output 1", or "channels 1 to 2 at outputs 1 to 2".
fn channels_at_outputs(count: u16) -> String {
    if count == 1 {
        "channel 1 at output 1".to_owned()
    } else {
        format!("channels 1 to {count} at outputs 1 to {count}")
    }
}

/// BA-07: whether each recorded output plays its own stream channel's tone.
pub fn check_playback(heard: &[OutputHeard]) -> Finding {
    if heard.is_empty() {
        return Finding::inconclusive("the audio input recorded none of the DUT's outputs");
    }
    let tone_name = |channel: u16| {
        let hz = TONES
            .get(usize::from(channel.max(1)) - 1)
            .copied()
            .unwrap_or(0.0);
        format!("channel {channel}'s {hz:.0} Hz tone")
    };
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for output in heard {
        let levels: Vec<String> = output
            .tones
            .iter()
            .enumerate()
            .map(|(index, level)| {
                let channel = u16::try_from(index + 1).unwrap_or(u16::MAX);
                if level.is_finite() {
                    format!("{} at {level:.1} dBFS", tone_name(channel))
                } else {
                    format!("{} absent", tone_name(channel))
                }
            })
            .collect();
        notes.push(format!(
            "output {}: {:.1} dBFS in all; {}",
            output.output,
            output.level,
            levels.join(", ")
        ));
        let own = output.output;
        match output.loudest() {
            None => failures.push(format!(
                "output {own} plays none of the tones, at {:.1} dBFS in all",
                output.level
            )),
            Some((channel, _)) if channel != own => failures.push(format!(
                "output {own} plays {}, not {}",
                tone_name(channel),
                tone_name(own)
            )),
            Some((_, level)) => {
                let louder_other = output
                    .tones
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| index + 1 != usize::from(own))
                    .map(|(index, other)| (u16::try_from(index + 1).unwrap_or(u16::MAX), *other))
                    .filter(|(_, other)| *other > level - APART)
                    .max_by(|one, other| one.1.total_cmp(&other.1));
                if let Some((channel, other)) = louder_other {
                    failures.push(format!(
                        "output {own} plays {} only {:.1} dB below its own",
                        tone_name(channel),
                        level - other
                    ));
                }
            }
        }
    }
    let count = u16::try_from(heard.len()).unwrap_or(u16::MAX);
    Finding::judged(
        failures,
        format!(
            "the listener plays {}, each output its own channel's tone",
            channels_at_outputs(count)
        ),
        notes,
    )
}

/// BA-07.2: streams tones to stream input 0, and hears where each plays.
fn run_playback(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let outputs = pics.audio.listener_channels;
    if outputs == 0 {
        return Ok(Outcome::inconclusive(
            "the PICS does not say how many channels the listener plays (listener_channels)",
            Vec::new(),
        ));
    }
    let mut atdecc = Atdecc::new(harness);
    let dut = match crate::srp::dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = crate::srp::neighbor(harness, pics);
    let stream = crate::srp::tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let format = stream.format;
    let stream_id = stream.stream_id();
    let Some(layout) = AafLayout::of(format) else {
        return Ok(Outcome::inconclusive(
            "the DUT's stream input 0 does not take AAF, the only audio the tester sends",
            Vec::new(),
        ));
    };
    let played = outputs.min(layout.channels);
    peer.add_stream(harness.now(), stream, true);
    let mapped = crate::media_changes::first_input_mappings(&mut atdecc, harness)?;
    let mut evidence = vec![Evidence {
        time: harness.now(),
        note: mapped,
    }];
    if let Err(outcome) = crate::srp::bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    if let Err(outcome) =
        crate::srp::wait_listener_ready(&mut peer, harness, stream_id, &mut evidence)?
    {
        crate::srp::tidy_listener(&mut peer, harness, dut)?;
        return Ok(outcome);
    }
    peer.set_sending(harness.now(), stream_id, true);
    evidence.push(Evidence {
        time: harness.now(),
        note: format!(
            "streams {} channels at {} Hz to stream input 0; the listener plays {played}",
            layout.channels, layout.sample_rate
        ),
    });
    let finding = if harness.audio_inputs() > 0 {
        record_outputs(&mut peer, harness, stream_id, format, played, &mut evidence)?
    } else {
        ask_about_outputs(&mut peer, harness, stream_id, format, played, &mut evidence)?
    };
    peer.set_sending(harness.now(), stream_id, false);
    crate::srp::tidy_listener(&mut peer, harness, dut)?;
    Ok(finding.outcome(harness.now(), evidence))
}

/// Asks the operator about a tone in each of the first `played` channels in turn.
fn ask_about_outputs(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    stream_id: u64,
    format: StreamFormat,
    played: u16,
    evidence: &mut Vec<Evidence>,
) -> Result<Finding, HarnessError> {
    let mut failures = Vec::new();
    for output in 1..=played {
        let mut tones = vec![None; usize::from(output)];
        tones[usize::from(output) - 1] = Some(OPERATOR_TONE);
        if let Some(stream) = peer.stream_mut(stream_id) {
            stream.builder = tone_builder(format, tones);
        }
        peer.run_for(harness, SETTLE)?;
        if !harness.ask_operator(OperatorTask::ConfirmTone { output }) {
            return Ok(Finding::inconclusive(
                "there is no operator to say where the tone plays, and no audio input records the \
                 DUT's outputs",
            ));
        }
        evidence.push(Evidence {
            time: harness.now(),
            note: format!(
                "a {OPERATOR_TONE:.0} Hz tone in channel {output} alone; asks the operator whether \
                 it plays from output {output} alone"
            ),
        });
        let deadline = harness.now() + ANSWER_WAIT;
        let answer = loop {
            if let Some(answer) = harness.operator_answer() {
                break Some(answer);
            }
            if harness.now() >= deadline {
                break None;
            }
            peer.run_for(harness, 100 * MILLISECOND)?;
        };
        let Some(yes) = answer else {
            return Ok(Finding::inconclusive(format!(
                "the operator did not say within {} s whether the tone plays from output {output}",
                ANSWER_WAIT / SECOND
            )));
        };
        evidence.push(Evidence {
            time: harness.now(),
            note: format!("the operator answers {}", if yes { "yes" } else { "no" }),
        });
        if !yes {
            failures.push(format!(
                "the operator says the tone of channel {output} does not play from output \
                 {output} alone"
            ));
        }
    }
    Ok(Finding::judged(
        failures,
        format!(
            "the operator hears {}, each tone from its own output alone",
            channels_at_outputs(played)
        ),
        Vec::new(),
    ))
}

/// Records a tone of its own in each of the first `played` channels, and checks each output.
fn record_outputs(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    stream_id: u64,
    format: StreamFormat,
    played: u16,
    evidence: &mut Vec<Evidence>,
) -> Result<Finding, HarnessError> {
    let most = u16::try_from(TONES.len()).unwrap_or(u16::MAX);
    let recorded = played.min(harness.audio_inputs()).min(most);
    let tones: Vec<Option<f64>> = TONES
        .iter()
        .take(usize::from(recorded))
        .map(|hz| Some(*hz))
        .collect();
    if let Some(stream) = peer.stream_mut(stream_id) {
        stream.builder = tone_builder(format, tones);
    }
    peer.run_for(harness, SETTLE)?;
    if let Err(error) = harness.start_recording() {
        return Ok(Finding::inconclusive(format!(
            "the audio input cannot record: {error}"
        )));
    }
    let named: Vec<String> = TONES
        .iter()
        .take(usize::from(recorded))
        .map(|hz| format!("{hz:.0}"))
        .collect();
    evidence.push(Evidence {
        time: harness.now(),
        note: format!(
            "tones of {} Hz in channels 1 to {recorded}; records outputs 1 to {recorded}",
            named.join(", ")
        ),
    });
    if recorded < played {
        evidence.push(Evidence {
            time: harness.now(),
            note: format!(
                "the audio input has {} channels, so outputs {} to {played} are not recorded",
                harness.audio_inputs(),
                recorded + 1
            ),
        });
    }
    peer.run_for(harness, RECORD)?;
    let recording = match harness.stop_recording() {
        Ok(recording) => recording,
        Err(error) => {
            return Ok(Finding::inconclusive(format!(
                "the audio input did not record: {error}"
            )));
        }
    };
    let heard_part = recording.part(HEARD_FROM, HEARD_FOR);
    if heard_part.seconds() < HEARD_FOR / 2.0 {
        return Ok(Finding::inconclusive(format!(
            "the audio input recorded only {:.2} s",
            recording.seconds()
        )));
    }
    let heard: Vec<OutputHeard> = playback::hear(&heard_part, usize::from(recorded))
        .into_iter()
        .take(usize::from(recorded))
        .collect();
    Ok(check_playback(&heard))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atdecc::descriptor::{DescriptorType, StreamFlags};
    use tslan_cert_engine::media_audio::{aaf_24_in_32, at_both_depths, table_formats};
    use tslan_cert_engine::pics::ProfileClaim;

    fn stream(input: bool, index: u16, formats: Vec<StreamFormat>) -> MediaStream {
        MediaStream {
            descriptor_type: if input {
                DescriptorType::STREAM_INPUT
            } else {
                DescriptorType::STREAM_OUTPUT
            },
            index,
            name: String::new(),
            flags: StreamFlags::CLASS_A | StreamFlags::CLASS_B,
            current_format: formats[0],
            formats,
        }
    }

    fn model(formats: Vec<StreamFormat>) -> MediaModel {
        MediaModel {
            inputs: vec![stream(true, 0, formats.clone())],
            outputs: vec![stream(false, 0, formats)],
            ..MediaModel::default()
        }
    }

    fn pics(profiles: &[&str]) -> Pics {
        Pics {
            profiles: profiles
                .iter()
                .map(|key| ProfileClaim {
                    key: (*key).to_owned(),
                    version: "1.0-draft".to_owned(),
                })
                .collect(),
            ..Pics::endpoint()
        }
    }

    fn basic() -> Vec<StreamFormat> {
        at_both_depths(table_formats(BASIC_RATE))
    }

    fn extended() -> Vec<StreamFormat> {
        let mut formats = basic();
        for rate in EXTENDED_RATES {
            formats.extend(at_both_depths(table_formats(rate)));
        }
        formats
    }

    fn without(formats: Vec<StreamFormat>, drop: impl Fn(&AafFormat) -> bool) -> Vec<StreamFormat> {
        formats
            .into_iter()
            .filter(|format| AafFormat::of(*format).is_none_or(|aaf| !drop(&aaf)))
            .collect()
    }

    fn repacked(
        formats: Vec<StreamFormat>,
        pick: impl Fn(&AafFormat) -> bool,
    ) -> Vec<StreamFormat> {
        formats
            .into_iter()
            .map(|format| match AafFormat::of(format) {
                Some(aaf) if pick(&aaf) => {
                    let mut octets = format.0.to_be_bytes();
                    octets[2] = avb_stream::aaf::sample_format::INT_24;
                    StreamFormat(u64::from_be_bytes(octets))
                }
                _ => format,
            })
            .collect()
    }

    const CHECKS: [(&str, Check); 9] = [
        ("BA-01", check_bit_depths),
        ("BA-02", check_class_b),
        ("BA-03", check_class_a),
        ("BA-04", check_two_and_eight),
        ("BA-05", check_smaller_sizes),
        ("BA-06", check_frame_size),
        ("EA-02", check_extended_rates),
        ("EA-03", check_extended_classes),
        ("EA-04", check_extended_sizes),
    ];

    /// The checks that fail on `formats`, by requirement.
    fn failing(formats: Vec<StreamFormat>) -> Vec<&'static str> {
        let model = model(formats);
        let pics = pics(&["audio_basic", "audio_extended"]);
        CHECKS
            .iter()
            .filter(|(_, check)| check(&model, &pics).verdict != Verdict::Pass)
            .map(|(requirement, _)| *requirement)
            .collect()
    }

    #[test]
    fn the_tables_formats_pass_every_check() {
        assert_eq!(failing(extended()), Vec::<&str>::new());
        let finding = check_two_and_eight(&model(extended()), &pics(&["audio_extended"]));
        assert!(
            finding.notes[0].contains("48 kHz Class A: 2, 8, 16, 32 ch of 24 and 32 bits; Class B"),
            "{finding:?}"
        );
        assert_eq!(table_formats(BASIC_RATE).len(), 7);
        assert_eq!(table_formats(192_000).len(), 3);
    }

    #[test]
    fn each_broken_set_fails_its_own_check_only() {
        let cases: [(&str, Vec<StreamFormat>); 12] = [
            (
                "BA-01",
                repacked(extended(), |format| {
                    format.rate == BASIC_RATE && format.is_24_in_32()
                }),
            ),
            (
                "BA-01",
                without(extended(), |format| {
                    format.rate == BASIC_RATE && format.is_32_bit()
                }),
            ),
            (
                "BA-01",
                without(extended(), |format| {
                    format.rate == BASIC_RATE && format.is_32_bit() && format.channels != 2
                }),
            ),
            (
                "BA-02",
                without(extended(), |format| {
                    format.rate == BASIC_RATE && format.class() == Some(SrClass::B)
                }),
            ),
            (
                "BA-03",
                without(extended(), |format| {
                    format.rate == BASIC_RATE && format.class() == Some(SrClass::A)
                }),
            ),
            (
                "BA-04",
                without(extended(), |format| {
                    format.rate == BASIC_RATE && format.channels != 2
                }),
            ),
            (
                "BA-05",
                without(extended(), |format| {
                    format.rate == BASIC_RATE
                        && format.class() == Some(SrClass::A)
                        && format.channels == 16
                }),
            ),
            ("BA-06", {
                let mut formats = extended();
                let wide = aaf_24_in_32(BASIC_RATE, SrClass::B, 32);
                formats.extend(at_both_depths(vec![wide]));
                formats
            }),
            (
                "EA-02",
                repacked(extended(), |format| {
                    format.rate != BASIC_RATE && format.is_24_in_32()
                }),
            ),
            (
                "EA-02",
                without(extended(), |format| {
                    format.rate != BASIC_RATE && format.is_32_bit()
                }),
            ),
            (
                "EA-03",
                without(extended(), |format| {
                    format.rate == 192_000 && format.class() == Some(SrClass::A)
                }),
            ),
            (
                "EA-04",
                without(extended(), |format| {
                    format.rate == 96_000
                        && format.class() == Some(SrClass::A)
                        && format.channels != 2
                }),
            ),
        ];
        for (requirement, formats) in cases {
            assert_eq!(failing(formats), vec![requirement]);
        }
    }

    #[test]
    fn a_talker_is_judged_by_its_outputs_only() {
        let mut model = model(basic());
        model.inputs[0].formats = without(basic(), |format| format.class() == Some(SrClass::B));
        let mut talker = pics(&["audio_basic"]);
        talker.roles = [Role::Talker].into();
        assert_eq!(check_class_b(&model, &talker).verdict, Verdict::Pass);
        let finding = check_class_b(&model, &pics(&["audio_basic"]));
        assert_eq!(finding.verdict, Verdict::Fail);
        assert!(
            finding.summary.starts_with("as a listener"),
            "{}",
            finding.summary
        );
    }

    #[test]
    fn a_side_without_audio_streams_is_inconclusive() {
        let mut model = model(basic());
        model.outputs.clear();
        let finding = check_bit_depths(&model, &pics(&["audio_basic"]));
        assert_eq!(finding.verdict, Verdict::Inconclusive);
        assert!(finding.summary.contains("STREAM_OUTPUT"));
    }

    /// One second's AAF frames of `format`, `active` channels carrying a
    /// tone.
    fn captured(format: StreamFormat, active: &[u16]) -> AafReport {
        let frames = media_audio::aaf_frames(format, 7, 0, 4000, &|place, channel| {
            if active.contains(&channel) {
                ((place % 48) as i32 - 24) << 16
            } else {
                0
            }
        });
        let pdus: Vec<(Nanos, &[u8])> = frames
            .iter()
            .enumerate()
            .map(|(index, frame)| (index as Nanos * 250_000, frame.as_slice()))
            .collect();
        media_audio::check_aaf(&pdus, Some(format))
    }

    #[test]
    fn the_stream_on_the_wire_is_checked() {
        let stereo = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
        let report = captured(stereo, &[0]);
        assert_eq!(check_stream_frame_size(&report).verdict, Verdict::Pass);
        let finding = check_channel_use(&report, 1);
        assert_eq!(finding.verdict, Verdict::Pass, "{finding:?}");
        assert_eq!(check_channel_use(&report, 0).verdict, Verdict::Inconclusive);
        let finding = check_channel_use(&captured(stereo, &[1]), 1);
        assert_eq!(finding.verdict, Verdict::Fail);
        assert_eq!(
            finding.summary,
            "channel 2 of 2 carries signal, though the talker sends 1"
        );
        assert_eq!(
            check_channel_use(&captured(stereo, &[]), 1).verdict,
            Verdict::Inconclusive
        );
        let oversize = captured(aaf_24_in_32(BASIC_RATE, SrClass::B, 32), &[0]);
        assert_eq!(check_stream_frame_size(&oversize).verdict, Verdict::Fail);
        assert_eq!(
            check_stream_frame_size(&AafReport::default()).verdict,
            Verdict::Inconclusive
        );
    }

    #[test]
    fn a_class_b_stream_at_class_a_rate_warns() {
        let declaration = |domain: Domain| TalkerDeclaration {
            stream_id: 7,
            destination: ::atdecc::MacAddress([0x91, 0xe0, 0xf0, 0, 0, 1]),
            vlan_id: domain.vlan_id,
            max_frame_size: 72,
            max_interval_frames: 1,
            priority: domain.priority,
            rank: true,
            accumulated_latency: 50_000,
            failure: None,
            event: avb_mrp::Event::New,
        };
        let six = captured(aaf_24_in_32(BASIC_RATE, SrClass::A, 2), &[0]);
        let twelve = captured(aaf_24_in_32(BASIC_RATE, SrClass::B, 2), &[0]);
        let verdict = |report: &AafReport, domain| {
            check_class_b_frame_rate(report, &declaration(domain)).verdict
        };
        assert_eq!(verdict(&twelve, Domain::CLASS_B), Verdict::Pass);
        assert_eq!(verdict(&six, Domain::CLASS_A), Verdict::Pass);
        assert_eq!(verdict(&six, Domain::CLASS_B), Verdict::Warn);
        assert_eq!(
            verdict(&AafReport::default(), Domain::CLASS_B),
            Verdict::Inconclusive
        );
    }

    #[test]
    fn the_tests_apply_to_the_profiles_claimed() {
        assert!(audio_endpoints(&Pics::endpoint()).is_some());
        assert!(audio_endpoints(&pics(&["audio_extended"])).is_none());
        assert!(extended_endpoints(&pics(&["audio_basic"])).is_some());
        assert!(claims_class_a(&pics(&["audio_basic"])).is_none());
        assert!(claims_class_a(&pics(&["audio_basic", "audio_extended"])).is_some());
        let mut class_b_only = pics(&["audio_basic"]);
        class_b_only.sr_classes = [SrClass::B].into();
        assert!(claims_class_a(&class_b_only).is_some());
    }
}
