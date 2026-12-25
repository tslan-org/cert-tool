//! Video streams as the Basic Video Profile has them: compressed video
//! (CVF, IEEE 1722-2016 Clause 8) in MJPEG, as RFC 2435 fragments it, and
//! in H.264, as RFC 6184 packs it in non-interleaved mode.
//!
//! The checks are pure functions over the AVTPDUs the tester captured,
//! with the time each arrived: how each frame was fragmented and marked,
//! its timestamps, the MJPEG headers and quantization tables, the H.264
//! packet types and parameter sets, the sequence parameter set's profile,
//! level, picture size and colour, how the AVTPDUs were paced across the
//! Class B intervals, and where each frame's presentation time falls.
//!
//! The builders at the end make the same frames, good or broken, for the
//! tester's own talker and for the simulated DUT.

use std::collections::BTreeSet;

use atdecc::stream_format::{Cvf, FormatKind, StreamFormat};
use avb_stream::cvf::{self, Codec};

use crate::h264::Hrd;
use crate::media_audio::{Problem, timestamp_difference};
use crate::video_extended::{HIGH, MAIN};
use crate::{MILLISECOND, Nanos};

/// The most octets an AVTPDU may have (IEEE 1722-2016, 4.4.4.10).
pub const MOST_AVTPDU: usize = 1500;

/// The CVF AVTP subtype.
pub const SUBTYPE: u8 = cvf::SUBTYPE;

/// Octets of the CVF header, through `packet_info`.
const HEADER: usize = 24;

/// A Class B interval, in nanoseconds.
pub const CLASS_B_INTERVAL: Nanos = 250_000;

/// The default max transit time of a Class B stream (IEEE 1722-2016,
/// Table 3).
pub const CLASS_B_TRANSIT: Nanos = 50 * MILLISECOND;

/// The fewest nanoseconds between frames at 30 frames per second.
pub const FASTEST_PERIOD: Nanos = 1_000_000_000 / 30;

/// H.264's timestamps tick at 90 kHz.
pub const H264_CLOCK: i64 = 90_000;

/// The picture sizes of the Basic Video Profile.
pub const SIZE_720P: (u16, u16) = (1280, 720);
pub const SIZE_1080P: (u16, u16) = (1920, 1080);

/// RFC 2435's types with restart markers have 64 added.
pub const RESTART_TYPES: u8 = 64;

/// NAL unit types (H.264, Table 7-1; RFC 6184, 5.2).
pub mod nal {
    pub const SLICE: u8 = 1;
    pub const PARTITION_A: u8 = 2;
    pub const IDR: u8 = 5;
    pub const SPS: u8 = 7;
    pub const PPS: u8 = 8;
    pub const FILLER: u8 = 12;
    pub const STAP_A: u8 = 24;
    pub const STAP_B: u8 = 25;
    pub const MTAP16: u8 = 26;
    pub const MTAP24: u8 = 27;
    pub const FU_A: u8 = 28;
    pub const FU_B: u8 = 29;
}

/// What an MJPEG stream format says: RFC 2435's type and the picture
/// size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MjpegFormat {
    pub kind: u8,
    pub width: u16,
    pub height: u16,
    pub progressive: bool,
}

/// The MJPEG format a stream format describes.
pub fn mjpeg_format(format: StreamFormat) -> Option<MjpegFormat> {
    match format.kind() {
        FormatKind::Cvf(Cvf::Mjpeg(jpeg)) => Some(MjpegFormat {
            kind: jpeg.jpeg_type,
            width: jpeg.width,
            height: jpeg.height,
            progressive: jpeg.progressive,
        }),
        _ => None,
    }
}

/// Whether a stream format is H.264.
pub fn is_h264(format: StreamFormat) -> bool {
    matches!(format.kind(), FormatKind::Cvf(Cvf::H264))
}

/// The stream format of progressive MJPEG of RFC 2435's `kind` at `size`.
pub fn mjpeg_stream_format(kind: u8, size: (u16, u16)) -> StreamFormat {
    cvf::mjpeg_format(kind, u32::from(size.0), u32::from(size.1))
}

/// The stream format of H.264.
pub fn h264_stream_format() -> StreamFormat {
    cvf::h264_format()
}

/// "720p", "1080p" or "640 × 480".
pub fn size_name(size: (u16, u16)) -> String {
    match size {
        SIZE_720P => "720p".to_owned(),
        SIZE_1080P => "1080p".to_owned(),
        (width, height) => format!("{width} × {height}"),
    }
}

/// One AVTPDU of a CVF stream, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CvfUnit<'a> {
    pub time: Nanos,
    /// Octets of the whole AVTPDU.
    pub length: usize,
    pub sequence: u8,
    pub stream_id: u64,
    /// `avtp_timestamp`, where `tv` is set.
    pub timestamp: Option<u32>,
    /// `h264_timestamp`, where `ptv` is set.
    pub h264_timestamp: Option<u32>,
    pub codec: Codec,
    pub marker: bool,
    /// The RFC payload, after H.264's timestamp.
    pub payload: &'a [u8],
}

/// Reads the CVF AVTPDUs among `pdus`; those that do not read are left
/// out and counted.
pub fn read_units<'a>(pdus: &[(Nanos, &'a [u8])]) -> (Vec<CvfUnit<'a>>, usize) {
    let mut units = Vec::new();
    let mut unread = 0;
    for (time, avtpdu) in pdus {
        match cvf::parse(avtpdu) {
            Some(pdu) => units.push(CvfUnit {
                time: *time,
                length: avtpdu.len(),
                sequence: pdu.sequence,
                stream_id: pdu.stream_id,
                timestamp: pdu.timestamp,
                h264_timestamp: pdu.h264_timestamp,
                codec: pdu.codec,
                marker: pdu.marker,
                payload: pdu.payload,
            }),
            None => unread += 1,
        }
    }
    (units, unread)
}

/// A video frame as its AVTPDUs came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub first_arrival: Nanos,
    pub last_arrival: Nanos,
    pub units: usize,
    /// Octets of its AVTPDUs, as a reservation counts them.
    pub octets: usize,
    /// Its presentation time, from the AVTPDU that set `tv` last.
    pub presentation: Option<u32>,
    /// H.264's timestamp of the access unit.
    pub h264_timestamp: Option<u32>,
    /// It ended with an AVTPDU whose M bit is set.
    pub marked: bool,
    /// An IDR picture.
    pub idr: bool,
}

/// What the tester saw of a CVF stream, for every check of Basic Video.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoReport {
    pub units: usize,
    /// When each AVTPDU arrived, in order.
    pub arrivals: Vec<Nanos>,
    /// AVTPDUs that did not read as CVF in MJPEG or H.264.
    pub unread: usize,
    pub codecs: BTreeSet<CodecName>,
    pub frames: Vec<VideoFrame>,
    pub largest_avtpdu: usize,
    /// AVTPDUs over 1500 octets (BV-10).
    pub oversize: Vec<Problem>,
    /// Fragments out of order, M bits missing or misplaced (BV-11, BV-12).
    pub fragmentation: Vec<Problem>,
    /// `tv` where it may not be, or missing where it must be, and
    /// presentation times that differ within an access unit (BV-11,
    /// BV-12).
    pub timestamps: Vec<Problem>,
    /// MJPEG: the type, the picture size, and the type-specific field.
    pub mjpeg_kinds: BTreeSet<u8>,
    pub mjpeg_sizes: BTreeSet<(u16, u16)>,
    /// MJPEG: each type with the picture size it came at.
    pub mjpeg_formats: BTreeSet<(u8, u16, u16)>,
    /// MJPEG frames sent as interlaced fields (BV-02).
    pub interlaced: Vec<Problem>,
    /// MJPEG frames whose first AVTPDU lacks the tables, or has a Q
    /// outside 128 to 255 or a Length of 0 (BV-04).
    pub tables: Vec<Problem>,
    /// H.264: the RFC 6184 packet types sent.
    pub packet_types: BTreeSet<u8>,
    /// H.264 packet types of the interleaved mode or none (BV-12).
    pub forbidden_packets: Vec<Problem>,
    /// H.264 AVTPDUs without `ptv` (BV-12).
    pub without_ptv: Vec<Problem>,
    /// The sequence parameter sets sent, each once.
    pub sps: Vec<Sps>,
    /// Sequence parameter sets that did not parse.
    pub unparsed_sps: usize,
    /// IDR pictures without both parameter sets before them in their
    /// access unit (BV-08).
    pub idr_without_parameter_sets: Vec<Problem>,
    /// The slice_type of each H.264 slice, each once.
    pub slice_types: BTreeSet<u8>,
    /// H.264 pictures with a B slice.
    pub b_pictures: usize,
    /// The octets of H.264 NAL units that each AVTPDU carries, with when
    /// it arrived.
    pub nal_octets: Vec<(Nanos, usize)>,
    pub sequence_gaps: u32,
}

/// A codec, ordered, for the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CodecName {
    Mjpeg,
    H264,
}

impl VideoReport {
    /// The presentation times of its frames, in order, where they have
    /// one.
    pub fn presentations(&self) -> Vec<u32> {
        self.frames
            .iter()
            .filter_map(|frame| frame.presentation)
            .collect()
    }

    /// Whether it carries H.264 in the Main or High profile.
    pub fn is_main_or_high(&self) -> bool {
        self.sps.iter().any(Sps::is_main_or_high)
    }

    /// The median time between frames in the order of display, by their
    /// presentation times, or for H.264 without them by their 90 kHz
    /// timestamps.
    pub fn frame_period(&self) -> Option<Nanos> {
        let mut steps = display_steps(&self.presentations());
        if steps.is_empty() {
            let ticks: Vec<u32> = self
                .frames
                .iter()
                .filter_map(|frame| frame.h264_timestamp)
                .collect();
            steps = display_steps(&ticks)
                .into_iter()
                .map(|step| step * 1_000_000_000 / H264_CLOCK)
                .collect();
        }
        steps.sort_unstable();
        steps.get(steps.len() / 2).map(|step| Nanos::from(*step))
    }

    /// The longest time between two IDR pictures, by their 90 kHz
    /// timestamps, or presentation times without them.
    pub fn longest_idr_gap(&self) -> Option<Nanos> {
        let idr: Vec<&VideoFrame> = self.frames.iter().filter(|frame| frame.idr).collect();
        idr.windows(2)
            .filter_map(
                |pair| match (pair[0].h264_timestamp, pair[1].h264_timestamp) {
                    (Some(earlier), Some(later)) => Some(Nanos::from(
                        timestamp_difference(later, earlier) * 1_000_000_000 / H264_CLOCK,
                    )),
                    _ => Some(Nanos::from(timestamp_difference(
                        pair[1].presentation?,
                        pair[0].presentation?,
                    ))),
                },
            )
            .max()
    }
}

/// The times between frames in the order of display, from their timestamps
/// in the order they came.
fn display_steps(timestamps: &[u32]) -> Vec<i64> {
    // Each is placed by its distance from the one before it, as a stream
    // may last longer than its timestamps take to wrap.
    let mut at = 0;
    let mut places: Vec<i64> = vec![0; timestamps.len().min(1)];
    for pair in timestamps.windows(2) {
        at += timestamp_difference(pair[1], pair[0]);
        places.push(at);
    }
    places.sort_unstable();
    places
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|step| *step > 0)
        .collect()
}

/// An RFC 2435 main header, and what follows it in the first fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegHeader {
    pub type_specific: u8,
    pub offset: u32,
    pub kind: u8,
    pub q: u8,
    /// Width and height in 8-pixel blocks.
    pub width: u8,
    pub height: u8,
    /// The quantization table header's precision and Length, where there
    /// is one: in the first fragment when Q is 128 or more.
    pub tables: Option<(u8, u16)>,
    /// Octets of headers before the scan data.
    pub header_octets: usize,
}

/// Reads an RFC 2435 payload's headers (RFC 2435, 3.1).
pub fn jpeg_header(payload: &[u8]) -> Option<JpegHeader> {
    let main = payload.get(..8)?;
    let mut header = JpegHeader {
        type_specific: main[0],
        offset: u32::from_be_bytes([0, main[1], main[2], main[3]]),
        kind: main[4],
        q: main[5],
        width: main[6],
        height: main[7],
        tables: None,
        header_octets: 8,
    };
    if (RESTART_TYPES..RESTART_TYPES * 2).contains(&header.kind) {
        payload.get(8..12)?;
        header.header_octets += 4;
    }
    if header.offset == 0 && header.q >= 128 {
        let at = header.header_octets;
        let tables = payload.get(at..at + 4)?;
        let length = u16::from_be_bytes([tables[2], tables[3]]);
        payload.get(at + 4..at + 4 + usize::from(length))?;
        header.tables = Some((tables[1], length));
        header.header_octets += 4 + usize::from(length);
    }
    Some(header)
}

/// Checks a CVF stream's AVTPDUs, in the order they arrived.
pub fn check_video(pdus: &[(Nanos, &[u8])]) -> VideoReport {
    let (units, unread) = read_units(pdus);
    let mut report = VideoReport {
        units: units.len(),
        unread,
        ..VideoReport::default()
    };
    let mut previous_sequence: Option<u8> = None;
    for unit in &units {
        report.largest_avtpdu = report.largest_avtpdu.max(unit.length);
        report.arrivals.push(unit.time);
        if unit.length > MOST_AVTPDU {
            push(
                &mut report.oversize,
                unit.time,
                format!("an AVTPDU of {} octets", unit.length),
            );
        }
        if let Some(sequence) = previous_sequence
            && unit.sequence != sequence.wrapping_add(1)
        {
            report.sequence_gaps += 1;
        }
        previous_sequence = Some(unit.sequence);
        report.codecs.insert(match unit.codec {
            Codec::Mjpeg => CodecName::Mjpeg,
            Codec::H264 => CodecName::H264,
        });
    }
    let mjpeg: Vec<&CvfUnit> = units
        .iter()
        .filter(|unit| unit.codec == Codec::Mjpeg)
        .collect();
    let h264: Vec<&CvfUnit> = units
        .iter()
        .filter(|unit| unit.codec == Codec::H264)
        .collect();
    check_mjpeg(&mjpeg, &mut report);
    check_h264(&h264, &mut report);
    report
}

fn push(problems: &mut Vec<Problem>, time: Nanos, note: String) {
    if problems.len() < 8 {
        problems.push(Problem { time, note });
    }
}

/// A frame's AVTPDUs gathered as they come.
#[derive(Default)]
struct Gathering {
    first_arrival: Nanos,
    last_arrival: Nanos,
    units: usize,
    octets: usize,
    presentation: Option<u32>,
    h264_timestamp: Option<u32>,
    idr: bool,
}

impl Gathering {
    fn take(&mut self, unit: &CvfUnit) {
        if self.units == 0 {
            self.first_arrival = unit.time;
        }
        self.last_arrival = unit.time;
        self.units += 1;
        self.octets += unit.length;
    }

    fn finish(&mut self, marked: bool) -> Option<VideoFrame> {
        let gathered = std::mem::take(self);
        (gathered.units > 0).then_some(VideoFrame {
            first_arrival: gathered.first_arrival,
            last_arrival: gathered.last_arrival,
            units: gathered.units,
            octets: gathered.octets,
            presentation: gathered.presentation,
            h264_timestamp: gathered.h264_timestamp,
            marked,
            idr: gathered.idr,
        })
    }
}

fn check_mjpeg(units: &[&CvfUnit], report: &mut VideoReport) {
    let mut frame = Gathering::default();
    // The scan octets the frame has had, which the next fragment's offset
    // must equal; none before the first frame starts.
    let mut expected_offset: Option<u32> = None;
    let mut started = false;
    for unit in units {
        let Some(header) = jpeg_header(unit.payload) else {
            push(
                &mut report.fragmentation,
                unit.time,
                "an MJPEG AVTPDU whose RFC 2435 header does not read".to_owned(),
            );
            continue;
        };
        if header.offset == 0 {
            if frame.units > 0 {
                push(
                    &mut report.fragmentation,
                    unit.time,
                    "a frame started before the last one's AVTPDU with the M bit".to_owned(),
                );
                if let Some(done) = frame.finish(false) {
                    report.frames.push(done);
                }
            }
            started = true;
            let size = (u16::from(header.width) * 8, u16::from(header.height) * 8);
            report.mjpeg_kinds.insert(header.kind);
            report.mjpeg_sizes.insert(size);
            report.mjpeg_formats.insert((header.kind, size.0, size.1));
            if header.type_specific != 0 {
                push(
                    &mut report.interlaced,
                    unit.time,
                    format!(
                        "type-specific {}, an interlaced field",
                        header.type_specific
                    ),
                );
            }
            match header.tables {
                _ if header.q < 128 => push(
                    &mut report.tables,
                    unit.time,
                    format!(
                        "a frame's first AVTPDU with Q {}, without its tables",
                        header.q
                    ),
                ),
                Some((_, 0)) => push(
                    &mut report.tables,
                    unit.time,
                    format!(
                        "a frame's first AVTPDU with Q {} and a Length of 0",
                        header.q
                    ),
                ),
                _ => {}
            }
            expected_offset = Some(0);
        } else if !started {
            // The capture began in the middle of a frame.
            continue;
        }
        if expected_offset != Some(header.offset) {
            push(
                &mut report.fragmentation,
                unit.time,
                format!(
                    "a fragment at offset {}, where the frame so far has {} octets",
                    header.offset,
                    expected_offset.map_or("no".to_owned(), |offset| offset.to_string())
                ),
            );
        }
        let scan = unit.payload.len().saturating_sub(header.header_octets) as u32;
        expected_offset = Some(header.offset + scan);
        frame.take(unit);
        if unit.timestamp.is_some() {
            if !unit.marker {
                push(
                    &mut report.timestamps,
                    unit.time,
                    "tv set in an AVTPDU that is not its frame's last".to_owned(),
                );
            }
            frame.presentation = unit.timestamp;
        } else if unit.marker {
            push(
                &mut report.timestamps,
                unit.time,
                "a frame's last AVTPDU without tv".to_owned(),
            );
        }
        if unit.marker {
            if let Some(done) = frame.finish(true) {
                report.frames.push(done);
            }
            expected_offset = None;
        }
    }
}

/// Where a packet starts and ends NAL units.
struct Packet {
    kind: u8,
    /// It ends a NAL unit: a single one, an aggregate, or a fragmented
    /// one's last fragment.
    ends_nal: bool,
}

fn packet(payload: &[u8]) -> Option<Packet> {
    let kind = payload.first()? & 0x1f;
    let ends_nal = match kind {
        nal::FU_A | nal::FU_B => payload.get(1).is_some_and(|fu| fu & 0x40 != 0),
        _ => true,
    };
    Some(Packet { kind, ends_nal })
}

/// The NAL units a packet completes, given the fragments so far.
fn completed_nals(payload: &[u8], fragment: &mut Option<Vec<u8>>) -> Vec<Vec<u8>> {
    let Some(&first) = payload.first() else {
        return Vec::new();
    };
    match first & 0x1f {
        1..=23 => vec![payload.to_vec()],
        nal::STAP_A | nal::STAP_B => {
            // STAP-B has a decoding order number first.
            let skip = if first & 0x1f == nal::STAP_B { 3 } else { 1 };
            let mut nals = Vec::new();
            let mut rest = payload.get(skip..).unwrap_or_default();
            while rest.len() >= 2 {
                let size = usize::from(u16::from_be_bytes([rest[0], rest[1]]));
                let Some(unit) = rest.get(2..2 + size) else {
                    break;
                };
                nals.push(unit.to_vec());
                rest = &rest[2 + size..];
            }
            nals
        }
        nal::FU_A => {
            let Some(&fu) = payload.get(1) else {
                return Vec::new();
            };
            if fu & 0x80 != 0 {
                *fragment = Some(vec![(first & 0xe0) | (fu & 0x1f)]);
            }
            if let Some(gathered) = fragment.as_mut() {
                gathered.extend_from_slice(&payload[2..]);
            }
            if fu & 0x40 != 0 {
                fragment.take().into_iter().collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// The octets of NAL units an RFC 6184 packet carries.
fn carried_octets(payload: &[u8]) -> usize {
    let Some(kind) = payload.first().map(|header| header & 0x1f) else {
        return 0;
    };
    match (kind, payload.get(1)) {
        (1..=23, _) => payload.len(),
        // The first fragment stands for the NAL unit's own header too.
        (nal::FU_A, Some(fragment)) => payload.len() - 2 + usize::from(fragment & 0x80 != 0),
        (nal::STAP_A, _) => completed_nals(payload, &mut None)
            .iter()
            .map(Vec::len)
            .sum(),
        _ => 0,
    }
}

/// The slice_type of a slice NAL unit (H.264, 7.3.3).
fn slice_type(unit: &[u8]) -> Option<u8> {
    // first_mb_in_slice and slice_type take 9 octets at most.
    let start = unescape(unit.get(1..unit.len().min(16))?);
    let mut bits = Bits::new(&start);
    bits.ue()?; // first_mb_in_slice
    u8::try_from(bits.ue()?).ok().filter(|kind| *kind <= 9)
}

/// slice_type of a B slice, and of one in a picture of B slices alone.
const B_SLICES: [u8; 2] = [1, 6];

fn check_h264(units: &[&CvfUnit], report: &mut VideoReport) {
    let mut frame = Gathering::default();
    let mut fragment: Option<Vec<u8>> = None;
    let mut seen_sps: BTreeSet<Vec<u8>> = BTreeSet::new();
    // In the access unit so far: its parameter sets, and its
    // presentation time.
    let mut has_sps = false;
    let mut has_pps = false;
    let mut idr_checked = false;
    let mut has_b_slice = false;
    // The first access unit may have started before the capture did, its
    // parameter sets with it, so its IDR picture is not judged.
    let mut whole = false;
    for (place, unit) in units.iter().enumerate() {
        let Some(received) = packet(unit.payload) else {
            continue;
        };
        report.packet_types.insert(received.kind);
        if !matches!(received.kind, 1..=23 | nal::STAP_A | nal::FU_A) {
            push(
                &mut report.forbidden_packets,
                unit.time,
                format!("an RFC 6184 packet of type {}", received.kind),
            );
        }
        if unit.h264_timestamp.is_none() {
            push(
                &mut report.without_ptv,
                unit.time,
                "an AVTPDU without ptv and h264_timestamp".to_owned(),
            );
        }
        if frame.h264_timestamp.is_none() {
            frame.h264_timestamp = unit.h264_timestamp;
        }
        frame.take(unit);
        report
            .nal_octets
            .push((unit.time, carried_octets(unit.payload)));
        match (received.ends_nal, unit.timestamp) {
            (true, None) => push(
                &mut report.timestamps,
                unit.time,
                "an AVTPDU that ends a NAL unit without tv".to_owned(),
            ),
            (_, Some(time)) => match frame.presentation {
                Some(earlier) if earlier != time => push(
                    &mut report.timestamps,
                    unit.time,
                    format!(
                        "presentation times {} ns apart in one access unit",
                        timestamp_difference(time, earlier)
                    ),
                ),
                _ => frame.presentation = Some(time),
            },
            _ => {}
        }
        for unit_nal in completed_nals(unit.payload, &mut fragment) {
            let nal_type = unit_nal.first().map_or(0, |header| header & 0x1f);
            if matches!(nal_type, nal::SLICE | nal::PARTITION_A | nal::IDR)
                && let Some(kind) = slice_type(&unit_nal)
            {
                report.slice_types.insert(kind);
                if B_SLICES.contains(&kind) && !std::mem::replace(&mut has_b_slice, true) {
                    report.b_pictures += 1;
                }
            }
            match nal_type {
                nal::SPS => {
                    has_sps = true;
                    if seen_sps.insert(unit_nal.clone()) {
                        match Sps::parse(&unit_nal) {
                            Some(sps) => report.sps.push(sps),
                            None => report.unparsed_sps += 1,
                        }
                    }
                }
                nal::PPS => has_pps = true,
                nal::IDR => {
                    frame.idr = true;
                    if whole && !idr_checked && !(has_sps && has_pps) {
                        push(
                            &mut report.idr_without_parameter_sets,
                            unit.time,
                            "an IDR picture without its SPS and PPS before it".to_owned(),
                        );
                    }
                    idr_checked = true;
                }
                _ => {}
            }
        }
        // An access unit's AVTPDUs share one h264_timestamp, and its last,
        // only that one, has the M bit. Where either AVTPDU lacks the
        // timestamp, the M bit alone says where the unit ends.
        let next_timestamp = units.get(place + 1).and_then(|next| next.h264_timestamp);
        let (changes, stays) = match (unit.h264_timestamp, next_timestamp) {
            (Some(this), Some(next)) => (this != next, this == next),
            _ => (false, false),
        };
        if unit.marker && stays {
            push(
                &mut report.fragmentation,
                unit.time,
                "the M bit in an AVTPDU that does not end its access unit".to_owned(),
            );
        }
        if changes && !unit.marker {
            push(
                &mut report.fragmentation,
                unit.time,
                "an access unit's last AVTPDU without the M bit".to_owned(),
            );
        }
        if changes || (unit.marker && !stays) {
            if let Some(done) = frame.finish(unit.marker) {
                report.frames.push(done);
            }
            has_sps = false;
            has_pps = false;
            idr_checked = false;
            has_b_slice = false;
            whole = true;
        }
    }
}

/// What a sequence parameter set says that Basic Video constrains (H.264,
/// 7.3.2.1.1 and Annex E).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sps {
    pub profile_idc: u8,
    /// constraint_set0_flag to constraint_set5_flag, set0 in the top bit.
    pub constraints: u8,
    pub level_idc: u8,
    /// 1 for 4:2:0.
    pub chroma_format_idc: u32,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    /// Whole frames only, no fields: progressive video.
    pub frame_mbs_only: bool,
    /// The picture size after cropping, in pixels.
    pub width: u32,
    pub height: u32,
    /// The VUI's video_full_range_flag, where it gives one.
    pub full_range: Option<bool>,
    /// The VUI's colour_primaries, transfer_characteristics and
    /// matrix_coefficients, where it gives them.
    pub colour: Option<(u8, u8, u8)>,
    /// The VUI's sample aspect ratio, width to height, where it gives one
    /// (H.264, Table E-1): `(0, 0)` for a reserved aspect_ratio_idc.
    pub sample_aspect: Option<(u16, u16)>,
    /// The frame's width and height in macroblocks, before cropping.
    pub macroblocks: (u32, u32),
    /// What the VUI says after its colour.
    pub rest: VuiRest,
}

/// The parts of the VUI after its colour (H.264, E.1.1), each where it
/// gives one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VuiRest {
    /// num_units_in_tick and time_scale.
    pub timing: Option<(u32, u32)>,
    /// The rates and buffers of every NAL unit, and of slices alone.
    pub nal_hrd: Option<Hrd>,
    pub vcl_hrd: Option<Hrd>,
    /// Pictures that may come before one shown earlier.
    pub max_num_reorder_frames: Option<u32>,
}

impl VuiRest {
    /// Reads them from where the colour ends, up to where the VUI is cut
    /// short.
    fn read(bits: &mut Bits) -> Self {
        let mut rest = Self::default();
        let _ = rest.fill(bits);
        rest
    }

    fn fill(&mut self, bits: &mut Bits) -> Option<()> {
        if bits.bit()? {
            bits.ue()?; // chroma_sample_loc_type_top_field
            bits.ue()?; // chroma_sample_loc_type_bottom_field
        }
        if bits.bit()? {
            self.timing = Some((bits.bits(32)?, bits.bits(32)?));
            bits.bit()?; // fixed_frame_rate_flag
        }
        if bits.bit()? {
            self.nal_hrd = Some(read_hrd(bits)?);
        }
        if bits.bit()? {
            self.vcl_hrd = Some(read_hrd(bits)?);
        }
        if self.nal_hrd.is_some() || self.vcl_hrd.is_some() {
            bits.bit()?; // low_delay_hrd_flag
        }
        bits.bit()?; // pic_struct_present_flag
        if bits.bit()? {
            bits.bit()?; // motion_vectors_over_pic_boundaries_flag
            bits.ue()?; // max_bytes_per_pic_denom
            bits.ue()?; // max_bits_per_mb_denom
            bits.ue()?; // log2_max_mv_length_horizontal
            bits.ue()?; // log2_max_mv_length_vertical
            self.max_num_reorder_frames = Some(bits.ue()?);
        }
        Some(())
    }

    /// The frames a second its timing gives, two ticks to a frame.
    pub fn frame_rate(&self) -> Option<f64> {
        let (units, scale) = self.timing?;
        (units != 0).then(|| f64::from(scale) / (2.0 * f64::from(units)))
    }
}

/// Reads hrd_parameters (H.264, E.1.2).
fn read_hrd(bits: &mut Bits) -> Option<Hrd> {
    const MOST_SCHEDULES: u32 = 32;
    let schedules = bits.ue()?.checked_add(1)?;
    if schedules > MOST_SCHEDULES {
        return None;
    }
    let (rate_scale, buffer_scale) = (bits.bits(4)?, bits.bits(4)?);
    let mut hrd = Hrd {
        bit_rate: 0,
        buffer: 0,
    };
    for _ in 0..schedules {
        let rate = (u64::from(bits.ue()?) + 1) << (6 + rate_scale);
        let buffer = (u64::from(bits.ue()?) + 1) << (4 + buffer_scale);
        bits.bit()?; // cbr_flag
        hrd.bit_rate = hrd.bit_rate.max(rate);
        hrd.buffer = hrd.buffer.max(buffer);
    }
    bits.skip(20)?; // the lengths of the delay fields and of time_offset
    Some(hrd)
}

/// The sample aspect ratios of aspect_ratio_idc 1 to 16 (H.264, Table
/// E-1).
const SAMPLE_ASPECTS: [(u16, u16); 16] = [
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

/// aspect_ratio_idc of Extended_SAR, its ratio given in full.
const EXTENDED_SAR: u8 = 255;

impl Sps {
    /// Constrained Baseline (H.264, A.2.1.1): profile_idc 66 with
    /// constraint_set1_flag, or any profile with both constraint_set0_flag
    /// and constraint_set1_flag, which obeys Baseline's and Main's
    /// constraints alike.
    pub fn is_constrained_baseline(&self) -> bool {
        let set0 = self.constraints & 0x80 != 0;
        let set1 = self.constraints & 0x40 != 0;
        (self.profile_idc == 66 && set1) || (set0 && set1)
    }

    /// Main or High (H.264, A.2.2 and A.2.4), and not Constrained Baseline
    /// too.
    pub fn is_main_or_high(&self) -> bool {
        matches!(self.profile_idc, MAIN | HIGH) && !self.is_constrained_baseline()
    }

    /// Level 4.0 or lower, 1b included.
    pub fn level_at_most_4(&self) -> bool {
        self.level_idc <= 40
    }

    /// 4:2:0 with 8 bits a sample.
    pub fn is_420_8_bit(&self) -> bool {
        self.chroma_format_idc == 1 && self.bit_depth_luma == 8 && self.bit_depth_chroma == 8
    }

    /// The picture size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The colour the VUI describes: BT.709 limited range, or another.
    pub fn describes_colour(&self) -> bool {
        self.colour.is_some()
    }

    /// Square pixels: a sample aspect ratio of 1:1, or none given.
    pub fn square_pixels(&self) -> bool {
        self.sample_aspect
            .is_none_or(|(width, height)| width == height && width != 0)
    }

    /// Reads a sequence parameter set NAL unit, its header included.
    pub fn parse(nal_unit: &[u8]) -> Option<Self> {
        if nal_unit.first()? & 0x1f != nal::SPS {
            return None;
        }
        let rbsp = unescape(&nal_unit[1..]);
        let mut bits = Bits::new(&rbsp);
        let profile_idc = bits.byte()?;
        let constraints = bits.byte()?;
        let level_idc = bits.byte()?;
        bits.ue()?; // seq_parameter_set_id
        let mut sps = Sps {
            profile_idc,
            constraints,
            level_idc,
            chroma_format_idc: 1,
            bit_depth_luma: 8,
            bit_depth_chroma: 8,
            frame_mbs_only: true,
            width: 0,
            height: 0,
            full_range: None,
            colour: None,
            sample_aspect: None,
            macroblocks: (0, 0),
            rest: VuiRest::default(),
        };
        if matches!(
            profile_idc,
            100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
        ) {
            sps.chroma_format_idc = bits.ue()?;
            if sps.chroma_format_idc == 3 {
                bits.bit()?; // separate_colour_plane_flag
            }
            sps.bit_depth_luma = bits.ue()? + 8;
            sps.bit_depth_chroma = bits.ue()? + 8;
            bits.bit()?; // qpprime_y_zero_transform_bypass_flag
            if bits.bit()? {
                let lists = if sps.chroma_format_idc == 3 { 12 } else { 8 };
                for list in 0..lists {
                    if bits.bit()? {
                        skip_scaling_list(&mut bits, if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        bits.ue()?; // log2_max_frame_num_minus4
        match bits.ue()? {
            0 => {
                bits.ue()?; // log2_max_pic_order_cnt_lsb_minus4
            }
            1 => {
                bits.bit()?;
                bits.se()?;
                bits.se()?;
                for _ in 0..bits.ue()? {
                    bits.se()?;
                }
            }
            _ => {}
        }
        bits.ue()?; // max_num_ref_frames
        bits.bit()?; // gaps_in_frame_num_value_allowed_flag
        let width_in_mbs = bits.ue()? + 1;
        let height_in_map_units = bits.ue()? + 1;
        sps.frame_mbs_only = bits.bit()?;
        if !sps.frame_mbs_only {
            bits.bit()?; // mb_adaptive_frame_field_flag
        }
        bits.bit()?; // direct_8x8_inference_flag
        let field_factor = if sps.frame_mbs_only { 1 } else { 2 };
        let (mut crop_x, mut crop_y) = (0, 0);
        if bits.bit()? {
            let (left, right, top, bottom) = (bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?);
            let (unit_x, unit_y) = match sps.chroma_format_idc {
                1 => (2, 2 * field_factor),
                2 => (2, field_factor),
                _ => (1, field_factor),
            };
            crop_x = unit_x * (left + right);
            crop_y = unit_y * (top + bottom);
        }
        sps.macroblocks = (
            width_in_mbs,
            height_in_map_units.saturating_mul(field_factor),
        );
        let pixels = |macroblocks: u32| macroblocks.saturating_mul(16);
        sps.width = pixels(sps.macroblocks.0).saturating_sub(crop_x);
        sps.height = pixels(sps.macroblocks.1).saturating_sub(crop_y);
        if bits.bit()? {
            // vui_parameters
            if bits.bit()? {
                sps.sample_aspect = match bits.byte()? {
                    0 => None,
                    EXTENDED_SAR => {
                        let width = u16::try_from(bits.bits(16)?).ok()?;
                        let height = u16::try_from(bits.bits(16)?).ok()?;
                        // Either at 0 leaves the ratio unspecified (E.2.1).
                        (width != 0 && height != 0).then_some((width, height))
                    }
                    idc => Some(
                        SAMPLE_ASPECTS
                            .get(usize::from(idc) - 1)
                            .copied()
                            .unwrap_or((0, 0)),
                    ),
                };
            }
            if bits.bit()? {
                bits.bit()?; // overscan_appropriate_flag
            }
            if bits.bit()? {
                bits.skip(3)?; // video_format
                sps.full_range = Some(bits.bit()?);
                if bits.bit()? {
                    sps.colour = Some((bits.byte()?, bits.byte()?, bits.byte()?));
                }
            }
            sps.rest = VuiRest::read(&mut bits);
        }
        Some(sps)
    }
}

fn skip_scaling_list(bits: &mut Bits, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i64, 8i64);
    for _ in 0..size {
        if next != 0 {
            next = (last + bits.se()? + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// A NAL unit's payload without its emulation prevention octets.
fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut zeros = 0;
    for &octet in escaped {
        if zeros >= 2 && octet == 3 {
            zeros = 0;
            continue;
        }
        zeros = if octet == 0 { zeros + 1 } else { 0 };
        out.push(octet);
    }
    out
}

/// Reads bits, most significant first, and Exp-Golomb codes.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn bit(&mut self) -> Option<bool> {
        let octet = self.data.get(self.at / 8)?;
        let bit = (octet >> (7 - self.at % 8)) & 1 == 1;
        self.at += 1;
        Some(bit)
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1) | u32::from(self.bit()?);
        }
        Some(value)
    }

    fn byte(&mut self) -> Option<u8> {
        self.bits(8).map(|value| value as u8)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.at += count;
        (self.at <= self.data.len() * 8).then_some(())
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }

    fn se(&mut self) -> Option<i64> {
        let code = i64::from(self.ue()?);
        Some(if code % 2 == 1 {
            (code + 1) / 2
        } else {
            -(code / 2)
        })
    }
}

/// How AVTPDUs were spread across Class B intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pacing {
    /// The most AVTPDUs that arrived within any window of
    /// `window_intervals` intervals, and when that window began.
    pub most_in_window: usize,
    pub window_start: Nanos,
    /// How many the reservation allows in such a window, with room for
    /// one more from the shaper's credit and the window's alignment.
    pub allowed: usize,
}

/// The intervals a pacing window spans: 2 ms in Class B, 1 ms in Class A.
pub const PACING_WINDOW: usize = 8;

/// How AVTPDUs that arrived at `times`, in order, were paced, for a
/// reservation of `max_interval_frames` a Class B interval.
pub fn pacing(times: &[Nanos], max_interval_frames: usize) -> Pacing {
    pacing_in(times, max_interval_frames, CLASS_B_INTERVAL)
}

/// The same for a reservation of `max_interval_frames` in each `interval`,
/// the class interval of either class.
pub fn pacing_in(times: &[Nanos], max_interval_frames: usize, interval: Nanos) -> Pacing {
    let window = PACING_WINDOW as Nanos * interval;
    let mut most = (0, times.first().copied().unwrap_or(0));
    let mut start = 0;
    for (end, time) in times.iter().enumerate() {
        while times[start] + window <= *time {
            start += 1;
        }
        let count = end - start + 1;
        if count > most.0 {
            most = (count, times[start]);
        }
    }
    Pacing {
        most_in_window: most.0,
        window_start: most.1,
        allowed: PACING_WINDOW * max_interval_frames.max(1) + 2,
    }
}

/// The most octets of AVTPDUs a frame may take: what the reservation
/// carries in one frame period.
pub fn frame_budget(
    frame_period: Nanos,
    max_frame_size: usize,
    max_interval_frames: usize,
) -> usize {
    let intervals = (frame_period / CLASS_B_INTERVAL).max(1) as usize;
    intervals * max_frame_size * max_interval_frames
}

/// The octets of a CVF AVTPDU.
pub fn cvf_avtpdu(
    codec: Codec,
    stream_id: u64,
    sequence: u8,
    timestamp: Option<u32>,
    h264_timestamp: Option<u32>,
    marker: bool,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + 4 + payload.len());
    cvf::build(
        &mut out,
        &cvf::Pdu {
            stream_id,
            sequence,
            timestamp,
            h264_timestamp,
            codec,
            marker,
            payload,
        },
    );
    out
}

/// How an MJPEG frame is fragmented, for [`mjpeg_payloads`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegPacking {
    /// RFC 2435's type: 0, 1, or 64 and 65 with restart markers.
    pub kind: u8,
    /// Q: 128 to 255 with the tables in the first fragment, 1 to 99
    /// without.
    pub q: u8,
    pub size: (u16, u16),
    /// Octets of scan data in the frame.
    pub scan_octets: usize,
    /// The most octets of each payload.
    pub room: usize,
    /// Leave the tables' Length 0, as RFC 2435 allows once a Q's tables
    /// have been sent.
    pub empty_tables: bool,
    /// The type-specific field: 0 for progressive.
    pub type_specific: u8,
}

impl JpegPacking {
    /// A progressive frame of type 1 at 720p, Q 255, in payloads that
    /// leave its AVTPDUs at 1500 octets.
    pub fn new(scan_octets: usize) -> Self {
        Self {
            kind: 1,
            q: 255,
            size: SIZE_720P,
            scan_octets,
            room: MOST_AVTPDU - HEADER,
            empty_tables: false,
            type_specific: 0,
        }
    }
}

/// The RFC 2435 payloads of one MJPEG frame of made-up scan data, the
/// tables in the first when Q is 128 or more.
pub fn mjpeg_payloads(packing: &JpegPacking, seed: u8) -> Vec<Vec<u8>> {
    let scan: Vec<u8> = (0..packing.scan_octets)
        .map(|place| (place as u8).wrapping_mul(31).wrapping_add(seed))
        .collect();
    let blocks = |pixels: u16| u8::try_from(pixels.div_ceil(8)).unwrap_or(u8::MAX);
    let mut payloads = Vec::new();
    let mut offset = 0;
    loop {
        let mut payload = vec![packing.type_specific];
        payload.extend_from_slice(&(offset as u32).to_be_bytes()[1..]);
        payload.extend_from_slice(&[
            packing.kind,
            packing.q,
            blocks(packing.size.0),
            blocks(packing.size.1),
        ]);
        if packing.kind >= RESTART_TYPES {
            // A restart interval of 8, the whole frame in one chunk.
            payload.extend_from_slice(&[0, 8, 0xff, 0xff]);
        }
        if offset == 0 && packing.q >= 128 {
            let tables = if packing.empty_tables { 0 } else { 128 };
            payload.extend_from_slice(&[0, 0]);
            payload.extend_from_slice(&(tables as u16).to_be_bytes());
            payload.extend((0..tables).map(|place| (place % 50 + 1) as u8));
        }
        let take = packing.room.saturating_sub(payload.len()).max(1);
        let end = (offset + take).min(scan.len());
        payload.extend_from_slice(&scan[offset..end]);
        payloads.push(payload);
        offset = end;
        if offset >= scan.len() {
            break;
        }
    }
    payloads
}

/// Writes bits and Exp-Golomb codes, for the parameter sets the builders
/// make.
#[derive(Default)]
struct BitWriter {
    octets: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn bit(&mut self, bit: bool) {
        if self.bits.is_multiple_of(8) {
            self.octets.push(0);
        }
        if bit && let Some(last) = self.octets.last_mut() {
            *last |= 0x80 >> (self.bits % 8);
        }
        self.bits += 1;
    }

    fn bits(&mut self, value: u32, count: u32) {
        for place in (0..count).rev() {
            self.bit((value >> place) & 1 == 1);
        }
    }

    fn ue(&mut self, value: u32) {
        let code = value + 1;
        let length = 32 - code.leading_zeros();
        self.bits(0, length - 1);
        self.bits(code, length);
    }

    /// Ends the RBSP with its stop bit, and escapes it.
    fn finish(mut self) -> Vec<u8> {
        self.bit(true);
        let mut out = Vec::with_capacity(self.octets.len() + 4);
        let mut zeros = 0;
        for octet in self.octets {
            if zeros >= 2 && octet <= 3 {
                out.push(3);
                zeros = 0;
            }
            zeros = if octet == 0 { zeros + 1 } else { 0 };
            out.push(octet);
        }
        out
    }
}

/// What a built sequence parameter set says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsShape {
    pub profile_idc: u8,
    pub constraints: u8,
    pub level_idc: u8,
    pub size: (u16, u16),
    /// BT.709, limited range, in the VUI; none without.
    pub colour: bool,
    /// Full range signalled in the VUI, with no colour description, where
    /// `colour` is false.
    pub full_range: bool,
    pub progressive: bool,
    /// The sample aspect ratio given in the VUI, width to height; none
    /// without.
    pub sample_aspect: Option<(u16, u16)>,
    /// The frames a second its timing gives; none without.
    pub frame_rate: Option<u32>,
    /// The NAL HRD's rate, a multiple of 64 bits a second, and buffer, a
    /// multiple of 16 bits; none without.
    pub hrd: Option<Hrd>,
    /// max_num_reorder_frames; none without, for pictures in the order of
    /// display.
    pub reorder_frames: Option<u32>,
}

impl SpsShape {
    /// Constrained Baseline at level 3.1, 720p, BT.709 described.
    pub fn new() -> Self {
        Self {
            profile_idc: 66,
            constraints: 0xc0,
            level_idc: 31,
            size: SIZE_720P,
            colour: true,
            full_range: false,
            progressive: true,
            sample_aspect: None,
            frame_rate: None,
            hrd: None,
            reorder_frames: None,
        }
    }
}

impl Default for SpsShape {
    fn default() -> Self {
        Self::new()
    }
}

/// A sequence parameter set NAL unit of `shape`, a 1080p picture coded as
/// 1920 × 1088 and cropped.
pub fn sps_nal(shape: &SpsShape) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.bits(u32::from(shape.profile_idc), 8);
    bits.bits(u32::from(shape.constraints), 8);
    bits.bits(u32::from(shape.level_idc), 8);
    bits.ue(0); // seq_parameter_set_id
    if shape.profile_idc == 100 {
        bits.ue(1); // chroma_format_idc
        bits.ue(0);
        bits.ue(0);
        bits.bit(false);
        bits.bit(false);
    }
    bits.ue(0); // log2_max_frame_num_minus4
    if shape.reorder_frames.is_some() {
        bits.ue(0); // pic_order_cnt_type
        bits.ue(4); // log2_max_pic_order_cnt_lsb_minus4
    } else {
        bits.ue(2); // pic_order_cnt_type
    }
    bits.ue(1 + shape.reorder_frames.unwrap_or(0)); // max_num_ref_frames
    bits.bit(false);
    let (width, height) = (u32::from(shape.size.0), u32::from(shape.size.1));
    let field_factor = if shape.progressive { 1 } else { 2 };
    let width_in_mbs = width.div_ceil(16);
    let height_in_map_units = height.div_ceil(16 * field_factor);
    bits.ue(width_in_mbs - 1);
    bits.ue(height_in_map_units - 1);
    bits.bit(shape.progressive);
    if !shape.progressive {
        bits.bit(false);
    }
    bits.bit(true); // direct_8x8_inference_flag
    let crop_bottom = (height_in_map_units * 16 * field_factor - height) / (2 * field_factor);
    let crop_right = (width_in_mbs * 16 - width) / 2;
    let cropped = crop_bottom > 0 || crop_right > 0;
    bits.bit(cropped);
    if cropped {
        bits.ue(0);
        bits.ue(crop_right);
        bits.ue(0);
        bits.ue(crop_bottom);
    }
    let signal = shape.colour || shape.full_range;
    let vui = signal
        || shape.sample_aspect.is_some()
        || shape.frame_rate.is_some()
        || shape.hrd.is_some()
        || shape.reorder_frames.is_some();
    bits.bit(vui); // vui_parameters_present_flag
    if vui {
        bits.bit(shape.sample_aspect.is_some()); // aspect_ratio_info_present_flag
        if let Some((width, height)) = shape.sample_aspect {
            match SAMPLE_ASPECTS
                .iter()
                .position(|ratio| *ratio == (width, height))
            {
                Some(place) => bits.bits(place as u32 + 1, 8),
                None => {
                    bits.bits(u32::from(EXTENDED_SAR), 8);
                    bits.bits(u32::from(width), 16);
                    bits.bits(u32::from(height), 16);
                }
            }
        }
        bits.bit(false); // overscan_info_present_flag
        bits.bit(signal); // video_signal_type_present_flag
        if signal {
            bits.bits(5, 3); // video_format: unspecified
            bits.bit(!shape.colour && shape.full_range); // video_full_range_flag
            bits.bit(shape.colour); // colour_description_present_flag
            if shape.colour {
                bits.bits(1, 8);
                bits.bits(1, 8);
                bits.bits(1, 8);
            }
        }
        bits.bit(false); // chroma_loc_info_present_flag
        bits.bit(shape.frame_rate.is_some()); // timing_info_present_flag
        if let Some(rate) = shape.frame_rate {
            bits.bits(1, 32); // num_units_in_tick
            bits.bits(2 * rate, 32); // time_scale
            bits.bit(true); // fixed_frame_rate_flag
        }
        bits.bit(shape.hrd.is_some()); // nal_hrd_parameters_present_flag
        if let Some(hrd) = shape.hrd {
            let less_one =
                |value: u64| u32::try_from(value.saturating_sub(1)).unwrap_or(u32::MAX - 1);
            bits.ue(0); // cpb_cnt_minus1
            bits.bits(0, 8); // bit_rate_scale and cpb_size_scale
            bits.ue(less_one(hrd.bit_rate >> 6));
            bits.ue(less_one(hrd.buffer >> 4));
            bits.bit(false); // cbr_flag
            bits.bits(0, 20); // the lengths of the delay fields
        }
        bits.bit(false); // vcl_hrd_parameters_present_flag
        if shape.hrd.is_some() {
            bits.bit(false); // low_delay_hrd_flag
        }
        bits.bit(false); // pic_struct_present_flag
        bits.bit(shape.reorder_frames.is_some()); // bitstream_restriction_flag
        if let Some(frames) = shape.reorder_frames {
            bits.bit(true); // motion_vectors_over_pic_boundaries_flag
            bits.ue(0); // max_bytes_per_pic_denom
            bits.ue(0); // max_bits_per_mb_denom
            bits.ue(11); // log2_max_mv_length_horizontal
            bits.ue(11); // log2_max_mv_length_vertical
            bits.ue(frames);
            bits.ue(1 + frames); // max_dec_frame_buffering
        }
    }
    let mut unit = vec![0x67];
    unit.extend(bits.finish());
    unit
}

/// A picture parameter set NAL unit.
pub fn pps_nal() -> Vec<u8> {
    vec![0x68, 0xce, 0x3c, 0x80]
}

/// A slice NAL unit of `octets` made-up octets that begins its picture:
/// an IDR slice, or a non-IDR one.
pub fn slice_nal(idr: bool, octets: usize, seed: u8) -> Vec<u8> {
    let picture = if idr { Picture::Idr } else { Picture::P };
    picture_slice(picture, 0, octets, seed)
}

/// A kind of made-up H.264 picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    Idr,
    P,
    /// A B picture, which none refers to.
    B,
}

/// The same for a slice of `picture` that begins at macroblock `first`.
pub fn picture_slice(picture: Picture, first: u32, octets: usize, seed: u8) -> Vec<u8> {
    let (header, slice_type) = match picture {
        Picture::Idr => (0x65, 7),
        Picture::P => (0x41, 5),
        Picture::B => (0x01, 6),
    };
    let mut bits = BitWriter::default();
    bits.ue(first);
    bits.ue(slice_type);
    bits.ue(0); // pic_parameter_set_id
    let mut unit = vec![header];
    unit.extend(bits.finish());
    let rest = octets.saturating_sub(unit.len());
    unit.extend((0..rest).map(|place| {
        // Never two zeros in a row, so no start code appears inside.
        (place as u8).wrapping_mul(7).wrapping_add(seed) | 1
    }));
    unit
}

/// How an access unit is packed, for [`h264_payloads`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Packing {
    /// Each NAL unit whole where it fits, else in FU-A fragments.
    SingleAndFuA,
    /// The parameter sets together in one STAP-A, the rest as above.
    StapA,
    /// The parameter sets in one STAP-B, which non-interleaved mode does
    /// not allow.
    StapB,
}

/// The RFC 6184 payloads of an access unit's NAL units, each at most
/// `room` octets.
pub fn h264_payloads(nal_units: &[Vec<u8>], room: usize, packing: H264Packing) -> Vec<Vec<u8>> {
    let mut payloads = Vec::new();
    let mut rest: &[Vec<u8>] = nal_units;
    let small = |unit: &Vec<u8>| {
        matches!(
            unit.first().map(|header| header & 0x1f),
            Some(nal::SPS | nal::PPS)
        )
    };
    let leading = nal_units.iter().take_while(|unit| small(unit)).count();
    if leading > 0 && packing != H264Packing::SingleAndFuA {
        let (kind, extra) = match packing {
            H264Packing::StapB => (nal::STAP_B, 2),
            _ => (nal::STAP_A, 0),
        };
        let mut aggregate = vec![0x60 | kind];
        aggregate.extend(std::iter::repeat_n(0, extra));
        for unit in &nal_units[..leading] {
            aggregate.extend_from_slice(&(unit.len() as u16).to_be_bytes());
            aggregate.extend_from_slice(unit);
        }
        payloads.push(aggregate);
        rest = &nal_units[leading..];
    }
    for unit in rest {
        let mut annex_b = vec![0, 0, 0, 1];
        annex_b.extend_from_slice(unit);
        payloads.extend(cvf::h264::packetize(&annex_b, room));
    }
    payloads
}

/// What a made-up video stream carries, for [`video_stream`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoContent {
    /// MJPEG frames, packed as given.
    Mjpeg(JpegPacking),
    /// H.264 access units: an IDR picture every `idr_every` frames, with
    /// its parameter sets before it where `sets_each_idr`, or else before
    /// the first only, and P pictures between.
    H264 {
        shape: SpsShape,
        packing: H264Packing,
        idr_every: usize,
        sets_each_idr: bool,
        /// Octets of an IDR picture's slice, and of a P picture's.
        idr_octets: usize,
        picture_octets: usize,
    },
}

/// How a made-up video stream is sent, for [`video_stream`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPlan {
    pub stream_id: u64,
    pub content: VideoContent,
    pub frames: usize,
    /// Between the starts of frames.
    pub period: Nanos,
    /// Between the AVTPDUs of a frame: a Class B interval when paced.
    pub spacing: Nanos,
    /// The max transit time: each frame is due a period and this after it
    /// starts.
    pub transit: Nanos,
    /// gPTP time less the sender's time, for the presentation times.
    pub offset: Nanos,
    /// The most octets of an H.264 AVTPDU's RFC 6184 payload.
    pub room: usize,
    /// Interlaced MJPEG: each frame's type-specific field alternates
    /// between 1 and 2, as RFC 2435 has the two fields.
    pub fields: bool,
    /// The slices of each H.264 picture, which share its octets.
    pub slices: u32,
    /// Every other H.264 picture is a B picture, sent after the P picture
    /// that is shown after it, and each frame is due a period later.
    pub b_pictures: bool,
}

/// The place in the order of display of the frame sent as `frame`, with an
/// IDR picture every `idr_every`, and whether it is a B picture.
fn reordered(frame: usize, idr_every: usize) -> (usize, bool) {
    let within = frame % idr_every;
    if within == 0 {
        (frame, false)
    } else if within.is_multiple_of(2) {
        (frame - 1, true)
    } else if within + 1 < idr_every {
        (frame + 1, false)
    } else {
        (frame, false)
    }
}

impl VideoPlan {
    /// One second of progressive MJPEG of type 1 at 720p and 30 frames a
    /// second, each frame of 20000 octets paced one AVTPDU a Class B
    /// interval, due a period and 50 ms after it starts.
    pub fn mjpeg(stream_id: u64) -> Self {
        Self {
            stream_id,
            content: VideoContent::Mjpeg(JpegPacking::new(20_000)),
            frames: 30,
            period: FASTEST_PERIOD,
            spacing: CLASS_B_INTERVAL,
            transit: CLASS_B_TRANSIT,
            offset: 0,
            room: MOST_AVTPDU - HEADER - 4,
            fields: false,
            slices: 1,
            b_pictures: false,
        }
    }

    /// As [`VideoPlan::mjpeg`], in H.264 of the profile's shape at 720p,
    /// an IDR picture with its parameter sets each second, in single NAL
    /// unit packets and FU-A.
    pub fn h264(stream_id: u64) -> Self {
        Self {
            content: VideoContent::H264 {
                shape: SpsShape::new(),
                packing: H264Packing::SingleAndFuA,
                idr_every: 30,
                sets_each_idr: true,
                idr_octets: 12_000,
                picture_octets: 3_000,
            },
            ..Self::mjpeg(stream_id)
        }
    }
}

/// The AVTPDUs of a made-up video stream, each with the time it is sent,
/// the first frame starting at 0.
pub fn video_stream(plan: &VideoPlan) -> Vec<(Nanos, Vec<u8>)> {
    let mut out = Vec::new();
    let mut sequence = 0u8;
    for frame in 0..plan.frames {
        let start = frame as Nanos * plan.period;
        for (after, mut avtpdu) in video_frame(plan, frame, start + plan.offset) {
            avtpdu[2] = sequence;
            sequence = sequence.wrapping_add(1);
            out.push((start + after, avtpdu));
        }
    }
    out
}

/// The AVTPDUs of frame `frame` of a made-up video stream, each with the
/// time it is sent after the frame starts, which is `start` in gPTP time.
/// Their sequence numbers count from 0, for the sender to set.
pub fn video_frame(plan: &VideoPlan, frame: usize, start: Nanos) -> Vec<(Nanos, Vec<u8>)> {
    let (place, is_b) = match plan.content {
        VideoContent::H264 { idr_every, .. } if plan.b_pictures => {
            reordered(frame, idr_every.max(1))
        }
        _ => (frame, false),
    };
    let held = Nanos::from(plan.b_pictures) * plan.period;
    let shown = start + (place as Nanos - frame as Nanos) * plan.period;
    let due = (shown + plan.period + held + plan.transit) as u32;
    let seed = frame as u8;
    let (codec, payloads, ticks) = match plan.content {
        VideoContent::Mjpeg(packing) => {
            let packing = JpegPacking {
                type_specific: if plan.fields {
                    1 + (frame % 2) as u8
                } else {
                    0
                },
                ..packing
            };
            (Codec::Mjpeg, mjpeg_payloads(&packing, seed), None)
        }
        VideoContent::H264 {
            shape,
            packing,
            idr_every,
            sets_each_idr,
            idr_octets,
            picture_octets,
        } => {
            let idr = frame.is_multiple_of(idr_every.max(1));
            let mut units = Vec::new();
            if idr && (sets_each_idr || frame == 0) {
                units.push(sps_nal(&shape));
                units.push(pps_nal());
            }
            let octets = if idr { idr_octets } else { picture_octets };
            let picture = match (idr, is_b) {
                (true, _) => Picture::Idr,
                (false, true) => Picture::B,
                (false, false) => Picture::P,
            };
            let slices = plan.slices.max(1);
            let macroblocks =
                u32::from(shape.size.0).div_ceil(16) * u32::from(shape.size.1).div_ceil(16);
            units.extend((0..slices).map(|slice| {
                let first = slice * (macroblocks / slices);
                picture_slice(picture, first, octets / slices as usize, seed)
            }));
            let elapsed = place as Nanos * plan.period;
            let ticks = (elapsed * Nanos::from(H264_CLOCK) / 1_000_000_000) as u32;
            (
                Codec::H264,
                h264_payloads(&units, plan.room, packing),
                Some(ticks),
            )
        }
    };
    let last = payloads.len().saturating_sub(1);
    payloads
        .iter()
        .enumerate()
        .map(|(index, payload)| {
            let end = index == last;
            let timestamp = match codec {
                Codec::Mjpeg => end.then_some(due),
                Codec::H264 => packet(payload)
                    .is_some_and(|packet| packet.ends_nal)
                    .then_some(due),
            };
            (
                index as Nanos * plan.spacing,
                cvf_avtpdu(
                    codec,
                    plan.stream_id,
                    index as u8,
                    timestamp,
                    ticks,
                    end,
                    payload,
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: u64 = 0x0200_5e10_0001_0001;

    /// A stream of `frames` MJPEG frames as a good talker sends them, one
    /// AVTPDU each Class B interval, due a frame period and the max
    /// transit time after each frame's start.
    fn mjpeg_stream(packing: &JpegPacking, frames: usize, period: Nanos) -> Vec<(Nanos, Vec<u8>)> {
        let mut out = Vec::new();
        let mut sequence = 0u8;
        for frame in 0..frames {
            let start = frame as Nanos * period;
            let payloads = mjpeg_payloads(packing, frame as u8);
            let last = payloads.len() - 1;
            let due = (start + period + CLASS_B_TRANSIT) as u32;
            for (index, payload) in payloads.iter().enumerate() {
                let time = start + index as Nanos * CLASS_B_INTERVAL;
                let end = index == last;
                out.push((
                    time,
                    cvf_avtpdu(
                        Codec::Mjpeg,
                        STREAM,
                        sequence,
                        end.then_some(due),
                        None,
                        end,
                        payload,
                    ),
                ));
                sequence = sequence.wrapping_add(1);
            }
        }
        out
    }

    fn borrowed(stream: &[(Nanos, Vec<u8>)]) -> Vec<(Nanos, &[u8])> {
        stream
            .iter()
            .map(|(time, pdu)| (*time, pdu.as_slice()))
            .collect()
    }

    #[test]
    fn a_good_mjpeg_stream_checks_clean() {
        let packing = JpegPacking::new(20_000);
        let stream = mjpeg_stream(&packing, 4, FASTEST_PERIOD);
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.codecs, [CodecName::Mjpeg].into());
        assert_eq!(report.frames.len(), 4);
        assert!(report.frames.iter().all(|frame| frame.marked));
        assert_eq!(report.largest_avtpdu, MOST_AVTPDU);
        for problems in [
            &report.oversize,
            &report.fragmentation,
            &report.timestamps,
            &report.tables,
            &report.interlaced,
        ] {
            assert!(problems.is_empty(), "{problems:?}");
        }
        assert_eq!(report.mjpeg_kinds, [1].into());
        assert_eq!(report.mjpeg_sizes, [SIZE_720P].into());
        assert_eq!(report.frame_period(), Some(FASTEST_PERIOD));
        let pacing = pacing(&stream.iter().map(|(time, _)| *time).collect::<Vec<_>>(), 1);
        assert!(pacing.most_in_window <= pacing.allowed, "{pacing:?}");
    }

    #[test]
    fn broken_mjpeg_frames_are_caught() {
        // No tables, and a Length of 0.
        for (q, empty_tables) in [(50, false), (255, true)] {
            let packing = JpegPacking {
                q,
                empty_tables,
                ..JpegPacking::new(5_000)
            };
            let report = check_video(&borrowed(&mjpeg_stream(&packing, 2, FASTEST_PERIOD)));
            assert_eq!(report.tables.len(), 2, "Q {q}");
            assert!(report.fragmentation.is_empty());
        }
        // tv in every AVTPDU, fragments out of order, no M bit.
        let packing = JpegPacking::new(5_000);
        let mut stream = mjpeg_stream(&packing, 2, FASTEST_PERIOD);
        stream[0].1[1] |= 0x01;
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.timestamps.len(), 1);
        stream.swap(1, 2);
        let report = check_video(&borrowed(&stream));
        assert!(!report.fragmentation.is_empty());
        let mut stream = mjpeg_stream(&packing, 2, FASTEST_PERIOD);
        let last = stream
            .iter()
            .position(|(_, pdu)| pdu[22] & 0x10 != 0)
            .unwrap();
        stream[last].1[22] &= !0x10;
        let report = check_video(&borrowed(&stream));
        assert!(!report.fragmentation.is_empty());
        assert!(!report.timestamps.is_empty());
        // Too large, interlaced, a restart type.
        let packing = JpegPacking {
            room: 1600,
            type_specific: 1,
            kind: 65,
            ..JpegPacking::new(5_000)
        };
        let report = check_video(&borrowed(&mjpeg_stream(&packing, 1, FASTEST_PERIOD)));
        assert!(!report.oversize.is_empty());
        assert_eq!(report.interlaced.len(), 1);
        assert_eq!(report.mjpeg_kinds, [65].into());
        assert!(report.fragmentation.is_empty());
    }

    #[test]
    fn avb_streams_packer_checks_clean() {
        // A JPEG as avb-stream packs it: its type, size and tables read
        // back.
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xdb, 0, 132, 0];
        jpeg.extend([16u8; 64]);
        jpeg.push(1);
        jpeg.extend([17u8; 64]);
        jpeg.extend([0xff, 0xc0, 0, 17, 8, 0x02, 0xd0, 0x05, 0x00, 3]);
        jpeg.extend([1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        jpeg.extend([0xff, 0xda, 0, 12, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
        jpeg.extend((0..9000).map(|place| (place % 250) as u8 + 1));
        jpeg.extend([0xff, 0xd9]);
        let payloads = cvf::jpeg::packetize(&jpeg, MOST_AVTPDU - HEADER).unwrap();
        let last = payloads.len() - 1;
        let stream: Vec<(Nanos, Vec<u8>)> = payloads
            .iter()
            .enumerate()
            .map(|(index, payload)| {
                let end = index == last;
                (
                    index as Nanos * CLASS_B_INTERVAL,
                    cvf_avtpdu(
                        Codec::Mjpeg,
                        STREAM,
                        index as u8,
                        end.then_some(9),
                        None,
                        end,
                        payload,
                    ),
                )
            })
            .collect();
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.frames.len(), 1);
        assert!(
            report.fragmentation.is_empty(),
            "{:?}",
            report.fragmentation
        );
        assert!(report.tables.is_empty());
        assert_eq!(report.mjpeg_kinds, [1].into());
        assert_eq!(report.mjpeg_sizes, [SIZE_720P].into());
    }

    /// An H.264 stream: an IDR picture with its parameter sets every
    /// `idr_every` frames, the rest P pictures.
    fn h264_stream(
        shape: &SpsShape,
        packing: H264Packing,
        frames: usize,
        idr_every: usize,
        sets_each_idr: bool,
    ) -> Vec<(Nanos, Vec<u8>)> {
        let mut out = Vec::new();
        let mut sequence = 0u8;
        for frame in 0..frames {
            let start = frame as Nanos * FASTEST_PERIOD;
            let idr = frame % idr_every == 0;
            let mut units = Vec::new();
            if idr && (sets_each_idr || frame == 0) {
                units.push(sps_nal(shape));
                units.push(pps_nal());
            }
            units.push(slice_nal(idr, if idr { 6000 } else { 1500 }, frame as u8));
            let payloads = h264_payloads(&units, MOST_AVTPDU - HEADER - 4, packing);
            let ticks = (frame as u32) * 3000;
            let due = (start + FASTEST_PERIOD + CLASS_B_TRANSIT) as u32;
            let last = payloads.len() - 1;
            for (index, payload) in payloads.iter().enumerate() {
                let ends_nal = packet(payload).is_some_and(|packet| packet.ends_nal);
                out.push((
                    start + index as Nanos * CLASS_B_INTERVAL,
                    cvf_avtpdu(
                        Codec::H264,
                        STREAM,
                        sequence,
                        ends_nal.then_some(due),
                        Some(ticks),
                        index == last,
                        payload,
                    ),
                ));
                sequence = sequence.wrapping_add(1);
            }
        }
        out
    }

    #[test]
    fn a_good_h264_stream_checks_clean() {
        for packing in [H264Packing::SingleAndFuA, H264Packing::StapA] {
            let stream = h264_stream(&SpsShape::new(), packing, 60, 30, true);
            let report = check_video(&borrowed(&stream));
            assert_eq!(report.frames.len(), 60);
            for problems in [
                &report.oversize,
                &report.fragmentation,
                &report.timestamps,
                &report.forbidden_packets,
                &report.without_ptv,
                &report.idr_without_parameter_sets,
            ] {
                assert!(problems.is_empty(), "{packing:?}: {problems:?}");
            }
            assert_eq!(report.sps.len(), 1);
            let sps = report.sps[0];
            assert!(sps.is_constrained_baseline() && sps.level_at_most_4() && sps.is_420_8_bit());
            assert_eq!(sps.size(), (1280, 720));
            assert_eq!(sps.colour, Some((1, 1, 1)));
            assert_eq!(sps.full_range, Some(false));
            assert_eq!(report.frame_period(), Some(FASTEST_PERIOD));
            assert_eq!(report.longest_idr_gap(), Some(1_000_000_000));
        }
    }

    #[test]
    fn broken_h264_streams_are_caught() {
        // Parameter sets only once, and an IDR picture every 2 s.
        let stream = h264_stream(&SpsShape::new(), H264Packing::SingleAndFuA, 70, 60, false);
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.idr_without_parameter_sets.len(), 1);
        assert_eq!(report.longest_idr_gap(), Some(2_000_000_000));
        // STAP-B, an interleaved mode packet.
        let stream = h264_stream(&SpsShape::new(), H264Packing::StapB, 2, 1, true);
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.forbidden_packets.len(), 2);
        assert!(report.idr_without_parameter_sets.is_empty());
        // No ptv: only that is wrong.
        let mut stream = h264_stream(&SpsShape::new(), H264Packing::SingleAndFuA, 2, 1, true);
        for (_, pdu) in stream.iter_mut().filter(|(_, pdu)| pdu[22] & 0x10 == 0) {
            pdu[22] &= !0x20;
        }
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.without_ptv.len(), 8.min(stream.len() - 2));
        assert!(
            report.fragmentation.is_empty(),
            "{:?}",
            report.fragmentation
        );
        assert!(report.idr_without_parameter_sets.is_empty());
        assert_eq!(report.frames.len(), 2);
        // A misplaced M bit: only that is wrong.
        let mut stream = h264_stream(&SpsShape::new(), H264Packing::SingleAndFuA, 2, 1, true);
        stream[0].1[22] |= 0x10;
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.fragmentation.len(), 1);
        assert!(report.idr_without_parameter_sets.is_empty());
        assert_eq!(report.frames.len(), 2);
    }

    #[test]
    fn a_capture_that_starts_inside_an_access_unit_is_not_blamed() {
        // The capture misses the first AVTPDU, the SPS before the first
        // IDR picture; the next IDR picture has its parameter sets.
        let stream = h264_stream(&SpsShape::new(), H264Packing::SingleAndFuA, 40, 30, true);
        let report = check_video(&borrowed(&stream[1..]));
        assert!(report.idr_without_parameter_sets.is_empty());
        assert!(report.frames.iter().filter(|frame| frame.idr).count() >= 1);
    }

    #[test]
    fn sequence_parameter_sets_read_back() {
        let high = SpsShape {
            profile_idc: 100,
            constraints: 0,
            level_idc: 42,
            size: SIZE_1080P,
            colour: false,
            full_range: true,
            progressive: false,
            ..SpsShape::new()
        };
        let sps = Sps::parse(&sps_nal(&high)).unwrap();
        assert!(!sps.is_constrained_baseline());
        assert!(!sps.level_at_most_4());
        assert!(sps.is_420_8_bit());
        assert!(!sps.frame_mbs_only);
        assert_eq!(sps.size(), (1920, 1080));
        assert!(!sps.describes_colour());
        assert_eq!(sps.full_range, Some(true));
        let bare = SpsShape {
            colour: false,
            ..SpsShape::new()
        };
        assert_eq!(Sps::parse(&sps_nal(&bare)).unwrap().full_range, None);
        let sps = Sps::parse(&sps_nal(&SpsShape {
            size: SIZE_1080P,
            ..SpsShape::new()
        }))
        .unwrap();
        assert_eq!(sps.size(), (1920, 1080));
        assert!(sps.frame_mbs_only);
        // A camera's: Constrained Baseline 3.1, 1280 × 720, as x264 writes
        // it.
        let camera = [
            0x67, 0x42, 0xc0, 0x1f, 0xda, 0x01, 0x40, 0x16, 0xec, 0x04, 0x40, 0x00, 0x00, 0x03,
            0x00, 0x40, 0x00, 0x00, 0x0f, 0x03, 0xc6, 0x0c, 0xa8,
        ];
        let sps = Sps::parse(&camera).unwrap();
        assert!(sps.is_constrained_baseline());
        assert_eq!((sps.profile_idc, sps.level_idc), (66, 31));
        assert_eq!(sps.size(), (1280, 720));
        assert!(sps.square_pixels());
        assert_eq!(sps.macroblocks, (80, 45));
        assert_eq!(sps.rest.timing, Some((1, 60)));
        assert_eq!(sps.rest.frame_rate(), Some(30.0));
        assert_eq!(sps.rest.nal_hrd, None);
        assert_eq!(sps.rest.max_num_reorder_frames, Some(0));
        assert!(Sps::parse(&[0x68, 1, 2]).is_none());
    }

    #[test]
    fn the_sample_aspect_ratio_reads_back() {
        let read = |sample_aspect, colour| {
            Sps::parse(&sps_nal(&SpsShape {
                sample_aspect,
                colour,
                ..SpsShape::new()
            }))
            .unwrap()
        };
        assert_eq!(read(None, true).sample_aspect, None);
        assert_eq!(read(Some((1, 1)), true).sample_aspect, Some((1, 1)));
        assert!(read(Some((1, 1)), false).square_pixels());
        let anamorphic = read(Some((4, 3)), true);
        assert_eq!(anamorphic.sample_aspect, Some((4, 3)));
        assert!(!anamorphic.square_pixels());
        assert_eq!(anamorphic.colour, Some((1, 1, 1)));
        let extended = read(Some((5, 7)), false);
        assert_eq!(extended.sample_aspect, Some((5, 7)));
        assert_eq!(extended.colour, None);
    }

    #[test]
    fn the_rest_of_the_vui_reads_back() {
        let hrd = Hrd {
            bit_rate: 60_000_000,
            buffer: 30_000_000,
        };
        let shape = SpsShape {
            profile_idc: HIGH,
            constraints: 0,
            level_idc: 60,
            size: (7680, 4320),
            frame_rate: Some(30),
            hrd: Some(hrd),
            reorder_frames: Some(1),
            ..SpsShape::new()
        };
        let whole = sps_nal(&shape);
        let sps = Sps::parse(&whole).unwrap();
        assert!(sps.is_main_or_high());
        assert_eq!(sps.size(), (7680, 4320));
        assert_eq!(sps.macroblocks, (480, 270));
        assert_eq!(sps.colour, Some((1, 1, 1)));
        assert_eq!(sps.rest.frame_rate(), Some(30.0));
        assert_eq!(sps.rest.nal_hrd, Some(hrd));
        assert_eq!(sps.rest.vcl_hrd, None);
        assert_eq!(sps.rest.max_num_reorder_frames, Some(1));
        // Cut off in its HRD parameters, it keeps what came before.
        let cut = Sps::parse(&whole[..whole.len() - 9]).unwrap();
        assert_eq!(cut.colour, Some((1, 1, 1)));
        assert_eq!(cut.rest.max_num_reorder_frames, None);
        let coded = Sps::parse(&sps_nal(&SpsShape {
            size: SIZE_1080P,
            ..SpsShape::new()
        }));
        assert_eq!(coded.unwrap().macroblocks, (120, 68));
    }

    #[test]
    fn main_and_high_are_told_from_constrained_baseline() {
        let read = |profile_idc, constraints| {
            let shape = SpsShape {
                profile_idc,
                constraints,
                ..SpsShape::new()
            };
            Sps::parse(&sps_nal(&shape)).unwrap().is_main_or_high()
        };
        assert!(read(HIGH, 0) && read(MAIN, 0) && read(MAIN, 0x40));
        assert!(!read(66, 0xc0) && !read(MAIN, 0xc0) && !read(88, 0));
    }

    #[test]
    fn b_pictures_are_seen_and_leave_the_frame_period_alone() {
        let plan = VideoPlan {
            slices: 3,
            b_pictures: true,
            // The presentation times wrap within it.
            offset: 4_200_000_000,
            ..VideoPlan::h264(STREAM)
        };
        let report = check_video(&borrowed(&video_stream(&plan)));
        assert_eq!(report.frames.len(), 30);
        assert_eq!(report.slice_types, [5, 6, 7].into());
        assert_eq!(report.b_pictures, 14);
        assert_eq!(report.frame_period(), Some(FASTEST_PERIOD));
        assert!(report.timestamps.is_empty() && report.fragmentation.is_empty());
        let mut untimed = report.clone();
        for frame in &mut untimed.frames {
            frame.presentation = None;
        }
        assert_eq!(untimed.frame_period(), Some(FASTEST_PERIOD));
        let in_order = check_video(&borrowed(&video_stream(&VideoPlan::h264(STREAM))));
        assert_eq!(in_order.slice_types, [5, 7].into());
        assert_eq!(in_order.b_pictures, 0);
    }

    #[test]
    fn a_long_stream_keeps_its_frame_period() {
        let stream = h264_stream(&SpsShape::new(), H264Packing::SingleAndFuA, 300, 30, true);
        let report = check_video(&borrowed(&stream));
        assert_eq!(report.frame_period(), Some(FASTEST_PERIOD));
    }

    #[test]
    fn the_octets_of_nal_units_are_counted() {
        for packing in [H264Packing::SingleAndFuA, H264Packing::StapA] {
            let report = check_video(&borrowed(&h264_stream(
                &SpsShape::new(),
                packing,
                2,
                30,
                true,
            )));
            let counted: usize = report.nal_octets.iter().map(|(_, octets)| octets).sum();
            let sets = sps_nal(&SpsShape::new()).len() + pps_nal().len();
            assert_eq!(counted, 6000 + 1500 + sets, "{packing:?}");
        }
    }

    #[test]
    fn made_up_streams_check_clean() {
        for plan in [VideoPlan::mjpeg(STREAM), VideoPlan::h264(STREAM)] {
            let stream = video_stream(&plan);
            let report = check_video(&borrowed(&stream));
            assert_eq!(report.frames.len(), 30);
            for problems in [
                &report.oversize,
                &report.fragmentation,
                &report.timestamps,
                &report.tables,
                &report.forbidden_packets,
                &report.without_ptv,
                &report.idr_without_parameter_sets,
            ] {
                assert!(problems.is_empty(), "{plan:?}: {problems:?}");
            }
            assert_eq!(report.frame_period(), Some(FASTEST_PERIOD));
            let paced = pacing(&report.arrivals, 1);
            assert!(paced.most_in_window <= paced.allowed);
        }
        let fields = video_stream(&VideoPlan {
            fields: true,
            ..VideoPlan::mjpeg(STREAM)
        });
        assert_eq!(check_video(&borrowed(&fields)).interlaced.len(), 8);
    }

    #[test]
    fn pacing_finds_bursts() {
        let paced: Vec<Nanos> = (0..100).map(|index| index * CLASS_B_INTERVAL).collect();
        let result = pacing(&paced, 1);
        assert_eq!(result.most_in_window, PACING_WINDOW);
        assert!(result.most_in_window <= result.allowed);
        let burst: Vec<Nanos> = (0..100).map(|index| index * 12_000).collect();
        let result = pacing(&burst, 1);
        assert!(result.most_in_window > result.allowed, "{result:?}");
        assert_eq!(frame_budget(FASTEST_PERIOD, 1500, 1), 133 * 1500);
    }

    #[test]
    fn stream_formats_read_back() {
        let format = mjpeg_stream_format(65, SIZE_1080P);
        assert_eq!(
            mjpeg_format(format),
            Some(MjpegFormat {
                kind: 65,
                width: 1920,
                height: 1080,
                progressive: true
            })
        );
        assert!(is_h264(h264_stream_format()));
        assert!(!is_h264(format));
        assert_eq!(size_name(SIZE_720P), "720p");
    }
}
