//! Raw video (RVF, IEEE 1722-2016 Clause 12) as the Basic Video Profile
//! sends it: each line on its own, split into the fewest AVTPDUs that fit,
//! all of one size, with a presentation time in each line's first.
//!
//! [`RawFormat`] is an RVF stream format, and gives the split, the AVTPDU
//! size and the reservation. [`RawCheck`] takes AVTPDUs one at a time and
//! keeps what it found, not the pictures. [`raw_avtpdu`] makes them, good
//! or broken, for the tester's own talker and for the simulated DUT.

use atdecc::stream_format::StreamFormat;

use crate::media_audio::{Problem, timestamp_difference};
use crate::media_video::size_name;
use crate::raw_samples::{self, BitOrder};
use crate::srp::class_intervals;
use crate::{MICROSECOND, Nanos, SECOND, SrClass};

/// The RVF AVTP subtype.
pub const SUBTYPE: u8 = 0x07;

/// Octets of the RVF header, through the raw header.
pub const HEADER: usize = 32;

/// The raw header's octets, which `stream_data_length` counts.
const RAW_HEADER: usize = 8;

/// The most octets of video in an AVTPDU.
pub const MOST_PAYLOAD: usize = 1468;

/// How much before its AVTPDU leaves, plus the max transit time, a line's
/// presentation time may be, and how much after.
pub const MOST_EARLY: Nanos = 250 * MICROSECOND;
pub const MOST_LATE: Nanos = 20 * MICROSECOND;

/// Ethernet's octets around each AVTPDU, with a VLAN tag, the preamble and
/// the gap.
const OVERHEAD: usize = 42;

/// The bits a second that streams may reserve on a link of `link_mbps`:
/// 75 % of it.
pub fn most_reserved(link_mbps: u32) -> u64 {
    u64::from(link_mbps) * 750_000
}

/// The bits a second that a TSpec of `max_frame_size` and
/// `max_interval_frames` reserves in `class`.
pub fn reserved_bits_per_second(
    max_frame_size: u16,
    max_interval_frames: u16,
    class: SrClass,
) -> u64 {
    let frame = u64::from(max_frame_size) + OVERHEAD as u64;
    frame * 8 * u64::from(max_interval_frames) * u64::from(class_intervals(class))
}

/// `pixel_depth` codes (IEEE 1722-2016, Table 40).
pub mod depth {
    pub const BITS_8: u8 = 0x1;
    pub const BITS_10: u8 = 0x2;
    pub const USER: u8 = 0xf;
}

/// `pixel_format` codes (Table 41).
pub mod sampling {
    pub const YUV420: u8 = 0x2;
    pub const YUV422: u8 = 0x3;
    pub const YUV444: u8 = 0x4;
    pub const USER: u8 = 0xf;
}

/// `colorspace` codes (Table 43).
pub mod color {
    pub const SRGB: u8 = 0x2;
    pub const BT709: u8 = 0x8;
    pub const BT2020: u8 = 0x9;
    pub const USER: u8 = 0xf;
}

/// `frame_rate` codes and their frames per second (Table 42), from the
/// slowest.
pub const FRAME_RATES: [(u8, u32); 20] = [
    (0x01, 1),
    (0x02, 2),
    (0x03, 5),
    (0x10, 10),
    (0x11, 15),
    (0x12, 20),
    (0x13, 24),
    (0x14, 25),
    (0x15, 30),
    (0x16, 48),
    (0x17, 50),
    (0x18, 60),
    (0x19, 72),
    (0x1a, 85),
    (0x30, 100),
    (0x31, 120),
    (0x32, 150),
    (0x33, 200),
    (0x34, 240),
    (0x35, 300),
];

/// The frame rates of the raw video that every talker and listener share,
/// without the pull-down (Basic Video, §2).
pub const SHARED_RATES: [u32; 3] = [24, 25, 30];

/// The `frame_rate` code for `frames_per_second`.
pub fn rate_code(frames_per_second: u32) -> Option<u8> {
    FRAME_RATES
        .iter()
        .find(|(_, rate)| *rate == frames_per_second)
        .map(|(code, _)| *code)
}

/// What an RVF stream format says (Annex I.2.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawFormat {
    /// The rate is the nominal one × 1000 / 1001.
    pub pulled_down: bool,
    pub interlaced: bool,
    pub color_space: u8,
    pub pixel_depth: u8,
    pub pixel_format: u8,
    /// The `frame_rate` code.
    pub frame_rate: u8,
    pub width: u16,
    pub height: u16,
}

impl RawFormat {
    /// The Basic Video Profile's format, progressive 8-bit 4:2:2 in
    /// BT.709, at `size` and a rate Table 42 has.
    pub fn basic(size: (u16, u16), frames_per_second: u32) -> Option<Self> {
        Some(Self {
            pulled_down: false,
            interlaced: false,
            color_space: color::BT709,
            pixel_depth: depth::BITS_8,
            pixel_format: sampling::YUV422,
            frame_rate: rate_code(frames_per_second)?,
            width: size.0,
            height: size.1,
        })
    }

    /// `format` read as RVF, `None` for any other.
    pub fn of(format: StreamFormat) -> Option<Self> {
        let octets = format.0.to_be_bytes();
        (octets[0] == SUBTYPE).then(|| Self {
            pulled_down: octets[1] & 0x20 != 0,
            interlaced: octets[1] & 0x10 != 0,
            color_space: octets[1] & 0x0f,
            pixel_depth: octets[2] >> 4,
            pixel_format: octets[2] & 0x0f,
            frame_rate: octets[3],
            width: u16::from_be_bytes([octets[4], octets[5]]),
            height: u16::from_be_bytes([octets[6], octets[7]]),
        })
    }

    pub fn stream_format(&self) -> StreamFormat {
        let [width_high, width_low] = self.width.to_be_bytes();
        let [height_high, height_low] = self.height.to_be_bytes();
        StreamFormat(u64::from_be_bytes([
            SUBTYPE,
            u8::from(self.pulled_down) << 5
                | u8::from(self.interlaced) << 4
                | (self.color_space & 0x0f),
            self.pixel_depth << 4 | (self.pixel_format & 0x0f),
            self.frame_rate,
            width_high,
            width_low,
            height_high,
            height_low,
        ]))
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Its nominal frames per second, `None` for a user-defined or
    /// reserved code.
    pub fn nominal_rate(&self) -> Option<u32> {
        FRAME_RATES
            .iter()
            .find(|(code, _)| *code == self.frame_rate)
            .map(|(_, rate)| *rate)
    }

    /// Whether it has one of the [`SHARED_RATES`], without the pull-down.
    pub fn has_shared_rate(&self) -> bool {
        !self.pulled_down
            && self
                .nominal_rate()
                .is_some_and(|rate| SHARED_RATES.contains(&rate))
    }

    /// The time `frames` of its frames take.
    pub fn frames_time(&self, frames: usize) -> Option<Nanos> {
        let rate = Nanos::from(self.nominal_rate()?);
        let (numerator, denominator) = if self.pulled_down {
            (1001, 1000)
        } else {
            (1, 1)
        };
        Some(frames as Nanos * SECOND * numerator / (rate * denominator))
    }

    /// Whether its pictures are the Basic Video Profile's: progressive
    /// 8-bit 4:2:2 in BT.709.
    pub fn is_basic(&self) -> bool {
        !self.interlaced
            && self.pixel_depth == depth::BITS_8
            && self.pixel_format == sampling::YUV422
            && self.color_space == color::BT709
    }

    /// The pixels and octets of its smallest whole group, for 4:2:2 and
    /// 4:4:4 in 8 and 10 bits.
    pub fn pixel_group(&self) -> Option<(usize, usize)> {
        match (self.pixel_format, self.pixel_depth) {
            (sampling::YUV422, depth::BITS_8) => Some((2, 4)),
            (sampling::YUV422, depth::BITS_10) => Some((2, 5)),
            (sampling::YUV444, depth::BITS_8) => Some((1, 3)),
            (sampling::YUV444, depth::BITS_10) => Some((4, 15)),
            _ => None,
        }
    }

    /// The octets of a line.
    pub fn line_octets(&self) -> Option<usize> {
        let (pixels, octets) = self.pixel_group()?;
        Some(usize::from(self.width).div_ceil(pixels) * octets)
    }

    /// The fewest AVTPDUs that carry a line.
    pub fn avtpdus_per_line(&self) -> Option<usize> {
        Some(self.line_octets()?.div_ceil(MOST_PAYLOAD).max(1))
    }

    /// The octets of video, with padding, in each AVTPDU: a line's, as
    /// evenly as they divide, so an AVTPDU may end within a pixel.
    pub fn payload_octets(&self) -> Option<usize> {
        Some(self.line_octets()?.div_ceil(self.avtpdus_per_line()?))
    }

    /// The size of each AVTPDU.
    pub fn avtpdu_octets(&self) -> Option<usize> {
        Some(HEADER + self.payload_octets()?)
    }

    pub fn avtpdus_per_frame(&self) -> Option<usize> {
        Some(self.avtpdus_per_line()? * usize::from(self.height))
    }

    /// The MaxIntervalFrames it reserves in `class`.
    pub fn max_interval_frames(&self, class: SrClass) -> Option<u16> {
        let intervals = match class {
            SrClass::A => 8_000,
            SrClass::B => 4_000,
            SrClass::C => return None,
        };
        let a_second = self.avtpdus_per_frame()? * self.nominal_rate()? as usize;
        u16::try_from(a_second.div_ceil(intervals)).ok()
    }

    /// The bits a second it takes on the wire, with Ethernet's overhead of
    /// 42 octets a frame.
    pub fn wire_bits_per_second(&self) -> Option<u64> {
        let frame = (self.avtpdu_octets()? + OVERHEAD) as u64 * 8;
        Some(frame * self.avtpdus_per_frame()? as u64 * u64::from(self.nominal_rate()?))
    }

    /// Whether it takes 75 % of a link of `link_mbps` or less, the most
    /// that streams may reserve.
    pub fn fits(&self, link_mbps: u32) -> bool {
        self.wire_bits_per_second()
            .is_some_and(|bits| bits <= most_reserved(link_mbps))
    }

    /// Whether its reservation in `class` takes 75 % of a link of
    /// `link_mbps` or less. A reservation is in whole frames an interval,
    /// so it can be too wide where the stream itself [`fits`](Self::fits).
    pub fn reserves_within(&self, class: SrClass, link_mbps: u32) -> bool {
        let octets = self.avtpdu_octets().map(u16::try_from);
        match (octets, self.max_interval_frames(class)) {
            (Some(Ok(octets)), Some(frames)) => {
                reserved_bits_per_second(octets, frames, class) <= most_reserved(link_mbps)
            }
            _ => false,
        }
    }

    /// Its name, such as `raw 320 × 240 at 30 frames per second`.
    pub fn name(&self) -> String {
        let rate = match (self.nominal_rate(), self.pulled_down) {
            (Some(rate), false) => format!("{rate} frames per second"),
            (Some(rate), true) => format!("{rate} × 1000/1001 frames per second"),
            (None, _) => format!("frame_rate {:#04x}", self.frame_rate),
        };
        let mut name = format!("raw {} at {rate}", size_name(self.size()));
        if !self.is_basic() {
            name += &format!(
                ", {}pixel_depth {:#x}, pixel_format {:#x}, colorspace {:#x}",
                if self.interlaced { "interlaced, " } else { "" },
                self.pixel_depth,
                self.pixel_format,
                self.color_space
            );
        }
        name
    }
}

/// The picture codes a profile lets raw video carry, each checked on its
/// own.
#[derive(Debug, Clone, Copy)]
pub struct AllowedPictures {
    pub depths: &'static [u8],
    pub samplings: &'static [u8],
    pub color_spaces: &'static [u8],
}

impl AllowedPictures {
    /// What the Basic and Extended Video Profiles specify between them,
    /// and IEEE 1722's user-defined codes.
    pub const BASIC_AND_EXTENDED: Self = Self {
        depths: &[depth::BITS_8, depth::BITS_10, depth::USER],
        samplings: &[sampling::YUV422, sampling::YUV444, sampling::USER],
        color_spaces: &[color::SRGB, color::BT709, color::BT2020, color::USER],
    };

    /// The codes that are not allowed, each named.
    pub fn refused(&self, pixel_depth: u8, pixel_format: u8, color_space: u8) -> Vec<String> {
        [
            ("pixel_depth", pixel_depth, self.depths),
            ("pixel_format", pixel_format, self.samplings),
            ("colorspace", color_space, self.color_spaces),
        ]
        .into_iter()
        .filter(|(_, code, allowed)| !allowed.contains(code))
        .map(|(field, code, _)| format!("{field} {code:#x}"))
        .collect()
    }
}

/// An RVF AVTPDU's header, and the length of what follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawHeader {
    pub stream_id: u64,
    pub sequence: u8,
    /// `avtp_timestamp`, when `tv` is set.
    pub timestamp: Option<u32>,
    pub width: u16,
    pub height: u16,
    pub stream_data_length: u16,
    pub active_picture: bool,
    pub second_field: bool,
    pub end_of_frame: bool,
    pub event: u8,
    pub pulled_down: bool,
    pub interlaced: bool,
    pub pixel_depth: u8,
    pub pixel_format: u8,
    pub frame_rate: u8,
    pub color_space: u8,
    pub num_lines: u8,
    pub i_seq_num: u8,
    pub line_number: u16,
    /// The octets after the header that `stream_data_length` counts, or
    /// fewer when the AVTPDU is cut short.
    pub payload: usize,
}

impl RawHeader {
    /// `None` when `avtpdu` is not RVF or ends within the header.
    pub fn parse(avtpdu: &[u8]) -> Option<Self> {
        let header: &[u8; HEADER] = avtpdu.first_chunk()?;
        if header[0] != SUBTYPE {
            return None;
        }
        let word = |at: usize| u16::from_be_bytes([header[at], header[at + 1]]);
        let stream_data_length = word(20);
        Some(Self {
            stream_id: u64::from_be_bytes(*header[4..].first_chunk()?),
            sequence: header[2],
            timestamp: (header[1] & 0x01 != 0)
                .then(|| u32::from_be_bytes([header[12], header[13], header[14], header[15]])),
            width: word(16),
            height: word(18),
            stream_data_length,
            active_picture: header[22] & 0x80 != 0,
            second_field: header[22] & 0x20 != 0,
            end_of_frame: header[22] & 0x10 != 0,
            event: header[22] & 0x0f,
            pulled_down: header[23] & 0x80 != 0,
            interlaced: header[23] & 0x40 != 0,
            pixel_depth: header[25] >> 4,
            pixel_format: header[25] & 0x0f,
            frame_rate: header[26],
            color_space: header[27] >> 4,
            num_lines: header[27] & 0x0f,
            i_seq_num: header[29],
            line_number: word(30),
            payload: usize::from(stream_data_length)
                .saturating_sub(RAW_HEADER)
                .min(avtpdu.len() - HEADER),
        })
    }

    /// The stream format its fields give.
    pub fn format(&self) -> RawFormat {
        RawFormat {
            pulled_down: self.pulled_down,
            interlaced: self.interlaced,
            color_space: self.color_space,
            pixel_depth: self.pixel_depth,
            pixel_format: self.pixel_format,
            frame_rate: self.frame_rate,
            width: self.width,
            height: self.height,
        }
    }
}

/// How presentation times are judged: the domain 0 time less the tester's
/// clock, and the stream's max transit time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawTiming {
    pub clock_offset: Nanos,
    pub transit: Nanos,
}

/// Something a check found, kept once with the time it was first seen and
/// how often it came.
#[derive(Debug, Clone, Default)]
pub struct Findings(Vec<(Problem, usize, &'static str)>);

impl Findings {
    fn add(&mut self, time: Nanos, kind: &'static str, note: impl FnOnce() -> String) {
        match self.0.iter_mut().find(|(_, _, seen)| *seen == kind) {
            Some((_, count, _)) => *count += 1,
            None => self.0.push((Problem { time, note: note() }, 1, kind)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each kind of problem at its first AVTPDU, with how many had it.
    pub fn problems(&self) -> Vec<Problem> {
        self.problems_of(|_| true)
    }

    /// The same for the kinds `pick` takes, each by its header field.
    pub fn problems_of(&self, pick: impl Fn(&str) -> bool) -> Vec<Problem> {
        self.0
            .iter()
            .filter(|(_, _, kind)| pick(kind))
            .map(|(first, count, _)| Problem {
                time: first.time,
                note: match count {
                    1 => first.note.clone(),
                    _ => format!("{}, and {} more like it", first.note, count - 1),
                },
            })
            .collect()
    }
}

/// The checks on a raw video stream, over its AVTPDUs as they arrive.
pub struct RawCheck {
    format: RawFormat,
    allowed: AllowedPictures,
    timing: Option<RawTiming>,
    previous: Option<RawHeader>,
    /// AVTPDUs of the line so far; `None` until a line starts.
    line_avtpdus: Option<usize>,
    /// When each AVTPDU arrived.
    pub arrivals: Vec<Nanos>,
    /// When each frame's first AVTPDU arrived.
    pub frame_starts: Vec<Nanos>,
    /// Frames whose last AVTPDU has `ef` set.
    pub frame_ends: usize,
    /// Lines whose presentation time was judged.
    pub lines_timed: usize,
    /// Breaks in the sequence numbers.
    pub breaks: usize,
    /// AVTPDUs too short to read.
    pub unreadable: usize,
    /// The largest AVTPDU, in octets.
    pub largest: usize,
    /// How lines are split into AVTPDUs, `num_lines` and padding.
    pub split: Findings,
    /// The other header fields, against the stream's format.
    pub fields: Findings,
    /// Picture codes no profile specifies.
    pub pictures: Findings,
    /// `tv`, and each line's presentation time.
    pub presentation: Findings,
}

impl RawCheck {
    /// A check of a stream in `format`. Without `timing` only `tv` is
    /// judged of the presentation times.
    pub fn new(format: RawFormat, allowed: AllowedPictures, timing: Option<RawTiming>) -> Self {
        Self {
            format,
            allowed,
            timing,
            previous: None,
            line_avtpdus: None,
            arrivals: Vec::new(),
            frame_starts: Vec::new(),
            frame_ends: 0,
            lines_timed: 0,
            breaks: 0,
            unreadable: 0,
            largest: 0,
            split: Findings::default(),
            fields: Findings::default(),
            pictures: Findings::default(),
            presentation: Findings::default(),
        }
    }

    /// Takes the stream's next AVTPDU, which arrived at `time`.
    pub fn take(&mut self, time: Nanos, avtpdu: &[u8]) {
        let Some(header) = RawHeader::parse(avtpdu) else {
            self.unreadable += 1;
            return;
        };
        self.arrivals.push(time);
        let previous = self.previous.replace(header).filter(|previous| {
            let follows = header.sequence == previous.sequence.wrapping_add(1);
            if !follows {
                self.breaks += 1;
                self.line_avtpdus = None;
            }
            follows
        });
        let starts_frame = match &previous {
            Some(previous) => header.line_number < previous.line_number,
            None => header.line_number == 1 && header.i_seq_num == 0,
        };
        if starts_frame {
            self.frame_starts.push(time);
        }
        if header.end_of_frame {
            self.frame_ends += 1;
        }
        self.check_split(time, &header, previous.as_ref());
        self.check_fields(time, &header);
        self.check_order(time, &header, previous.as_ref());
        self.check_presentation(time, &header);
    }

    fn check_split(&mut self, time: Nanos, header: &RawHeader, previous: Option<&RawHeader>) {
        let octets = HEADER + header.payload;
        self.largest = self.largest.max(octets);
        if header.num_lines != 0 {
            self.split.add(time, "num_lines", || {
                format!("num_lines is {}, not 0", header.num_lines)
            });
        }
        if let Some(expected) = self.format.avtpdu_octets()
            && octets != expected
        {
            self.split.add(time, "size", || {
                format!(
                    "line {}'s AVTPDU {} is {octets} octets, not {expected}",
                    header.line_number, header.i_seq_num
                )
            });
        }
        let starts = header.i_seq_num == 0
            || previous.is_some_and(|previous| previous.line_number != header.line_number);
        if !starts {
            if let Some(count) = &mut self.line_avtpdus {
                *count += 1;
            }
            return;
        }
        let finished = self.line_avtpdus.replace(1);
        if let (Some(count), Some(expected), Some(previous)) =
            (finished, self.format.avtpdus_per_line(), previous)
            && count != expected
        {
            self.split.add(time, "count", || {
                format!(
                    "line {} took {count} AVTPDUs, not {expected}",
                    previous.line_number
                )
            });
        }
    }

    fn check_fields(&mut self, time: Nanos, header: &RawHeader) {
        let format = &self.format;
        let flag = |set: bool| u16::from(set);
        for (field, found, expected) in [
            ("active_pixels", header.width, format.width),
            ("total_lines", header.height, format.height),
            ("ap", flag(header.active_picture), 1),
            ("f", flag(header.second_field), 0),
            ("i", flag(header.interlaced), 0),
            ("evt", header.event.into(), 0),
            ("pd", flag(header.pulled_down), flag(format.pulled_down)),
            (
                "pixel_depth",
                header.pixel_depth.into(),
                format.pixel_depth.into(),
            ),
            (
                "pixel_format",
                header.pixel_format.into(),
                format.pixel_format.into(),
            ),
            (
                "frame_rate",
                header.frame_rate.into(),
                format.frame_rate.into(),
            ),
            (
                "colorspace",
                header.color_space.into(),
                format.color_space.into(),
            ),
        ] {
            if found != expected {
                self.fields.add(time, field, || {
                    format!("{field} is {found:#x}, not {expected:#x}")
                });
            }
        }
        let refused =
            self.allowed
                .refused(header.pixel_depth, header.pixel_format, header.color_space);
        if !refused.is_empty() {
            self.pictures.add(time, "picture", || {
                format!("the RVF header has {}", refused.join(", "))
            });
        }
    }

    /// `line_number`, `i_seq_num` and `ef`, which the split does not fix.
    fn check_order(&mut self, time: Nanos, header: &RawHeader, previous: Option<&RawHeader>) {
        let last_line = self.format.height;
        if !(1..=last_line).contains(&header.line_number) {
            self.fields.add(time, "line_number", || {
                format!(
                    "line_number is {}, outside 1 to {last_line}",
                    header.line_number
                )
            });
        }
        let Some(previous) = previous else { return };
        let same_line = header.line_number == previous.line_number;
        let new_frame = header.line_number < previous.line_number;
        let follows = if same_line {
            header.i_seq_num == previous.i_seq_num.wrapping_add(1)
        } else {
            header.i_seq_num == 0
                && (new_frame || header.line_number == previous.line_number.wrapping_add(1))
        };
        if !follows {
            self.fields.add(time, "order", || {
                format!(
                    "line {} AVTPDU {} follows line {} AVTPDU {}",
                    header.line_number, header.i_seq_num, previous.line_number, previous.i_seq_num
                )
            });
        }
        if new_frame && !previous.end_of_frame {
            self.fields.add(time, "missing ef", || {
                format!(
                    "the frame's last AVTPDU, of line {}, does not have ef set",
                    previous.line_number
                )
            });
        }
        if !new_frame && previous.end_of_frame {
            self.fields.add(time, "ef before the end", || {
                format!(
                    "ef is set before the frame's last AVTPDU, on line {}",
                    previous.line_number
                )
            });
        }
    }

    fn check_presentation(&mut self, time: Nanos, header: &RawHeader) {
        match (header.i_seq_num, header.timestamp) {
            (0, None) => self.presentation.add(time, "tv clear", || {
                format!("tv is clear on line {}'s first AVTPDU", header.line_number)
            }),
            (0, Some(timestamp)) => {
                let Some(timing) = self.timing else { return };
                self.lines_timed += 1;
                let due = (time + timing.clock_offset + timing.transit) as u32;
                let off = Nanos::from(timestamp_difference(timestamp, due));
                if !(-MOST_EARLY..=MOST_LATE).contains(&off) {
                    self.presentation.add(time, "time", || {
                        format!(
                            "line {} is to be presented {:.3} ms after it arrived, not {:.3} ms",
                            header.line_number,
                            crate::milliseconds(timing.transit + off),
                            crate::milliseconds(timing.transit)
                        )
                    });
                }
            }
            (_, Some(_)) => self.presentation.add(time, "tv set", || {
                format!(
                    "tv is set on line {}'s AVTPDU {}, which is not its first",
                    header.line_number, header.i_seq_num
                )
            }),
            (_, None) => {}
        }
    }
}

/// The frames per second a stream held, from when its frames began: more
/// than `rate` in a second, by over half a frame period, gives the time
/// `rate + 1` frames took.
pub fn too_many_frames(starts: &[Nanos], rate: u32) -> Option<Nanos> {
    let count = usize::try_from(rate).ok().filter(|count| *count > 0)?;
    let shortest = SECOND - SECOND / (2 * Nanos::from(rate));
    starts
        .windows(count + 1)
        .map(|window| window[count] - window[0])
        .filter(|span| *span < shortest)
        .min()
}

/// What a raw stream's builder does wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawTweaks {
    /// The number of a frame's first line.
    pub first_line: u16,
    pub num_lines: u8,
    /// `evt`, which is 0 for standard dynamic range.
    pub event: u8,
    /// Samples of 10 bits with their least significant bit first.
    pub low_bits_first: bool,
    /// `pixel_depth`, where it is not the format's.
    pub header_depth: Option<u8>,
}

impl Default for RawTweaks {
    fn default() -> Self {
        Self {
            first_line: 1,
            num_lines: 0,
            event: 0,
            low_bits_first: false,
            header_depth: None,
        }
    }
}

/// AVTPDU `index` of a frame in `format`: eight grey bars, from dark to
/// light, in 8-bit 4:2:2, and a ramp from dark to light in the others.
/// `timestamp` goes in each line's first AVTPDU. `None` for a format whose
/// packing the profiles do not give.
pub fn raw_avtpdu(
    format: &RawFormat,
    stream_id: u64,
    sequence: u8,
    index: usize,
    timestamp: u32,
    tweaks: RawTweaks,
) -> Option<Vec<u8>> {
    let per_line = format.avtpdus_per_line()?;
    let payload = format.payload_octets()?;
    let line = index / per_line;
    let part = index % per_line;
    let last = index + 1 == format.avtpdus_per_frame()?;

    let mut avtpdu = vec![0; HEADER + payload];
    let (header, video) = avtpdu.split_at_mut(HEADER);
    header[0] = SUBTYPE;
    header[1] = 0x80 | u8::from(part == 0);
    header[2] = sequence;
    header[4..12].copy_from_slice(&stream_id.to_be_bytes());
    if part == 0 {
        header[12..16].copy_from_slice(&timestamp.to_be_bytes());
    }
    header[16..18].copy_from_slice(&format.width.to_be_bytes());
    header[18..20].copy_from_slice(&format.height.to_be_bytes());
    let stream_data_length = u16::try_from(RAW_HEADER + payload).ok()?;
    header[20..22].copy_from_slice(&stream_data_length.to_be_bytes());
    header[22] = 0x80 | u8::from(last) << 4 | (tweaks.event & 0x0f);
    header[23] = u8::from(format.pulled_down) << 7 | u8::from(format.interlaced) << 6;
    let pixel_depth = tweaks.header_depth.unwrap_or(format.pixel_depth);
    header[25] = pixel_depth << 4 | (format.pixel_format & 0x0f);
    header[26] = format.frame_rate;
    header[27] = format.color_space << 4 | (tweaks.num_lines & 0x0f);
    header[29] = u8::try_from(part).ok()?;
    let line_number = tweaks.first_line + u16::try_from(line).ok()?;
    header[30..32].copy_from_slice(&line_number.to_be_bytes());
    let order = if tweaks.low_bits_first {
        BitOrder::Low
    } else {
        BitOrder::High
    };
    raw_samples::fill(format, order, part * payload, video);
    Some(avtpdu)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MILLISECOND;
    use crate::media_video::{SIZE_720P, SIZE_1080P};
    use crate::video_limits::{SIZE_240P, SIZE_2160P};

    const STREAM: u64 = 0x0274_736c_0001_0001;
    const TIMING: RawTiming = RawTiming {
        clock_offset: 5 * SECOND,
        transit: 50 * MILLISECOND,
    };

    fn basic(size: (u16, u16), rate: u32) -> RawFormat {
        RawFormat::basic(size, rate).expect("a rate of Table 42")
    }

    /// Two frames of `format`, each AVTPDU changed by `change`.
    fn checked(
        format: RawFormat,
        tweaks: RawTweaks,
        change: impl Fn(usize, &mut Vec<u8>),
    ) -> RawCheck {
        let mut check = RawCheck::new(format, AllowedPictures::BASIC_AND_EXTENDED, Some(TIMING));
        let in_frame = format.avtpdus_per_frame().unwrap();
        let spacing = format.frames_time(1).unwrap() / in_frame as Nanos;
        for index in 0..2 * in_frame {
            let time = SECOND + index as Nanos * spacing;
            let due = (time + TIMING.clock_offset + TIMING.transit) as u32;
            let mut avtpdu =
                raw_avtpdu(&format, STREAM, index as u8, index % in_frame, due, tweaks).unwrap();
            change(index, &mut avtpdu);
            check.take(time, &avtpdu);
        }
        check
    }

    /// Which of its four kinds of finding a check has.
    fn found(check: &RawCheck) -> Vec<&'static str> {
        [
            ("split", &check.split),
            ("fields", &check.fields),
            ("pictures", &check.pictures),
            ("presentation", &check.presentation),
        ]
        .into_iter()
        .filter(|(_, findings)| !findings.is_empty())
        .map(|(name, _)| name)
        .collect()
    }

    #[test]
    fn a_format_survives_its_64_bits() {
        let format = basic(SIZE_720P, 30);
        assert_eq!(format.stream_format(), StreamFormat(0x0708_1315_0500_02d0));
        assert_eq!(RawFormat::of(format.stream_format()), Some(format));
        let other = RawFormat {
            pulled_down: true,
            interlaced: true,
            color_space: color::BT2020,
            pixel_depth: depth::BITS_10,
            pixel_format: sampling::YUV444,
            ..format
        };
        assert_eq!(RawFormat::of(other.stream_format()), Some(other));
        assert_eq!(RawFormat::of(StreamFormat(0x0302_0100_0000_0000)), None);
    }

    #[test]
    fn lines_split_and_reserve_as_the_profile_says() {
        for (size, per_line, payload, class_a, class_b) in [
            (SIZE_240P, 1, 640, 1, 2),
            (SIZE_720P, 2, 1280, 6, 11),
            (SIZE_1080P, 3, 1280, 13, 25),
        ] {
            let format = basic(size, 30);
            assert_eq!(format.avtpdus_per_line(), Some(per_line), "{size:?}");
            assert_eq!(format.payload_octets(), Some(payload), "{size:?}");
            assert_eq!(format.avtpdu_octets(), Some(payload + 32), "{size:?}");
            assert_eq!(format.max_interval_frames(SrClass::A), Some(class_a));
            assert_eq!(format.max_interval_frames(SrClass::B), Some(class_b));
        }
    }

    #[test]
    fn a_line_that_does_not_divide_is_padded() {
        let format = basic((2048, 1080), 30);
        assert_eq!(format.line_octets(), Some(4096));
        assert_eq!(format.avtpdus_per_line(), Some(3));
        assert_eq!(format.payload_octets(), Some(1366));
    }

    #[test]
    fn the_extended_formats_split_as_the_profile_says() {
        let in_422 = (sampling::YUV422, depth::BITS_8);
        let in_444 = (sampling::YUV444, depth::BITS_8);
        let deep_422 = (sampling::YUV422, depth::BITS_10);
        let deep_444 = (sampling::YUV444, depth::BITS_10);
        for (width, (pixel_format, pixel_depth), per_line, payload) in [
            (1280, in_444, 3, 1280),
            (1280, deep_422, 3, 1067),
            (1280, deep_444, 4, 1200),
            (1920, in_444, 4, 1440),
            (1920, deep_422, 4, 1200),
            (1920, deep_444, 5, 1440),
            (3840, in_422, 6, 1280),
            (3840, in_444, 8, 1440),
            (3840, deep_422, 7, 1372),
            (3840, deep_444, 10, 1440),
            (7680, in_422, 11, 1397),
            (7680, in_444, 16, 1440),
            (7680, deep_422, 14, 1372),
            (7680, deep_444, 20, 1440),
        ] {
            let format = RawFormat {
                pixel_format,
                pixel_depth,
                ..basic((width, width / 16 * 9), 30)
            };
            let found = (format.avtpdus_per_line(), format.payload_octets());
            assert_eq!(found, (Some(per_line), Some(payload)), "{}", format.name());
        }
    }

    #[test]
    fn a_reservation_is_rounded_up_to_whole_frames() {
        let format = RawFormat {
            pixel_format: sampling::YUV444,
            ..basic(SIZE_720P, 30)
        };
        assert!(format.fits(1_000));
        assert!(!format.reserves_within(SrClass::A, 1_000));
        assert!(format.reserves_within(SrClass::B, 1_000));
        assert_eq!(
            reserved_bits_per_second(1312, 9, SrClass::A) / 10_000_000,
            77
        );
    }

    #[test]
    fn raw_video_goes_out_where_three_quarters_of_the_link_hold_it() {
        assert!(basic(SIZE_240P, 30).fits(100));
        assert!(!basic(SIZE_720P, 30).fits(100));
        assert!(basic(SIZE_720P, 30).fits(1_000));
        assert!(!basic(SIZE_1080P, 30).fits(1_000));
        assert!(basic(SIZE_1080P, 30).fits(2_500));
        assert!(!basic(SIZE_2160P, 30).fits(2_500));
    }

    #[test]
    fn a_good_stream_passes_every_check() {
        for size in [SIZE_240P, SIZE_720P] {
            let check = checked(basic(size, 30), RawTweaks::default(), |_, _| {});
            assert_eq!(found(&check), Vec::<&str>::new());
            assert_eq!((check.frame_starts.len(), check.frame_ends), (2, 2));
            assert_eq!(check.lines_timed, 2 * usize::from(size.1));
            assert_eq!((check.breaks, check.unreadable), (0, 0));
        }
    }

    #[test]
    fn each_broken_stream_is_found_by_its_own_check() {
        let format = basic(SIZE_720P, 30);
        let good = RawTweaks::default();
        let numbered = RawTweaks {
            num_lines: 1,
            ..good
        };
        let from_zero = RawTweaks {
            first_line: 0,
            ..good
        };
        type Change = fn(usize, &mut Vec<u8>);
        let unchanged: Change = |_, _| {};
        let cases: [(&str, RawTweaks, Change, &[&str]); 11] = [
            ("num_lines 1", numbered, unchanged, &["split"]),
            ("lines from 0", from_zero, unchanged, &["fields"]),
            ("ap clear", good, |_, pdu| pdu[22] &= 0x7f, &["fields"]),
            ("evt 3", good, |_, pdu| pdu[22] |= 3, &["fields"]),
            ("ef never set", good, |_, pdu| pdu[22] &= !0x10, &["fields"]),
            ("ef always set", good, |_, pdu| pdu[22] |= 0x10, &["fields"]),
            ("other rate", good, |_, pdu| pdu[26] = 0x18, &["fields"]),
            (
                "4:2:0",
                good,
                |_, pdu| pdu[25] = 0x12,
                &["fields", "pictures"],
            ),
            (
                "one AVTPDU short",
                good,
                |index, pdu| {
                    if index == 7 {
                        pdu.truncate(1000);
                    }
                },
                &["split"],
            ),
            (
                "tv on every AVTPDU",
                good,
                |_, pdu| pdu[1] |= 1,
                &["presentation"],
            ),
            (
                "presented 48 ms early",
                good,
                |_, pdu| {
                    let due = u32::from_be_bytes([pdu[12], pdu[13], pdu[14], pdu[15]]);
                    pdu[12..16].copy_from_slice(&due.wrapping_sub(48_000_000).to_be_bytes());
                },
                &["presentation"],
            ),
        ];
        for (name, tweaks, change, expected) in cases {
            assert_eq!(found(&checked(format, tweaks, change)), expected, "{name}");
        }
    }

    #[test]
    fn a_lost_avtpdu_is_counted_and_not_taken_for_a_bad_split() {
        let format = basic(SIZE_720P, 30);
        let mut check = RawCheck::new(format, AllowedPictures::BASIC_AND_EXTENDED, None);
        for index in (0..100).filter(|index| *index != 41) {
            let avtpdu =
                raw_avtpdu(&format, STREAM, index as u8, index, 0, RawTweaks::default()).unwrap();
            check.take(index as Nanos, &avtpdu);
        }
        assert_eq!(found(&check), Vec::<&str>::new());
        assert_eq!(check.breaks, 1);
    }

    #[test]
    fn more_frames_than_the_rate_are_found() {
        let starts = |rate: Nanos, count: Nanos| -> Vec<Nanos> {
            (0..count).map(|frame| frame * SECOND / rate).collect()
        };
        assert_eq!(too_many_frames(&starts(30, 70), 30), None);
        assert_eq!(too_many_frames(&starts(30, 70), 60), None);
        assert_eq!(too_many_frames(&starts(30, 70), 15), Some(SECOND / 2));
        assert_eq!(too_many_frames(&starts(60, 140), 30), Some(SECOND / 2));
    }
}
