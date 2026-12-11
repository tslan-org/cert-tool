//! The DUT's AVB Lite (AVB Lite profile 1.0), for a PICS that claims it:
//!
//! - the fallback from gPTP (2.2), which gptp's `lite` module weighs on
//!   the Pdelay exchange; once fallen back the DUT leaves gPTP's Pdelay
//!   exchange and sends the beacon (2.3) until the link comes up again;
//! - the status query, GET_LITE_STATUS and SET_LITE_CONFIG (2.4);
//! - CVU SRP (6), with avb-lite's participant: its talker's stream
//!   declared to every endpoint, its listeners admitted within its unicast
//!   fan-out and 75% of its link, and each one it cannot serve refused
//!   alone, with a Talker Failed sent to it;
//! - the AVB Lite PTP profile (5): gptp's end-to-end client follows the
//!   best grandmaster it hears, tagged or untagged, with the link-speed
//!   correction its Grandmaster Link TLV calls for; with none better, a
//!   grandmaster-capable DUT becomes the grandmaster itself, from the
//!   time it followed last.
//!
//! With a [`LiteFault`] it breaks one AVB Lite requirement.

use core::time::Duration;
use std::collections::BTreeSet;

use ::atdecc::lite::{
    CVU_PROTOCOL_ID, FallbackReason, LiteCommandType, LiteConfigFlags, LiteFlags, LiteMessage,
    LiteStatus, PtpProfile, STATUS_PROTOCOL_ID,
};
use ::atdecc::{AecpHeader, AecpMessageType, AemStatus, VendorUniquePdu};
use ::gptp::e2e::{Client, Config};
use ::gptp::lite::{Fallback, Reason, link_asymmetry};
use ::gptp::message::{Body, Message, PortIdentity};
use ::gptp::{ClockIdentity, MessageType};
use avb_lite::Participant;
use avb_mrp::Event as MrpEvent;
use avb_mrp::msrp::TalkerDeclaration;
use tslan_cert_engine::lite::{
    BROADCAST, Inner, LISTENER, MEDIA_PRIORITY, MEDIA_VLAN, PDELAY_DESTINATION, PTP_DESTINATION,
    TALKER_FAILED, VlanTag, acmp_of, msrp_declarations, tagged_frame, untag,
};
use tslan_cert_engine::lite_ptp::{
    ANNOUNCE_TIMEOUT, LiteGrandmaster, PRIORITY1_CAPABLE, PRIORITY1_INCAPABLE, ptp_tag,
};
use tslan_cert_engine::pics::{Pics, ProfileClaim, Restart, Role, StreamPortPics};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND, Verdict};

use crate::{Fault, FaultKind, FaultyDut, earliest};

/// IEEE 1722's ethertype, which ATDECC shares.
const AVTP_ETHERTYPE: u16 = ::atdecc::ETHERTYPE_AVTP;

/// The speed of its link, in Mb/s, as it reports it and admits against.
pub(crate) const LINK_SPEED: u32 = 100;

/// The most listeners its talker serves unicast (profile 6, the
/// recommended fan-out).
pub(crate) const FANOUT: u8 = 5;

/// How long it takes to send a CVU SRP message, a beacon, or an answer to
/// the status query.
const CVU_DELAY: Nanos = 50 * MICROSECOND;
const BEACON_DELAY: Nanos = 10 * MICROSECOND;
const STATUS_TURNAROUND: Nanos = 300 * MICROSECOND;
const PTP_DELAY: Nanos = 20 * MICROSECOND;

/// The tag of AVB Lite's transmit tokens, in their top 16 bits.
const TOKEN_TAG: u64 = 4 << 48;

/// The token for a PTP message whose transmit time it wants back.
fn ptp_token(message_type: MessageType, sequence: u16) -> u64 {
    TOKEN_TAG | (message_type as u64) << 16 | u64::from(sequence)
}

/// Where the AECP header holds the sequence_id, and where a vendor unique
/// PDU's payload starts after the protocol_id.
const SEQUENCE_AT: usize = 20;

/// An AVB Lite requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiteFault {
    /// Serves every listener of its stream, beyond its fan-out and its
    /// link, and refuses none.
    NoRefusal,
    /// Refuses a listener with a Talker Failed sent to every endpoint.
    BroadcastRefusal,
    /// Sends each CVU SRP declaration once, not again JoinTime later.
    NoRepeat,
    /// Sends every CVU SRP message with the same sequence_id.
    StuckSequence,
    /// Keeps refusing a listener once it has room for it.
    KeepsRefusal,
    /// Takes CVU SRP sent as a VENDOR_UNIQUE_RESPONSE, or under another
    /// protocol_id, as a command.
    TakesIgnorable,
    /// Its listener declares to all, not to its talker alone.
    ListenerToAll,
    /// Its listener declares Ready for a stream its link has no room for.
    ListenerTakesAny,
    /// Its listener keeps declaring for a stream input that is unbound.
    ListenerNoLeave,
    /// Sends its stream's frames two back to back every other period.
    BurstyMedia,
    /// Sends its stream's frames untagged.
    UntaggedMedia,
    /// Takes no PTP that is priority-tagged.
    IgnoresTaggedPtp,
    /// Takes no PTP that is untagged.
    IgnoresUntaggedPtp,
    /// Applies no correction for the grandmaster's link speed.
    NoLinkCorrection,
    /// Sends Sync every 250 ms as grandmaster.
    SlowSync,
    /// Answers a unicast `Delay_Req` with a multicast `Delay_Resp`.
    MulticastDelayResp,
    /// Sends no Grandmaster Link TLV in its Announce.
    NoGrandmasterLink,
    /// Sends its CVU SRP untagged.
    UntaggedCvu,
    /// Sends its PTP untagged, though its platform can tag it.
    UntaggedPtp,
    /// Reports standard AVB in GET_LITE_STATUS, though it runs AVB Lite.
    StatusNotActive,
    /// Answers SET_LITE_CONFIG as asked, and keeps its configuration.
    ConfigUnreported,
    /// Sends its gPTP Pdelay messages without the Endpoint Declaration
    /// TLV.
    NoEndpointTlv,
    /// Takes no Endpoint Declaration TLV of the older type, `0x0003`.
    IgnoresOldTlvType,
    /// Falls back after 5 unanswered `Pdelay_Req`, not 9.
    FallsBackEarly,
    /// Goes back to gPTP when a gPTP peer asks it for peer delay after
    /// the fallback.
    PromotesBack,
    /// Stays in AVB Lite when the link comes up again.
    LatchSurvivesLinkUp,
    /// Weighs the fallback only in the 10 s after the link comes up.
    EvaluatesAtStartOnly,
    /// Declares its talker's stream in MSRP after the fallback.
    MsrpAfterFallback,
    /// Falls back 30 s after the link comes up, with none of the
    /// conditions met.
    FallsBackUnprovoked,
    /// Numbers its beacons from 0, not on from its `Pdelay_Req`.
    BeaconSequenceRestarts,
    /// Sends its beacon every 6 s.
    BeaconEvery6s,
    /// Stops its beacon once a `Pdelay_Resp` answers one.
    BeaconStopsWhenAnswered,
    /// Sends no unsolicited GET_LITE_STATUS response.
    NoUnsolicitedStatus,
    /// Sends no unsolicited GET_LITE_STATUS response when its offset
    /// crosses 50 us.
    NoOffsetAlarm,
    /// Forgets SET_LITE_CONFIG's configuration when it restarts.
    ConfigForgotten,
    /// Sends its stream to its first listener alone.
    OneCopyOnly,
    /// Keeps its stream multicast once it has escalated.
    StaysMulticast,
    /// Moves its stream to the multicast address 300 ms before it declares
    /// the address.
    FramesBeforeDeclaration,
    /// Its listener drops stream frames sent to a multicast address.
    ListenerDropsMulticast,
    /// Its listener withdraws and declares again when its talker's
    /// address changes.
    ListenerRelocksOnAddressChange,
    /// Keeps the media VLAN 2 whatever it is set to.
    MediaVlanFixed,
    /// Drops the media VLAN's frames until a stream input is bound.
    VlanFilteredUntilBound,
    /// Drops untagged CVU SRP and media at media VLAN 0.
    DropsUntaggedMedia,
}

impl LiteFault {
    pub const ALL: &[Self] = &[
        Self::NoRefusal,
        Self::BroadcastRefusal,
        Self::NoRepeat,
        Self::StuckSequence,
        Self::KeepsRefusal,
        Self::TakesIgnorable,
        Self::ListenerToAll,
        Self::ListenerTakesAny,
        Self::ListenerNoLeave,
        Self::BurstyMedia,
        Self::UntaggedMedia,
        Self::IgnoresTaggedPtp,
        Self::IgnoresUntaggedPtp,
        Self::NoLinkCorrection,
        Self::SlowSync,
        Self::MulticastDelayResp,
        Self::NoGrandmasterLink,
        Self::UntaggedCvu,
        Self::UntaggedPtp,
        Self::StatusNotActive,
        Self::ConfigUnreported,
        Self::NoEndpointTlv,
        Self::IgnoresOldTlvType,
        Self::FallsBackEarly,
        Self::PromotesBack,
        Self::LatchSurvivesLinkUp,
        Self::EvaluatesAtStartOnly,
        Self::MsrpAfterFallback,
        Self::FallsBackUnprovoked,
        Self::BeaconSequenceRestarts,
        Self::BeaconEvery6s,
        Self::BeaconStopsWhenAnswered,
        Self::NoUnsolicitedStatus,
        Self::NoOffsetAlarm,
        Self::ConfigForgotten,
        Self::OneCopyOnly,
        Self::StaysMulticast,
        Self::FramesBeforeDeclaration,
        Self::ListenerDropsMulticast,
        Self::ListenerRelocksOnAddressChange,
        Self::MediaVlanFixed,
        Self::VlanFilteredUntilBound,
        Self::DropsUntaggedMedia,
    ];
}

impl FaultKind for LiteFault {
    fn name(&self) -> &'static str {
        match self {
            Self::NoRefusal => "cvu-no-refusal",
            Self::BroadcastRefusal => "cvu-broadcast-refusal",
            Self::NoRepeat => "cvu-no-repeat",
            Self::StuckSequence => "cvu-stuck-sequence",
            Self::KeepsRefusal => "cvu-keeps-refusal",
            Self::TakesIgnorable => "cvu-takes-ignorable",
            Self::ListenerToAll => "cvu-listener-to-all",
            Self::ListenerTakesAny => "cvu-listener-takes-any",
            Self::ListenerNoLeave => "cvu-listener-no-leave",
            Self::BurstyMedia => "lite-media-bursts",
            Self::UntaggedMedia => "lite-media-untagged",
            Self::IgnoresTaggedPtp => "lite-ptp-ignores-tagged",
            Self::IgnoresUntaggedPtp => "lite-ptp-ignores-untagged",
            Self::NoLinkCorrection => "lite-ptp-no-link-correction",
            Self::SlowSync => "lite-ptp-slow-sync",
            Self::MulticastDelayResp => "lite-ptp-multicast-delay-resp",
            Self::NoGrandmasterLink => "lite-no-grandmaster-link-tlv",
            Self::UntaggedCvu => "lite-cvu-untagged",
            Self::UntaggedPtp => "lite-ptp-untagged",
            Self::StatusNotActive => "lite-status-not-active",
            Self::ConfigUnreported => "lite-config-unreported",
            Self::NoEndpointTlv => "lite-no-endpoint-tlv",
            Self::IgnoresOldTlvType => "lite-ignores-old-tlv-type",
            Self::FallsBackEarly => "lite-falls-back-early",
            Self::PromotesBack => "lite-promotes-back",
            Self::LatchSurvivesLinkUp => "lite-latch-survives-link-up",
            Self::EvaluatesAtStartOnly => "lite-evaluates-at-start-only",
            Self::MsrpAfterFallback => "lite-msrp-after-fallback",
            Self::FallsBackUnprovoked => "lite-falls-back-unprovoked",
            Self::BeaconSequenceRestarts => "lite-beacon-sequence-restarts",
            Self::BeaconEvery6s => "lite-beacon-every-6s",
            Self::BeaconStopsWhenAnswered => "lite-beacon-stops-when-answered",
            Self::NoUnsolicitedStatus => "lite-no-unsolicited-status",
            Self::NoOffsetAlarm => "lite-no-offset-alarm",
            Self::ConfigForgotten => "lite-config-forgotten",
            Self::OneCopyOnly => "lite-one-copy-only",
            Self::StaysMulticast => "lite-stays-multicast",
            Self::FramesBeforeDeclaration => "lite-frames-before-declaration",
            Self::ListenerDropsMulticast => "lite-listener-drops-multicast",
            Self::ListenerRelocksOnAddressChange => "lite-listener-relocks-on-address-change",
            Self::MediaVlanFixed => "lite-media-vlan-fixed",
            Self::VlanFilteredUntilBound => "lite-vlan-filtered-until-bound",
            Self::DropsUntaggedMedia => "lite-drops-untagged-media",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::NoRefusal
            | Self::BroadcastRefusal
            | Self::NoRepeat
            | Self::StuckSequence
            | Self::KeepsRefusal
            | Self::TakesIgnorable
            | Self::ListenerToAll
            | Self::ListenerTakesAny
            | Self::ListenerNoLeave => "LITE-04",
            Self::IgnoresTaggedPtp
            | Self::IgnoresUntaggedPtp
            | Self::NoLinkCorrection
            | Self::SlowSync
            | Self::MulticastDelayResp => "LITE-01",
            Self::UntaggedCvu | Self::UntaggedPtp | Self::UntaggedMedia => "LITE-02",
            Self::BurstyMedia => "LITE-03",
            Self::StatusNotActive | Self::ConfigUnreported => "LITE-05",
            Self::NoGrandmasterLink => "LITE-07",
            Self::NoEndpointTlv | Self::IgnoresOldTlvType => "LITE-09",
            Self::FallsBackEarly
            | Self::PromotesBack
            | Self::LatchSurvivesLinkUp
            | Self::EvaluatesAtStartOnly
            | Self::MsrpAfterFallback => "LITE-10",
            Self::FallsBackUnprovoked => "LITE-11",
            Self::BeaconSequenceRestarts | Self::BeaconEvery6s | Self::BeaconStopsWhenAnswered => {
                "LITE-12"
            }
            Self::NoUnsolicitedStatus | Self::NoOffsetAlarm => "LITE-13",
            Self::ConfigForgotten => "LITE-14",
            Self::OneCopyOnly | Self::StaysMulticast | Self::FramesBeforeDeclaration => "LITE-15",
            Self::ListenerDropsMulticast | Self::ListenerRelocksOnAddressChange => "LITE-16",
            Self::MediaVlanFixed => "LITE-17",
            Self::VlanFilteredUntilBound | Self::DropsUntaggedMedia => "LITE-18",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::NoRefusal => "serves every listener of its stream and refuses none",
            Self::BroadcastRefusal => "refuses a listener with a Talker Failed sent to all",
            Self::NoRepeat => "sends each CVU SRP declaration once, not again JoinTime later",
            Self::StuckSequence => "sends every CVU SRP message with the same sequence_id",
            Self::KeepsRefusal => "keeps refusing a listener once it has room for it",
            Self::TakesIgnorable => {
                "takes CVU SRP sent as a response, or under another protocol_id"
            }
            Self::ListenerToAll => "its listener declares to all, not to its talker alone",
            Self::ListenerTakesAny => {
                "its listener declares Ready for a stream its link has no room for"
            }
            Self::ListenerNoLeave => "its listener keeps declaring for an unbound stream input",
            Self::BurstyMedia => "sends its stream's frames two back to back every other period",
            Self::UntaggedMedia => "sends its stream's frames untagged",
            Self::IgnoresTaggedPtp => "takes no PTP that is priority-tagged",
            Self::IgnoresUntaggedPtp => "takes no PTP that is untagged",
            Self::NoLinkCorrection => "applies no correction for the grandmaster's link speed",
            Self::SlowSync => "sends Sync every 250 ms as grandmaster",
            Self::MulticastDelayResp => "answers a unicast Delay_Req with a multicast Delay_Resp",
            Self::NoGrandmasterLink => "sends no Grandmaster Link TLV in its Announce",
            Self::UntaggedCvu => "sends its CVU SRP untagged",
            Self::UntaggedPtp => "sends its PTP untagged, though it can tag it",
            Self::StatusNotActive => "reports standard AVB in GET_LITE_STATUS in AVB Lite",
            Self::ConfigUnreported => {
                "takes SET_LITE_CONFIG, but never reports escalation allowed in GET_LITE_STATUS"
            }
            Self::NoEndpointTlv => "sends its gPTP Pdelay messages without the Endpoint TLV",
            Self::IgnoresOldTlvType => "takes no Endpoint TLV of the older type, 0x0003",
            Self::FallsBackEarly => "falls back after 5 unanswered Pdelay_Req, not 9",
            Self::PromotesBack => {
                "goes back to gPTP when a gPTP peer asks after a fallback for silence"
            }
            Self::LatchSurvivesLinkUp => "stays in AVB Lite when the link comes up again",
            Self::EvaluatesAtStartOnly => "weighs the fallback only in the 10 s after link-up",
            Self::MsrpAfterFallback => "declares its talker's stream in MSRP after the fallback",
            Self::FallsBackUnprovoked => "falls back 50 s after link-up with no condition met",
            Self::BeaconSequenceRestarts => "numbers its beacons from 0",
            Self::BeaconEvery6s => "sends its beacon every 6 s",
            Self::BeaconStopsWhenAnswered => "stops its beacon once a lone Pdelay_Resp answers one",
            Self::NoUnsolicitedStatus => "sends no unsolicited GET_LITE_STATUS response",
            Self::NoOffsetAlarm => "sends no unsolicited status when its offset crosses 50 us",
            Self::ConfigForgotten => "forgets SET_LITE_CONFIG's configuration when it restarts",
            Self::OneCopyOnly => "sends its stream to its first listener alone",
            Self::StaysMulticast => "keeps its stream multicast once it has escalated",
            Self::FramesBeforeDeclaration => {
                "moves its stream to the multicast address before it declares it"
            }
            Self::ListenerDropsMulticast => "its listener drops stream frames sent to multicast",
            Self::ListenerRelocksOnAddressChange => {
                "its listener withdraws and declares again when the talker's address changes"
            }
            Self::MediaVlanFixed => "keeps the media VLAN 2 whatever it is set to",
            Self::VlanFilteredUntilBound => "drops the media VLAN's frames until an input is bound",
            Self::DropsUntaggedMedia => "drops untagged CVU SRP and media at media VLAN 0",
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::ListenerToAll | Self::ListenerTakesAny | Self::ListenerNoLeave => lite_listener(),
            Self::ListenerDropsMulticast
            | Self::ListenerRelocksOnAddressChange
            | Self::VlanFilteredUntilBound
            | Self::DropsUntaggedMedia => lite_listener(),
            Self::ConfigForgotten => lite_restartable(),
            _ if matches!(self.requirement(), "LITE-04" | "LITE-15") => lite_talker(),
            _ => lite_endpoint(),
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::FallsBackUnprovoked => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }
}

/// The AVB Lite fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<LiteFault> {
    match fault {
        Some(Fault::Lite(fault)) => Some(fault),
        _ => None,
    }
}

/// How often its talker sends a frame of its stream to each copy: one
/// class measurement interval in eight, well within the one frame each
/// interval it declares.
const MEDIA_PERIOD: Nanos = MILLISECOND;

/// Its stream's frames: as large as it declares them.
const MEDIA_FRAME_SIZE: usize = 216;

/// The AVTP subtype of AAF, which its stream's frames carry.
const AAF_SUBTYPE: u8 = 0x02;

/// An AVB Lite endpoint, talker and listener, that can be the AVB Lite
/// PTP grandmaster and tags its PTP.
pub(crate) fn lite_endpoint() -> Pics {
    let mut pics = Pics::endpoint();
    pics.avb_lite = true;
    pics.profiles.push(ProfileClaim {
        key: "avb_lite".to_owned(),
        version: "1.0-draft".to_owned(),
    });
    pics.lite.grandmaster_capable = true;
    pics.lite.tags_ptp = true;
    pics.streams.inputs = vec![StreamPortPics::default()];
    pics
}

/// An AVB Lite talker alone.
pub(crate) fn lite_talker() -> Pics {
    let mut pics = lite_endpoint();
    pics.roles.remove(&Role::Listener);
    pics
}

/// An AVB Lite listener alone.
pub(crate) fn lite_listener() -> Pics {
    let mut pics = lite_endpoint();
    pics.roles.remove(&Role::Talker);
    pics
}

/// An AVB Lite endpoint that restarts on ATDECC REBOOT, with a stream
/// output too, so every restart test applies to it.
pub(crate) fn lite_restartable() -> Pics {
    let mut pics = lite_endpoint();
    pics.device.name = "restartable AVB Lite endpoint".to_owned();
    pics.restart = Restart::AtdeccReboot;
    pics.streams.outputs = vec![StreamPortPics::default()];
    pics
}

/// The kinds of simulated DUT AVB Lite's tests run on.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![lite_endpoint(), lite_restartable()]
}

/// Whether a frame went to one station alone, which on its link is this
/// DUT: played on a port, it has the port's address, not its own.
fn individual(destination: MacAddress) -> bool {
    destination.0[0] & 1 == 0
}

/// A time as the protocol crates take it: simulated time since its start.
fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(time: Duration) -> Nanos {
    Nanos::try_from(time.as_nanos()).unwrap_or(Nanos::MAX)
}

/// The stream its talker declares: 8 channels of 48 kHz AAF, Class A,
/// one 216-octet frame each 125 us, which takes 16.5 Mb/s on the wire.
fn stream_declaration(mac: MacAddress) -> TalkerDeclaration {
    let [a, b, c, d, e, f] = mac.0;
    TalkerDeclaration {
        stream_id: u64::from_be_bytes([a, b, c, d, e, f, 0, 0]),
        destination: ::atdecc::MacAddress([0x91, 0xe0, 0xf0, 0x00, e, f]),
        vlan_id: MEDIA_VLAN,
        max_frame_size: 216,
        max_interval_frames: 1,
        priority: MEDIA_PRIORITY,
        rank: true,
        accumulated_latency: 125_000,
        failure: None,
        event: MrpEvent::New,
    }
}

/// The DUT's AVB Lite state.
pub struct LiteEndpoint {
    /// It claims AVB Lite; without it, it does none of this.
    capable: bool,
    talker: bool,
    fault: Option<LiteFault>,
    fallback: Fallback,
    /// It runs AVB Lite: from the fallback until the link comes up again.
    active: bool,
    participant: Participant,
    /// SET_LITE_CONFIG allows its talker to escalate.
    escalation: bool,
    /// What it sent lately, for [`LiteFault::NoRepeat`]: where, the
    /// command but for its sequence_id, and when.
    recent: Vec<(MacAddress, Vec<u8>, Nanos)>,
    /// It can be the AVB Lite PTP grandmaster, and tags its PTP.
    grandmaster_capable: bool,
    tags_ptp: bool,
    /// The AVB Lite PTP profile's follower, and its own grandmaster.
    ptp: Client,
    grandmaster: LiteGrandmaster,
    /// When the AVB Lite PTP profile started, at the fallback.
    ptp_started: Option<Nanos>,
    /// When it first weighs becoming the grandmaster: an Announce timeout
    /// after the fallback.
    role_due: Option<Nanos>,
    /// The grandmaster's time as a line on the DUT's clock, the last it
    /// followed: when, the grandmaster's time then, and its rate.
    line: Option<(i128, i128, f64)>,
    /// Where each grandmaster's Announce came from.
    announcers: Vec<(ClockIdentity, MacAddress)>,
    /// The streams its listener listens to in CVU SRP, those its stream
    /// inputs are bound to.
    listening: BTreeSet<u64>,
    /// When it next looks at its stream inputs' bindings, which another
    /// module's ACMP changes.
    listen_due: Option<Nanos>,
    /// Where its talker sends its stream: a copy to each listener it
    /// admits, or its multicast address once escalated.
    copies: Vec<MacAddress>,
    /// When its stream's frames next go.
    next_media: Option<Nanos>,
    media_sequence: u8,
    /// Its port's clock identity, which its gPTP and its beacon use.
    identity: ClockIdentity,
    /// A fallback a fault made, which gptp's `lite` module did not.
    forced: Option<Reason>,
    /// Whether the link is up, and since when.
    link_up: bool,
    armed_at: Option<Nanos>,
    /// Its gPTP `Pdelay_Req` in a row with no response, for
    /// [`LiteFault::FallsBackEarly`].
    unanswered: u32,
    /// The sequenceId of its latest gPTP `Pdelay_Req`, which its beacons
    /// continue (profile 2.3).
    last_request_sequence: Option<u16>,
    beacon_next: u16,
    beacons_sent: u32,
    /// The latest beacon answered: its sequenceId, the first responder's
    /// clock, and whether another answered it too.
    beacon_answer: Option<(u16, ClockIdentity, bool)>,
    /// The controllers registered for unsolicited notifications, and
    /// their addresses.
    registered: Vec<(::atdecc::EntityId, MacAddress)>,
    unsolicited_sequence: u16,
    /// The status it last reported, its offset left out, and whether the
    /// offset was beyond the alarm threshold.
    reported: Option<[u8; 30]>,
    alarmed: bool,
    /// Its follower's latest offset from the grandmaster, in nanoseconds.
    offset: i32,
    /// The media VLAN, 0 for priority tags only (profile 7).
    media_vlan: u16,
    /// The multicast address its stream escalated to, for
    /// [`LiteFault::StaysMulticast`].
    escalated_to: Option<MacAddress>,
    /// The destination each talker its listener follows declares.
    talker_destinations: std::collections::BTreeMap<u64, ::atdecc::MacAddress>,
    /// What it has to send that came up outside a frame or a timeout, as
    /// when the operator changed the media VLAN.
    pending: Vec<Emission>,
}

/// How long after link-up a DUT with [`LiteFault::FallsBackUnprovoked`]
/// falls back.
const UNPROVOKED_AFTER: Nanos = 50 * SECOND;

/// The unanswered `Pdelay_Req` after which a DUT with
/// [`LiteFault::FallsBackEarly`] falls back.
const EARLY_UNANSWERED: u32 = 5;

/// The offset from the grandmaster that raises the alarm (profile 9), in
/// nanoseconds.
const OFFSET_ALARM: u32 = 50_000;

/// How late a DUT with [`LiteFault::FramesBeforeDeclaration`] declares a
/// multicast address.
const LATE_DECLARATION: Nanos = 500 * MILLISECOND;

/// Where a `Pdelay_Req` holds its sequenceId, and where its TLVs start.
const SEQUENCE_ID_AT: usize = 30;
const PDELAY_TLVS_AT: usize = 54;

impl LiteEndpoint {
    /// Sets how its participant admits listeners: escalation as
    /// configured, then the link and fan-out it weighs them against.
    fn admit(&mut self, at: Duration) {
        let participant = &mut self.participant;
        participant.set_escalation(at, self.escalation);
        let (link_speed, fanout) = match self.fault {
            // It refuses no one only where a good DUT would refuse.
            Some(LiteFault::NoRefusal) if !self.escalation => (0, u8::MAX),
            // A link of 100 Gb/s, as its admission sees it.
            Some(LiteFault::ListenerTakesAny) => (100_000, FANOUT),
            _ => (LINK_SPEED, FANOUT),
        };
        participant.set_link_speed(at, link_speed);
        participant.set_fanout(at, usize::from(fanout));
    }

    pub(crate) fn new(pics: &Pics, mac: MacAddress, fault: Option<LiteFault>) -> Self {
        let [a, b, c, d, e, f] = mac.0;
        let identity = ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f]));
        let mut grandmaster = LiteGrandmaster::new(
            identity,
            if pics.lite.grandmaster_capable {
                PRIORITY1_CAPABLE
            } else {
                PRIORITY1_INCAPABLE
            },
            (fault != Some(LiteFault::NoGrandmasterLink)).then_some(LINK_SPEED),
        );
        if fault == Some(LiteFault::SlowSync) {
            grandmaster.set_sync_interval(250 * MILLISECOND);
        }
        Self {
            capable: pics.avb_lite,
            talker: pics.has_role(Role::Talker),
            fault,
            fallback: Fallback::new(identity, false, Duration::ZERO),
            active: false,
            participant: Participant::new(::atdecc::MacAddress(mac.0), Duration::ZERO),
            escalation: false,
            recent: Vec::new(),
            grandmaster_capable: pics.lite.grandmaster_capable,
            tags_ptp: pics.lite.tags_ptp,
            ptp: Client::new(Config::avb_lite(PortIdentity {
                clock: identity,
                port: 1,
            })),
            grandmaster,
            ptp_started: None,
            role_due: None,
            line: None,
            announcers: Vec::new(),
            listening: BTreeSet::new(),
            listen_due: None,
            copies: Vec::new(),
            next_media: None,
            media_sequence: 0,
            identity,
            forced: None,
            link_up: true,
            armed_at: None,
            unanswered: 0,
            last_request_sequence: None,
            beacon_next: 0,
            beacons_sent: 0,
            beacon_answer: None,
            registered: Vec::new(),
            unsolicited_sequence: 0,
            reported: None,
            alarmed: false,
            offset: 0,
            media_vlan: MEDIA_VLAN,
            escalated_to: None,
            talker_destinations: std::collections::BTreeMap::new(),
            pending: Vec::new(),
        }
    }
}

/// The types of Endpoint Declaration TLV a Pdelay message carries: the
/// current `0x8000`, and the older `0x0003`.
fn endpoint_tlv_types(message: &[u8]) -> (bool, bool) {
    let mut found = (false, false);
    let mut at = PDELAY_TLVS_AT;
    while let Some(head) = message.get(at..at + 4) {
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let Some(body) = message.get(at + 4..at + 4 + size) else {
            break;
        };
        if body.len() >= 7 && body[..7] == ::gptp::lite::ENDPOINT_TLV[4..11] {
            match kind {
                0x8000 => found.0 = true,
                0x0003 => found.1 = true,
                _ => {}
            }
        }
        at += 4 + size;
    }
    found
}

/// Whether a CVU SRP command declares a talker's multicast address.
fn declares_multicast(pdu: &[u8]) -> bool {
    VendorUniquePdu::decode(pdu).is_ok_and(|pdu| {
        pdu.payload.split_first().is_some_and(|(_, msrp)| {
            msrp_declarations(msrp).iter().any(|declaration| {
                declaration.declares()
                    && declaration
                        .talker
                        .is_some_and(|talker| talker.destination.0 != [0; 6])
            })
        })
    })
}

/// A CVU SRP command's message_kind and whether it withdraws a Talker
/// Failed.
fn cvu_kind(pdu: &[u8]) -> Option<(u8, bool)> {
    let pdu = VendorUniquePdu::decode(pdu).ok()?;
    let (&kind, msrp) = pdu.payload.split_first()?;
    let withdraws = msrp_declarations(msrp)
        .iter()
        .any(|declaration| declaration.failed() && declaration.withdraws());
    Some((kind, withdraws))
}

/// Makes a vendor unique PDU into a CVU SRP command, whatever its
/// message_type and protocol_id, for [`LiteFault::TakesIgnorable`].
fn take_as_command(pdu: &mut [u8]) {
    if let Some(octet) = pdu.get_mut(1) {
        *octet = (*octet & 0xf0) | AecpMessageType::VENDOR_UNIQUE_COMMAND.0;
    }
    if let Some(protocol) = pdu.get_mut(SEQUENCE_AT + 2..SEQUENCE_AT + 8) {
        protocol.copy_from_slice(&CVU_PROTOCOL_ID);
    }
}

impl FaultyDut {
    /// The entity ID it declares CVU SRP in, as avb-lite takes it.
    fn lite_sender(&self) -> atdecc_lite::EntityId {
        atdecc_lite::EntityId(self.entity_id().0)
    }

    /// Falls back to AVB Lite once gptp's `lite` module has decided to:
    /// it leaves gPTP's Pdelay exchange, and declares its talker's stream
    /// in CVU SRP.
    fn check_lite_fallback(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self.lite.active || self.lite_reason().is_none() {
            return;
        }
        let at = duration(now);
        self.lite.active = true;
        self.gptp.link.set_enabled(at, false);
        self.lite.beacon_next = match self.lite.fault {
            Some(LiteFault::BeaconSequenceRestarts) => 0,
            _ => self
                .lite
                .last_request_sequence
                .map_or(0, |sequence| sequence.wrapping_add(1)),
        };
        self.lite.beacons_sent = 0;
        self.lite.beacon_answer = None;
        self.start_lite_participant(at);
        self.send_lite_cvu(now, out);
        self.lite.ptp.set_link(at, true);
        self.lite.ptp_started = Some(now);
        self.lite.role_due = Some(now + ANNOUNCE_TIMEOUT);
        self.lite.listen_due = Some(now);
        // Its MSRP reservations go (profile 2.2).
        self.update_srp(now);
        self.transmit_mrp(out);
        if self.lite.fault == Some(LiteFault::MsrpAfterFallback) && self.lite.talker {
            self.declare_msrp_talker(now, &stream_declaration(self.mac), out);
        }
    }

    /// A new CVU SRP participant, as on falling back: in its media VLAN,
    /// declaring its talker's stream.
    fn start_lite_participant(&mut self, at: Duration) {
        let mut participant = Participant::new(::atdecc::MacAddress(self.mac.0), at);
        participant.set_media_vlan(at, self.lite.media_vlan);
        self.lite.participant = participant;
        self.lite.admit(at);
        if self.lite.talker {
            let sender = self.lite_sender();
            self.lite
                .participant
                .declare_talker(at, sender, stream_declaration(self.mac));
        }
    }

    /// Whether it runs AVB Lite now, and so reserves nothing in MSRP.
    pub(crate) fn lite_active(&self) -> bool {
        self.lite.active
    }

    /// Why it runs AVB Lite: gptp's `lite` module's reason, or a fault's.
    fn lite_reason(&self) -> Option<Reason> {
        self.lite.fallback.reason().or(self.lite.forced)
    }

    /// Sends one period's frames of its stream: one to each copy, the
    /// copies spaced evenly across the period (profile 6, item 8), in the
    /// media VLAN at AVB Lite's priority.
    fn send_lite_media(&mut self, out: &mut Vec<Emission>) {
        let stream_id = stream_declaration(self.mac).stream_id;
        let spacing = MEDIA_PERIOD / Nanos::try_from(self.lite.copies.len().max(1)).unwrap_or(1);
        let frames = match self.lite.fault {
            Some(LiteFault::BurstyMedia) => {
                2 * usize::from(self.lite.media_sequence.is_multiple_of(2))
            }
            _ => 1,
        };
        let tag = (self.lite.fault != Some(LiteFault::UntaggedMedia))
            .then(|| VlanTag::new(MEDIA_PRIORITY, self.lite.participant.media_vlan()));
        let copies = match self.lite.fault {
            Some(LiteFault::OneCopyOnly) => 1,
            _ => usize::MAX,
        };
        for (index, copy) in self.lite.copies.iter().take(copies).enumerate() {
            for repeat in 0..frames {
                let mut pdu = vec![0; MEDIA_FRAME_SIZE];
                pdu[0] = AAF_SUBTYPE;
                // sv set, version 0, tv set.
                pdu[1] = 0x81;
                pdu[2] = self.lite.media_sequence.wrapping_add(repeat as u8);
                pdu[4..12].copy_from_slice(&stream_id.to_be_bytes());
                let offset = Nanos::try_from(index).unwrap_or(0) * spacing
                    + Nanos::try_from(repeat).unwrap_or(0) * 2 * MICROSECOND;
                out.push(Emission {
                    port: 0,
                    frame: tagged_frame(*copy, self.mac, tag, AVTP_ETHERTYPE, &pdu),
                    delay: CVU_DELAY + offset,
                    token: None,
                });
            }
        }
        self.lite.media_sequence = self.lite.media_sequence.wrapping_add(1);
    }

    /// Listens in CVU SRP to the streams its stream inputs are bound to,
    /// once the talker's answer to its probe gave their IDs, and stops
    /// listening to the others (profile 6).
    fn sync_lite_listeners(&mut self, now: Nanos) {
        let at = duration(now);
        let bound: BTreeSet<u64> = self
            .srp
            .inputs
            .iter()
            .filter_map(|input| input.binding)
            .map(|binding| binding.stream_id)
            .filter(|stream_id| *stream_id != 0)
            .collect();
        if self.lite.fault != Some(LiteFault::ListenerNoLeave) {
            let unbound: Vec<u64> = self.lite.listening.difference(&bound).copied().collect();
            for stream_id in unbound {
                self.lite.participant.listen(at, stream_id, None);
                self.lite.listening.remove(&stream_id);
            }
        }
        let sender = self.lite_sender();
        for stream_id in bound {
            if self.lite.listening.insert(stream_id) {
                self.lite.participant.listen(at, stream_id, Some(sender));
            }
        }
    }

    /// Sends what CVU SRP's participant has to send, tagged in the media
    /// VLAN at AVB Lite's priority, faults included.
    fn send_lite_cvu(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let at = duration(now);
        let sender = self.lite_sender();
        // What the participant sent itself it takes at once, when its
        // timeout is zero: left for later, a zero timeout would stay due,
        // and a port that runs a timer once per due time would stall. A
        // talker that came, changed or went is listened to again; where
        // its talker sends its stream is another module's.
        for _ in 0..8 {
            for _ in 0..8 {
                if self.lite.participant.poll_timeout() != Duration::ZERO {
                    break;
                }
                self.lite.participant.handle_timeout(at);
            }
            let mut talkers = Vec::new();
            while let Some(event) = self.lite.participant.poll_event() {
                match event {
                    avb_lite::Event::Talker(stream_id) => {
                        let moved = self.talker_moved(stream_id);
                        if self.lite.listening.contains(&stream_id) {
                            talkers.push((stream_id, moved));
                        }
                    }
                    avb_lite::Event::Copies {
                        stream_id, copies, ..
                    } if stream_id == stream_declaration(self.mac).stream_id => {
                        self.lite.copies = copies.iter().map(|copy| MacAddress(copy.0)).collect();
                        self.keep_multicast();
                        if !self.lite.copies.is_empty() && self.lite.next_media.is_none() {
                            self.lite.next_media = Some(now + MEDIA_PERIOD);
                        }
                    }
                    _ => {}
                }
            }
            if talkers.is_empty() {
                break;
            }
            for (stream_id, moved) in talkers {
                if moved {
                    self.lite.participant.listen(at, stream_id, None);
                }
                self.lite.participant.listen(at, stream_id, Some(sender));
            }
        }
        self.lite
            .recent
            .retain(|(_, _, sent)| now - sent < 400 * MILLISECOND);
        while let Some((destination, mut pdu)) = self.lite.participant.poll_transmit() {
            let mut destination = MacAddress(destination.0);
            let (kind, withdraws_refusal) = cvu_kind(&pdu).unwrap_or((0, false));
            match self.lite.fault {
                Some(LiteFault::BroadcastRefusal) if kind == TALKER_FAILED => {
                    destination = BROADCAST;
                }
                Some(LiteFault::ListenerToAll) if kind == LISTENER => {
                    destination = BROADCAST;
                }
                Some(LiteFault::StuckSequence) => {
                    if let Some(sequence) = pdu.get_mut(SEQUENCE_AT..SEQUENCE_AT + 2) {
                        sequence.copy_from_slice(&[0, 1]);
                    }
                }
                Some(LiteFault::KeepsRefusal) if withdraws_refusal && destination != BROADCAST => {
                    continue;
                }
                Some(LiteFault::NoRepeat) => {
                    let mut unsequenced = pdu.clone();
                    if let Some(sequence) = unsequenced.get_mut(SEQUENCE_AT..SEQUENCE_AT + 2) {
                        sequence.copy_from_slice(&[0, 0]);
                    }
                    let repeated = self
                        .lite
                        .recent
                        .iter()
                        .any(|(to, command, _)| *to == destination && *command == unsequenced);
                    if repeated {
                        continue;
                    }
                    self.lite.recent.push((destination, unsequenced, now));
                }
                _ => {}
            }
            let tag = (self.lite.fault != Some(LiteFault::UntaggedCvu))
                .then(|| VlanTag::new(MEDIA_PRIORITY, self.lite.participant.media_vlan()));
            let late = self.lite.fault == Some(LiteFault::FramesBeforeDeclaration)
                && declares_multicast(&pdu);
            out.push(Emission {
                port: 0,
                frame: tagged_frame(destination, self.mac, tag, AVTP_ETHERTYPE, &pdu),
                delay: CVU_DELAY + if late { LATE_DECLARATION } else { 0 },
                token: None,
            });
        }
    }

    /// Takes a frame, tagged or not, before the other modules do: gPTP's
    /// peer delay messages for the fallback, and CVU SRP.
    pub(crate) fn handle_lite_frame(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        if !self.lite.capable {
            return;
        }
        let Some(inner) = untag(frame) else {
            return;
        };
        if inner.tag.is_none() && inner.ethertype == AVTP_ETHERTYPE {
            self.note_lite_registration(frame);
        }
        self.take_lite_frame(now, frame, &inner, out);
        self.report_lite_status(out, None);
    }

    fn take_lite_frame(
        &mut self,
        now: Nanos,
        frame: &Frame,
        inner: &Inner,
        out: &mut Vec<Emission>,
    ) {
        match inner.ethertype {
            ::gptp::ETHERTYPE_GPTP if frame.destination == PDELAY_DESTINATION => {
                let at = duration(now);
                let (current, old) = endpoint_tlv_types(inner.payload);
                let ignored = match self.lite.fault {
                    Some(LiteFault::IgnoresOldTlvType) => old && !current,
                    Some(LiteFault::EvaluatesAtStartOnly) => self.lite.fallback.settled(at),
                    _ => false,
                };
                if !ignored {
                    self.lite.fallback.handle_message(at, inner.payload);
                }
                self.note_lite_pdelay(now, inner.payload, current || old);
                self.check_lite_fallback(now, out);
            }
            ::gptp::ETHERTYPE_GPTP
                if self.lite.active
                    && (frame.destination == PTP_DESTINATION || individual(frame.destination)) =>
            {
                self.handle_lite_ptp(now, frame, *inner, out);
            }
            AVTP_ETHERTYPE if self.lite.active => {
                // ACMP may bind or unbind a stream input: its listener
                // looks once the module that takes ACMP has.
                if acmp_of(frame).is_some() {
                    self.lite.listen_due = Some(now);
                    return;
                }
                if self.lite_filters(inner) {
                    return;
                }
                let group = frame.destination.0[0] & 1 != 0;
                let mut pdu = inner.payload.to_vec();
                if self.lite.fault == Some(LiteFault::TakesIgnorable) {
                    take_as_command(&mut pdu);
                }
                self.lite.participant.handle_pdu(
                    duration(now),
                    ::atdecc::MacAddress(frame.source.0),
                    group,
                    &pdu,
                );
                self.send_lite_cvu(now, out);
            }
            _ => {}
        }
    }

    pub(crate) fn lite_poll_timeout(&self) -> Option<Nanos> {
        if !self.lite.capable {
            return None;
        }
        let mut due = self.lite.fallback.poll_timeout().map(nanos);
        if self.lite.fault == Some(LiteFault::FallsBackUnprovoked)
            && !self.lite.active
            && self.lite.link_up
        {
            due = earliest(
                due,
                self.lite
                    .armed_at
                    .map(|armed_at| armed_at + UNPROVOKED_AFTER),
            );
        }
        if self.lite.active {
            due = earliest(due, Some(nanos(self.lite.participant.poll_timeout())));
            due = earliest(due, self.lite.ptp.poll_timeout().map(nanos));
            due = earliest(due, self.lite.grandmaster.poll_timeout());
            due = earliest(due, self.lite.role_due);
            due = earliest(due, self.lite.listen_due);
            due = earliest(due, self.lite.next_media);
        }
        due
    }

    pub(crate) fn handle_lite_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if !self.lite.capable {
            return;
        }
        let at = duration(now);
        self.lite.fallback.handle_timeout(at);
        while let Some(mut beacon) = self.lite.fallback.poll_transmit() {
            self.lite.beacons_sent = self.lite.beacons_sent.wrapping_add(1);
            let skipped = match self.lite.fault {
                Some(LiteFault::BeaconEvery6s) => self.lite.beacons_sent.is_multiple_of(2),
                Some(LiteFault::BeaconStopsWhenAnswered) => self
                    .lite
                    .beacon_answer
                    .is_some_and(|(_, _, several)| !several),
                _ => false,
            };
            if skipped {
                continue;
            }
            // Its sequenceId goes on from its gPTP Pdelay_Req (2.3).
            if let Some(sequence) = beacon.get_mut(SEQUENCE_ID_AT..SEQUENCE_ID_AT + 2) {
                sequence.copy_from_slice(&self.lite.beacon_next.to_be_bytes());
            }
            self.lite.beacon_next = self.lite.beacon_next.wrapping_add(1);
            self.emit(
                PDELAY_DESTINATION,
                ::gptp::ETHERTYPE_GPTP,
                beacon,
                BEACON_DELAY,
                None,
                out,
            );
        }
        let unprovoked = self.lite.fault == Some(LiteFault::FallsBackUnprovoked)
            && !self.lite.active
            && self.lite.link_up
            && self
                .lite
                .armed_at
                .is_some_and(|armed_at| now >= armed_at + UNPROVOKED_AFTER);
        if unprovoked {
            self.lite.forced = Some(Reason::PdelayUnanswered);
        }
        self.check_lite_fallback(now, out);
        if self.lite.active {
            self.lite.participant.handle_timeout(at);
            self.send_lite_cvu(now, out);
            self.lite.ptp.handle_timeout(at);
            self.lite.grandmaster.handle_timeout(now);
            if self.lite.role_due.is_some_and(|due| due <= now) {
                self.lite.role_due = None;
            }
            if self.lite.listen_due.is_some_and(|due| due <= now) {
                self.lite.listen_due = None;
                self.sync_lite_listeners(now);
                self.send_lite_cvu(now, out);
            }
            if let Some(due) = self.lite.next_media
                && due <= now
            {
                self.send_lite_media(out);
                self.lite.next_media = (!self.lite.copies.is_empty())
                    .then_some((due + MEDIA_PERIOD).max(now + MICROSECOND));
            }
            self.after_lite_ptp(now, out);
        }
        self.report_lite_status(out, None);
    }

    /// The gPTP module's `Pdelay_Req`, each with its own token, tell the
    /// fallback that a request went (profile 2.2, condition 2).
    pub(crate) fn handle_lite_transmitted(
        &mut self,
        now: Nanos,
        token: u64,
        out: &mut Vec<Emission>,
    ) {
        if !self.lite.capable {
            return;
        }
        if token >> 48 == TOKEN_TAG >> 48 {
            self.handle_ptp_transmitted(now, token, out);
            return;
        }
        if token >= 1 << 24 {
            return;
        }
        if token >> 16 == MessageType::PdelayReq as u64 {
            let sequence = (token & 0xffff) as u16;
            let at = duration(now);
            self.lite.last_request_sequence = Some(sequence);
            self.lite.unanswered = self.lite.unanswered.saturating_add(1);
            let at_start_only = self.lite.fault == Some(LiteFault::EvaluatesAtStartOnly);
            if !(at_start_only && self.lite.fallback.settled(at)) {
                self.lite.fallback.handle_request(at, sequence);
            }
            if self.lite.fault == Some(LiteFault::FallsBackEarly)
                && self.lite.unanswered >= EARLY_UNANSWERED
            {
                self.lite.forced = Some(Reason::PdelayUnanswered);
            }
            self.check_lite_fallback(now, out);
        }
    }

    /// As the link comes up the fallback is weighed again from the start,
    /// in gPTP, and what CVU SRP heard is gone.
    pub(crate) fn set_lite_link(&mut self, now: Nanos, up: bool) {
        if !self.lite.capable {
            return;
        }
        let at = duration(now);
        if self.lite.fault == Some(LiteFault::LatchSurvivesLinkUp) && self.lite.active {
            // It keeps AVB Lite, and keeps gPTP off with it.
            self.gptp.link.set_enabled(at, false);
            if up && !self.lite.link_up {
                // It declares its stream again on the new link, at its next timeout.
                self.start_lite_participant(at);
            }
            self.lite.link_up = up;
            return;
        }
        let comes_up = up && !self.lite.link_up;
        self.lite.link_up = up;
        self.lite.fallback.set_link(at, up);
        if comes_up {
            self.lite.armed_at = Some(now);
            self.lite.forced = None;
            self.lite.unanswered = 0;
        }
        if up {
            let was_active = self.lite.active;
            self.lite.active = false;
            if was_active {
                // Back to standard AVB, and its MSRP declarations.
                self.update_srp(now);
            }
            self.lite.participant = Participant::new(::atdecc::MacAddress(self.mac.0), at);
            self.lite
                .participant
                .set_media_vlan(at, self.lite.media_vlan);
            self.lite.recent.clear();
            self.lite.listening.clear();
            self.lite.copies.clear();
            self.lite.next_media = None;
            self.lite.escalated_to = None;
            self.lite.talker_destinations.clear();
        }
        self.lite.ptp.set_link(at, false);
        self.lite.grandmaster.stop();
        self.lite.ptp_started = None;
        self.lite.role_due = None;
        self.lite.line = None;
        self.lite.announcers.clear();
    }

    /// What GET_LITE_STATUS reports of its one AVB_INTERFACE.
    fn lite_status(&self) -> LiteStatus {
        let lite = &self.lite;
        let active = lite.active && lite.fault != Some(LiteFault::StatusNotActive);
        let mut flags = LiteFlags::CAPABLE;
        if active {
            flags |= LiteFlags::ACTIVE;
        }
        let following =
            lite.active && !lite.grandmaster.running() && lite.ptp.time_line().is_some();
        if following {
            flags |= LiteFlags::OFFSET_VALID;
        }
        let grandmaster = match lite.ptp.grandmaster() {
            Some(heard) if lite.active && !lite.grandmaster.running() => heard.clock,
            _ if lite.active => lite.grandmaster.identity().clock,
            _ => self.gptp.own.clock,
        };
        if lite.talker {
            flags |= LiteFlags::EGRESS_VALID;
        }
        if lite.escalation && lite.fault != Some(LiteFault::ConfigUnreported) {
            flags |= LiteFlags::ESCALATION_ALLOWED;
        }
        let fallback_reason = match self.lite_reason() {
            _ if !active => FallbackReason::NONE,
            Some(Reason::EndpointTlv) => FallbackReason::ENDPOINT_TLV,
            Some(Reason::PdelayUnanswered) => FallbackReason::PDELAY_UNANSWERED,
            Some(Reason::MultipleResponders) => FallbackReason::MULTIPLE_RESPONDERS,
            Some(Reason::Configured) => FallbackReason::CONFIGURED,
            None => FallbackReason::NONE,
        };
        let committed = if lite.active {
            u32::try_from(lite.participant.committed() / 1000).unwrap_or(u32::MAX)
        } else {
            0
        };
        LiteStatus {
            interface: 0,
            flags,
            fallback_reason,
            ptp_profile: if active {
                PtpProfile::AVB_LITE_PTP
            } else {
                PtpProfile::GPTP
            },
            ptp_domain: 0,
            media_vlan_id: lite.media_vlan,
            unicast_fanout_limit: if lite.talker { FANOUT } else { 0 },
            link_speed: LINK_SPEED,
            committed_egress: committed,
            grandmaster: ::atdecc::ClockIdentity(grandmaster.0),
            offset_from_grandmaster: if following { lite.offset } else { 0 },
        }
    }

    /// Whether an AECP PDU is a command of the AVB Lite status query.
    pub(crate) fn is_lite_status(frame: &Frame) -> bool {
        VendorUniquePdu::decode(&frame.payload).is_ok_and(|pdu| {
            pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_COMMAND
                && pdu.protocol_id == STATUS_PROTOCOL_ID
        })
    }

    /// SET_LITE_CONFIG's answer: the configuration it has after the
    /// command, or BAD_ARGUMENTS for a reserved bit set.
    fn configure_lite(&mut self, now: Nanos, data: &[u8], out: &mut Vec<Emission>) -> AemStatus {
        let Some(&[config_flags, first, second, third]) = data.get(2..6) else {
            return AemStatus::BAD_ARGUMENTS;
        };
        if config_flags & !LiteConfigFlags::ESCALATION_ALLOWED.0 != 0
            || [first, second, third] != [0; 3]
        {
            return AemStatus::BAD_ARGUMENTS;
        }
        self.lite.escalation = config_flags & LiteConfigFlags::ESCALATION_ALLOWED.0 != 0;
        if self.lite.active {
            self.lite.admit(duration(now));
            self.send_lite_cvu(now, out);
        }
        AemStatus::SUCCESS
    }

    /// Answers GET_LITE_STATUS and SET_LITE_CONFIG (profile 2.4); a DUT
    /// without AVB Lite answers NOT_IMPLEMENTED.
    pub(crate) fn handle_lite_status(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let Ok(message) = LiteMessage::from_pdu(&pdu) else {
            return;
        };
        let interface = message
            .data
            .get(..2)
            .map(|octets| u16::from_be_bytes([octets[0], octets[1]]));
        let command_type = message.command_type;
        let mut data = message.data.to_vec();
        let status = if !self.lite.capable {
            AemStatus::NOT_IMPLEMENTED
        } else if interface != Some(0) {
            AemStatus::NO_SUCH_DESCRIPTOR
        } else if command_type == LiteCommandType::GET_LITE_STATUS {
            data = self.lite_status().to_bytes().to_vec();
            AemStatus::SUCCESS
        } else if command_type == LiteCommandType::SET_LITE_CONFIG {
            let status = self.configure_lite(now, &data, out);
            if status == AemStatus::SUCCESS {
                let flags = if self.lite.escalation {
                    LiteConfigFlags::ESCALATION_ALLOWED.0
                } else {
                    0
                };
                data = vec![0, 0, flags, 0, 0, 0];
            }
            status
        } else {
            AemStatus::NOT_IMPLEMENTED
        };
        let mut payload = (command_type.0 & 0x7fff).to_be_bytes().to_vec();
        payload.extend_from_slice(&data);
        let response = VendorUniquePdu {
            header: AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: status.0,
                ..pdu.header
            },
            protocol_id: STATUS_PROTOCOL_ID,
            payload: &payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 6 + payload.len()];
        if let Ok(length) = response.encode(&mut bytes) {
            bytes.truncate(length);
            self.emit(
                frame.source,
                AVTP_ETHERTYPE,
                bytes,
                STATUS_TURNAROUND,
                None,
                out,
            );
        }
        // The controller that changed it has its answer, not a notice.
        self.report_lite_status(out, Some(pdu.header.controller_entity_id));
    }

    /// The grandmaster's time when its own clock reads `local`: the
    /// time it followed last, or its own clock if it followed none.
    fn lite_time(&self, local: Nanos) -> Nanos {
        self.lite.line.map_or(local, |(at, time, rate)| {
            let elapsed = local - at;
            time + elapsed + (elapsed as f64 * (rate - 1.0)) as Nanos
        })
    }

    /// Takes a PTP message of the AVB Lite profile, tagged or not.
    fn handle_lite_ptp(
        &mut self,
        now: Nanos,
        frame: &Frame,
        inner: Inner,
        out: &mut Vec<Emission>,
    ) {
        match (self.lite.fault, inner.tag) {
            (Some(LiteFault::IgnoresTaggedPtp), Some(_))
            | (Some(LiteFault::IgnoresUntaggedPtp), None) => return,
            _ => {}
        }
        let Ok(message) = Message::decode(inner.payload) else {
            return;
        };
        if message.header.major_sdo_id != 0 {
            return;
        }
        let local = self.local(now);
        match message.body {
            Body::DelayReq { .. } => {
                if self.lite.grandmaster.running() {
                    let unicast = individual(frame.destination)
                        && self.lite.fault != Some(LiteFault::MulticastDelayResp);
                    let received = self.lite_time(local);
                    self.lite.grandmaster.handle_delay_req(
                        frame.source,
                        unicast,
                        inner.payload,
                        received,
                    );
                    self.send_lite_ptp(out);
                }
                return;
            }
            Body::Announce(announce) => {
                self.lite
                    .announcers
                    .retain(|(clock, _)| *clock != announce.grandmaster);
                self.lite
                    .announcers
                    .push((announce.grandmaster, frame.source));
            }
            _ => {}
        }
        self.lite
            .ptp
            .handle_frame(duration(now), inner.payload, local);
        self.after_lite_ptp(now, out);
    }

    /// After the follower has taken something in: the link-speed
    /// correction, the time line, the grandmaster's role, and what is to
    /// be sent.
    fn after_lite_ptp(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let asymmetry = match self.lite.ptp.grandmaster_link_speed() {
            Some(speed) if self.lite.fault != Some(LiteFault::NoLinkCorrection) => {
                link_asymmetry(speed, LINK_SPEED)
            }
            _ => 0,
        };
        self.lite.ptp.set_asymmetry(asymmetry);
        if let Some(line) = self.lite.ptp.time_line() {
            // The offset: the new Sync's time against the last line's.
            if self.lite.line.is_some_and(|(at, ..)| at != line.0) {
                let offset = line.1 - self.lite_time(line.0);
                self.lite.offset =
                    i32::try_from(offset).unwrap_or(if offset < 0 { i32::MIN } else { i32::MAX });
            }
            self.lite.line = Some(line);
        }
        let own = self.lite.grandmaster.system();
        let better = self.lite.ptp.grandmaster().is_some_and(|heard| heard < own);
        let waited = self
            .lite
            .ptp_started
            .is_some_and(|started| now - started >= ANNOUNCE_TIMEOUT);
        let lead = self.lite.grandmaster_capable && !better && waited;
        if lead && !self.lite.grandmaster.running() {
            self.lite.grandmaster.start(now);
            self.lite.grandmaster.handle_timeout(now);
        } else if !lead && self.lite.grandmaster.running() {
            self.lite.grandmaster.stop();
        }
        let followed = self.lite.ptp.grandmaster().and_then(|heard| {
            self.lite
                .announcers
                .iter()
                .find(|(clock, _)| *clock == heard.clock)
                .map(|(_, mac)| *mac)
        });
        let tag = self.lite_ptp_tag();
        while let Some(transmit) = self.lite.ptp.poll_transmit() {
            let token = transmit
                .stamp
                .map(|(message_type, sequence)| ptp_token(message_type, sequence));
            out.push(Emission {
                port: 0,
                frame: tagged_frame(
                    followed.unwrap_or(PTP_DESTINATION),
                    self.mac,
                    tag,
                    ::gptp::ETHERTYPE_GPTP,
                    &transmit.frame,
                ),
                delay: PTP_DELAY,
                token,
            });
        }
        self.send_lite_ptp(out);
    }

    /// The tag its PTP carries: priority 7 in VLAN 0 where its platform
    /// can tag it.
    fn lite_ptp_tag(&self) -> Option<VlanTag> {
        (self.lite.tags_ptp && self.lite.fault != Some(LiteFault::UntaggedPtp)).then(ptp_tag)
    }

    /// Sends what its grandmaster has to send.
    fn send_lite_ptp(&mut self, out: &mut Vec<Emission>) {
        let tag = self.lite_ptp_tag();
        while let Some(transmit) = self.lite.grandmaster.poll_transmit() {
            let token = transmit
                .stamp
                .map(|(message_type, sequence)| ptp_token(message_type, sequence));
            out.push(Emission {
                port: 0,
                frame: tagged_frame(
                    transmit.destination,
                    self.mac,
                    tag,
                    ::gptp::ETHERTYPE_GPTP,
                    &transmit.payload,
                ),
                delay: PTP_DELAY,
                token,
            });
        }
    }

    /// A PTP message it wanted the transmit time of has left: a Sync of
    /// its grandmaster's, or a `Delay_Req` of its follower's.
    fn handle_ptp_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        let sequence = (token & 0xffff) as u16;
        let message_type = (token >> 16) & 0xff;
        let local = self.local(now);
        if message_type == MessageType::Sync as u64 {
            let time = self.lite_time(local);
            self.lite.grandmaster.handle_sync_sent(sequence, time);
            self.send_lite_ptp(out);
        } else if message_type == MessageType::DelayReq as u64 {
            self.lite
                .ptp
                .handle_transmit_time(MessageType::DelayReq, sequence, local);
        }
    }
}

impl FaultyDut {
    /// The operator was asked at `now` to do `task` on the AVB Lite side,
    /// such as setting the media VLAN: whether it plays that part.
    pub(crate) fn ask_lite_operator(
        &mut self,
        now: Nanos,
        task: tslan_cert_engine::OperatorTask,
    ) -> bool {
        let tslan_cert_engine::OperatorTask::SetMediaVlan { vlan } = task else {
            return false;
        };
        if !self.lite.capable {
            return false;
        }
        if self.lite.fault != Some(LiteFault::MediaVlanFixed) {
            self.lite.media_vlan = vlan & 0x0fff;
            if self.lite.active {
                let at = duration(now);
                self.lite.participant.set_media_vlan(at, vlan);
                let mut out = Vec::new();
                self.send_lite_cvu(now, &mut out);
                self.lite.pending.extend(out);
            }
        }
        true
    }

    /// Takes REGISTER_UNSOLICITED_NOTIFICATION and its DEREGISTER, which
    /// its unsolicited GET_LITE_STATUS goes by.
    fn note_lite_registration(&mut self, frame: &Frame) {
        let Ok(pdu) = ::atdecc::AemPdu::decode(&frame.payload) else {
            return;
        };
        if pdu.header.message_type != AecpMessageType::AEM_COMMAND
            || pdu.header.target_entity_id != self.entity_id()
        {
            return;
        }
        let controller = pdu.header.controller_entity_id;
        match pdu.command_type {
            ::atdecc::AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                self.lite
                    .registered
                    .retain(|(known, _)| *known != controller);
                self.lite.registered.push((controller, frame.source));
            }
            ::atdecc::AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                self.lite
                    .registered
                    .retain(|(known, _)| *known != controller);
            }
            _ => {}
        }
    }

    /// Whether it answers an AEM command for AVB Lite: the registration
    /// for unsolicited notifications.
    pub(crate) fn answers_lite_aem(&self, command_type: ::atdecc::AemCommandType) -> bool {
        self.lite.capable
            && matches!(
                command_type,
                ::atdecc::AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION
                    | ::atdecc::AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION
            )
    }

    /// Sends GET_LITE_STATUS unsolicited to each registered controller but
    /// `except` when a field other than the offset changed, or the offset
    /// crossed the alarm threshold (profile 2.4).
    fn report_lite_status(&mut self, out: &mut Vec<Emission>, except: Option<::atdecc::EntityId>) {
        out.append(&mut self.lite.pending);
        let status = self.lite_status();
        let plain = LiteStatus {
            offset_from_grandmaster: 0,
            ..status
        };
        let bytes = plain.to_bytes();
        let alarm = status.offset_from_grandmaster.unsigned_abs() > OFFSET_ALARM;
        let first = self.lite.reported.is_none();
        let changed = self.lite.reported.is_some_and(|before| before != bytes);
        let crossed =
            alarm != self.lite.alarmed && self.lite.fault != Some(LiteFault::NoOffsetAlarm);
        self.lite.reported = Some(bytes);
        self.lite.alarmed = alarm;
        if first || !(changed || crossed) || self.lite.fault == Some(LiteFault::NoUnsolicitedStatus)
        {
            return;
        }
        let mut payload = (0x8000 | LiteCommandType::GET_LITE_STATUS.0)
            .to_be_bytes()
            .to_vec();
        payload.extend_from_slice(&status.to_bytes());
        for (controller, mac) in self.lite.registered.clone() {
            if Some(controller) == except {
                continue;
            }
            self.lite.unsolicited_sequence = self.lite.unsolicited_sequence.wrapping_add(1);
            let response = VendorUniquePdu {
                header: AecpHeader {
                    message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                    status: AemStatus::SUCCESS.0,
                    target_entity_id: self.entity_id(),
                    controller_entity_id: controller,
                    sequence_id: self.lite.unsolicited_sequence,
                },
                protocol_id: STATUS_PROTOCOL_ID,
                payload: &payload,
            };
            let mut encoded = vec![0; AecpHeader::LEN + 6 + payload.len()];
            if let Ok(length) = response.encode(&mut encoded) {
                encoded.truncate(length);
                self.emit(mac, AVTP_ETHERTYPE, encoded, STATUS_TURNAROUND, None, out);
            }
        }
    }

    /// What a gPTP Pdelay message tells the faults: a response to its own
    /// request or beacon, or another peer asking for peer delay.
    fn note_lite_pdelay(&mut self, now: Nanos, payload: &[u8], endpoint: bool) {
        let Ok(message) = Message::decode(payload) else {
            return;
        };
        match message.body {
            Body::PdelayResp { requesting, .. } if requesting.clock == self.lite.identity => {
                self.lite.unanswered = 0;
                if self.lite.active {
                    let sequence = message.header.sequence_id;
                    let responder = message.header.source.clock;
                    self.lite.beacon_answer = match self.lite.beacon_answer {
                        Some((answered, first, _))
                            if answered == sequence && first != responder =>
                        {
                            Some((answered, first, true))
                        }
                        Some(same) if same.0 == sequence => Some(same),
                        _ => Some((sequence, responder, false)),
                    };
                }
            }
            Body::PdelayReq { .. }
                if !endpoint
                    && message.header.source.clock != self.lite.identity
                    && self.lite.active
                    && self.lite.fault == Some(LiteFault::PromotesBack)
                    && self.lite_reason() == Some(Reason::PdelayUnanswered) =>
            {
                // Back to gPTP, as if the link had come up again.
                let at = duration(now);
                self.set_lite_link(now, false);
                self.set_lite_link(now, true);
                self.gptp.link.set_enabled(at, true);
            }
            _ => {}
        }
    }

    /// Whether its listener drops a CVU SRP command as its VLAN filter
    /// would, with the faults of LITE-18.
    fn lite_filters(&self, inner: &Inner) -> bool {
        match self.lite.fault {
            Some(LiteFault::VlanFilteredUntilBound) => {
                let unbound = self.srp.inputs.iter().all(|input| input.binding.is_none());
                unbound
                    && self.lite.media_vlan != 0
                    && inner
                        .tag
                        .is_some_and(|tag| tag.vlan_id == self.lite.media_vlan)
            }
            Some(LiteFault::DropsUntaggedMedia) => self.lite.media_vlan == 0 && inner.tag.is_none(),
            _ => false,
        }
    }

    /// Whether its listener drops a stream frame, as one that takes no
    /// multicast does.
    pub(crate) fn lite_drops_stream_frame(&self, frame: &Frame) -> bool {
        self.lite.active
            && self.lite.fault == Some(LiteFault::ListenerDropsMulticast)
            && frame.destination.0[0] & 1 != 0
    }

    /// With [`LiteFault::StaysMulticast`], keeps its stream on the
    /// multicast address it escalated to.
    fn keep_multicast(&mut self) {
        if let [only] = self.lite.copies[..]
            && only.0[0] & 1 != 0
        {
            self.lite.escalated_to = Some(only);
        }
        if self.lite.fault == Some(LiteFault::StaysMulticast)
            && let Some(multicast) = self.lite.escalated_to
            && !self.lite.copies.is_empty()
        {
            self.lite.copies = vec![multicast];
        }
    }

    /// With [`LiteFault::ListenerRelocksOnAddressChange`], whether the
    /// talker of a stream its listener follows declared another address.
    fn talker_moved(&mut self, stream_id: u64) -> bool {
        let destination = self
            .lite
            .participant
            .talker(stream_id)
            .map(|(declaration, _)| declaration.destination);
        let before = match destination {
            Some(destination) => self.lite.talker_destinations.insert(stream_id, destination),
            None => self.lite.talker_destinations.remove(&stream_id),
        };
        self.lite.fault == Some(LiteFault::ListenerRelocksOnAddressChange)
            && before.is_some()
            && destination.is_some()
            && before != destination
    }

    /// Restarts its AVB Lite as a restart of the device does: from the
    /// link coming up, with the configuration it stores.
    pub(crate) fn restart_lite(&mut self, now: Nanos) {
        if !self.lite.capable {
            return;
        }
        if self.lite.fault == Some(LiteFault::ConfigForgotten) {
            self.lite.escalation = false;
        }
        self.set_lite_link(now, false);
        self.set_lite_link(now, self.srp_link_up());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_pics_file_is_the_simulated_lite_endpoint() {
        let text = include_str!("../../../scripts/pics/lite-endpoint.toml");
        let pics = Pics::from_toml(text).expect("a PICS");
        assert_eq!(pics, lite_endpoint());
    }
}
