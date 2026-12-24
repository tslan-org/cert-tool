//! AVB Wireless checks on the time carriers of a capture: the beacon time
//! element of Mode B, how an access point keeps it and its gPTP messages
//! when a station asks for other intervals, and the FTM and TM frames of
//! Mode A (AVB Wireless Profile §2).

use std::collections::{BTreeMap, BTreeSet};

use gptp::dot11::ftm::{
    ACTION_FTM, ACTION_FTM_REQUEST, CATEGORY_PUBLIC, FineTimingMeasurement, FtmParameters,
    FtmRequest, STATUS_FAILED, STATUS_INCAPABLE, STATUS_SUCCESSFUL,
};
use gptp::dot11::{
    ACTION_TIMING_MEASUREMENT, CATEGORY_UNPROTECTED_WNM, ELEMENT_VENDOR_SPECIFIC, TimingMeasurement,
};
use gptp::message::{Body, Message, MessageType, Tlv};

use crate::pics::WirelessMode;
use crate::verdict::{Evidence, Outcome};
use crate::wireless_air::{Air, is_group, milliseconds, push_evidence, residuals, seen, warn};
use crate::wireless_capture::{AirFrame, Element, subtype};
use crate::{MILLISECOND, MacAddress, Nanos, SECOND, plural};

/// The beacon time element's organization identifier and sub-ID: the
/// MA-S 8C-1F-64-36-C and the AVB Wireless sub-ID 0x006 (§2.4.1).
pub const BEACON_ELEMENT_IDENTIFIER: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x06];
/// The OUI of the earlier drafts' elements, followed by type 0x00 or 0x01.
const EARLIER_OUI: [u8; 3] = [0x8c, 0x1f, 0x64];
const ETHERTYPE_GPTP: u16 = 0x88f7;
/// The Follow_Up the element carries.
const FOLLOW_UP_OCTETS: usize = 76;
/// The element's length, without and with the capture bracket.
const ELEMENT_LENGTH: usize = 90;
const ELEMENT_LENGTH_BRACKETED: usize = 92;
/// The longest the element may go unrefreshed.
const LONGEST_STALL: Nanos = SECOND;
/// The widest spread of the offset between the element's two times, and
/// the least jump taken for a step.
const PAIRING_SPREAD: Nanos = 100 * MILLISECOND;
/// Refreshes needed to judge the pairing: a second's worth.
const FEWEST_REFRESHES: usize = 8;
/// Samples a step must hold for to be a new level, not an outlier.
const STEADY_SAMPLES: usize = 3;

/// The Extended Capabilities element and its FTM Responder bit (bit 70).
const ELEMENT_EXTENDED_CAPABILITIES: u8 = 127;
const FTM_RESPONDER_OCTET: usize = 8;
const FTM_RESPONDER_BIT: u8 = 0x40;
const ELEMENT_HT_OPERATION: u8 = 61;
const ELEMENT_VHT_OPERATION: u8 = 192;
const ELEMENT_EXTENSION: u8 = 255;
const EXTENSION_HE_OPERATION: u8 = 36;
/// How soon an FTM frame must follow a request to answer it.
const ANSWER_WITHIN: Nanos = 100 * MILLISECOND;

/// The longest t4 - t1 may be (§2.3: a response above 1 ms is discarded).
const LONGEST_TURNAROUND_PICOSECONDS: i128 = 1_000_000_000;
/// How far the grandmaster time may stray from a line through t1, in ns.
const MAPPING_RESIDUAL: f64 = 1_000.0;
/// The span of t1 over which one line is fitted, so that a clock's rate
/// wandering over minutes does not count against the mapping.
const FIT_WINDOW: Nanos = 2 * SECOND;
const FEWEST_FIT_POINTS: usize = 5;

/// The sync interval whose burst sizing the profile recommends (§2.3).
const RECOMMENDED_LOG: i8 = -5;
/// A request resumed within this of the old phase is at the same phase.
const SAME_PHASE: Nanos = MILLISECOND;
/// A request this soon after an Incapable answer is the immediate retry
/// with other parameters, not a restart of the schedule.
const IMMEDIATE_RETRY: Nanos = 20 * MILLISECOND;

/// One beacon time element, decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeaconTime {
    /// preciseOriginTimestamp plus correctionField: the grandmaster's time
    /// when the access point sampled its TSF, in nanoseconds.
    pub grandmaster_time: Nanos,
    /// The access point's TSF then, in microseconds.
    pub tsf: u64,
    /// The time between the two captures in microseconds, if given.
    pub bracket: Option<u16>,
    /// gmTimeBaseIndicator of the Follow_Up information TLV.
    pub time_base_indicator: u16,
    /// lastGmPhaseChange, a ScaledNs: nanoseconds times 2^16.
    pub last_gm_phase_change: i128,
}

impl BeaconTime {
    /// The grandmaster time less the TSF, in nanoseconds: what a station
    /// adds to its own TSF.
    pub fn offset(&self) -> Nanos {
        self.grandmaster_time - i128::from(self.tsf) * 1_000
    }
}

/// What one Vendor Specific element says about time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementForm {
    /// The beacon time element.
    Current(BeaconTime),
    /// The beacon time element's identifier, with octets that do not
    /// decode: the reason.
    Malformed(String),
    /// An earlier draft's element: 8C:1F:64 and this type.
    Earlier(u8),
}

/// The time an element gives, if it is the beacon time element or an
/// earlier draft's.
pub fn beacon_time(element: &Element) -> Option<ElementForm> {
    let body = element.body;
    if element.id != ELEMENT_VENDOR_SPECIFIC || body.len() < 4 {
        return None;
    }
    if body.starts_with(&BEACON_ELEMENT_IDENTIFIER) {
        return Some(match decode_beacon_time(body) {
            Ok(time) => ElementForm::Current(time),
            Err(reason) => ElementForm::Malformed(reason),
        });
    }
    (body[..3] == EARLIER_OUI && body[3] <= 1).then_some(ElementForm::Earlier(body[3]))
}

fn decode_beacon_time(body: &[u8]) -> Result<BeaconTime, String> {
    if body.len() != ELEMENT_LENGTH && body.len() != ELEMENT_LENGTH_BRACKETED {
        return Err(format!(
            "its length is {}, not {ELEMENT_LENGTH} or {ELEMENT_LENGTH_BRACKETED}",
            body.len()
        ));
    }
    let identifier = BEACON_ELEMENT_IDENTIFIER.len();
    let follow_up = &body[identifier..identifier + FOLLOW_UP_OCTETS];
    let message = Message::decode(follow_up)
        .map_err(|error| format!("its Follow_Up does not decode: {error}"))?;
    let Body::FollowUp { precise_origin } = message.body else {
        return Err(format!(
            "it carries a {:?} message, not a Follow_Up",
            message.message_type()
        ));
    };
    let information = message
        .follow_up_information()
        .ok_or("its Follow_Up has no Follow_Up information TLV")?;
    let tsf_at = identifier + FOLLOW_UP_OCTETS;
    let mut tsf = [0; 8];
    tsf.copy_from_slice(&body[tsf_at..tsf_at + 8]);
    let bracket = body
        .get(tsf_at + 8..tsf_at + 10)
        .map(|octets| u16::from_le_bytes([octets[0], octets[1]]));
    Ok(BeaconTime {
        grandmaster_time: precise_origin.nanos() + (i128::from(message.header.correction) >> 16),
        tsf: u64::from_le_bytes(tsf),
        bracket,
        time_base_indicator: information.gm_time_base_indicator,
        last_gm_phase_change: information.last_gm_phase_change,
    })
}

/// The Beacon and Probe Response frames the DUT's access point sent.
fn beacons<'a>(air: &Air<'a>, bssid: MacAddress) -> Vec<&'a AirFrame> {
    air.frames()
        .iter()
        .filter(|frame| frame.is_beacon_or_probe_response() && frame.transmitter() == Some(bssid))
        .collect()
}

fn no_beacons(bssid: MacAddress) -> Outcome {
    Outcome::inconclusive(
        format!("the capture holds no Beacon or Probe Response from {bssid}"),
        Vec::new(),
    )
}

fn unknown_dut() -> Outcome {
    Outcome::inconclusive("the DUT's address is not known", Vec::new())
}

/// One refresh of the element: the frames that carried it, first and
/// last, and what it said.
struct Refresh<'a> {
    first: &'a AirFrame,
    last: &'a AirFrame,
    time: BeaconTime,
}

/// WL-06.1: the beacon time element in every Beacon and Probe Response,
/// refreshed without stalling, with its two times sampled together, and
/// its grandmaster fields kept current.
pub fn beacon_element(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let frames = beacons(air, bssid);
    if frames.is_empty() {
        return no_beacons(bssid);
    }
    let mut refreshes: Vec<Refresh> = Vec::new();
    let mut lacking = Vec::new();
    let mut earlier = Vec::new();
    for frame in frames.iter().copied() {
        let forms: Vec<ElementForm> = frame
            .beacon()
            .map(|beacon| beacon.elements.iter().filter_map(beacon_time).collect())
            .unwrap_or_default();
        if let Some(reason) = forms.iter().find_map(|form| match form {
            ElementForm::Malformed(reason) => Some(reason),
            _ => None,
        }) {
            return Outcome::fail(
                format!("the beacon time element is malformed: {reason}"),
                vec![seen(frame, format!("a malformed element: {reason}"))],
            );
        }
        let current = forms.iter().find_map(|form| match form {
            ElementForm::Current(time) => Some(*time),
            _ => None,
        });
        let older = forms.iter().find_map(|form| match form {
            ElementForm::Earlier(kind) => Some(*kind),
            _ => None,
        });
        match (current, older) {
            (Some(time), _) => match refreshes.last_mut() {
                Some(refresh) if refresh.time == time => refresh.last = frame,
                _ => refreshes.push(Refresh {
                    first: frame,
                    last: frame,
                    time,
                }),
            },
            (None, Some(kind)) => {
                lacking.push(frame);
                earlier.push((frame, kind));
            }
            (None, None) => lacking.push(frame),
        }
    }
    if refreshes.is_empty() && !earlier.is_empty() {
        let evidence = earlier
            .iter()
            .take(3)
            .map(|(frame, kind)| {
                seen(
                    frame,
                    format!("the earlier form 8C:1F:64 type 0x{kind:02x}"),
                )
            })
            .collect();
        return Outcome::fail(
            "the access point publishes only an earlier draft's element (8C:1F:64 type 0x00 or \
             0x01), not the beacon time element 8C:1F:64:36:C0:06",
            evidence,
        );
    }
    if !lacking.is_empty() {
        let mut evidence = Vec::new();
        for frame in &lacking {
            push_evidence(&mut evidence, seen(frame, "no beacon time element"));
        }
        return Outcome::fail(
            format!(
                "{} of {} Beacon and Probe Response frames lack the beacon time element",
                lacking.len(),
                frames.len()
            ),
            evidence,
        );
    }
    judge_refreshes(&refreshes, frames.len())
}

/// The refresh and pairing parts of WL-06.1.
fn judge_refreshes(refreshes: &[Refresh], frame_count: usize) -> Outcome {
    if let Some(stalled) = refreshes
        .iter()
        .find(|refresh| refresh.last.time - refresh.first.time > LONGEST_STALL)
    {
        let span = stalled.last.time - stalled.first.time;
        return Outcome::fail(
            format!(
                "the element was not refreshed for {:.0} ms: the same element is in the beacons \
                 from frame {} to frame {}",
                milliseconds(span),
                stalled.first.number,
                stalled.last.number
            ),
            vec![
                seen(stalled.first, "the element first carried"),
                seen(stalled.last, "the same element, still carried"),
            ],
        );
    }
    if refreshes.len() < FEWEST_REFRESHES {
        return Outcome::inconclusive(
            format!(
                "only {} of the element: capture at least 60 s of beacons",
                plural(refreshes.len(), "refresh", "refreshes")
            ),
            Vec::new(),
        );
    }
    let segments = segments(refreshes);
    let jump_evidence = |segment: &Segment| {
        let refresh = &refreshes[segment.members[0]];
        let previous = &refreshes[segment.members[0] - 1];
        (
            refresh.time.offset() - previous.time.offset(),
            vec![
                seen(previous.first, offset_note(&previous.time)),
                seen(refresh.first, offset_note(&refresh.time)),
            ],
        )
    };
    if let Some(outlier) = segments.iter().skip(1).find(|segment| {
        !segment.explained && segment.members.len() < STEADY_SAMPLES && !segment.at_end
    }) {
        let (jump, evidence) = jump_evidence(outlier);
        return Outcome::fail(
            format!(
                "the grandmaster time and TSF are not sampled together: their offset jumps by \
                 {:.1} ms and back",
                milliseconds(jump)
            ),
            evidence,
        );
    }
    if let Some(step) = segments
        .iter()
        .skip(1)
        .find(|segment| !segment.explained && segment.members.len() >= STEADY_SAMPLES)
    {
        let (jump, evidence) = jump_evidence(step);
        return Outcome::fail(
            format!(
                "the grandmaster fields are not kept current: the offset steps by {:.1} ms with \
                 gmTimeBaseIndicator unchanged at {}",
                milliseconds(jump),
                refreshes[step.members[0]].time.time_base_indicator
            ),
            evidence,
        );
    }
    let widest = segments
        .iter()
        .map(|segment| offset_spread(refreshes, &segment.members))
        .max()
        .unwrap_or(0);
    let first = &refreshes[0];
    let last = &refreshes[refreshes.len() - 1];
    let evidence = vec![
        seen(first.first, offset_note(&first.time)),
        seen(last.first, offset_note(&last.time)),
    ];
    if widest > PAIRING_SPREAD {
        return Outcome::fail(
            format!(
                "the grandmaster time and TSF are not sampled together: their offset spreads \
                 over {:.1} ms, beyond 100 ms",
                milliseconds(widest)
            ),
            evidence,
        );
    }
    let refresh_interval = (i128::from(last.time.tsf) - i128::from(first.time.tsf)) * 1_000
        / (refreshes.len() as i128 - 1);
    let steps = segments.len() - 1;
    let steps_note = if steps > 0 {
        format!(
            "; {} with gmTimeBaseIndicator changed",
            plural(steps, "step", "steps")
        )
    } else {
        String::new()
    };
    Outcome::pass(
        format!(
            "all {frame_count} Beacon and Probe Response frames carry the element; {} about \
             every {:.0} ms, none stalled; the offset between its two times spreads over \
             {:.2} ms{steps_note}",
            plural(refreshes.len(), "refresh", "refreshes"),
            milliseconds(refresh_interval),
            milliseconds(widest)
        ),
        evidence,
    )
}

fn offset_note(time: &BeaconTime) -> String {
    format!(
        "grandmaster time {} ns, TSF {} us, offset {} ns, gmTimeBaseIndicator {}",
        time.grandmaster_time,
        time.tsf,
        time.offset(),
        time.time_base_indicator
    )
}

/// A run of refreshes whose offset holds within the pairing spread.
struct Segment {
    members: Vec<usize>,
    /// It began with a change of gmTimeBaseIndicator, or the capture.
    explained: bool,
    /// It runs to the end of the capture.
    at_end: bool,
}

/// The refreshes split where the offset jumps.
fn segments(refreshes: &[Refresh]) -> Vec<Segment> {
    let mut segments = vec![Segment {
        members: vec![0],
        explained: true,
        at_end: false,
    }];
    for (index, pair) in refreshes.windows(2).enumerate() {
        let (previous, current) = (&pair[0].time, &pair[1].time);
        if (current.offset() - previous.offset()).abs() > PAIRING_SPREAD {
            segments.push(Segment {
                members: vec![index + 1],
                explained: current.time_base_indicator != previous.time_base_indicator,
                at_end: false,
            });
        } else if let Some(segment) = segments.last_mut() {
            segment.members.push(index + 1);
        }
    }
    if let Some(segment) = segments.last_mut() {
        segment.at_end = true;
    }
    segments
}

/// How far the offsets of some refreshes spread about a line through
/// them, so that the rate between the two clocks does not count.
fn offset_spread(refreshes: &[Refresh], members: &[usize]) -> Nanos {
    if members.len() < 3 {
        return 0;
    }
    let base = &refreshes[members[0]].time;
    let points: Vec<(f64, f64)> = members
        .iter()
        .map(|index| {
            let time = &refreshes[*index].time;
            (
                (i128::from(time.tsf) - i128::from(base.tsf)) as f64 * 1_000.0,
                (time.offset() - base.offset()) as f64,
            )
        })
        .collect();
    let Some(residuals) = residuals(&points) else {
        return 0;
    };
    let highest = residuals.iter().copied().fold(f64::MIN, f64::max);
    let lowest = residuals.iter().copied().fold(f64::MAX, f64::min);
    (highest - lowest) as Nanos
}

/// The channel width in MHz that a Beacon's operation elements give: HT,
/// VHT, and HE in the 6 GHz band. 80+80 MHz counts as 160.
pub fn channel_width(elements: &[Element]) -> u16 {
    let find = |id: u8| elements.iter().find(|element| element.id == id);
    let mut width = 20;
    if let Some(ht) = find(ELEMENT_HT_OPERATION)
        && let Some(information) = ht.body.get(1)
        && information & 0x04 != 0
        && matches!(information & 0x03, 1 | 3)
    {
        width = 40;
    }
    if let Some(vht) = find(ELEMENT_VHT_OPERATION)
        && let [kind, _, second, ..] = vht.body
    {
        width = match *kind {
            1 if *second == 0 => 80,
            1..=3 => 160,
            _ => width,
        };
    }
    let he = elements.iter().find(|element| {
        element.id == ELEMENT_EXTENSION && element.body.first() == Some(&EXTENSION_HE_OPERATION)
    });
    if let Some(he) = he
        && let Some(control) = he_six_gigahertz_control(he.body)
    {
        width = match control & 0x03 {
            0 => 20,
            1 => 40,
            2 => 80,
            _ => 160,
        };
    }
    width
}

/// The Control octet of an HE Operation element's 6 GHz Operation
/// Information, if it has one.
fn he_six_gigahertz_control(body: &[u8]) -> Option<u8> {
    // The Element ID Extension, HE Operation Parameters (3), BSS Color
    // Information (1), Basic HE-MCS And NSS Set (2).
    let parameters = u32::from_le_bytes([*body.get(1)?, *body.get(2)?, *body.get(3)?, 0]);
    let mut at = 7;
    if parameters & 1 << 14 != 0 {
        at += 3;
    }
    if parameters & 1 << 15 != 0 {
        at += 1;
    }
    if parameters & 1 << 17 == 0 {
        return None;
    }
    body.get(at + 1).copied()
}

/// Whether a Beacon's elements set the FTM Responder Extended Capability.
fn ftm_responder_bit(elements: &[Element]) -> bool {
    elements.iter().any(|element| {
        element.id == ELEMENT_EXTENDED_CAPABILITIES
            && element
                .body
                .get(FTM_RESPONDER_OCTET)
                .is_some_and(|octet| octet & FTM_RESPONDER_BIT != 0)
    })
}

/// An FTM Request in a frame, and who sent it to whom.
struct Request<'a> {
    frame: &'a AirFrame,
    from: MacAddress,
    to: MacAddress,
    request: FtmRequest,
}

/// An FTM frame, and who sent it to whom.
struct Ftm<'a> {
    frame: &'a AirFrame,
    from: MacAddress,
    to: MacAddress,
    ftm: FineTimingMeasurement,
}

fn requests<'a>(air: &Air<'a>) -> Vec<Request<'a>> {
    air.frames()
        .iter()
        .filter_map(|frame| {
            let action = frame.action()?;
            if action.get(..2) != Some(&[CATEGORY_PUBLIC, ACTION_FTM_REQUEST]) {
                return None;
            }
            Some(Request {
                frame,
                from: frame.transmitter()?,
                to: frame.receiver(),
                request: FtmRequest::decode(action).ok()?,
            })
        })
        .collect()
}

fn ftm_frames<'a>(air: &Air<'a>) -> Vec<Ftm<'a>> {
    air.frames()
        .iter()
        .filter_map(|frame| {
            let action = frame.action()?;
            if action.get(..2) != Some(&[CATEGORY_PUBLIC, ACTION_FTM]) {
                return None;
            }
            Some(Ftm {
                frame,
                from: frame.transmitter()?,
                to: frame.receiver(),
                ftm: FineTimingMeasurement::decode(action).ok()?,
            })
        })
        .collect()
}

/// WL-10.1: the FTM Responder Extended Capability, FTM Requests answered,
/// and one channel width throughout.
pub fn ftm_responder(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let frames = beacons(air, bssid);
    if frames.is_empty() {
        return no_beacons(bssid);
    }
    let mut widths: Vec<(u16, &AirFrame)> = Vec::new();
    for frame in frames.iter().copied() {
        let elements = frame
            .beacon()
            .map(|beacon| beacon.elements)
            .unwrap_or_default();
        if !ftm_responder_bit(&elements) {
            return Outcome::fail(
                "the access point does not set the FTM Responder Extended Capability (bit 70)",
                vec![seen(frame, "Extended Capabilities without FTM Responder")],
            );
        }
        let width = channel_width(&elements);
        if !widths.iter().any(|(known, _)| *known == width) {
            widths.push((width, frame));
        }
    }
    let width = widths[0].0;
    if widths.len() > 1 {
        let evidence = widths
            .iter()
            .map(|(width, frame)| seen(frame, format!("a {width} MHz channel")))
            .collect();
        let listed: Vec<String> = widths.iter().map(|(width, _)| width.to_string()).collect();
        return Outcome::fail(
            format!(
                "the channel width changes during the capture: {} MHz",
                listed.join(", ")
            ),
            evidence,
        );
    }
    let mut evidence = vec![seen(
        frames[0],
        format!("FTM Responder set, a {width} MHz channel"),
    )];
    let answers: Vec<Ftm> = ftm_frames(air)
        .into_iter()
        .filter(|ftm| ftm.from == bssid)
        .collect();
    // Each station's requests and how many were answered.
    let mut stations: Vec<(MacAddress, usize, usize)> = Vec::new();
    for request in requests(air) {
        if request.to != bssid || request.request.trigger != 1 {
            continue;
        }
        let answered = answers.iter().any(|answer| {
            answer.to == request.from
                && answer.frame.time > request.frame.time
                && answer.frame.time - request.frame.time <= ANSWER_WITHIN
        });
        match stations
            .iter_mut()
            .find(|(station, _, _)| *station == request.from)
        {
            Some(entry) => {
                entry.1 += 1;
                entry.2 += usize::from(answered);
            }
            None => {
                stations.push((request.from, 1, usize::from(answered)));
                let answer_note = if answered { ", answered" } else { "" };
                push_evidence(
                    &mut evidence,
                    seen(
                        request.frame,
                        format!("FTM Request from {}{answer_note}", request.from),
                    ),
                );
            }
        }
    }
    if let Some((station, asked, _)) = stations.iter().find(|(_, _, answered)| *answered == 0) {
        return Outcome::fail(
            format!(
                "the access point answers none of the {} from {station} with an FTM frame",
                plural(*asked, "FTM Request", "FTM Requests")
            ),
            evidence,
        );
    }
    if stations.is_empty() {
        return Outcome::inconclusive(
            format!(
                "the FTM Responder capability is set and the channel stays {width} MHz wide, but \
                 no station sent an FTM Request: have a station range during the capture"
            ),
            evidence,
        );
    }
    let asked: usize = stations.iter().map(|(_, asked, _)| asked).sum();
    let answered: usize = stations.iter().map(|(_, _, answered)| answered).sum();
    Outcome::pass(
        format!(
            "the FTM Responder capability is set, the channel stays {width} MHz wide, and the \
             access point answered {answered} of {} from {}",
            plural(asked, "FTM Request", "FTM Requests"),
            plural(stations.len(), "station", "stations")
        ),
        evidence,
    )
}

/// How a Mode A carrier's timestamps count: their width in bits and the
/// picoseconds in one unit.
#[derive(Debug, Clone, Copy)]
struct Counter {
    bits: u32,
    picoseconds: i128,
    name: &'static str,
}

const FTM_COUNTER: Counter = Counter {
    bits: 48,
    picoseconds: 1,
    name: "FTM",
};
const TM_COUNTER: Counter = Counter {
    bits: 32,
    picoseconds: 10_000,
    name: "TM",
};

impl Counter {
    /// The picoseconds from `earlier` to `later`, both modulo the
    /// counter's width, as a signed difference.
    fn between(self, earlier: u64, later: u64) -> i128 {
        let shift = 64 - self.bits;
        let difference = (later.wrapping_sub(earlier) << shift) as i64 >> shift;
        i128::from(difference) * self.picoseconds
    }
}

/// An FTM or TM frame of the access point, as the Mode A checks read it.
struct Timing<'a> {
    frame: &'a AirFrame,
    station: MacAddress,
    dialog_token: u8,
    follow_up_dialog_token: u8,
    tod: u64,
    toa: u64,
    /// preciseOriginTimestamp plus correctionField of the element's
    /// Follow_Up, in nanoseconds.
    grandmaster_time: Option<Nanos>,
}

fn grandmaster_time(message: &Message) -> Option<Nanos> {
    match message.body {
        Body::FollowUp { precise_origin } if message.message_type() == MessageType::FollowUp => {
            Some(precise_origin.nanos() + (i128::from(message.header.correction) >> 16))
        }
        _ => None,
    }
}

fn ftm_timing<'a>(frame: &'a AirFrame, action: &[u8]) -> Option<Timing<'a>> {
    if action.get(..2) != Some(&[CATEGORY_PUBLIC, ACTION_FTM]) {
        return None;
    }
    let ftm = FineTimingMeasurement::decode(action).ok()?;
    Some(Timing {
        frame,
        station: frame.receiver(),
        dialog_token: ftm.dialog_token,
        follow_up_dialog_token: ftm.follow_up_dialog_token,
        tod: ftm.tod,
        toa: ftm.toa,
        grandmaster_time: ftm
            .follow_up_message()
            .and_then(|message| grandmaster_time(&message)),
    })
}

fn tm_timing<'a>(frame: &'a AirFrame, action: &[u8]) -> Option<Timing<'a>> {
    if action.get(..2) != Some(&[CATEGORY_UNPROTECTED_WNM, ACTION_TIMING_MEASUREMENT]) {
        return None;
    }
    let tm = TimingMeasurement::decode(action).ok()?;
    Some(Timing {
        frame,
        station: frame.receiver(),
        dialog_token: tm.dialog_token,
        follow_up_dialog_token: tm.follow_up_dialog_token,
        tod: u64::from(tm.tod),
        toa: u64::from(tm.toa),
        grandmaster_time: tm
            .follow_up_message()
            .and_then(|message| grandmaster_time(&message)),
    })
}

fn timing_frames<'a>(air: &Air<'a>, bssid: MacAddress, counter: Counter) -> Vec<Timing<'a>> {
    air.frames()
        .iter()
        .filter(|frame| frame.transmitter() == Some(bssid))
        .filter_map(|frame| {
            let action = frame.action()?;
            if counter.bits == FTM_COUNTER.bits {
                ftm_timing(frame, action)
            } else {
                tm_timing(frame, action)
            }
        })
        .collect()
}

/// The largest distance of the grandmaster time from a line through t1,
/// fitted over windows of [`FIT_WINDOW`], and the points fitted. Points
/// are (t1, grandmaster time), both in nanoseconds.
fn mapping_residual(points: &[(Nanos, Nanos)]) -> (Option<f64>, usize) {
    let mut largest: Option<f64> = None;
    let mut fitted = 0;
    let mut start = 0;
    while start < points.len() {
        let mut end = start;
        while end < points.len() && points[end].0 - points[start].0 <= FIT_WINDOW {
            end += 1;
        }
        let window = &points[start..end];
        if window.len() >= FEWEST_FIT_POINTS {
            let (base_x, base_y) = window[0];
            let relative: Vec<(f64, f64)> = window
                .iter()
                .map(|(x, y)| ((x - base_x) as f64, (y - base_y) as f64))
                .collect();
            if let Some(residuals) = residuals(&relative) {
                let worst = residuals
                    .iter()
                    .map(|value| value.abs())
                    .fold(0.0, f64::max);
                largest = Some(largest.map_or(worst, |known| known.max(worst)));
                fitted += window.len();
            }
        }
        start = end.max(start + 1);
    }
    (largest, fitted)
}

/// WL-03.1: the IEEE 802.1AS-2020 §12.7 element in each FTM or TM frame
/// that follows up an earlier one, t4 after t1 modulo the counter, and the
/// grandmaster time following t1 as a hardware mapping does.
pub fn mode_a_element(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let counter = if air.pics.wireless.mode == WirelessMode::ModeATm {
        TM_COUNTER
    } else {
        FTM_COUNTER
    };
    let frames = timing_frames(air, bssid, counter);
    if frames.is_empty() {
        return Outcome::inconclusive(
            format!(
                "the access point sent no {} frame: have a Mode A station synchronize during the \
                 capture",
                counter.name
            ),
            Vec::new(),
        );
    }
    let follow_ups: Vec<usize> = (0..frames.len())
        .filter(|index| frames[*index].follow_up_dialog_token != 0)
        .collect();
    if follow_ups.is_empty() {
        return Outcome::inconclusive(
            format!(
                "none of the access point's {} {} frames follows up an earlier one",
                frames.len(),
                counter.name
            ),
            Vec::new(),
        );
    }
    let without: Vec<&Timing> = follow_ups
        .iter()
        .map(|index| &frames[*index])
        .filter(|timing| timing.grandmaster_time.is_none())
        .collect();
    if !without.is_empty() {
        let mut evidence = Vec::new();
        for timing in &without {
            push_evidence(
                &mut evidence,
                seen(
                    timing.frame,
                    format!(
                        "follows up dialog token {} without the 12.7 element",
                        timing.follow_up_dialog_token
                    ),
                ),
            );
        }
        return Outcome::fail(
            format!(
                "{} of {} {} frames that follow up an earlier one carry no IEEE 802.1AS-2020 \
                 12.7 element",
                without.len(),
                follow_ups.len(),
                counter.name
            ),
            evidence,
        );
    }
    let unmatched: Vec<usize> = follow_ups
        .iter()
        .copied()
        .filter(|index| {
            let timing = &frames[*index];
            !frames[..*index].iter().any(|earlier| {
                earlier.station == timing.station
                    && earlier.dialog_token == timing.follow_up_dialog_token
                    && timing.frame.time - earlier.frame.time <= SECOND
            })
        })
        .collect();
    if unmatched.len() * 2 > follow_ups.len() {
        let timing = &frames[unmatched[0]];
        return Outcome::fail(
            format!(
                "{} of {} {} frames name in follow_up_dialog_token no frame that the access point \
                 sent the station in the second before",
                unmatched.len(),
                follow_ups.len(),
                counter.name
            ),
            vec![seen(
                timing.frame,
                format!(
                    "follow_up_dialog_token {} names no earlier frame",
                    timing.follow_up_dialog_token
                ),
            )],
        );
    }
    let late: Vec<(&Timing, i128)> = follow_ups
        .iter()
        .map(|index| {
            let timing = &frames[*index];
            (timing, counter.between(timing.tod, timing.toa))
        })
        .filter(|(_, turnaround)| *turnaround <= 0 || *turnaround >= LONGEST_TURNAROUND_PICOSECONDS)
        .collect();
    if let Some((timing, turnaround)) = late.first() {
        return Outcome::fail(
            format!(
                "in {} of {} {} frames t4 - t1, taken modulo 2^{}, is not between 0 and 1 ms",
                late.len(),
                follow_ups.len(),
                counter.name,
                counter.bits
            ),
            vec![seen(
                timing.frame,
                format!(
                    "t1 {} and t4 {}: t4 - t1 is {turnaround} ps",
                    timing.tod, timing.toa
                ),
            )],
        );
    }
    judge_mapping(&frames, &follow_ups, counter)
}

/// The hardware mapping part of WL-03.1.
fn judge_mapping(frames: &[Timing], follow_ups: &[usize], counter: Counter) -> Outcome {
    let mut stations: Vec<MacAddress> = Vec::new();
    for index in follow_ups {
        if !stations.contains(&frames[*index].station) {
            stations.push(frames[*index].station);
        }
    }
    let mut largest: Option<(f64, MacAddress)> = None;
    let mut fitted = 0;
    for station in &stations {
        let mut points: Vec<(Nanos, Nanos)> = Vec::new();
        let mut unwrapped: i128 = 0;
        let mut previous: Option<u64> = None;
        for index in follow_ups {
            let timing = &frames[*index];
            let Some(grandmaster) = timing.grandmaster_time else {
                continue;
            };
            if timing.station != *station {
                continue;
            }
            if let Some(previous) = previous {
                unwrapped += counter.between(previous, timing.tod);
            }
            previous = Some(timing.tod);
            points.push((unwrapped / 1_000, grandmaster));
        }
        let (residual, count) = mapping_residual(&points);
        fitted += count;
        if let Some(residual) = residual
            && largest.is_none_or(|(known, _)| residual > known)
        {
            largest = Some((residual, *station));
        }
    }
    let first = &frames[follow_ups[0]];
    let evidence = vec![seen(first.frame, "the first frame with the element")];
    let Some((residual, station)) = largest else {
        return Outcome::inconclusive(
            format!(
                "every frame that follows up carries the 12.7 element, but too few of them fall \
                 within {} s of each other to check the mapping to gPTP time",
                FIT_WINDOW / SECOND
            ),
            evidence,
        );
    };
    if residual > MAPPING_RESIDUAL {
        return Outcome::fail(
            format!(
                "the grandmaster time in the elements strays up to {:.2} us from a straight line \
                 through t1 (to {station}): the {} counter is not mapped to gPTP time in hardware",
                residual / 1_000.0,
                counter.name
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "{} {} frames follow up an earlier one, each with the 12.7 element and t4 - t1 \
             between 0 and 1 ms; over {fitted} of them the grandmaster time stays within {:.0} ns \
             of a line through t1",
            follow_ups.len(),
            counter.name,
            residual
        ),
        evidence,
    )
}

/// An initial FTM Request of the station and the answer it got, if any.
struct Asked<'a> {
    frame: &'a AirFrame,
    parameters: FtmParameters,
    /// The parameters of the initial FTM frame answering it.
    answer: Option<FtmParameters>,
}

/// The station's initial FTM Requests to the access point, each with the
/// access point's answer.
fn initial_requests<'a>(air: &Air<'a>, station: MacAddress, bssid: MacAddress) -> Vec<Asked<'a>> {
    let mut asked: Vec<Asked<'a>> = requests(air)
        .into_iter()
        .filter(|request| {
            request.from == station && request.to == bssid && request.request.trigger == 1
        })
        .filter_map(|request| {
            Some(Asked {
                frame: request.frame,
                parameters: request.request.parameters?,
                answer: None,
            })
        })
        .collect();
    for ftm in ftm_frames(air) {
        let Some(parameters) = ftm.ftm.parameters else {
            continue;
        };
        if ftm.from != bssid || ftm.to != station {
            continue;
        }
        if let Some(request) = asked
            .iter_mut()
            .rev()
            .find(|request| request.frame.time < ftm.frame.time)
            && request.answer.is_none()
        {
            request.answer = Some(parameters);
        }
    }
    asked
}

fn refused(parameters: &FtmParameters) -> bool {
    parameters.status != STATUS_SUCCESSFUL || !(2..=3).contains(&parameters.ftms_per_burst)
}

fn burst_shape(parameters: &FtmParameters) -> (u8, u8) {
    (parameters.burst_duration, parameters.min_delta)
}

fn describe(parameters: &FtmParameters) -> String {
    format!(
        "{} frames, Bursts Exponent {}, ASAP {}, Burst Duration {}, Min Delta FTM {}",
        parameters.ftms_per_burst,
        parameters.bursts_exponent,
        u8::from(parameters.asap),
        parameters.burst_duration,
        parameters.min_delta
    )
}

/// The burst sizes a station may ask for, and which its requests did.
struct BurstSizes<'a> {
    own_log: i8,
    recommended: (u8, u8),
    own: (u8, u8),
    asked: usize,
    good: Vec<&'a Asked<'a>>,
    /// Sized for its own interval, the log -5 ones never refused before.
    unasked: Vec<&'a Asked<'a>>,
    interim: Vec<&'a Asked<'a>>,
    refused: bool,
}

fn burst_sizes<'a>(asked: &'a [Asked<'a>], own_log: i8) -> BurstSizes<'a> {
    let mut sizes = BurstSizes {
        own_log,
        recommended: burst_shape(&FtmParameters::for_sync(RECOMMENDED_LOG, 3)),
        own: burst_shape(&FtmParameters::for_sync(own_log, 3)),
        asked: asked.len(),
        good: Vec::new(),
        unasked: Vec::new(),
        interim: Vec::new(),
        refused: false,
    };
    for (index, request) in asked.iter().enumerate() {
        let parameters = &request.parameters;
        let after_refusal = index > 0
            && asked[index - 1]
                .answer
                .is_some_and(|answer| refused(&answer));
        let frames_right =
            parameters.ftms_per_burst == 3 || (parameters.ftms_per_burst == 2 && after_refusal);
        let shape_right = frames_right && parameters.bursts_exponent == 0 && parameters.asap;
        let shape = burst_shape(parameters);
        if !shape_right || (shape != sizes.recommended && shape != sizes.own) {
            sizes.interim.push(request);
        } else if shape == sizes.recommended || own_log <= RECOMMENDED_LOG || sizes.refused {
            sizes.good.push(request);
        } else {
            sizes.unasked.push(request);
        }
        if shape == sizes.recommended
            && request
                .answer
                .is_some_and(|answer| answer.status == STATUS_INCAPABLE)
        {
            sizes.refused = true;
        }
    }
    sizes
}

fn requests_seen(requests: &[&Asked<'_>]) -> Vec<Evidence> {
    let mut evidence = Vec::new();
    for request in requests {
        push_evidence(
            &mut evidence,
            seen(request.frame, describe(&request.parameters)),
        );
    }
    evidence
}

/// The initial FTM Requests of the station under test, if it sent any.
fn station_bursts<'a>(air: &'a Air<'a>) -> Result<Vec<Asked<'a>>, Outcome> {
    let (Some(station), Some(bssid)) = (air.station, air.bssid) else {
        return Err(unknown_dut());
    };
    let asked = initial_requests(air, station, bssid);
    if asked.is_empty() {
        return Err(Outcome::inconclusive(
            format!("the station sent no initial FTM Request to {bssid}"),
            Vec::new(),
        ));
    }
    Ok(asked)
}

/// WL-04.2: the station's initial FTM Requests ask for one burst of three
/// frames (two on a retry) as soon as possible, sized for log -5 or for
/// its own interval.
pub fn burst_parameters(air: &Air) -> Outcome {
    let asked = match station_bursts(air) {
        Ok(asked) => asked,
        Err(outcome) => return outcome,
    };
    let sizes = burst_sizes(&asked, air.pics.wireless.log_sync_interval.unwrap_or(-3));
    let requests_named = plural(sizes.asked, "initial FTM Request", "initial FTM Requests");
    if !sizes.interim.is_empty() {
        return Outcome::inconclusive(
            format!(
                "{} of {requests_named} ask for other burst parameters: interim parameters \
                 conform only with asCapable FALSE and the grant reported, which WL-04.1 reads \
                 over ATDECC",
                sizes.interim.len()
            ),
            requests_seen(&sizes.interim),
        );
    }
    let mut conforming = sizes.good;
    conforming.extend(sizes.unasked);
    Outcome::pass(
        format!(
            "all {requests_named} ask for one burst of 3 frames (2 on a retry) as soon as \
             possible, sized for log -5 ({}, {}) or for log {} ({}, {})",
            sizes.recommended.0, sizes.recommended.1, sizes.own_log, sizes.own.0, sizes.own.1
        ),
        requests_seen(&conforming),
    )
}

/// WL-56.1: the station asks for the log -5 sizing, and for its own only
/// once the access point refused that.
pub fn log_minus_5_bursts(air: &Air) -> Outcome {
    let asked = match station_bursts(air) {
        Ok(asked) => asked,
        Err(outcome) => return outcome,
    };
    let sizes = burst_sizes(&asked, air.pics.wireless.log_sync_interval.unwrap_or(-3));
    let requests_named = plural(sizes.asked, "initial FTM Request", "initial FTM Requests");
    if !sizes.unasked.is_empty() {
        return warn(
            format!(
                "{} of {requests_named} ask for the Burst Duration and Min Delta FTM of the \
                 station's own log {} ({}, {}) though the access point never refused those of \
                 log -5 ({}, {}), which the profile recommends",
                sizes.unasked.len(),
                sizes.own_log,
                sizes.own.0,
                sizes.own.1,
                sizes.recommended.0,
                sizes.recommended.1
            ),
            requests_seen(&sizes.unasked),
        );
    }
    if sizes.good.is_empty() {
        return Outcome::inconclusive(
            format!("{requests_named} ask for interim burst parameters only"),
            requests_seen(&sizes.interim),
        );
    }
    Outcome::pass(
        format!(
            "{} of {requests_named} ask for the sizing of log -5 ({}, {}){}",
            sizes.good.len(),
            sizes.recommended.0,
            sizes.recommended.1,
            if sizes.refused {
                format!(", or for log {} once that was refused", sizes.own_log)
            } else {
                String::new()
            }
        ),
        requests_seen(&sizes.good),
    )
}

/// The distance from `phase` to the nearest multiple of `interval`.
fn phase_distance(phase: Nanos, interval: Nanos) -> Nanos {
    let into = phase.rem_euclid(interval);
    into.min(interval - into)
}

/// WL-05.1: after a refused or failed session, the station waits out any
/// wait time and resumes its schedule at a new phase.
pub fn rephasing(air: &Air) -> Outcome {
    let (Some(station), Some(bssid)) = (air.station, air.bssid) else {
        return unknown_dut();
    };
    let log = air.pics.wireless.log_sync_interval.unwrap_or(-3);
    let interval = ((SECOND as f64 * 2f64.powi(i32::from(log))) as Nanos).max(1);
    let asked = initial_requests(air, station, bssid);
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut early = Vec::new();
    let mut same_phase = 0;
    let mut new_phase = 0;
    for (index, request) in asked.iter().enumerate() {
        let Some(answer) = request.answer else {
            continue;
        };
        if answer.status != STATUS_INCAPABLE && answer.status != STATUS_FAILED {
            continue;
        }
        let wait = if answer.status == STATUS_FAILED {
            Nanos::from(answer.value) * SECOND
        } else {
            0
        };
        let mut later = asked[index + 1..].iter();
        let Some(mut resumed) = later.next() else {
            continue;
        };
        if answer.status == STATUS_INCAPABLE
            && resumed.frame.time - request.frame.time <= IMMEDIATE_RETRY
        {
            // The retry with other parameters that Incapable allows; the
            // schedule resumes with the request after it.
            match later.next() {
                Some(next) => resumed = next,
                None => continue,
            }
        }
        let after = resumed.frame.time - request.frame.time;
        if after < wait {
            early.push((request, resumed, wait));
            continue;
        }
        let distance = phase_distance(after, interval);
        if distance < SAME_PHASE {
            same_phase += 1;
        } else {
            new_phase += 1;
        }
        push_evidence(
            &mut evidence,
            seen(
                resumed.frame,
                format!(
                    "resumes {:.1} ms after the refused request in frame {} (status {}, wait {} \
                     s), {:.2} ms from its phase",
                    milliseconds(after),
                    request.frame.number,
                    answer.status,
                    wait / SECOND,
                    milliseconds(distance)
                ),
            ),
        );
    }
    if let Some((request, resumed, wait)) = early.first() {
        return warn(
            format!(
                "the station asked again {:.0} ms after the access point set a wait of {} s",
                milliseconds(resumed.frame.time - request.frame.time),
                wait / SECOND
            ),
            vec![
                seen(request.frame, "the refused request"),
                seen(resumed.frame, "asked again within the wait"),
            ],
        );
    }
    let judged = same_phase + new_phase;
    if judged == 0 {
        return Outcome::inconclusive(
            "the access point refused or failed no FTM session of the station that it resumed \
             after: crowd the responder with several ranging stations",
            evidence,
        );
    }
    if same_phase >= 2 {
        return warn(
            format!(
                "after {same_phase} of {judged} refused or failed sessions the station resumed \
                 its schedule within 1 ms of its old phase, rather than at a random new one"
            ),
            evidence,
        );
    }
    if new_phase == 0 {
        return Outcome::inconclusive(
            "after the one refused or failed session the station resumed at its old phase, \
             which may be chance",
            evidence,
        );
    }
    let chance_note = if same_phase == 1 {
        " (once at the old one, within chance)"
    } else {
        ""
    };
    Outcome::pass(
        format!(
            "after {} the station resumed its schedule at a new phase{chance_note}",
            plural(
                judged,
                "refused or failed session",
                "refused or failed sessions"
            )
        ),
        evidence,
    )
}

/// The element's refreshes in some frames, each new value once, frames
/// without the element skipped.
fn element_refreshes<'a>(frames: &[&'a AirFrame]) -> Vec<Refresh<'a>> {
    let mut refreshes: Vec<Refresh> = Vec::new();
    for frame in frames.iter().copied() {
        let Some(time) = frame.beacon().and_then(|beacon| {
            beacon
                .elements
                .iter()
                .filter_map(beacon_time)
                .find_map(|form| match form {
                    ElementForm::Current(time) => Some(time),
                    _ => None,
                })
        }) else {
            continue;
        };
        match refreshes.last_mut() {
            Some(refresh) if refresh.time == time => refresh.last = frame,
            _ => refreshes.push(Refresh {
                first: frame,
                last: frame,
                time,
            }),
        }
    }
    refreshes
}

/// How long a capture must run on each side of a station's message
/// interval request to compare rates.
const AROUND_REQUEST: Nanos = 5 * SECOND;
/// A rate that falls below this share of what it was has slowed.
const KEPT_SHARE: f64 = 0.5;
/// The fewest events before a request that give a rate to compare.
const FEWEST_BEFORE: usize = 3;

/// How often events came in `[from, to)`, per second.
fn rate(times: &[Nanos], from: Nanos, to: Nanos) -> (usize, f64) {
    let count = times
        .iter()
        .filter(|time| **time >= from && **time < to)
        .count();
    let seconds = (to - from) as f64 / SECOND as f64;
    (count, count as f64 / seconds.max(f64::MIN_POSITIVE))
}

/// WL-35.1: after a station asks for another message interval, the
/// access point keeps refreshing the beacon element and keeps sending
/// Announce and Signaling to its other stations as before.
pub fn interval_request_kept(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let asked = air.msdus.iter().find_map(|item| {
        if item.downlink || item.msdu.ethertype != ETHERTYPE_GPTP {
            return None;
        }
        let message = Message::decode(&item.msdu.payload).ok()?;
        let request = message.tlvs().find_map(|tlv| match tlv {
            Tlv::IntervalRequest(request) => Some(request),
            _ => None,
        })?;
        Some((item.frame, item.frame.transmitter()?, request))
    });
    let Some((frame, requester, request)) = asked else {
        return Outcome::inconclusive(
            "no station sent a Signaling message with a message interval request: have one ask \
             the access point for another Sync or Announce interval while capturing",
            Vec::new(),
        );
    };
    let at = frame.time;
    let (start, end) = match (air.frames().first(), air.frames().last()) {
        (Some(first), Some(last)) => (first.time, last.time),
        _ => return unknown_dut(),
    };
    if at - start < AROUND_REQUEST || end - at < AROUND_REQUEST {
        return Outcome::inconclusive(
            format!(
                "the capture runs {:.1} s before the request and {:.1} s after: capture at least \
                 {} s on each side",
                (at - start) as f64 / SECOND as f64,
                (end - at) as f64 / SECOND as f64,
                AROUND_REQUEST / SECOND
            ),
            vec![seen(frame, format!("{requester} asks for other intervals"))],
        );
    }
    let mut evidence = vec![seen(
        frame,
        format!(
            "{requester} asks for log intervals Sync {}, Announce {}",
            request.time_sync, request.announce
        ),
    )];
    let refreshes: Vec<Nanos> = element_refreshes(&beacons(air, bssid))
        .iter()
        .map(|refresh| refresh.first.time)
        .collect();
    let (refreshes_before, refresh_rate) = rate(&refreshes, start, at);
    let (_, refresh_rate_after) = rate(&refreshes, at, end);
    let mut judged = Vec::new();
    if refreshes_before >= FEWEST_BEFORE {
        if refresh_rate_after < KEPT_SHARE * refresh_rate {
            return Outcome::fail(
                format!(
                    "after {requester} asked for other message intervals, the beacon element \
                     refreshes {refresh_rate_after:.1} times a second, down from \
                     {refresh_rate:.1}: a station's request applies only to what the access \
                     point sends that station"
                ),
                evidence,
            );
        }
        judged.push(format!(
            "the beacon element kept refreshing {refresh_rate_after:.1} times a second"
        ));
    }
    let mut sent_to: BTreeMap<MacAddress, Vec<Nanos>> = BTreeMap::new();
    for item in air.msdus.iter().filter(|item| item.downlink) {
        let receiver = item.frame.receiver();
        if receiver == requester || is_group(receiver) || item.msdu.ethertype != ETHERTYPE_GPTP {
            continue;
        }
        let Ok(message) = Message::decode(&item.msdu.payload) else {
            continue;
        };
        if matches!(message.body, Body::Announce(_) | Body::Signaling { .. }) {
            sent_to.entry(receiver).or_default().push(item.frame.time);
        }
    }
    let mut kept = 0;
    for (station, times) in &sent_to {
        let (before, rate_before) = rate(times, start, at);
        if before < FEWEST_BEFORE {
            continue;
        }
        let (_, rate_after) = rate(times, at, end);
        if rate_after < KEPT_SHARE * rate_before {
            if let Some(last) = times.iter().filter(|time| **time < at).max() {
                push_evidence(
                    &mut evidence,
                    Evidence {
                        time: *last,
                        note: format!(
                            "the last Announce or Signaling to {station} before the request"
                        ),
                    },
                );
            }
            return Outcome::fail(
                format!(
                    "after {requester} asked for other message intervals, {station} gets Announce \
                     and Signaling {rate_after:.2} times a second, down from {rate_before:.2}: a \
                     station's request applies only to what the access point sends that station"
                ),
                evidence,
            );
        }
        kept += 1;
    }
    if kept > 0 {
        judged.push(format!(
            "{} kept their Announce and Signaling",
            plural(kept, "other station", "other stations")
        ));
    }
    if judged.is_empty() {
        return Outcome::inconclusive(
            "neither the beacon element nor another station's Announce and Signaling was seen \
             often enough before the request to compare",
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "after {requester} asked for other message intervals, {}",
            judged.join(", and ")
        ),
        evidence,
    )
}

/// The fewest associations whose first FTM session shows whether the
/// station picks its phase at random.
const FEWEST_ASSOCIATIONS: usize = 3;
/// First sessions within this of one phase start at the same point.
const PHASE_CLUSTER: Nanos = 5 * MILLISECOND;

/// WL-36.1: after each association, the station starts its first FTM
/// session at a random point of the sync interval, not at the same one.
/// The point is read on the capture's clock, which keeps the phase of
/// the grandmaster's intervals over a capture.
pub fn first_session_phase(air: &Air) -> Outcome {
    let (Some(station), Some(bssid)) = (air.station, air.bssid) else {
        return unknown_dut();
    };
    let log = air.pics.wireless.log_sync_interval.unwrap_or(-3);
    let interval = ((SECOND as f64 * 2f64.powi(i32::from(log))) as Nanos).max(1);
    let associations: Vec<&AirFrame> = air
        .frames()
        .iter()
        .filter(|frame| {
            (frame.is_management(subtype::ASSOCIATION_RESPONSE)
                || frame.is_management(subtype::REASSOCIATION_RESPONSE))
                && frame.transmitter() == Some(bssid)
                && frame.receiver() == station
        })
        .collect();
    let asked = initial_requests(air, station, bssid);
    let mut firsts: Vec<(&AirFrame, &AirFrame)> = Vec::new();
    for (index, association) in associations.iter().enumerate() {
        let until = associations
            .get(index + 1)
            .map_or(Nanos::MAX, |next| next.time);
        if let Some(first) = asked
            .iter()
            .find(|request| request.frame.time > association.time && request.frame.time < until)
        {
            firsts.push((association, first.frame));
        }
    }
    if firsts.len() < FEWEST_ASSOCIATIONS {
        return Outcome::inconclusive(
            format!(
                "the capture holds {} followed by an FTM session: have the station re-associate \
                 at least {FEWEST_ASSOCIATIONS} times while capturing",
                plural(
                    firsts.len(),
                    "association of the station",
                    "associations of the station"
                )
            ),
            Vec::new(),
        );
    }
    let mut evidence = Vec::new();
    let phases: Vec<Nanos> = firsts
        .iter()
        .map(|(association, request)| {
            let phase = request.time.rem_euclid(interval);
            push_evidence(
                &mut evidence,
                seen(
                    request,
                    format!(
                        "the first FTM Request {:.1} ms after the association in frame {}, at \
                         {:.1} ms of the sync interval",
                        milliseconds(request.time - association.time),
                        association.number,
                        milliseconds(phase)
                    ),
                ),
            );
            phase
        })
        .collect();
    let base = phases[0];
    let widest = phases
        .iter()
        .map(|phase| phase_distance(phase - base, interval))
        .max()
        .unwrap_or(0);
    if widest <= PHASE_CLUSTER {
        return warn(
            format!(
                "after each of {} associations the station started its first FTM session at the \
                 same point of the {:.0} ms sync interval, within {:.1} ms, rather than at a \
                 random one",
                firsts.len(),
                milliseconds(interval),
                milliseconds(widest)
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "after {} associations the station's first FTM sessions started up to {:.1} ms apart \
             in the {:.0} ms sync interval",
            firsts.len(),
            milliseconds(widest),
            milliseconds(interval)
        ),
        evidence,
    )
}

/// The sync interval whose §12.6 burst parameters an FTM Request asks for,
/// if it asks for those of an interval: log -5 first, as the profile
/// recommends that sizing.
fn interval_asked(parameters: &FtmParameters) -> Option<i8> {
    let shape = burst_shape(parameters);
    std::iter::once(RECOMMENDED_LOG)
        .chain(-7..=0)
        .find(|log| burst_shape(&FtmParameters::for_sync(*log, 3)) == shape)
}

/// WL-37.1: the access point grants both the burst parameters of IEEE
/// 802.1AS-2020 §12.6 for a station's own interval and those for log -5.
pub fn both_grants(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let stations: BTreeSet<MacAddress> = requests(air)
        .iter()
        .filter(|request| request.to == bssid && request.request.trigger == 1)
        .map(|request| request.from)
        .collect();
    let mut evidence = Vec::new();
    let mut granted_recommended = 0;
    let mut granted_own = 0;
    for station in &stations {
        for request in initial_requests(air, *station, bssid) {
            let Some(answer) = request.answer else {
                continue;
            };
            let Some(log) = interval_asked(&request.parameters) else {
                continue;
            };
            let kind = if log == RECOMMENDED_LOG {
                "those for log -5".to_owned()
            } else {
                format!("§12.6's for log {log}")
            };
            if answer.status == STATUS_INCAPABLE {
                return Outcome::fail(
                    format!(
                        "the access point refuses {station}'s request for {kind} with Incapable: \
                         it grants both §12.6's burst parameters and those for log -5"
                    ),
                    vec![
                        seen(request.frame, describe(&request.parameters)),
                        seen(request.frame, format!("answered {}", describe(&answer))),
                    ],
                );
            }
            if answer.status != STATUS_SUCCESSFUL {
                continue;
            }
            if log == RECOMMENDED_LOG {
                granted_recommended += 1;
            } else {
                granted_own += 1;
            }
            push_evidence(
                &mut evidence,
                seen(request.frame, format!("{station} asks for {kind}, granted")),
            );
        }
    }
    if granted_recommended == 0 || granted_own == 0 {
        let missing = if granted_recommended == 0 {
            "those for log -5"
        } else {
            "§12.6's for a station's own interval"
        };
        return Outcome::inconclusive(
            format!(
                "no station's request for {missing} was answered: have stations ask for both \
                 while capturing"
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!(
            "granted {} for log -5 and {} for a station's own interval",
            plural(granted_recommended, "request", "requests"),
            granted_own
        ),
        evidence,
    )
}

/// A spread of the element's offset below this shows no gap to tell the
/// sampling order by.
const MEANINGFUL_GAP: f64 = MILLISECOND as f64;

/// WL-38.1: the access point samples the gPTP time before the TSF, so
/// that a gap between the two only lowers the element's offset: the
/// offsets spread below their median, not above it.
pub fn sampling_order(air: &Air) -> Outcome {
    let Some(bssid) = air.bssid else {
        return unknown_dut();
    };
    let frames = beacons(air, bssid);
    if frames.is_empty() {
        return no_beacons(bssid);
    }
    let refreshes = element_refreshes(&frames);
    let segments = segments(&refreshes);
    let Some(longest) = segments
        .iter()
        .max_by_key(|segment| segment.members.len())
        .filter(|segment| segment.members.len() >= FEWEST_REFRESHES)
    else {
        return Outcome::inconclusive(
            format!(
                "only {} of the element in one time base: capture at least 60 s of beacons",
                plural(refreshes.len(), "refresh", "refreshes")
            ),
            Vec::new(),
        );
    };
    let base = &refreshes[longest.members[0]].time;
    let points: Vec<(f64, f64)> = longest
        .members
        .iter()
        .map(|index| {
            let time = &refreshes[*index].time;
            (
                (i128::from(time.tsf) - i128::from(base.tsf)) as f64 * 1_000.0,
                (time.offset() - base.offset()) as f64,
            )
        })
        .collect();
    let Some(mut residuals) = residuals(&points) else {
        return Outcome::inconclusive("the element's TSF does not advance", Vec::new());
    };
    residuals.sort_by(f64::total_cmp);
    let median = residuals[residuals.len() / 2];
    let above = residuals[residuals.len() - 1] - median;
    let below = median - residuals[0];
    let first = &refreshes[longest.members[0]];
    let evidence = vec![seen(first.first, offset_note(&first.time))];
    let spread = format!(
        "{:.2} ms below its median and {:.2} ms above",
        below / MILLISECOND as f64,
        above / MILLISECOND as f64
    );
    if above.max(below) < MEANINGFUL_GAP {
        return Outcome::pass(
            format!(
                "the element's offset spreads {spread} over {}: no gap between the two samples \
                 shows",
                plural(longest.members.len(), "refresh", "refreshes")
            ),
            evidence,
        );
    }
    if above > 2.0 * below {
        return warn(
            format!(
                "the element's offset spreads {spread}: one-sided above, as when the TSF is \
                 sampled before the gPTP time; sampling the gPTP time first keeps any gap below"
            ),
            evidence,
        );
    }
    Outcome::pass(
        format!("the element's offset spreads {spread}, as sampling the gPTP time first gives"),
        evidence,
    )
}

#[cfg(test)]
mod tests {
    use gptp::dot11::FOLLOW_UP_LENGTH;
    use gptp::message::{
        ClockIdentity, Flags, FollowUpInformation, GptpCapable, Header, IntervalRequest,
        PortIdentity, Timestamp,
    };

    use super::*;
    use crate::verdict::Verdict;
    use crate::wireless_air::testing::*;
    use crate::wireless_capture::build::{self, Data, Direction};

    fn header(control: u8) -> Header {
        Header {
            major_sdo_id: 1,
            minor_version: 0,
            version: 2,
            domain: 0,
            minor_sdo_id: 0,
            flags: Flags(Flags::PTP_TIMESCALE),
            correction: 0,
            type_specific: 0,
            source: PortIdentity {
                clock: ClockIdentity(0x8c1f_64ff_fe36_c100),
                port: 6,
            },
            sequence_id: 1,
            control,
            log_interval: -3,
        }
    }

    /// A Follow_Up for the grandmaster time `time`, as the elements carry
    /// it.
    fn follow_up(time: Nanos, time_base: u16) -> [u8; FOLLOW_UP_LENGTH] {
        let information = FollowUpInformation {
            gm_time_base_indicator: time_base,
            ..FollowUpInformation::default()
        };
        let mut tlvs = [0u8; 32];
        Tlv::FollowUpInformation(information)
            .encode(&mut tlvs)
            .unwrap();
        let message = Message {
            header: header(2),
            body: Body::FollowUp {
                precise_origin: Timestamp::from_nanos(time).unwrap(),
            },
            tlvs: &tlvs,
        };
        let mut octets = [0u8; FOLLOW_UP_LENGTH];
        message.encode(&mut octets).unwrap();
        octets
    }

    fn element(time: Nanos, tsf: u64, time_base: u16) -> Vec<u8> {
        let mut octets = vec![ELEMENT_VENDOR_SPECIFIC, 0];
        octets.extend_from_slice(&BEACON_ELEMENT_IDENTIFIER);
        octets.extend_from_slice(&follow_up(time, time_base));
        octets.extend_from_slice(&tsf.to_le_bytes());
        octets[1] = (octets.len() - 2) as u8;
        octets
    }

    /// Extended Capabilities with FTM Responder, HT at 40 MHz, and VHT at
    /// 80 MHz when asked.
    fn capabilities(width_80: bool) -> Vec<u8> {
        let mut octets = vec![
            ELEMENT_EXTENDED_CAPABILITIES,
            9,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0x40,
        ];
        octets.extend_from_slice(&[ELEMENT_HT_OPERATION, 22, 36, 0x05]);
        octets.extend_from_slice(&[0; 20]);
        let kind = u8::from(width_80);
        octets.extend_from_slice(&[ELEMENT_VHT_OPERATION, 5, kind, 42, 0, 0, 0]);
        octets
    }

    /// Mode B beacons for `seconds`, every 102.4 ms, the element refreshed
    /// every 125 ms; `offset` gives each refresh's extra offset in ns and
    /// its time base.
    fn mode_b(seconds: i128, offset: impl Fn(usize) -> (Nanos, u16)) -> Builder {
        let mut capture = Builder::default();
        let tsf_start: u64 = 5_000_000_000;
        let beacon_interval = 102_400_000;
        let mut at = 0;
        let mut sequence = 0;
        while at < seconds * SECOND {
            let refresh = (at / (125 * MILLISECOND)) as usize;
            let sampled_at = refresh as i128 * 125 * MILLISECOND;
            let tsf = tsf_start + (sampled_at / 1_000) as u64;
            let (extra, time_base) = offset(refresh);
            let grandmaster = 1_700_000_000 * SECOND + sampled_at + extra;
            let mut elements = capabilities(true);
            elements.extend_from_slice(&element(grandmaster, tsf, time_base));
            let beacon_tsf = tsf_start + (at / 1_000) as u64;
            capture.add(at, build::beacon(BSSID, beacon_tsf, sequence, &elements));
            at += beacon_interval;
            sequence += 1;
        }
        capture
    }

    #[test]
    fn decodes_the_element() {
        let octets = element(1_000_000_123, 77, 3);
        let element = Element {
            id: octets[0],
            body: &octets[2..],
        };
        let Some(ElementForm::Current(time)) = beacon_time(&element) else {
            panic!("not decoded");
        };
        assert_eq!(time.grandmaster_time, 1_000_000_123);
        assert_eq!(time.tsf, 77);
        assert_eq!(time.time_base_indicator, 3);
        assert_eq!(time.bracket, None);
        let short = Element {
            id: ELEMENT_VENDOR_SPECIFIC,
            body: &octets[2..60],
        };
        assert!(matches!(
            beacon_time(&short),
            Some(ElementForm::Malformed(_))
        ));
        let earlier = Element {
            id: ELEMENT_VENDOR_SPECIFIC,
            body: &[0x8c, 0x1f, 0x64, 0x01, 0, 0],
        };
        assert_eq!(beacon_time(&earlier), Some(ElementForm::Earlier(1)));
    }

    #[test]
    fn a_good_beacon_element_passes() {
        let pics = access_point(WirelessMode::ModeB);
        // A one-sided capture gap of up to 30 ms.
        let capture = mode_b(10, |refresh| {
            (-((refresh as i128 * 7) % 30) * MILLISECOND, 0)
        });
        let (verdict, summary) = capture.verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
    }

    #[test]
    fn a_step_needs_a_new_time_base() {
        let pics = access_point(WirelessMode::ModeB);
        let stepped = |time_base_changes: bool| {
            move |refresh: usize| {
                if refresh >= 40 {
                    (5 * SECOND, u16::from(time_base_changes))
                } else {
                    (0, 0)
                }
            }
        };
        let (verdict, summary) = mode_b(10, stepped(true)).verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, summary) = mode_b(10, stepped(false)).verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("not kept current"), "{summary}");
    }

    #[test]
    fn times_sampled_apart_fail() {
        let pics = access_point(WirelessMode::ModeB);
        let capture = mode_b(10, |refresh| {
            if refresh == 30 {
                (400 * MILLISECOND, 0)
            } else {
                (0, 0)
            }
        });
        let (verdict, summary) = capture.verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("not sampled together"), "{summary}");
    }

    #[test]
    fn a_stalled_element_fails() {
        let pics = access_point(WirelessMode::ModeB);
        let mut capture = Builder::default();
        for index in 0..30i128 {
            let mut elements = capabilities(true);
            // Refreshed for the first second, then stuck.
            let refresh = index.min(8);
            elements.extend_from_slice(&element(
                SECOND * 1_000 + refresh * 125 * MILLISECOND,
                1_000 + (refresh * 125_000) as u64,
                0,
            ));
            capture.add(
                index * 102 * MILLISECOND,
                build::beacon(BSSID, 0, 1, &elements),
            );
        }
        let (verdict, summary) = capture.verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("not refreshed"), "{summary}");
    }

    #[test]
    fn missing_and_earlier_elements_fail() {
        let pics = access_point(WirelessMode::ModeB);
        let mut capture = mode_b(3, |_| (0, 0));
        capture.add(4 * SECOND, build::beacon(BSSID, 0, 9, &capabilities(true)));
        let (verdict, summary) = capture.verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("lack"), "{summary}");
        let mut earlier = Builder::default();
        let mut elements = capabilities(true);
        elements.extend_from_slice(&[ELEMENT_VENDOR_SPECIFIC, 6, 0x8c, 0x1f, 0x64, 0x00, 1, 2]);
        earlier.add(0, build::beacon(BSSID, 0, 1, &elements));
        let (verdict, summary) = earlier.verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("earlier draft"), "{summary}");
    }

    #[test]
    fn mode_b_checks_do_not_apply_to_mode_a() {
        let pics = access_point(WirelessMode::ModeAFtm);
        let (verdict, _) = mode_b(2, |_| (0, 0)).verdict(&pics, "WL-06.1");
        assert_eq!(verdict, Verdict::NotApplicable);
    }

    fn ftm_request(parameters: FtmParameters) -> Vec<u8> {
        build::action(
            BSSID,
            STATION,
            BSSID,
            1,
            &FtmRequest {
                trigger: 1,
                parameters: Some(parameters),
            }
            .encode(),
        )
    }

    /// An FTM frame from the access point to the station.
    struct FtmFields {
        token: u8,
        follow_up_token: u8,
        tod: u64,
        toa: u64,
        parameters: Option<FtmParameters>,
        grandmaster: Option<Nanos>,
    }

    fn ftm(fields: &FtmFields) -> Vec<u8> {
        build::action(
            STATION,
            BSSID,
            BSSID,
            2,
            &FineTimingMeasurement {
                dialog_token: fields.token,
                follow_up_dialog_token: fields.follow_up_token,
                tod: fields.tod,
                toa: fields.toa,
                tod_error: 0,
                toa_error: 0,
                parameters: fields.parameters,
                follow_up: fields.grandmaster.map(|time| follow_up(time, 0)),
            }
            .encode(),
        )
    }

    fn granted(status: u8, value: u8) -> FtmParameters {
        FtmParameters {
            status,
            value,
            ..FtmParameters::for_sync(-5, 3)
        }
    }

    const COUNTER_MASK: i128 = (1 << 48) - 1;

    /// Mode A sessions at log -3 for `seconds`: each a request, then three
    /// FTM frames 2.5 ms apart. `mapping` gives the grandmaster time for a
    /// t1 in ps, and `turnaround` t4 - t1 in ps.
    fn mode_a(
        seconds: i128,
        mapping: impl Fn(i128) -> Nanos,
        turnaround: u64,
        with_element: bool,
    ) -> Builder {
        let mut capture = Builder::default();
        capture.add(0, build::beacon(BSSID, 0, 1, &capabilities(true)));
        // The FTM counter starts 3 s before it wraps.
        let counter_start: i128 = (1 << 48) - 3_000_000_000_000;
        let mut token: u8 = 1;
        for session in 0..seconds * 8 {
            let start = session * 125 * MILLISECOND + 7 * MILLISECOND;
            capture.add(start, ftm_request(FtmParameters::for_sync(-5, 3)));
            let mut previous_token = 0;
            let mut previous_t1: i128 = 0;
            for frame in 0..3i128 {
                let at = start + MILLISECOND + frame * 2_500_000;
                let (tod, toa, grandmaster) = if previous_token == 0 {
                    (0, 0, None)
                } else {
                    let t1 = (previous_t1 & COUNTER_MASK) as u64;
                    (
                        t1,
                        (t1 + turnaround) & COUNTER_MASK as u64,
                        with_element.then(|| mapping(previous_t1)),
                    )
                };
                capture.add(
                    at,
                    ftm(&FtmFields {
                        token: if frame == 2 { 0 } else { token },
                        follow_up_token: previous_token,
                        tod,
                        toa,
                        parameters: (frame == 0).then(|| granted(STATUS_SUCCESSFUL, 0)),
                        grandmaster,
                    }),
                );
                previous_token = token;
                previous_t1 = counter_start + at * 1_000;
                token = token.wrapping_add(1).max(1);
            }
        }
        capture
    }

    fn hardware(t1: i128) -> Nanos {
        // gPTP runs 20 ppm fast of the counter.
        1_700_000_000 * SECOND + t1 / 1_000 + t1 / 50_000_000
    }

    #[test]
    fn a_good_mode_a_access_point_passes() {
        let pics = access_point(WirelessMode::ModeAFtm);
        let capture = mode_a(5, hardware, 120_000_000, true);
        let checks = capture.analyze(&pics);
        for id in ["WL-03.1", "WL-10.1"] {
            let check = checks.iter().find(|check| check.id == id).unwrap();
            assert_eq!(
                check.outcome.verdict,
                Verdict::Pass,
                "{id}: {}",
                check.outcome.summary
            );
        }
    }

    #[test]
    fn a_mapping_made_in_software_fails() {
        let pics = access_point(WirelessMode::ModeAFtm);
        // A mapping by message round trip, wandering by milliseconds.
        let software = |t1: i128| hardware(t1) + (t1 / 1_000_000_000 % 7) * 900_000;
        let (verdict, summary) = mode_a(5, software, 120_000_000, true).verdict(&pics, "WL-03.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("not mapped"), "{summary}");
    }

    #[test]
    fn frames_without_the_element_or_with_a_late_t4_fail() {
        let pics = access_point(WirelessMode::ModeAFtm);
        let (verdict, summary) = mode_a(2, hardware, 120_000_000, false).verdict(&pics, "WL-03.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("no IEEE 802.1AS-2020"), "{summary}");
        let (verdict, summary) = mode_a(2, hardware, 2_000_000_000, true).verdict(&pics, "WL-03.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("t4 - t1"), "{summary}");
    }

    #[test]
    fn the_responder_bit_and_the_width_are_needed() {
        let pics = access_point(WirelessMode::ModeAFtm);
        let mut capture = mode_a(1, hardware, 120_000_000, true);
        capture.add(2 * SECOND, build::beacon(BSSID, 0, 2, &capabilities(false)));
        let (verdict, summary) = capture.verdict(&pics, "WL-10.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("channel width"), "{summary}");
        let mut no_bit = Builder::default();
        no_bit.add(
            0,
            build::beacon(BSSID, 0, 1, &[ELEMENT_EXTENDED_CAPABILITIES, 1, 0]),
        );
        let (verdict, _) = no_bit.verdict(&pics, "WL-10.1");
        assert_eq!(verdict, Verdict::Fail);
        let mut unanswered = Builder::default();
        unanswered.add(0, build::beacon(BSSID, 0, 1, &capabilities(true)));
        unanswered.add(MILLISECOND, ftm_request(FtmParameters::for_sync(-5, 3)));
        let (verdict, summary) = unanswered.verdict(&pics, "WL-10.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("answers none"), "{summary}");
    }

    /// A station's initial requests, each answered 1 ms later.
    fn station_requests(asked: &[(Nanos, FtmParameters, FtmParameters)]) -> Builder {
        let mut capture = Builder::default();
        for (at, parameters, answer) in asked {
            capture.add(*at, ftm_request(*parameters));
            capture.add(
                *at + MILLISECOND,
                ftm(&FtmFields {
                    token: 1,
                    follow_up_token: 0,
                    tod: 0,
                    toa: 0,
                    parameters: Some(*answer),
                    grandmaster: None,
                }),
            );
            // The station's own data, which shows its BSS.
            let uplink = Data {
                direction: Direction::Uplink,
                bssid: BSSID,
                station: STATION,
                other: WIRED,
                tid: 0,
                power_management: false,
                protected: false,
                sequence: 1,
            };
            capture.add(
                *at + 2 * MILLISECOND,
                build::data(&uplink, 0x0800, None, &[0x45]),
            );
        }
        capture
    }

    #[test]
    fn burst_parameters_of_log_minus_5_pass() {
        let pics = station(WirelessMode::ModeAFtm);
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let recommended = FtmParameters::for_sync(-5, 3);
        let capture = station_requests(&[(0, recommended, ok), (ms(125), recommended, ok)]);
        let (verdict, summary) = capture.verdict(&pics, "WL-04.2");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
    }

    #[test]
    fn own_interval_parameters_before_a_refusal_warn() {
        let pics = station(WirelessMode::ModeAFtm);
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let incapable = granted(STATUS_INCAPABLE, 0);
        let recommended = FtmParameters::for_sync(-5, 3);
        let own = FtmParameters::for_sync(-3, 3);
        let after_refusal = station_requests(&[
            (0, recommended, incapable),
            (ms(5), own, ok),
            (ms(130), own, ok),
        ]);
        let (verdict, summary) = after_refusal.verdict(&pics, "WL-04.2");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, summary) = after_refusal.verdict(&pics, "WL-56.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let unasked = station_requests(&[(0, own, ok), (ms(125), own, ok)]);
        let (verdict, summary) = unasked.verdict(&pics, "WL-04.2");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, _) = unasked.verdict(&pics, "WL-56.1");
        assert_eq!(verdict, Verdict::Warn);
        let mut larger = FtmParameters::for_sync(-3, 8);
        larger.min_delta = 20;
        let interim = station_requests(&[(0, larger, ok)]);
        let (verdict, summary) = interim.verdict(&pics, "WL-04.2");
        assert_eq!(verdict, Verdict::Inconclusive);
        assert!(summary.contains("WL-04.1"), "{summary}");
    }

    #[test]
    fn refusals_need_a_new_phase() {
        let pics = station(WirelessMode::ModeAFtm);
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let busy = granted(STATUS_FAILED, 1);
        let recommended = FtmParameters::for_sync(-5, 3);
        let schedule = |offsets: &[Nanos]| {
            let mut asked = Vec::new();
            for (round, offset) in offsets.iter().enumerate() {
                let start = round as i128 * 3 * SECOND;
                asked.push((start, recommended, busy));
                asked.push((start + SECOND + offset, recommended, ok));
            }
            station_requests(&asked)
        };
        let (verdict, summary) = schedule(&[ms(37), ms(81)]).verdict(&pics, "WL-05.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let (verdict, _) = schedule(&[0, 0]).verdict(&pics, "WL-05.1");
        assert_eq!(verdict, Verdict::Warn);
        let early = station_requests(&[(0, recommended, busy), (ms(125), recommended, ok)]);
        let (verdict, summary) = early.verdict(&pics, "WL-05.1");
        assert_eq!(verdict, Verdict::Warn);
        assert!(summary.contains("wait"), "{summary}");
        let none = station_requests(&[(0, recommended, ok)]);
        let (verdict, _) = none.verdict(&pics, "WL-05.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    /// A gPTP Signaling message with one TLV.
    fn signaling_with(tlv: Tlv) -> Vec<u8> {
        let mut tlvs = [0u8; 16];
        let length = tlv.encode(&mut tlvs).unwrap();
        let message = Message {
            header: header(5),
            body: Body::Signaling {
                target: PortIdentity {
                    clock: ClockIdentity(u64::MAX),
                    port: u16::MAX,
                },
            },
            tlvs: &tlvs[..length],
        };
        let mut octets = vec![0; message.encoded_len()];
        message.encode(&mut octets).unwrap();
        octets
    }

    fn gptp_data(direction: Direction, station: MacAddress, payload: &[u8]) -> Vec<u8> {
        let fields = Data {
            direction,
            bssid: BSSID,
            station,
            other: if direction == Direction::Uplink {
                BSSID
            } else {
                WIRED
            },
            tid: 6,
            power_management: false,
            protected: false,
            sequence: 1,
        };
        build::data(&fields, ETHERTYPE_GPTP, None, payload)
    }

    /// Twelve seconds of Mode B beacons, the element refreshed every
    /// 125 ms and, with `slows`, only every second after 6 s; gPTP-capable
    /// Signaling to both stations every 500 ms, to the other one only
    /// until 6 s with `stops`; and the station's message interval request
    /// at 6 s.
    fn interval_request(slows: bool, stops: bool) -> Builder {
        let mut capture = mode_b(12, |_| (0, 0));
        if slows {
            capture = Builder::default();
            let tsf_start: u64 = 5_000_000_000;
            let mut at = 0;
            let mut sequence = 0;
            while at < 12 * SECOND {
                let period = if at < 6 * SECOND {
                    125 * MILLISECOND
                } else {
                    SECOND
                };
                let sampled_at = at / period * period;
                let tsf = tsf_start + (sampled_at / 1_000) as u64;
                let grandmaster = 1_700_000_000 * SECOND + sampled_at;
                let mut elements = capabilities(true);
                elements.extend_from_slice(&element(grandmaster, tsf, 0));
                let beacon_tsf = tsf_start + (at / 1_000) as u64;
                capture.add(at, build::beacon(BSSID, beacon_tsf, sequence, &elements));
                at += 102_400_000;
                sequence += 1;
            }
        }
        let capable = signaling_with(Tlv::GptpCapable(GptpCapable {
            tlv_type: 0x8000,
            log_interval: 3,
            flags: 0,
        }));
        let mut at = 0;
        while at < 12 * SECOND {
            capture.add(at, gptp_data(Direction::Downlink, STATION, &capable));
            if !stops || at < 6 * SECOND {
                capture.add(
                    at + ms(1),
                    gptp_data(Direction::Downlink, OTHER_STATION, &capable),
                );
            }
            at += ms(500);
        }
        let request = signaling_with(Tlv::IntervalRequest(IntervalRequest {
            tlv_type: 0x0002,
            link_delay: 127,
            time_sync: 127,
            announce: 127,
            flags: 0,
            reserved: [0; 2],
        }));
        capture.add(6 * SECOND, gptp_data(Direction::Uplink, STATION, &request));
        capture
    }

    #[test]
    fn a_station_request_changes_only_what_it_gets() {
        let pics = access_point(WirelessMode::ModeB);
        let (verdict, summary) = interval_request(false, false).verdict(&pics, "WL-35.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // element-follows-station-request
        let (verdict, summary) = interval_request(true, false).verdict(&pics, "WL-35.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("beacon element"), "{summary}");
        let (verdict, summary) = interval_request(false, true).verdict(&pics, "WL-35.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains(&OTHER_STATION.to_string()), "{summary}");
        let (verdict, _) = mode_b(12, |_| (0, 0)).verdict(&pics, "WL-35.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    /// Three associations, each followed by the station's first FTM
    /// Request at `phases[i]` into a 125 ms sync interval.
    fn associations(phases: [Nanos; 3]) -> Builder {
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let recommended = FtmParameters::for_sync(-5, 3);
        let mut asked = Vec::new();
        let mut joined = Vec::new();
        for (index, phase) in phases.iter().enumerate() {
            let associated = index as i128 * 10 * SECOND + index as i128 * ms(37);
            let interval = 125 * MILLISECOND;
            let first = ((associated + ms(20)) / interval + 1) * interval + phase;
            joined.push(associated);
            asked.push((first, recommended, ok));
            asked.push((first + interval, recommended, ok));
        }
        let mut capture = station_requests(&asked);
        for (index, at) in joined.iter().enumerate() {
            capture.add(
                *at,
                build::association_response(STATION, BSSID, index > 0, index as u16),
            );
        }
        capture
    }

    #[test]
    fn the_first_session_starts_at_a_random_phase() {
        let pics = station(WirelessMode::ModeAFtm);
        let (verdict, summary) = associations([ms(7), ms(50), ms(93)]).verdict(&pics, "WL-36.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // fixed-first-session-phase
        let (verdict, summary) = associations([ms(7), ms(7), ms(8)]).verdict(&pics, "WL-36.1");
        assert_eq!(verdict, Verdict::Warn);
        assert!(summary.contains("same point"), "{summary}");
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let none = station_requests(&[(0, FtmParameters::for_sync(-5, 3), ok)]);
        let (verdict, _) = none.verdict(&pics, "WL-36.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    #[test]
    fn the_access_point_grants_both_burst_sizings() {
        let mut pics = access_point(WirelessMode::ModeAFtm);
        pics.wireless.mac = BSSID.to_string();
        let ok = granted(STATUS_SUCCESSFUL, 0);
        let incapable = granted(STATUS_INCAPABLE, 0);
        let recommended = FtmParameters::for_sync(-5, 3);
        let own = FtmParameters::for_sync(-3, 3);
        let both = station_requests(&[(0, recommended, ok), (ms(125), own, ok)]);
        let (verdict, summary) = both.verdict(&pics, "WL-37.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // refuses-log-minus-5-burst
        let refused = station_requests(&[(0, recommended, incapable), (ms(5), own, ok)]);
        let (verdict, summary) = refused.verdict(&pics, "WL-37.1");
        assert_eq!(verdict, Verdict::Fail);
        assert!(summary.contains("log -5"), "{summary}");
        let one = station_requests(&[(0, recommended, ok)]);
        let (verdict, _) = one.verdict(&pics, "WL-37.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }

    /// Mostly a small gap between the two samples, now and then a long
    /// one, on the side `sign` gives: -1 below, as sampling the gPTP time
    /// first does.
    fn skewed(sign: i128) -> impl Fn(usize) -> (Nanos, u16) {
        move |refresh| {
            let index = refresh as i128;
            let gap = if refresh % 7 == 3 {
                (10 + index % 20) * MILLISECOND
            } else {
                (index % 3) * 100_000
            };
            (sign * gap, 0)
        }
    }

    #[test]
    fn the_gptp_time_is_sampled_first() {
        let pics = access_point(WirelessMode::ModeB);
        let (verdict, summary) = mode_b(10, skewed(-1)).verdict(&pics, "WL-38.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        // tsf-sampled-first
        let (verdict, summary) = mode_b(10, skewed(1)).verdict(&pics, "WL-38.1");
        assert_eq!(verdict, Verdict::Warn);
        assert!(summary.contains("above"), "{summary}");
        let (verdict, summary) = mode_b(10, |_| (0, 0)).verdict(&pics, "WL-38.1");
        assert_eq!(verdict, Verdict::Pass, "{summary}");
        let mut bare = Builder::default();
        bare.add(0, build::beacon(BSSID, 0, 1, &[]));
        let (verdict, _) = bare.verdict(&pics, "WL-38.1");
        assert_eq!(verdict, Verdict::Inconclusive);
    }
}
