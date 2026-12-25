//! The simulated Extended Video device's raw video, and its faults.
//!
//! Its talker lists raw 1080p at 60 frames a second whatever its link, as
//! its source gives it, and refuses it in SET_STREAM_FORMAT where the link
//! cannot carry it. Its transfer function CONTROLs say what its streams
//! carry: a talker's goes back to standard dynamic range when its stream
//! leaves BT.2020 at 10 bits, and a listener's follows the `evt` it
//! receives.

use atdecc::descriptor::DescriptorType;
use atdecc::{AemCommandType, StreamFormat};
use avb_mrp::msrp::TalkerDeclaration;
use tslan_cert_engine::Verdict;
use tslan_cert_engine::media::MOST_STREAM_FORMATS;
use tslan_cert_engine::media_raw::{
    RawFormat, RawHeader, SHARED_RATES, color, depth, most_reserved, reserved_bits_per_second,
    sampling,
};
use tslan_cert_engine::media_video::{SIZE_720P, SIZE_1080P};
use tslan_cert_engine::pics::{Pics, PictureSize, SrClass};
use tslan_cert_engine::raw_limits::{required_pictures, takes_every_sampling};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::class_domain;
use tslan_cert_engine::video_extended::{TRANSFER_FUNCTION, transfer};
use tslan_cert_engine::video_limits::SIZE_240P;

use crate::media::port;
use crate::media_raw::{raw, sizes};
use crate::video_extended::{extended_video_listener, extended_video_talker};
use crate::{Fault, FaultKind, FaultyDut};

/// The color_space values of raw video (IEEE 1722.1-2021, Table
/// 7-139).
const YUV422_PACKED: u16 = 5;
const YUV444_PACKED: u16 = 6;
const RGB_PACKED: u16 = 7;

/// Ways its raw video can break the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtendedRawFault {
    /// EV-04: samples of 10 bits with the least significant bit first.
    TenBitLsbFirst,
    /// EV-05: a talker that sends raw video its link has no room for.
    RawBeyondLink,
    /// EV-05: a listener that is ready for it.
    AcceptsRawBeyondLink,
    /// EV-07: raw video taken in Class B only.
    RawInputClassBOnly,
    /// EV-08: raw 720p at 60 frames a second only.
    No720pRaw,
    /// EV-10: sRGB listed in 4:2:2.
    SrgbIn422,
    /// EV-12: a `pixel_depth` of 8 bits on samples of 10.
    TenBitHeaderSays8,
    /// EV-17: no sRGB accepted, at 2.5 Gb/s.
    No444SrgbInput,
    /// EV-18: an `evt` above 2 taken for a format it does not have.
    RejectsUnknownEvt,
    /// EV-23: HLG sent in BT.709 at 8 bits.
    HlgInBt709,
    /// EV-25: no notification of a new transfer function, on a talker.
    SilentTransferControl,
    /// EV-25: a listener's CONTROL that stays as it was.
    ListenerTransferControlStale,
    /// EV-26: no raw 1080p offered, at 2.5 Gb/s.
    LargestRawMissing,
    /// EV-32: YUV444_PACKED for sRGB.
    RgbClusterSaysYuv444,
}

impl ExtendedRawFault {
    pub const ALL: [Self; 14] = [
        Self::TenBitLsbFirst,
        Self::RawBeyondLink,
        Self::AcceptsRawBeyondLink,
        Self::RawInputClassBOnly,
        Self::No720pRaw,
        Self::SrgbIn422,
        Self::TenBitHeaderSays8,
        Self::No444SrgbInput,
        Self::RejectsUnknownEvt,
        Self::HlgInBt709,
        Self::SilentTransferControl,
        Self::ListenerTransferControlStale,
        Self::LargestRawMissing,
        Self::RgbClusterSaysYuv444,
    ];

    /// Its name, its requirement and what the device does.
    fn row(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::TenBitLsbFirst => (
                "ten-bit-lsb-first",
                "EV-04",
                "packs samples of 10 bits with the least significant bit first",
            ),
            Self::RawBeyondLink => (
                "raw-beyond-link",
                "EV-05",
                "sends raw video that takes over 75 % of its link",
            ),
            Self::AcceptsRawBeyondLink => (
                "accepts-raw-beyond-link",
                "EV-05",
                "declares Listener Ready for raw video that takes over 75 % of its link",
            ),
            Self::RawInputClassBOnly => (
                "raw-input-class-b-only",
                "EV-07",
                "takes raw video in Class B only",
            ),
            Self::No720pRaw => (
                "no-720p-raw",
                "EV-08",
                "offers raw 720p in 8-bit 4:2:2 at 60 frames a second only",
            ),
            Self::SrgbIn422 => ("srgb-in-422", "EV-10", "lists sRGB in 4:2:2"),
            Self::TenBitHeaderSays8 => (
                "ten-bit-header-says-8",
                "EV-12",
                "gives samples of 10 bits a pixel_depth of 8",
            ),
            Self::No444SrgbInput => (
                "no-444-srgb-input",
                "EV-17",
                "accepts no raw video in sRGB, at 2.5 Gb/s",
            ),
            Self::RejectsUnknownEvt => (
                "rejects-unknown-evt",
                "EV-18",
                "takes raw video with an evt above 2 for an unsupported format",
            ),
            Self::HlgInBt709 => ("hlg-in-bt709", "EV-23", "sends HLG in BT.709 at 8 bits"),
            Self::SilentTransferControl => (
                "silent-transfer-control",
                "EV-25",
                "tells no controller of its stream's new transfer function",
            ),
            Self::ListenerTransferControlStale => (
                "listener-transfer-control-stale",
                "EV-25",
                "keeps its transfer function control as it was when its stream's changes",
            ),
            Self::LargestRawMissing => (
                "largest-raw-missing",
                "EV-26",
                "offers no raw 1080p, at 2.5 Gb/s",
            ),
            Self::RgbClusterSaysYuv444 => (
                "rgb-cluster-says-yuv444",
                "EV-32",
                "gives the cluster of its sRGB stream YUV444_PACKED",
            ),
        }
    }
}

impl FaultKind for ExtendedRawFault {
    fn name(&self) -> &'static str {
        self.row().0
    }

    fn requirement(&self) -> &'static str {
        self.row().1
    }

    fn describe(&self) -> &'static str {
        self.row().2
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::LargestRawMissing => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::TenBitLsbFirst
            | Self::RawBeyondLink
            | Self::SrgbIn422
            | Self::TenBitHeaderSays8
            | Self::HlgInBt709
            | Self::SilentTransferControl
            | Self::RgbClusterSaysYuv444 => extended_video_talker(),
            Self::No720pRaw => {
                let mut pics = extended_video_talker();
                if let Some(output) = pics.streams.outputs.last_mut() {
                    *output = port(SrClass::A, raw(SIZE_240P, 30).stream_format());
                }
                pics
            }
            Self::LargestRawMissing => {
                let mut pics = extended_video_talker();
                pics.video.raw_sizes.remove(&PictureSize::Hd1080);
                pics
            }
            Self::RawInputClassBOnly => {
                let mut pics = extended_video_listener();
                if let Some(input) = pics.streams.inputs.last_mut() {
                    *input = port(SrClass::B, raw(SIZE_720P, 30).stream_format());
                }
                pics
            }
            Self::AcceptsRawBeyondLink
            | Self::No444SrgbInput
            | Self::RejectsUnknownEvt
            | Self::ListenerTransferControlStale => extended_video_listener(),
        }
    }
}

/// The DUT's fault, if it is one of these.
pub(crate) fn fault(fault: Option<Fault>) -> Option<ExtendedRawFault> {
    match fault {
        Some(Fault::ExtendedRaw(fault)) => Some(fault),
        _ => None,
    }
}

/// `format` with other samples.
fn sampled(format: RawFormat, pixel_format: u8, pixel_depth: u8, color_space: u8) -> RawFormat {
    RawFormat {
        pixel_format,
        pixel_depth,
        color_space,
        ..format
    }
}

/// Whether `format` may carry HLG or PQ.
fn takes_high_dynamic_range(format: StreamFormat) -> bool {
    RawFormat::of(format).is_some_and(|format| {
        format.color_space == color::BT2020 && format.pixel_depth == depth::BITS_10
    })
}

/// The raw formats a stream output of an Extended Video talker lists.
pub(crate) fn output_formats(pics: &Pics, fault: Option<Fault>) -> Vec<StreamFormat> {
    let fault = self::fault(fault);
    let mut formats = Vec::new();
    for size in sizes(&pics.video.raw_sizes) {
        if size != SIZE_720P || fault != Some(ExtendedRawFault::No720pRaw) {
            formats.push(raw(size, 30));
        }
        if size == SIZE_720P || size == SIZE_1080P {
            formats.push(raw(size, 60));
        }
        if size == SIZE_720P {
            let plain = raw(size, 30);
            formats.extend([
                sampled(plain, sampling::YUV444, depth::BITS_8, color::BT709),
                sampled(plain, sampling::YUV444, depth::BITS_8, color::SRGB),
                sampled(plain, sampling::YUV422, depth::BITS_10, color::BT2020),
                sampled(plain, sampling::YUV444, depth::BITS_10, color::BT2020),
            ]);
            if fault == Some(ExtendedRawFault::SrgbIn422) {
                formats.push(sampled(plain, sampling::YUV422, depth::BITS_8, color::SRGB));
            }
        }
    }
    formats.iter().map(RawFormat::stream_format).collect()
}

/// The raw formats an Extended Video listener lists: what
/// the profile asks for at its link rate, after 720p in BT.2020 at 10 bits
/// where it takes HLG or PQ.
pub(crate) fn input_formats(pics: &Pics, fault: Option<Fault>) -> Vec<StreamFormat> {
    let link_mbps = pics.video.link_rate_mbps;
    let no_srgb = self::fault(fault) == Some(ExtendedRawFault::No444SrgbInput);
    let mut formats = Vec::new();
    if !pics.video_extended.hdr.is_empty() {
        formats.extend(SHARED_RATES.map(|rate| {
            let plain = raw(SIZE_720P, rate);
            sampled(plain, sampling::YUV422, depth::BITS_10, color::BT2020)
        }));
    }
    for (size, rate) in required_pictures(link_mbps) {
        let plain = raw(size, rate);
        formats.push(plain);
        if takes_every_sampling(link_mbps) {
            formats.push(sampled(
                plain,
                sampling::YUV444,
                depth::BITS_8,
                color::BT709,
            ));
            if !no_srgb {
                formats.push(sampled(plain, sampling::YUV444, depth::BITS_8, color::SRGB));
            }
        }
    }
    formats.iter().map(RawFormat::stream_format).collect()
}

/// The share of [`input_formats`] that stream input `index` lists beside
/// `others` formats: all where a descriptor holds them, or else as many as
/// it holds, the inputs for raw video first.
pub(crate) fn input_share(
    pics: &Pics,
    index: u16,
    others: usize,
    fault: Option<Fault>,
) -> Vec<StreamFormat> {
    let formats = input_formats(pics, fault);
    let room = MOST_STREAM_FORMATS.saturating_sub(others).max(1);
    if formats.len() <= room {
        return formats;
    }
    let video = (0u16..)
        .zip(&pics.streams.inputs)
        .filter_map(|(place, input)| Some((place, input.stream_format(&pics.audio)?)))
        .filter(|(_, format)| format.is_video());
    let (raw, compressed): (Vec<_>, Vec<_>) =
        video.partition(|(_, format)| RawFormat::of(*format).is_some());
    let place = raw
        .iter()
        .chain(&compressed)
        .position(|(place, _)| *place == index);
    place
        .and_then(|place| formats.chunks(room).nth(place))
        .unwrap_or_default()
        .to_vec()
}

/// The color_space of the cluster of a stream in `format`.
pub(crate) fn cluster_color_space(format: RawFormat, fault: Option<Fault>) -> u16 {
    let broken = self::fault(fault) == Some(ExtendedRawFault::RgbClusterSaysYuv444);
    match (format.color_space, format.pixel_format) {
        (color::SRGB, _) if !broken => RGB_PACKED,
        (_, sampling::YUV444) => YUV444_PACKED,
        _ => YUV422_PACKED,
    }
}

impl FaultyDut {
    fn extended_raw_fault(&self) -> Option<ExtendedRawFault> {
        fault(self.fault)
    }

    /// The rate of an Extended Video device's link, where its PICS gives
    /// one.
    fn extended_link(&self) -> Option<u32> {
        let link_mbps = self.pics.video.link_rate_mbps;
        (self.pics.claims("video_extended") && link_mbps > 0).then_some(link_mbps)
    }

    /// Whether its link has no room for a stream output in `format` and
    /// `class`, which it then neither takes up nor advertises.
    pub(crate) fn raw_beyond_link(&self, format: StreamFormat, class: SrClass) -> bool {
        let Some((format, link_mbps)) = RawFormat::of(format).zip(self.extended_link()) else {
            return false;
        };
        self.extended_raw_fault() != Some(ExtendedRawFault::RawBeyondLink)
            && !format.reserves_within(class, link_mbps)
    }

    /// Whether it refuses the stream `talker` advertises to an input in
    /// `format`, for its bandwidth or its class.
    pub(crate) fn refuses_raw(&self, format: StreamFormat, talker: &TalkerDeclaration) -> bool {
        let Some(link_mbps) = self
            .extended_link()
            .filter(|_| RawFormat::of(format).is_some())
        else {
            return false;
        };
        let class = if talker.priority == class_domain(SrClass::A).priority {
            SrClass::A
        } else {
            SrClass::B
        };
        let reserved =
            reserved_bits_per_second(talker.max_frame_size, talker.max_interval_frames, class);
        let fault = self.extended_raw_fault();
        let too_wide = reserved > most_reserved(link_mbps)
            && fault != Some(ExtendedRawFault::AcceptsRawBeyondLink);
        too_wide || (class == SrClass::A && fault == Some(ExtendedRawFault::RawInputClassBOnly))
    }

    /// Whether it takes a raw AVTPDU for one in another format by its
    /// `evt`.
    pub(crate) fn refuses_event(&self, avtpdu: &[u8]) -> bool {
        self.extended_raw_fault() == Some(ExtendedRawFault::RejectsUnknownEvt)
            && RawHeader::parse(avtpdu).is_some_and(|header| header.event > transfer::PQ)
    }

    /// The place of the transfer function CONTROL of a stream.
    fn transfer_control(&self, stream: (DescriptorType, u16)) -> Option<usize> {
        self.extended_video.controls.iter().position(|control| {
            (control.control_type, control.stream) == (TRANSFER_FUNCTION, stream)
        })
    }

    /// Has stream input `index`'s CONTROL follow the `evt` of a frame's
    /// first AVTPDU, and tells the registered controllers when it changes.
    pub(crate) fn follow_event(&mut self, index: usize, avtpdu: &[u8], out: &mut Vec<Emission>) {
        let stream = (
            DescriptorType::STREAM_INPUT,
            u16::try_from(index).unwrap_or(u16::MAX),
        );
        let Some(place) = self.transfer_control(stream) else {
            return;
        };
        let Some(header) = RawHeader::parse(avtpdu)
            .filter(|header| header.line_number == 1 && header.i_seq_num == 0)
        else {
            return;
        };
        let control = &mut self.extended_video.controls[place];
        let event = u16::from(header.event);
        let now = if control.options.contains(&event) {
            event
        } else {
            u16::from(transfer::SDR)
        };
        let stale = fault(self.fault) == Some(ExtendedRawFault::ListenerTransferControlStale);
        if control.current != Some(now) && !stale {
            control.current = Some(now);
            self.tell_transfer(place, out);
        }
    }

    /// Whether a stream may carry the transfer function `value` as it is
    /// now.
    pub(crate) fn may_carry(&self, stream: (DescriptorType, u16), value: u16) -> bool {
        let format = self
            .srp
            .outputs
            .get(usize::from(stream.1))
            .map(|output| output.payload.format());
        value == u16::from(transfer::SDR)
            || self.extended_raw_fault() == Some(ExtendedRawFault::HlgInBt709)
            || format.is_some_and(takes_high_dynamic_range)
    }

    /// Gives stream output `index` the transfer function its CONTROL says,
    /// which goes back to standard dynamic range where the output's format
    /// takes no other.
    pub(crate) fn apply_transfer(&mut self, index: u16) {
        let stream = (DescriptorType::STREAM_OUTPUT, index);
        let Some(place) = self.transfer_control(stream) else {
            return;
        };
        let mut value = self.extended_video.controls[place].current.unwrap_or(0);
        if !self.may_carry(stream, value) {
            value = u16::from(transfer::SDR);
            self.extended_video.controls[place].current = Some(value);
            self.extended_video.untold.push(place);
        }
        if let Some(output) = self.srp.outputs.get_mut(usize::from(index)) {
            output.payload.set_transfer_function(value as u8);
        }
    }

    /// Whether a fault keeps it from telling other controllers of a change
    /// that `command` made.
    pub(crate) fn transfer_mutes(&self, command: AemCommandType) -> bool {
        command == AemCommandType::SET_CONTROL
            && self.extended_raw_fault() == Some(ExtendedRawFault::SilentTransferControl)
    }

    /// Tells the registered controllers of each CONTROL that changed with
    /// its stream's format.
    pub(crate) fn tell_transfers(&mut self, out: &mut Vec<Emission>) {
        for place in std::mem::take(&mut self.extended_video.untold) {
            if self.extended_raw_fault() != Some(ExtendedRawFault::SilentTransferControl) {
                self.tell_transfer(place, out);
            }
        }
    }

    /// The unsolicited GET_CONTROL of a CONTROL's new value.
    fn tell_transfer(&mut self, place: usize, out: &mut Vec<Emission>) {
        let control = &self.extended_video.controls[place];
        let mut payload = DescriptorType::CONTROL.0.to_be_bytes().to_vec();
        payload.extend(control.index.to_be_bytes());
        payload.extend(control.value_octets(control.current.unwrap_or_default()));
        self.notify(AemCommandType::GET_CONTROL, &payload, None, out);
    }

    /// Sets stream output `index` to `format`, as SET_STREAM_FORMAT does.
    #[cfg(test)]
    fn set_output_format(&mut self, index: u16, format: RawFormat) -> atdecc::AemStatus {
        let mut payload = DescriptorType::STREAM_OUTPUT.0.to_be_bytes().to_vec();
        payload.extend(index.to_be_bytes());
        payload.extend(format.stream_format().0.to_be_bytes());
        let command = AemCommandType::SET_STREAM_FORMAT;
        self.media_aem_response(0, command, &payload).0
    }
}

#[cfg(test)]
mod tests {
    use atdecc::AemStatus;
    use tslan_cert_engine::video_limits::SIZE_2160P;

    use super::*;

    const RAW_OUTPUT: u16 = 4;
    const RAW_INPUT: usize = 3;

    fn dut(pics: &Pics, fault: Option<ExtendedRawFault>) -> FaultyDut {
        FaultyDut::for_pics(pics, fault.map(Fault::ExtendedRaw), false)
    }

    fn deep(size: (u16, u16)) -> RawFormat {
        sampled(
            raw(size, 30),
            sampling::YUV422,
            depth::BITS_10,
            color::BT2020,
        )
    }

    fn set_transfer(dut: &mut FaultyDut, value: u8) -> AemStatus {
        let mut payload = DescriptorType::CONTROL.0.to_be_bytes().to_vec();
        payload.extend(dut.extended_video.controls[0].index.to_be_bytes());
        payload.push(value);
        let command = AemCommandType::SET_CONTROL;
        dut.extended_video_aem_response(command, &payload).0
    }

    #[test]
    fn a_talker_takes_up_only_what_its_link_carries() {
        let too_wide = raw(SIZE_1080P, 60);
        let pics = extended_video_talker();
        let listed = output_formats(&pics, None);
        assert!(listed.contains(&too_wide.stream_format()));
        let mut good = dut(&pics, None);
        assert_eq!(
            good.set_output_format(RAW_OUTPUT, too_wide),
            AemStatus::BAD_ARGUMENTS
        );
        assert_eq!(
            good.set_output_format(RAW_OUTPUT, raw(SIZE_1080P, 30)),
            AemStatus::SUCCESS
        );
        let mut broken = dut(&pics, Some(ExtendedRawFault::RawBeyondLink));
        assert_eq!(
            broken.set_output_format(RAW_OUTPUT, too_wide),
            AemStatus::SUCCESS
        );
    }

    #[test]
    fn hlg_is_sent_in_bt_2020_at_10_bits_only() {
        let mut dut = dut(&extended_video_talker(), None);
        assert_eq!(
            set_transfer(&mut dut, transfer::HLG),
            AemStatus::BAD_ARGUMENTS
        );
        let format = deep(SIZE_720P);
        assert_eq!(
            dut.set_output_format(RAW_OUTPUT, format),
            AemStatus::SUCCESS
        );
        assert_eq!(set_transfer(&mut dut, transfer::HLG), AemStatus::SUCCESS);
        let plain = raw(SIZE_720P, 30);
        assert_eq!(dut.set_output_format(RAW_OUTPUT, plain), AemStatus::SUCCESS);
        assert_eq!(dut.extended_video.controls[0].current, Some(0));
        assert_eq!(dut.extended_video.untold, [0]);
    }

    #[test]
    fn a_listeners_control_follows_the_event_at_a_frames_start() {
        use tslan_cert_engine::media_raw::{RawTweaks, raw_avtpdu};
        let mut dut = dut(&extended_video_listener(), None);
        let mut after = |event: u8, index: usize| {
            let tweaks = RawTweaks {
                event,
                ..RawTweaks::default()
            };
            let avtpdu = raw_avtpdu(&deep(SIZE_720P), 1, 0, index, 0, tweaks).expect("raw");
            dut.follow_event(RAW_INPUT, &avtpdu, &mut Vec::new());
            dut.extended_video.controls[0].current
        };
        assert_eq!(after(1, 0), Some(1));
        assert_eq!(after(0, 1), Some(1));
        assert_eq!(after(5, 0), Some(0));
        assert_eq!(after(2, 0), Some(0));
    }

    #[test]
    fn a_listener_refuses_raw_video_over_three_quarters_of_its_link() {
        let format = raw(SIZE_720P, 30).stream_format();
        let advertised = |priority: u8, frames: u16| TalkerDeclaration {
            stream_id: 1,
            destination: avb_mrp::MacAddress([0x91, 0xe0, 0xf0, 0, 0xfe, 0]),
            vlan_id: 2,
            max_frame_size: 1312,
            max_interval_frames: frames,
            priority,
            rank: true,
            accumulated_latency: 0,
            failure: None,
            event: avb_mrp::mrpdu::Event::New,
        };
        let (class_a, class_b) = (3, 2);
        let pics = extended_video_listener();
        let good = dut(&pics, None);
        assert!(!good.refuses_raw(format, &advertised(class_a, 21)));
        assert!(good.refuses_raw(format, &advertised(class_a, 22)));
        assert!(!good.refuses_raw(format, &advertised(class_b, 43)));
        assert!(good.refuses_raw(format, &advertised(class_b, 44)));
        let open = dut(&pics, Some(ExtendedRawFault::AcceptsRawBeyondLink));
        assert!(!open.refuses_raw(format, &advertised(class_a, 22)));
    }

    #[test]
    fn a_faster_listener_lists_more() {
        let mut pics = extended_video_listener();
        pics.video.link_rate_mbps = 10_000;
        let formats = input_formats(&pics, None);
        assert!(formats.contains(&raw(SIZE_2160P, 30).stream_format()));
        assert!(formats.contains(&raw(SIZE_1080P, 120).stream_format()));
        assert!(!formats.contains(&raw(SIZE_2160P, 48).stream_format()));
        pics.video.link_rate_mbps = 1_000;
        pics.video_extended.hdr.clear();
        assert_eq!(input_formats(&pics, None).len(), 2 * 3);
    }

    #[test]
    fn no_sample_lists_more_formats_than_a_descriptor_holds() {
        for pics in crate::sample_pics() {
            let dut = dut(&pics, None);
            let inputs = dut.srp.inputs.iter().map(|input| input.format);
            let outputs = dut.srp.outputs.iter().map(|output| output.payload.format());
            let listed = |descriptor_type, formats: Vec<StreamFormat>| {
                for (index, format) in (0u16..).zip(formats) {
                    let count = dut.media_formats(descriptor_type, index, format).len();
                    assert!(count <= MOST_STREAM_FORMATS, "{format:?}: {count}");
                }
            };
            listed(DescriptorType::STREAM_INPUT, inputs.collect());
            listed(DescriptorType::STREAM_OUTPUT, outputs.collect());
        }
    }

    #[test]
    fn a_listeners_inputs_share_out_every_format() {
        let mut pics = extended_video_listener();
        for link_mbps in [
            1_000, 2_500, 5_000, 10_000, 25_000, 40_000, 100_000, 200_000,
        ] {
            pics.video.link_rate_mbps = link_mbps;
            let dut = dut(&pics, None);
            let input = DescriptorType::STREAM_INPUT;
            let mut listed = Vec::new();
            for index in dut.video_streams(input) {
                let own =
                    dut.media_formats(input, index, dut.srp.inputs[usize::from(index)].format);
                assert!(
                    own.len() <= MOST_STREAM_FORMATS,
                    "{link_mbps}: {}",
                    own.len()
                );
                listed.extend(own);
            }
            let missing = input_formats(&pics, None)
                .into_iter()
                .filter(|format| !listed.contains(format));
            assert_eq!(missing.count(), 0, "{link_mbps}");
        }
    }
}
