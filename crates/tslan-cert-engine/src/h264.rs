//! What H.264's levels allow (H.264, Annex A) and what a stream makes of
//! it: the picture size and rate, the bit rate over any time, and the
//! AVTPDUs a class interval needs for it.

use crate::Nanos;

/// `profile_idc` of the Baseline, Main, Extended and High profiles.
const BASELINE: u8 = 66;
const MAIN: u8 = 77;
const EXTENDED: u8 = 88;
const HIGH: u8 = 100;

/// constraint_set3_flag among the constraint flags, set0 in the top bit.
const CONSTRAINT_SET3: u8 = 0x10;

/// A level's limits, as Table A-1 gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelLimits {
    pub level_idc: u8,
    /// Macroblocks a second (MaxMBPS).
    pub macroblocks_a_second: u32,
    /// Macroblocks in a frame (MaxFS).
    pub macroblocks_a_frame: u32,
    /// MaxBR, in cpbBrVclFactor or cpbBrNalFactor bits a second.
    pub bit_rate: u32,
    /// MaxCPB, in cpbBrVclFactor or cpbBrNalFactor bits.
    pub buffer: u32,
}

const fn level(
    level_idc: u8,
    macroblocks_a_second: u32,
    macroblocks_a_frame: u32,
    bit_rate: u32,
    buffer: u32,
) -> LevelLimits {
    LevelLimits {
        level_idc,
        macroblocks_a_second,
        macroblocks_a_frame,
        bit_rate,
        buffer,
    }
}

/// Level 1b, which the High profile gives as level_idc 9 and the others as
/// 11 with constraint_set3_flag.
const LEVEL_1B: LevelLimits = level(9, 1_485, 99, 128, 350);

/// Table A-1 without level 1b, from the lowest level.
pub const LEVELS: [LevelLimits; 19] = [
    level(10, 1_485, 99, 64, 175),
    level(11, 3_000, 396, 192, 500),
    level(12, 6_000, 396, 384, 1_000),
    level(13, 11_880, 396, 768, 2_000),
    level(20, 11_880, 396, 2_000, 2_000),
    level(21, 19_800, 792, 4_000, 4_000),
    level(22, 20_250, 1_620, 4_000, 4_000),
    level(30, 40_500, 1_620, 10_000, 10_000),
    level(31, 108_000, 3_600, 14_000, 14_000),
    level(32, 216_000, 5_120, 20_000, 20_000),
    level(40, 245_760, 8_192, 20_000, 25_000),
    level(41, 245_760, 8_192, 50_000, 62_500),
    level(42, 522_240, 8_704, 50_000, 62_500),
    level(50, 589_824, 22_080, 135_000, 135_000),
    level(51, 983_040, 36_864, 240_000, 240_000),
    level(52, 2_073_600, 36_864, 240_000, 240_000),
    level(60, 4_177_920, 139_264, 240_000, 240_000),
    level(61, 8_355_840, 139_264, 480_000, 480_000),
    level(62, 16_711_680, 139_264, 800_000, 800_000),
];

/// Whose bits a limit counts: those of the slices alone, or of every NAL
/// unit (H.264, Annex C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    Slices,
    EveryNal,
}

impl Counted {
    /// cpbBrVclFactor or cpbBrNalFactor: 1000 and 1200 bits, and 1.25
    /// times as many in the High profile (H.264, A.3.1 and Table A-2).
    fn factor(self, profile_idc: u8) -> u64 {
        match (self, profile_idc) {
            (Self::Slices, HIGH) => 1_250,
            (Self::Slices, _) => 1_000,
            (Self::EveryNal, HIGH) => 1_500,
            (Self::EveryNal, _) => 1_200,
        }
    }
}

impl LevelLimits {
    /// The limits that a sequence parameter set's profile, constraint flags
    /// and level give, `None` for a `level_idc` that is no level.
    pub fn of(profile_idc: u8, constraints: u8, level_idc: u8) -> Option<Self> {
        let by_flag = matches!(profile_idc, BASELINE | MAIN | EXTENDED)
            && level_idc == 11
            && constraints & CONSTRAINT_SET3 != 0;
        if by_flag || level_idc == LEVEL_1B.level_idc {
            return Some(LEVEL_1B);
        }
        LEVELS
            .iter()
            .find(|limits| limits.level_idc == level_idc)
            .copied()
    }

    /// The most bits a second at this level.
    pub fn bits_a_second(&self, profile_idc: u8, counted: Counted) -> u64 {
        u64::from(self.bit_rate) * counted.factor(profile_idc)
    }

    /// The most bits of its coded picture buffer.
    pub fn buffer_bits(&self, profile_idc: u8, counted: Counted) -> u64 {
        u64::from(self.buffer) * counted.factor(profile_idc)
    }

    /// Whether a frame of `width` by `height` macroblocks is within MaxFS,
    /// and neither side is over the square root of 8 times MaxFS.
    pub fn takes_frame(&self, (width, height): (u32, u32)) -> bool {
        let (width, height) = (u64::from(width), u64::from(height));
        let most = u64::from(self.macroblocks_a_frame);
        let side = |length: u64| length.saturating_mul(length) <= 8 * most;
        width.saturating_mul(height) <= most && side(width) && side(height)
    }

    /// Whether frames of that size at `frame_rate` are within MaxMBPS.
    pub fn takes_rate(&self, (width, height): (u32, u32), frame_rate: u32) -> bool {
        u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(u64::from(frame_rate))
            <= u64::from(self.macroblocks_a_second)
    }
}

/// What a sequence parameter set's HRD parameters state (H.264, E.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hrd {
    /// The highest BitRate it gives, in bits a second.
    pub bit_rate: u64,
    /// The largest CpbSize it gives, in bits.
    pub buffer: u64,
}

/// The fullest a buffer gets that drains at `bits_a_second` and takes
/// `octets` as they arrive. A stream sends no more than that rate times T
/// and a buffer of `size` in any time T just where this is at most `size`.
pub fn fullest_buffer(octets: &[(Nanos, usize)], bits_a_second: u64) -> u64 {
    // In billionths of a bit.
    const BIT: i128 = 1_000_000_000;
    let mut held: i128 = 0;
    let mut fullest: i128 = 0;
    let mut previous: Option<Nanos> = None;
    for (time, octets) in octets {
        let passed = previous.map_or(0, |earlier| (*time - earlier).max(0));
        previous = Some(*time);
        held = (held - passed * i128::from(bits_a_second)).max(0);
        held += i128::try_from(*octets).unwrap_or(0) * 8 * BIT;
        fullest = fullest.max(held);
    }
    u64::try_from(fullest / BIT).unwrap_or(u64::MAX)
}

/// The AVTPDUs a class interval needs for `bits_a_second`, where each
/// carries `octets` of the stream's NAL units.
pub fn interval_frames_for(bits_a_second: u64, octets: usize, interval: Nanos) -> u64 {
    let per_interval = u128::from(bits_a_second) * interval.unsigned_abs();
    let each = octets.max(1) as u128 * 8 * 1_000_000_000;
    u64::try_from(per_interval.div_ceil(each).max(1)).unwrap_or(u64::MAX)
}

/// More AVTPDUs within a time than a reservation allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Burst {
    pub frames: usize,
    pub allowed: usize,
    /// The time they came in, in class intervals.
    pub intervals: usize,
    pub start: Nanos,
}

/// The first burst among AVTPDUs that arrived at `times`, in order, that no
/// talker could send with `max_interval_frames` in each class interval.
///
/// Where the talker's intervals begin is not on the wire, so a time of N
/// intervals may touch N + 1 of them. One AVTPDU more is allowed for its
/// delay on the way.
pub fn burst(times: &[Nanos], max_interval_frames: usize, interval: Nanos) -> Option<Burst> {
    const SPANS: [usize; 4] = [1, 4, 16, 64];
    SPANS.into_iter().find_map(|intervals| {
        let window = Nanos::try_from(intervals).ok()? * interval;
        let allowed = (intervals + 1) * max_interval_frames + 1;
        let mut first = 0;
        times.iter().enumerate().find_map(|(last, time)| {
            while times[first] + window <= *time {
                first += 1;
            }
            let frames = last - first + 1;
            (frames > allowed).then_some(Burst {
                frames,
                allowed,
                intervals,
                start: times[first],
            })
        })
    })
}

/// The most octets of AVTPDUs that a reservation carries in a frame period.
pub fn picture_budget(
    frame_period: Nanos,
    max_frame_size: usize,
    max_interval_frames: usize,
    interval: Nanos,
) -> usize {
    let octets = frame_period.unsigned_abs() * max_frame_size as u128 * max_interval_frames as u128
        / interval.unsigned_abs().max(1);
    usize::try_from(octets).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Nanos = 250_000;

    #[test]
    fn a_level_reads_from_its_profile_and_flags() {
        let of = LevelLimits::of;
        assert_eq!(of(MAIN, 0, 11).unwrap().bit_rate, 192);
        assert_eq!(of(MAIN, CONSTRAINT_SET3, 11), Some(LEVEL_1B));
        assert_eq!(of(HIGH, CONSTRAINT_SET3, 11).unwrap().bit_rate, 192);
        assert_eq!(of(HIGH, 0, 9), Some(LEVEL_1B));
        assert_eq!(of(HIGH, 0, 45), None);
        assert_eq!(of(HIGH, 0, 63), None);
    }

    #[test]
    fn the_high_profile_has_a_quarter_more_bits() {
        let limits = LevelLimits::of(HIGH, 0, 51).unwrap();
        assert_eq!(limits.bits_a_second(HIGH, Counted::Slices), 300_000_000);
        assert_eq!(limits.bits_a_second(HIGH, Counted::EveryNal), 360_000_000);
        assert_eq!(limits.bits_a_second(MAIN, Counted::Slices), 240_000_000);
        assert_eq!(limits.bits_a_second(MAIN, Counted::EveryNal), 288_000_000);
        let limits = LevelLimits::of(HIGH, 0, 41).unwrap();
        assert_eq!(limits.buffer_bits(HIGH, Counted::Slices), 78_125_000);
    }

    #[test]
    fn the_profiles_largest_pictures_fit_their_levels() {
        for (level_idc, size, rate) in [
            (42, (80, 45), 120),
            (42, (120, 68), 60),
            (51, (120, 68), 120),
            (51, (240, 135), 30),
            (52, (240, 135), 60),
            (60, (240, 135), 120),
            (60, (480, 270), 30),
            (61, (480, 270), 60),
            (62, (480, 270), 120),
        ] {
            let limits = LevelLimits::of(HIGH, 0, level_idc).unwrap();
            assert!(limits.takes_frame(size), "{level_idc} {size:?}");
            assert!(limits.takes_rate(size, rate), "{level_idc} {size:?} {rate}");
        }
        let limits = LevelLimits::of(HIGH, 0, 60).unwrap();
        assert!(!limits.takes_rate((480, 270), 60));
        assert!(!limits.takes_frame((2_000, 2)));
        let limits = LevelLimits::of(HIGH, 0, 52).unwrap();
        assert!(!limits.takes_frame((480, 270)));
    }

    #[test]
    fn a_buffer_fills_by_what_is_over_the_rate() {
        // 1000 octets each millisecond, 8 Mb/s.
        let steady: Vec<(Nanos, usize)> = (0..100).map(|at| (at * 1_000_000, 1_000)).collect();
        assert_eq!(fullest_buffer(&steady, 8_000_000), 8_000);
        assert_eq!(fullest_buffer(&steady, 9_000_000), 8_000);
        assert_eq!(fullest_buffer(&steady, 7_000_000), 8_000 + 99 * 1_000);
        assert_eq!(fullest_buffer(&[], 1), 0);
    }

    #[test]
    fn a_bit_rate_needs_its_frames_an_interval() {
        assert_eq!(interval_frames_for(60_000_000, 1_472, INTERVAL), 2);
        assert_eq!(interval_frames_for(300_000_000, 1_472, INTERVAL), 7);
        assert_eq!(interval_frames_for(1_000, 1_472, INTERVAL), 1);
        assert_eq!(interval_frames_for(300_000_000, 1_472, INTERVAL / 2), 4);
    }

    #[test]
    fn a_burst_is_more_than_any_alignment_gives() {
        let paced: Vec<Nanos> = (0..200).map(|at| at * INTERVAL / 2).collect();
        assert_eq!(burst(&paced, 2, INTERVAL), None);
        // Two at the start of each interval, 10 µs apart.
        let pairs: Vec<Nanos> = (0..200)
            .map(|at| at / 2 * INTERVAL + at % 2 * 10_000)
            .collect();
        assert_eq!(burst(&pairs, 2, INTERVAL), None);
        let together: Vec<Nanos> = (0..20).map(|at| at * 12_000).collect();
        let found = burst(&together, 2, INTERVAL).unwrap();
        assert_eq!((found.intervals, found.allowed), (1, 5));
        // Three each interval, evenly, over a reservation of two.
        let over: Vec<Nanos> = (0..200).map(|at| at * INTERVAL / 3).collect();
        assert!(burst(&over, 2, INTERVAL).is_some());
        assert!(burst(&paced, 2, INTERVAL / 2).is_none());
        assert!(burst(&paced, 1, INTERVAL).is_some());
    }

    #[test]
    fn a_picture_may_take_what_a_frame_period_carries() {
        assert_eq!(picture_budget(33_333_333, 1_500, 1, INTERVAL), 199_999);
        assert_eq!(picture_budget(33_333_333, 1_500, 2, INTERVAL / 2), 799_999);
    }
}
