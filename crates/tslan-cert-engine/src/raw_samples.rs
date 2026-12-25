//! The samples of raw video lines, packed as RFC 4175, §4.3, orders them
//! (Extended Video Profile, §1.1), a test picture in every packing, and
//! what a line's octets say of the packing a talker used.
//!
//! Without a known picture the packing shows only in statistics. In a
//! picture that is not flat, a sample differs little from the next one of
//! its component when the line is read as it was packed, and chroma stays
//! nearer the middle of the scale than luma, and varies less.

use crate::media_raw::{RawFormat, RawHeader, color, depth, sampling};

/// Which bit of a 10-bit sample goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitOrder {
    /// The most significant, as RFC 4175 has it.
    High,
    Low,
}

/// Octet `place` of a line of samples that `sample` gives by their place.
pub fn packed_octet(bits: u8, order: BitOrder, place: usize, sample: impl Fn(usize) -> u16) -> u8 {
    if bits == 8 {
        return sample(place) as u8;
    }
    let group = place / 5 * 4;
    let part = place % 5;
    let earlier = |shift: usize| (sample(group + part - 1), shift);
    let octet = match (order, part) {
        (BitOrder::High, 0) => sample(group) >> 2,
        (BitOrder::High, 4) => sample(group + 3),
        (BitOrder::High, _) => {
            let (before, shift) = earlier(8 - 2 * part);
            before << shift | sample(group + part) >> (2 + 2 * part)
        }
        (BitOrder::Low, 0) => sample(group),
        (BitOrder::Low, 4) => sample(group + 3) >> 2,
        (BitOrder::Low, _) => {
            let (before, shift) = earlier(10 - 2 * part);
            sample(group + part) << (2 * part) | before >> shift
        }
    };
    octet as u8
}

/// The samples in `octets`, as many as they hold whole.
pub fn unpack(bits: u8, order: BitOrder, octets: &[u8]) -> Vec<u16> {
    if bits == 8 {
        return octets.iter().copied().map(u16::from).collect();
    }
    (0..octets.len() * 8 / 10)
        .map(|index| {
            let place = index * 10 / 8;
            let within = index % 4 * 2;
            let pair = [octets[place], octets[place + 1]];
            let word = match order {
                BitOrder::High => u16::from_be_bytes(pair) >> (6 - within),
                BitOrder::Low => u16::from_le_bytes(pair) >> within,
            };
            word & 0x3ff
        })
        .collect()
}

/// The bits of a sample in `format`, `None` where the profiles give no
/// packing.
fn sample_bits(format: &RawFormat) -> Option<u8> {
    format.pixel_group()?;
    Some(if format.pixel_depth == depth::BITS_10 {
        10
    } else {
        8
    })
}

/// The samples after which a line's components come again.
fn cycle(format: &RawFormat) -> usize {
    if format.pixel_format == sampling::YUV444 {
        3
    } else {
        4
    }
}

/// The places of luma and of chroma within a cycle, none for sRGB.
fn luma_and_chroma(format: &RawFormat) -> Option<(&'static [usize], &'static [usize])> {
    match (format.color_space, format.pixel_format) {
        (color::SRGB, _) => None,
        (_, sampling::YUV444) => Some((&[1], &[0, 2])),
        _ => Some((&[1, 3], &[0, 2])),
    }
}

/// Sample `index` of a line of the test picture: eight grey bars in 8-bit
/// 4:2:2, and in the others a ramp from dark to light with a little
/// color.
fn test_sample(format: &RawFormat, index: usize) -> u16 {
    let width = usize::from(format.width).max(1);
    let (pixel, component) = if format.pixel_format == sampling::YUV444 {
        (index / 3, index % 3)
    } else {
        (index / 2, index % 2)
    };
    let scale = if format.pixel_depth == depth::BITS_10 {
        4
    } else {
        1
    };
    let ramp = |from: usize, span: usize| from * scale + pixel.min(width) * span * scale / width;
    let is_srgb = format.color_space == color::SRGB;
    let value = if format.is_basic() {
        let bar = (pixel / width.div_ceil(8)).min(7);
        [0x80, 0x20 + 0x18 * bar][component]
    } else if is_srgb {
        ramp(0x18 + 4 * component, 200)
    } else if component == 1 {
        ramp(0x18, 200)
    } else {
        ramp(0x7c, 8)
    };
    value as u16
}

/// Fills `video` with the test picture in `format`, from octet `first` of
/// a line, and with zeros after the line's last sample.
pub(crate) fn fill(format: &RawFormat, order: BitOrder, first: usize, video: &mut [u8]) {
    let (Some(bits), Some(line)) = (sample_bits(format), format.line_octets()) else {
        return;
    };
    for (place, octet) in (first..).zip(video) {
        *octet = if place < line {
            packed_octet(bits, order, place, |index| test_sample(format, index))
        } else {
            0
        };
    }
}

/// Puts a stream's lines together again from its AVTPDUs.
#[derive(Debug, Default)]
pub struct LineCollector {
    line: Option<(RawHeader, Vec<u8>)>,
}

impl LineCollector {
    /// Takes the stream's next AVTPDU: the line before it, its number and
    /// its octets with the padding, when `avtpdu` starts another and all of
    /// that one came.
    pub fn take(&mut self, header: &RawHeader, avtpdu: &[u8]) -> Option<(u16, Vec<u8>)> {
        let start = crate::media_raw::HEADER;
        let video = avtpdu.get(start..start + header.payload)?;
        let previous = self.line.take();
        let follows = previous
            .as_ref()
            .is_some_and(|(last, _)| header.sequence == last.sequence.wrapping_add(1));
        if header.i_seq_num == 0 {
            self.line = Some((*header, video.to_vec()));
            return previous
                .filter(|_| follows)
                .map(|(last, octets)| (last.line_number, octets));
        }
        if let Some((last, mut octets)) = previous
            && follows
            && last.line_number == header.line_number
        {
            octets.extend_from_slice(video);
            self.line = Some((*header, octets));
        }
        None
    }
}

/// The sum of the samples at one place of a cycle, of their squares and of
/// their distances from the middle of the scale.
#[derive(Debug, Clone, Copy, Default)]
struct Component {
    count: f64,
    sum: f64,
    squares: f64,
    distance: f64,
}

impl Component {
    fn add(&mut self, sample: u16, middle: f64) {
        let value = f64::from(sample);
        self.count += 1.0;
        self.sum += value;
        self.squares += value * value;
        self.distance += (value - middle).abs();
    }

    fn merged(self, other: Self) -> Self {
        Self {
            count: self.count + other.count,
            sum: self.sum + other.sum,
            squares: self.squares + other.squares,
            distance: self.distance + other.distance,
        }
    }

    fn deviation(&self) -> f64 {
        let mean = self.sum / self.count.max(1.0);
        (self.squares / self.count.max(1.0) - mean * mean)
            .max(0.0)
            .sqrt()
    }

    fn spread(&self) -> f64 {
        self.distance / self.count.max(1.0)
    }
}

/// One way to read a line: the order of the bits, and the samples after
/// which a component comes again.
#[derive(Debug, Clone, Copy)]
struct Reading {
    order: BitOrder,
    cycle: usize,
    /// The differences between neighboring samples of a component, and how
    /// many there were.
    steps: (f64, f64),
}

impl Reading {
    fn roughness(&self) -> f64 {
        self.steps.0 / self.steps.1.max(1.0)
    }

    fn name(&self, bits: u8) -> String {
        let cycle = if self.cycle == 3 { "4:4:4" } else { "4:2:2" };
        match (bits, self.order) {
            (8, _) => format!("{cycle} with one sample an octet"),
            (_, BitOrder::High) => format!("{cycle} with the most significant bit first"),
            (_, BitOrder::Low) => format!("{cycle} with the least significant bit first"),
        }
    }
}

/// What a picture says of its packing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packing {
    /// It reads best as its format is packed.
    AsSpecified,
    /// It does not, and why.
    Wrong(String),
    /// The picture cannot tell, and why.
    Unclear(String),
}

/// Gathers a stream's lines in one format, and judges how they are packed.
#[derive(Debug, Clone)]
pub struct PackingCheck {
    format: RawFormat,
    bits: u8,
    readings: Vec<Reading>,
    components: Vec<Component>,
    short: Option<String>,
    /// The lines taken.
    pub lines: usize,
    /// YCbCr samples in the codes BT.709 and BT.2020 keep for timing.
    pub timing_codes: usize,
}

impl PackingCheck {
    /// `None` for a format whose packing the profiles do not give.
    pub fn new(format: RawFormat) -> Option<Self> {
        let bits = sample_bits(&format)?;
        let own = cycle(&format);
        let orders: &[BitOrder] = if bits == 8 {
            &[BitOrder::High]
        } else {
            &[BitOrder::High, BitOrder::Low]
        };
        let readings = orders
            .iter()
            .flat_map(|order| {
                [own, 7 - own].map(|cycle| Reading {
                    order: *order,
                    cycle,
                    steps: (0.0, 0.0),
                })
            })
            .collect();
        Some(Self {
            format,
            bits,
            readings,
            components: vec![Component::default(); own],
            short: None,
            lines: 0,
            timing_codes: 0,
        })
    }

    fn full_scale(&self) -> f64 {
        f64::from((1u16 << self.bits) - 1)
    }

    /// Takes the octets of a line, padding included.
    pub fn take(&mut self, line_number: u16, octets: &[u8]) {
        let line = self.format.line_octets().unwrap_or(0);
        self.lines += 1;
        let Some(video) = octets.get(..line) else {
            self.short.get_or_insert_with(|| {
                format!(
                    "line {line_number} has {} octets of video, where its samples take {line}",
                    octets.len()
                )
            });
            return;
        };
        let mut unpacked: Option<(BitOrder, Vec<u16>)> = None;
        for reading in &mut self.readings {
            if unpacked
                .as_ref()
                .is_none_or(|(order, _)| *order != reading.order)
            {
                unpacked = Some((reading.order, unpack(self.bits, reading.order, video)));
            }
            let Some((_, samples)) = &unpacked else {
                continue;
            };
            for (sample, next) in samples.iter().zip(&samples[reading.cycle..]) {
                reading.steps.0 += f64::from(sample.abs_diff(*next));
                reading.steps.1 += 1.0;
            }
        }
        let samples = unpack(self.bits, BitOrder::High, video);
        let middle = self.full_scale() / 2.0;
        let cycle = self.components.len();
        for (place, sample) in samples.iter().enumerate() {
            self.components[place % cycle].add(*sample, middle);
        }
        if self.format.color_space != color::SRGB {
            let kept = if self.bits == 8 { 1 } else { 4 };
            let highest = (1u16 << self.bits) - kept;
            self.timing_codes += samples
                .iter()
                .filter(|sample| **sample < kept || **sample >= highest)
                .count();
        }
    }

    /// Judges the lines taken.
    pub fn judge(&self) -> Packing {
        /// Of the full scale: the least deviation of a picture that is not
        /// flat, and the least step that a wrong reading makes.
        const FLAT: f64 = 0.02;
        const ROUGH: f64 = 0.005;
        if let Some(short) = &self.short {
            return Packing::Wrong(short.clone());
        }
        if self.lines == 0 {
            return Packing::Unclear("no whole line came".to_owned());
        }
        let scale = self.full_scale();
        let merged = |places: &[usize]| {
            places
                .iter()
                .filter_map(|place| self.components.get(*place).copied())
                .fold(Component::default(), Component::merged)
        };
        let own = &self.readings[0];
        let better = self.readings[1..]
            .iter()
            .filter(|_| own.roughness() > ROUGH * scale)
            .filter(|reading| reading.roughness() * 2.0 < own.roughness())
            .min_by(|one, other| one.roughness().total_cmp(&other.roughness()));
        if let Some(better) = better {
            return Packing::Wrong(format!(
                "neighboring samples differ by {:.1} on average as the format is packed, and by \
                 {:.1} read as {}",
                own.roughness(),
                better.roughness(),
                better.name(self.bits)
            ));
        }
        let Some((luma, chroma)) = luma_and_chroma(&self.format) else {
            let flat = merged(&[0, 1, 2]).deviation() < FLAT * scale;
            return if flat {
                Packing::Unclear("the picture is too flat to show its packing".to_owned())
            } else {
                Packing::AsSpecified
            };
        };
        let bright = merged(luma);
        let mut unclear = None;
        for place in chroma {
            let colour = merged(&[*place]);
            let farther = colour.spread() > bright.spread();
            let livelier = colour.deviation() > bright.deviation();
            let told = format!(
                "sample {} of each {} is {:.0} from the middle of the scale and deviates by {:.0}, \
                 and the luma samples by {:.0} and {:.0}",
                place + 1,
                self.components.len(),
                colour.spread(),
                colour.deviation(),
                bright.spread(),
                bright.deviation()
            );
            if farther && livelier && colour.deviation() > FLAT * scale {
                return Packing::Wrong(format!("{told}, so it is not chroma"));
            }
            if farther || livelier {
                unclear.get_or_insert(told);
            }
        }
        if bright.deviation() < FLAT * scale {
            return Packing::Unclear("the picture is too flat to show its packing".to_owned());
        }
        unclear.map_or(Packing::AsSpecified, Packing::Unclear)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_raw::{RawTweaks, raw_avtpdu};
    use crate::media_video::SIZE_720P;

    const PACKINGS: [(u8, u8, u8); 6] = [
        (depth::BITS_8, sampling::YUV422, color::BT709),
        (depth::BITS_8, sampling::YUV444, color::BT709),
        (depth::BITS_8, sampling::YUV444, color::SRGB),
        (depth::BITS_10, sampling::YUV422, color::BT2020),
        (depth::BITS_10, sampling::YUV444, color::BT2020),
        (depth::BITS_10, sampling::YUV444, color::SRGB),
    ];

    fn format((pixel_depth, pixel_format, color_space): (u8, u8, u8)) -> RawFormat {
        RawFormat {
            pixel_depth,
            pixel_format,
            color_space,
            ..RawFormat::basic(SIZE_720P, 30).expect("a rate of Table 42")
        }
    }

    /// The judgement of 40 lines of `format`, each octet of video changed
    /// by `change`.
    fn judged(
        format: RawFormat,
        tweaks: RawTweaks,
        change: impl Fn(&mut Vec<u8>),
    ) -> (Packing, PackingCheck) {
        let mut check = PackingCheck::new(format).expect("a packing");
        let mut lines = LineCollector::default();
        for index in 0..41 * format.avtpdus_per_line().unwrap() {
            let mut avtpdu = raw_avtpdu(&format, 1, index as u8, index, 0, tweaks).unwrap();
            change(&mut avtpdu);
            let header = RawHeader::parse(&avtpdu).unwrap();
            if let Some((number, octets)) = lines.take(&header, &avtpdu) {
                check.take(number, &octets);
            }
        }
        assert_eq!(check.lines, 40);
        (check.judge(), check)
    }

    #[test]
    fn ten_bits_pack_as_rfc_4175_has_them() {
        let samples = [0x3ff, 0x000, 0x201, 0x155];
        let packed = |order| -> Vec<u8> {
            (0..5)
                .map(|place| packed_octet(10, order, place, |index| samples[index]))
                .collect()
        };
        assert_eq!(packed(BitOrder::High), [0xff, 0xc0, 0x08, 0x05, 0x55]);
        assert_eq!(packed(BitOrder::Low), [0xff, 0x03, 0x10, 0x60, 0x55]);
        for order in [BitOrder::High, BitOrder::Low] {
            assert_eq!(unpack(10, order, &packed(order)), samples);
        }
        assert_eq!(unpack(8, BitOrder::High, &[1, 2, 3]), [1, 2, 3]);
    }

    #[test]
    fn the_test_picture_reads_as_it_is_packed() {
        for packing in PACKINGS {
            let (packing_found, check) = judged(format(packing), RawTweaks::default(), |_| {});
            assert_eq!(packing_found, Packing::AsSpecified, "{packing:?}");
            assert_eq!(check.timing_codes, 0, "{packing:?}");
        }
    }

    #[test]
    fn the_least_significant_bit_first_is_found() {
        let tweaks = RawTweaks {
            low_bits_first: true,
            ..RawTweaks::default()
        };
        for packing in &PACKINGS[3..] {
            let (found, _) = judged(format(*packing), tweaks, |_| {});
            assert!(matches!(found, Packing::Wrong(_)), "{packing:?}: {found:?}");
        }
    }

    #[test]
    fn luma_in_the_place_of_chroma_is_found() {
        let (found, _) = judged(format(PACKINGS[1]), RawTweaks::default(), |avtpdu| {
            let first = usize::from(avtpdu[29]) * 1280;
            for (place, octet) in (first..).zip(&mut avtpdu[32..]) {
                let ramp = (0x18 + place / 3 * 200 / 1280) as u8;
                *octet = if place % 3 == 0 { ramp } else { 0x80 };
            }
        });
        assert!(matches!(found, Packing::Wrong(_)), "{found:?}");
    }

    #[test]
    fn a_fourth_octet_in_each_pixel_is_found() {
        let (found, _) = judged(format(PACKINGS[2]), RawTweaks::default(), |avtpdu| {
            let first = usize::from(avtpdu[29]) * 1280;
            for (place, octet) in (first..).zip(&mut avtpdu[32..]) {
                let ramp = (0x18 + place / 4 * 200 / 1280) as u8;
                *octet = if place % 4 == 3 { 0 } else { ramp };
            }
        });
        assert!(matches!(found, Packing::Wrong(_)), "{found:?}");
    }

    #[test]
    fn a_flat_picture_does_not_tell() {
        for packing in PACKINGS {
            let format = format(packing);
            let (bits, grey) = if packing.0 == depth::BITS_10 {
                (10, 0x200)
            } else {
                (8, 0x80)
            };
            let payload = format.payload_octets().unwrap();
            let (found, _) = judged(format, RawTweaks::default(), |avtpdu| {
                let first = usize::from(avtpdu[29]) * payload;
                for (place, octet) in (first..).zip(&mut avtpdu[32..]) {
                    *octet = packed_octet(bits, BitOrder::High, place, |_| grey);
                }
            });
            assert!(
                matches!(found, Packing::Unclear(_)),
                "{packing:?}: {found:?}"
            );
        }
    }

    #[test]
    fn a_line_with_too_few_octets_is_found() {
        let format = format(PACKINGS[4]);
        let mut check = PackingCheck::new(format).expect("a packing");
        check.take(7, &[0x80; 4_000]);
        assert!(matches!(check.judge(), Packing::Wrong(_)));
    }
}
