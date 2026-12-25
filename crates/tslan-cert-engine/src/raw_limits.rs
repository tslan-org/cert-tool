//! The raw video a listener of the Extended Video Profile takes by the rate
//! of its link (§2), which continues the Basic Video Profile's table.
//!
//! A link rate between two rows takes the lower row.

use crate::media_video::{SIZE_720P, SIZE_1080P};
use crate::video_limits::{NAMED_SIZES, PictureLimit, SIZE_240P, SIZE_2160P, pixels};

/// The picture size the Extended Video Profile adds.
pub const SIZE_4320P: (u16, u16) = (7680, 4320);

/// The frame rates a listener takes raw video at, up to an entry's,
/// without the pull-down.
pub const LISTENER_RATES: [u32; 7] = [24, 25, 30, 50, 60, 100, 120];

const fn limit(size: (u16, u16), frame_rate: u32) -> PictureLimit {
    PictureLimit { size, frame_rate }
}

/// Each row: the link rate in Mb/s it starts at, its name, and the raw
/// video a listener takes there.
const ROWS: [(u32, &str, &[PictureLimit]); 9] = [
    (0, "100 Mb/s", &[limit(SIZE_240P, 30)]),
    (1_000, "1 Gb/s", &[limit(SIZE_720P, 30)]),
    (
        2_500,
        "2.5 Gb/s",
        &[limit(SIZE_1080P, 30), limit(SIZE_720P, 60)],
    ),
    (
        5_000,
        "5 Gb/s",
        &[limit(SIZE_1080P, 60), limit(SIZE_720P, 120)],
    ),
    (
        10_000,
        "10 Gb/s",
        &[limit(SIZE_2160P, 30), limit(SIZE_1080P, 120)],
    ),
    (
        25_000,
        "25 Gb/s",
        &[limit(SIZE_2160P, 60), limit(SIZE_1080P, 120)],
    ),
    (
        40_000,
        "40 Gb/s",
        &[limit(SIZE_4320P, 30), limit(SIZE_2160P, 120)],
    ),
    (
        100_000,
        "100 Gb/s",
        &[limit(SIZE_4320P, 60), limit(SIZE_2160P, 120)],
    ),
    (200_000, "200 Gb/s", &[limit(SIZE_4320P, 120)]),
];

fn row(link_mbps: u32) -> (u32, &'static str, &'static [PictureLimit]) {
    ROWS.into_iter()
        .rev()
        .find(|(from, _, _)| *from <= link_mbps)
        .unwrap_or(ROWS[0])
}

/// The entries of the row a link at `link_mbps` takes.
pub fn listener_raw(link_mbps: u32) -> &'static [PictureLimit] {
    row(link_mbps).2
}

/// The name of that row.
pub fn row_name(link_mbps: u32) -> &'static str {
    row(link_mbps).1
}

/// Whether a link at `link_mbps` takes a row with both samplings, sRGB and
/// BT.709.
pub fn takes_every_sampling(link_mbps: u32) -> bool {
    link_mbps >= 2_500
}

/// Each picture size and frame rate a listener takes on a link at
/// `link_mbps`: every named size up to an entry's, at each of the
/// [`LISTENER_RATES`] up to the entry's.
pub fn required_pictures(link_mbps: u32) -> Vec<((u16, u16), u32)> {
    let entries = listener_raw(link_mbps);
    NAMED_SIZES
        .into_iter()
        .chain([SIZE_4320P])
        .filter_map(|size| {
            let highest = entries
                .iter()
                .filter(|entry| pixels(entry.size) >= pixels(size))
                .map(|entry| entry.frame_rate)
                .max()?;
            Some((size, highest))
        })
        .flat_map(|(size, highest)| {
            LISTENER_RATES
                .into_iter()
                .filter(move |rate| *rate <= highest)
                .map(move |rate| (size, rate))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SrClass;
    use crate::media_raw::{RawFormat, color, sampling};

    #[test]
    fn a_link_rate_between_rows_takes_the_lower_row() {
        for (mbps, name) in [
            (100, "100 Mb/s"),
            (999, "100 Mb/s"),
            (1_000, "1 Gb/s"),
            (2_499, "1 Gb/s"),
            (2_500, "2.5 Gb/s"),
            (5_000, "5 Gb/s"),
            (20_000, "10 Gb/s"),
            (25_000, "25 Gb/s"),
            (50_000, "40 Gb/s"),
            (100_000, "100 Gb/s"),
            (400_000, "200 Gb/s"),
        ] {
            assert_eq!(row_name(mbps), name, "{mbps}");
        }
    }

    #[test]
    fn the_second_entry_of_a_row_counts_too() {
        let highest = |mbps: u32, size: (u16, u16)| {
            required_pictures(mbps)
                .into_iter()
                .filter(|(found, _)| *found == size)
                .map(|(_, rate)| rate)
                .max()
        };
        for (mbps, rates) in [
            (100, [Some(30), None, None, None, None]),
            (1_000, [Some(30), Some(30), None, None, None]),
            (2_500, [Some(60), Some(60), Some(30), None, None]),
            (5_000, [Some(120), Some(120), Some(60), None, None]),
            (10_000, [Some(120), Some(120), Some(120), Some(30), None]),
            (25_000, [Some(120), Some(120), Some(120), Some(60), None]),
            (
                40_000,
                [Some(120), Some(120), Some(120), Some(120), Some(30)],
            ),
            (
                100_000,
                [Some(120), Some(120), Some(120), Some(120), Some(60)],
            ),
            (200_000, [Some(120); 5]),
        ] {
            let sizes = [SIZE_240P, SIZE_720P, SIZE_1080P, SIZE_2160P, SIZE_4320P];
            assert_eq!(sizes.map(|size| highest(mbps, size)), rates, "{mbps}");
        }
        assert_eq!(required_pictures(2_500).len(), 5 + 5 + 3);
        // In three samplings, the 72 and 105 formats of §2.
        assert_eq!(required_pictures(10_000).len() * 3, 72);
        assert_eq!(required_pictures(200_000).len() * 3, 105);
    }

    #[test]
    fn each_required_format_fits_its_link_in_both_classes() {
        for (mbps, _, _) in &ROWS[2..] {
            for (size, rate) in required_pictures(*mbps) {
                let basic = RawFormat::basic(size, rate).expect("a rate of Table 42");
                let format = RawFormat {
                    pixel_format: sampling::YUV444,
                    color_space: color::SRGB,
                    ..basic
                };
                for class in [SrClass::A, SrClass::B] {
                    assert!(
                        format.reserves_within(class, *mbps),
                        "{} at {mbps} Mb/s",
                        format.name()
                    );
                }
            }
        }
    }
}
