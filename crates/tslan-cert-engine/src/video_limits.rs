//! The Basic Video Profile's picture sizes and frame rates by link rate
//! (§2), its limits on a compressed stream's reservation (§4), and the
//! H.264 level a picture needs (H.264, Table A-1).
//!
//! A link rate between two rows takes the lower row.

use crate::media_video::{SIZE_720P, SIZE_1080P};

/// The smallest and the largest picture sizes of the Basic Video Profile.
pub const SIZE_240P: (u16, u16) = (320, 240);
pub const SIZE_2160P: (u16, u16) = (3840, 2160);

/// Every named picture size, from the smallest.
pub const NAMED_SIZES: [(u16, u16); 4] = [SIZE_240P, SIZE_720P, SIZE_1080P, SIZE_2160P];

/// The pixels of a picture size.
pub fn pixels(size: (u16, u16)) -> u32 {
    u32::from(size.0) * u32::from(size.1)
}

/// A picture size and the highest frame rate required at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureLimit {
    pub size: (u16, u16),
    pub frame_rate: u32,
}

const fn limit(size: (u16, u16), frame_rate: u32) -> PictureLimit {
    PictureLimit { size, frame_rate }
}

/// A row of the profile's link rate tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkRow {
    Mbps100,
    Gbps1,
    Gbps2_5,
}

impl LinkRow {
    /// The row a link at `mbps` takes.
    pub fn of(mbps: u32) -> Self {
        match mbps {
            2_500.. => Self::Gbps2_5,
            1_000.. => Self::Gbps1,
            _ => Self::Mbps100,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Mbps100 => "100 Mb/s",
            Self::Gbps1 => "1 Gb/s",
            Self::Gbps2_5 => "2.5 Gb/s",
        }
    }

    /// The compressed video a listener takes, at every named size and
    /// frame rate up to each limit.
    pub fn listener_compressed(self) -> &'static [PictureLimit] {
        const MBPS_100: &[PictureLimit] = &[limit(SIZE_720P, 30)];
        const GBPS_1: &[PictureLimit] = &[limit(SIZE_1080P, 60)];
        const GBPS_2_5: &[PictureLimit] = &[limit(SIZE_2160P, 30), limit(SIZE_1080P, 60)];
        match self {
            Self::Mbps100 => MBPS_100,
            Self::Gbps1 => GBPS_1,
            Self::Gbps2_5 => GBPS_2_5,
        }
    }

    /// The raw video a listener takes, as for compressed video.
    pub fn listener_raw(self) -> PictureLimit {
        match self {
            Self::Mbps100 => limit(SIZE_240P, 30),
            Self::Gbps1 => limit(SIZE_720P, 30),
            Self::Gbps2_5 => limit(SIZE_1080P, 30),
        }
    }

    /// The compressed video a talker offers, unless its source gives less.
    pub fn talker_compressed(self) -> PictureLimit {
        match self {
            Self::Mbps100 => limit(SIZE_720P, 30),
            Self::Gbps1 => limit(SIZE_1080P, 30),
            Self::Gbps2_5 => limit(SIZE_1080P, 60),
        }
    }

    /// The highest frame rate required of a listener's compressed video.
    pub fn listener_top_rate(self) -> u32 {
        self.listener_compressed()
            .iter()
            .map(|limit| limit.frame_rate)
            .max()
            .unwrap_or(0)
    }

    /// The largest compressed picture required of a listener.
    pub fn listener_largest(self) -> (u16, u16) {
        self.listener_compressed()
            .iter()
            .map(|limit| limit.size)
            .max_by_key(|size| pixels(*size))
            .unwrap_or(SIZE_720P)
    }

    /// The most frames a compressed stream may reserve in a Class B
    /// interval, for pictures over 720p or over 30 frames per second.
    pub fn most_interval_frames(self) -> u16 {
        match self {
            Self::Mbps100 => 1,
            Self::Gbps1 => 4,
            Self::Gbps2_5 => 8,
        }
    }

    /// The same for a stream of `size` at `frame_rate`, which at 720p or
    /// smaller and up to 30 frames per second is one.
    pub fn interval_frames_for(self, size: (u16, u16), frame_rate: u32) -> u16 {
        if pixels(size) <= pixels(SIZE_720P) && frame_rate <= 30 {
            1
        } else {
            self.most_interval_frames()
        }
    }

    /// The `level_idc` of the highest H.264 level a listener decodes.
    pub fn listener_level(self) -> u8 {
        match self {
            Self::Mbps100 => 40,
            Self::Gbps1 => 42,
            Self::Gbps2_5 => 51,
        }
    }
}

/// The highest `level_idc` a Basic Video stream may have.
pub const HIGHEST_LEVEL: u8 = 51;

/// H.264's Table A-1: `level_idc`, the most macroblocks a second and the
/// most in a frame.
const LEVELS: [(u8, u32, u32); 16] = [
    (10, 1_485, 99),
    (11, 3_000, 396),
    (12, 6_000, 396),
    (13, 11_880, 396),
    (20, 11_880, 396),
    (21, 19_800, 792),
    (22, 20_250, 1_620),
    (30, 40_500, 1_620),
    (31, 108_000, 3_600),
    (32, 216_000, 5_120),
    (40, 245_760, 8_192),
    (41, 245_760, 8_192),
    (42, 522_240, 8_704),
    (50, 589_824, 22_080),
    (51, 983_040, 36_864),
    (52, 2_073_600, 36_864),
];

/// The `level_idc` of the lowest level that carries pictures of `size` at
/// `frame_rate`, `None` when none does.
pub fn lowest_level(size: (u32, u32), frame_rate: u32) -> Option<u8> {
    let (width, height) = (size.0.div_ceil(16), size.1.div_ceil(16));
    let frame = width.checked_mul(height)?;
    let second = frame.checked_mul(frame_rate)?;
    LEVELS
        .iter()
        .find(|(_, most_a_second, most_a_frame)| {
            let longest_side = 8 * most_a_frame;
            second <= *most_a_second
                && frame <= *most_a_frame
                && width * width <= longest_side
                && height * height <= longest_side
        })
        .map(|(level, _, _)| *level)
}

/// A `level_idc` as the standard writes it, such as `4.2`.
pub fn level_name(level_idc: u8) -> String {
    format!("{}.{}", level_idc / 10, level_idc % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_rate_between_rows_takes_the_lower_row() {
        for (mbps, row) in [
            (10, LinkRow::Mbps100),
            (100, LinkRow::Mbps100),
            (999, LinkRow::Mbps100),
            (1_000, LinkRow::Gbps1),
            (2_499, LinkRow::Gbps1),
            (2_500, LinkRow::Gbps2_5),
            (10_000, LinkRow::Gbps2_5),
        ] {
            assert_eq!(LinkRow::of(mbps), row, "{mbps}");
        }
    }

    #[test]
    fn each_picture_needs_the_profiles_level() {
        for (size, rate, level) in [
            ((1280, 720), 30, 31),
            ((1920, 1088), 30, 40),
            ((1920, 1088), 60, 42),
            ((3840, 2160), 30, 51),
            ((1280, 720), 60, 32),
            ((320, 240), 30, 13),
        ] {
            assert_eq!(lowest_level(size, rate), Some(level), "{size:?} {rate}");
        }
        assert_eq!(lowest_level((7680, 4320), 30), None);
    }

    #[test]
    fn a_small_slow_picture_reserves_one_frame_an_interval() {
        assert_eq!(LinkRow::Gbps1.interval_frames_for(SIZE_720P, 30), 1);
        assert_eq!(LinkRow::Gbps1.interval_frames_for(SIZE_720P, 60), 4);
        assert_eq!(LinkRow::Gbps2_5.interval_frames_for(SIZE_1080P, 30), 8);
        assert_eq!(LinkRow::Mbps100.interval_frames_for(SIZE_1080P, 60), 1);
    }
}
