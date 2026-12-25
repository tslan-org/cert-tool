//! What the Extended Video tests share: which DUT each applies to, the
//! CONTROLs of §5, and the requirements covered without a test. The tests
//! are in [`extended_raw`](crate::extended_raw) and
//! [`extended_h264`](crate::extended_h264).

use atdecc::DescriptorType;
use tslan_cert_engine::Harness;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::entity_model::read_model;
use tslan_cert_engine::pics::{Pics, Role};
use tslan_cert_engine::video_extended::{H264_PROFILE_LEVEL, HIGH, MAIN, controls};

use crate::{IncludedProfile, Untested, UntestedRequirement};

/// The profile's key in a PICS.
pub const PROFILE: &str = "video_extended";

const NOT_CLAIMED: &str = "the PICS does not claim the Extended Video Profile";

/// A test for devices that claim the Extended Video Profile.
pub fn extended(pics: &Pics) -> Option<&'static str> {
    (!pics.claims(PROFILE)).then_some(NOT_CLAIMED)
}

/// A test for Extended Video talkers.
pub fn extended_talkers(pics: &Pics) -> Option<&'static str> {
    extended(pics).or_else(|| (!pics.has_role(Role::Talker)).then_some("the DUT is not a talker"))
}

/// A test for Extended Video listeners.
pub fn extended_listeners(pics: &Pics) -> Option<&'static str> {
    extended(pics)
        .or_else(|| (!pics.has_role(Role::Listener)).then_some("the DUT is not a listener"))
}

/// A test for devices that send or accept HLG or PQ.
pub fn high_dynamic_range(pics: &Pics) -> Option<&'static str> {
    extended(pics).or_else(|| {
        pics.video_extended
            .hdr
            .is_empty()
            .then_some("the PICS lists neither HLG nor PQ (video_extended.hdr)")
    })
}

/// A test for devices that offer or accept H.264 in the Main or High
/// profile.
pub fn main_or_high(pics: &Pics) -> Option<&'static str> {
    extended(pics).or_else(|| {
        (!pics.video_extended.h264_main_high).then_some(
            "the PICS says the DUT has no H.264 in the Main or High profile \
             (video_extended.h264_main_high)",
        )
    })
}

/// The stream outputs whose H.264 control says they send the Main or High
/// profile, whose reservation follows §1.2 and not Basic Video.
pub(crate) fn main_or_high_outputs(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    configuration: u16,
) -> Result<Vec<u16>, AtdeccError> {
    if main_or_high(pics).is_some() {
        return Ok(Vec::new());
    }
    let model = read_model(atdecc, harness, 0)?;
    Ok(controls(&model, configuration, H264_PROFILE_LEVEL)
        .iter()
        .filter(|control| control.stream.0 == DescriptorType::STREAM_OUTPUT)
        .filter(|control| {
            control
                .current
                .is_some_and(|current| [MAIN, HIGH].contains(&current.to_be_bytes()[0]))
        })
        .map(|control| control.stream.1)
        .collect())
}

fn always(_pics: &Pics) -> Option<&'static str> {
    None
}

/// For devices whose pictures have sound.
fn pictures_with_sound(pics: &Pics) -> Option<&'static str> {
    pics.video
        .paired_audio
        .is_empty()
        .then_some("the PICS pairs no audio stream with a video stream (video.paired_audio)")
}

/// The requirements that are another profile's whole set.
pub const INCLUDED: &[IncludedProfile] = &[
    IncludedProfile {
        requirement: "EV-01",
        profile: "video_basic",
        when: always,
    },
    IncludedProfile {
        requirement: "EV-02",
        profile: "audio_extended",
        when: pictures_with_sound,
    },
];

/// The requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "EV-22",
        how: Untested::NotTestable(
            "IEEE 1722 has no format_subtype and no stream format for JPEG XS, so §1.3 cannot be implemented yet",
        ),
    },
    UntestedRequirement {
        requirement: "EV-24",
        how: Untested::Declared(
            "the transfer function a listener applies shows only in the light of its display; EV-25.2 checks that it reads evt",
        ),
    },
    UntestedRequirement {
        requirement: "EV-30",
        how: Untested::Declared(
            "decoding shows only on the display, and the tester has no picture to decode at each level; EV-31.1 checks what the control lists",
        ),
    },
];
