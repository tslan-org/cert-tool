//! The DUT's AV Calling side: a call entity that answers CALL_PROBE and
//! CALL_RING, and a call application that takes calls as the callee and
//! places them as the caller, with the call faults.
//!
//! The call application's controller has an entity ID of its own when
//! the PICS says so, and is otherwise the call entity's, as the profile
//! allows an endpoint without a separate application (§4.5). A ring it
//! takes starts a call: the
//! application sends CALL_RINGING, then CALL_ALIVE every 2 s; it previews
//! a call whose ring permits it when its PICS says it previews the
//! tester's calls, and otherwise answers without a person when its PICS
//! says it does so. When it does not, it plays the operator too: asked to
//! answer, it answers the call that rings, as a person would. It keeps
//! the timers of §4.1 and the limits on ringing of §4.3. Asked by the
//! operator, it places, ends or declines a call (the caller side is in
//! `caller`). As a controller it reads the `path_latency` of the outputs
//! it plays (in `latency`).

mod caller;
mod latency;

use ::atdecc::acmp::{AcmpFlags, AcmpMessageType, Acmpdu};
use ::atdecc::call::{CallMessageType, CallStatus, CallStream, CallStreams};
use ::atdecc::stream_format::{Cvf, FormatKind};
use ::atdecc::{
    AecpHeader, AecpMessageType, EntityCapabilities, EntityId, StreamFormat, VendorUniquePdu,
};
use tslan_cert_engine::calling::{
    ALIVE_EVERY, MJPEG_720P, PREVIEW, RETRY_AFTER, RING_GAP, RING_GAP_PER_CONTROLLER, RING_KEPT,
    SILENCE, SOUND_CLASS_A, SOUND_CLASS_B, SideStreams, TRIES, aaf_48k, accept_flags, encode,
    probe_flags, read_name, ring_flags, stream_classes,
};
use tslan_cert_engine::calling_streams::{CVF_HEADER_LEN, mjpeg_pdu};
use tslan_cert_engine::media_video::is_h264;
use tslan_cert_engine::pics::{CallingPics, Pics, ProfileClaim, Role, SrClass, StreamPortPics};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::{AAF_HEADER_LEN, AafLayout, aaf_pdu};
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, OperatorTask, SECOND};

use crate::atdecc::ETHERTYPE;
use crate::media::{MediaFault, VideoPayload};
use crate::streams::{Binding, PayloadBuilder, StreamPayload, TalkerFrame};
use crate::{Fault, FaultKind, FaultyDut};

/// An AV Calling requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallFault {
    /// Leaves VENDOR_UNIQUE_SUPPORTED out of its ADP advertisements.
    NoVendorUniqueCapability,
    /// Answers CALL_PROBE with TAKES_CALLS clear, though it takes calls.
    ProbeWithoutTakesCalls,
    /// Answers CALL_RING 700 ms after it arrives.
    SlowRingAnswer,
    /// Rings again for a CALL_RING sent again.
    RingsAgain,
    /// Takes every new ring, however close together.
    NoRingLimit,
    /// Refuses a message of a later protocol version than its own.
    RejectsLaterVersion,
    /// Sends each command once, with no retries.
    NoRetry,
    /// Sends CALL_ALIVE every 3 s.
    SlowAlive,
    /// Keeps a call through any silence.
    NoSilenceEnd,
    /// As a caller, keeps a call past the unreachable and unanswered timers.
    IgnoresCallTimers,
    /// Goes on with a call whose command is refused or goes unanswered.
    IgnoresRefusal,
    /// Answers messages for calls it does not have without CALL_CANCEL.
    UnknownCallNotCancelled,
    /// Addresses its later commands to the entity ID of the caller's MAC
    /// address, not to the caller's controller.
    AddressesCallerMac,
    /// States its streams in CALL_ACCEPT under entity ID 0.
    AcceptNamesNoEntity,
    /// Leaves AUTO_ANSWERED clear in calls it answers without a person.
    NoAutoAnsweredFlag,
    /// States its picture output in a call with sound alone.
    PicturesInSoundCall,
    /// States Class A sound whatever class the caller chose.
    IgnoresCallerClass,
    /// Leaves PREVIEW clear in its CALL_PROBE response.
    NoPreviewFlag,
    /// Asks for a preview of calls whose ring did not permit one.
    PreviewsWithoutPermission,
    /// As a caller, answers CALL_PREVIEW SUCCESS for a call whose ring did
    /// not set PREVIEW_OK.
    AllowsUnpermittedPreview,
    /// Probes every entity it finds, whether it sets
    /// VENDOR_UNIQUE_SUPPORTED or not.
    ProbesEveryEntity,
    /// Sends and shows pictures but has no picture STREAM_INPUT.
    NoPictureInput,
    /// Advertises its call sound output in Class A alone.
    CallSoundInClassA,
    /// Sends its call sound in 8 channels.
    EightChannelCallSound,
    /// Sends an IDR picture every 2 s in the H.264 pictures of a call.
    CallPicturesRareIdr,
    /// Goes on sending sound for 200 ms after a call ends.
    SoundAfterCall,
    /// Keeps its inputs bound to the other side's outputs after a call.
    KeepsCallBinding,
    /// Binds the caller's sound input to its own output with CONNECT_RX.
    BindsCallersInput,
    /// Sends sound during a preview.
    SoundDuringPreview,
    /// Sends a different signal on each channel of its call sound.
    CallChannelsDiffer,
    /// Answers in the command's protocol version, not its own.
    EchoesCallVersion,
    /// Answers a message type it does not know SUCCESS.
    UnknownCallMessageAccepted,
    /// Has a tab in the name it sends.
    CallNameControlCharacter,
    /// Answers CALL_PROBE and CALL_RING addressed to its call application's
    /// controller.
    ControllerTakesProbes,
    /// Places every call with the same `call_id`.
    ReusesCallId,
    /// Sends CALL_CANCEL to the callee's call entity when it abandons a
    /// call before CALL_RINGING.
    CancelsBeforeRinging,
    /// Sets bit 7 of `ring_flags`, `stream_classes` and `accept_flags`.
    ReservedStreamClassBits,
    /// Leaves AUDIO_ONLY clear in the rings of calls with sound alone.
    NoAudioOnlyFlag,
    /// Answers alone 100 ms after CALL_RINGING, before it has the caller's
    /// streams.
    AutoAcceptBeforeStreams,
    /// States its sound stream's class bit the wrong way round.
    SoundClassBitWrong,
    /// As a caller, chooses Class A whether the callee set CLASS_A or not.
    CallerClassAUnasked,
    /// Keeps its output when CALL_ACCEPT states another format, and binds a
    /// changed input before the caller's answer.
    SkipsFormatHandshake,
    /// Sets bit 6 of its CALL_PROBE flags.
    ReservedProbeFlag,
    /// Leaves PREVIEW_OK clear in the rings of calls it permits a preview of.
    NoPreviewOkFlag,
    /// Ends a call whose CALL_PREVIEW is refused or goes unanswered.
    PreviewRefusalEndsCall,
    /// Answers CALL_PREVIEW for a call it does not have without
    /// CALL_CANCEL.
    UnknownPreviewNotCancelled,
    /// Binds the caller's outputs when it sends CALL_PREVIEW, before the
    /// answer.
    BindsBeforePreviewAnswer,
    /// Changes its output to the callee's format when a previewed call is
    /// answered.
    ChangesOutputAfterPreview,
    /// Answers calls 2 s after they ring, though a person answers them.
    AcceptsWithoutPerson,
    /// Takes no new call during a call, with no CALL_BUSY, and declines in
    /// silence.
    RefusesCallsSilently,
    /// Abandons a call that rings without CALL_CANCEL.
    AbandonsWithoutCancel,
    /// Ends an answered call without CALL_HANG_UP.
    HangsUpSilently,
    /// Plays a call without reading the clusters of the other side's
    /// outputs.
    IgnoresPathLatency,
    /// Sets CLASS_A, and answers every caller in Class B.
    ClassAFallsBack,
}

impl CallFault {
    pub const ALL: &[Self] = &[
        Self::NoVendorUniqueCapability,
        Self::ProbeWithoutTakesCalls,
        Self::SlowRingAnswer,
        Self::RingsAgain,
        Self::NoRingLimit,
        Self::RejectsLaterVersion,
        Self::NoRetry,
        Self::SlowAlive,
        Self::NoSilenceEnd,
        Self::IgnoresCallTimers,
        Self::IgnoresRefusal,
        Self::UnknownCallNotCancelled,
        Self::AddressesCallerMac,
        Self::AcceptNamesNoEntity,
        Self::NoAutoAnsweredFlag,
        Self::PicturesInSoundCall,
        Self::IgnoresCallerClass,
        Self::NoPreviewFlag,
        Self::PreviewsWithoutPermission,
        Self::AllowsUnpermittedPreview,
        Self::ProbesEveryEntity,
        Self::NoPictureInput,
        Self::CallSoundInClassA,
        Self::EightChannelCallSound,
        Self::CallPicturesRareIdr,
        Self::SoundAfterCall,
        Self::KeepsCallBinding,
        Self::BindsCallersInput,
        Self::SoundDuringPreview,
        Self::CallChannelsDiffer,
        Self::EchoesCallVersion,
        Self::UnknownCallMessageAccepted,
        Self::CallNameControlCharacter,
        Self::ControllerTakesProbes,
        Self::ReusesCallId,
        Self::CancelsBeforeRinging,
        Self::ReservedStreamClassBits,
        Self::NoAudioOnlyFlag,
        Self::AutoAcceptBeforeStreams,
        Self::SoundClassBitWrong,
        Self::CallerClassAUnasked,
        Self::SkipsFormatHandshake,
        Self::ReservedProbeFlag,
        Self::NoPreviewOkFlag,
        Self::PreviewRefusalEndsCall,
        Self::UnknownPreviewNotCancelled,
        Self::BindsBeforePreviewAnswer,
        Self::ChangesOutputAfterPreview,
        Self::AcceptsWithoutPerson,
        Self::RefusesCallsSilently,
        Self::AbandonsWithoutCancel,
        Self::HangsUpSilently,
        Self::IgnoresPathLatency,
        Self::ClassAFallsBack,
    ];
}

impl FaultKind for CallFault {
    fn name(&self) -> &'static str {
        match self {
            Self::NoVendorUniqueCapability => "no-vendor-unique-capability",
            Self::ProbeWithoutTakesCalls => "probe-without-takes-calls",
            Self::SlowRingAnswer => "slow-ring-answer",
            Self::RingsAgain => "rings-again",
            Self::NoRingLimit => "no-ring-limit",
            Self::RejectsLaterVersion => "rejects-later-call-version",
            Self::NoRetry => "no-call-retry",
            Self::SlowAlive => "slow-call-alive",
            Self::NoSilenceEnd => "no-call-silence-end",
            Self::IgnoresCallTimers => "ignores-call-timers",
            Self::IgnoresRefusal => "ignores-call-refusal",
            Self::UnknownCallNotCancelled => "unknown-call-not-cancelled",
            Self::AddressesCallerMac => "call-addresses-caller-mac",
            Self::AcceptNamesNoEntity => "accept-names-no-entity",
            Self::NoAutoAnsweredFlag => "no-auto-answered-flag",
            Self::PicturesInSoundCall => "pictures-in-sound-call",
            Self::IgnoresCallerClass => "ignores-caller-class",
            Self::NoPreviewFlag => "no-preview-flag",
            Self::PreviewsWithoutPermission => "previews-without-permission",
            Self::AllowsUnpermittedPreview => "allows-unpermitted-preview",
            Self::ProbesEveryEntity => "probes-every-entity",
            Self::NoPictureInput => "no-call-picture-input",
            Self::CallSoundInClassA => "call-sound-in-class-a",
            Self::EightChannelCallSound => "eight-channel-call-sound",
            Self::CallPicturesRareIdr => "call-pictures-rare-idr",
            Self::SoundAfterCall => "call-sound-after-end",
            Self::KeepsCallBinding => "keeps-call-binding",
            Self::BindsCallersInput => "binds-callers-input",
            Self::SoundDuringPreview => "sound-during-preview",
            Self::CallChannelsDiffer => "call-channels-differ",
            Self::EchoesCallVersion => "echoes-call-version",
            Self::UnknownCallMessageAccepted => "unknown-call-message-accepted",
            Self::CallNameControlCharacter => "call-name-control-character",
            Self::ControllerTakesProbes => "controller-takes-probes",
            Self::ReusesCallId => "reuses-call-id",
            Self::CancelsBeforeRinging => "cancels-before-ringing",
            Self::ReservedStreamClassBits => "reserved-stream-class-bits",
            Self::NoAudioOnlyFlag => "no-audio-only-flag",
            Self::AutoAcceptBeforeStreams => "auto-accept-before-streams",
            Self::SoundClassBitWrong => "sound-class-bit-wrong",
            Self::CallerClassAUnasked => "caller-class-a-unasked",
            Self::SkipsFormatHandshake => "skips-format-handshake",
            Self::ReservedProbeFlag => "reserved-probe-flag",
            Self::NoPreviewOkFlag => "no-preview-ok-flag",
            Self::PreviewRefusalEndsCall => "preview-refusal-ends-call",
            Self::UnknownPreviewNotCancelled => "unknown-preview-not-cancelled",
            Self::BindsBeforePreviewAnswer => "binds-before-preview-answer",
            Self::ChangesOutputAfterPreview => "changes-output-after-preview",
            Self::AcceptsWithoutPerson => "accepts-without-person",
            Self::RefusesCallsSilently => "refuses-calls-silently",
            Self::AbandonsWithoutCancel => "abandons-without-cancel",
            Self::HangsUpSilently => "hangs-up-silently",
            Self::IgnoresPathLatency => "ignores-path-latency",
            Self::ClassAFallsBack => "call-class-a-falls-back",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::NoVendorUniqueCapability => "CALL-22",
            Self::ProbeWithoutTakesCalls => "CALL-23",
            Self::SlowRingAnswer => "CALL-24",
            Self::RingsAgain => "CALL-25",
            Self::NoRingLimit => "CALL-26",
            Self::RejectsLaterVersion => "CALL-09",
            Self::NoRetry => "CALL-10",
            Self::SlowAlive => "CALL-13",
            Self::NoSilenceEnd => "CALL-13",
            Self::IgnoresCallTimers => "CALL-14",
            Self::IgnoresRefusal => "CALL-40",
            Self::UnknownCallNotCancelled => "CALL-16",
            Self::AddressesCallerMac => "CALL-12",
            Self::AcceptNamesNoEntity => "CALL-11",
            Self::NoAutoAnsweredFlag => "CALL-19",
            Self::PicturesInSoundCall => "CALL-18",
            Self::IgnoresCallerClass => "CALL-20",
            Self::NoPreviewFlag => "CALL-27",
            Self::PreviewsWithoutPermission => "CALL-28",
            Self::AllowsUnpermittedPreview => "CALL-29",
            Self::ProbesEveryEntity => "CALL-21",
            Self::NoPictureInput => "CALL-01",
            Self::CallSoundInClassA => "CALL-02",
            Self::EightChannelCallSound => "CALL-03",
            Self::CallPicturesRareIdr => "CALL-04",
            Self::SoundAfterCall => "CALL-15",
            Self::KeepsCallBinding => "CALL-17",
            Self::BindsCallersInput => "CALL-17",
            Self::SoundDuringPreview => "CALL-31",
            Self::CallChannelsDiffer => "CALL-32",
            Self::EchoesCallVersion => "CALL-34",
            Self::UnknownCallMessageAccepted => "CALL-35",
            Self::CallNameControlCharacter => "CALL-36",
            Self::ControllerTakesProbes => "CALL-37",
            Self::ReusesCallId => "CALL-38",
            Self::CancelsBeforeRinging => "CALL-39",
            Self::ReservedStreamClassBits => "CALL-41",
            Self::NoAudioOnlyFlag => "CALL-42",
            Self::AutoAcceptBeforeStreams => "CALL-43",
            Self::SoundClassBitWrong => "CALL-44",
            Self::CallerClassAUnasked => "CALL-45",
            Self::SkipsFormatHandshake => "CALL-46",
            Self::ReservedProbeFlag => "CALL-48",
            Self::NoPreviewOkFlag => "CALL-50",
            Self::PreviewRefusalEndsCall => "CALL-51",
            Self::UnknownPreviewNotCancelled => "CALL-52",
            Self::BindsBeforePreviewAnswer => "CALL-53",
            Self::ChangesOutputAfterPreview => "CALL-54",
            Self::AcceptsWithoutPerson => "CALL-55",
            Self::RefusesCallsSilently => "CALL-56",
            Self::AbandonsWithoutCancel => "CALL-57",
            Self::HangsUpSilently => "CALL-58",
            Self::IgnoresPathLatency => "CALL-06",
            Self::ClassAFallsBack => "CALL-59",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::NoVendorUniqueCapability => "leaves VENDOR_UNIQUE_SUPPORTED out of ADP",
            Self::ProbeWithoutTakesCalls => "answers CALL_PROBE with TAKES_CALLS clear",
            Self::SlowRingAnswer => "answers CALL_RING after 700 ms",
            Self::RingsAgain => "rings again for a CALL_RING sent again",
            Self::NoRingLimit => "takes every new ring, however close together",
            Self::RejectsLaterVersion => "refuses messages of a later protocol version",
            Self::NoRetry => "sends each call command once",
            Self::SlowAlive => "sends CALL_ALIVE every 3 s",
            Self::NoSilenceEnd => "keeps a call through any silence",
            Self::IgnoresCallTimers => "keeps a call it places past the 20 s and 30 s timers",
            Self::IgnoresRefusal => "goes on with a call whose command is refused or unanswered",
            Self::UnknownCallNotCancelled => "sends no CALL_CANCEL for calls it does not have",
            Self::AddressesCallerMac => "addresses later commands by the caller's MAC address",
            Self::AcceptNamesNoEntity => "states its streams under entity ID 0",
            Self::NoAutoAnsweredFlag => "leaves AUTO_ANSWERED clear when it answers alone",
            Self::PicturesInSoundCall => "states a picture output in a call with sound alone",
            Self::IgnoresCallerClass => "states Class A sound whatever the caller chose",
            Self::NoPreviewFlag => "leaves PREVIEW clear in its CALL_PROBE response",
            Self::PreviewsWithoutPermission => "asks for previews its ring did not permit",
            Self::AllowsUnpermittedPreview => "takes a preview of a call it did not permit one of",
            Self::ProbesEveryEntity => "probes entities that leave VENDOR_UNIQUE_SUPPORTED clear",
            Self::NoPictureInput => "sends pictures but has no picture STREAM_INPUT",
            Self::CallSoundInClassA => "advertises its call sound in Class A alone",
            Self::EightChannelCallSound => "sends its call sound in 8 channels",
            Self::CallPicturesRareIdr => "sends an IDR picture every 2 s in call pictures",
            Self::SoundAfterCall => "sends sound for 200 ms after a call ends",
            Self::KeepsCallBinding => "keeps its inputs bound after a call",
            Self::BindsCallersInput => "binds the caller's input with CONNECT_RX",
            Self::SoundDuringPreview => "sends sound during a preview",
            Self::CallChannelsDiffer => {
                "sends a different signal on each channel of its call sound"
            }
            Self::EchoesCallVersion => "answers in the command's protocol version",
            Self::UnknownCallMessageAccepted => "answers unknown call message types SUCCESS",
            Self::CallNameControlCharacter => "sends a name with a control character in it",
            Self::ControllerTakesProbes => "takes CALL_PROBE and CALL_RING at its controller",
            Self::ReusesCallId => "places every call with the same call_id",
            Self::CancelsBeforeRinging => {
                "sends CALL_CANCEL when it abandons a call before CALL_RINGING"
            }
            Self::ReservedStreamClassBits => {
                "sets undefined bits of ring_flags, stream_classes and accept_flags"
            }
            Self::NoAudioOnlyFlag => "leaves AUDIO_ONLY clear when it calls with sound alone",
            Self::AutoAcceptBeforeStreams => "answers alone before it has the caller's streams",
            Self::SoundClassBitWrong => "states the sound stream's class bit the wrong way round",
            Self::CallerClassAUnasked => {
                "chooses Class A for calls to callees that did not set CLASS_A"
            }
            Self::SkipsFormatHandshake => {
                "skips the format change of §4.6 and binds before the caller's answer"
            }
            Self::ReservedProbeFlag => "sets an undefined bit of its CALL_PROBE flags",
            Self::NoPreviewOkFlag => {
                "leaves PREVIEW_OK clear when it permits a preview of a call with sound alone"
            }
            Self::PreviewRefusalEndsCall => "ends a call whose CALL_PREVIEW is refused",
            Self::UnknownPreviewNotCancelled => {
                "sends no CALL_CANCEL after CALL_PREVIEW for a call it does not have"
            }
            Self::BindsBeforePreviewAnswer => {
                "binds the caller's outputs before the caller takes the preview"
            }
            Self::ChangesOutputAfterPreview => {
                "changes its output when a previewed call is answered"
            }
            Self::AcceptsWithoutPerson => "answers calls alone that a person answers",
            Self::RefusesCallsSilently => "refuses calls without CALL_BUSY or CALL_DECLINE",
            Self::AbandonsWithoutCancel => "abandons a ringing call without CALL_CANCEL",
            Self::HangsUpSilently => "ends an answered call without CALL_HANG_UP",
            Self::IgnoresPathLatency => {
                "plays a call without reading the path_latency of the other side's clusters"
            }
            Self::ClassAFallsBack => "sets CLASS_A but answers calls in Class A in Class B",
        }
    }

    fn pics(&self) -> Pics {
        let mut pics = match self {
            Self::AcceptsWithoutPerson | Self::RefusesCallsSilently => person_answered_pics(),
            _ => call_endpoint_pics(),
        };
        match self {
            Self::NoPictureInput => pics.streams.inputs.truncate(usize::from(PICTURE_INPUT)),
            Self::CallSoundInClassA => {
                if let Some(sound) = pics.streams.outputs.get_mut(usize::from(SOUND_OUTPUT)) {
                    sound.class = Some(SrClass::A);
                    sound.format = hex(SOUND_CLASS_A);
                }
            }
            Self::EightChannelCallSound => {
                if let Some(sound) = pics.streams.outputs.get_mut(usize::from(SOUND_OUTPUT)) {
                    sound.format = hex(aaf_48k(8, 24, 12));
                }
            }
            _ => {}
        }
        pics
    }
}

/// The call fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<CallFault> {
    match fault {
        Some(Fault::Calling(fault)) => Some(fault),
        _ => None,
    }
}

/// An AV Calling call endpoint and call entity of protocol version 3,
/// with pictures in MJPEG and H.264, Class A, preview and one
/// microphone, that answers tslan-cert's calls without a person, previews
/// those that permit it, and places calls from a controller of its own.
pub fn call_endpoint_pics() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "simulated call endpoint".to_owned();
    pics.profiles.push(ProfileClaim {
        key: "av_calling".to_owned(),
        version: "1.0-draft".to_owned(),
    });
    pics.roles.insert(Role::CallEndpoint);
    pics.roles.insert(Role::CallEntity);
    pics.calling = CallingPics {
        protocol_version: 3,
        pictures: true,
        auto_answer: true,
        class_a: true,
        preview: true,
        previews_tester: true,
        answers_tester: None,
        places_calls: true,
        permits_preview: true,
        one_microphone: true,
        separate_controller: true,
    };
    pics.video.h264 = true;
    pics.audio.sample_rates = [48_000].into();
    pics.audio.channel_counts = [2].into();
    let port = |class, format: StreamFormat| StreamPortPics {
        class: Some(class),
        format: hex(format),
    };
    pics.streams.outputs = vec![
        StreamPortPics {
            class: Some(SrClass::A),
            format: String::new(),
        },
        port(SrClass::B, SOUND_CLASS_B),
        port(SrClass::B, MJPEG_720P),
    ];
    pics.streams.inputs = vec![
        port(SrClass::B, SOUND_CLASS_B),
        port(SrClass::B, MJPEG_720P),
    ];
    pics
}

/// A stream format as a PICS gives it.
fn hex(format: StreamFormat) -> String {
    format!("{:#018x}", format.0)
}

/// The same call endpoint, but one whose calls from tslan-cert a person
/// answers, the operator, though it answers some callers alone; its call
/// entity's ID is its application's controller too.
pub fn person_answered_pics() -> Pics {
    let mut pics = call_endpoint_pics();
    pics.device.name = "simulated call endpoint a person answers".to_owned();
    pics.calling.answers_tester = Some(false);
    pics.calling.separate_controller = false;
    pics
}

/// The kinds of simulated DUT the call tests run on.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![call_endpoint_pics(), person_answered_pics()]
}

/// The call sound and picture outputs it states, apart from its other
/// output, 0.
const SOUND_OUTPUT: u16 = 1;
const PICTURE_OUTPUT: u16 = 2;

/// The inputs it binds in a call.
const SOUND_INPUT: u16 = 0;
const PICTURE_INPUT: u16 = 1;

/// How long it goes on sending sound after a call ends, with the fault.
const LINGER: Nanos = 200 * MILLISECOND;

/// How long its call entity takes to answer, and with the slow fault.
const TURNAROUND: Nanos = 400 * MICROSECOND;
const SLOW_RING_ANSWER: Nanos = 700 * MILLISECOND;

/// How long its application takes to show a ring, and to answer one
/// without a person once it has the caller's streams.
const SHOW_RING: Nanos = 200 * MILLISECOND;
const AUTO_ANSWER_AFTER: Nanos = 500 * MILLISECOND;

/// How long the operator takes to answer a call that rings, once asked.
const PERSON_ANSWERS_AFTER: Nanos = 2 * SECOND;

/// How long the operator takes to place, end or decline a call, once
/// asked.
const PERSON_ACTS_AFTER: Nanos = 500 * MILLISECOND;

/// When it answers a call that rings alone, with the fault that has it
/// answer calls a person answers.
const ALONE_AFTER: Nanos = 2 * SECOND;

/// When it answers alone after CALL_RINGING, with the fault that has it
/// answer before it has the caller's streams.
const EARLY_ACCEPT: Nanos = 100 * MILLISECOND;

/// The bit no call flags octet defines that the faults set.
const UNDEFINED_BIT: u8 = 0x80;

/// Where a call stands, as the callee sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The ring is taken; the application shows it at the time given.
    Starting { show_at: Nanos },
    /// CALL_RINGING is sent and waits for the caller's streams.
    Ringing,
    /// The caller's streams are here; the call rings.
    Rung,
    /// CALL_PREVIEW is sent and waits for its response.
    AskingPreview,
    /// CALL_ACCEPT is sent and waits for its response.
    Accepting,
    /// Answered.
    InCall,
}

/// A call the DUT takes part in.
#[derive(Debug, Clone)]
struct Call {
    id: u64,
    /// The caller's controller, and its MAC address.
    caller: EntityId,
    caller_mac: MacAddress,
    ring_flags: u8,
    phase: Phase,
    caller_streams: Option<SideStreams>,
    /// The last time it heard from the caller in this call.
    last_heard: Nanos,
    next_alive: Option<Nanos>,
    accept_at: Option<Nanos>,
    /// When the operator was asked to answer it.
    operator_asked: Option<Nanos>,
    /// The caller took its CALL_PREVIEW: it sees and hears the caller.
    previewing: bool,
    /// The streams it stated in its CALL_ACCEPT.
    stated: Option<SideStreams>,
}

impl Call {
    /// Has the operator answer the call once it rings, if they were
    /// asked to.
    fn person_answers(&mut self, now: Nanos) {
        if let Some(asked) = self.operator_asked
            && self.phase == Phase::Rung
            && self.accept_at.is_none()
        {
            self.accept_at = Some((asked + PERSON_ANSWERS_AFTER).max(now));
        }
    }

    /// The call rings for a person from `now`: the operator answers it if
    /// asked, and with the fault it answers alone all the same.
    fn rings_for_person(&mut self, now: Nanos, alone: bool, fault: Option<CallFault>) {
        self.person_answers(now);
        if !alone && fault == Some(CallFault::AcceptsWithoutPerson) && self.accept_at.is_none() {
            self.accept_at = Some(now + ALONE_AFTER);
        }
    }
}

/// A command of the DUT's own, waiting for its response.
#[derive(Debug, Clone)]
struct Outgoing {
    call_id: u64,
    message: CallMessageType,
    sequence_id: u16,
    destination: MacAddress,
    bytes: Vec<u8>,
    tries: u32,
    next_try: Nanos,
}

/// The DUT's call entity and application.
pub(crate) struct CallSide {
    fault: Option<CallFault>,
    pics: CallingPics,
    name: String,
    /// Each ring taken in the last 30 s: its controller, call and time.
    kept: Vec<(EntityId, u64, Nanos)>,
    /// The last new ring taken from each controller, and from any.
    last_ring_from: Vec<(EntityId, Nanos)>,
    last_ring: Option<Nanos>,
    calls: Vec<Call>,
    sequence: u16,
    outgoing: Vec<Outgoing>,
    /// The entities it has probed once on their appearance.
    probed: Vec<EntityId>,
    /// What its call streams do now.
    streams: CallStreamState,
    /// Its CALL_PROBEs waiting for a response: each sequence ID, and the
    /// entity probed and its MAC address.
    probing: Vec<(u16, EntityId, MacAddress)>,
    /// The call entities that answered its probes.
    known: Vec<caller::Known>,
    /// The calls it placed.
    placed: Vec<caller::PlacedCall>,
    /// How many calls it has placed.
    placed_count: u64,
    /// What the operator was asked to do, and when they do it.
    action: Option<(Nanos, OperatorTask)>,
    /// The formats and classes of its call outputs outside a call.
    home: Vec<(u16, StreamFormat, SrClass)>,
    /// What it reads of the other side's entity model.
    latency: latency::LatencyReader,
    /// The protocol version of the command it answers now.
    answering_version: u16,
    /// It sends and takes H.264 pictures.
    h264: bool,
}

/// What the DUT's call streams do now.
#[derive(Debug, Clone, Default)]
struct CallStreamState {
    /// Its call outputs send sound and pictures.
    sending: bool,
    /// It has an answered call.
    answered: bool,
    /// Its bound inputs: each input, and the talker and output it is
    /// bound to.
    bound: Vec<(u16, u64, u16)>,
    /// Until when it goes on sending after a call, with the fault.
    linger_until: Option<Nanos>,
}

impl CallSide {
    /// The call side of a DUT whose PICS says it is a call entity.
    pub(crate) fn for_pics(pics: &Pics, fault: Option<Fault>) -> Option<Self> {
        let calls = pics.has_role(Role::CallEntity) || pics.has_role(Role::CallEndpoint);
        let fault = self::fault(fault);
        let name = if fault == Some(CallFault::CallNameControlCharacter) {
            "Simulated\tdesk"
        } else {
            "Simulated desk"
        };
        let home = [SOUND_OUTPUT, PICTURE_OUTPUT]
            .into_iter()
            .filter_map(|output| {
                let port = pics.streams.outputs.get(usize::from(output))?;
                Some((output, port.stream_format(&pics.audio)?, port.sr_class()))
            })
            .collect();
        calls.then(|| Self {
            fault,
            pics: pics.calling.clone(),
            name: name.to_owned(),
            kept: Vec::new(),
            last_ring_from: Vec::new(),
            last_ring: None,
            calls: Vec::new(),
            streams: CallStreamState::default(),
            sequence: 0x4000,
            outgoing: Vec::new(),
            probed: Vec::new(),
            probing: Vec::new(),
            known: Vec::new(),
            placed: Vec::new(),
            placed_count: 0,
            action: None,
            home,
            latency: latency::LatencyReader::default(),
            answering_version: 0,
            h264: pics.video.h264,
        })
    }

    fn version(&self) -> u16 {
        self.pics.protocol_version.max(1)
    }

    fn probe_flags(&self) -> u8 {
        let mut flags = probe_flags::APP_OPEN;
        if self.fault != Some(CallFault::ProbeWithoutTakesCalls) {
            flags |= probe_flags::TAKES_CALLS;
        }
        if self.fault == Some(CallFault::ReservedProbeFlag) {
            flags |= 0x40;
        }
        if self.version() >= 3 {
            let calling = &self.pics;
            for (on, flag) in [
                (calling.pictures, probe_flags::PICTURES),
                (calling.auto_answer, probe_flags::AUTO_ANSWER),
                (calling.class_a, probe_flags::CLASS_A),
                (
                    calling.preview && self.fault != Some(CallFault::NoPreviewFlag),
                    probe_flags::PREVIEW,
                ),
            ] {
                if on {
                    flags |= flag;
                }
            }
        }
        flags
    }

    /// How it treats a CALL_RING from `controller` for `call_id` at
    /// `now`: SUCCESS for a ring it keeps, and whether it is new; or
    /// NO_RESOURCES beyond the limits.
    fn take_ring(&mut self, now: Nanos, controller: EntityId, call_id: u64) -> (CallStatus, bool) {
        self.kept.retain(|(_, _, time)| now - *time < RING_KEPT);
        if self.kept.iter().any(|(kept_controller, kept_call, _)| {
            *kept_controller == controller && *kept_call == call_id
        }) {
            return (
                CallStatus::SUCCESS,
                self.fault == Some(CallFault::RingsAgain),
            );
        }
        let from_controller = self
            .last_ring_from
            .iter()
            .find(|(from, _)| *from == controller)
            .map(|(_, time)| *time);
        let too_soon = from_controller.is_some_and(|time| now - time < RING_GAP_PER_CONTROLLER)
            || self.last_ring.is_some_and(|time| now - time < RING_GAP);
        if too_soon && self.fault != Some(CallFault::NoRingLimit) {
            return (CallStatus::NO_RESOURCES, false);
        }
        self.kept.push((controller, call_id, now));
        self.last_ring_from.retain(|(from, _)| *from != controller);
        self.last_ring_from.push((controller, now));
        self.last_ring = Some(now);
        (CallStatus::SUCCESS, true)
    }

    /// Its own streams for the call, matched to the caller's (§4.6).
    fn own_streams(&self, entity: EntityId, call: &Call) -> SideStreams {
        let caller = call.caller_streams;
        let class_a = self.pics.class_a && self.fault != Some(CallFault::ClassAFallsBack);
        let audio_only = call.ring_flags & ring_flags::AUDIO_ONLY != 0;
        let mut classes = 0;
        let caller_sound = caller.and_then(|side| side.streams.audio);
        let caller_sound_a = caller_sound.is_some_and(|stream| !stream.format.is_class_b());
        let sound = match caller_sound {
            _ if self.fault == Some(CallFault::IgnoresCallerClass) && self.pics.class_a => {
                classes |= stream_classes::SOUND_CLASS_A;
                SOUND_CLASS_A
            }
            Some(stream) if sound_suits(stream.format) && (!caller_sound_a || class_a) => {
                if caller_sound_a {
                    classes |= stream_classes::SOUND_CLASS_A;
                }
                stream.format
            }
            _ => SOUND_CLASS_B,
        };
        let states_picture = self.pics.pictures
            && (!audio_only || self.fault == Some(CallFault::PicturesInSoundCall));
        let picture = states_picture.then(|| {
            let caller_picture = caller.and_then(|side| side.streams.video);
            let caller_picture_a = caller.is_some_and(|side| {
                side.stream_classes
                    .is_some_and(|classes| classes & stream_classes::PICTURE_CLASS_A != 0)
            });
            match caller_picture {
                Some(stream)
                    if self.picture_suits(stream.format, caller_picture_a)
                        && (!caller_picture_a || class_a) =>
                {
                    if caller_picture_a {
                        classes |= stream_classes::PICTURE_CLASS_A;
                    }
                    stream.format
                }
                _ => MJPEG_720P,
            }
        });
        let version_3 = self.version() >= 3;
        if self.fault == Some(CallFault::SoundClassBitWrong) {
            classes ^= stream_classes::SOUND_CLASS_A;
        }
        let mut accept = 0;
        let alone = self.pics.answers_alone() && call.operator_asked.is_none();
        if alone && self.fault != Some(CallFault::NoAutoAnsweredFlag) {
            accept |= accept_flags::AUTO_ANSWERED;
        }
        if self.fault == Some(CallFault::ReservedStreamClassBits) {
            classes |= UNDEFINED_BIT;
            accept |= UNDEFINED_BIT;
        }
        let entity = if self.fault == Some(CallFault::AcceptNamesNoEntity) {
            EntityId(0)
        } else {
            entity
        };
        SideStreams {
            streams: CallStreams {
                entity,
                video: picture.map(|format| CallStream {
                    output: PICTURE_OUTPUT,
                    format,
                }),
                audio: Some(CallStream {
                    output: SOUND_OUTPUT,
                    format: sound,
                }),
            },
            stream_classes: version_3.then_some(classes),
            accept_flags: version_3.then_some(accept),
        }
    }

    /// Whether it can send and receive pictures in `format`, in Class A
    /// if `class_a`.
    fn picture_suits(&self, format: StreamFormat, class_a: bool) -> bool {
        let codec = match format.kind() {
            FormatKind::Cvf(Cvf::Mjpeg(_)) => true,
            FormatKind::Cvf(Cvf::H264) => self.h264,
            _ => false,
        };
        codec && (!class_a || self.pics.class_a)
    }

    /// Whether its inputs take the streams the caller stated, so that it
    /// may ask for a preview (§4.8).
    fn inputs_take(&self, caller: Option<&SideStreams>) -> bool {
        let Some(caller) = caller else {
            return false;
        };
        let sound_a = caller
            .streams
            .audio
            .is_some_and(|stream| !stream.format.is_class_b());
        let sound = caller
            .streams
            .audio
            .is_none_or(|stream| sound_suits(stream.format) && (!sound_a || self.pics.class_a));
        let picture_a = caller
            .stream_classes
            .is_some_and(|classes| classes & stream_classes::PICTURE_CLASS_A != 0);
        let picture = caller
            .streams
            .video
            .filter(|_| self.pics.pictures)
            .is_none_or(|stream| self.picture_suits(stream.format, picture_a));
        sound && picture
    }

    /// Whether it asks to preview `call`.
    fn previews(&self, call: &Call) -> bool {
        let permitted = call.ring_flags & ring_flags::PREVIEW_OK != 0
            || self.fault == Some(CallFault::PreviewsWithoutPermission);
        self.pics.preview
            && self.pics.previews_tester
            && permitted
            && self.inputs_take(call.caller_streams.as_ref())
    }
}

/// Whether the DUT can send and receive call sound in `format`: 2-channel
/// AAF at 48 kHz, 24 or 32 bits, in Class A or B.
fn sound_suits(format: StreamFormat) -> bool {
    matches!(
        format.kind(),
        FormatKind::Aaf(aaf)
            if aaf.channels == 2
                && format.sample_rate() == Some(48_000)
                && matches!(aaf.bit_depth, 24 | 32)
                && matches!(aaf.samples_per_frame, 6 | 12)
    )
}

/// Whether `message` ends a call, so that it is still sent again once
/// the call has ended.
fn ends_a_call(message: CallMessageType) -> bool {
    matches!(
        message,
        CallMessageType::CANCEL
            | CallMessageType::HANG_UP
            | CallMessageType::DECLINE
            | CallMessageType::BUSY
    )
}

/// Whether an AECPDU is a call protocol message.
pub(crate) fn is_call(frame: &Frame) -> bool {
    VendorUniquePdu::decode(&frame.payload)
        .is_ok_and(|pdu| pdu.protocol_id == ::atdecc::call::CALL_PROTOCOL_ID)
}

/// A call message's common fields and the fields after them; `None`
/// when they are short.
fn read_common(payload: &[u8]) -> Option<(CallMessageType, u16, u64, &[u8])> {
    let common = payload.get(..12)?;
    let message = CallMessageType(u16::from_be_bytes([common[0], common[1]]) & 0x7fff);
    let version = u16::from_be_bytes([common[2], common[3]]);
    let mut call_id = [0; 8];
    call_id.copy_from_slice(&common[4..12]);
    Some((
        message,
        version,
        u64::from_be_bytes(call_id),
        &payload[12..],
    ))
}

impl FaultyDut {
    /// The entity capabilities its ADP gives: its ENTITY's, but without
    /// VENDOR_UNIQUE_SUPPORTED with the no-vendor-unique-capability fault.
    pub(crate) fn advertised_capabilities(&self) -> EntityCapabilities {
        let capabilities = self.entity_capabilities();
        let left_out = self
            .calling
            .as_ref()
            .is_some_and(|side| side.fault == Some(CallFault::NoVendorUniqueCapability));
        if left_out {
            EntityCapabilities(capabilities.0 & !EntityCapabilities::VENDOR_UNIQUE_SUPPORTED.0)
        } else {
            capabilities
        }
    }

    /// Sends a call response to `command`.
    #[allow(clippy::too_many_arguments, reason = "a response's parts")]
    fn emit_call_response(
        &self,
        destination: MacAddress,
        command: &AecpHeader,
        status: u8,
        message: CallMessageType,
        call_id: u64,
        data: &[u8],
        delay: Nanos,
        out: &mut Vec<Emission>,
    ) {
        let version = match &self.calling {
            Some(side) if side.fault == Some(CallFault::EchoesCallVersion) => {
                side.answering_version
            }
            Some(side) => side.version(),
            None => 2,
        };
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            status,
            ..*command
        };
        let bytes = encode(&header, message, version, call_id, data);
        if !bytes.is_empty() {
            self.emit(destination, ETHERTYPE, bytes, delay, None, out);
        }
    }

    /// Sends a command of the application's to the caller of `call`, to
    /// be sent again after 0.5 s without a response.
    #[allow(clippy::too_many_arguments, reason = "a command's parts")]
    fn send_call_command(
        &mut self,
        now: Nanos,
        call_id: u64,
        caller: EntityId,
        caller_mac: MacAddress,
        message: CallMessageType,
        data: &[u8],
        out: &mut Vec<Emission>,
    ) {
        let entity = self.call_controller();
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        side.sequence = side.sequence.wrapping_add(1);
        let target = if side.fault == Some(CallFault::AddressesCallerMac) {
            EntityId::from_mac(::atdecc::MacAddress(caller_mac.0))
        } else {
            caller
        };
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: target,
            controller_entity_id: entity,
            sequence_id: side.sequence,
        };
        let bytes = encode(&header, message, side.version(), call_id, data);
        side.outgoing.push(Outgoing {
            call_id,
            message,
            sequence_id: side.sequence,
            destination: caller_mac,
            bytes: bytes.clone(),
            tries: 1,
            next_try: now + RETRY_AFTER,
        });
        self.emit(caller_mac, ETHERTYPE, bytes, TURNAROUND, None, out);
    }

    /// Ends a call, and drops its commands still waiting for a response.
    fn end_call(&mut self, call_id: u64) {
        if let Some(side) = self.calling.as_mut() {
            side.calls.retain(|call| call.id != call_id);
            side.outgoing
                .retain(|outgoing| outgoing.call_id != call_id || ends_a_call(outgoing.message));
        }
    }

    /// Answers a call protocol command.
    pub(crate) fn handle_call_command(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        self.take_call_command(now, frame, out);
        self.refresh_call_streams(now, out);
    }

    /// Answers a call protocol command, before its streams follow.
    fn take_call_command(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let command = pdu.header;
        if self.calling.is_none() {
            let mut bytes = vec![0; frame.payload.len() + 8];
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: CallStatus::NOT_IMPLEMENTED.0,
                ..command
            };
            if let Ok(length) = header.encode(&[&pdu.protocol_id, pdu.payload], &mut bytes) {
                bytes.truncate(length);
                self.emit(frame.source, ETHERTYPE, bytes, TURNAROUND, None, out);
            }
            return;
        }
        let Some((message, version, call_id, data)) = read_common(pdu.payload) else {
            let mut bytes = vec![0; frame.payload.len() + 8];
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: CallStatus::BAD_ARGUMENTS.0,
                ..command
            };
            if let Ok(length) = header.encode(&[&pdu.protocol_id, pdu.payload], &mut bytes) {
                bytes.truncate(length);
                self.emit(frame.source, ETHERTYPE, bytes, TURNAROUND, None, out);
            }
            return;
        };
        if let Some(side) = self.calling.as_mut() {
            side.answering_version = version;
        }
        let Some(side) = self.calling.as_ref() else {
            return;
        };
        let respond = |dut: &Self, status: CallStatus, data: &[u8], out: &mut Vec<Emission>| {
            dut.emit_call_response(
                frame.source,
                &command,
                status.0,
                message,
                call_id,
                data,
                TURNAROUND,
                out,
            );
        };
        let rejects_later = side.fault == Some(CallFault::RejectsLaterVersion);
        if version == 0 || (rejects_later && version > side.version()) {
            respond(self, CallStatus::BAD_ARGUMENTS, &[], out);
            return;
        }
        let controller = self.call_controller();
        let to_controller =
            command.target_entity_id == controller && controller != self.entity_id();
        let entity_message = matches!(message, CallMessageType::PROBE | CallMessageType::RING);
        if to_controller && entity_message && side.fault != Some(CallFault::ControllerTakesProbes) {
            respond(self, CallStatus::NOT_IMPLEMENTED, &[], out);
            return;
        }
        if !entity_message && side.placed.iter().any(|call| call.id == call_id) {
            self.take_caller_command(now, frame, &command, message, call_id, data, out);
            return;
        }
        let caller = command.controller_entity_id;
        let known = side
            .calls
            .iter()
            .any(|call| call.id == call_id && call.caller == caller);
        match message {
            CallMessageType::PROBE => {
                let mut answer = vec![side.probe_flags()];
                answer.push(side.name.len() as u8);
                answer.extend_from_slice(side.name.as_bytes());
                respond(self, CallStatus::SUCCESS, &answer, out);
            }
            CallMessageType::RING => self.handle_ring(now, frame, &command, call_id, data, out),
            CallMessageType::ALIVE if known => {
                if let Some(call) = self
                    .calling
                    .as_mut()
                    .and_then(|side| side.calls.iter_mut().find(|call| call.id == call_id))
                {
                    call.last_heard = now;
                }
                respond(self, CallStatus::SUCCESS, &[], out);
            }
            CallMessageType::CANCEL
            | CallMessageType::HANG_UP
            | CallMessageType::DECLINE
            | CallMessageType::BUSY => {
                respond(self, CallStatus::SUCCESS, &[], out);
                if known {
                    self.end_call(call_id);
                }
            }
            CallMessageType::RINGING | CallMessageType::ACCEPT | CallMessageType::ALIVE => {
                respond(self, CallStatus::SUCCESS, &[], out);
                if side.fault != Some(CallFault::UnknownCallNotCancelled) {
                    self.send_call_command(
                        now,
                        call_id,
                        caller,
                        frame.source,
                        CallMessageType::CANCEL,
                        &[],
                        out,
                    );
                }
            }
            PREVIEW => {
                // It is not the caller of this call, so it permits no preview.
                respond(
                    self,
                    CallStatus(tslan_cert_engine::calling::NOT_SUPPORTED),
                    &[],
                    out,
                );
                if !known && side.fault != Some(CallFault::UnknownPreviewNotCancelled) {
                    self.send_call_command(
                        now,
                        call_id,
                        caller,
                        frame.source,
                        CallMessageType::CANCEL,
                        &[],
                        out,
                    );
                }
            }
            _ if side.fault == Some(CallFault::UnknownCallMessageAccepted) => {
                respond(self, CallStatus::SUCCESS, &[], out);
            }
            _ => respond(self, CallStatus::NOT_IMPLEMENTED, &[], out),
        }
    }

    /// Takes or refuses a CALL_RING.
    fn handle_ring(
        &mut self,
        now: Nanos,
        frame: &Frame,
        command: &AecpHeader,
        call_id: u64,
        data: &[u8],
        out: &mut Vec<Emission>,
    ) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let delay = if side.fault == Some(CallFault::SlowRingAnswer) {
            SLOW_RING_ANSWER
        } else {
            TURNAROUND
        };
        let Some((_, rest)) = read_name(data) else {
            self.emit_call_response(
                frame.source,
                command,
                CallStatus::BAD_ARGUMENTS.0,
                CallMessageType::RING,
                call_id,
                &[],
                delay,
                out,
            );
            return;
        };
        let flags = rest.first().copied().unwrap_or(0);
        let caller = command.controller_entity_id;
        let (status, rings) = side.take_ring(now, caller, call_id);
        let in_call = side
            .calls
            .iter()
            .any(|call| matches!(call.phase, Phase::Accepting | Phase::InCall));
        let silent = in_call && side.fault == Some(CallFault::RefusesCallsSilently);
        if rings && !silent {
            side.calls.retain(|call| call.id != call_id);
            side.calls.push(Call {
                id: call_id,
                caller,
                caller_mac: frame.source,
                ring_flags: flags,
                phase: Phase::Starting {
                    show_at: now + SHOW_RING,
                },
                caller_streams: None,
                last_heard: now,
                next_alive: None,
                accept_at: None,
                operator_asked: None,
                previewing: false,
                stated: None,
            });
        }
        self.emit_call_response(
            frame.source,
            command,
            status.0,
            CallMessageType::RING,
            call_id,
            &[],
            delay,
            out,
        );
    }

    /// The response to one of its own commands, from the other side.
    fn handle_call_response(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let controller = self.call_controller();
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        if pdu.header.controller_entity_id != controller {
            return;
        }
        let Some((_, _, _, data)) = read_common(pdu.payload) else {
            return;
        };
        let status = pdu.header.status;
        let success = status == CallStatus::SUCCESS.0;
        let sequence_id = pdu.header.sequence_id;
        if let Some(position) = side
            .probing
            .iter()
            .position(|(sequence, _, _)| *sequence == sequence_id)
        {
            let (_, entity, mac) = side.probing.remove(position);
            if success {
                side.learn(entity, mac, data);
            }
            return;
        }
        let Some(position) = side
            .outgoing
            .iter()
            .position(|outgoing| outgoing.sequence_id == sequence_id)
        else {
            return;
        };
        let outgoing = side.outgoing.remove(position);
        if side.placed.iter().any(|call| call.id == outgoing.call_id) {
            self.take_caller_response(now, &outgoing, success);
            return;
        }
        let refused = !success && side.fault != Some(CallFault::IgnoresRefusal);
        let Some(index) = side
            .calls
            .iter()
            .position(|call| call.id == outgoing.call_id)
        else {
            return;
        };
        side.calls[index].last_heard = now;
        let call_id = outgoing.call_id;
        let (caller, caller_mac) = (side.calls[index].caller, side.calls[index].caller_mac);
        match outgoing.message {
            CallMessageType::RINGING if refused => self.end_call(call_id),
            CallMessageType::RINGING => {
                side.calls[index].caller_streams = SideStreams::decode(data);
                if matches!(side.calls[index].phase, Phase::Accepting | Phase::InCall) {
                    return;
                }
                if side.previews(&side.calls[index]) {
                    side.calls[index].phase = Phase::AskingPreview;
                    self.send_call_command(now, call_id, caller, caller_mac, PREVIEW, &[], out);
                } else {
                    let alone = side.pics.answers_alone();
                    let fault = side.fault;
                    let call = &mut side.calls[index];
                    call.phase = Phase::Rung;
                    if alone {
                        call.accept_at = Some(now + AUTO_ANSWER_AFTER);
                    }
                    call.rings_for_person(now, alone, fault);
                }
            }
            PREVIEW if !success && side.fault == Some(CallFault::PreviewRefusalEndsCall) => {
                self.end_call(call_id);
            }
            PREVIEW => {
                // Previewed or not, the call rings for a person, unless
                // the ring did not permit a preview and it answers alone.
                let alone = side.pics.answers_alone();
                let fault = side.fault;
                let call = &mut side.calls[index];
                call.phase = Phase::Rung;
                call.previewing = success;
                if alone && call.ring_flags & ring_flags::PREVIEW_OK == 0 {
                    call.accept_at = Some(now + AUTO_ANSWER_AFTER);
                }
                call.rings_for_person(now, alone, fault);
            }
            CallMessageType::ACCEPT if refused => self.end_call(call_id),
            CallMessageType::ACCEPT => side.calls[index].phase = Phase::InCall,
            CallMessageType::ALIVE if refused => self.end_call(call_id),
            _ => {}
        }
    }

    /// The operator was asked to do `task` on the DUT: to answer the call
    /// that rings, the latest one not yet answered, or to place, end or
    /// decline a call, which they do a moment later. Whether there is a
    /// call side to ask.
    pub(crate) fn ask_calling_operator(&mut self, now: Nanos, task: OperatorTask) -> bool {
        let Some(side) = self.calling.as_mut() else {
            return false;
        };
        match task {
            OperatorTask::AnswerCall => {
                let waiting = side.calls.iter_mut().rev().find(|call| {
                    !matches!(call.phase, Phase::Accepting | Phase::InCall)
                        && call.operator_asked.is_none()
                });
                if let Some(call) = waiting {
                    call.operator_asked = Some(now);
                    call.person_answers(now);
                }
            }
            OperatorTask::PlaceCall { .. } | OperatorTask::EndCall | OperatorTask::DeclineCall => {
                side.action = Some((now + PERSON_ACTS_AFTER, task));
            }
            _ => return false,
        }
        true
    }

    /// Does what the operator was asked to, once it is due.
    fn run_operator_action(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let Some((due, task)) = side.action else {
            return;
        };
        if due > now {
            return;
        }
        side.action = None;
        match task {
            OperatorTask::PlaceCall { pictures, preview } => {
                self.place_call(now, pictures, preview, out);
            }
            OperatorTask::EndCall => {
                if !self.abandon_placed_call(now, out) {
                    self.hang_up_answered_call(now, out);
                }
            }
            OperatorTask::DeclineCall => self.decline_call(now, out),
            _ => {}
        }
    }

    /// Ends the call it answered last, with CALL_HANG_UP.
    fn hang_up_answered_call(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let Some(side) = self.calling.as_ref() else {
            return;
        };
        let silent = side.fault == Some(CallFault::HangsUpSilently);
        let Some((call_id, caller, caller_mac)) = side
            .calls
            .iter()
            .rev()
            .find(|call| call.phase == Phase::InCall)
            .map(|call| (call.id, call.caller, call.caller_mac))
        else {
            return;
        };
        self.end_call(call_id);
        if !silent {
            let reason = self.reason_octet();
            self.send_call_command(
                now,
                call_id,
                caller,
                caller_mac,
                CallMessageType::HANG_UP,
                &reason,
                out,
            );
        }
    }

    /// Declines the call that rings last, with CALL_DECLINE.
    fn decline_call(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let Some(side) = self.calling.as_ref() else {
            return;
        };
        let silent = side.fault == Some(CallFault::RefusesCallsSilently);
        let Some((call_id, caller, caller_mac)) = side
            .calls
            .iter()
            .rev()
            .find(|call| !matches!(call.phase, Phase::Accepting | Phase::InCall))
            .map(|call| (call.id, call.caller, call.caller_mac))
        else {
            return;
        };
        self.end_call(call_id);
        if !silent {
            let reason = self.reason_octet();
            self.send_call_command(
                now,
                call_id,
                caller,
                caller_mac,
                CallMessageType::DECLINE,
                &reason,
                out,
            );
        }
    }

    /// The `reason` octet of CALL_DECLINE and CALL_HANG_UP from protocol
    /// version 3, with no reason given.
    fn reason_octet(&self) -> Vec<u8> {
        match &self.calling {
            Some(side) if side.version() >= 3 => vec![tslan_cert_engine::calling::reason::NONE],
            _ => Vec::new(),
        }
    }

    /// Sees every frame the DUT receives, for the responses to the
    /// application's own commands.
    pub(crate) fn handle_calling_frame(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if self.calling.is_none() || frame.ethertype != ETHERTYPE {
            return;
        }
        if frame.payload.first() == Some(&::atdecc::avtp::subtype::ADP) {
            self.probe_on_appearance(frame, out);
            return;
        }
        if !is_call(frame) {
            self.take_descriptor(frame, out);
            return;
        }
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let controller = self.call_controller();
        match pdu.header.message_type {
            AecpMessageType::VENDOR_UNIQUE_RESPONSE => {
                self.handle_call_response(now, frame, out);
                self.refresh_call_streams(now, out);
            }
            AecpMessageType::VENDOR_UNIQUE_COMMAND
                if pdu.header.target_entity_id == controller && controller != self.entity_id() =>
            {
                self.handle_call_command(now, frame, out);
            }
            _ => {}
        }
    }

    /// The controller entity ID of its call application: its call
    /// entity's, or one of its own.
    pub(crate) fn call_controller(&self) -> EntityId {
        let entity = self.entity_id();
        match &self.calling {
            Some(side) if side.pics.separate_controller => EntityId(entity.0 ^ 0xca11),
            _ => entity,
        }
    }

    /// As a caller, probes an entity once when it appears in ADP, if it
    /// sets VENDOR_UNIQUE_SUPPORTED (§4.7).
    fn probe_on_appearance(&mut self, frame: &Frame, out: &mut Vec<Emission>) {
        let entity = self.entity_id();
        let controller = self.call_controller();
        let Ok(adpdu) = ::atdecc::Adpdu::decode(&frame.payload) else {
            return;
        };
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let vendor_unique = adpdu
            .entity_capabilities
            .contains(EntityCapabilities::VENDOR_UNIQUE_SUPPORTED);
        if adpdu.message_type == ::atdecc::AdpMessageType::ENTITY_AVAILABLE {
            side.latency.see(&adpdu, frame.source);
        }
        let probes = vendor_unique || side.fault == Some(CallFault::ProbesEveryEntity);
        if adpdu.message_type != ::atdecc::AdpMessageType::ENTITY_AVAILABLE
            || adpdu.entity_id == entity
            || !probes
            || side.probed.contains(&adpdu.entity_id)
        {
            return;
        }
        side.probed.push(adpdu.entity_id);
        side.sequence = side.sequence.wrapping_add(1);
        side.probing
            .push((side.sequence, adpdu.entity_id, frame.source));
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: adpdu.entity_id,
            controller_entity_id: controller,
            sequence_id: side.sequence,
        };
        let bytes = encode(&header, CallMessageType::PROBE, side.version(), 0, &[]);
        self.emit(frame.source, ETHERTYPE, bytes, SHOW_RING, None, out);
    }

    pub(crate) fn calling_poll_timeout(&self) -> Option<Nanos> {
        let side = self.calling.as_ref()?;
        let retries = side.outgoing.iter().map(|outgoing| outgoing.next_try);
        let calls = side.calls.iter().flat_map(|call| {
            let show = match call.phase {
                Phase::Starting { show_at } => Some(show_at),
                _ => None,
            };
            let silence =
                (side.fault != Some(CallFault::NoSilenceEnd)).then_some(call.last_heard + SILENCE);
            [show, call.next_alive, call.accept_at, silence]
        });
        retries
            .chain(calls.flatten())
            .chain(side.streams.linger_until)
            .chain(side.action.map(|(due, _)| due))
            .chain(side.caller_timeout())
            .min()
    }

    pub(crate) fn handle_calling_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.run_operator_action(now, out);
        self.run_call_timers(now, out);
        self.run_caller_timers(now, out);
        self.refresh_call_streams(now, out);
    }

    /// Runs the timers of its calls, before its streams follow.
    fn run_call_timers(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let entity = self.entity_id();
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let alive_every = if side.fault == Some(CallFault::SlowAlive) {
            3 * tslan_cert_engine::SECOND
        } else {
            ALIVE_EVERY
        };
        let no_retry = side.fault == Some(CallFault::NoRetry);
        // Retries, and the commands that have gone unanswered three times.
        let mut resend = Vec::new();
        let mut unanswered = Vec::new();
        let mut unanswered_sequences = Vec::new();
        for outgoing in &mut side.outgoing {
            if outgoing.next_try > now {
                continue;
            }
            if outgoing.tries >= TRIES || no_retry {
                unanswered.push((outgoing.call_id, outgoing.message));
                unanswered_sequences.push(outgoing.sequence_id);
            } else {
                outgoing.tries += 1;
                outgoing.next_try = now + RETRY_AFTER;
                resend.push((outgoing.destination, outgoing.bytes.clone()));
            }
        }
        side.outgoing
            .retain(|outgoing| !unanswered_sequences.contains(&outgoing.sequence_id));
        // What each call has due.
        let mut ended = Vec::new();
        let mut to_send = Vec::new();
        let silence_ends = side.fault != Some(CallFault::NoSilenceEnd);
        let early =
            side.fault == Some(CallFault::AutoAcceptBeforeStreams) && side.pics.answers_alone();
        for call in &mut side.calls {
            if silence_ends && now - call.last_heard >= SILENCE {
                ended.push(call.id);
                continue;
            }
            if let Phase::Starting { show_at } = call.phase
                && show_at <= now
            {
                call.phase = Phase::Ringing;
                call.next_alive = Some(now + alive_every);
                if early && call.ring_flags & ring_flags::PREVIEW_OK == 0 {
                    call.accept_at = Some(now + EARLY_ACCEPT);
                }
                to_send.push((
                    call.id,
                    call.caller,
                    call.caller_mac,
                    CallMessageType::RINGING,
                ));
            }
            if let Some(next) = call.next_alive
                && next <= now
            {
                call.next_alive = Some(now + alive_every);
                to_send.push((
                    call.id,
                    call.caller,
                    call.caller_mac,
                    CallMessageType::ALIVE,
                ));
            }
            if let Some(accept_at) = call.accept_at
                && accept_at <= now
            {
                call.accept_at = None;
                call.phase = Phase::Accepting;
                to_send.push((
                    call.id,
                    call.caller,
                    call.caller_mac,
                    CallMessageType::ACCEPT,
                ));
            }
        }
        let goes_on = side.fault == Some(CallFault::IgnoresRefusal);
        let preview_ends = side.fault == Some(CallFault::PreviewRefusalEndsCall);
        let mut placed_ended = Vec::new();
        for (call_id, message) in unanswered {
            match message {
                CallMessageType::RING if !goes_on => placed_ended.push(call_id),
                CallMessageType::RINGING | CallMessageType::ACCEPT if !goes_on => {
                    ended.push(call_id);
                }
                PREVIEW if preview_ends => ended.push(call_id),
                PREVIEW => {
                    if let Some(call) = side.calls.iter_mut().find(|call| call.id == call_id) {
                        call.phase = Phase::Rung;
                    }
                }
                _ => {}
            }
        }
        side.placed.retain(|call| !placed_ended.contains(&call.id));
        for (destination, bytes) in resend {
            self.emit(destination, ETHERTYPE, bytes, TURNAROUND, None, out);
        }
        for call_id in ended {
            self.end_call(call_id);
        }
        for (call_id, caller, caller_mac, message) in to_send {
            let data = if message == CallMessageType::ACCEPT {
                let Some(side) = self.calling.as_mut() else {
                    continue;
                };
                let Some(index) = side.calls.iter().position(|call| call.id == call_id) else {
                    continue;
                };
                let stated = side.own_streams(entity, &side.calls[index]);
                side.calls[index].stated = Some(stated);
                stated.encode()
            } else {
                Vec::new()
            };
            let still_on = self
                .calling
                .as_ref()
                .is_some_and(|side| side.calls.iter().any(|call| call.id == call_id));
            if still_on {
                self.send_call_command(now, call_id, caller, caller_mac, message, &data, out);
            }
        }
    }
}

/// The value of every sample of call sound in an answered call: a level
/// of 24 bits in 32.
const TONE: u32 = 0x0012_3400;

/// The size of each simulated picture frame's data.
const PICTURE_DATA: usize = 1000;

/// Call sound: silence outside an answered call, a steady level in one
/// (§4.2), the same on every channel unless the fault has it differ.
struct CallSound {
    format: StreamFormat,
    layout: AafLayout,
    sending: bool,
    channels_differ: bool,
}

impl StreamPayload for CallSound {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn max_frame_size(&self) -> u16 {
        u16::try_from(self.layout.pdu_length()).unwrap_or(u16::MAX)
    }

    fn interval(&self) -> Nanos {
        self.layout.interval()
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        let mut avtpdu = aaf_pdu(
            &self.layout,
            frame.stream_id,
            frame.sequence,
            frame.presentation as u32,
            frame.uncertain,
        );
        let channels = usize::from(self.layout.channels.max(1));
        if self.sending
            && let Some(data) = avtpdu.get_mut(AAF_HEADER_LEN..)
        {
            for (place, sample) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let other_channel = self.channels_differ && place % channels == 1;
                let level = if other_channel {
                    TONE ^ 0x0001_0000
                } else {
                    TONE
                };
                *sample = level.to_be_bytes();
            }
        }
        avtpdu
    }
}

/// Call pictures: MJPEG frames 30 times a second, or H.264 as the video
/// payload codes it, with no data outside an answered call (§4.2).
struct CallPicture {
    format: StreamFormat,
    sending: bool,
    h264: Option<VideoPayload>,
}

impl StreamPayload for CallPicture {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn max_frame_size(&self) -> u16 {
        match &self.h264 {
            Some(video) => video.max_frame_size(),
            None => u16::try_from(CVF_HEADER_LEN + PICTURE_DATA).unwrap_or(u16::MAX),
        }
    }

    fn interval(&self) -> Nanos {
        match &self.h264 {
            Some(video) => video.interval(),
            None => SECOND / 30,
        }
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        if let Some(video) = self.h264.as_mut() {
            let mut avtpdu = video.pdu(frame);
            if !self.sending && avtpdu.len() >= CVF_HEADER_LEN {
                avtpdu.truncate(CVF_HEADER_LEN);
                avtpdu[20..22].fill(0);
            }
            return avtpdu;
        }
        let data: &[u8] = if self.sending {
            &[0xa5; PICTURE_DATA]
        } else {
            &[]
        };
        mjpeg_pdu(
            frame.stream_id,
            frame.sequence,
            frame.presentation as u32,
            data,
        )
    }
}

/// The payload of a call output in `format`, `sending` or not, with the
/// DUT's call fault.
fn call_payload_of(
    output: u16,
    format: StreamFormat,
    sending: bool,
    fault: Option<CallFault>,
) -> Option<Box<dyn StreamPayload>> {
    match output {
        SOUND_OUTPUT => {
            let layout = AafLayout::of(format)?;
            Some(Box::new(CallSound {
                format,
                layout,
                sending,
                channels_differ: fault == Some(CallFault::CallChannelsDiffer),
            }))
        }
        PICTURE_OUTPUT => {
            let h264 = if is_h264(format) {
                let rare =
                    (fault == Some(CallFault::CallPicturesRareIdr)).then_some(MediaFault::RareIdr);
                Some(VideoPayload::new(format, rare)?)
            } else {
                None
            };
            Some(Box::new(CallPicture {
                format,
                sending,
                h264,
            }))
        }
        _ => None,
    }
}

/// The payload of a call endpoint's call outputs, silent at first.
fn call_payload(
    pics: &Pics,
    output: &StreamPortPics,
    index: u16,
    fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    if !pics.has_role(Role::CallEndpoint) {
        return None;
    }
    let format = output.stream_format(&pics.audio)?;
    call_payload_of(index, format, false, self::fault(fault))
}

/// The call module's payloads, for `payload_builders`.
pub(crate) const PAYLOADS: &[PayloadBuilder] = &[call_payload];

impl FaultyDut {
    /// Brings its call streams in line with its calls: sound and pictures
    /// only in an answered call (§4.2), and its own inputs bound to the
    /// outputs the caller stated, from the answer or the preview until
    /// the call ends (§4.2, §4.8).
    fn refresh_call_streams(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.read_path_latency(out);
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let fault = side.fault;
        let pictures = side.pics.pictures;
        let answered =
            side.calls.iter().any(|call| call.phase == Phase::InCall) || side.placed_answered();
        let previewing = side
            .calls
            .iter()
            .any(|call| call.previewing && call.phase != Phase::InCall);
        let binds = |call: &&Call| {
            call.phase == Phase::InCall
                || call.previewing
                || (call.phase == Phase::Accepting
                    && fault == Some(CallFault::SkipsFormatHandshake))
                || (call.phase == Phase::AskingPreview
                    && fault == Some(CallFault::BindsBeforePreviewAnswer))
        };
        let followed = side
            .calls
            .iter()
            .rev()
            .filter(binds)
            .find_map(|call| call.caller_streams)
            .or_else(|| side.placed_bound());
        let outputs = side.output_streams();
        let caller_preview = side.placed_previewing();
        let state = &mut side.streams;
        let newly_answered = answered && !state.answered;
        if state.answered && !answered && fault == Some(CallFault::SoundAfterCall) {
            state.linger_until = Some(now + LINGER);
        }
        state.answered = answered;
        if state.linger_until.is_some_and(|until| until <= now) {
            state.linger_until = None;
        }
        let sending = answered
            || caller_preview
            || state.linger_until.is_some()
            || (previewing && fault == Some(CallFault::SoundDuringPreview));
        let mut wanted = Vec::new();
        if let Some(caller) = followed {
            let entity = caller.streams.entity.0;
            if let Some(sound) = caller.streams.audio {
                wanted.push((SOUND_INPUT, entity, sound.output));
            }
            if let Some(picture) = caller.streams.video.filter(|_| pictures) {
                wanted.push((PICTURE_INPUT, entity, picture.output));
            }
        }
        if wanted.is_empty() && fault == Some(CallFault::KeepsCallBinding) {
            wanted.clone_from(&state.bound);
        }
        let sending_changed = sending != state.sending;
        state.sending = sending;
        let unbind: Vec<(u16, u64, u16)> = state
            .bound
            .iter()
            .copied()
            .filter(|binding| !wanted.contains(binding))
            .collect();
        let bind: Vec<(u16, u64, u16)> = wanted
            .iter()
            .copied()
            .filter(|binding| !state.bound.contains(binding))
            .collect();
        state.bound = wanted;
        let mut formats_changed = false;
        for (output, format, class) in outputs {
            let Some(stream) = self.srp.outputs.get_mut(usize::from(output)) else {
                continue;
            };
            let changed = stream.payload.format() != format || stream.class != class;
            if !changed && !sending_changed {
                continue;
            }
            if let Some(payload) = call_payload_of(output, format, sending, fault) {
                stream.payload = payload;
                stream.class = class;
                formats_changed |= changed;
            }
        }
        if formats_changed {
            self.update_srp(now);
            self.transmit_mrp(out);
        }
        if newly_answered
            && fault == Some(CallFault::BindsCallersInput)
            && let Some(caller) = followed
        {
            self.srp.acmp_sequence = self.srp.acmp_sequence.wrapping_add(1);
            let own = self.entity_id();
            let mut command = Acmpdu::command(
                AcmpMessageType::CONNECT_RX_COMMAND,
                own,
                (own, SOUND_OUTPUT),
                (caller.streams.entity, 0),
                self.srp.acmp_sequence,
            );
            command.flags = AcmpFlags::default();
            self.emit_acmp(&command, out);
        }
        if unbind.is_empty() && bind.is_empty() {
            return;
        }
        for (index, _, _) in unbind {
            if let Some(input) = self.srp.inputs.get_mut(usize::from(index)) {
                input.binding = None;
                input.destination = None;
                input.vlan = None;
                input.locked = false;
                input.stopped = false;
                input.next_probe = None;
            }
        }
        for (index, talker_entity, talker_unique_id) in bind {
            if let Some(input) = self.srp.inputs.get_mut(usize::from(index)) {
                input.binding = Some(Binding {
                    talker_entity,
                    talker_unique_id,
                    stream_id: 0,
                    bound_at: now,
                    ready_once: false,
                });
                input.destination = None;
                input.vlan = None;
                input.locked = false;
                input.stopped = false;
                input.probes = 0;
                input.next_probe = Some(now);
            }
        }
        self.update_srp(now);
        self.send_probes(now, out);
        self.transmit_mrp(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_pics_file_is_the_simulated_call_endpoint() {
        let file = Pics::from_toml(include_str!("../pics/calling.toml")).expect("a PICS file");
        assert_eq!(file, call_endpoint_pics());
    }
}
