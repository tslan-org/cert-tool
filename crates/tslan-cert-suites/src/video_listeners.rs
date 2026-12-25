//! Tests of the Basic Video Profile that send video to the DUT's
//! listener: raw video at the picture sizes and frame rates the profile
//! asks for, raw video in a format the DUT does not list, reservations as
//! wide as a talker may make, and H.264 test pictures whose display the
//! operator confirms.
//!
//! Where a test sends a stream, the tester leads gPTP domain 0, so that
//! the presentation times are in the DUT's own time.

use atdecc::descriptor::DescriptorType;
use atdecc::stream_format::StreamFormat;
use atdecc::{AcmpStatus, EntityId};
use avb_mrp::msrp::{Domain, ListenerState};
use avb_stream::cvf::Codec;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_raw::{FRAME_RATES, RawFormat, RawTweaks, raw_avtpdu};
use tslan_cert_engine::media_video::{
    CLASS_B_INTERVAL, CLASS_B_TRANSIT, H264Packing, MOST_AVTPDU, SIZE_720P, cvf_avtpdu,
    h264_payloads, is_h264, mjpeg_format, size_name,
};
use tslan_cert_engine::pics::SrClass;
use tslan_cert_engine::srp::{FrameContext, SrpPeer, TesterStream};
use tslan_cert_engine::video_limits::{LinkRow, SIZE_240P, level_name};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, OperatorTask, Outcome, SECOND,
    Verdict,
};

use crate::audio::{ANSWER_WAIT, Finding};
use crate::raw_video::{GRANDMASTER_SETTLE, follows_tester};
use crate::video::video_listeners;
use crate::video_formats::raw_sizes_required;
use crate::video_model::{VideoModel, link_row, read_video};
use crate::{Observes, Pics, TestCase};

/// The tests that ask the operator what the DUT's display shows.
pub const OPERATOR_TESTS: &[&str] = &["BV-21.1", "BV-56.1"];

/// How long the DUT has to declare a Listener for a stream it is bound to.
const LISTENER_WAIT: Nanos = 10 * SECOND;

/// How long the DUT's counters have to take in what was sent.
pub(crate) const COUNTERS_SETTLE: Nanos = 100 * MILLISECOND;

/// Whole frames sent in each raw format.
pub(crate) const FRAMES_EACH: usize = 3;

/// Octets of a CVF AVTPDU before its H.264 payload.
pub(crate) const H264_HEADER: usize = 28;

const H264_CLOCK: u64 = 90_000;

/// The tests here.
pub static TESTS: [TestCase; 5] = [
    TestCase {
        id: "BV-21.1",
        requirement: "BV-21",
        title: "H.264 to level 4.0 shown",
        purpose: "Leads gPTP domain 0 and sends the DUT's H.264 stream input a moving test pattern \
            in Constrained Baseline: 720p at 30 frames a second in level 3.1, and 1080p at 30 and at \
            15 in level 4.0. Asks the operator each time whether the DUT's display shows it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 40,
        applies: h264_listeners,
        ports: 1,
        run: run_level_4_pictures,
    },
    TestCase {
        id: "BV-24.1",
        requirement: "BV-24",
        title: "The widest video reservation accepted",
        purpose: "Advertises to the DUT's MJPEG and H.264 stream inputs a stream that reserves 1500 \
            octets and, in a Class B interval, the most AVTPDUs a talker may at the DUT's link rate: \
            1, 4 or 8. Binds each input and checks that the DUT declares Listener Ready, not Asking \
            Failed. That it presents the pictures shows only on its display.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: video_listeners,
        ports: 1,
        run: run_widest_reservation,
    },
    TestCase {
        id: "BV-39.1",
        requirement: "BV-39",
        title: "Unlisted raw video ignored",
        purpose: "Leads gPTP domain 0, binds a raw video stream input of the DUT, and sends it 1 s of \
            raw video at a picture size and frame rate it does not list, then 1 s in its own format. \
            Checks that the DUT keeps answering ATDECC, and by FRAMES_RX and MEDIA_LOCKED that it \
            takes the stream it lists.",
        observes: Observes::WireAndManagement,
        duration_seconds: 16,
        applies: video_listeners,
        ports: 1,
        run: run_unlisted_video,
    },
    TestCase {
        id: "BV-54.2",
        requirement: "BV-54",
        title: "Raw video received at each size",
        purpose: "Leads gPTP domain 0 and, at each raw picture size the profile asks for at the link \
            rate, at 30 frames a second and at the lowest rate listed, sets the DUT's stream input \
            to the format with SET_STREAM_FORMAT, binds it and sends 3 frames. Checks for Listener \
            Ready, MEDIA_LOCKED, FRAMES_RX within 10 % of the AVTPDUs sent, and no more \
            UNSUPPORTED_FORMAT. Sets the format back at the end.",
        observes: Observes::WireAndManagement,
        duration_seconds: 30,
        applies: video_listeners,
        ports: 1,
        run: run_raw_received,
    },
    TestCase {
        id: "BV-56.1",
        requirement: "BV-56",
        title: "H.264 at the link rate's level shown",
        purpose: "Leads gPTP domain 0 and sends the DUT's H.264 stream input a moving test pattern in \
            Constrained Baseline: 1080p at 60 frames a second in level 4.2 at 1 Gb/s, or 2160p at 30 \
            in level 5.1 from 2.5 Gb/s. Asks the operator whether the DUT's display shows it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 20,
        applies: fast_h264_listeners,
        ports: 1,
        run: run_top_level_picture,
    },
];

/// A listener that takes H.264.
fn h264_listeners(pics: &Pics) -> Option<&'static str> {
    video_listeners(pics)
        .or_else(|| (!pics.video.h264).then_some("the PICS says the DUT takes no H.264"))
}

/// A listener that takes H.264 at 1 Gb/s or faster, as far as the PICS
/// says.
fn fast_h264_listeners(pics: &Pics) -> Option<&'static str> {
    h264_listeners(pics).or_else(|| {
        let rate = pics.video.link_rate_mbps;
        (rate != 0 && LinkRow::of(rate) == LinkRow::Mbps100)
            .then_some("the profile asks for no H.264 over level 4.0 below 1 Gb/s")
    })
}

/// The tester's side of a stream to one of the DUT's stream inputs.
pub(crate) struct Session {
    pub(crate) atdecc: Atdecc,
    pub(crate) peer: SrpPeer,
    dut: EntityId,
    evidence: Vec<Evidence>,
}

impl Session {
    /// Starts one, the tester leading domain 0 when `lead` says so, or
    /// gives the outcome when the DUT does not follow.
    pub(crate) fn open(
        mut atdecc: Atdecc,
        harness: &mut dyn Harness,
        lead: bool,
        evidence: Vec<Evidence>,
    ) -> Result<Result<Self, Outcome>, HarnessError> {
        let dut = match atdecc.entity(harness, 0) {
            Ok(entity) => entity.id,
            Err(error) => {
                return Ok(Err(Outcome::inconclusive(
                    format!("the DUT's entity cannot be read: {error}"),
                    evidence,
                )));
            }
        };
        let mut peer = SrpPeer::new(harness, 0);
        let start = harness.now();
        peer.declare_domain(start, Domain::CLASS_A);
        peer.declare_domain(start, Domain::CLASS_B);
        if lead {
            peer = peer.with_domain0_grandmaster(harness);
            peer.run_for(harness, GRANDMASTER_SETTLE)?;
            if let Err(reason) = follows_tester(&mut peer, &mut atdecc, harness) {
                peer.finish(harness)?;
                return Ok(Err(Outcome::inconclusive(reason, evidence)));
            }
        }
        Ok(Ok(Self {
            atdecc,
            peer,
            dut,
            evidence,
        }))
    }

    pub(crate) fn note(&mut self, harness: &dyn Harness, note: impl Into<String>) {
        self.evidence.push(Evidence {
            time: harness.now(),
            note: note.into(),
        });
    }

    /// Advertises `stream` and binds the DUT's stream input `input` to it:
    /// why the DUT refused, or the Listener state it declares, Ready where
    /// it comes within `wait`.
    pub(crate) fn bind(
        &mut self,
        harness: &mut dyn Harness,
        input: u16,
        stream: TesterStream,
        wait: Nanos,
    ) -> Result<Result<Option<ListenerState>, String>, HarnessError> {
        let (unique_id, stream_id) = (stream.unique_id, stream.stream_id());
        self.peer.add_stream(harness.now(), stream, true);
        let answer = self
            .peer
            .bind_dut_listener(harness, self.dut, input, unique_id)?;
        match answer {
            Some(answer) if answer.status == AcmpStatus::SUCCESS => {}
            Some(answer) => {
                return Ok(Err(format!(
                    "the DUT refused CONNECT_RX with status {}",
                    answer.status.0
                )));
            }
            None => return Ok(Err("the DUT did not answer CONNECT_RX".to_owned())),
        }
        let deadline = harness.now() + wait;
        let ready = [ListenerState::Ready, ListenerState::ReadyFailed];
        let state = self
            .peer
            .wait_for_listener(harness, deadline, stream_id, &ready)?;
        Ok(Ok(
            state.or_else(|| self.peer.registered_listener(stream_id))
        ))
    }

    /// Undoes a binding and stops its stream.
    pub(crate) fn unbind(
        &mut self,
        harness: &mut dyn Harness,
        input: u16,
        stream_id: u64,
    ) -> Result<(), HarnessError> {
        let now = harness.now();
        self.peer.set_sending(now, stream_id, false);
        self.peer.unbind_dut_listener(harness, self.dut, input)?;
        self.peer.remove_stream(harness.now(), stream_id);
        self.peer.run_for(harness, 200 * MILLISECOND)
    }

    /// Sends a stream for `time`, and gives how many AVTPDUs went.
    pub(crate) fn send(
        &mut self,
        harness: &mut dyn Harness,
        stream_id: u64,
        time: Nanos,
    ) -> Result<u64, HarnessError> {
        let sent = |peer: &mut SrpPeer| peer.stream_mut(stream_id).map_or(0, |stream| stream.sent);
        let before = sent(&mut self.peer);
        self.peer.set_sending(harness.now(), stream_id, true);
        self.peer.run_for(harness, time)?;
        self.peer.set_sending(harness.now(), stream_id, false);
        self.peer.run_for(harness, COUNTERS_SETTLE)?;
        Ok(sent(&mut self.peer) - before)
    }

    /// The counters of stream input `input`, `None` for each it does not
    /// keep.
    pub(crate) fn counters(
        &mut self,
        harness: &mut dyn Harness,
        input: u16,
    ) -> Result<InputCounters, AtdeccError> {
        let counters = self
            .atdecc
            .counters(harness, 0, DescriptorType::STREAM_INPUT, input)?;
        Ok(counters
            .stream_input()
            .map_or_else(InputCounters::default, |counters| InputCounters {
                frames_rx: counters.frames_rx,
                media_locked: counters.media_locked,
                unsupported_format: counters.unsupported_format,
            }))
    }

    pub(crate) fn set_format(
        &mut self,
        harness: &mut dyn Harness,
        input: u16,
        format: StreamFormat,
    ) -> Result<(), AtdeccError> {
        self.atdecc
            .set_stream_format(harness, 0, DescriptorType::STREAM_INPUT, input, format)
            .map(|_| ())
    }

    /// Sets an input back to its format before the test, noting where the
    /// DUT refuses.
    pub(crate) fn restore(&mut self, harness: &mut dyn Harness, input: &MediaStream) {
        if let Err(error) = self.set_format(harness, input.index, input.current_format) {
            self.note(
                harness,
                format!("{} cannot be set back: {error}", input.label()),
            );
        }
    }

    /// Withdraws what the tester declares, and gives the outcome.
    pub(crate) fn close(
        mut self,
        harness: &mut dyn Harness,
        finding: Finding,
    ) -> Result<Outcome, HarnessError> {
        self.peer.finish(harness)?;
        Ok(finding.outcome(harness.now(), self.evidence))
    }
}

/// What the tests read of a STREAM_INPUT's counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InputCounters {
    pub(crate) frames_rx: Option<u32>,
    media_locked: Option<u32>,
    pub(crate) unsupported_format: Option<u32>,
}

/// How far a counter went up, where both readings have it.
pub(crate) fn counted(before: Option<u32>, after: Option<u32>) -> Option<u32> {
    Some(after?.wrapping_sub(before?))
}

/// Builds the AVTPDUs of raw video in `format`, frame after frame.
fn raw_builder(format: RawFormat) -> tslan_cert_engine::srp::PayloadBuilder {
    raw_builder_with(format, 0)
}

/// [`raw_builder`] with `event` in each AVTPDU's `evt`.
pub(crate) fn raw_builder_with(
    format: RawFormat,
    event: u8,
) -> tslan_cert_engine::srp::PayloadBuilder {
    let in_frame = format.avtpdus_per_frame().unwrap_or(1).max(1);
    let mut place = 0;
    Box::new(move |context: &FrameContext| {
        let avtpdu = raw_avtpdu(
            &format,
            context.stream_id,
            context.sequence,
            place,
            context.timestamp,
            RawTweaks {
                event,
                ..RawTweaks::default()
            },
        );
        place = (place + 1) % in_frame;
        avtpdu.unwrap_or_default()
    })
}

/// The time between the AVTPDUs of raw video in `format`.
fn raw_interval(format: &RawFormat) -> Nanos {
    let in_frame = format.avtpdus_per_frame().unwrap_or(1).max(1);
    format.frames_time(1).unwrap_or(SECOND) / in_frame as Nanos
}

/// A Class B stream of raw video in `format`.
pub(crate) fn raw_stream(mac: MacAddress, unique_id: u16, format: RawFormat) -> TesterStream {
    let octets = format
        .avtpdu_octets()
        .and_then(|octets| u16::try_from(octets).ok())
        .unwrap_or(MOST_AVTPDU as u16);
    let mut stream = TesterStream::new(
        mac,
        unique_id,
        Domain::CLASS_B,
        format.stream_format(),
        octets,
        raw_interval(&format),
        raw_builder(format),
    );
    if let Some(frames) = format.max_interval_frames(SrClass::B) {
        stream.declaration.max_interval_frames = frames;
    }
    stream.transit = CLASS_B_TRANSIT;
    stream
}

/// The raw formats `stream` lists.
pub(crate) fn raw_listed(stream: &MediaStream) -> Vec<RawFormat> {
    stream
        .formats
        .iter()
        .filter_map(|format| RawFormat::of(*format))
        .collect()
}

/// BV-54: what went wrong with raw video in `format` sent to `input`, or
/// `None`. An `Err` leaves it unjudged.
pub(crate) fn receive_raw(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    unique_id: u16,
    format: RawFormat,
) -> Result<Result<Option<String>, String>, HarnessError> {
    let name = format.name();
    if let Err(error) = session.set_format(harness, input.index, format.stream_format()) {
        return Ok(Ok(Some(format!(
            "{} lists {name} and refuses it in SET_STREAM_FORMAT: {error}",
            input.label()
        ))));
    }
    let stream = raw_stream(session.peer.mac(), unique_id, format);
    let stream_id = stream.stream_id();
    let state = session.bind(harness, input.index, stream, LISTENER_WAIT)?;
    let result = match state {
        Err(reason) => Err(reason),
        Ok(Some(ListenerState::Ready | ListenerState::ReadyFailed)) => {
            let before = session.counters(harness, input.index);
            let time = format.frames_time(FRAMES_EACH).unwrap_or(SECOND);
            let sent = session.send(harness, stream_id, time)?;
            let after = session.counters(harness, input.index);
            match (before, after) {
                (Ok(before), Ok(after)) => {
                    session.note(
                        harness,
                        format!("{name}: {sent} AVTPDUs sent; counters {before:?} to {after:?}"),
                    );
                    judge_received(&name, sent, before, after)
                }
                (Err(error), _) | (_, Err(error)) => Err(format!(
                    "the counters of {} cannot be read: {error}",
                    input.label()
                )),
            }
        }
        Ok(_) => Ok(Some(format!(
            "declares no Listener Ready for {name} within 10 s"
        ))),
    };
    session.unbind(harness, input.index, stream_id)?;
    Ok(result)
}

/// What the counters say of `sent` AVTPDUs in a format the DUT lists.
fn judge_received(
    name: &str,
    sent: u64,
    before: InputCounters,
    after: InputCounters,
) -> Result<Option<String>, String> {
    let Some(received) = counted(before.frames_rx, after.frames_rx) else {
        return Err(
            "the DUT does not report its stream input's FRAMES_RX, so what it takes cannot be \
             seen"
                .to_owned(),
        );
    };
    let received = u64::from(received);
    if received.abs_diff(sent) * 10 > sent {
        return Ok(Some(format!(
            "FRAMES_RX counts {received} of {sent} AVTPDUs of {name}"
        )));
    }
    if let Some(refused @ 1..) = counted(before.unsupported_format, after.unsupported_format) {
        return Ok(Some(format!(
            "UNSUPPORTED_FORMAT counts {refused} AVTPDUs of {name}"
        )));
    }
    if counted(before.media_locked, after.media_locked) == Some(0) {
        return Ok(Some(format!("MEDIA_LOCKED does not count {name}")));
    }
    Ok(None)
}

/// The raw formats to send for each required size, with the input that
/// lists each, and the sizes no input lists at 30 frames a second.
fn raw_to_send(model: &VideoModel, row: LinkRow) -> (Vec<(MediaStream, RawFormat)>, Vec<String>) {
    let inputs = &model.streams.inputs;
    let mut wanted = Vec::new();
    let mut unlisted = Vec::new();
    for size in raw_sizes_required(row) {
        let at_size = |stream: &MediaStream| -> Vec<RawFormat> {
            raw_listed(stream)
                .into_iter()
                .filter(|format| format.is_basic() && format.size() == size)
                .collect()
        };
        let top = row.listener_raw().frame_rate;
        let top_format = RawFormat::basic(size, top);
        let lister =
            |format: RawFormat| inputs.iter().find(|input| at_size(input).contains(&format));
        match top_format.and_then(|format| Some((lister(format)?.clone(), format))) {
            Some(found) => wanted.push(found),
            None => unlisted.push(format!(
                "its STREAM_INPUTs do not list raw {} at {top} fps",
                size_name(size)
            )),
        }
        let slowest = inputs
            .iter()
            .flat_map(|input| {
                at_size(input)
                    .into_iter()
                    .map(move |format| (input, format))
            })
            .filter(|(_, format)| Some(*format) != top_format)
            .min_by_key(|(_, format)| format.nominal_rate().unwrap_or(u32::MAX));
        if let Some((input, format)) = slowest {
            wanted.push((input.clone(), format));
        }
    }
    (wanted, unlisted)
}

fn run_raw_received(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (rate, row) = match link_row(harness, pics) {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let (atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let (wanted, mut failures) = raw_to_send(&model, row);
    if wanted.is_empty() {
        let finding = Finding::judged(failures, String::new(), Vec::new());
        return Ok(finding.outcome(harness.now(), evidence));
    }
    let mut session = match Session::open(atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let mut unjudged = None;
    let mut received = 0;
    let mut used: Vec<&MediaStream> = Vec::new();
    for (unique_id, (input, format)) in (0u16..).zip(&wanted) {
        if !format.fits(rate) {
            continue;
        }
        if !used.iter().any(|known| known.index == input.index) {
            used.push(input);
        }
        match receive_raw(&mut session, harness, input, unique_id, *format)? {
            Ok(None) => received += 1,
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
            format!("takes raw video in each of the {received} formats sent"),
            Vec::new(),
        ),
    };
    session.close(harness, finding)
}

/// A raw format at a size and rate `listed` has not, small enough to send
/// at `link_mbps`.
fn unlisted_format(listed: &[RawFormat], link_mbps: u32) -> Option<RawFormat> {
    const LOWEST_RATE: u32 = 24;
    [SIZE_240P, (640, 480), SIZE_720P]
        .into_iter()
        .flat_map(|size| {
            FRAME_RATES
                .iter()
                .rev()
                .filter(|(_, rate)| (LOWEST_RATE..=60).contains(rate))
                .filter_map(move |(_, rate)| RawFormat::basic(size, *rate))
        })
        .find(|format| {
            let same_picture = |known: &RawFormat| {
                known.size() == format.size() && known.frame_rate == format.frame_rate
            };
            format.fits(link_mbps) && !listed.iter().any(same_picture)
        })
}

fn run_unlisted_video(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (link_mbps, _) = match link_row(harness, pics) {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let (atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let inputs = &model.streams.inputs;
    let fits = |format: &RawFormat| format.fits(link_mbps);
    let current = inputs
        .iter()
        .find_map(|input| Some((input, RawFormat::of(input.current_format).filter(fits)?)));
    let smallest = || {
        inputs.iter().find_map(|input| {
            let smallest = raw_listed(input)
                .into_iter()
                .filter(fits)
                .filter(|format| format.nominal_rate().is_some_and(|rate| rate >= 10))
                .min_by_key(|format| format.wire_bits_per_second().unwrap_or(u64::MAX))?;
            Some((input, smallest))
        })
    };
    let Some((input, own)) = current.or_else(smallest) else {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream input with raw video that fits the link",
            evidence,
        ));
    };
    let Some(other) = unlisted_format(&raw_listed(input), link_mbps) else {
        return Ok(Outcome::inconclusive(
            format!(
                "{} lists every raw format the tester could send it as unlisted",
                input.label()
            ),
            evidence,
        ));
    };
    let mut session = match Session::open(atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let switched = own.stream_format() != input.current_format;
    if switched && let Err(error) = session.set_format(harness, input.index, own.stream_format()) {
        let reason = format!(
            "{} cannot be set to {}, which it lists: {error}",
            input.label(),
            own.name()
        );
        return session.close(harness, Finding::inconclusive(reason));
    }
    let finding = send_unlisted_then_own(&mut session, harness, input, own, other)?;
    if switched {
        session.restore(harness, input);
    }
    session.close(harness, finding)
}

/// BV-39: 1 s of `other`, which `input` does not list, then 1 s of `own`.
fn send_unlisted_then_own(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: &MediaStream,
    own: RawFormat,
    other: RawFormat,
) -> Result<Finding, HarnessError> {
    let wide = raw_stream(session.peer.mac(), 0, other).declaration;
    let mut stream = raw_stream(session.peer.mac(), 0, own);
    let declared = &mut stream.declaration;
    declared.max_frame_size = declared.max_frame_size.max(wide.max_frame_size);
    declared.max_interval_frames = declared.max_interval_frames.max(wide.max_interval_frames);
    let stream_id = stream.stream_id();
    let state = session.bind(harness, input.index, stream, LISTENER_WAIT)?;
    let ready = matches!(
        state,
        Ok(Some(ListenerState::Ready | ListenerState::ReadyFailed))
    );
    let finding = if ready {
        let before = session.counters(harness, input.index);
        let switch_to = |session: &mut Session, format: RawFormat| {
            if let Some(stream) = session.peer.stream_mut(stream_id) {
                stream.interval = raw_interval(&format);
                stream.builder = raw_builder(format);
            }
        };
        switch_to(session, other);
        let unlisted_sent = session.send(harness, stream_id, SECOND)?;
        session.note(
            harness,
            format!(
                "sent {unlisted_sent} AVTPDUs of {}, which {} does not list",
                other.name(),
                input.label()
            ),
        );
        match (before, session.counters(harness, input.index)) {
            (Ok(_), Err(AtdeccError::NoResponse(_))) => Finding::judged(
                vec![format!(
                    "no longer answers ATDECC after raw video in {}, which it does not list",
                    other.name()
                )],
                String::new(),
                Vec::new(),
            ),
            (Err(error), _) | (_, Err(error)) => Finding::inconclusive(format!(
                "the counters of {} cannot be read: {error}",
                input.label()
            )),
            (Ok(before), Ok(between)) => {
                switch_to(session, own);
                let sent = session.send(harness, stream_id, SECOND)?;
                match session.counters(harness, input.index) {
                    Ok(after) => {
                        session.note(
                            harness,
                            format!(
                                "then sent {sent} AVTPDUs of {}; counters {before:?}, then \
                                 {between:?}, then {after:?}",
                                own.name()
                            ),
                        );
                        judge_after_unlisted(sent, before, between, after)
                    }
                    Err(error) => Finding::judged(
                        vec![format!(
                            "answers ATDECC no longer after raw video it does not list: {error}"
                        )],
                        String::new(),
                        Vec::new(),
                    ),
                }
            }
        }
    } else {
        let reason = state.err().unwrap_or_else(|| {
            format!(
                "the DUT declared no Listener Ready for {} within 10 s",
                own.name()
            )
        });
        Finding::inconclusive(reason)
    };
    session.unbind(harness, input.index, stream_id)?;
    Ok(finding)
}

/// What the counters say of the listed stream after the unlisted one.
fn judge_after_unlisted(
    sent: u64,
    before: InputCounters,
    between: InputCounters,
    after: InputCounters,
) -> Finding {
    let Some(received) = counted(between.frames_rx, after.frames_rx) else {
        return Finding::inconclusive(
            "the DUT does not report its stream input's FRAMES_RX, so what it takes cannot be seen",
        );
    };
    let mut failures = Vec::new();
    if u64::from(received) * 10 < sent * 9 {
        failures.push(format!(
            "FRAMES_RX counts {received} of {sent} AVTPDUs in a listed format, after the unlisted \
             one"
        ));
    } else if counted(before.media_locked, after.media_locked) == Some(0) {
        failures.push(
            "MEDIA_LOCKED does not count the stream in a listed format, after the unlisted one"
                .to_owned(),
        );
    }
    Finding::judged(
        failures,
        "keeps answering, and takes its own format after raw video it does not list",
        Vec::new(),
    )
}

fn run_widest_reservation(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let row = match link_row(harness, pics) {
        Ok((_, row)) => row,
        Err(outcome) => return Ok(outcome),
    };
    let (atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let inputs = &model.streams.inputs;
    let mjpeg = inputs
        .iter()
        .find(|input| mjpeg_format(input.current_format).is_some());
    let h264 = inputs.iter().find(|input| is_h264(input.current_format));
    let chosen: Vec<&MediaStream> = mjpeg.into_iter().chain(h264).collect();
    if chosen.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream input whose current format is MJPEG or H.264",
            evidence,
        ));
    }
    let mut session = match Session::open(atdecc, harness, false, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let frames = row.most_interval_frames();
    let mut failures = Vec::new();
    let mut unjudged = None;
    for (unique_id, input) in (0u16..).zip(chosen) {
        let mut stream = TesterStream::new(
            session.peer.mac(),
            unique_id,
            Domain::CLASS_B,
            input.current_format,
            MOST_AVTPDU as u16,
            CLASS_B_INTERVAL,
            Box::new(|_| Vec::new()),
        );
        stream.declaration.max_interval_frames = frames;
        let stream_id = stream.stream_id();
        let state = session.bind(harness, input.index, stream, LISTENER_WAIT)?;
        session.note(
            harness,
            format!(
                "{} bound to a stream of {MOST_AVTPDU} octets {frames} a Class B interval: \
                 {state:?}",
                input.label()
            ),
        );
        match state {
            Ok(Some(ListenerState::Ready)) => {}
            Ok(Some(ListenerState::AskingFailed | ListenerState::ReadyFailed)) => {
                failures.push(format!(
                    "{} refuses a stream of {MOST_AVTPDU} octets {frames} a Class B interval, on a \
                     {} link",
                    input.label(),
                    row.name()
                ));
            }
            Ok(_) => {
                unjudged.get_or_insert_with(|| {
                    format!("{} declares no Listener within 10 s", input.label())
                });
            }
            Err(reason) => {
                unjudged.get_or_insert(reason);
            }
        }
        session.unbind(harness, input.index, stream_id)?;
    }
    let finding = match unjudged {
        Some(reason) if failures.is_empty() => Finding::inconclusive(reason),
        _ => Finding::judged(
            failures,
            format!(
                "declares Listener Ready for {MOST_AVTPDU} octets {frames} a Class B interval, on a \
                 {} link",
                row.name()
            ),
            Vec::new(),
        ),
    };
    session.close(harness, finding)
}

/// A second of H.264 test pictures, and the rate they are sent at.
#[derive(Debug, Clone, Copy)]
struct Clip {
    /// The access units, in the byte stream format of ITU-T H.264 Annex B.
    annex_b: &'static [u8],
    size: (u16, u16),
    level_idc: u8,
    frame_rate: u8,
}

const CLIP_720P30: Clip = Clip {
    annex_b: include_bytes!("../clips/720p30.h264"),
    size: SIZE_720P,
    level_idc: 31,
    frame_rate: 30,
};
const CLIP_1080P30: Clip = Clip {
    annex_b: include_bytes!("../clips/1080p30.h264"),
    size: (1920, 1080),
    level_idc: 40,
    frame_rate: 30,
};
const CLIP_1080P60: Clip = Clip {
    annex_b: include_bytes!("../clips/1080p60.h264"),
    size: (1920, 1080),
    level_idc: 42,
    frame_rate: 60,
};
const CLIP_2160P30: Clip = Clip {
    annex_b: include_bytes!("../clips/2160p30.h264"),
    size: (3840, 2160),
    level_idc: 51,
    frame_rate: 30,
};

impl Clip {
    fn name(&self) -> String {
        format!(
            "{} at {} fps, H.264 level {}",
            size_name(self.size),
            self.frame_rate,
            level_name(self.level_idc)
        )
    }

    /// The NAL units of each picture, its parameter sets first. Each of
    /// the clips' pictures is one slice.
    fn pictures(&self) -> Vec<Vec<Vec<u8>>> {
        const SLICE: u8 = 1;
        const IDR_SLICE: u8 = 5;
        let mut starts: Vec<usize> = self
            .annex_b
            .windows(3)
            .enumerate()
            .filter(|(_, octets)| *octets == [0, 0, 1])
            .map(|(place, _)| place + 3)
            .collect();
        starts.push(self.annex_b.len() + 3);
        let mut pictures = Vec::new();
        let mut units = Vec::new();
        for pair in starts.windows(2) {
            let unit = &self.annex_b[pair[0]..pair[1] - 3];
            let end = unit.iter().rposition(|octet| *octet != 0).unwrap_or(0) + 1;
            let unit = unit[..end].to_vec();
            let kind = unit[0] & 0x1f;
            units.push(unit);
            if kind == SLICE || kind == IDR_SLICE {
                pictures.push(std::mem::take(&mut units));
            }
        }
        pictures
    }

    /// The clip over and over, one AVTPDU a Class B interval.
    fn stream(&self, mac: MacAddress, unique_id: u16, format: StreamFormat) -> TesterStream {
        let period = SECOND / Nanos::from(self.frame_rate);
        let mut gaps = Vec::new();
        // Each AVTPDU's payload, its picture, whether it starts and ends it.
        let mut packets: Vec<(Vec<u8>, u64, bool, bool)> = Vec::new();
        let pictures = self.pictures();
        let count = pictures.len() as u64;
        for (number, units) in (0u64..).zip(&pictures) {
            let room = MOST_AVTPDU - H264_HEADER;
            let payloads = h264_payloads(units, room, H264Packing::SingleAndFuA);
            let last = payloads.len().saturating_sub(1);
            for (place, payload) in payloads.into_iter().enumerate() {
                gaps.push(if place == last {
                    period - CLASS_B_INTERVAL * last as Nanos
                } else {
                    CLASS_B_INTERVAL
                });
                packets.push((payload, number, place == 0, place == last));
            }
        }
        let rate = u64::from(self.frame_rate);
        let mut presentation = 0u32;
        let builder = move |context: &FrameContext| {
            let total = packets.len().max(1) as u64;
            let Some((payload, number, first, last)) =
                packets.get((context.index % total) as usize)
            else {
                return Vec::new();
            };
            if *first {
                presentation = context.timestamp.wrapping_add(period as u32);
            }
            let picture = context.index / total * count + number;
            cvf_avtpdu(
                Codec::H264,
                context.stream_id,
                context.sequence,
                ends_nal(payload).then_some(presentation),
                Some((picture * H264_CLOCK / rate) as u32),
                *last,
                payload,
            )
        };
        let mut stream = TesterStream::new(
            mac,
            unique_id,
            Domain::CLASS_B,
            format,
            MOST_AVTPDU as u16,
            CLASS_B_INTERVAL,
            Box::new(builder),
        );
        stream.gaps = gaps;
        stream.transit = CLASS_B_TRANSIT;
        stream
    }
}

/// Whether an RFC 6184 payload ends a NAL unit: any but an FU-A fragment
/// without its E bit.
fn ends_nal(payload: &[u8]) -> bool {
    const FU_A: u8 = 28;
    match payload {
        [indicator, header, ..] if indicator & 0x1f == FU_A => header & 0x40 != 0,
        _ => true,
    }
}

/// Sends each clip to the DUT's H.264 input in turn, and asks the operator
/// whether it shows.
fn run_pictures(harness: &mut dyn Harness, clips: &[Clip]) -> Result<Outcome, HarnessError> {
    let (atdecc, model, evidence) = match read_video(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let inputs = &model.streams.inputs;
    let listed = |input: &MediaStream| {
        input
            .formats
            .iter()
            .copied()
            .find(|format| is_h264(*format))
    };
    let Some((input, format)) = inputs
        .iter()
        .find(|input| is_h264(input.current_format))
        .map(|input| (input, input.current_format))
        .or_else(|| {
            inputs
                .iter()
                .find_map(|input| Some((input, listed(input)?)))
        })
    else {
        return Ok(Outcome::inconclusive(
            "the DUT has no stream input that lists H.264",
            evidence,
        ));
    };
    let mut session = match Session::open(atdecc, harness, true, evidence)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let switched = format != input.current_format;
    if switched && let Err(error) = session.set_format(harness, input.index, format) {
        let reason = format!("{} cannot be set to H.264: {error}", input.label());
        return session.close(harness, Finding::inconclusive(reason));
    }
    let mut failures = Vec::new();
    let mut unjudged = None;
    for (unique_id, clip) in (0u16..).zip(clips) {
        match show_clip(&mut session, harness, input.index, unique_id, format, clip)? {
            Ok(true) => {}
            Ok(false) => failures.push(format!(
                "the operator says the DUT's display does not show {}",
                clip.name()
            )),
            Err(reason) => {
                unjudged = Some(reason);
                break;
            }
        }
    }
    if switched {
        session.restore(harness, input);
    }
    let finding = match unjudged {
        Some(reason) if failures.is_empty() => Finding::inconclusive(reason),
        _ => {
            let names: Vec<String> = clips.iter().map(Clip::name).collect();
            Finding::judged(
                failures,
                format!("the operator sees {}", names.join("; ")),
                Vec::new(),
            )
        }
    };
    session.close(harness, finding)
}

/// Whether the operator sees `clip`, or why that is not known.
fn show_clip(
    session: &mut Session,
    harness: &mut dyn Harness,
    input: u16,
    unique_id: u16,
    format: StreamFormat,
    clip: &Clip,
) -> Result<Result<bool, String>, HarnessError> {
    let stream = clip.stream(session.peer.mac(), unique_id, format);
    let stream_id = stream.stream_id();
    let answer = match session.bind(harness, input, stream, LISTENER_WAIT)? {
        Err(reason) => Err(reason),
        Ok(Some(ListenerState::Ready | ListenerState::ReadyFailed)) => {
            session.note(harness, format!("sends {}, over and over", clip.name()));
            session.peer.set_sending(harness.now(), stream_id, true);
            session.peer.run_for(harness, SECOND)?;
            let task = OperatorTask::ConfirmPicture {
                level_idc: clip.level_idc,
                height: clip.size.1,
                frames_per_second: clip.frame_rate,
            };
            if harness.ask_operator(task) {
                wait_answer(session, harness, clip)?
            } else {
                Err("there is no operator to say what the DUT's display shows".to_owned())
            }
        }
        Ok(_) => Err(format!(
            "the DUT declared no Listener Ready for {} within 10 s",
            clip.name()
        )),
    };
    session.unbind(harness, input, stream_id)?;
    Ok(answer)
}

fn wait_answer(
    session: &mut Session,
    harness: &mut dyn Harness,
    clip: &Clip,
) -> Result<Result<bool, String>, HarnessError> {
    let deadline = harness.now() + ANSWER_WAIT;
    loop {
        if let Some(yes) = harness.operator_answer() {
            session.note(
                harness,
                format!("the operator answers {}", if yes { "yes" } else { "no" }),
            );
            return Ok(Ok(yes));
        }
        if harness.now() >= deadline {
            return Ok(Err(format!(
                "the operator did not say within {} s whether the display shows {}",
                ANSWER_WAIT / SECOND,
                clip.name()
            )));
        }
        session.peer.run_for(harness, 100 * MILLISECOND)?;
    }
}

fn run_level_4_pictures(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let slower = Clip {
        frame_rate: 15,
        ..CLIP_1080P30
    };
    run_pictures(harness, &[CLIP_720P30, CLIP_1080P30, slower])
}

fn run_top_level_picture(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    match link_row(harness, pics) {
        Ok((_, LinkRow::Mbps100)) => Ok(Outcome::new(
            Verdict::NotApplicable,
            "the profile asks for no H.264 over level 4.0 below 1 Gb/s",
            Vec::new(),
        )),
        Ok((_, LinkRow::Gbps1)) => run_pictures(harness, &[CLIP_1080P60]),
        Ok((_, LinkRow::Gbps2_5)) => run_pictures(harness, &[CLIP_2160P30]),
        Err(outcome) => Ok(outcome),
    }
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_video::{check_video, pacing};
    use tslan_cert_engine::video_limits::lowest_level;

    use super::*;

    #[test]
    fn each_clip_is_a_well_formed_stream_of_its_level() {
        for clip in [CLIP_720P30, CLIP_1080P30, CLIP_1080P60, CLIP_2160P30] {
            let mut stream = clip.stream(MacAddress([2, 0, 0, 0, 0, 1]), 0, StreamFormat(0));
            assert_eq!(
                stream.gaps.iter().sum::<Nanos>() / 1_000,
                (SECOND / Nanos::from(clip.frame_rate) * clip.pictures().len() as Nanos) / 1_000,
                "{}",
                clip.name()
            );
            let mut time = 0;
            let mut avtpdus = Vec::new();
            for index in 0..stream.gaps.len() {
                let avtpdu = (stream.builder)(&FrameContext {
                    stream_id: 1,
                    sequence: index as u8,
                    timestamp: (time + CLASS_B_TRANSIT) as u32,
                    index: index as u64,
                });
                avtpdus.push((time, avtpdu));
                time += stream.gaps[index];
            }
            let borrowed: Vec<(Nanos, &[u8])> = avtpdus
                .iter()
                .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
                .collect();
            let report = check_video(&borrowed);
            assert_eq!(report.frames.len(), usize::from(clip.frame_rate));
            assert!(
                report.fragmentation.is_empty()
                    && report.timestamps.is_empty()
                    && report.oversize.is_empty()
                    && report.idr_without_parameter_sets.is_empty(),
                "{report:?}"
            );
            let paced = pacing(&report.arrivals, 1);
            assert!(paced.most_in_window <= paced.allowed, "{paced:?}");
            let sps = &report.sps[0];
            assert!(sps.is_constrained_baseline() && sps.is_420_8_bit());
            let size = (u32::from(clip.size.0), u32::from(clip.size.1));
            assert_eq!((sps.size(), sps.level_idc), (size, clip.level_idc));
            assert_eq!(
                lowest_level(size, u32::from(clip.frame_rate)),
                Some(clip.level_idc)
            );
        }
    }

    #[test]
    fn an_unlisted_format_is_one_the_input_lacks() {
        let first = unlisted_format(&[], 100).expect("one");
        let other = unlisted_format(&[first], 100).expect("another");
        assert_ne!(other, first);
        assert!(other.fits(100));
    }

    #[test]
    fn the_counters_decide() {
        let read = |frames_rx, media_locked, unsupported_format| InputCounters {
            frames_rx: Some(frames_rx),
            media_locked: Some(media_locked),
            unsupported_format: Some(unsupported_format),
        };
        let start = read(10, 1, 0);
        let judged = |after| judge_received("raw", 100, start, after);
        assert_eq!(judged(read(110, 2, 0)), Ok(None));
        assert!(judged(read(50, 2, 0)).is_ok_and(|failure| failure.is_some()));
        assert!(judged(read(110, 1, 0)).is_ok_and(|failure| failure.is_some()));
        assert!(judged(read(110, 2, 5)).is_ok_and(|failure| failure.is_some()));
        assert!(judged(InputCounters::default()).is_err());
        let after = |after| judge_after_unlisted(100, start, read(40, 1, 30), after).verdict;
        assert_eq!(after(read(140, 2, 30)), Verdict::Pass);
        assert_eq!(after(read(40, 1, 30)), Verdict::Fail);
        assert_eq!(after(InputCounters::default()), Verdict::Inconclusive);
    }
}
