//! Audio streams as the Basic and Extended Audio profiles have them: what
//! a list of stream formats offers (AAF at which rates, SR classes and
//! stream sizes), and checks on what a talker sends, AAF, AM824 and CRF
//! frames, as pure functions over the frames the tester captured.
//!
//! An audio stream sends one frame each class interval: 125 µs in SR
//! Class A, 250 µs in Class B, so a frame holds a sixth or a twelfth of a
//! millisecond's samples at 48 kHz, and more at 96 and 192 kHz.

use std::collections::BTreeSet;

use atdecc::stream_format::{FormatKind, StreamFormat, nsr_hertz};
use avb_stream::{aaf, am824, crf};

use crate::{Nanos, Received, SrClass};

/// The most octets an AVTPDU may have, to fit one Ethernet frame.
pub const MOST_AVTPDU: usize = 1500;

/// The stream sizes of the Basic Audio Profile's table, in channels.
pub const STREAM_SIZES: [u16; 4] = [2, 8, 16, 32];

/// The Basic Audio Profile's rate, and the Extended Audio Profile's.
pub const BASIC_RATE: u32 = 48_000;
pub const EXTENDED_RATES: [u32; 2] = [96_000, 192_000];

/// Frames a second in each SR class.
pub fn frames_per_second(class: SrClass) -> u32 {
    match class {
        SrClass::A => 8000,
        SrClass::B | SrClass::C => 4000,
    }
}

/// The samples a frame carries at `rate` in `class`: 6 at 48 kHz in Class
/// A, 12 in Class B.
pub fn samples_per_frame(rate: u32, class: SrClass) -> u32 {
    rate / frames_per_second(class)
}

/// The class interval, in nanoseconds: 125 µs for A, 250 µs for B.
pub fn class_interval(class: SrClass) -> Nanos {
    1_000_000_000 / Nanos::from(frames_per_second(class))
}

/// "Class A", for messages.
pub fn class_name(class: SrClass) -> &'static str {
    match class {
        SrClass::A => "Class A",
        SrClass::B => "Class B",
        SrClass::C => "Class C",
    }
}

/// "48 kHz", for messages.
pub fn rate_name(rate: u32) -> String {
    format!("{} kHz", rate / 1000)
}

/// An AAF stream format's fields that the audio profiles name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AafFormat {
    pub format: StreamFormat,
    pub rate: u32,
    pub sample_format: u8,
    pub bit_depth: u8,
    pub channels: u16,
    /// The stream may carry fewer channels than `channels`.
    pub up_to: bool,
    pub samples_per_frame: u16,
}

impl AafFormat {
    /// The AAF format `format` describes, at a rate AAF names.
    pub fn of(format: StreamFormat) -> Option<Self> {
        let FormatKind::Aaf(aaf) = format.kind() else {
            return None;
        };
        Some(Self {
            format,
            rate: nsr_hertz(aaf.nsr)?,
            sample_format: aaf.sample_format,
            bit_depth: aaf.bit_depth,
            channels: aaf.channels,
            up_to: aaf.up_to,
            samples_per_frame: aaf.samples_per_frame,
        })
    }

    /// The SR class whose interval its frames take: one frame each 125 µs
    /// is Class A, each 250 µs Class B. None for any other frame rate.
    pub fn class(&self) -> Option<SrClass> {
        let spf = u32::from(self.samples_per_frame);
        [SrClass::A, SrClass::B]
            .into_iter()
            .find(|class| spf > 0 && spf == samples_per_frame(self.rate, *class))
    }

    /// 24-bit samples packed in 32-bit integers, as both audio profiles
    /// require.
    pub fn is_24_in_32(&self) -> bool {
        self.is_at_depth(24)
    }

    /// 32-bit samples in 32-bit integers, as both audio profiles require
    /// beside the 24-bit ones.
    pub fn is_32_bit(&self) -> bool {
        self.is_at_depth(32)
    }

    /// Samples of `bit_depth` bits in 32-bit integers.
    pub fn is_at_depth(&self, bit_depth: u8) -> bool {
        self.sample_format == aaf::sample_format::INT_32 && self.bit_depth == bit_depth
    }

    /// Integer samples, in any packing: 16, 24 or 32 bits.
    pub fn is_integer(&self) -> bool {
        matches!(
            self.sample_format,
            aaf::sample_format::INT_32 | aaf::sample_format::INT_24 | aaf::sample_format::INT_16
        )
    }

    /// Octets of one sample.
    pub fn sample_octets(&self) -> usize {
        match self.sample_format {
            aaf::sample_format::INT_24 => 3,
            aaf::sample_format::INT_16 => 2,
            _ => 4,
        }
    }

    /// Octets of its AVTPDU: the header and a frame's samples.
    pub fn pdu_length(&self) -> usize {
        aaf::HEADER_LEN
            + usize::from(self.channels)
                * usize::from(self.samples_per_frame)
                * self.sample_octets()
    }

    /// Whether a stream in it can carry `channels` channels: it has that
    /// many, or more and may carry fewer.
    pub fn carries(&self, channels: u16) -> bool {
        self.channels == channels || (self.up_to && channels <= self.channels && channels > 0)
    }
}

/// Every AAF format among `formats`, in integer samples.
pub fn aaf_formats(formats: &[StreamFormat]) -> Vec<AafFormat> {
    formats
        .iter()
        .filter_map(|format| AafFormat::of(*format))
        .filter(AafFormat::is_integer)
        .collect()
}

/// The SR classes in which `formats` offer AAF at `rate`.
pub fn classes_at(formats: &[StreamFormat], rate: u32) -> BTreeSet<SrClass> {
    aaf_formats(formats)
        .iter()
        .filter(|format| format.rate == rate)
        .filter_map(AafFormat::class)
        .collect()
}

/// Whether `formats` offer AAF at `rate` in `class` with `channels`
/// channels, in integer samples of any packing.
pub fn offers(formats: &[StreamFormat], rate: u32, class: SrClass, channels: u16) -> bool {
    aaf_formats(formats).iter().any(|format| {
        format.rate == rate && format.class() == Some(class) && format.carries(channels)
    })
}

/// The two bit depths the audio profiles ask for in 32-bit integers.
pub const BIT_DEPTHS: [u8; 2] = [24, 32];

/// Whether `formats` offer AAF at `rate` in `class` with `channels`
/// channels of `bit_depth`-bit samples in 32-bit integers.
pub fn offers_at_depth(
    formats: &[StreamFormat],
    rate: u32,
    class: SrClass,
    channels: u16,
    bit_depth: u8,
) -> bool {
    aaf_formats(formats).iter().any(|format| {
        format.rate == rate
            && format.class() == Some(class)
            && format.is_at_depth(bit_depth)
            && format.carries(channels)
    })
}

/// Which stream sizes and classes `formats` list at `rate` without one of
/// the [`BIT_DEPTHS`], a sentence for each, or that they list no AAF in
/// 32-bit integers there at all.
pub fn bit_depth_problems(formats: &[StreamFormat], rate: u32) -> Vec<String> {
    let listed: Vec<AafFormat> = aaf_formats(formats)
        .into_iter()
        .filter(|format| format.rate == rate)
        .collect();
    if listed.is_empty() {
        return vec![format!("lists no AAF format at {}", rate_name(rate))];
    }
    let sizes: BTreeSet<(SrClass, u16)> = listed
        .iter()
        .filter_map(|format| Some((format.class()?, format.channels)))
        .collect();
    sizes
        .into_iter()
        .flat_map(|size| BIT_DEPTHS.map(|bit_depth| (size, bit_depth)))
        .filter(|((class, channels), bit_depth)| {
            !offers_at_depth(formats, rate, *class, *channels, *bit_depth)
        })
        .map(|((class, channels), bit_depth)| {
            format!(
                "lists {channels} channels in {} at {} without a format of {bit_depth}-bit \
                 samples in 32-bit integers",
                class_name(class),
                rate_name(rate)
            )
        })
        .collect()
}

/// `format`, an AAF one, with samples of `bit_depth` bits.
pub fn at_bit_depth(format: StreamFormat, bit_depth: u8) -> StreamFormat {
    let mut octets = format.0.to_be_bytes();
    octets[3] = bit_depth;
    StreamFormat(u64::from_be_bytes(octets))
}

/// The stream sizes of the table that `formats` offer at `rate` in
/// `class`.
pub fn sizes_at(formats: &[StreamFormat], rate: u32, class: SrClass) -> Vec<u16> {
    STREAM_SIZES
        .into_iter()
        .filter(|size| offers(formats, rate, class, *size))
        .collect()
}

/// Whether a stream of `channels` 24-in-32-bit channels fits one
/// Ethernet frame at `rate` in `class`.
pub fn fits(rate: u32, class: SrClass, channels: u16) -> bool {
    let samples = samples_per_frame(rate, class) as usize;
    aaf::HEADER_LEN + usize::from(channels) * samples * 4 <= MOST_AVTPDU
}

/// The AVTPDUs of one stream among captured frames: those of AVTP subtype
/// `subtype`, and of `stream_id` where it is given, with the time each
/// arrived.
pub fn stream_pdus(
    frames: &[Received],
    subtype: u8,
    stream_id: Option<u64>,
) -> Vec<(Nanos, &[u8])> {
    frames
        .iter()
        .filter(|received| received.frame.ethertype == crate::atdecc::ETHERTYPE)
        .map(|received| (received.time, received.frame.payload.as_slice()))
        .filter(|(_, avtpdu)| avtpdu.first() == Some(&subtype))
        .filter(|(_, avtpdu)| {
            stream_id.is_none_or(|id| {
                avtpdu
                    .get(4..12)
                    .is_some_and(|octets| octets == id.to_be_bytes())
            })
        })
        .collect()
}

/// The stream ID of an AVTPDU.
pub fn stream_id_of(avtpdu: &[u8]) -> Option<u64> {
    Some(u64::from_be_bytes(avtpdu.get(4..12)?.try_into().ok()?))
}

/// The difference of two AVTP timestamps, `later - earlier`, as they
/// wrap every 4.29 s.
pub fn timestamp_difference(later: u32, earlier: u32) -> i64 {
    i64::from(later.wrapping_sub(earlier) as i32)
}

/// How far a stream's frames arrived apart on average, in nanoseconds.
fn mean_interval(times: &[Nanos]) -> Option<f64> {
    let (first, last) = (times.first()?, times.last()?);
    (times.len() > 1).then(|| (last - first) as f64 / (times.len() - 1) as f64)
}

/// One thing a check found wrong in a stream, at the time the frame that
/// showed it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub time: Nanos,
    pub note: String,
}

fn problem(problems: &mut Vec<Problem>, time: Nanos, note: String) {
    // A broken talker breaks every frame alike; the first few say enough.
    if problems.len() < 8 {
        problems.push(Problem { time, note });
    }
}

/// What the tester saw of an AAF stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AafReport {
    /// Frames that decoded as AAF.
    pub frames: usize,
    pub first: Option<Nanos>,
    pub last: Option<Nanos>,
    /// The first frame's header.
    pub header: Option<aaf::Header>,
    /// The samples per channel each frame carried.
    pub samples_per_frame: BTreeSet<u16>,
    /// The channels each frame carried.
    pub channels: BTreeSet<u16>,
    /// The longest AVTPDU, in octets.
    pub largest_avtpdu: usize,
    /// Frames that did not decode, or whose fields disagree with the
    /// expected format or with each other.
    pub problems: Vec<Problem>,
    /// How many frames broke a field of the format.
    pub mismatched: usize,
    pub sequence_gaps: u32,
    /// Frames without a valid timestamp (`tv` clear).
    pub without_timestamp: u32,
    /// Timestamp steps that are off the frame's samples by more than a
    /// microsecond, and the largest error, in nanoseconds.
    pub uneven_timestamps: u32,
    pub worst_timestamp_error: i64,
    /// How far frames arrived apart on average, in nanoseconds.
    pub mean_interval: Option<f64>,
    /// For each channel, whether any of its samples was not zero.
    pub active_channels: Vec<bool>,
}

impl AafReport {
    /// The sample rate of its frames.
    pub fn rate(&self) -> Option<u32> {
        self.header.and_then(|header| nsr_hertz(header.nsr))
    }
}

/// Checks a stream's AAF frames, in the order they arrived, against
/// `expected`, or against the first frame's own fields where no format is
/// given.
pub fn check_aaf(pdus: &[(Nanos, &[u8])], expected: Option<StreamFormat>) -> AafReport {
    let mut report = AafReport::default();
    let expected = expected.and_then(AafFormat::of);
    let mut previous: Option<(u8, Option<u32>, u16)> = None;
    let mut times = Vec::new();
    for (time, avtpdu) in pdus {
        let time = *time;
        report.largest_avtpdu = report.largest_avtpdu.max(avtpdu.len());
        let Some((header, samples)) = aaf::Header::decode(avtpdu) else {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                time,
                format!(
                    "an AAF frame of {} octets that does not decode",
                    avtpdu.len()
                ),
            );
            continue;
        };
        report.frames += 1;
        times.push(time);
        report.first.get_or_insert(time);
        report.last = Some(time);
        let reference = *report.header.get_or_insert(header);
        let octets = match header.sample_format {
            aaf::sample_format::INT_24 => 3,
            aaf::sample_format::INT_16 => 2,
            _ => 4,
        };
        let per_sample_set = usize::from(header.channels.max(1)) * octets;
        let samples_per_frame = samples.len() / per_sample_set;
        if samples.len() % per_sample_set != 0 {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                time,
                format!(
                    "{} octets of samples, not a whole number of {}-channel sample sets",
                    samples.len(),
                    header.channels
                ),
            );
        }
        report
            .samples_per_frame
            .insert(u16::try_from(samples_per_frame).unwrap_or(u16::MAX));
        report.channels.insert(header.channels);
        let wanted = expected.map_or(
            (
                reference.nsr,
                reference.sample_format,
                reference.bit_depth,
                reference.channels,
            ),
            |format| {
                let nsr = match format.format.kind() {
                    FormatKind::Aaf(aaf) => aaf.nsr,
                    _ => 0,
                };
                (nsr, format.sample_format, format.bit_depth, format.channels)
            },
        );
        let got = (
            header.nsr,
            header.sample_format,
            header.bit_depth,
            header.channels,
        );
        let fewer_allowed = expected.is_some_and(|format| format.carries(header.channels));
        if got != wanted
            && !(fewer_allowed && got.0 == wanted.0 && got.1 == wanted.1 && got.2 == wanted.2)
        {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                time,
                format!(
                    "nsr {}, sample format {}, bit depth {}, {} channels, where its format has nsr {}, {}, {} and {}",
                    got.0, got.1, got.2, got.3, wanted.0, wanted.1, wanted.2, wanted.3
                ),
            );
        }
        if let Some(format) = expected
            && samples_per_frame != usize::from(format.samples_per_frame)
        {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                time,
                format!(
                    "{samples_per_frame} samples per channel, where its format has {}",
                    format.samples_per_frame
                ),
            );
        }
        // The samples: which channels carry anything.
        let channels = usize::from(header.channels);
        if report.active_channels.len() < channels {
            report.active_channels.resize(channels, false);
        }
        for (place, sample) in samples.chunks_exact(octets).enumerate() {
            if sample.iter().any(|octet| *octet != 0)
                && let Some(active) = report.active_channels.get_mut(place % channels.max(1))
            {
                *active = true;
            }
        }
        // Sequence numbers and timestamps, from one frame to the next.
        let rate = nsr_hertz(header.nsr).unwrap_or(0);
        if let Some((sequence, timestamp, spf)) = previous {
            let step = header.sequence.wrapping_sub(sequence);
            if step != 1 {
                report.sequence_gaps += 1;
            }
            if let (Some(earlier), Some(later)) = (timestamp, header.timestamp)
                && rate > 0
            {
                let frames = i64::from(step.max(1));
                let wanted = frames * i64::from(spf) * 1_000_000_000 / i64::from(rate);
                let error = (timestamp_difference(later, earlier) - wanted).abs();
                if error > 1_000 {
                    report.uneven_timestamps += 1;
                    report.worst_timestamp_error = report.worst_timestamp_error.max(error);
                }
            }
        }
        if header.timestamp.is_none() {
            report.without_timestamp += 1;
        }
        previous = Some((
            header.sequence,
            header.timestamp,
            u16::try_from(samples_per_frame).unwrap_or(0),
        ));
    }
    report.mean_interval = mean_interval(&times);
    report
}

/// What the tester saw of an IEC 61883-6 AM824 stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Am824Report {
    pub frames: usize,
    pub header: Option<am824::Header>,
    pub largest_avtpdu: usize,
    pub problems: Vec<Problem>,
    pub mismatched: usize,
    pub sequence_gaps: u32,
    /// Frames whose first data block count does not follow on from the
    /// frame before's.
    pub dbc_breaks: u32,
    /// Quadlets that are not multi-bit linear audio.
    pub unlabeled_quadlets: usize,
    pub mean_interval: Option<f64>,
}

/// Checks a stream's AM824 frames against `expected`, or against the
/// first frame's own fields.
pub fn check_am824(pdus: &[(Nanos, &[u8])], expected: Option<StreamFormat>) -> Am824Report {
    let mut report = Am824Report::default();
    let expected = expected.and_then(am824::Layout::of);
    let mut previous: Option<(u8, u8, usize)> = None;
    let mut times = Vec::new();
    for (time, avtpdu) in pdus {
        report.largest_avtpdu = report.largest_avtpdu.max(avtpdu.len());
        let Some((header, data)) = am824::Header::decode(avtpdu) else {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                *time,
                "an IEC 61883-6 frame that does not decode as AM824".to_owned(),
            );
            continue;
        };
        report.frames += 1;
        times.push(*time);
        let reference = *report.header.get_or_insert(header);
        let (sfc, dbs) = expected.map_or((reference.sfc, reference.dbs), |layout| {
            (layout.sfc, u8::try_from(layout.channels).unwrap_or(0))
        });
        if header.sfc != sfc || header.dbs != dbs {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                *time,
                format!(
                    "SFC {} and {} quadlets a block, where its format has {sfc} and {dbs}",
                    header.sfc, header.dbs
                ),
            );
        }
        let blocks = data.len() / (4 * usize::from(header.dbs.max(1)));
        report.unlabeled_quadlets += data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|quadlet| quadlet[0] & 0xfc != 0x40)
            .count();
        if let Some((sequence, dbc, previous_blocks)) = previous {
            if header.sequence.wrapping_sub(sequence) != 1 {
                report.sequence_gaps += 1;
            } else if header.dbc != dbc.wrapping_add(previous_blocks as u8) {
                report.dbc_breaks += 1;
            }
        }
        previous = Some((header.sequence, header.dbc, blocks));
    }
    report.mean_interval = mean_interval(&times);
    report
}

/// What the tester saw of a CRF stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CrfReport {
    pub frames: usize,
    pub header: Option<crf::Header>,
    pub problems: Vec<Problem>,
    pub mismatched: usize,
    pub sequence_gaps: u32,
    /// Frames with `tu` set: timestamps the talker says may be off.
    pub uncertain: u32,
    /// Timestamps that do not follow on from the one before by the
    /// timestamp interval, within a microsecond.
    pub uneven_timestamps: u32,
    pub worst_timestamp_error: i64,
    pub mean_interval: Option<f64>,
}

/// Checks a stream's CRF frames against `expected`, or against the first
/// frame's own fields.
pub fn check_crf(pdus: &[(Nanos, &[u8])], expected: Option<StreamFormat>) -> CrfReport {
    let mut report = CrfReport::default();
    let expected = expected.and_then(crf::Layout::of);
    let mut previous: Option<(u8, u64)> = None;
    let mut times = Vec::new();
    for (time, avtpdu) in pdus {
        let Some((header, timestamps)) = crf::Header::decode(avtpdu) else {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                *time,
                "a CRF frame that does not decode".to_owned(),
            );
            continue;
        };
        report.frames += 1;
        times.push(*time);
        let reference = *report.header.get_or_insert(header);
        let fits = expected.map_or(
            header.base_frequency == reference.base_frequency
                && header.timestamp_interval == reference.timestamp_interval
                && header.crf_type == reference.crf_type,
            |layout| header.matches(&layout),
        );
        if !fits {
            report.mismatched += 1;
            problem(
                &mut report.problems,
                *time,
                format!(
                    "type {}, base frequency {} Hz, a timestamp every {} events, unlike its format",
                    header.crf_type, header.base_frequency, header.timestamp_interval
                ),
            );
        }
        if header.uncertain {
            report.uncertain += 1;
        }
        let step = if header.base_frequency == 0 {
            0.0
        } else {
            1_000_000_000.0 * f64::from(header.timestamp_interval)
                / f64::from(header.base_frequency)
        };
        let stamps: Vec<u64> = timestamps
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| u64::from_be_bytes(*chunk))
            .collect();
        let mut earlier = previous.map(|(_, last)| last);
        if let Some((sequence, _)) = previous
            && header.sequence.wrapping_sub(sequence) != 1
        {
            report.sequence_gaps += 1;
            earlier = None;
        }
        for stamp in &stamps {
            if let Some(before) = earlier {
                let error = ((*stamp as f64 - before as f64) - step).abs() as i64;
                if error > 1_000 {
                    report.uneven_timestamps += 1;
                    report.worst_timestamp_error = report.worst_timestamp_error.max(error);
                }
            }
            earlier = Some(*stamp);
        }
        if let Some(last) = stamps.last() {
            previous = Some((header.sequence, *last));
        }
    }
    report.mean_interval = mean_interval(&times);
    report
}

/// Builds AAF frames for tests and for a talker the tester plays: `count`
/// frames of `format` from sequence 0, a timestamp on each, the first at
/// `first_timestamp`, each channel's samples from `sample`.
pub fn aaf_frames(
    format: StreamFormat,
    stream_id: u64,
    first_timestamp: u32,
    count: usize,
    sample: &dyn Fn(usize, u16) -> i32,
) -> Vec<Vec<u8>> {
    let Some(layout) = aaf::Layout::of(format) else {
        return Vec::new();
    };
    let interval = (1_000_000_000u64 * u64::from(layout.samples_per_frame)
        / u64::from(layout.sample_rate)) as u32;
    (0..count)
        .filter_map(|frame| {
            aaf_pdu(
                format,
                stream_id,
                frame as u8,
                first_timestamp.wrapping_add(interval.wrapping_mul(frame as u32)),
                frame * usize::from(layout.samples_per_frame),
                sample,
            )
        })
        .collect()
}

/// One AAF frame of `format`: its header, and each channel's samples from
/// `sample`, given the place of the sample in the stream, counting from
/// `first_sample`, and the channel from 0. None if `format` is not AAF.
pub fn aaf_pdu(
    format: StreamFormat,
    stream_id: u64,
    sequence: u8,
    timestamp: u32,
    first_sample: usize,
    sample: &dyn Fn(usize, u16) -> i32,
) -> Option<Vec<u8>> {
    let layout = aaf::Layout::of(format)?;
    let header = aaf::Header {
        sequence,
        stream_id,
        timestamp: Some(timestamp),
        media_reset: false,
        nsr: layout.nsr,
        sample_format: layout.sample_format,
        bit_depth: layout.bit_depth,
        channels: layout.channels,
        data_length: layout.data_length() as u16,
    };
    let mut pdu = vec![0; layout.pdu_length()];
    let mut first = [0; aaf::HEADER_LEN];
    header.encode(&mut first);
    pdu[..aaf::HEADER_LEN].copy_from_slice(&first);
    let words: Vec<i32> = (0..usize::from(layout.samples_per_frame))
        .flat_map(|place| (0..layout.channels).map(move |channel| (place, channel)))
        .map(|(place, channel)| sample(first_sample + place, channel))
        .collect();
    aaf::write_words(&words, &layout, &mut pdu[aaf::HEADER_LEN..]);
    Some(pdu)
}

/// The AAF format of 24-bit samples in 32-bit integers at `rate`, one
/// frame each interval of `class`, with `channels` channels.
pub fn aaf_24_in_32(rate: u32, class: SrClass, channels: u16) -> StreamFormat {
    avb_stream::formats::aaf(rate, channels, 24, frames_per_second(class))
}

/// The AAF formats the profiles' tables list at `rate`, in 24-in-32: each
/// stream size of the table that fits one Ethernet frame, in Class A and
/// in Class B.
pub fn table_formats(rate: u32) -> Vec<StreamFormat> {
    let mut formats = Vec::new();
    for class in [SrClass::A, SrClass::B] {
        for size in STREAM_SIZES {
            if fits(rate, class, size) {
                formats.push(aaf_24_in_32(rate, class, size));
            }
        }
    }
    formats
}

/// `formats` with each AAF one at both of the [`BIT_DEPTHS`], the 24-bit
/// one first.
pub fn at_both_depths(formats: Vec<StreamFormat>) -> Vec<StreamFormat> {
    formats
        .into_iter()
        .flat_map(|format| BIT_DEPTHS.map(|bit_depth| at_bit_depth(format, bit_depth)))
        .collect()
}

#[cfg(test)]
mod tests {
    use avb_stream::formats;

    use super::*;

    const STREAM: u64 = 0x0200_5e10_0001_0000;

    /// A tone on the first channel only.
    fn tone(place: usize, channel: u16) -> i32 {
        if channel == 0 {
            ((place % 48) as i32 - 24) << 16
        } else {
            0
        }
    }

    fn timed(frames: &[Vec<u8>], interval: Nanos) -> Vec<(Nanos, &[u8])> {
        frames
            .iter()
            .enumerate()
            .map(|(index, frame)| (index as Nanos * interval, frame.as_slice()))
            .collect()
    }

    #[test]
    fn formats_say_their_class_and_packing() {
        let class_b = AafFormat::of(formats::aaf(48_000, 8, 24, 4000)).unwrap();
        assert_eq!(class_b.class(), Some(SrClass::B));
        assert!(class_b.is_24_in_32());
        assert_eq!(class_b.samples_per_frame, 12);
        assert_eq!(class_b.pdu_length(), 24 + 8 * 12 * 4);
        let class_a = AafFormat::of(formats::aaf(192_000, 2, 32, 8000)).unwrap();
        assert_eq!(class_a.class(), Some(SrClass::A));
        assert!(!class_a.is_24_in_32());
        assert!(class_a.is_32_bit());
        assert!(AafFormat::of(formats::am824(48_000, 8)).is_none());
    }

    #[test]
    fn the_profiles_tables_follow() {
        assert_eq!(samples_per_frame(48_000, SrClass::A), 6);
        assert_eq!(samples_per_frame(192_000, SrClass::B), 48);
        // Largest sizes: 48 kHz A 32 and B 16; 96 kHz A 16 and B 8; 192
        // kHz A 8 and B 2.
        for (rate, class, largest) in [
            (48_000, SrClass::A, 32),
            (48_000, SrClass::B, 16),
            (96_000, SrClass::A, 16),
            (96_000, SrClass::B, 8),
            (192_000, SrClass::A, 8),
            (192_000, SrClass::B, 2),
        ] {
            let sizes: Vec<u16> = STREAM_SIZES
                .into_iter()
                .filter(|size| fits(rate, class, *size))
                .collect();
            assert_eq!(sizes.last(), Some(&largest), "{rate} {class:?}");
        }
        assert_eq!(class_interval(SrClass::B), 250_000);
    }

    #[test]
    fn offered_sizes_and_classes_are_read_from_the_formats() {
        let offered = formats::offered(8, true);
        assert_eq!(
            classes_at(&offered, 48_000),
            [SrClass::A, SrClass::B].into()
        );
        assert_eq!(sizes_at(&offered, 48_000, SrClass::B), vec![2, 8]);
        // An up-to format of 8 channels carries 2 as well.
        let mut up_to = formats::aaf(48_000, 8, 24, 4000);
        up_to.0 |= 0x0080_0000_0000_0000;
        assert_eq!(sizes_at(&[up_to], 48_000, SrClass::B), vec![2, 8]);
        assert!(offers(&[up_to], 48_000, SrClass::B, 6));
        assert!(!offers(&[up_to], 48_000, SrClass::A, 2));
    }

    #[test]
    fn a_size_at_one_bit_depth_only_is_found() {
        let both = at_both_depths(table_formats(BASIC_RATE));
        assert_eq!(both.len(), 14);
        assert!(AafFormat::of(both[1]).unwrap().is_32_bit());
        assert_eq!(both[1], formats::aaf(48_000, 2, 32, 8000));
        assert_eq!(bit_depth_problems(&both, BASIC_RATE), Vec::<String>::new());
        assert_eq!(
            bit_depth_problems(&both[..3], BASIC_RATE),
            [
                "lists 8 channels in Class A at 48 kHz without a format of 32-bit samples in \
                 32-bit integers"
            ]
        );
        assert_eq!(bit_depth_problems(&both, 96_000).len(), 1);
        // One up-to format of 8 channels at 32 bits serves both sizes.
        let mut up_to = formats::aaf(48_000, 8, 32, 4000);
        up_to.0 |= 0x0080_0000_0000_0000;
        let mut listed = vec![up_to];
        listed.extend([2, 8].map(|size| aaf_24_in_32(48_000, SrClass::B, size)));
        assert_eq!(
            bit_depth_problems(&listed, BASIC_RATE),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_good_stream_checks_clean() {
        let format = formats::aaf(48_000, 8, 24, 4000);
        let frames = aaf_frames(format, STREAM, 1_000, 40, &tone);
        let report = check_aaf(&timed(&frames, 250_000), Some(format));
        assert_eq!(report.frames, 40);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.samples_per_frame, [12].into());
        assert_eq!(report.sequence_gaps, 0);
        assert_eq!(report.uneven_timestamps, 0);
        assert_eq!(report.mean_interval, Some(250_000.0));
        assert_eq!(report.largest_avtpdu, 24 + 8 * 12 * 4);
        assert_eq!(report.rate(), Some(48_000));
        assert_eq!(
            report.active_channels,
            vec![true, false, false, false, false, false, false, false]
        );
    }

    #[test]
    fn a_stream_unlike_its_format_is_caught() {
        let format = formats::aaf(48_000, 8, 24, 4000);
        // Sent in Class A frames, 32 bits used, under a Class B format.
        let sent = formats::aaf(48_000, 8, 32, 8000);
        let frames = aaf_frames(sent, STREAM, 0, 10, &tone);
        let report = check_aaf(&timed(&frames, 125_000), Some(format));
        assert_eq!(report.mismatched, 20);
        assert_eq!(report.samples_per_frame, [6].into());
        // Timestamps that skip, and frames lost.
        let mut frames = aaf_frames(format, STREAM, 0, 10, &tone);
        frames[4][12] ^= 0x10;
        frames.remove(7);
        let report = check_aaf(&timed(&frames, 250_000), Some(format));
        assert_eq!(report.sequence_gaps, 1);
        assert_eq!(report.uneven_timestamps, 2);
        // Something else entirely.
        let report = check_aaf(&[(0, &[0x02, 0x00, 1, 2][..])], Some(format));
        assert_eq!((report.frames, report.mismatched), (0, 1));
    }

    #[test]
    fn stream_pdus_pick_one_stream() {
        let format = formats::aaf(48_000, 2, 24, 4000);
        let mine = aaf_frames(format, STREAM, 0, 3, &tone);
        let theirs = aaf_frames(format, STREAM + 1, 0, 2, &tone);
        let received: Vec<Received> = mine
            .iter()
            .chain(&theirs)
            .chain(std::iter::once(&vec![0xfa; 30]))
            .enumerate()
            .map(|(index, payload)| Received {
                frame: crate::Frame {
                    destination: crate::MacAddress([0x91, 0xe0, 0xf0, 0, 0, 1]),
                    source: crate::MacAddress([2, 0, 0, 0, 0, 1]),
                    ethertype: crate::atdecc::ETHERTYPE,
                    payload: payload.clone(),
                },
                time: index as Nanos,
            })
            .collect();
        assert_eq!(stream_pdus(&received, aaf::SUBTYPE, Some(STREAM)).len(), 3);
        assert_eq!(stream_pdus(&received, aaf::SUBTYPE, None).len(), 5);
        assert_eq!(stream_id_of(&mine[0]), Some(STREAM));
    }

    #[test]
    fn am824_frames_check() {
        let format = formats::am824(48_000, 8);
        let layout = am824::Layout::of(format).unwrap();
        let frames: Vec<Vec<u8>> = (0..6u8)
            .map(|frame| {
                let header = am824::Header {
                    sequence: frame,
                    stream_id: STREAM,
                    timestamp: Some(u32::from(frame) * 125_000),
                    media_reset: false,
                    dbs: 8,
                    sfc: layout.sfc,
                    // Frame 4 skips its blocks' count.
                    dbc: frame.wrapping_mul(6) + if frame == 4 { 1 } else { 0 },
                    data_length: layout.data_length() as u16,
                };
                let mut pdu = vec![0; layout.pdu_length()];
                let mut first = [0; am824::HEADER_LEN + am824::CIP_LEN];
                header.encode(&mut first);
                pdu[..first.len()].copy_from_slice(&first);
                am824::write_words(&[0; 48], &mut pdu[first.len()..]);
                pdu
            })
            .collect();
        let report = check_am824(&timed(&frames, 125_000), Some(format));
        assert_eq!(report.frames, 6);
        assert_eq!(report.mismatched, 0);
        assert_eq!(report.dbc_breaks, 2);
        assert_eq!(report.unlabeled_quadlets, 0);
        let report = check_am824(&timed(&frames, 125_000), Some(formats::am824(96_000, 8)));
        assert_eq!(report.mismatched, 6);
    }

    #[test]
    fn crf_frames_check() {
        // 48 kHz, a timestamp every 96 samples, one a frame.
        let format = StreamFormat(0x0410_6001_0000_bb80);
        let layout = crf::Layout::of(format).unwrap();
        let frames: Vec<Vec<u8>> = (0..5u8)
            .map(|frame| {
                let mut pdu = vec![0; layout.pdu_length()];
                let mut header = [0; crf::HEADER_LEN];
                let mut fields = crf::Header::of(&layout, frame, STREAM, false);
                fields.uncertain = frame == 3;
                fields.encode(&mut header);
                pdu[..crf::HEADER_LEN].copy_from_slice(&header);
                // Frame 2 is 5 µs late.
                let late = if frame == 2 { 5_000 } else { 0 };
                crf::write_timestamps(
                    1_000_000 + i64::from(frame) * 2_000_000 + late,
                    &layout,
                    &mut pdu[crf::HEADER_LEN..],
                );
                pdu
            })
            .collect();
        let report = check_crf(&timed(&frames, 2_000_000), Some(format));
        assert_eq!(report.frames, 5);
        assert_eq!(report.mismatched, 0);
        assert_eq!(report.uncertain, 1);
        assert_eq!(report.uneven_timestamps, 2);
        assert_eq!(report.worst_timestamp_error, 5_000);
        assert_eq!(report.mean_interval, Some(2_000_000.0));
    }
}
