//! What the DUT is and does, as far as the tests need to know: its
//! protocol implementation conformance statement (PICS).
//!
//! The PICS decides which tests apply. It is a TOML file, `pics.toml`,
//! that discovery proposes and the operator confirms or corrects; a run
//! without one uses [`Pics::endpoint`]. Each profile's items live in a
//! table of their own, such as `[audio]`, so a profile's tests add items
//! without touching the others'.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::media_model::Direction;

/// A role a device plays, as the profiles name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Sends streams.
    Talker,
    /// Receives streams.
    Listener,
    /// Forwards frames between its ports: an AVB bridge or switch.
    Bridge,
    /// Connects others' streams, as an ATDECC controller.
    Controller,
    /// An AVB Wireless access point.
    AccessPoint,
    /// An AVB Wireless station.
    Station,
    /// A Voice Assistant voice endpoint: a microphone and speaker.
    VoiceEndpoint,
    /// A Voice Assistant assistant.
    Assistant,
    /// An AV Calling call endpoint.
    CallEndpoint,
    /// An AV Calling call entity.
    CallEntity,
    /// A Robotics motion controller.
    MotionController,
    /// A Robotics safety supervisor.
    SafetySupervisor,
    /// A Robotics actuator.
    Actuator,
    /// A Robotics TSCF sensor talker.
    SensorTalker,
}

impl Role {
    /// Its name in the PICS, such as `talker`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Talker => "talker",
            Self::Listener => "listener",
            Self::Bridge => "bridge",
            Self::Controller => "controller",
            Self::AccessPoint => "access-point",
            Self::Station => "station",
            Self::VoiceEndpoint => "voice-endpoint",
            Self::Assistant => "assistant",
            Self::CallEndpoint => "call-endpoint",
            Self::CallEntity => "call-entity",
            Self::MotionController => "motion-controller",
            Self::SafetySupervisor => "safety-supervisor",
            Self::Actuator => "actuator",
            Self::SensorTalker => "sensor-talker",
        }
    }
}

/// An SR class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SrClass {
    A,
    B,
    C,
}

/// How the tester restarts the DUT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    /// With the ATDECC REBOOT command.
    AtdeccReboot,
    /// By asking the operator to power-cycle it.
    Operator,
    /// It cannot be restarted during the run: tests that need a restart
    /// are inconclusive.
    #[default]
    None,
}

/// A profile and the version the DUT claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileClaim {
    /// The profile's key, its file name in tslan-org/profiles without
    /// `.md`, such as `avb_core`.
    pub key: String,
    /// Its version, such as `1.0-draft`.
    pub version: String,
}

/// The device itself.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceInfo {
    /// Its name, as its entity model or its maker gives it.
    pub name: String,
    /// Its firmware version.
    pub firmware: String,
    /// Its ATDECC entity ID, in hex, if it has an entity.
    pub entity_id: String,
}

/// The items of a bridge: how its SR class C runs and what it lets in at
/// priority 7, as the Robotics and Robotics TSCF profiles have them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BridgePics {
    /// The priority of SR class C in its SRP domain: 6 unless configured
    /// otherwise.
    pub class_c_priority: u8,
    /// The class measurement interval of SR class C, in microseconds:
    /// 500 unless configured otherwise.
    pub class_c_interval_us: u32,
    /// The link speed of its ports, in Mb/s, for working out what a share
    /// of a port's bandwidth is.
    pub link_speed_mbps: u32,
    /// The largest priority 7 frame it lets in on a port, in octets of
    /// the whole tagged frame without its frame check: at most 128.
    pub safety_frame_size: u16,
    /// The rate of the safety heartbeat it lets in at priority 7, in
    /// frames a second.
    pub safety_rate_hz: u32,
    /// The priority 7 frames it lets in at once, in one heartbeat
    /// interval: at least 2.
    pub safety_burst_frames: u32,
    /// The ports it relays the Working Clock, gPTP domain 1, on, as
    /// configured, numbered from 0: the first takes time from the Working
    /// Clock grandmaster and the others pass it on. None if it does not
    /// relay the Working Clock.
    pub working_clock_ports: Vec<u8>,
    /// It runs MSRP. A Robotics bridge whose streams are all statically
    /// provisioned need not (Robotics, §3.1).
    pub msrp: bool,
    /// The ports that face an external service, tether or docking port,
    /// numbered from 0: none of them may take time in domain 1.
    pub external_ports: Vec<u8>,
}

impl Default for BridgePics {
    fn default() -> Self {
        Self {
            class_c_priority: 6,
            class_c_interval_us: 500,
            link_speed_mbps: 1000,
            safety_frame_size: 128,
            safety_rate_hz: 100,
            safety_burst_frames: 2,
            working_clock_ports: Vec::new(),
            msrp: true,
            external_ports: Vec::new(),
        }
    }
}

/// The audio items of Basic Audio and Extended Audio.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioPics {
    /// The sample rates its streams support, in Hz.
    pub sample_rates: BTreeSet<u32>,
    /// The channel counts its streams support.
    pub channel_counts: BTreeSet<u16>,
    /// How many channels of audio its talker has to send, such as 1 for
    /// a mono microphone, whatever the stream size; 0 when not given.
    pub talker_channels: u16,
    /// The channels its listener plays, from audio output 1 up; 0 when not given.
    pub listener_channels: u16,
}

/// The Voice Assistant items: the DUT's voice unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct VoicePics {
    /// The STREAM_OUTPUT index of its first voice unit's capture stream,
    /// which every message of the voice protocol names.
    pub capture_output: u16,
    /// The index of its playout delay CONTROL, if it offers one.
    pub playout_delay_control: Option<u16>,
    /// What the operator does to make it detect a voice event, such as
    /// saying its wake word, for the evidence of the tests that ask.
    pub event_trigger: Option<String>,
    /// The index of a CONTROL that mutes its microphones, if it has one:
    /// the voice event tests set it to cause events, and ask no operator.
    pub mute_control: Option<u16>,
    /// How the operator makes it play a sound of its own, such as an
    /// alarm, for the evidence of the test that asks.
    pub local_sound: Option<String>,
}

/// The AV Calling items: what the DUT's calls can do, and how it takes
/// part in the tester's calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CallingPics {
    /// The call protocol version it implements: 2, or 3 with the
    /// proposals of protocol version 3.
    pub protocol_version: u16,
    /// It sends or shows pictures in calls.
    pub pictures: bool,
    /// It answers some callers without a person, and sets AUTO_ANSWER.
    pub auto_answer: bool,
    /// It can send and receive its call streams in Class A.
    pub class_a: bool,
    /// It supports call preview.
    pub preview: bool,
    /// Its owner has set it to preview calls from tslan-cert that permit
    /// a preview, and to ring for them rather than answer them.
    pub previews_tester: bool,
    /// Its owner has set it to answer calls from tslan-cert without a
    /// person. Without it, the tests that need an answered call ask the
    /// operator to answer. By default, as `auto_answer` says.
    pub answers_tester: Option<bool>,
    /// It places calls: the caller tests ask the operator to place, end
    /// and decline calls on it.
    pub places_calls: bool,
    /// As a caller, it can permit a preview of a call it places.
    pub permits_preview: bool,
    /// It has one microphone for calls, so both channels of its call
    /// sound carry the same signal.
    pub one_microphone: bool,
    /// Its call application has a controller entity ID of its own, apart
    /// from its call entity's.
    pub separate_controller: bool,
}

impl CallingPics {
    /// Whether it answers tslan-cert's calls without a person.
    pub fn answers_alone(&self) -> bool {
        self.answers_tester.unwrap_or(self.auto_answer)
    }
}

impl Default for CallingPics {
    fn default() -> Self {
        Self {
            protocol_version: 2,
            pictures: false,
            auto_answer: false,
            class_a: false,
            preview: false,
            previews_tester: false,
            answers_tester: None,
            places_calls: false,
            permits_preview: false,
            one_microphone: false,
            separate_controller: false,
        }
    }
}

/// One stream input or output, as the DUT's entity model has it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamPortPics {
    /// Its SR class; Class A when none is given.
    pub class: Option<SrClass>,
    /// Its stream format, the 64 bits of IEEE 1722.1 in hex, such as
    /// `"0x0205022002006000"`. Empty for AAF in 32-bit integers at the
    /// first sample rate and channel count of `[audio]` (48 kHz and 2
    /// channels without them), one frame each class measurement interval.
    pub format: String,
}

/// When a talker declares its streams (AVB Core, §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Advertise {
    /// At all times.
    #[default]
    Always,
    /// From the time a listener probes the stream output.
    WhenProbed,
}

/// The stream items of AVB Core: the DUT's stream inputs and outputs, and
/// how it takes part in stream reservation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamsPics {
    /// Its stream outputs, by descriptor index.
    pub outputs: Vec<StreamPortPics>,
    /// Its stream inputs, by descriptor index.
    pub inputs: Vec<StreamPortPics>,
    /// Its streams are all statically provisioned, so it need not run MRP
    /// (AVB Core, §3).
    pub statically_provisioned: bool,
    /// When its talker declares its streams.
    pub advertise: Advertise,
    /// Its listener probes a talker it is bound to whose stream it does
    /// not see advertised (AVB Core, §4.4, recommended).
    pub probes: bool,
}

/// How an AVB Wireless station takes the grandmaster's time, or the mode
/// an access point serves (AVB Wireless Profile §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WirelessMode {
    /// No time over the wireless hop, or not stated.
    #[default]
    None,
    /// Mode A: IEEE 802.1AS-2020 §12 over Fine Timing Measurement.
    ModeAFtm,
    /// Mode A: IEEE 802.1AS-2020 §12 over Timing Measurement.
    ModeATm,
    /// Mode B: the beacon time element.
    ModeB,
}

impl WirelessMode {
    /// Whether it is Mode A, over FTM or TM.
    pub fn is_mode_a(self) -> bool {
        matches!(self, Self::ModeAFtm | Self::ModeATm)
    }
}

/// The items of the AVB Wireless Profile, for an access point or a
/// station.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WirelessPics {
    /// The time mode a station uses, or the one an access point serves.
    pub mode: WirelessMode,
    /// The AVB_INTERFACE of the wireless port; without it the tester asks
    /// each AVB_INTERFACE in turn until one answers GET_WIRELESS_STATUS.
    pub interface: Option<u16>,
    /// An access point runs an ATDECC entity that answers for its
    /// wireless port. A station always does.
    pub ap_entity: bool,
    /// An access point can admit Class A toward its wireless port: it
    /// delivers at least 12000 individually addressed frames a second, so
    /// a controller may set CLASS_A_ALLOWED.
    pub class_a: bool,
    /// The MAC address of the wireless interface: an access point's BSSID,
    /// a station's own address. Capture analysis uses it to find the DUT
    /// among the frames; empty when the capture holds only the DUT's BSS.
    pub mac: String,
    /// A station's currentLogSyncInterval, -3 when not given.
    pub log_sync_interval: Option<i8>,
    /// An access point uses a `leavealltimer` of 30 s to 60 s on its
    /// wireless port, as the profile allows (§4).
    pub long_leaveall: bool,
    /// A Mode B station measures its link delay with FTM (§2.4.2).
    pub ftm_link_delay: bool,
    /// An access point treats stream frames addressed to its BSSID as
    /// carrier frames, as §3.3 allows for a locally administered BSSID.
    pub bssid_carrier: bool,
    /// A station implements SET_WIRELESS_CONFIG, which an access point
    /// must (§5.2).
    pub set_config: bool,
}

/// The AVB Lite items, beyond `avb_lite` itself, which says the DUT
/// implements the profile.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LitePics {
    /// It can be the AVB Lite PTP grandmaster: its priority1 is below 255.
    pub grandmaster_capable: bool,
    /// Its platform can tag the PTP frames it sends, with VLAN ID 0 and
    /// priority 7.
    pub tags_ptp: bool,
}

/// What the DUT is and does.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pics {
    pub device: DeviceInfo,
    /// The profiles it claims, and their versions.
    pub profiles: Vec<ProfileClaim>,
    /// The roles it plays.
    pub roles: BTreeSet<Role>,
    /// The SR classes it supports.
    pub sr_classes: BTreeSet<SrClass>,
    /// How the tester restarts it.
    pub restart: Restart,
    /// It implements the AVB Lite Profile, so it may fall back to AVB Lite
    /// where AVB Core lets it.
    pub avb_lite: bool,
    /// It runs the Working Clock, gPTP domain 1.
    pub working_clock: bool,
    pub audio: AudioPics,
    /// Its Robotics Profile and Robotics TSCF Streams Profile items.
    pub robotics: RoboticsPics,
    pub gptp: crate::gptp_pics::GptpPics,
    /// Its stream inputs and outputs, and its stream reservation.
    pub streams: StreamsPics,
    pub wireless: WirelessPics,
    /// The video items of Basic Video.
    pub video: VideoPics,
    /// The items of Extended Video, as the `[video_extended]` table.
    pub video_extended: VideoExtendedPics,
    pub voice: VoicePics,
    pub calling: CallingPics,
    /// Its items as a bridge.
    pub bridge: BridgePics,
    /// The AVB Lite items, as the `[lite]` table.
    pub lite: LitePics,
}

/// A picture size of the Basic or the Extended Video Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PictureSize {
    /// 320 × 240.
    #[serde(rename = "240p")]
    Qvga240,
    /// 1280 × 720.
    #[serde(rename = "720p")]
    Hd720,
    /// 1920 × 1080.
    #[serde(rename = "1080p")]
    Hd1080,
    /// 3840 × 2160.
    #[serde(rename = "2160p")]
    Uhd2160,
    /// 7680 × 4320.
    #[serde(rename = "4320p")]
    Uhd4320,
}

impl PictureSize {
    /// Its width and height in pixels.
    pub fn pixels(self) -> (u16, u16) {
        match self {
            Self::Qvga240 => (320, 240),
            Self::Hd720 => (1280, 720),
            Self::Hd1080 => (1920, 1080),
            Self::Uhd2160 => (3840, 2160),
            Self::Uhd4320 => (7680, 4320),
        }
    }

    /// Its name in the PICS, such as `720p`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Qvga240 => "240p",
            Self::Hd720 => "720p",
            Self::Hd1080 => "1080p",
            Self::Uhd2160 => "2160p",
            Self::Uhd4320 => "4320p",
        }
    }
}

/// The video items of Basic Video: what its talker offers and its
/// listener accepts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoPics {
    /// The picture sizes it sends or takes MJPEG in.
    pub mjpeg_sizes: BTreeSet<PictureSize>,
    /// The picture sizes it sends or takes raw video in.
    pub raw_sizes: BTreeSet<PictureSize>,
    /// The picture sizes it sends or takes H.264 in.
    pub h264_sizes: BTreeSet<PictureSize>,
    /// It offers H.264 (a talker) or accepts it (a listener).
    pub h264: bool,
    /// It offers or accepts MJPEG with restart markers, RFC 2435's types
    /// 64 and 65.
    pub mjpeg_restart_markers: bool,
    /// The frames per second its talker sends; 0 when not given.
    pub frame_rate: u32,
    /// The largest picture its talker's source gives; without it, the
    /// source gives every size.
    pub source_max_size: Option<PictureSize>,
    /// The most frames per second its talker's source gives; 0 when it
    /// gives every rate.
    pub source_max_frame_rate: u32,
    /// Its listener presents a picture once it has the whole of it, not
    /// line by line.
    pub whole_pictures: bool,
    /// The rate of the link to the DUT in Mb/s, which sets the formats it
    /// must have; 0 reads it from the tester's port.
    pub link_rate_mbps: u32,
    /// The association ID it shares with the entity that sends or takes
    /// its accompanying audio or video, 64 bits in hex, such as
    /// `"0x02005e0000000001"`; empty when that is in its own entity.
    pub association_id: String,
    /// The audio streams that accompany its video streams.
    pub paired_audio: Vec<PairedAudioPics>,
}

/// The audio streams that accompany one video stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedAudioPics {
    /// Whether they are the DUT's stream outputs or its stream inputs.
    pub direction: Direction,
    /// The index of the video stream.
    pub video_stream: u16,
    /// The indexes of the audio streams.
    pub audio_streams: Vec<u16>,
}

impl VideoPics {
    /// The association ID, if one is given and reads.
    pub fn association(&self) -> Option<u64> {
        parse_hex(&self.association_id)
    }
}

/// The items of Extended Video.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoExtendedPics {
    /// The transfer functions beyond standard dynamic range that it sends
    /// or accepts raw video in.
    pub hdr: BTreeSet<HdrTransfer>,
    /// It offers or accepts H.264 in the Main or High profile.
    pub h264_main_high: bool,
}

/// A transfer function with a high dynamic range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HdrTransfer {
    Hlg,
    Pq,
}

impl HdrTransfer {
    /// Its value in `evt` and in the transfer function control.
    pub fn code(self) -> u8 {
        match self {
            Self::Hlg => 1,
            Self::Pq => 2,
        }
    }
}

/// A number in hex with `0x` before it.
fn parse_hex(text: &str) -> Option<u64> {
    let digits = text.trim().strip_prefix("0x")?;
    u64::from_str_radix(digits, 16).ok()
}

/// Why a PICS file could not be used.
#[derive(Debug)]
pub enum PicsError {
    Read(std::io::Error),
    Parse(toml::de::Error),
    Write(toml::ser::Error),
    /// An item that disagrees with another, or has a value it cannot have.
    Invalid(String),
}

impl core::fmt::Display for PicsError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read(error) => write!(formatter, "{error}"),
            Self::Parse(error) => write!(formatter, "{error}"),
            Self::Write(error) => write!(formatter, "{error}"),
            Self::Invalid(problem) => write!(formatter, "{problem}"),
        }
    }
}

impl std::error::Error for PicsError {}

impl Pics {
    /// An AVB Core talker and listener, Classes A and B: what a run takes
    /// a DUT to be when it has no PICS.
    pub fn endpoint() -> Self {
        Self {
            profiles: vec![ProfileClaim {
                key: "avb_core".to_owned(),
                version: "1.0-draft".to_owned(),
            }],
            roles: [Role::Talker, Role::Listener].into(),
            sr_classes: [SrClass::A, SrClass::B].into(),
            ..Self::default()
        }
    }

    /// Whether it plays `role`.
    pub fn has_role(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }

    /// Whether it claims the profile with this key, such as `avb_core`.
    pub fn claims(&self, profile: &str) -> bool {
        self.profiles.iter().any(|claim| claim.key == profile)
    }

    /// Whether it is an endpoint: a talker or a listener.
    pub fn is_endpoint(&self) -> bool {
        self.has_role(Role::Talker) || self.has_role(Role::Listener)
    }

    pub fn from_toml(text: &str) -> Result<Self, PicsError> {
        let pics: Self = toml::from_str(text).map_err(PicsError::Parse)?;
        match pics.problem() {
            Some(problem) => Err(PicsError::Invalid(problem)),
            None => Ok(pics),
        }
    }

    /// The first of its items that cannot hold: Class A calls with a
    /// protocol that has none, a stream it does not list, or an association
    /// ID that is none.
    fn problem(&self) -> Option<String> {
        if self.calling.class_a && self.calling.protocol_version < 3 {
            return Some(
                "calling.class_a needs calling.protocol_version 3: version 2 has no CLASS_A flag \
                 and no stream_classes to state a class with"
                    .to_owned(),
            );
        }
        let video = &self.video;
        if !video.association_id.is_empty() && video.association().unwrap_or(0) == 0 {
            return Some(format!(
                "video.association_id: \"{}\" is not a number in hex, such as \
                 \"0x02005e0000000001\"",
                video.association_id
            ));
        }
        video
            .paired_audio
            .iter()
            .enumerate()
            .find_map(|(place, pair)| {
                self.pair_problem(pair)
                    .map(|problem| format!("video.paired_audio[{place}]: {problem}"))
            })
    }

    /// What is wrong with the streams `pair` names.
    fn pair_problem(&self, pair: &PairedAudioPics) -> Option<String> {
        let (list, streams) = match pair.direction {
            Direction::Input => ("streams.inputs", &self.streams.inputs),
            Direction::Output => ("streams.outputs", &self.streams.outputs),
        };
        if pair.audio_streams.is_empty() {
            return Some("audio_streams names no stream".to_owned());
        }
        let named = std::iter::once((pair.video_stream, true))
            .chain(pair.audio_streams.iter().map(|index| (*index, false)));
        for (index, video) in named {
            let Some(stream) = streams.get(usize::from(index)) else {
                return Some(format!(
                    "there is no stream {index} in {list}, which has {}",
                    streams.len()
                ));
            };
            let is_video = stream
                .stream_format(&self.audio)
                .is_some_and(|format| format.is_video());
            if is_video != video {
                let kind = if video { "a video" } else { "an audio" };
                return Some(format!("stream {index} in {list} is not {kind} stream"));
            }
        }
        None
    }

    pub fn to_toml(&self) -> Result<String, PicsError> {
        toml::to_string(self).map_err(PicsError::Write)
    }

    pub fn load(path: &Path) -> Result<Self, PicsError> {
        Self::from_toml(&std::fs::read_to_string(path).map_err(PicsError::Read)?)
    }
}

/// A stream the DUT sends or receives without a reservation, its
/// addresses provisioned in advance, as the Robotics Profile's core
/// streams are (§6.1).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StaticStream {
    /// Its stream ID, as 16 hexadecimal digits, such as
    /// `"02005e1000010001"`.
    pub stream_id: String,
    /// Its destination MAC address, such as `"03:00:5e:52:00:01"`.
    pub destination: String,
    /// The index of the STREAM_OUTPUT or STREAM_INPUT that describes it,
    /// if its entity model has one.
    pub descriptor_index: u16,
    /// Its entity model describes it with a STREAM_OUTPUT or STREAM_INPUT.
    pub described: bool,
}

impl StaticStream {
    /// The setting for a stream with this ID and destination.
    pub fn new(stream_id: u64, destination: crate::MacAddress, descriptor_index: u16) -> Self {
        Self {
            stream_id: format!("{stream_id:016x}"),
            destination: destination.to_string(),
            descriptor_index,
            described: false,
        }
    }

    /// Its stream ID, if it is set and reads as one.
    pub fn id(&self) -> Option<u64> {
        let digits: String = self
            .stream_id
            .chars()
            .filter(|character| character.is_ascii_hexdigit())
            .collect();
        if digits.len() != 16 {
            return None;
        }
        u64::from_str_radix(&digits, 16).ok()
    }

    /// Its destination address, if it is set and reads as one.
    pub fn destination_mac(&self) -> Option<crate::MacAddress> {
        let octets: Vec<u8> = self
            .destination
            .split([':', '-'])
            .map(|octet| u8::from_str_radix(octet, 16))
            .collect::<Result<_, _>>()
            .ok()?;
        let octets: [u8; 6] = octets.try_into().ok()?;
        Some(crate::MacAddress(octets))
    }
}

/// The items of the Robotics Profile and the Robotics TSCF Streams
/// Profile: the DUT's provisioned core streams and its safety settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoboticsPics {
    /// The control cycle, in microseconds; 0 for the tests' default of
    /// 1 ms.
    pub cycle_period_us: u32,
    /// The `JointCommandArray` stream the controller sends and the
    /// actuator receives.
    pub command_stream: StaticStream,
    /// The `JointStateArray` stream the actuator sends.
    pub state_stream: StaticStream,
    /// The robot-wide `SafetyHeartbeat` stream the safety supervisor
    /// sends and the actuator receives.
    pub heartbeat_stream: StaticStream,
    /// The actuator's logical safety group, 0 to 15, which the command and
    /// state streams derive their `data_id` from.
    pub group_id: u16,
    /// The actuator's slot in the `JointCommandArray`.
    pub slot_index: u8,
    /// The number of slots in the `JointCommandArray`.
    pub slot_count: u8,
    /// The safety supervisor's `SafetyHeartbeat` period, in microseconds;
    /// 0 for the tests' default of 10 ms.
    pub heartbeat_period_us: u32,
    /// The sensor streams the sensor talker sends from start-up without a
    /// reservation (Robotics TSCF Streams Profile, §5.4).
    pub sensor_streams: Vec<StaticStream>,
    /// Its conformance tier, 1 or 2 (Robotics, §1.2); 0 if not given.
    pub tier: u8,
    /// The setpoint streams the motion controller sends every control
    /// cycle (Robotics TSCF Streams Profile, §2.2).
    pub setpoint_streams: Vec<StaticStream>,
    /// The event streams the sensor talker sends when it detects an
    /// event (Robotics TSCF Streams Profile, §2.2).
    pub event_streams: Vec<StaticStream>,
    /// It is a tool that is attached at run time or hot-swapped, so it
    /// takes its stream addresses with MAAP (Robotics, §6.1).
    pub hot_swappable: bool,
    /// A separate device drives the joint it reports, such as a drive it
    /// reaches over a local bus (Robotics, §4.3.3).
    pub separate_drive: bool,
}

impl RoboticsPics {
    /// The control cycle, in nanoseconds.
    pub fn cycle_period(&self) -> crate::Nanos {
        match self.cycle_period_us {
            0 => crate::MILLISECOND,
            period => crate::Nanos::from(period) * crate::MICROSECOND,
        }
    }

    /// The `SafetyHeartbeat` period, in nanoseconds.
    pub fn heartbeat_period(&self) -> crate::Nanos {
        match self.heartbeat_period_us {
            0 => 10 * crate::MILLISECOND,
            period => crate::Nanos::from(period) * crate::MICROSECOND,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let mut pics = Pics::endpoint();
        pics.device.name = "studio-mic".to_owned();
        pics.audio.sample_rates = [48_000, 96_000].into();
        let text = pics.to_toml().unwrap();
        assert_eq!(Pics::from_toml(&text).unwrap(), pics);
    }

    #[test]
    fn class_a_calls_need_protocol_version_3() {
        let of_version = |version: u16| {
            Pics::from_toml(&format!(
                "[calling]\nprotocol_version = {version}\nclass_a = true\n"
            ))
        };
        assert!(of_version(3).is_ok());
        let error = of_version(2).expect_err("a contradiction").to_string();
        assert!(error.contains("calling.class_a"), "{error}");
    }

    #[test]
    fn reads_a_written_file() {
        let pics = Pics::from_toml(
            r#"
            roles = ["talker", "bridge"]
            sr_classes = ["a"]
            restart = "atdecc-reboot"
            profiles = [{ key = "avb_core", version = "1.0-draft" }]

            [device]
            name = "studio-mic"
            "#,
        )
        .unwrap();
        assert!(pics.has_role(Role::Bridge));
        assert!(pics.claims("avb_core"));
        assert_eq!(pics.restart, Restart::AtdeccReboot);
        assert_eq!(pics.device.name, "studio-mic");
    }

    #[test]
    fn reads_the_video_items() {
        let pics = Pics::from_toml(
            r#"
            [video]
            mjpeg_sizes = ["720p", "1080p"]
            h264 = true
            frame_rate = 30
            link_rate_mbps = 1000

            [audio]
            talker_channels = 1
            listener_channels = 2
            "#,
        )
        .unwrap();
        assert_eq!(
            pics.video.mjpeg_sizes,
            [PictureSize::Hd720, PictureSize::Hd1080].into()
        );
        assert!(pics.video.h264 && !pics.video.mjpeg_restart_markers);
        assert_eq!(pics.video.link_rate_mbps, 1000);
        assert_eq!(pics.audio.talker_channels, 1);
        assert_eq!(pics.audio.listener_channels, 2);
        assert_eq!(PictureSize::Hd1080.pixels(), (1920, 1080));
        assert_eq!(Pics::from_toml(&pics.to_toml().unwrap()).unwrap(), pics);
    }

    const CAMERA: &str = r#"
        [streams]
        outputs = [
            { class = "b", format = "0x0205021800806000" },
            { class = "b", format = "0x030200800001a05a" },
        ]
    "#;

    #[test]
    fn reads_which_audio_accompanies_which_video() {
        let text = format!(
            "{CAMERA}\n[video]\nassociation_id = \"0x02005e0000000001\"\n\
             [[video.paired_audio]]\ndirection = \"output\"\nvideo_stream = 1\naudio_streams = [0]"
        );
        let pics = Pics::from_toml(&text).unwrap();
        assert_eq!(pics.video.association(), Some(0x0200_5e00_0000_0001));
        let pair = &pics.video.paired_audio[0];
        assert_eq!(pair.direction, Direction::Output);
        assert_eq!((pair.video_stream, &pair.audio_streams[..]), (1, &[0][..]));
        assert_eq!(Pics::from_toml(&pics.to_toml().unwrap()).unwrap(), pics);
    }

    #[test]
    fn refuses_a_pair_of_streams_it_does_not_list() {
        let problem = |direction: &str, video: u16, audio: &str| {
            let text = format!(
                "{CAMERA}\n[[video.paired_audio]]\ndirection = \"{direction}\"\n\
                 video_stream = {video}\naudio_streams = {audio}"
            );
            Pics::from_toml(&text).unwrap_err().to_string()
        };
        assert_eq!(
            problem("output", 2, "[0]"),
            "video.paired_audio[0]: there is no stream 2 in streams.outputs, which has 2"
        );
        assert!(problem("output", 1, "[0, 5]").contains("no stream 5"));
        assert!(problem("input", 1, "[0]").contains("streams.inputs, which has 0"));
        assert!(problem("output", 0, "[0]").contains("stream 0 in streams.outputs is not a video"));
        assert!(problem("output", 1, "[1]").contains("is not an audio stream"));
        assert!(problem("output", 1, "[]").contains("names no stream"));
        assert!(Pics::from_toml("[video]\nassociation_id = \"12\"").is_err());
    }

    #[test]
    fn refuses_an_unknown_item() {
        assert!(Pics::from_toml("colour = \"red\"").is_err());
    }
}
