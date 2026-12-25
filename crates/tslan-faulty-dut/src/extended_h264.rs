//! The simulated Extended Video device's H.264 in the Main and High
//! profiles, and its faults: a talker's stream in the High profile, 4320p
//! at 30 frames a second and level 6 in slices far smaller than a real
//! encoder's, and the profiles and levels its CONTROLs list.

use atdecc::StreamFormat;
use tslan_cert_engine::h264::Hrd;
use tslan_cert_engine::media_video::{
    CLASS_B_INTERVAL, H264Packing, SpsShape, VideoContent, VideoPlan,
};
use tslan_cert_engine::pics::{Pics, PictureSize};
use tslan_cert_engine::video_extended::{H264_PROFILE_LEVEL, HIGH, h264_option};
use tslan_cert_engine::video_limits::LinkRow;
use tslan_cert_engine::{Nanos, Verdict};

use crate::media::VideoPayload;
use crate::video_extended::{extended_video_talker, high_output};
use crate::{Fault, FaultKind, FaultyDut};

/// The picture size and the frames a second of its High stream.
pub(crate) const HIGH_SIZE: (u16, u16) = (7680, 4320);
pub(crate) const HIGH_RATE: u32 = 30;

/// The level its High stream needs, 6.
const LEVEL: u8 = 60;

/// The bit rate its High stream states, and the AVTPDUs a Class B interval
/// that rate needs at 1500 octets each.
const BIT_RATE: u64 = 60_000_000;
const INTERVAL_FRAMES: u16 = 2;

/// Ways its H.264 in the Main and High profiles can break the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtendedH264Fault {
    /// EV-27: 4320p sent as level 5.2, whose largest frame is 2160p.
    LevelTooLow,
    /// EV-29: each picture's AVTPDUs in a burst, 12 µs apart.
    HighProfileBursts,
    /// EV-29: 9 AVTPDUs reserved in a Class B interval, over the limit of
    /// any link.
    OverLinkLimit,
    /// EV-31: a control that lists High at level 5.1 for a stream of level
    /// 6.
    ControlOmitsSentLevel,
    /// EV-36: H.264 in the Constrained Baseline profile alone.
    NoMainOrHigh,
    /// EV-37: every other picture a B picture.
    SendsBPictures,
    /// EV-38: twice the AVTPDUs reserved that its bit rate needs.
    ReservesTooMuch,
}

impl ExtendedH264Fault {
    pub const ALL: [Self; 7] = [
        Self::LevelTooLow,
        Self::HighProfileBursts,
        Self::OverLinkLimit,
        Self::ControlOmitsSentLevel,
        Self::NoMainOrHigh,
        Self::SendsBPictures,
        Self::ReservesTooMuch,
    ];
}

impl FaultKind for ExtendedH264Fault {
    fn name(&self) -> &'static str {
        match self {
            Self::LevelTooLow => "h264-level-too-low",
            Self::HighProfileBursts => "high-profile-bursts",
            Self::OverLinkLimit => "high-profile-over-link-limit",
            Self::ControlOmitsSentLevel => "h264-control-omits-sent-level",
            Self::NoMainOrHigh => "no-main-or-high",
            Self::SendsBPictures => "sends-b-pictures",
            Self::ReservesTooMuch => "high-profile-over-reserved",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::LevelTooLow => "EV-27",
            Self::HighProfileBursts | Self::OverLinkLimit => "EV-29",
            Self::ControlOmitsSentLevel => "EV-31",
            Self::NoMainOrHigh => "EV-36",
            Self::SendsBPictures => "EV-37",
            Self::ReservesTooMuch => "EV-38",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::LevelTooLow => "sends 4320p in H.264 level 5.2",
            Self::HighProfileBursts => "sends each High profile picture's AVTPDUs in a burst",
            Self::OverLinkLimit => "reserves 9 AVTPDUs an interval for its High profile stream",
            Self::ControlOmitsSentLevel => "lists High at level 5.1 and sends it at level 6",
            Self::NoMainOrHigh => "offers H.264 in the Constrained Baseline profile alone",
            Self::SendsBPictures => "sends B pictures",
            Self::ReservesTooMuch => "reserves twice what its High profile stream needs",
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::NoMainOrHigh | Self::SendsBPictures | Self::ReservesTooMuch => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }

    fn also_misses(&self) -> &'static [&'static str] {
        match self {
            Self::OverLinkLimit => &["EV-38"],
            _ => &[],
        }
    }

    fn pics(&self) -> Pics {
        let mut pics = extended_video_talker();
        if *self == Self::NoMainOrHigh {
            pics.video_extended.h264_main_high = false;
            pics.video.h264_sizes.remove(&PictureSize::Uhd4320);
        }
        pics
    }
}

/// The DUT's own fault, if it is one of these.
pub(crate) fn fault(fault: Option<Fault>) -> Option<ExtendedH264Fault> {
    match fault {
        Some(Fault::ExtendedH264(fault)) => Some(fault),
        _ => None,
    }
}

/// How long its High stream holds a frame before the frame is due, in
/// frame periods: one more where B pictures come after a later one.
pub(crate) fn periods_held(dut_fault: Option<Fault>) -> u32 {
    1 + u32::from(fault(dut_fault) == Some(ExtendedH264Fault::SendsBPictures))
}

/// The High profile stream in `format`, H.264.
pub(crate) fn high_payload(format: StreamFormat, dut_fault: Option<Fault>) -> VideoPayload {
    let fault = fault(dut_fault);
    let b_pictures = fault == Some(ExtendedH264Fault::SendsBPictures);
    let shape = SpsShape {
        profile_idc: HIGH,
        constraints: 0,
        level_idc: if fault == Some(ExtendedH264Fault::LevelTooLow) {
            52
        } else {
            LEVEL
        },
        size: HIGH_SIZE,
        frame_rate: Some(HIGH_RATE),
        hrd: Some(Hrd {
            bit_rate: BIT_RATE,
            buffer: BIT_RATE,
        }),
        reorder_frames: Some(u32::from(b_pictures)),
        ..SpsShape::new()
    };
    let plan = VideoPlan {
        content: VideoContent::H264 {
            shape,
            packing: H264Packing::SingleAndFuA,
            idr_every: HIGH_RATE as usize,
            sets_each_idr: true,
            idr_octets: 48_000,
            picture_octets: 12_000,
        },
        spacing: if fault == Some(ExtendedH264Fault::HighProfileBursts) {
            12_000
        } else {
            CLASS_B_INTERVAL / Nanos::from(INTERVAL_FRAMES)
        },
        slices: 4,
        b_pictures,
        ..VideoPlan::h264(0)
    };
    let reserved = match fault {
        Some(ExtendedH264Fault::ReservesTooMuch) => 2 * INTERVAL_FRAMES,
        Some(ExtendedH264Fault::OverLinkLimit) => LinkRow::Gbps2_5.most_interval_frames() + 1,
        _ => INTERVAL_FRAMES,
    };
    VideoPayload::planned(format, plan, reserved)
}

impl FaultyDut {
    /// Whether stream output `index` sends H.264 in the High profile.
    pub(crate) fn sends_high(&self, index: u16) -> bool {
        high_output(&self.pics) == Some(index)
    }

    /// Has the CONTROL of its High stream list the level its fault says.
    pub(crate) fn list_h264_levels(&mut self) {
        let level = match fault(self.fault) {
            Some(ExtendedH264Fault::LevelTooLow) => 52,
            Some(ExtendedH264Fault::ControlOmitsSentLevel) => 51,
            _ => return,
        };
        let output = high_output(&self.pics);
        for control in &mut self.extended_video.controls {
            let (stream_type, index) = control.stream;
            if control.control_type == H264_PROFILE_LEVEL
                && stream_type == atdecc::DescriptorType::STREAM_OUTPUT
                && Some(index) == output
            {
                control.options = vec![h264_option(HIGH, level)];
                control.current = control.options.first().copied();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::h264::interval_frames_for;
    use tslan_cert_engine::media_video::h264_stream_format;
    use tslan_cert_engine::pics::SrClass;
    use tslan_cert_engine::video_limits::lowest_level;

    use super::*;
    use crate::StreamPayload;

    #[test]
    fn the_high_stream_reserves_what_its_bit_rate_needs() {
        let mut payload = high_payload(h264_stream_format(), None);
        assert_eq!(payload.max_frame_size(), 1500);
        assert_eq!(payload.max_interval_frames(SrClass::B), INTERVAL_FRAMES);
        assert!(!payload.fall_back());
        let needed = interval_frames_for(BIT_RATE, 1472, CLASS_B_INTERVAL);
        assert_eq!(needed, u64::from(INTERVAL_FRAMES));
        let size = (u32::from(HIGH_SIZE.0), u32::from(HIGH_SIZE.1));
        assert_eq!(lowest_level(size, HIGH_RATE), Some(LEVEL));
    }

    #[test]
    fn the_last_h264_output_alone_is_high() {
        let dut = FaultyDut::for_pics(&extended_video_talker(), None, false);
        let high: Vec<u16> = (0..5).filter(|index| dut.sends_high(*index)).collect();
        assert_eq!(high, [3]);
        let baseline = ExtendedH264Fault::NoMainOrHigh.pics();
        let dut = FaultyDut::for_pics(&baseline, None, false);
        assert!(!(0..5).any(|index| dut.sends_high(index)));
    }
}
