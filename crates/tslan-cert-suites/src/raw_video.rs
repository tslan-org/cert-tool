//! Tests of the Basic Video Profile that need a stream of the DUT's
//! talker: how raw video is split into AVTPDUs, its header fields, its
//! reservation, class and presentation times, and, for every video
//! stream, its frame rate, the deadline of its AVTPDUs and the narrower
//! reservation a talker falls back to.
//!
//! A raw stream is checked as its AVTPDUs arrive and is not kept, since a
//! second of 1080p is over 100 MB. The tester leads gPTP domain 0 where a
//! test judges presentation times.

use atdecc::descriptor::DescriptorType;
use avb_mrp::msrp::{Domain, ListenerState};
use avb_stream::cvf;
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::link_rate::link_rate_mbps;
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_raw::{
    AllowedPictures, RawCheck, RawFormat, RawHeader, RawTiming, SUBTYPE, too_many_frames,
};
use tslan_cert_engine::media_video::{
    self, CLASS_B_TRANSIT, MOST_AVTPDU, VideoReport, check_video, pacing_in,
};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::pics::SrClass;
use tslan_cert_engine::srp::{
    SrpEvent, SrpPeer, TalkerDeclaration, avtp_stream_id, class_domain, class_interval,
};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MICROSECOND, MILLISECOND, Nanos, Outcome, SECOND, Verdict,
};

use crate::audio::{CAPTURE, Finding, STREAM_WAIT};
use crate::video::{Outputs, Reservation, check_pacing, combine, received, received_note};
use crate::video::{describe_video, video_talkers};
use crate::video_extended::main_or_high_outputs;
use crate::video_formats::check_listed_pictures;
use crate::video_model::{VideoModel, frames_per_second, read_video};
use crate::{Observes, Pics, TestCase};

/// How long the DUT has to follow the tester's clock before a capture that
/// judges its presentation times.
pub(crate) const GRANDMASTER_SETTLE: Nanos = 8 * SECOND;

/// The max transit time of Class A (IEEE 1722-2016, Table 3).
const CLASS_A_TRANSIT: Nanos = 2 * MILLISECOND;

/// How late an AVTPDU may arrive before BV-40 fails, for the clocks and
/// the time stamps.
const DEADLINE_TOLERANCE: Nanos = 100 * MICROSECOND;

/// Long enough to hold over a second of frames wherever they start.
const RATE_CAPTURE: Nanos = 2200 * MILLISECOND;

/// How long a talker has to declare a stream again (BV-60).
const FALLBACK_WAIT: Nanos = 10 * SECOND;

const fn wire(
    id: &'static str,
    requirement: &'static str,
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
pub static TESTS: [TestCase; 9] = [
    wire(
        "BV-35.1",
        "BV-35",
        "No more frames than the rate reported",
        "Joins the stream of each of the DUT's video stream outputs as its listener, through MSRP, \
         takes 2.2 s of it, and checks that no second holds more frames, by their M bits or in raw \
         video by their first lines, than the current sampling rate of the output's VIDEO_CLUSTER.",
        6,
        video_talkers,
        run_frames_sent,
    ),
    wire(
        "BV-40.1",
        "BV-40",
        "Each video frame sent before its deadline",
        "Leads gPTP domain 0, joins the stream of each of the DUT's MJPEG and H.264 stream outputs \
         as its listener, takes 1 s of it, and checks that every AVTPDU of a frame arrives by the \
         frame's presentation time less the max transit time, within 100 µs. GET_MAX_TRANSIT_TIME \
         gives the max transit time, or else it is 50 ms.",
        14,
        video_talkers,
        run_deadline,
    ),
    wire(
        "BV-48.1",
        "BV-48",
        "Raw video in the profiles' formats only",
        "Checks that no raw format the DUT's video stream outputs list, and no AVTPDU of its raw \
         streams, has a pixel_depth, pixel_format or colorspace that IEEE 1722 defines and neither \
         the Basic nor the Extended Video Profile specifies. User-defined codes pass.",
        4,
        video_talkers,
        run_pictures,
    ),
    wire(
        "BV-49.1",
        "BV-49",
        "Raw lines split into equal AVTPDUs",
        "Joins the DUT's raw video streams as their listener, through MSRP, takes 4 frames, and \
         checks that each line comes in as few AVTPDUs as carry it with at most 1468 octets of \
         video each, all of one size, with num_lines 0.",
        4,
        video_talkers,
        |harness, pics| run_raw(harness, pics, Lead::Neighbor, check_split),
    ),
    wire(
        "BV-50.1",
        "BV-50",
        "Raw video header fields",
        "Joins the DUT's raw video streams as their listener, through MSRP, takes 4 frames, and \
         checks the raw video header of each AVTPDU against the stream's current format: size, \
         depth, sampling, frame rate, pull-down and colorspace, ap set, f, i and evt clear, ef at \
         the end of each frame, line_number from 1 and i_seq_num from 0. On a DUT that claims the \
         Extended Video Profile, EV-12.1 checks evt, depth, sampling and colorspace.",
        4,
        video_talkers,
        |harness, pics| {
            let check = if pics.claims("video_extended") {
                check_fields_but_samples
            } else {
                check_fields
            };
            run_raw(harness, pics, Lead::Neighbor, check)
        },
    ),
    wire(
        "BV-51.1",
        "BV-51",
        "Raw video reservation",
        "Joins the DUT's raw video streams as their listener, through MSRP, takes 4 frames, and \
         checks that the MaxFrameSize of its Talker Advertise is the size of its AVTPDUs, that its \
         MaxIntervalFrames is what the picture height, frame rate and class give, and that no more \
         AVTPDUs come in an interval.",
        4,
        video_talkers,
        |harness, pics| run_raw(harness, pics, Lead::Neighbor, check_raw_reservation),
    ),
    wire(
        "BV-52.1",
        "BV-52",
        "Raw video presentation times",
        "Leads gPTP domain 0, joins the DUT's raw video streams as their listener, takes 4 frames, \
         and checks that tv is set in the first AVTPDU of each line only, and that its presentation \
         time is its arrival plus the max transit time, from 250 µs early to 20 µs late. The delay \
         from the camera is not on the wire.",
        14,
        video_talkers,
        |harness, pics| run_raw(harness, pics, Lead::Grandmaster, check_line_times),
    ),
    wire(
        "BV-53.1",
        "BV-53",
        "Raw video sent in Class A",
        "Joins the raw video streams of a DUT that claims Class A in sr_classes as their listener, \
         the tester in both classes, and checks that they are advertised at Class A's priority. The \
         profile only recommends it, so Class B gives WARN.",
        4,
        class_a_talkers,
        |harness, pics| run_raw(harness, pics, Lead::Neighbor, check_raw_class),
    ),
    wire(
        "BV-60.1",
        "BV-60",
        "Falls back where bandwidth is short",
        "Declares Listener Asking Failed, as a bridge does whose link to the listener has no room, \
         for the first MJPEG or H.264 stream that the DUT advertises with a MaxIntervalFrames above \
         1. Checks that the DUT advertises the output's stream again with 1 within 10 s, and that it \
         then keeps within that reservation for 1 s.",
        20,
        video_talkers,
        run_fallback,
    ),
];

/// A video talker that claims Class A.
fn class_a_talkers(pics: &Pics) -> Option<&'static str> {
    video_talkers(pics).or_else(|| {
        (!pics.sr_classes.contains(&SrClass::A)).then_some("the PICS says the DUT has no Class A")
    })
}

/// What the tester is in gPTP domain 0 during a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lead {
    Neighbor,
    /// The grandmaster, so that the DUT's presentation times are in a time
    /// the tester knows.
    Grandmaster,
}

/// A stream as it is about to be taken.
pub(crate) struct Joined {
    pub(crate) declaration: TalkerDeclaration,
    /// The domain 0 time less the tester's clock, when the tester leads.
    clock_offset: Option<Nanos>,
    transit: Nanos,
}

/// Why no stream was taken.
pub(crate) struct Untaken {
    pub(crate) reason: String,
    /// The DUT did not advertise the stream, or did not send it.
    pub(crate) withheld: bool,
}

/// What the tester took of a raw stream.
pub(crate) struct RawTaken {
    format: RawFormat,
    listed: Vec<RawFormat>,
    declaration: TalkerDeclaration,
    check: RawCheck,
    /// The formats its headers give, each once.
    sent_in: Vec<RawFormat>,
    /// AVTPDUs of a second field.
    second_fields: usize,
    /// Whether the presentation times were judged.
    timed: bool,
    precise: bool,
}

/// Hands each AVTPDU of `stream_id` to `fold` for `duration` from the
/// first, which must come by `deadline`: when the first came.
fn fold_stream(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    stream_id: u64,
    deadline: Nanos,
    duration: Nanos,
    fold: &mut dyn FnMut(Nanos, &[u8]),
) -> Result<Option<Nanos>, HarnessError> {
    let mut first = None;
    peer.run_until(harness, deadline + duration, &mut |event| {
        if let SrpEvent::Stream { received, inner } = event
            && avtp_stream_id(inner.payload) == Some(stream_id)
        {
            let start = *first.get_or_insert(received.time);
            if received.time >= start + duration {
                return Control::Stop;
            }
            fold(received.time, inner.payload);
        }
        Control::Continue
    })?;
    Ok(first)
}

/// Whether the DUT's gPTP follows the tester's, or why that is not known.
pub(crate) fn follows_tester(
    peer: &mut SrpPeer,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
) -> Result<(), String> {
    let tester = peer.domain0().map(|domain0| domain0.grandmaster.0);
    match atdecc.avb_info(harness, 0) {
        Ok(info) if Some(info.gptp_grandmaster_id.0) == tester => Ok(()),
        Ok(info) => Err(format!(
            "the DUT follows the grandmaster {:#018x}, not the tester, so its presentation times \
             cannot be judged",
            info.gptp_grandmaster_id.0
        )),
        Err(error) => Err(format!(
            "whether the DUT follows the tester's grandmaster cannot be read: {error}"
        )),
    }
}

/// Takes `duration` of the stream of `output` as its listener, handing
/// each AVTPDU to `fold`: the stream, or the outcome when the DUT would
/// not send it.
fn take_stream(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    lead: Lead,
    duration: Nanos,
    fold: &mut dyn FnMut(&Joined, Nanos, &[u8]),
) -> Result<Result<Joined, String>, HarnessError> {
    let domains = [Domain::CLASS_A, Domain::CLASS_B];
    let taken = take_stream_in(atdecc, harness, output, &domains, lead, duration, fold)?;
    Ok(taken.map_err(|untaken| untaken.reason))
}

/// [`take_stream`] with the tester in the SR class Domains `domains` only.
pub(crate) fn take_stream_in(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    domains: &[Domain],
    lead: Lead,
    duration: Nanos,
    fold: &mut dyn FnMut(&Joined, Nanos, &[u8]),
) -> Result<Result<Joined, Untaken>, HarnessError> {
    let unread = |reason: String| {
        Ok(Err(Untaken {
            reason,
            withheld: false,
        }))
    };
    let withheld = |reason: String| {
        Err(Untaken {
            reason,
            withheld: true,
        })
    };
    let label = output.label();
    let info = atdecc.stream_info(harness, 0, DescriptorType::STREAM_OUTPUT, output.index);
    let stream_id = match info {
        Ok(info) => info.stream_id.0,
        Err(error) => {
            return unread(format!("the stream ID of {label} cannot be read: {error}"));
        }
    };
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => return unread(format!("the DUT's entity cannot be read: {error}")),
    };
    let reported_transit = atdecc
        .max_transit_time(harness, 0, output.index)
        .ok()
        .map(Nanos::from);
    let mut peer = SrpPeer::new(harness, 0);
    let start = harness.now();
    for domain in domains {
        peer.declare_domain(start, *domain);
    }
    let mut clock_offset = None;
    if lead == Lead::Grandmaster {
        peer = peer.with_domain0_grandmaster(harness);
        peer.run_for(harness, GRANDMASTER_SETTLE)?;
        if let Err(reason) = follows_tester(&mut peer, atdecc, harness) {
            peer.finish(harness)?;
            return unread(reason);
        }
        let now = harness.now();
        clock_offset = Some(peer.domain0_time(now) - now);
    }
    peer.connect_dut_talker(harness, dut, output.index)?;
    let deadline = harness.now() + STREAM_WAIT;
    let advertised = peer.wait_for_talker(harness, deadline, &mut |talker| {
        talker.stream_id == stream_id
    })?;
    let mut joined = None;
    let mut first = None;
    if let Some(declaration) = advertised {
        let transit = reported_transit.unwrap_or(match class_of(&declaration) {
            Some(SrClass::A) => CLASS_A_TRANSIT,
            _ => CLASS_B_TRANSIT,
        });
        let stream = joined.insert(Joined {
            declaration,
            clock_offset,
            transit,
        });
        peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
        first = fold_stream(
            &mut peer,
            harness,
            stream_id,
            deadline,
            duration,
            &mut |time, avtpdu| fold(stream, time, avtpdu),
        )?;
    }
    peer.disconnect_dut_talker(harness, dut, output.index)?;
    peer.finish(harness)?;
    Ok(match (joined, first) {
        (Some(joined), Some(_)) => Ok(joined),
        (Some(_), None) => withheld(format!(
            "the DUT did not send the stream of {label} on Listener Ready"
        )),
        (None, _) => withheld(format!(
            "the DUT did not advertise the stream of {label} within 10 s"
        )),
    })
}

/// The class a Talker Advertise's priority gives.
pub(crate) fn class_of(declaration: &TalkerDeclaration) -> Option<SrClass> {
    [SrClass::A, SrClass::B]
        .into_iter()
        .find(|class| class_domain(*class).priority == declaration.priority)
}

/// Takes 4 frames of a stream output that sends raw video in `format`.
pub(crate) fn take_raw(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    format: RawFormat,
    lead: Lead,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<RawTaken, Outcome>, HarnessError> {
    let duration = format.frames_time(4).unwrap_or(CAPTURE);
    take_raw_for(atdecc, harness, output, format, lead, duration, evidence)
}

fn take_raw_for(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    format: RawFormat,
    lead: Lead,
    duration: Nanos,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<RawTaken, Outcome>, HarnessError> {
    const MOST_FORMATS: usize = 8;
    let precise = harness.precise_time_stamps();
    let mut check: Option<RawCheck> = None;
    let mut sent_in: Vec<RawFormat> = Vec::new();
    let mut second_fields = 0;
    let taken = take_stream(
        atdecc,
        harness,
        output,
        lead,
        duration,
        &mut |joined, time, avtpdu| {
            if avtpdu.first() != Some(&SUBTYPE) {
                return;
            }
            let check = check.get_or_insert_with(|| {
                let timing =
                    joined
                        .clock_offset
                        .filter(|_| precise)
                        .map(|clock_offset| RawTiming {
                            clock_offset,
                            transit: joined.transit,
                        });
                RawCheck::new(format, AllowedPictures::BASIC_AND_EXTENDED, timing)
            });
            check.take(time, avtpdu);
            if let Some(header) = RawHeader::parse(avtpdu) {
                second_fields += usize::from(header.second_field);
                let sent = header.format();
                if !sent_in.contains(&sent) && sent_in.len() < MOST_FORMATS {
                    sent_in.push(sent);
                }
            }
        },
    )?;
    let joined = match taken {
        Ok(joined) => joined,
        Err(reason) => {
            return Ok(Err(Outcome::inconclusive(reason, std::mem::take(evidence))));
        }
    };
    let label = output.label();
    let Some(check) = check else {
        return Ok(Err(Outcome::inconclusive(
            format!("the stream of {label} carries no raw video"),
            std::mem::take(evidence),
        )));
    };
    evidence.push(Evidence {
        time: check
            .arrivals
            .first()
            .copied()
            .unwrap_or_else(|| harness.now()),
        note: format!(
            "took {} AVTPDUs of {label}'s stream {:#018x} in {}, its TSpec {} octets {} a class \
             interval",
            check.arrivals.len(),
            joined.declaration.stream_id,
            format.name(),
            joined.declaration.max_frame_size,
            joined.declaration.max_interval_frames
        ),
    });
    Ok(Ok(RawTaken {
        format,
        listed: output
            .formats
            .iter()
            .filter_map(|listed| RawFormat::of(*listed))
            .collect(),
        declaration: joined.declaration,
        check,
        sent_in,
        second_fields,
        timed: precise && joined.clock_offset.is_some(),
        precise,
    }))
}

/// What the tester received, for the evidence.
fn raw_note(taken: &RawTaken) -> String {
    format!(
        "received {} raw AVTPDUs, {} frames begun and {} ended, the longest {} octets, {} breaks \
         in the sequence",
        taken.check.arrivals.len(),
        taken.check.frame_starts.len(),
        taken.check.frame_ends,
        taken.check.largest,
        taken.check.breaks
    )
}

/// A raw finding from the notes of a check.
fn raw_finding(
    taken: &RawTaken,
    found: &tslan_cert_engine::media_raw::Findings,
    passed: &str,
) -> Finding {
    let failures = found
        .problems()
        .into_iter()
        .map(|problem| problem.note)
        .collect();
    Finding::judged(failures, passed, vec![raw_note(taken)])
}

/// BV-02: raw video sent as whole frames.
pub(crate) fn check_raw_scan(taken: &RawTaken) -> Finding {
    let mut failures = Vec::new();
    if taken.sent_in.iter().any(|format| format.interlaced) {
        failures.push("raw video headers with i set, for interlaced pictures".to_owned());
    }
    if taken.second_fields > 0 {
        failures.push(format!(
            "f set in {} raw video headers, for a second field",
            taken.second_fields
        ));
    }
    Finding::judged(failures, "raw video in whole frames", vec![raw_note(taken)])
}

/// BV-10: raw AVTPDUs of at most 1500 octets.
pub(crate) fn check_raw_avtpdu_size(taken: &RawTaken) -> Finding {
    let largest = taken.check.largest;
    let failures = if largest > MOST_AVTPDU {
        vec![format!("an AVTPDU of {largest} octets, over {MOST_AVTPDU}")]
    } else {
        Vec::new()
    };
    Finding::judged(
        failures,
        format!("every AVTPDU is at most {MOST_AVTPDU} octets, the longest {largest}"),
        vec![raw_note(taken)],
    )
}

/// BV-16: raw video in a format its STREAM_OUTPUT lists.
pub(crate) fn check_raw_format(taken: &RawTaken) -> Finding {
    let failures = taken
        .sent_in
        .iter()
        .filter(|sent| !taken.listed.contains(sent))
        .map(|sent| format!("{}, which the STREAM_OUTPUT does not list", sent.name()))
        .collect();
    Finding::judged(
        failures,
        "the stream's format is among those its STREAM_OUTPUT lists",
        vec![raw_note(taken)],
    )
}

/// BV-37: raw video of the size, frame rate and samples its STREAM_OUTPUT
/// has as its current format. BV-43 compares that with the cluster.
pub(crate) fn check_raw_in_use(taken: &RawTaken) -> Finding {
    let in_use = taken.format.name();
    let failures = taken
        .sent_in
        .iter()
        .filter(|sent| **sent != taken.format)
        .map(|sent| format!("{} comes, and the current format is {in_use}", sent.name()))
        .collect();
    Finding::judged(
        failures,
        format!("the {in_use} of its current format comes"),
        vec![raw_note(taken)],
    )
}

/// BV-48: no picture codes in the headers that the profiles leave out.
fn check_sent_pictures(taken: &RawTaken) -> Finding {
    raw_finding(
        taken,
        &taken.check.pictures,
        "each AVTPDU has a depth, sampling and colorspace the profiles specify",
    )
}

/// Whether a line, or a frame, was seen whole, or the finding that says
/// it was not.
fn whole_frame(taken: &RawTaken) -> Option<Finding> {
    (taken.check.frame_starts.is_empty() || taken.check.frame_ends == 0).then(|| {
        Finding::new(
            Verdict::Inconclusive,
            "the raw video the tester received holds no whole frame",
            vec![raw_note(taken)],
        )
    })
}

/// BV-49: lines split as the profile says.
fn check_split(taken: &RawTaken) -> Finding {
    raw_finding(
        taken,
        &taken.check.split,
        "each line comes in AVTPDUs of one size, as few as carry it, with num_lines 0",
    )
}

/// The header fields that say what the samples are, which EV-12 judges on
/// an Extended Video talker.
pub(crate) const SAMPLE_FIELDS: [&str; 4] = ["evt", "pixel_depth", "pixel_format", "colorspace"];

/// BV-50: the header fields.
fn check_fields(taken: &RawTaken) -> Finding {
    check_fields_of(taken, |_| true)
}

/// BV-50 on an Extended Video talker.
fn check_fields_but_samples(taken: &RawTaken) -> Finding {
    check_fields_of(taken, |field| !SAMPLE_FIELDS.contains(&field))
}

fn check_fields_of(taken: &RawTaken, pick: fn(&str) -> bool) -> Finding {
    let problems = taken.check.fields.problems_of(pick);
    let finding = Finding::judged(
        problems.into_iter().map(|problem| problem.note).collect(),
        "every raw video header field agrees with the stream's format",
        vec![raw_note(taken)],
    );
    if finding.verdict == Verdict::Pass
        && let Some(partial) = whole_frame(taken)
    {
        return partial;
    }
    finding
}

/// BV-51: the reservation the format and the class give, and no more in an
/// interval.
fn check_raw_reservation(taken: &RawTaken) -> Finding {
    let declaration = &taken.declaration;
    let Some(class) = class_of(declaration) else {
        return Finding::inconclusive(format!(
            "the Talker Advertise's priority {} is neither Class A's nor Class B's",
            declaration.priority
        ));
    };
    let (Some(octets), Some(frames)) = (
        taken.format.avtpdu_octets(),
        taken.format.max_interval_frames(class),
    ) else {
        return Finding::inconclusive(format!(
            "the profiles do not say how {} is packed",
            taken.format.name()
        ));
    };
    let made = Reservation::of(declaration);
    let mut failures = Vec::new();
    if made.max_frame_size != octets {
        failures.push(format!(
            "a MaxFrameSize of {}, where the AVTPDUs of {} are {octets} octets",
            made.max_frame_size,
            taken.format.name()
        ));
    }
    if made.max_interval_frames != usize::from(frames) {
        failures.push(format!(
            "a MaxIntervalFrames of {}, where {} takes {frames} in Class {class:?}",
            made.max_interval_frames,
            taken.format.name()
        ));
    }
    let paced = pacing_in(
        &taken.check.arrivals,
        made.max_interval_frames,
        class_interval(class),
    );
    let mut unclear = None;
    if paced.most_in_window > paced.allowed {
        let burst = format!(
            "{} AVTPDUs within {} Class {class:?} intervals, where the reservation allows {}",
            paced.most_in_window,
            media_video::PACING_WINDOW,
            paced.allowed
        );
        if taken.precise {
            failures.push(burst);
        } else {
            unclear = Some(burst);
        }
    }
    let notes = vec![
        raw_note(taken),
        format!(
            "Class {class:?}, MaxFrameSize {}, MaxIntervalFrames {}, at most {} AVTPDUs in {} \
             intervals",
            made.max_frame_size,
            made.max_interval_frames,
            paced.most_in_window,
            media_video::PACING_WINDOW
        ),
    ];
    if let Some(burst) = unclear
        && failures.is_empty()
    {
        return Finding::new(
            Verdict::Inconclusive,
            format!(
                "{burst}, seen on software time stamps, which cannot tell the DUT's bursts from \
                 the tester's"
            ),
            notes,
        );
    }
    Finding::judged(
        failures,
        "it reserves what its format and class give, and keeps within it",
        notes,
    )
}

/// BV-52: a presentation time in each line's first AVTPDU only, the max
/// transit time after it was sent.
fn check_line_times(taken: &RawTaken) -> Finding {
    let finding = raw_finding(
        taken,
        &taken.check.presentation,
        "each line is due the max transit time after its first AVTPDU is sent",
    );
    if finding.verdict != Verdict::Pass {
        return finding;
    }
    let missing = if !taken.timed {
        "software time stamps are too coarse to judge the presentation times"
    } else if taken.check.lines_timed == 0 {
        "the tester received no line's first AVTPDU"
    } else {
        return finding;
    };
    Finding::new(Verdict::Inconclusive, missing, finding.notes)
}

/// BV-53: raw video in Class A, WARN in Class B.
fn check_raw_class(taken: &RawTaken) -> Finding {
    let failures = if class_of(&taken.declaration) == Some(SrClass::A) {
        Vec::new()
    } else {
        vec![format!(
            "raw video is advertised at priority {}, not in Class A, which the DUT claims",
            taken.declaration.priority
        )]
    };
    Finding::judged(
        failures,
        "raw video is advertised in Class A",
        vec![raw_note(taken)],
    )
    .recommended()
}

/// A stream output the tester takes raw video from.
struct RawOutput {
    stream: MediaStream,
    format: RawFormat,
    /// Whether SET_STREAM_FORMAT must first set the format.
    switch: bool,
}

/// The outputs in raw video now whose format leaves room on the link, or
/// else the first that lists such a format, in its smallest.
fn raw_outputs(model: &VideoModel, link_mbps: Option<u32>) -> Vec<RawOutput> {
    let fits = |format: &RawFormat| link_mbps.is_none_or(|rate| format.fits(rate));
    let outputs = &model.streams.outputs;
    let current: Vec<RawOutput> = outputs
        .iter()
        .filter_map(|stream| {
            let format = RawFormat::of(stream.current_format).filter(fits)?;
            Some(RawOutput {
                stream: stream.clone(),
                format,
                switch: false,
            })
        })
        .collect();
    if !current.is_empty() {
        return current;
    }
    outputs
        .iter()
        .find_map(|stream| {
            let format = stream
                .formats
                .iter()
                .filter_map(|format| RawFormat::of(*format))
                .filter(fits)
                .min_by_key(|format| format.wire_bits_per_second().unwrap_or(u64::MAX))?;
            Some(RawOutput {
                stream: stream.clone(),
                format,
                switch: true,
            })
        })
        .into_iter()
        .collect()
}

/// Takes the DUT's raw streams, one after another, and checks each.
fn run_raw(
    harness: &mut dyn Harness,
    pics: &Pics,
    lead: Lead,
    check: fn(&RawTaken) -> Finding,
) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    check_raw_streams(&mut atdecc, harness, pics, &model, lead, evidence, check)
}

fn check_raw_streams(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    model: &VideoModel,
    lead: Lead,
    mut evidence: Vec<Evidence>,
    check: fn(&RawTaken) -> Finding,
) -> Result<Outcome, HarnessError> {
    let link_mbps = link_rate_mbps(harness, pics, 0).ok();
    let outputs = raw_outputs(model, link_mbps);
    if outputs.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream output with raw video that fits the link",
            evidence,
        ));
    }
    let mut findings = Vec::new();
    for output in outputs {
        let RawOutput {
            stream,
            format,
            switch,
        } = output;
        let index = stream.index;
        let kind = DescriptorType::STREAM_OUTPUT;
        if switch
            && let Err(error) =
                atdecc.set_stream_format(harness, 0, kind, index, format.stream_format())
        {
            return Ok(Outcome::inconclusive(
                format!(
                    "{} cannot be set to {}, which it lists: {error}",
                    stream.label(),
                    format.name()
                ),
                evidence,
            ));
        }
        let taken = take_raw(atdecc, harness, &stream, format, lead, &mut evidence)?;
        if switch
            && let Err(error) =
                atdecc.set_stream_format(harness, 0, kind, index, stream.current_format)
        {
            evidence.push(Evidence {
                time: harness.now(),
                note: format!("{} cannot be set back: {error}", stream.label()),
            });
        }
        match taken {
            Ok(taken) => findings.push((stream.label(), check(&taken))),
            Err(outcome) => return Ok(outcome),
        }
    }
    Ok(combine(findings).outcome(harness.now(), evidence))
}

fn run_pictures(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let listed = check_listed_pictures(&model);
    if listed.verdict != Verdict::Pass {
        return Ok(listed.outcome(harness.now(), evidence));
    }
    let lead = Lead::Neighbor;
    check_raw_streams(
        &mut atdecc,
        harness,
        pics,
        &model,
        lead,
        evidence,
        check_sent_pictures,
    )
}

/// BV-35: no second of a stream with more frames than its cluster's
/// current frame rate, from when each frame came.
fn check_frames_sent(times: &[Nanos], cluster_rate: Option<f64>) -> Finding {
    let Some(rate) = cluster_rate else {
        return Finding::inconclusive(
            "no VIDEO_CLUSTER of the stream gives a current frame rate to compare with",
        );
    };
    let rate = rate.round() as u32;
    let note = format!(
        "{} frames received, where the VIDEO_CLUSTER gives {rate} fps",
        times.len()
    );
    if times.len() < 2 {
        return Finding::new(
            Verdict::Inconclusive,
            "the tester received under two frames",
            vec![note],
        );
    }
    let failures = too_many_frames(times, rate)
        .map(|span| {
            format!(
                "{} frames in {:.0} ms, where the VIDEO_CLUSTER gives {rate} fps",
                rate + 1,
                tslan_cert_engine::milliseconds(span)
            )
        })
        .into_iter()
        .collect();
    Finding::judged(
        failures,
        format!("no second holds more than {rate} frames"),
        vec![note],
    )
}

/// Takes `duration` of an MJPEG or H.264 stream.
fn take_compressed(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: &MediaStream,
    lead: Lead,
    duration: Nanos,
) -> Result<Result<(Joined, VideoReport), String>, HarnessError> {
    let mut avtpdus: Vec<(Nanos, Vec<u8>)> = Vec::new();
    let taken = take_stream(
        atdecc,
        harness,
        output,
        lead,
        duration,
        &mut |_, time, avtpdu| avtpdus.push((time, avtpdu.to_vec())),
    )?;
    Ok(taken.map(|joined| (joined, read_compressed(&avtpdus))))
}

fn read_compressed(avtpdus: &[(Nanos, Vec<u8>)]) -> VideoReport {
    let borrowed: Vec<(Nanos, &[u8])> = avtpdus
        .iter()
        .filter(|(_, avtpdu)| avtpdu.first() == Some(&media_video::SUBTYPE))
        .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
        .collect();
    check_video(&borrowed)
}

fn run_frames_sent(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, mut evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let mut findings = Vec::new();
    for output in &model.streams.outputs {
        let raw = RawFormat::of(output.current_format);
        if raw.is_none() && !Outputs::Video.takes(output) {
            continue;
        }
        let times = if let Some(format) = raw {
            let lead = Lead::Neighbor;
            match take_raw_for(
                &mut atdecc,
                harness,
                output,
                format,
                lead,
                RATE_CAPTURE,
                &mut evidence,
            )? {
                Ok(taken) => taken.check.frame_starts,
                Err(outcome) => return Ok(outcome),
            }
        } else {
            let lead = Lead::Neighbor;
            match take_compressed(&mut atdecc, harness, output, lead, RATE_CAPTURE)? {
                Ok((_, report)) => report
                    .frames
                    .iter()
                    .filter(|frame| frame.marked)
                    .map(|frame| frame.last_arrival)
                    .collect(),
                Err(reason) => return Ok(Outcome::inconclusive(reason, evidence)),
            }
        };
        let rate = model
            .cluster(output)
            .and_then(|cluster| frames_per_second(cluster.current_sampling_rate));
        findings.push((output.label(), check_frames_sent(&times, rate)));
    }
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream output whose current format is video",
            evidence,
        ));
    }
    Ok(combine(findings).outcome(harness.now(), evidence))
}

/// BV-40: every frame whole by its presentation time less `transit`. The
/// domain 0 time is the tester's plus `clock_offset`.
fn check_deadline(report: &VideoReport, clock_offset: Nanos, transit: Nanos) -> Finding {
    if let Some(finding) = received(report, None) {
        return finding;
    }
    let slack: Vec<Nanos> = report
        .frames
        .iter()
        .filter_map(|frame| {
            let last = frame.last_arrival + clock_offset;
            let due = Nanos::from(cvf::unwrap_timestamp(frame.presentation?, last as i64));
            Some(due - transit - last)
        })
        .collect();
    let Some(least) = slack.iter().min().copied() else {
        return Finding::inconclusive("the stream's frames carry no presentation times");
    };
    let late = slack
        .iter()
        .filter(|slack| **slack < -DEADLINE_TOLERANCE)
        .count();
    let failures = if late > 0 {
        vec![format!(
            "{late} of {} frames end after their presentation time less the {:.1} ms max transit \
             time, by up to {:.2} ms",
            slack.len(),
            tslan_cert_engine::milliseconds(transit),
            tslan_cert_engine::milliseconds(-least)
        )]
    } else {
        Vec::new()
    };
    let note = format!(
        "max transit time {:.1} ms; frames end at least {:.2} ms before their deadline",
        tslan_cert_engine::milliseconds(transit),
        tslan_cert_engine::milliseconds(least)
    );
    Finding::judged(
        failures,
        "every frame ends by its presentation time less the max transit time",
        vec![received_note(report), note],
    )
}

fn run_deadline(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    if !harness.precise_time_stamps() {
        return Ok(Outcome::inconclusive(
            "software time stamps are too coarse to judge when AVTPDUs are sent",
            evidence,
        ));
    }
    let mut findings = Vec::new();
    for output in &model.streams.outputs {
        if !Outputs::Video.takes(output) {
            continue;
        }
        let lead = Lead::Grandmaster;
        match take_compressed(&mut atdecc, harness, output, lead, CAPTURE)? {
            Ok((joined, report)) => {
                let offset = joined.clock_offset.unwrap_or(0);
                let finding = check_deadline(&report, offset, joined.transit);
                findings.push((output.label(), finding));
            }
            Err(reason) => return Ok(Outcome::inconclusive(reason, evidence)),
        }
    }
    if findings.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream output whose current format is MJPEG or H.264",
            evidence,
        ));
    }
    Ok(combine(findings).outcome(harness.now(), evidence))
}

/// Waits for the DUT to declare a stream of output `output` with a
/// MaxIntervalFrames of 1, other than those of `others`.
fn wait_narrow(
    peer: &mut SrpPeer,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    output: u16,
    mut others: Vec<u64>,
) -> Result<Option<TalkerDeclaration>, HarnessError> {
    let deadline = harness.now() + FALLBACK_WAIT;
    loop {
        let found = peer.wait_for_talker(harness, deadline, &mut |talker| {
            talker.max_interval_frames == 1
                && usize::from(talker.max_frame_size) <= MOST_AVTPDU
                && !others.contains(&talker.stream_id)
        })?;
        let Some(talker) = found else {
            return Ok(None);
        };
        let info = atdecc.stream_info(harness, 0, DescriptorType::STREAM_OUTPUT, output);
        if info.is_ok_and(|info| info.stream_id.0 == talker.stream_id) {
            return Ok(Some(talker));
        }
        others.push(talker.stream_id);
    }
}

fn run_fallback(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, model, mut evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => {
            return Ok(Outcome::inconclusive(
                format!("the DUT's entity cannot be read: {error}"),
                evidence,
            ));
        }
    };
    let configuration = model.streams.configuration;
    let replaced = match main_or_high_outputs(&mut atdecc, harness, pics, configuration) {
        Ok(outputs) => outputs,
        Err(error) => {
            return Ok(Outcome::inconclusive(
                format!("the DUT's H.264 controls cannot be read: {error}"),
                evidence,
            ));
        }
    };
    let mut compressed: Vec<(&MediaStream, u64)> = Vec::new();
    for output in &model.streams.outputs {
        if !Outputs::Video.takes(output) || replaced.contains(&output.index) {
            continue;
        }
        match atdecc.stream_info(harness, 0, DescriptorType::STREAM_OUTPUT, output.index) {
            Ok(info) => compressed.push((output, info.stream_id.0)),
            Err(error) => {
                return Ok(Outcome::inconclusive(
                    format!(
                        "the stream ID of {} cannot be read: {error}",
                        output.label()
                    ),
                    evidence,
                ));
            }
        }
    }
    let mut peer = SrpPeer::new(harness, 0);
    let now = harness.now();
    peer.declare_domain(now, Domain::CLASS_A);
    peer.declare_domain(now, Domain::CLASS_B);
    let mut wide = None;
    let mut unseen = Vec::new();
    for (output, stream_id) in &compressed {
        peer.connect_dut_talker(harness, dut, output.index)?;
        let deadline = harness.now() + STREAM_WAIT;
        let declared = peer.wait_for_talker(harness, deadline, &mut |talker| {
            talker.stream_id == *stream_id
        })?;
        match declared {
            Some(talker) if talker.max_interval_frames > 1 => {
                wide = Some((*output, talker));
                break;
            }
            Some(_) => {}
            None => unseen.push(output.label()),
        }
        peer.disconnect_dut_talker(harness, dut, output.index)?;
    }
    let Some((output, talker)) = wide else {
        peer.finish(harness)?;
        return Ok(if compressed.is_empty() {
            Outcome::inconclusive(
                "the DUT has no stream output whose current format is MJPEG or H.264",
                evidence,
            )
        } else if unseen.is_empty() {
            Outcome::new(
                Verdict::NotApplicable,
                "every MJPEG and H.264 stream is declared with a MaxIntervalFrames of 1",
                evidence,
            )
        } else {
            Outcome::inconclusive(
                format!(
                    "the DUT did not advertise the stream of {} within 10 s",
                    unseen.join(", ")
                ),
                evidence,
            )
        });
    };
    let label = output.label();
    evidence.push(Evidence {
        time: harness.now(),
        note: format!(
            "{label}, {}, declares stream {:#018x} with a MaxIntervalFrames of {}; the tester \
             declares Listener Asking Failed",
            describe_video(&[output.current_format]),
            talker.stream_id,
            talker.max_interval_frames
        ),
    });
    let others = peer
        .registered_talkers()
        .iter()
        .map(|other| other.stream_id)
        .filter(|other| *other != talker.stream_id)
        .collect();
    peer.declare_listener(harness.now(), talker.stream_id, ListenerState::AskingFailed);
    let narrow = wait_narrow(&mut peer, &mut atdecc, harness, output.index, others)?;
    let mut avtpdus: Vec<(Nanos, Vec<u8>)> = Vec::new();
    if let Some(narrow) = &narrow {
        evidence.push(Evidence {
            time: harness.now(),
            note: format!(
                "{label} declares stream {:#018x} with a MaxIntervalFrames of 1 and a \
                 MaxFrameSize of {}; the tester declares Listener Ready",
                narrow.stream_id, narrow.max_frame_size
            ),
        });
        let now = harness.now();
        if narrow.stream_id != talker.stream_id {
            peer.withdraw_listener(now, talker.stream_id);
        }
        peer.declare_listener(now, narrow.stream_id, ListenerState::Ready);
        fold_stream(
            &mut peer,
            harness,
            narrow.stream_id,
            now + STREAM_WAIT,
            CAPTURE,
            &mut |time, avtpdu| avtpdus.push((time, avtpdu.to_vec())),
        )?;
    }
    peer.disconnect_dut_talker(harness, dut, output.index)?;
    peer.finish(harness)?;
    let Some(narrow) = narrow else {
        return Ok(Outcome::fail(
            format!(
                "{label} is not declared again with a MaxIntervalFrames of 1 within 10 s of \
                 Listener Asking Failed"
            ),
            evidence,
        ));
    };
    let mut finding = check_pacing(
        &read_compressed(&avtpdus),
        Reservation::of(&narrow),
        harness.precise_time_stamps(),
    );
    if finding.verdict == Verdict::Pass {
        finding.summary =
            format!("{label} falls back to a MaxIntervalFrames of 1, and keeps within it");
    }
    Ok(finding.outcome(harness.now(), evidence))
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_video::{VideoPlan, video_stream};

    use super::*;

    const STREAM: u64 = 0x0200_5e10_0001_0002;

    #[test]
    fn a_frame_after_its_deadline_fails() {
        let report = read_compressed(&video_stream(&VideoPlan::mjpeg(STREAM)));
        let verdict = |transit| check_deadline(&report, 0, transit).verdict;
        assert_eq!(verdict(CLASS_B_TRANSIT), Verdict::Pass);
        assert_eq!(verdict(CLASS_B_TRANSIT + 40 * MILLISECOND), Verdict::Fail);
        let empty = read_compressed(&[]);
        assert_eq!(
            check_deadline(&empty, 0, CLASS_B_TRANSIT).verdict,
            Verdict::Inconclusive
        );
    }

    #[test]
    fn frames_are_counted_against_the_clusters_rate() {
        let at = |rate: Nanos| -> Vec<Nanos> {
            (0..2 * rate).map(|frame| frame * SECOND / rate).collect()
        };
        let verdict = |rate, cluster| check_frames_sent(&at(rate), cluster).verdict;
        assert_eq!(verdict(30, Some(30.0)), Verdict::Pass);
        assert_eq!(verdict(25, Some(30.0)), Verdict::Pass);
        assert_eq!(verdict(30, Some(15.0)), Verdict::Fail);
        assert_eq!(verdict(30, None), Verdict::Inconclusive);
    }
}
