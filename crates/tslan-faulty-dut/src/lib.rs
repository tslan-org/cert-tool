//! A simulated device under test that meets the tsLAN requirements, or
//! breaks one of them on request, for testing the tests.
//!
//! Every test is run against the simulated DUT with no fault, where it
//! must pass, and with each [`Fault`], where it must fail if the fault
//! breaks its requirement and pass otherwise. A test that cannot tell a
//! fault from a good device, or that fails a good one, is caught before
//! it is run against a real device.
//!
//! [`device`] picks the simulated DUT a PICS describes. [`FaultyDut`] is
//! an endpoint with one port, built one protocol per module:
//!
//! - `gptp`: a gPTP end station port, the `gptp` crate's link state
//!   machine on a clock with an offset and a rate of its own.
//! - `atdecc`: an ATDECC entity. It answers ENTITY_DISCOVER, and hands
//!   AEM commands to the modules in `FaultyDut::aem_response`.
//! - `entity`: the entity's model, which each module adds its descriptors
//!   to, its names, its lock, and the controllers registered for
//!   unsolicited notifications.
//!
//! A protocol is added with a module of its own, holding its state in a
//! field of [`FaultyDut`] and its handlers in an `impl FaultyDut` block,
//! and a line in each of the dispatching methods of the [`SimDevice`]
//! implementation below. Its faults are a kind of its own, one variant of
//! [`Fault`], that implements [`FaultKind`]. Every change a module makes
//! to this file adds lines and changes none.

mod atdecc;
mod bridge;
mod bridge_atdecc;
mod bridge_domain1;
mod bridge_forward;
mod bridge_gptp;
mod bridge_mrp;
mod calling;
mod core_faults;
mod domain1;
mod entity;
mod extended_h264;
mod extended_raw;
mod gptp;
mod gptp_domain0;
mod listener;
mod lite;
mod media;
mod media_audio_entity;
mod media_entity;
mod media_raw;
mod robotics;
mod srp;
mod srp_acmp;
mod srp_aem;
mod streams;
mod talker;
mod tscf;
mod tscf_srp;
mod video_extended;
mod voice;
mod wireless;

pub use crate::bridge::{BridgeFault, FaultyBridge};
pub use crate::calling::{CallFault, person_answered_pics};
pub use crate::core_faults::CoreFault;
pub use crate::domain1::Domain1Fault;
pub use crate::extended_h264::ExtendedH264Fault;
pub use crate::extended_raw::ExtendedRawFault;
pub use crate::gptp::GptpFault;
pub use crate::lite::LiteFault;
pub use crate::media::{MediaFault, video_listener, video_listener_at, video_talker};
pub use crate::media_audio_entity::MediaModelFault;
pub use crate::media_raw::VideoFault;
pub use crate::robotics::RoboticsFault;
pub use crate::srp::{SrpFault, advertises_when_probed, many_outputs, stream_endpoint};
pub use crate::streams::{AafPayload, PayloadBuilder, StreamPayload, TalkerFrame};
pub use crate::tscf::TscfFault;
pub use crate::video_extended::{extended_video_listener, extended_video_talker};
pub use crate::voice::VoiceFault;
pub use crate::wireless::WirelessFault;

use crate::gptp::GptpPort;
use tslan_cert_engine::pics::Pics;
use tslan_cert_engine::playback::AudioRecording;
use tslan_cert_engine::sim::{Emission, SimDevice};
use tslan_cert_engine::{Frame, MacAddress, Nanos, OperatorTask, PortIndex, SECOND, Verdict};

/// One requirement broken on purpose. Each protocol module has a kind of
/// fault of its own, which is one variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fault {
    Gptp(GptpFault),
    Robotics(RoboticsFault),
    Tscf(TscfFault),
    Domain1(Domain1Fault),
    Srp(SrpFault),
    Wireless(WirelessFault),
    Media(MediaFault),
    MediaModel(MediaModelFault),
    Voice(VoiceFault),
    Calling(CallFault),
    Bridge(BridgeFault),
    Lite(LiteFault),
    Core(CoreFault),
    Video(VideoFault),
    ExtendedRaw(ExtendedRawFault),
    ExtendedH264(ExtendedH264Fault),
}

/// What a protocol module's faults say about themselves.
pub trait FaultKind {
    /// Its name on the command line, in kebab-case, unique among all
    /// faults.
    fn name(&self) -> &'static str;
    /// The requirement it breaks, such as `CORE-03`. Each fault breaks
    /// exactly one.
    fn requirement(&self) -> &'static str;
    /// What the faulty device does, for messages.
    fn describe(&self) -> &'static str;
    /// The PICS of the simulated DUT it is tried on.
    fn pics(&self) -> Pics;
    /// The verdict the tests of its requirement give: FAIL, or WARN for a
    /// fault that leaves out what the requirement only recommends.
    fn verdict(&self) -> Verdict {
        Verdict::Fail
    }
    /// The recommendations it leaves out as well as breaking its
    /// requirement, whose tests give WARN.
    fn also_misses(&self) -> &'static [&'static str] {
        &[]
    }
    /// The tests of its requirement that check another part of it, which
    /// it passes.
    fn still_passes(&self) -> &'static [&'static str] {
        &[]
    }
}

impl Fault {
    /// Every fault, in the order a run of all of them takes them.
    pub fn all() -> Vec<Self> {
        let mut all = Vec::new();
        all.extend(GptpFault::ALL.iter().copied().map(Self::Gptp));
        all.extend(RoboticsFault::ALL.iter().copied().map(Self::Robotics));
        all.extend(TscfFault::ALL.iter().copied().map(Self::Tscf));
        all.extend(Domain1Fault::ALL.iter().copied().map(Self::Domain1));
        all.extend(SrpFault::ALL.iter().copied().map(Self::Srp));
        all.extend(WirelessFault::ALL.iter().copied().map(Self::Wireless));
        all.extend(MediaFault::ALL.iter().copied().map(Self::Media));
        all.extend(MediaModelFault::ALL.iter().copied().map(Self::MediaModel));
        all.extend(VoiceFault::ALL.iter().copied().map(Self::Voice));
        all.extend(CallFault::ALL.iter().copied().map(Self::Calling));
        all.extend(BridgeFault::ALL.iter().copied().map(Self::Bridge));
        all.extend(LiteFault::ALL.iter().copied().map(Self::Lite));
        all.extend(CoreFault::ALL.iter().copied().map(Self::Core));
        all.extend(VideoFault::ALL.iter().copied().map(Self::Video));
        all.extend(ExtendedRawFault::ALL.iter().copied().map(Self::ExtendedRaw));
        all.extend(
            ExtendedH264Fault::ALL
                .iter()
                .copied()
                .map(Self::ExtendedH264),
        );
        all
    }

    /// The module's own fault, which says what it is.
    fn kind(&self) -> &dyn FaultKind {
        match self {
            Self::Gptp(fault) => fault,
            Self::Robotics(fault) => fault,
            Self::Tscf(fault) => fault,
            Self::Domain1(fault) => fault,
            Self::Srp(fault) => fault,
            Self::Wireless(fault) => fault,
            Self::Media(fault) => fault,
            Self::MediaModel(fault) => fault,
            Self::Voice(fault) => fault,
            Self::Calling(fault) => fault,
            Self::Bridge(fault) => fault,
            Self::Lite(fault) => fault,
            Self::Core(fault) => fault,
            Self::Video(fault) => fault,
            Self::ExtendedRaw(fault) => fault,
            Self::ExtendedH264(fault) => fault,
        }
    }

    /// Its name on the command line.
    pub fn name(self) -> &'static str {
        self.kind().name()
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().into_iter().find(|fault| fault.name() == name)
    }

    /// The requirement it breaks.
    pub fn requirement(self) -> &'static str {
        self.kind().requirement()
    }

    pub fn describe(self) -> &'static str {
        self.kind().describe()
    }

    /// The PICS of the simulated DUT the fault is tried on.
    pub fn pics(self) -> Pics {
        self.kind().pics()
    }

    /// The verdict the tests of its requirement give: FAIL, or WARN when
    /// it leaves out a recommendation.
    pub fn verdict(self) -> Verdict {
        self.kind().verdict()
    }

    /// The recommendations it also leaves out, whose tests give WARN.
    pub fn also_misses(self) -> &'static [&'static str] {
        self.kind().also_misses()
    }

    /// The tests of its requirement that it passes.
    pub fn still_passes(self) -> &'static [&'static str] {
        self.kind().still_passes()
    }
}

/// A claim of the profile `key`, at the version the catalog carries.
pub(crate) fn claim(key: &str) -> tslan_cert_engine::pics::ProfileClaim {
    static VERSIONS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    let versions = VERSIONS.get_or_init(|| {
        tslan_cert_catalog::builtin()
            .unwrap_or_default()
            .into_iter()
            .map(|profile| (profile.key, profile.version))
            .collect()
    });
    tslan_cert_engine::pics::ProfileClaim {
        key: key.to_owned(),
        version: versions
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, version)| version.clone())
            .unwrap_or_default(),
    }
}

/// The PICS of every kind of simulated DUT, each of which every test that
/// applies to it must pass with no fault. A module that adds a kind of
/// device adds a line here.
pub fn sample_pics() -> Vec<Pics> {
    let mut samples = Vec::new();
    samples.extend(gptp::sample_pics());
    samples.extend(robotics::sample_pics());
    samples.extend(tscf::sample_pics());
    samples.extend(domain1::sample_pics());
    samples.extend(srp::sample_pics());
    samples.extend(wireless::sample_pics());
    samples.extend(media::sample_pics());
    samples.extend(video_extended::sample_pics());
    samples.extend(voice::sample_pics());
    samples.extend(calling::sample_pics());
    samples.extend(bridge::sample_pics());
    samples.extend(lite::sample_pics());
    samples
}

/// The stream payload builders of every module, tried in order before
/// AAF, the default. A module that adds a stream format, or a faulty
/// payload, adds a line here.
pub(crate) fn payload_builders() -> Vec<PayloadBuilder> {
    let mut builders: Vec<PayloadBuilder> = Vec::new();
    builders.extend(srp::PAYLOADS.iter().copied());
    builders.extend(media::PAYLOADS.iter().copied());
    builders.extend(voice::PAYLOADS.iter().copied());
    builders.extend(calling::PAYLOADS.iter().copied());
    builders.extend(tscf_srp::PAYLOADS.iter().copied());
    builders
}

/// The simulated DUT that a PICS describes, with a fault or none. On
/// software time, as on a virtual link, it takes a link delay of up to
/// 10 ms, and delay measurements that scatter by up to 1 ms, as a
/// cable's.
///
/// A kind of device that is not an endpoint, such as a bridge, adds a line
/// here that returns it when the PICS says the DUT is one.
pub fn device(pics: &Pics, fault: Option<Fault>, software_time: bool) -> Box<dyn SimDevice> {
    if let Some(device) = wireless::device(pics, fault, software_time) {
        return device;
    }
    if pics.has_role(tslan_cert_engine::pics::Role::Bridge) {
        return Box::new(FaultyBridge::for_pics(pics, fault, software_time));
    }
    Box::new(FaultyDut::for_pics(pics, fault, software_time))
}

/// The simulated endpoint. What it does beyond gPTP and its ATDECC
/// entity follows its PICS: the roles, profiles and features it claims.
pub struct FaultyDut {
    /// What it claims to be and do.
    pics: Pics,
    fault: Option<Fault>,
    mac: MacAddress,
    /// Its clock's offset from simulated time, and its rate's, in parts
    /// per million.
    clock_offset: Nanos,
    clock_ppm: f64,
    entity: entity::EntityState,
    gptp: GptpPort,
    robotics: robotics::RoboticsNode,
    tscf: tscf::SensorTalker,
    tscf_reserved: tscf_srp::ReservedOutputs,
    domain0: gptp_domain0::Domain0,
    domain1: domain1::Domain1,
    srp: srp::SrpState,
    media_model: media_audio_entity::MediaModelState,
    extended_video: video_extended::ExtendedControls,
    voice: Option<voice::VoiceUnit>,
    assistant: Option<voice::Assistant>,
    calling: Option<calling::CallSide>,
    lite: lite::LiteEndpoint,
    /// The output the simulated operator was asked about last, and when.
    tone_question: Option<(Nanos, u16)>,
    /// The H.264 level the simulated operator was asked about last, and
    /// when.
    picture_question: Option<(Nanos, u8)>,
}

impl FaultyDut {
    /// An AVB Core talker and listener, with a fault or none.
    pub fn new(fault: Option<Fault>) -> Self {
        Self::for_pics(&Pics::endpoint(), fault, false)
    }

    /// The device as it runs on a port that times frames in software, such
    /// as a virtual link (see [`device`]).
    pub fn on_software_time(fault: Option<Fault>) -> Self {
        Self::for_pics(&Pics::endpoint(), fault, true)
    }

    /// The device a PICS describes.
    pub fn for_pics(pics: &Pics, fault: Option<Fault>, software_time: bool) -> Self {
        let mac = MacAddress([0x02, 0x00, 0x5e, 0x10, 0x00, 0x01]);
        let robotics = robotics::RoboticsNode::for_pics(pics, fault, mac);
        let streaming = entity::with_a_stream(pics, robotics.describes_streams());
        let voice = voice::VoiceUnit::for_pics(pics, fault);
        let voice_controls = voice.as_ref().map_or(0, voice::VoiceUnit::control_count);
        let mut dut = Self {
            pics: pics.clone(),
            fault,
            mac,
            clock_offset: 37 * SECOND + 123_456,
            clock_ppm: 12.5,
            entity: entity::EntityState::new(core_faults::fault(fault)),
            gptp: GptpPort::new(mac, gptp::fault(fault), software_time),
            robotics,
            tscf: tscf::SensorTalker::for_pics(pics, fault),
            tscf_reserved: tscf_srp::ReservedOutputs::for_pics(pics),
            domain0: gptp_domain0::Domain0::new(pics, gptp::fault(fault)),
            domain1: domain1::Domain1::new(pics, mac, domain1::fault(fault), software_time),
            srp: srp::SrpState::new(&streaming, fault),
            media_model: media_audio_entity::MediaModelState::default(),
            extended_video: video_extended::ExtendedControls::for_pics(pics, voice_controls),
            voice,
            assistant: voice::Assistant::for_pics(pics, fault),
            calling: calling::CallSide::for_pics(pics, fault),
            lite: lite::LiteEndpoint::new(pics, mac, lite::fault(fault)),
            tone_question: None,
            picture_question: None,
        };
        dut.start_media_model();
        dut.set_video_transit_times();
        dut.list_h264_levels();
        dut.number_entity_model();
        dut
    }

    /// What it claims to be and do.
    pub fn pics(&self) -> &Pics {
        &self.pics
    }

    /// Its own clock's time at simulated time `now`.
    fn local(&self, now: Nanos) -> Nanos {
        now + self.clock_offset + (now as f64 * self.clock_ppm * 1e-6) as Nanos
    }

    /// Sends a frame from its port, `delay` after now.
    fn emit(
        &self,
        destination: MacAddress,
        ethertype: u16,
        payload: Vec<u8>,
        delay: Nanos,
        token: Option<u64>,
        out: &mut Vec<Emission>,
    ) {
        out.push(Emission {
            port: 0,
            frame: Frame {
                destination,
                source: self.mac,
                ethertype,
                payload,
            },
            delay,
            token,
        });
    }
}

/// The earlier of two deadlines, either of which may be none.
fn earliest(first: Option<Nanos>, second: Option<Nanos>) -> Option<Nanos> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (first, None) => first,
        (None, second) => second,
    }
}

/// IEEE 1722's ethertype, which ATDECC and the media streams share.
const AVTP_ETHERTYPE: u16 = atdecc::ETHERTYPE;

/// AVTP subtypes, the first octet of each AVTPDU (IEEE 1722-2016, 4.4.3.2).
/// A module that takes another subtype adds it here.
pub mod subtype {
    pub const ADP: u8 = 0xfa;
    pub const AECP: u8 = 0xfb;
    pub const ACMP: u8 = 0xfc;
    pub const TSCF: u8 = 0x05;
    pub const AAF: u8 = 0x02;
    pub const CVF: u8 = 0x03;
    pub const RVF: u8 = 0x07;
    pub const MAAP: u8 = 0xfe;
}

impl FaultyDut {
    /// Hands an AVTPDU to the module for its subtype. A module that takes
    /// a subtype adds an arm here.
    fn handle_avtp(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Some(&first) = frame.payload.first() else {
            return;
        };
        match first {
            subtype::ADP => self.handle_adp(now, frame, out),
            subtype::AECP => self.handle_aecp(now, frame, out),
            subtype::TSCF => self.handle_robotics_frame(now, frame, out),
            subtype::ACMP => self.handle_acmp(now, frame, out),
            subtype::AAF | subtype::CVF | subtype::RVF => self.handle_stream_pdu(now, frame, out),
            subtype::MAAP => self.handle_robotics_maap(now, frame, out),
            _ => {}
        }
    }

    /// The operator was asked to restart it: a moment later, it restarts as
    /// it does on REBOOT.
    fn power_cycle(&mut self, now: Nanos) -> bool {
        let reboot = ::atdecc::AemCommandType::REBOOT;
        if self.robotics_answers(reboot) {
            self.restart_robotics(now + OPERATOR_RESTARTS);
        } else {
            self.schedule_restart(now + OPERATOR_RESTARTS);
        }
        true
    }
}

/// How long the simulated operator takes to power-cycle the DUT.
const OPERATOR_RESTARTS: Nanos = 2 * SECOND;

impl SimDevice for FaultyDut {
    fn mac(&self, _port: PortIndex) -> MacAddress {
        self.mac
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        let mut due = None;
        due = earliest(due, self.gptp_poll_timeout());
        due = earliest(due, self.robotics_poll_timeout());
        due = earliest(due, self.tscf_poll_timeout());
        due = earliest(due, self.reserved_poll_timeout());
        due = earliest(due, self.domain0_poll_timeout());
        due = earliest(due, self.domain1_poll_timeout());
        due = earliest(due, self.srp_poll_timeout());
        due = earliest(due, self.calling_poll_timeout());
        due = earliest(due, self.assistant_poll_timeout());
        due = earliest(due, self.lite_poll_timeout());
        due = earliest(due, self.entity_poll_timeout());
        due
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.handle_gptp_timeout(now, out);
        self.handle_robotics_timeout(now, out);
        self.handle_tscf_timeout(now, out);
        self.handle_reserved_timeout(now);
        self.handle_domain0_timeout(now, out);
        self.handle_domain1_timeout(now, out);
        self.handle_srp_timeout(now, out);
        self.handle_calling_timeout(now, out);
        self.handle_assistant_timeout(now, out);
        self.handle_lite_timeout(now, out);
        self.handle_entity_timeout(now, out);
        self.follow_entity_state(out);
    }

    fn handle_frame(
        &mut self,
        now: Nanos,
        _port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if self.srp_restarting(now) || self.robotics_restarting(now) {
            return;
        }
        self.handle_lite_frame(now, frame, out);
        match frame.ethertype {
            AVTP_ETHERTYPE => self.handle_avtp(now, frame, out),
            gptp::ETHERTYPE => self.handle_gptp_frame(now, frame, out),
            srp::ETHERTYPE_MSRP | srp::ETHERTYPE_MVRP => self.handle_mrp(now, frame, out),
            srp::VLAN_ETHERTYPE => self.handle_tagged(now, frame, out),
            _ => {}
        }
        self.handle_voice_frame(now, frame, out);
        self.handle_calling_frame(now, frame, out);
        self.follow_entity_state(out);
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        self.handle_gptp_transmitted(now, token, out);
        self.handle_lite_transmitted(now, token, out);
    }

    fn set_link(&mut self, now: Nanos, _port: PortIndex, up: bool) {
        self.set_gptp_link(now, up);
        self.set_domain0_link(now, _port, up);
        self.set_domain1_link(now, _port, up);
        self.set_srp_link(now, up);
        self.set_lite_link(now, up);
        self.set_robotics_link(now, up);
    }

    fn ask_operator(&mut self, now: Nanos, task: OperatorTask) -> bool {
        match task {
            OperatorTask::AnswerCall
            | OperatorTask::PlaceCall { .. }
            | OperatorTask::EndCall
            | OperatorTask::DeclineCall => self.ask_calling_operator(now, task),
            OperatorTask::ConfirmTone { output } => self.ask_listening_operator(now, output),
            OperatorTask::ConfirmPicture { level_idc, .. } => {
                self.ask_watching_operator(now, level_idc)
            }
            OperatorTask::RestartDut => self.power_cycle(now),
            OperatorTask::SetMediaVlan { .. } => self.ask_lite_operator(now, task),
            OperatorTask::ReassociateStation => false,
            OperatorTask::ConnectDrive { connected } => self.ask_drive_operator(now, connected),
            OperatorTask::CauseVoiceEvent
            | OperatorTask::PlayLocalSound
            | OperatorTask::ConfirmLocalSound { .. }
            | OperatorTask::ConfirmIndicator { .. } => self.ask_voice_operator(now, task),
        }
    }

    fn operator_answer(&mut self, now: Nanos) -> Option<bool> {
        self.listening_answer(now)
            .or_else(|| self.watching_answer(now))
            .or_else(|| self.voice_operator_answer(now))
            .or_else(|| self.drive_answer(now))
    }

    fn audio_outputs(&mut self, from: Nanos, to: Nanos) -> Option<AudioRecording> {
        self.played_outputs(from, to)
    }
}
