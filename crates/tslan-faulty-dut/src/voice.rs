//! The DUT's Voice Assistant voice endpoint: the voice protocol of the
//! Voice Assistant Profile's §4, and the CONTROL descriptors of its §5,
//! with the voice faults.
//!
//! Its voice unit is capture STREAM_OUTPUT 0 and playback STREAM_INPUT 0.
//! The capture stream has two channels: the voice, and a copy of what it
//! plays. It answers the four voice commands, keeps the controllers that
//! register for unsolicited notifications, and tells them of each change
//! of its state and of its controls.

use ::atdecc::StreamFormat;
use ::atdecc::control::{Number, Scalar, UnitCode, ValueType, decode_values};
use ::atdecc::descriptor::StreamFlags;
use ::atdecc::{
    AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, DescriptorType, EntityId,
    VendorUniquePdu,
};
use tslan_cert_engine::pics::{Pics, ProfileClaim, Restart, Role, SrClass, StreamPortPics};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::{AAF_HEADER_LEN, AafLayout, aaf_format, aaf_pdu, class_intervals};
use tslan_cert_engine::voice::{
    Capabilities, ChannelEntry, Event, PLAYOUT_DELAY_CONTROL_TYPE, PROTOCOL_ID, State, Status,
    VoiceCommand, VoiceControls, VoiceMessage, capability, channel_kind, state,
};
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos};

use crate::atdecc::ETHERTYPE;
use crate::streams::{PayloadBuilder, StreamPayload, TalkerFrame};
use crate::{Fault, FaultKind, FaultyDut};

/// A Voice Assistant requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceFault {
    /// Answers voice commands 300 ms after they arrive.
    SlowAnswers,
    /// Answers SUCCESS to a command type it does not know.
    WrongStatus,
    /// Sends no unsolicited GET_VOICE_STATUS when its state changes.
    NoUnsolicitedStatus,
    /// Carries the voice on capture channel 2, and a microphone on 1.
    VoiceOnSecondChannel,
    /// Sets PLAYED_COPY but lists no played channel.
    PlayedCopyUnlisted,
    /// Reports a capture delay that grows with each read.
    DriftingDelays,
    /// Gives its echo cancellation control the MUTE control type.
    WrongControlType,
    /// Sends no unsolicited notification when a control changes.
    SilentControls,
    /// Lets a controller set its playout delay control.
    WritablePlayoutDelay,
    /// As an assistant, never registers for an endpoint's unsolicited
    /// notifications.
    NoRegistration,
    /// As an assistant, polls GET_VOICE_STATUS every 300 ms.
    FastStatusPolling,
    /// Takes its playback stream only in 6 channels, not a stream size
    /// of the Basic Audio Profile's.
    SixChannelPlayback,
    /// Sets AUX but offers its capture stream in 8 channels only with a
    /// `bit_depth` of 24.
    NoWideCapture,
    /// Writes the voice activity byte into every capture channel.
    VoiceByteOnEveryChannel,
    /// Writes the voice activity byte at a `bit_depth` of 24 too.
    VoiceByteAt24,
    /// Keeps sending sound in the capture stream when its gate is closed.
    GateNotSilent,
    /// Keeps its gates across a restart.
    GateSurvivesRestart,
}

impl VoiceFault {
    pub const ALL: &[Self] = &[
        Self::SlowAnswers,
        Self::WrongStatus,
        Self::NoUnsolicitedStatus,
        Self::VoiceOnSecondChannel,
        Self::PlayedCopyUnlisted,
        Self::DriftingDelays,
        Self::WrongControlType,
        Self::SilentControls,
        Self::WritablePlayoutDelay,
        Self::NoRegistration,
        Self::FastStatusPolling,
        Self::SixChannelPlayback,
        Self::NoWideCapture,
        Self::VoiceByteOnEveryChannel,
        Self::VoiceByteAt24,
        Self::GateNotSilent,
        Self::GateSurvivesRestart,
    ];
}

impl FaultKind for VoiceFault {
    fn name(&self) -> &'static str {
        match self {
            Self::SlowAnswers => "slow-voice-answers",
            Self::WrongStatus => "voice-wrong-status",
            Self::NoUnsolicitedStatus => "no-unsolicited-voice-status",
            Self::VoiceOnSecondChannel => "voice-on-second-channel",
            Self::PlayedCopyUnlisted => "played-copy-unlisted",
            Self::DriftingDelays => "drifting-voice-delays",
            Self::WrongControlType => "voice-control-wrong-type",
            Self::SilentControls => "silent-voice-controls",
            Self::WritablePlayoutDelay => "writable-playout-delay",
            Self::NoRegistration => "assistant-skips-registration",
            Self::FastStatusPolling => "fast-voice-status-polling",
            Self::SixChannelPlayback => "six-channel-voice-playback",
            Self::NoWideCapture => "no-32-bit-eight-channel-capture",
            Self::VoiceByteOnEveryChannel => "voice-byte-on-every-channel",
            Self::VoiceByteAt24 => "voice-byte-at-24-bits",
            Self::GateNotSilent => "capture-gate-not-silent",
            Self::GateSurvivesRestart => "gate-survives-restart",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::SlowAnswers | Self::WrongStatus => "VA-09",
            Self::NoUnsolicitedStatus => "VA-10",
            Self::VoiceOnSecondChannel => "VA-02",
            Self::PlayedCopyUnlisted => "VA-04",
            Self::DriftingDelays => "VA-05",
            Self::WrongControlType | Self::SilentControls => "VA-12",
            Self::WritablePlayoutDelay => "VA-13",
            Self::NoRegistration => "VA-15",
            Self::FastStatusPolling => "VA-18",
            Self::SixChannelPlayback => "VA-01",
            Self::NoWideCapture => "VA-03",
            Self::VoiceByteOnEveryChannel => "VA-07",
            Self::VoiceByteAt24 => "VA-08",
            Self::GateNotSilent | Self::GateSurvivesRestart => "VA-11",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::SlowAnswers => "answers voice commands after 300 ms",
            Self::WrongStatus => "answers SUCCESS to a voice command type it does not know",
            Self::NoUnsolicitedStatus => "sends no unsolicited GET_VOICE_STATUS on a change",
            Self::VoiceOnSecondChannel => "carries the voice on capture channel 2",
            Self::PlayedCopyUnlisted => "sets PLAYED_COPY with no played channel in its layout",
            Self::DriftingDelays => "reports a capture delay that grows with each read",
            Self::WrongControlType => "gives its echo cancellation control the MUTE type",
            Self::SilentControls => "sends no unsolicited notification when a control changes",
            Self::WritablePlayoutDelay => "lets a controller set its playout delay control",
            Self::NoRegistration => "as an assistant, never registers with an endpoint",
            Self::FastStatusPolling => "as an assistant, polls GET_VOICE_STATUS every 300 ms",
            Self::SixChannelPlayback => "takes its playback stream only in 6 channels",
            Self::NoWideCapture => "offers 8 capture channels at a bit_depth of 24 but not of 32",
            Self::VoiceByteOnEveryChannel => "writes the voice activity byte into every channel",
            Self::VoiceByteAt24 => "writes the voice activity byte at a bit_depth of 24",
            Self::GateNotSilent => "keeps sending sound with its capture gate closed",
            Self::GateSurvivesRestart => "keeps its gates across a restart",
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::NoRegistration | Self::FastStatusPolling => assistant_pics(),
            Self::SixChannelPlayback => {
                let mut pics = voice_endpoint_pics();
                if let Some(playback) = pics.streams.inputs.get_mut(usize::from(PLAYBACK_INPUT)) {
                    playback.format = SIX_CHANNELS.to_owned();
                }
                pics
            }
            _ => voice_endpoint_pics(),
        }
    }
}

/// The voice fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<VoiceFault> {
    match fault {
        Some(Fault::Voice(fault)) => Some(fault),
        _ => None,
    }
}

/// A Voice Assistant voice endpoint: an AVB Core talker and listener
/// with a voice unit and the playout delay control.
pub fn voice_endpoint_pics() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "simulated voice endpoint".to_owned();
    pics.profiles.push(ProfileClaim {
        key: "voice_assistant".to_owned(),
        version: "1.0-draft".to_owned(),
    });
    pics.roles.insert(Role::VoiceEndpoint);
    pics.restart = Restart::AtdeccReboot;
    pics.audio.sample_rates = [48_000].into();
    pics.audio.channel_counts = [2].into();
    let port = StreamPortPics {
        class: Some(SrClass::A),
        format: String::new(),
    };
    pics.streams.outputs = vec![port.clone(); usize::from(STREAM_OUTPUTS)];
    pics.streams.inputs = vec![port];
    pics.voice.capture_output = CAPTURE_OUTPUT;
    pics.voice.playout_delay_control = Some(PLAYOUT_DELAY_CONTROL);
    pics
}

/// A Voice Assistant assistant: an AVB Core talker and listener that
/// serves every voice endpoint it finds.
pub fn assistant_pics() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "simulated assistant".to_owned();
    pics.profiles.push(ProfileClaim {
        key: "voice_assistant".to_owned(),
        version: "1.0-draft".to_owned(),
    });
    pics.roles.insert(Role::Assistant);
    pics
}

/// The kinds of simulated DUT the voice tests run on.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![voice_endpoint_pics(), assistant_pics()]
}

/// AAF in 32-bit integers at 48 kHz in 6 channels, a size the Basic
/// Audio Profile does not require, for the six-channel playback fault.
const SIX_CHANNELS: &str = "0x0205022001806000";

/// The voice unit's capture STREAM_OUTPUT and playback STREAM_INPUT.
const CAPTURE_OUTPUT: u16 = 0;
const PLAYBACK_INPUT: u16 = 0;

/// How many STREAM_OUTPUTs the entity has: the capture stream and one
/// that is not a voice unit's.
const STREAM_OUTPUTS: u16 = 2;

/// The playout delay CONTROL's index.
const PLAYOUT_DELAY_CONTROL: u16 = 6;

/// How long it takes to answer a voice command, and how long with the
/// slow fault.
const VOICE_TURNAROUND: Nanos = 400 * MICROSECOND;
const SLOW_TURNAROUND: Nanos = 300 * MILLISECOND;

/// The frames after the played copy's sample that carry it.
const PLAYED_COPY_OFFSET: i16 = 12;

/// One CONTROL descriptor of the voice endpoint, with a single linear
/// value.
#[derive(Debug, Clone)]
struct VoiceControl {
    name: &'static str,
    control_type: u64,
    value_type: ValueType,
    read_only: bool,
    /// The unit's multiplier and code.
    unit: (i8, UnitCode),
    minimum: i64,
    maximum: i64,
    step: i64,
    default: i64,
    current: i64,
    signal_type: DescriptorType,
    signal_index: u16,
}

impl VoiceControl {
    fn scalar(&self) -> Scalar {
        self.value_type.scalar().unwrap_or(Scalar::I32)
    }

    fn value_bytes(&self, value: i64) -> Vec<u8> {
        let scalar = self.scalar();
        let mut bytes = vec![0; scalar.size()];
        scalar.write(Number::Int(value), &mut bytes);
        bytes
    }

    /// Its descriptor (IEEE 1722.1-2021, Table 7-38), from descriptor_type
    /// on.
    fn descriptor(&self, index: u16) -> Vec<u8> {
        let mut bytes = vec![0; 104];
        bytes[0..2].copy_from_slice(&DescriptorType::CONTROL.0.to_be_bytes());
        bytes[2..4].copy_from_slice(&index.to_be_bytes());
        let name = self.name.as_bytes();
        bytes[4..4 + name.len().min(64)].copy_from_slice(&name[..name.len().min(64)]);
        bytes[68..70].copy_from_slice(&0xffffu16.to_be_bytes());
        let value_type = self.value_type.0 | if self.read_only { 0x8000 } else { 0 };
        bytes[80..82].copy_from_slice(&value_type.to_be_bytes());
        bytes[82..90].copy_from_slice(&self.control_type.to_be_bytes());
        bytes[94..96].copy_from_slice(&104u16.to_be_bytes());
        bytes[96..98].copy_from_slice(&1u16.to_be_bytes());
        bytes[98..100].copy_from_slice(&self.signal_type.0.to_be_bytes());
        bytes[100..102].copy_from_slice(&self.signal_index.to_be_bytes());
        for value in [
            self.minimum,
            self.maximum,
            self.step,
            self.default,
            self.current,
        ] {
            bytes.extend_from_slice(&self.value_bytes(value));
        }
        let (multiplier, code) = self.unit;
        bytes.push(multiplier as u8);
        bytes.push(code.0);
        bytes.extend_from_slice(&0xffffu16.to_be_bytes());
        bytes
    }
}

/// The controls of §5, in index order, as the voice fault leaves them.
fn controls(fault: Option<VoiceFault>) -> Vec<VoiceControl> {
    let gain = |name, minimum, maximum, default, signal_type, signal_index| VoiceControl {
        name,
        control_type: ::atdecc::control::ControlType::GAIN.0,
        value_type: ValueType::LINEAR_INT16,
        read_only: false,
        unit: (-1, UnitCode::DB),
        minimum,
        maximum,
        step: 5,
        default,
        current: default,
        signal_type,
        signal_index,
    };
    let enable = |name, control_type: u64| VoiceControl {
        name,
        control_type,
        value_type: ValueType::LINEAR_UINT8,
        read_only: false,
        unit: (0, UnitCode::UNITLESS),
        minimum: 0,
        maximum: 255,
        step: 255,
        default: 255,
        current: 255,
        signal_type: DescriptorType::STREAM_OUTPUT,
        signal_index: CAPTURE_OUTPUT,
    };
    let aec_type = if fault == Some(VoiceFault::WrongControlType) {
        ::atdecc::control::ControlType::MUTE.0
    } else {
        ::atdecc::control::ControlType::ENABLE.0
    };
    vec![
        gain(
            "Speaker volume",
            -800,
            60,
            -200,
            DescriptorType::STREAM_INPUT,
            PLAYBACK_INPUT,
        ),
        gain(
            "Microphone gain",
            0,
            400,
            240,
            DescriptorType::STREAM_OUTPUT,
            CAPTURE_OUTPUT,
        ),
        enable("Echo cancellation", aec_type),
        enable(
            "Noise suppression",
            ::atdecc::control::ControlType::ENABLE.0,
        ),
        enable(
            "Wake word detection",
            ::atdecc::control::ControlType::ENABLE.0,
        ),
        gain(
            "Ducking level",
            -400,
            0,
            -120,
            DescriptorType::STREAM_INPUT,
            PLAYBACK_INPUT,
        ),
        VoiceControl {
            name: "Playout delay",
            control_type: PLAYOUT_DELAY_CONTROL_TYPE,
            value_type: ValueType::LINEAR_INT32,
            read_only: fault != Some(VoiceFault::WritablePlayoutDelay),
            unit: (-6, UnitCode::SECONDS),
            minimum: 0,
            maximum: 1_000_000,
            step: 1,
            default: 2_500,
            current: 2_500,
            signal_type: DescriptorType::STREAM_INPUT,
            signal_index: PLAYBACK_INPUT,
        },
    ]
}

/// The voice endpoint's state.
pub(crate) struct VoiceUnit {
    fault: Option<VoiceFault>,
    state: State,
    /// Reads of its capabilities, which the drifting fault counts.
    capability_reads: u32,
    /// The controllers registered for unsolicited notifications, and the
    /// MAC address each registered from.
    registered: Vec<(EntityId, MacAddress)>,
    /// The sequence ID of its next unsolicited notification.
    unsolicited_sequence: u16,
    controls: Vec<VoiceControl>,
    /// Controls set since the last notifications were sent.
    changed_controls: Vec<u16>,
    /// The DUT's restarts it has seen, to drop its state after each.
    seen_restarts: u16,
}

impl VoiceUnit {
    /// The voice unit of a DUT whose PICS says it is a voice endpoint.
    pub(crate) fn for_pics(pics: &Pics, fault: Option<Fault>) -> Option<Self> {
        let fault = self::fault(fault);
        pics.has_role(Role::VoiceEndpoint).then(|| Self {
            fault,
            state: State::default(),
            capability_reads: 0,
            registered: Vec::new(),
            unsolicited_sequence: 0,
            controls: controls(fault),
            changed_controls: Vec::new(),
            seen_restarts: 0,
        })
    }

    fn capabilities(&mut self) -> Capabilities {
        let voice = ChannelEntry {
            kind: channel_kind::VOICE,
            ..ChannelEntry::default()
        };
        let played = ChannelEntry {
            kind: channel_kind::PLAYED,
            ..ChannelEntry::default()
        };
        let microphone = ChannelEntry {
            kind: channel_kind::MICROPHONE,
            number: 0,
            x_mm: 30,
            y_mm: 0,
            z_mm: 12,
        };
        let channels = match self.fault {
            Some(VoiceFault::VoiceOnSecondChannel) => vec![microphone, voice, played],
            Some(VoiceFault::PlayedCopyUnlisted) => vec![voice, microphone],
            _ => vec![voice, played],
        };
        let mut capture_delay_ns = 1_250_000;
        if self.fault == Some(VoiceFault::DriftingDelays) {
            capture_delay_ns += 1_000 * self.capability_reads;
        }
        self.capability_reads = self.capability_reads.saturating_add(1);
        Capabilities {
            protocol_version: 1,
            channel_count: channels.len() as u8,
            flags: capability::AUX
                | capability::DOUBLE_TALK
                | capability::SPEECH_PROBABILITY
                | capability::AEC
                | capability::NOISE_SUPPRESSION
                | capability::WAKE_WORD
                | capability::INDICATOR
                | capability::PLAYED_COPY,
            stream_input_index: PLAYBACK_INPUT,
            played_copy_offset: PLAYED_COPY_OFFSET,
            capture_delay_ns,
            playback_delay_ns: 2_000_000,
            controls: VoiceControls {
                volume: 0,
                mic_gain: 1,
                aec: 2,
                noise_suppression: 3,
                wake_word: 4,
                duck: 5,
            },
            channels,
        }
    }

    fn status(&self) -> Status {
        Status {
            state_flags: self.state.state_flags,
            indicator: self.state.indicator,
            erle_db: 24,
            last_event_sequence: 0,
            playout_adjust_us: 0,
        }
    }

    fn next_unsolicited_sequence(&mut self) -> u16 {
        let sequence = self.unsolicited_sequence;
        self.unsolicited_sequence = self.unsolicited_sequence.wrapping_add(1);
        sequence
    }

    /// The control a command's payload names, if it names one of the
    /// voice endpoint's.
    fn control_index(&self, payload: &[u8]) -> Option<u16> {
        let (descriptor_type, index) = ::atdecc::aem::target_descriptor(payload)?;
        (descriptor_type == DescriptorType::CONTROL && usize::from(index) < self.controls.len())
            .then_some(index)
    }
}

/// Whether an AECPDU is a voice protocol message.
pub(crate) fn is_voice(frame: &Frame) -> bool {
    VendorUniquePdu::decode(&frame.payload).is_ok_and(|pdu| pdu.protocol_id == PROTOCOL_ID)
}

impl FaultyDut {
    /// Sends a voice response, or an unsolicited one, with `header`.
    fn emit_voice(
        &self,
        destination: MacAddress,
        header: AecpHeader,
        message: VoiceMessage<'_>,
        out: &mut Vec<Emission>,
    ) {
        let delay =
            if self.voice.as_ref().and_then(|unit| unit.fault) == Some(VoiceFault::SlowAnswers) {
                SLOW_TURNAROUND
            } else {
                VOICE_TURNAROUND
            };
        let bytes = message.encode(&header);
        if !bytes.is_empty() {
            self.emit(destination, ETHERTYPE, bytes, delay, None, out);
        }
    }

    /// Sends an unsolicited GET_VOICE_STATUS to every registered
    /// controller.
    fn notify_voice_status(&mut self, out: &mut Vec<Emission>) {
        let entity = self.entity_id();
        let Some(unit) = self.voice.as_mut() else {
            return;
        };
        if unit.fault == Some(VoiceFault::NoUnsolicitedStatus) {
            return;
        }
        let data = unit.status().encode();
        let mut notifications = Vec::new();
        for (controller, mac) in unit.registered.clone() {
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: AemStatus::SUCCESS.0,
                target_entity_id: entity,
                controller_entity_id: controller,
                sequence_id: unit.next_unsolicited_sequence(),
            };
            notifications.push((mac, header));
        }
        for (mac, header) in notifications {
            let message = VoiceMessage {
                unsolicited: true,
                command: VoiceCommand::GET_VOICE_STATUS,
                stream_output_index: CAPTURE_OUTPUT,
                data: &data,
            };
            self.emit_voice(mac, header, message, out);
        }
    }

    /// Answers a voice protocol command.
    pub(crate) fn handle_voice_command(
        &mut self,
        _now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        self.follow_restart();
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let response_header = |status: AemStatus| AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            status: status.0,
            ..pdu.header
        };
        let Some(unit) = self.voice.as_mut() else {
            let header = response_header(AemStatus::NOT_IMPLEMENTED);
            let mut bytes = vec![0; frame.payload.len() + 8];
            if let Ok(length) = header.encode(&[&PROTOCOL_ID, pdu.payload], &mut bytes) {
                bytes.truncate(length);
                self.emit(frame.source, ETHERTYPE, bytes, VOICE_TURNAROUND, None, out);
            }
            return;
        };
        let Ok(message) = VoiceMessage::decode(pdu.protocol_id, pdu.payload) else {
            let header = response_header(AemStatus::BAD_ARGUMENTS);
            let mut bytes = vec![0; frame.payload.len() + 8];
            if let Ok(length) = header.encode(&[&PROTOCOL_ID, pdu.payload], &mut bytes) {
                bytes.truncate(length);
                self.emit(frame.source, ETHERTYPE, bytes, VOICE_TURNAROUND, None, out);
            }
            return;
        };
        let known = VoiceCommand::ALL.contains(&message.command);
        let (status, data, state_changed) = if !known {
            if unit.fault == Some(VoiceFault::WrongStatus) {
                (AemStatus::SUCCESS, Vec::new(), false)
            } else {
                (AemStatus::NOT_IMPLEMENTED, Vec::new(), false)
            }
        } else if message.stream_output_index >= STREAM_OUTPUTS {
            (AemStatus::NO_SUCH_DESCRIPTOR, Vec::new(), false)
        } else if message.stream_output_index != CAPTURE_OUTPUT {
            (AemStatus::NOT_SUPPORTED, Vec::new(), false)
        } else {
            match message.command {
                VoiceCommand::GET_VOICE_CAPABILITIES => {
                    (AemStatus::SUCCESS, unit.capabilities().encode(), false)
                }
                VoiceCommand::GET_VOICE_STATUS => {
                    (AemStatus::SUCCESS, unit.status().encode(), false)
                }
                VoiceCommand::SET_VOICE_STATE => match State::decode(message.data) {
                    Ok(requested)
                        if requested.state_flags & !state::SETTABLE == 0
                            && requested.indicator <= tslan_cert_engine::voice::INDICATOR_MAX =>
                    {
                        let changed = requested != unit.state;
                        unit.state = requested;
                        (AemStatus::SUCCESS, requested.encode(), changed)
                    }
                    _ => (AemStatus::BAD_ARGUMENTS, message.data.to_vec(), false),
                },
                _ => (AemStatus::SUCCESS, Event::default().encode(), false),
            }
        };
        let reply = VoiceMessage {
            unsolicited: false,
            command: message.command,
            stream_output_index: message.stream_output_index,
            data: &data,
        };
        self.emit_voice(frame.source, response_header(status), reply, out);
        if state_changed {
            self.apply_capture_gate();
            self.notify_voice_status(out);
        }
    }

    /// Whether an AEM command is for the voice endpoint's controls or
    /// notifications, which [`voice_aem_response`](Self::voice_aem_response)
    /// answers.
    pub(crate) fn answers_voice_aem(&self, command_type: AemCommandType, payload: &[u8]) -> bool {
        let Some(unit) = self.voice.as_ref() else {
            return false;
        };
        match command_type {
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION
            | AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => true,
            AemCommandType::READ_DESCRIPTOR => payload.get(4..).is_some_and(|target| {
                unit.control_index(target).is_some() || self.is_capture(target)
            }),
            AemCommandType::GET_CONTROL | AemCommandType::SET_CONTROL => {
                unit.control_index(payload).is_some()
            }
            AemCommandType::GET_STREAM_FORMAT | AemCommandType::SET_STREAM_FORMAT => {
                self.is_capture(payload)
            }
            _ => false,
        }
    }

    /// The answer to an AEM command for the voice endpoint's controls and
    /// notifications: `aem_response` calls it for those
    /// [`answers_voice_aem`](Self::answers_voice_aem) takes.
    pub(crate) fn voice_aem_response(
        &mut self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        if let Some(answer) = self.capture_aem_answer(command_type, payload) {
            return answer;
        }
        self.voice_aem_answer(command_type, payload)
            .unwrap_or_else(|| (AemStatus::NOT_IMPLEMENTED, payload.to_vec()))
    }

    fn voice_aem_answer(
        &mut self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let unit = self.voice.as_mut()?;
        match command_type {
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION
            | AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                Some((AemStatus::SUCCESS, payload.to_vec()))
            }
            AemCommandType::READ_DESCRIPTOR => {
                let target = payload.get(4..)?;
                let index = unit.control_index(target)?;
                let control = &unit.controls[usize::from(index)];
                let mut response = payload.get(..4)?.to_vec();
                response.extend_from_slice(&control.descriptor(index));
                Some((AemStatus::SUCCESS, response))
            }
            AemCommandType::GET_CONTROL => {
                let index = unit.control_index(payload)?;
                let control = &unit.controls[usize::from(index)];
                let mut response = payload.get(..4)?.to_vec();
                response.extend_from_slice(&control.value_bytes(control.current));
                Some((AemStatus::SUCCESS, response))
            }
            AemCommandType::SET_CONTROL => {
                let index = unit.control_index(payload)?;
                let control = &mut unit.controls[usize::from(index)];
                let mut response = payload.get(..4)?.to_vec();
                let scalar = control.scalar();
                let requested = decode_values(scalar, payload.get(4..).unwrap_or_default())
                    .next()
                    .map(number_value);
                let status = match requested {
                    _ if control.read_only => AemStatus::BAD_ARGUMENTS,
                    Some(value) => {
                        let value = value.clamp(control.minimum, control.maximum);
                        if value != control.current {
                            control.current = value;
                            unit.changed_controls.push(index);
                        }
                        AemStatus::SUCCESS
                    }
                    None => AemStatus::BAD_ARGUMENTS,
                };
                let control = &unit.controls[usize::from(index)];
                response.extend_from_slice(&control.value_bytes(control.current));
                Some((status, response))
            }
            _ => None,
        }
    }

    /// Sees every frame the DUT receives: keeps the controllers that
    /// register for unsolicited notifications, and sends the
    /// notifications of the controls set since the last frame.
    pub(crate) fn handle_voice_frame(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        self.handle_assistant_frame(now, frame, out);
        self.follow_restart();
        let entity = self.entity_id();
        let Some(unit) = self.voice.as_mut() else {
            return;
        };
        if frame.ethertype == ETHERTYPE
            && let Ok(pdu) = AemPdu::decode(&frame.payload)
            && pdu.header.message_type == AecpMessageType::AEM_COMMAND
            && pdu.header.target_entity_id == entity
        {
            let controller = pdu.header.controller_entity_id;
            match pdu.command_type {
                AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                    unit.registered
                        .retain(|(registered, _)| *registered != controller);
                    unit.registered.push((controller, frame.source));
                }
                AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                    unit.registered
                        .retain(|(registered, _)| *registered != controller);
                }
                _ => {}
            }
        }
        let changed = std::mem::take(&mut unit.changed_controls);
        if unit.fault == Some(VoiceFault::SilentControls) {
            return;
        }
        let mut notifications = Vec::new();
        for index in changed {
            let control = &unit.controls[usize::from(index)];
            let mut payload = DescriptorType::CONTROL.0.to_be_bytes().to_vec();
            payload.extend_from_slice(&index.to_be_bytes());
            payload.extend_from_slice(&control.value_bytes(control.current));
            for (controller, mac) in unit.registered.clone() {
                let header = AecpHeader {
                    message_type: AecpMessageType::AEM_RESPONSE,
                    status: AemStatus::SUCCESS.0,
                    target_entity_id: entity,
                    controller_entity_id: controller,
                    sequence_id: unit.next_unsolicited_sequence(),
                };
                notifications.push((mac, header, payload.clone()));
            }
        }
        for (mac, header, payload) in notifications {
            let pdu = AemPdu {
                header,
                unsolicited: true,
                controller_request: false,
                command_type: AemCommandType::SET_CONTROL,
                payload: &payload,
            };
            let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
            if let Ok(length) = pdu.encode(&mut bytes) {
                bytes.truncate(length);
                self.emit(mac, ETHERTYPE, bytes, VOICE_TURNAROUND, None, out);
            }
        }
    }
}

/// A control value as a whole number.
fn number_value(number: Number) -> i64 {
    match number {
        Number::Int(value) => value,
        Number::Uint(value) => i64::try_from(value).unwrap_or(i64::MAX),
        Number::Float(value) => value.round() as i64,
    }
}

/// How soon the simulated assistant contacts an endpoint it finds, and
/// how often it polls its status, normally and with the fault.
const CONTACT_AFTER: Nanos = 50 * MILLISECOND;
const POLL_EVERY: Nanos = 2 * tslan_cert_engine::SECOND;
const FAST_POLL_EVERY: Nanos = 300 * MILLISECOND;

/// A voice endpoint the simulated assistant serves.
#[derive(Debug, Clone)]
struct Served {
    entity: EntityId,
    mac: MacAddress,
    /// When it next sends the endpoint GET_VOICE_STATUS, once it has its
    /// capabilities.
    next_poll: Option<Nanos>,
}

/// The DUT's assistant side: an ATDECC controller that serves every
/// voice endpoint it finds in ADP. It reads the endpoint's capabilities,
/// registers for its unsolicited notifications, and polls its status
/// every 2 s for `erle_db`.
pub(crate) struct Assistant {
    fault: Option<VoiceFault>,
    served: Vec<Served>,
    sequence: u16,
    /// Its commands that wait for a response: sequence ID and command.
    asked: Vec<(u16, VoiceCommand)>,
}

impl Assistant {
    /// The assistant side of a DUT whose PICS says it is an assistant.
    pub(crate) fn for_pics(pics: &Pics, fault: Option<Fault>) -> Option<Self> {
        pics.has_role(Role::Assistant).then(|| Self {
            fault: self::fault(fault),
            served: Vec::new(),
            sequence: 0x5a00,
            asked: Vec::new(),
        })
    }

    fn next_sequence(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
}

impl FaultyDut {
    /// Sends a voice command for STREAM_OUTPUT 0 to an endpoint.
    fn send_assistant_command(
        &mut self,
        endpoint: (EntityId, MacAddress),
        command: VoiceCommand,
        delay: Nanos,
        out: &mut Vec<Emission>,
    ) {
        let controller = self.entity_id();
        let Some(assistant) = self.assistant.as_mut() else {
            return;
        };
        let sequence_id = assistant.next_sequence();
        assistant.asked.push((sequence_id, command));
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: endpoint.0,
            controller_entity_id: controller,
            sequence_id,
        };
        let message = VoiceMessage {
            unsolicited: false,
            command,
            stream_output_index: 0,
            data: &[],
        };
        let bytes = message.encode(&header);
        if !bytes.is_empty() {
            self.emit(endpoint.1, ETHERTYPE, bytes, delay, None, out);
        }
    }

    /// Registers for an endpoint's unsolicited notifications.
    fn send_registration(&mut self, endpoint: (EntityId, MacAddress), out: &mut Vec<Emission>) {
        let controller = self.entity_id();
        let Some(assistant) = self.assistant.as_mut() else {
            return;
        };
        let pdu = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_COMMAND,
                status: 0,
                target_entity_id: endpoint.0,
                controller_entity_id: controller,
                sequence_id: assistant.next_sequence(),
            },
            unsolicited: false,
            controller_request: false,
            command_type: AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION,
            payload: &[],
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2];
        if let Ok(length) = pdu.encode(&mut bytes) {
            bytes.truncate(length);
            self.emit(endpoint.1, ETHERTYPE, bytes, VOICE_TURNAROUND, None, out);
        }
    }

    /// Sees every frame, for the endpoints the assistant finds and the
    /// responses to its commands.
    fn handle_assistant_frame(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let entity = self.entity_id();
        if self.assistant.is_none() || frame.ethertype != ETHERTYPE {
            return;
        }
        let is_adp = frame.payload.first() == Some(&::atdecc::avtp::subtype::ADP);
        if is_adp && let Ok(adpdu) = ::atdecc::Adpdu::decode(&frame.payload) {
            if adpdu.entity_id == entity {
                return;
            }
            let Some(assistant) = self.assistant.as_mut() else {
                return;
            };
            match adpdu.message_type {
                ::atdecc::AdpMessageType::ENTITY_AVAILABLE
                    if adpdu
                        .entity_capabilities
                        .contains(::atdecc::EntityCapabilities::VENDOR_UNIQUE_SUPPORTED)
                        && !assistant
                            .served
                            .iter()
                            .any(|served| served.entity == adpdu.entity_id) =>
                {
                    assistant.served.push(Served {
                        entity: adpdu.entity_id,
                        mac: frame.source,
                        next_poll: None,
                    });
                    self.send_assistant_command(
                        (adpdu.entity_id, frame.source),
                        VoiceCommand::GET_VOICE_CAPABILITIES,
                        CONTACT_AFTER,
                        out,
                    );
                }
                ::atdecc::AdpMessageType::ENTITY_DEPARTING => {
                    assistant
                        .served
                        .retain(|served| served.entity != adpdu.entity_id);
                }
                _ => {}
            }
            return;
        }
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        if pdu.header.message_type != AecpMessageType::VENDOR_UNIQUE_RESPONSE
            || pdu.header.controller_entity_id != entity
        {
            return;
        }
        let Some(assistant) = self.assistant.as_mut() else {
            return;
        };
        let Some(position) = assistant
            .asked
            .iter()
            .position(|(sequence_id, _)| *sequence_id == pdu.header.sequence_id)
        else {
            return;
        };
        let (_, command) = assistant.asked.remove(position);
        let endpoint = pdu.header.target_entity_id;
        let registers = assistant.fault != Some(VoiceFault::NoRegistration);
        let every = if assistant.fault == Some(VoiceFault::FastStatusPolling) {
            FAST_POLL_EVERY
        } else {
            POLL_EVERY
        };
        if command != VoiceCommand::GET_VOICE_CAPABILITIES || pdu.header.status != 0 {
            return;
        }
        let Some(served) = assistant
            .served
            .iter_mut()
            .find(|served| served.entity == endpoint)
        else {
            return;
        };
        if served.next_poll.is_some() {
            return;
        }
        served.next_poll = Some(now + every);
        let target = (served.entity, served.mac);
        if registers {
            self.send_registration(target, out);
        }
    }

    pub(crate) fn assistant_poll_timeout(&self) -> Option<Nanos> {
        let assistant = self.assistant.as_ref()?;
        assistant
            .served
            .iter()
            .filter_map(|served| served.next_poll)
            .min()
    }

    pub(crate) fn handle_assistant_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let Some(assistant) = self.assistant.as_mut() else {
            return;
        };
        let every = if assistant.fault == Some(VoiceFault::FastStatusPolling) {
            FAST_POLL_EVERY
        } else {
            POLL_EVERY
        };
        let mut due = Vec::new();
        for served in &mut assistant.served {
            if let Some(next) = served.next_poll
                && next <= now
            {
                served.next_poll = Some(now + every);
                due.push((served.entity, served.mac));
            }
        }
        for endpoint in due {
            self.send_assistant_command(
                endpoint,
                VoiceCommand::GET_VOICE_STATUS,
                VOICE_TURNAROUND,
                out,
            );
        }
    }
}

// ---------------------------------------------------------------------
// The capture stream

/// How many sample frames each burst of speech, and each pause between
/// them, lasts in the capture stream: 100 ms.
const SPEECH_FRAMES: u64 = 4_800;

/// The speech probability the voice activity byte gives during speech.
const SPEECH_PROBABILITY: u32 = 40;

/// `format` with a `bit_depth` of 24.
fn narrow(format: StreamFormat) -> StreamFormat {
    StreamFormat((format.0 & !(0xff << 32)) | (24 << 32))
}

/// The formats the capture output offers in `class`: AAF in 32-bit
/// integers at 48 kHz and 2 channels, with a `bit_depth` of 24, and of
/// 32 for the voice activity byte (§2.2). The fault adds 8 channels at a
/// `bit_depth` of 24 alone.
fn capture_formats(class: SrClass, fault: Option<VoiceFault>) -> Vec<StreamFormat> {
    let wide = aaf_format(48_000, 2, class_intervals(class));
    let mut formats = vec![narrow(wide), wide];
    if fault == Some(VoiceFault::NoWideCapture) {
        formats.push(narrow(aaf_format(48_000, 8, class_intervals(class))));
    }
    formats
}

/// What the capture stream sends: the voice on channel 1, in bursts of
/// speech, with the voice activity byte at a `bit_depth` of 32 (§3), and
/// the played copy on channel 2; silence while the capture gate is
/// closed (§4.5).
struct CapturePayload {
    format: StreamFormat,
    layout: AafLayout,
    gated: bool,
    fault: Option<VoiceFault>,
}

impl CapturePayload {
    fn new(format: StreamFormat, gated: bool, fault: Option<VoiceFault>) -> Self {
        let layout = AafLayout::of(format).unwrap_or(AafLayout {
            nsr: 0x05,
            sample_rate: 48_000,
            sample_format: 2,
            bit_depth: 32,
            channels: 2,
            samples_per_frame: 6,
        });
        Self {
            format,
            layout,
            gated,
            fault,
        }
    }

    /// The sample of `channel`, counting from 0, in sample frame `number`.
    fn sample(&self, number: u64, channel: u16) -> u32 {
        if self.gated && self.fault != Some(VoiceFault::GateNotSilent) {
            return 0;
        }
        let speaking = (number / SPEECH_FRAMES).is_multiple_of(2);
        let audio: u32 = match (channel, speaking) {
            (0, true) => 0x0012_3456,
            (0, false) => 0x0000_0040,
            _ => 0x0007_6543,
        };
        let byte = if speaking {
            (SPEECH_PROBABILITY << 2) | 0x01
        } else {
            0
        };
        let writes_byte =
            self.layout.bit_depth == 32 || self.fault == Some(VoiceFault::VoiceByteAt24);
        let on_channel = channel == 0 || self.fault == Some(VoiceFault::VoiceByteOnEveryChannel);
        if writes_byte && on_channel {
            (audio << 8) | byte
        } else {
            audio << 8
        }
    }
}

impl StreamPayload for CapturePayload {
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
        let samples_per_frame = u64::from(self.layout.samples_per_frame);
        let channels = self.layout.channels;
        let mut at = AAF_HEADER_LEN;
        for offset in 0..samples_per_frame {
            let number = frame.index * samples_per_frame + offset;
            for channel in 0..channels {
                let sample = self.sample(number, channel);
                if let Some(octets) = avtpdu.get_mut(at..at + 4) {
                    octets.copy_from_slice(&sample.to_be_bytes());
                }
                at += 4;
            }
        }
        avtpdu
    }
}

/// The capture output's payload, for a voice endpoint.
fn capture_payload(
    pics: &Pics,
    output: &StreamPortPics,
    index: u16,
    fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    if !pics.has_role(Role::VoiceEndpoint) || index != pics.voice.capture_output {
        return None;
    }
    let fault = self::fault(fault);
    let formats = capture_formats(output.sr_class(), fault);
    let format = formats.get(1).or(formats.first()).copied()?;
    Some(Box::new(CapturePayload::new(format, false, fault)))
}

/// The voice endpoint's stream payloads, which `payload_builders` lists.
pub(crate) const PAYLOADS: &[PayloadBuilder] = &[capture_payload];

/// A STREAM_OUTPUT descriptor (IEEE 1722.1-2021, 7.2.6) listing
/// `formats`.
fn stream_output_descriptor(
    index: u16,
    class: SrClass,
    current: StreamFormat,
    formats: &[StreamFormat],
) -> Vec<u8> {
    const FORMATS_OFFSET: usize = 132;
    let mut bytes = vec![0; FORMATS_OFFSET + 8 * formats.len()];
    bytes[0..2].copy_from_slice(&DescriptorType::STREAM_OUTPUT.0.to_be_bytes());
    bytes[2..4].copy_from_slice(&index.to_be_bytes());
    let name = b"voice capture";
    bytes[4..4 + name.len()].copy_from_slice(name);
    bytes[68..70].copy_from_slice(&0xffffu16.to_be_bytes());
    let flags = match class {
        SrClass::B => StreamFlags::CLASS_B,
        _ => StreamFlags::CLASS_A,
    };
    bytes[72..74].copy_from_slice(&flags.0.to_be_bytes());
    bytes[74..82].copy_from_slice(&current.0.to_be_bytes());
    bytes[82..84].copy_from_slice(&(FORMATS_OFFSET as u16).to_be_bytes());
    bytes[84..86].copy_from_slice(&(formats.len() as u16).to_be_bytes());
    bytes[128..132].copy_from_slice(&2_000_000u32.to_be_bytes());
    for (slot, format) in formats.iter().enumerate() {
        let at = FORMATS_OFFSET + 8 * slot;
        bytes[at..at + 8].copy_from_slice(&format.0.to_be_bytes());
    }
    bytes
}

impl FaultyDut {
    /// Whether a descriptor type and index, the first four octets of
    /// `target`, name the capture STREAM_OUTPUT of its voice unit.
    fn is_capture(&self, target: &[u8]) -> bool {
        let [type_high, type_low, index_high, index_low, ..] = *target else {
            return false;
        };
        self.voice.is_some()
            && DescriptorType(u16::from_be_bytes([type_high, type_low]))
                == DescriptorType::STREAM_OUTPUT
            && u16::from_be_bytes([index_high, index_low]) == self.pics.voice.capture_output
    }

    /// The answer to READ_DESCRIPTOR, GET_STREAM_FORMAT or
    /// SET_STREAM_FORMAT for the capture output, which offers two bit
    /// depths; `None` for any other command.
    fn capture_aem_answer(
        &mut self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> Option<(AemStatus, Vec<u8>)> {
        let target = if command_type == AemCommandType::READ_DESCRIPTOR {
            payload.get(4..)?
        } else {
            payload
        };
        if !self.is_capture(target) {
            return None;
        }
        let unit = self.voice.as_ref()?;
        let fault = unit.fault;
        let gated = unit.state.state_flags & state::GATE_CAPTURE != 0;
        let index = self.pics.voice.capture_output;
        let output = self.srp.outputs.get_mut(usize::from(index))?;
        let current = output.payload.format();
        let formats = capture_formats(output.class, fault);
        let mut response = payload.get(..4)?.to_vec();
        match command_type {
            AemCommandType::READ_DESCRIPTOR => {
                response.extend_from_slice(&stream_output_descriptor(
                    index,
                    output.class,
                    current,
                    &formats,
                ));
                Some((AemStatus::SUCCESS, response))
            }
            AemCommandType::GET_STREAM_FORMAT => {
                response.extend_from_slice(&current.0.to_be_bytes());
                Some((AemStatus::SUCCESS, response))
            }
            AemCommandType::SET_STREAM_FORMAT => {
                let asked = payload
                    .get(4..12)
                    .and_then(|octets| octets.try_into().ok())
                    .map(|octets| StreamFormat(u64::from_be_bytes(octets)));
                match asked.filter(|asked| formats.contains(asked)) {
                    Some(format) => {
                        output.payload = Box::new(CapturePayload::new(format, gated, fault));
                        response.extend_from_slice(&format.0.to_be_bytes());
                        Some((AemStatus::SUCCESS, response))
                    }
                    None => {
                        response.extend_from_slice(&current.0.to_be_bytes());
                        Some((AemStatus::BAD_ARGUMENTS, response))
                    }
                }
            }
            _ => None,
        }
    }

    /// Makes the capture stream follow the capture gate.
    fn apply_capture_gate(&mut self) {
        let Some(unit) = self.voice.as_ref() else {
            return;
        };
        let gated = unit.state.state_flags & state::GATE_CAPTURE != 0;
        let fault = unit.fault;
        let index = usize::from(self.pics.voice.capture_output);
        if let Some(output) = self.srp.outputs.get_mut(index) {
            let format = output.payload.format();
            output.payload = Box::new(CapturePayload::new(format, gated, fault));
        }
    }

    /// Drops the voice unit's state after a restart: both gates open,
    /// nothing ducked, the indicator idle (§4.5). The fault keeps it.
    fn follow_restart(&mut self) {
        let restarts = self.srp.restarts;
        let Some(unit) = self.voice.as_mut() else {
            return;
        };
        if unit.seen_restarts == restarts {
            return;
        }
        unit.seen_restarts = restarts;
        if unit.fault != Some(VoiceFault::GateSurvivesRestart) {
            unit.state = State::default();
        }
        self.apply_capture_gate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_pics_file_is_the_simulated_voice_endpoint() {
        let file = Pics::from_toml(include_str!("../pics/voice.toml")).expect("a PICS file");
        assert_eq!(file, voice_endpoint_pics());
    }

    #[test]
    fn the_sample_pics_file_is_the_simulated_assistant() {
        let file = Pics::from_toml(include_str!("../pics/assistant.toml")).expect("a PICS file");
        assert_eq!(file, assistant_pics());
    }
}
