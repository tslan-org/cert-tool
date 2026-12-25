//! Raw video in the simulated DUT, and the faults of the Basic Video
//! Profile's formats, picture sizes, raw video and timing.
//!
//! A raw stream output sends pictures a line at a time, evenly over each
//! frame period. A listener's inputs list raw video at the picture sizes
//! its PICS gives, at every frame rate the profile asks for.

use atdecc::StreamFormat;
use tslan_cert_engine::media_model::VideoClusterFormat;
use tslan_cert_engine::media_raw::{
    RawFormat, RawHeader, RawTweaks, SHARED_RATES, color, depth, raw_avtpdu, sampling,
};
use tslan_cert_engine::media_video::{
    CLASS_B_TRANSIT, SIZE_720P, SIZE_1080P, h264_stream_format, is_h264, mjpeg_stream_format,
};
use tslan_cert_engine::pics::{Pics, PictureSize, SrClass, StreamPortPics};
use tslan_cert_engine::video_limits::{LinkRow, SIZE_240P};
use tslan_cert_engine::{MILLISECOND, Nanos, SECOND, Verdict};

use crate::extended_raw::{self, ExtendedRawFault};
use crate::media::{port, video_listener, video_listener_at, video_talker, video_talker_with};
use crate::streams::{StreamPayload, TalkerFrame};
use crate::{Fault, FaultKind, FaultyDut};

/// A requirement on the video formats, sizes or timing broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoFault {
    /// BV-02: compressed video offered at 60 frames a second only.
    OnlySixtyOffered,
    /// BV-07: 720p at 30 frames a second in H.264 level 4.0.
    LevelAboveNeed,
    /// BV-07: H.264 offered at 240p only.
    H264At240pOnly,
    /// BV-13: two frames an interval reserved for 720p at 30 frames a
    /// second.
    Wide720pInterval,
    /// BV-24: Listener Asking Failed for a stream of over one frame an
    /// interval.
    RefusesWideReservation,
    /// BV-27: a raw picture size in the PICS that no input lists.
    RawSizeUnlisted,
    /// BV-35: 30 frames a second from an output that says 24.
    MoreFramesThanRate,
    /// BV-39: a listener that stops once it sees raw video it does not
    /// list.
    StopsAfterUnlisted,
    /// BV-40: presentation times that leave out the frame period, so a
    /// frame's last AVTPDUs are late.
    LateVideo,
    /// BV-43: a raw cluster at another size than its stream.
    ClusterSizeMismatch,
    /// BV-44: raw video in 4:4:4 only.
    Raw444Only,
    /// BV-45: raw 240p at 60 frames a second only.
    Raw240pAt60Only,
    /// BV-46: no compressed video at 1080p, at 1 Gb/s.
    No1080pCompressed,
    /// BV-47: raw 1080p without raw 720p.
    Raw1080pWithout720p,
    /// BV-48: raw video in 4:2:0 listed.
    Raw420Listed,
    /// BV-49: `num_lines` 1.
    NumLinesSet,
    /// BV-50: lines numbered from 0.
    LinesFromZero,
    /// BV-51: a MaxIntervalFrames rounded down.
    ReservationRoundedDown,
    /// BV-52: raw video in Class B presented 2 ms after it is sent.
    ShortPresentation,
    /// BV-53: raw video in Class B from a talker with Class A.
    RawInClassB,
    /// BV-54: no raw 720p accepted, at 1 Gb/s.
    No720pRawAccepted,
    /// BV-55: no MJPEG at 1080p accepted, at 1 Gb/s.
    No1080pMjpegAccepted,
    /// BV-56: H.264 decoded up to level 4.0 only, at 1 Gb/s.
    DecoderStopsAt4,
    /// BV-60: a wide reservation kept up when a listener has no bandwidth.
    NoFallback,
    /// BV-61: a whole-picture listener's `path_latency` without the frame
    /// period.
    ShortWholePictureLatency,
}

impl VideoFault {
    /// Every one of them.
    pub const ALL: [Self; 25] = [
        Self::OnlySixtyOffered,
        Self::LevelAboveNeed,
        Self::H264At240pOnly,
        Self::Wide720pInterval,
        Self::RefusesWideReservation,
        Self::RawSizeUnlisted,
        Self::MoreFramesThanRate,
        Self::StopsAfterUnlisted,
        Self::LateVideo,
        Self::ClusterSizeMismatch,
        Self::Raw444Only,
        Self::Raw240pAt60Only,
        Self::No1080pCompressed,
        Self::Raw1080pWithout720p,
        Self::Raw420Listed,
        Self::NumLinesSet,
        Self::LinesFromZero,
        Self::ReservationRoundedDown,
        Self::ShortPresentation,
        Self::RawInClassB,
        Self::No720pRawAccepted,
        Self::No1080pMjpegAccepted,
        Self::DecoderStopsAt4,
        Self::NoFallback,
        Self::ShortWholePictureLatency,
    ];

    /// Its name, its requirement and what the device does.
    fn row(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::OnlySixtyOffered => (
                "only-60-fps-offered",
                "BV-02",
                "offers its compressed video at 60 frames a second only",
            ),
            Self::LevelAboveNeed => (
                "h264-level-above-need",
                "BV-07",
                "sends 720p at 30 frames a second in H.264 level 4.0",
            ),
            Self::H264At240pOnly => ("h264-240p-only", "BV-07", "offers H.264 at 240p only"),
            Self::Wide720pInterval => (
                "wide-720p-interval",
                "BV-13",
                "reserves 2 frames an interval for 720p at 30 frames a second",
            ),
            Self::RefusesWideReservation => (
                "refuses-wide-video-reservation",
                "BV-24",
                "refuses a video stream of over one frame an interval",
            ),
            Self::RawSizeUnlisted => (
                "raw-size-unlisted",
                "BV-27",
                "says it takes raw 720p and lists raw 240p only",
            ),
            Self::MoreFramesThanRate => (
                "more-frames-than-rate",
                "BV-35",
                "sends 30 frames a second and says 24",
            ),
            Self::StopsAfterUnlisted => (
                "stops-after-unlisted-video",
                "BV-39",
                "takes no more video after raw video it does not list",
            ),
            Self::LateVideo => (
                "late-video-avtpdus",
                "BV-40",
                "leaves the frame period out of its presentation times",
            ),
            Self::ClusterSizeMismatch => (
                "raw-cluster-size-mismatch",
                "BV-43",
                "gives its raw cluster another size than its stream",
            ),
            Self::Raw444Only => ("raw-444-only", "BV-44", "offers raw video in 4:4:4 only"),
            Self::Raw240pAt60Only => (
                "raw-240p-only-at-60",
                "BV-45",
                "offers raw 240p at 60 frames a second only",
            ),
            Self::No1080pCompressed => (
                "no-1080p-compressed",
                "BV-46",
                "offers compressed video at 720p only, at 1 Gb/s",
            ),
            Self::Raw1080pWithout720p => (
                "raw-1080p-without-720p",
                "BV-47",
                "offers raw 240p and 1080p, and not 720p",
            ),
            Self::Raw420Listed => ("raw-420-listed", "BV-48", "lists raw video in 4:2:0"),
            Self::NumLinesSet => ("raw-num-lines-set", "BV-49", "sets num_lines to 1"),
            Self::LinesFromZero => ("raw-lines-from-zero", "BV-50", "numbers its lines from 0"),
            Self::ReservationRoundedDown => (
                "raw-reservation-rounded-down",
                "BV-51",
                "reserves 1 frame an interval for a raw stream of 1.8",
            ),
            Self::ShortPresentation => (
                "raw-presentation-short",
                "BV-52",
                "presents Class B raw video 2 ms after it sends it",
            ),
            Self::RawInClassB => (
                "raw-in-class-b",
                "BV-53",
                "sends raw video in Class B, though it has Class A",
            ),
            Self::No720pRawAccepted => (
                "no-720p-raw-accepted",
                "BV-54",
                "accepts raw video at 240p only, at 1 Gb/s",
            ),
            Self::No1080pMjpegAccepted => (
                "no-1080p-mjpeg-accepted",
                "BV-55",
                "accepts MJPEG up to 720p only, at 1 Gb/s",
            ),
            Self::DecoderStopsAt4 => (
                "h264-decoder-stops-at-4-0",
                "BV-56",
                "shows no H.264 over level 4.0, at 1 Gb/s",
            ),
            Self::NoFallback => (
                "no-bandwidth-fallback",
                "BV-60",
                "keeps its reservation when a listener has no bandwidth for it",
            ),
            Self::ShortWholePictureLatency => (
                "whole-picture-latency-short",
                "BV-61",
                "leaves the frame period out of a whole-picture listener's latency",
            ),
        }
    }
}

impl FaultKind for VideoFault {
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
            Self::RawInClassB => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }

    fn still_passes(&self) -> &'static [&'static str] {
        match self {
            Self::OnlySixtyOffered => &["BV-02.2"],
            Self::LevelAboveNeed => &["BV-07.2"],
            Self::H264At240pOnly => &["BV-07.1"],
            _ => &[],
        }
    }

    fn pics(&self) -> Pics {
        let mjpeg_720p = mjpeg_stream_format(1, SIZE_720P);
        let compressed = || video_talker_with(vec![mjpeg_720p, h264_stream_format()]);
        match self {
            Self::OnlySixtyOffered => {
                let mut pics = compressed();
                pics.video.frame_rate = 60;
                pics
            }
            Self::MoreFramesThanRate => {
                let mut pics = compressed();
                pics.video.frame_rate = 24;
                in_raw(pics, SrClass::A, raw(SIZE_240P, 24))
            }
            Self::Wide720pInterval => video_talker_with(vec![h264_stream_format(), mjpeg_720p]),
            Self::H264At240pOnly => {
                let mut pics = compressed();
                pics.video.h264_sizes = [PictureSize::Qvga240].into();
                pics
            }
            Self::No1080pCompressed => {
                let mut pics = compressed();
                pics.video.mjpeg_sizes = [PictureSize::Hd720].into();
                pics.video.h264_sizes = [PictureSize::Hd720].into();
                pics
            }
            Self::Raw1080pWithout720p => {
                let mut pics = compressed();
                pics.video.raw_sizes = [PictureSize::Qvga240, PictureSize::Hd1080].into();
                pics
            }
            Self::Raw444Only => in_raw(compressed(), SrClass::A, in_444(raw(SIZE_240P, 30))),
            Self::Raw240pAt60Only => in_raw(compressed(), SrClass::A, raw(SIZE_240P, 60)),
            Self::ReservationRoundedDown | Self::ShortPresentation => {
                let mut pics = in_raw(compressed(), SrClass::B, raw(SIZE_240P, 30));
                pics.sr_classes = [SrClass::B].into();
                pics
            }
            Self::RawInClassB => in_raw(compressed(), SrClass::B, raw(SIZE_240P, 30)),
            Self::LevelAboveNeed
            | Self::LateVideo
            | Self::ClusterSizeMismatch
            | Self::Raw420Listed
            | Self::NumLinesSet
            | Self::LinesFromZero => compressed(),
            Self::NoFallback => video_talker(),
            Self::RawSizeUnlisted => {
                let mut pics = video_listener_at(100);
                pics.video.raw_sizes = [PictureSize::Qvga240, PictureSize::Hd720].into();
                pics
            }
            Self::No720pRawAccepted => {
                let mut pics = video_listener();
                pics.video.raw_sizes = [PictureSize::Qvga240].into();
                pics
            }
            Self::No1080pMjpegAccepted => {
                let mut pics = video_listener();
                pics.video.mjpeg_sizes = [PictureSize::Qvga240, PictureSize::Hd720].into();
                pics
            }
            Self::RefusesWideReservation
            | Self::StopsAfterUnlisted
            | Self::DecoderStopsAt4
            | Self::ShortWholePictureLatency => video_listener(),
        }
    }
}

/// `pics` with its raw outputs in `class` and `format`.
fn in_raw(mut pics: Pics, class: SrClass, format: RawFormat) -> Pics {
    for output in &mut pics.streams.outputs {
        let is_raw = output
            .stream_format(&pics.audio)
            .is_some_and(|found| RawFormat::of(found).is_some());
        if is_raw {
            *output = port(class, format.stream_format());
        }
    }
    pics
}

/// The profile's raw format at `size` and `rate`, or at 30 frames a second
/// where `rate` has no code.
pub(crate) fn raw(size: (u16, u16), rate: u32) -> RawFormat {
    RawFormat::basic(size, rate).unwrap_or(RawFormat {
        pulled_down: false,
        interlaced: false,
        color_space: color::BT709,
        pixel_depth: 1,
        pixel_format: sampling::YUV422,
        frame_rate: 0x15,
        width: size.0,
        height: size.1,
    })
}

/// `format` in 8-bit sRGB instead.
fn in_444(format: RawFormat) -> RawFormat {
    RawFormat {
        pixel_format: sampling::YUV444,
        color_space: color::SRGB,
        ..format
    }
}

/// The DUT's own video fault, if its fault is one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<VideoFault> {
    match fault {
        Some(Fault::Video(fault)) => Some(fault),
        _ => None,
    }
}

/// The picture sizes in pixels.
pub(crate) fn sizes<'a>(
    named: impl IntoIterator<Item = &'a PictureSize>,
) -> impl Iterator<Item = (u16, u16)> {
    named.into_iter().map(|size| size.pixels())
}

/// The raw formats a stream output in `current` lists.
pub(crate) fn raw_output_formats(
    pics: &Pics,
    current: RawFormat,
    fault: Option<VideoFault>,
) -> Vec<StreamFormat> {
    let mut formats: Vec<StreamFormat> = sizes(&pics.video.raw_sizes)
        .map(|(width, height)| {
            RawFormat {
                width,
                height,
                ..current
            }
            .stream_format()
        })
        .collect();
    if fault == Some(VideoFault::Raw420Listed) {
        let in_420 = RawFormat {
            pixel_format: sampling::YUV420,
            ..current
        };
        formats.push(in_420.stream_format());
    }
    formats
}

/// The raw formats a stream input lists.
pub(crate) fn raw_input_formats(pics: &Pics, fault: Option<VideoFault>) -> Vec<StreamFormat> {
    sizes(&pics.video.raw_sizes)
        .filter(|size| fault != Some(VideoFault::RawSizeUnlisted) || *size == SIZE_240P)
        .flat_map(|size| {
            SHARED_RATES
                .into_iter()
                .map(move |rate| raw(size, rate).stream_format())
        })
        .collect()
}

/// Raw video, its lines sent evenly over each frame period.
pub(crate) struct RawPayload {
    format: RawFormat,
    fault: Option<VideoFault>,
    extended_fault: Option<ExtendedRawFault>,
    /// The transfer function of the next frame, and of this one.
    next_event: u8,
    event: u8,
    /// AVTPDUs in a frame, and sent of the frame so far.
    in_frame: usize,
    place: usize,
}

impl RawPayload {
    /// `None` when `format` is not raw video it can pack.
    pub(crate) fn new(format: StreamFormat, dut_fault: Option<Fault>) -> Option<Self> {
        let format = RawFormat::of(format)?;
        format.nominal_rate()?;
        Some(Self {
            format,
            fault: fault(dut_fault),
            extended_fault: extended_raw::fault(dut_fault),
            next_event: 0,
            event: 0,
            in_frame: format.avtpdus_per_frame()?,
            place: 0,
        })
    }

    /// How long after a frame starts its AVTPDU `place` goes.
    fn send_time(&self, place: usize) -> Nanos {
        let period = self.format.frames_time(1).unwrap_or(SECOND);
        period * place as Nanos / self.in_frame.max(1) as Nanos
    }
}

impl StreamPayload for RawPayload {
    fn format(&self) -> StreamFormat {
        self.format.stream_format()
    }

    fn max_frame_size(&self) -> u16 {
        self.format
            .avtpdu_octets()
            .and_then(|octets| u16::try_from(octets).ok())
            .unwrap_or(u16::MAX)
    }

    fn interval(&self) -> Nanos {
        self.send_time(self.place + 1) - self.send_time(self.place)
    }

    fn max_interval_frames(&self, class: SrClass) -> u16 {
        let frames = self.format.max_interval_frames(class).unwrap_or(1);
        if self.fault == Some(VideoFault::ReservationRoundedDown) {
            frames.saturating_sub(1).max(1)
        } else {
            frames
        }
    }

    fn start(&mut self) {
        self.place = 0;
    }

    fn set_transfer_function(&mut self, event: u8) {
        self.next_event = event;
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        if self.place == 0 {
            self.event = self.next_event;
        }
        let in_ten_bits = self.format.pixel_depth == depth::BITS_10;
        let says_8 = self.extended_fault == Some(ExtendedRawFault::TenBitHeaderSays8);
        let mut presentation = Nanos::from(frame.presentation);
        if self.fault == Some(VideoFault::ShortPresentation) {
            presentation += 2 * MILLISECOND - frame.transit;
        }
        let tweaks = RawTweaks {
            first_line: u16::from(self.fault != Some(VideoFault::LinesFromZero)),
            num_lines: u8::from(self.fault == Some(VideoFault::NumLinesSet)),
            event: self.event,
            low_bits_first: self.extended_fault == Some(ExtendedRawFault::TenBitLsbFirst),
            header_depth: (in_ten_bits && says_8).then_some(depth::BITS_8),
        };
        let avtpdu = raw_avtpdu(
            &self.format,
            frame.stream_id,
            frame.sequence,
            self.place,
            presentation as u32,
            tweaks,
        );
        self.place = (self.place + 1) % self.in_frame.max(1);
        avtpdu.unwrap_or_default()
    }
}

/// Whether an input in `format` takes `avtpdu`, which carries video.
pub(crate) fn takes_video(format: StreamFormat, avtpdu: &[u8]) -> bool {
    match RawFormat::of(format) {
        Some(raw) => RawHeader::parse(avtpdu).is_some_and(|header| header.format() == raw),
        None => avtpdu.first() == Some(&format.0.to_be_bytes()[0]),
    }
}

/// How long the simulated operator watches before answering.
const OPERATOR_WATCHES: Nanos = SECOND;

impl FaultyDut {
    /// The DUT's video fault, if it has one.
    pub(crate) fn video_fault(&self) -> Option<VideoFault> {
        fault(self.fault)
    }

    /// The row of the profile's link rate tables it is built for.
    pub(crate) fn link_row(&self) -> LinkRow {
        LinkRow::of(self.pics.video.link_rate_mbps)
    }

    /// Gives its Class B video outputs the max transit time of Class B
    /// (IEEE 1722-2016, Table 3).
    pub(crate) fn set_video_transit_times(&mut self) {
        for output in &self.srp.outputs {
            if output.class == SrClass::B && output.payload.format().is_video() {
                self.entity
                    .transit_defaults
                    .insert(output.index, CLASS_B_TRANSIT as u64);
            }
        }
    }

    /// Asks the simulated operator at `now` whether the display shows H.264
    /// of `level_idc`.
    pub(crate) fn ask_watching_operator(&mut self, now: Nanos, level_idc: u8) -> bool {
        self.picture_question = Some((now, level_idc));
        true
    }

    /// After a second: yes when an H.264 input takes its stream and the
    /// decoder has the level.
    pub(crate) fn watching_answer(&mut self, now: Nanos) -> Option<bool> {
        let (asked, level_idc) = self.picture_question?;
        if now < asked + OPERATOR_WATCHES {
            return None;
        }
        self.picture_question = None;
        let highest = if self.video_fault() == Some(VideoFault::DecoderStopsAt4) {
            40
        } else {
            self.link_row().listener_level()
        };
        let receives = self
            .srp
            .inputs
            .iter()
            .any(|input| input.binding.is_some() && input.locked && is_h264(input.format));
        Some(receives && level_idc <= highest)
    }

    /// The frame rates the cluster of a stream lists, and the current one.
    pub(crate) fn cluster_rates(
        &self,
        talks: bool,
        format: VideoClusterFormat,
        current: StreamFormat,
        formats: &[StreamFormat],
    ) -> (u32, Vec<u32>) {
        if format == VideoClusterFormat::RVF {
            let mut rates: Vec<u32> = formats
                .iter()
                .filter_map(|listed| RawFormat::of(*listed)?.nominal_rate())
                .collect();
            rates.sort_unstable();
            rates.dedup();
            let now = RawFormat::of(current).and_then(|format| format.nominal_rate());
            let highest = rates.last().copied().unwrap_or(0);
            return (now.unwrap_or(highest), rates);
        }
        let row = self.link_row();
        let own = if talks {
            self.pics.video.frame_rate.max(1)
        } else {
            30
        };
        let mut rates = vec![own];
        if talks && self.video_fault() != Some(VideoFault::OnlySixtyOffered) {
            rates.insert(0, (own / 2).max(1));
        }
        let reaches_60 = if talks {
            row == LinkRow::Gbps2_5
        } else {
            row >= LinkRow::Gbps1
        };
        if reaches_60 {
            rates.push(60);
        }
        rates.dedup();
        (own, rates)
    }

    /// The latency from a whole-picture listener's display to its stream's
    /// presentation times: a frame period less a line, on top of the
    /// display's own.
    pub(crate) fn whole_picture_latency(&self, rate: u32, height: u16) -> u32 {
        if !self.pics.video.whole_pictures
            || self.video_fault() == Some(VideoFault::ShortWholePictureLatency)
        {
            return 0;
        }
        let period = 1_000_000_000 / rate.max(1);
        period - period / u32::from(height.max(1)) + 1
    }
}

/// The raw stream output of a sample talker.
pub(crate) fn raw_output() -> StreamPortPics {
    port(SrClass::A, raw(SIZE_240P, 30).stream_format())
}

/// The size a raw cluster gives as its current one.
pub(crate) fn raw_cluster_size(format: RawFormat, fault: Option<VideoFault>) -> (u16, u16) {
    if fault == Some(VideoFault::ClusterSizeMismatch) {
        SIZE_1080P
    } else {
        format.size()
    }
}

#[cfg(test)]
mod tests {
    use atdecc::descriptor::DescriptorType;
    use atdecc::{AemCommandType, AemStatus};
    use tslan_cert_engine::media_raw::{AllowedPictures, RawCheck};

    use super::*;

    #[test]
    fn a_raw_payload_sends_whole_frames_in_their_period() {
        let format = raw(SIZE_240P, 30);
        let mut payload = RawPayload::new(format.stream_format(), None).expect("raw");
        let mut check = RawCheck::new(format, AllowedPictures::BASIC_AND_EXTENDED, None);
        let mut time = 0;
        for index in 0..480u64 {
            let gap = payload.interval();
            let avtpdu = payload.pdu(&TalkerFrame {
                stream_id: 1,
                sequence: index as u8,
                presentation: time as u64,
                transit: 0,
                uncertain: false,
                index,
            });
            assert_eq!(avtpdu.len(), usize::from(payload.max_frame_size()));
            check.take(time, &avtpdu);
            time += gap;
        }
        assert_eq!(time / 1_000, 66_666);
        assert_eq!((check.frame_starts.len(), check.frame_ends), (2, 2));
        assert!(check.fields.is_empty() && check.split.is_empty());
        assert_eq!(payload.max_interval_frames(SrClass::A), 1);
        assert_eq!(payload.max_interval_frames(SrClass::B), 2);
    }

    #[test]
    fn an_input_takes_its_own_raw_format_only() {
        let format = raw(SIZE_240P, 30);
        let taken = |sent: RawFormat| {
            let avtpdu = raw_avtpdu(&sent, 1, 0, 0, 0, RawTweaks::default()).expect("raw");
            takes_video(format.stream_format(), &avtpdu)
        };
        assert!(taken(format));
        assert!(!taken(raw(SIZE_240P, 25)));
        assert!(!taken(raw(SIZE_720P, 30)));
    }

    #[test]
    fn set_stream_format_takes_what_the_input_lists() {
        let mut dut = FaultyDut::for_pics(&video_listener(), None, false);
        let mut set = |index: u16, format: StreamFormat| {
            let mut payload = vec![0; 4];
            payload[..2].copy_from_slice(&DescriptorType::STREAM_INPUT.0.to_be_bytes());
            payload[2..].copy_from_slice(&index.to_be_bytes());
            payload.extend_from_slice(&format.0.to_be_bytes());
            let command = AemCommandType::SET_STREAM_FORMAT;
            let (status, _) = dut.media_aem_response(0, command, &payload);
            (status, dut.srp.inputs[usize::from(index)].format)
        };
        let raw_720p = raw(SIZE_720P, 30).stream_format();
        assert_eq!(set(0, raw_720p).0, AemStatus::BAD_ARGUMENTS);
        assert_eq!(set(3, raw_720p), (AemStatus::SUCCESS, raw_720p));
        let raw_1080p = raw(SIZE_1080P, 30).stream_format();
        assert_eq!(set(3, raw_1080p), (AemStatus::BAD_ARGUMENTS, raw_720p));
    }
}
