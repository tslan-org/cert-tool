//! The Voice Assistant protocol (Voice Assistant Profile, §4): AECP
//! vendor unique messages under the MA-S `8C-1F-64-36-C`, sub-protocol
//! `0x007`, that carry a voice unit's capabilities, its state, the events
//! it detects and the assistant's commands.
//!
//! Every command and response starts, after the protocol ID, with the
//! same fields:
//!
//! | Offset | Length | Field |
//! |--------|--------|-------|
//! | 0 | 2 | `u` (bit 15), `command_type` (bits 14 to 0) |
//! | 2 | 2 | `stream_output_index`, the voice unit's capture stream |
//!
//! then the command's own fields: [`Capabilities`], [`Status`],
//! [`State`] or [`Event`].
//!
//! The module also has the tester's small AECP toolkit, which the voice
//! and the call tests share: a [`Controller`] that sends an AEM or vendor
//! unique command under any controller entity ID and gathers its answers
//! with their times, and [`listen`], which gathers what the DUT sends
//! unasked.

use atdecc::{AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, EntityId};

use crate::atdecc::{ETHERTYPE, Entity};
use crate::{Frame, Harness, HarnessError, MILLISECOND, Nanos, PortIndex, Received};

/// The voice protocol's ID: the MA-S `8C-1F-64-36-C` and sub-protocol
/// `0x007`.
pub const PROTOCOL_ID: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x07];

/// Octets of the common fields: the command type and the stream output.
pub const COMMON_LEN: usize = 4;

/// How long an endpoint has to answer a command, or to send IN_PROGRESS
/// (§4.2).
pub const RESPONSE_TIME: Nanos = 240 * MILLISECOND;

/// The playout delay control's control type (§5).
pub const PLAYOUT_DELAY_CONTROL_TYPE: u64 = 0x8c1f_6436_c100_0001;

/// `played_copy_offset` when the offset is not fixed (§4.3).
pub const PLAYED_COPY_NOT_FIXED: i16 = 0x7fff;

/// A capabilities' control index that says there is no such control.
pub const NO_CONTROL: u16 = 0xffff;

/// The highest indicator state defined (§4.5): attention.
pub const INDICATOR_MAX: u8 = 5;

/// A voice protocol command type (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VoiceCommand(pub u16);

impl VoiceCommand {
    /// What the voice unit can do (§4.3).
    pub const GET_VOICE_CAPABILITIES: Self = Self(0x0000);
    /// The voice unit's state (§4.4).
    pub const GET_VOICE_STATUS: Self = Self(0x0001);
    /// Sets its gates, ducking and indicator (§4.5).
    pub const SET_VOICE_STATE: Self = Self(0x0002);
    /// Its last event (§4.6).
    pub const VOICE_EVENT: Self = Self(0x0003);

    /// The four commands the profile defines.
    pub const ALL: [Self; 4] = [
        Self::GET_VOICE_CAPABILITIES,
        Self::GET_VOICE_STATUS,
        Self::SET_VOICE_STATE,
        Self::VOICE_EVENT,
    ];

    /// Its name, for messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::GET_VOICE_CAPABILITIES => "GET_VOICE_CAPABILITIES",
            Self::GET_VOICE_STATUS => "GET_VOICE_STATUS",
            Self::SET_VOICE_STATE => "SET_VOICE_STATE",
            Self::VOICE_EVENT => "VOICE_EVENT",
            _ => "an unknown voice command",
        }
    }
}

/// The capability flags of GET_VOICE_CAPABILITIES (§4.3).
pub mod capability {
    /// It writes the voice activity byte.
    pub const AUX: u16 = 1 << 0;
    /// It detects double talk.
    pub const DOUBLE_TALK: u16 = 1 << 1;
    /// It reports a speech probability.
    pub const SPEECH_PROBABILITY: u16 = 1 << 2;
    /// It cancels echo.
    pub const AEC: u16 = 1 << 3;
    /// It suppresses noise.
    pub const NOISE_SUPPRESSION: u16 = 1 << 4;
    /// It detects a wake word.
    pub const WAKE_WORD: u16 = 1 << 5;
    /// It has a button.
    pub const BUTTON: u16 = 1 << 6;
    /// It has an indicator the assistant sets.
    pub const INDICATOR: u16 = 1 << 7;
    /// It carries a played channel.
    pub const PLAYED_COPY: u16 = 1 << 8;
    /// Its played copy is taken before its volume.
    pub const COPY_BEFORE_VOLUME: u16 = 1 << 9;
    /// Its played copy leaves out what it plays locally.
    pub const COPY_EXCLUDES_LOCAL: u16 = 1 << 10;
    /// It plays sound of its own.
    pub const LOCAL_PLAYBACK: u16 = 1 << 11;
    /// Reserved for a later revision: 0.
    pub const MIX: u16 = 1 << 12;
    /// The bits an endpoint may set.
    pub const DEFINED: u16 = 0x0fff;
}

/// The kinds of capture channel (§2.2).
pub mod channel_kind {
    /// A channel that carries nothing.
    pub const UNUSED: u8 = 0;
    /// The voice, on channel 1.
    pub const VOICE: u8 = 1;
    /// One microphone.
    pub const MICROPHONE: u8 = 2;
    /// One beam of the microphones.
    pub const BEAM: u8 = 3;
    /// A copy of what it plays.
    pub const PLAYED: u8 = 4;
}

/// The state flags of SET_VOICE_STATE and GET_VOICE_STATUS (§4.4, §4.5).
pub mod state {
    /// The capture stream carries silence.
    pub const GATE_CAPTURE: u8 = 1 << 0;
    /// The playback stream is not played.
    pub const GATE_PLAYBACK: u8 = 1 << 1;
    /// Its own sound is ducked.
    pub const DUCK_LOCAL: u8 = 1 << 2;
    /// Its own sound is stopped.
    pub const STOP_LOCAL: u8 = 1 << 3;
    /// The flags SET_VOICE_STATE sets; the others are reserved there.
    pub const SETTABLE: u8 = 0x0f;
    /// It is playing sound of its own.
    pub const LOCAL_PLAYING: u8 = 1 << 4;
    /// Its microphones are muted.
    pub const MIC_MUTED: u8 = 1 << 5;
    /// Its capture stream runs.
    pub const CAPTURE_RUNNING: u8 = 1 << 6;
    /// Its playback stream runs.
    pub const PLAYBACK_RUNNING: u8 = 1 << 7;
}

/// Reads a big-endian u16 at `at`, 0 past the end.
fn read_u16(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2)
        .map_or(0, |octets| u16::from_be_bytes([octets[0], octets[1]]))
}

/// Reads a big-endian u32 at `at`, 0 past the end.
fn read_u32(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |octets| {
        u32::from_be_bytes([octets[0], octets[1], octets[2], octets[3]])
    })
}

/// Reads a big-endian u64 at `at`, 0 past the end.
fn read_u64(data: &[u8], at: usize) -> u64 {
    let mut octets = [0; 8];
    if let Some(source) = data.get(at..at + 8) {
        octets.copy_from_slice(source);
    }
    u64::from_be_bytes(octets)
}

/// Why a voice message could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceError {
    /// Another protocol's vendor unique message.
    WrongProtocol,
    /// Shorter than its fields: how many octets it needs, and has.
    Short { needed: usize, available: usize },
}

impl core::fmt::Display for VoiceError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::WrongProtocol => formatter.write_str("not a voice protocol message"),
            Self::Short { needed, available } => write!(
                formatter,
                "{available} octets where the message needs {needed}"
            ),
        }
    }
}

impl std::error::Error for VoiceError {}

fn need(data: &[u8], needed: usize) -> Result<(), VoiceError> {
    if data.len() < needed {
        return Err(VoiceError::Short {
            needed,
            available: data.len(),
        });
    }
    Ok(())
}

/// A voice message: the common fields, and the octets after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceMessage<'a> {
    pub unsolicited: bool,
    pub command: VoiceCommand,
    pub stream_output_index: u16,
    /// The fields after the common ones.
    pub data: &'a [u8],
}

impl<'a> VoiceMessage<'a> {
    /// The voice message in a vendor unique payload: the octets after the
    /// protocol ID, given the protocol ID.
    pub fn decode(protocol_id: [u8; 6], payload: &'a [u8]) -> Result<Self, VoiceError> {
        if protocol_id != PROTOCOL_ID {
            return Err(VoiceError::WrongProtocol);
        }
        need(payload, COMMON_LEN)?;
        let word = read_u16(payload, 0);
        Ok(Self {
            unsolicited: word & 0x8000 != 0,
            command: VoiceCommand(word & 0x7fff),
            stream_output_index: read_u16(payload, 2),
            data: &payload[COMMON_LEN..],
        })
    }

    /// The vendor unique payload: the common fields and the data, without
    /// the protocol ID.
    pub fn payload(&self) -> Vec<u8> {
        let word = (self.command.0 & 0x7fff) | if self.unsolicited { 0x8000 } else { 0 };
        let mut payload = Vec::with_capacity(COMMON_LEN + self.data.len());
        payload.extend_from_slice(&word.to_be_bytes());
        payload.extend_from_slice(&self.stream_output_index.to_be_bytes());
        payload.extend_from_slice(self.data);
        payload
    }

    /// The whole AECPDU, with `header` and the protocol ID.
    pub fn encode(&self, header: &AecpHeader) -> Vec<u8> {
        let payload = self.payload();
        let mut out = vec![0; AecpHeader::LEN + PROTOCOL_ID.len() + payload.len()];
        match header.encode(&[&PROTOCOL_ID, &payload], &mut out) {
            Ok(length) => {
                out.truncate(length);
                out
            }
            Err(_) => Vec::new(),
        }
    }
}

/// One capture channel's entry in the capabilities (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChannelEntry {
    pub kind: u8,
    /// The microphone's or beam's number, from 0.
    pub number: u8,
    pub x_mm: i16,
    pub y_mm: i16,
    pub z_mm: i16,
}

impl ChannelEntry {
    /// The octets an entry takes.
    pub const LEN: usize = 8;
}

/// The CONTROL descriptors a voice unit names in its capabilities, each
/// [`NO_CONTROL`] when there is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceControls {
    pub volume: u16,
    pub mic_gain: u16,
    pub aec: u16,
    pub noise_suppression: u16,
    pub wake_word: u16,
    pub duck: u16,
}

impl Default for VoiceControls {
    fn default() -> Self {
        Self {
            volume: NO_CONTROL,
            mic_gain: NO_CONTROL,
            aec: NO_CONTROL,
            noise_suppression: NO_CONTROL,
            wake_word: NO_CONTROL,
            duck: NO_CONTROL,
        }
    }
}

/// What a setting's control is: a gain in dB or an on and off switch
/// (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// A GAIN control, in dB.
    Gain,
    /// An ENABLE control, LINEAR_UINT8: 0 off, 255 on.
    Enable,
}

impl VoiceControls {
    /// Each setting's name, its control index and the kind of control it
    /// must be, in the order the capabilities list them.
    pub fn settings(&self) -> [(&'static str, u16, SettingKind); 6] {
        [
            ("speaker volume", self.volume, SettingKind::Gain),
            ("microphone gain", self.mic_gain, SettingKind::Gain),
            ("echo cancellation", self.aec, SettingKind::Enable),
            (
                "noise suppression",
                self.noise_suppression,
                SettingKind::Enable,
            ),
            ("wake word detection", self.wake_word, SettingKind::Enable),
            ("ducking level", self.duck, SettingKind::Gain),
        ]
    }
}

/// GET_VOICE_CAPABILITIES's response fields (§4.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub protocol_version: u8,
    /// `channel_count` as the response states it; the entries are in
    /// `channels`.
    pub channel_count: u8,
    pub flags: u16,
    pub stream_input_index: u16,
    pub played_copy_offset: i16,
    pub capture_delay_ns: u32,
    pub playback_delay_ns: u32,
    pub controls: VoiceControls,
    pub channels: Vec<ChannelEntry>,
}

impl Capabilities {
    /// Octets before the channel entries.
    pub const FIXED_LEN: usize = 28;

    /// Reads the fields after the common ones.
    pub fn decode(data: &[u8]) -> Result<Self, VoiceError> {
        need(data, Self::FIXED_LEN)?;
        let channel_count = data[1];
        need(
            data,
            Self::FIXED_LEN + usize::from(channel_count) * ChannelEntry::LEN,
        )?;
        let channels = (0..usize::from(channel_count))
            .map(|channel| {
                let at = Self::FIXED_LEN + channel * ChannelEntry::LEN;
                ChannelEntry {
                    kind: data[at],
                    number: data[at + 1],
                    x_mm: read_u16(data, at + 2) as i16,
                    y_mm: read_u16(data, at + 4) as i16,
                    z_mm: read_u16(data, at + 6) as i16,
                }
            })
            .collect();
        Ok(Self {
            protocol_version: data[0],
            channel_count,
            flags: read_u16(data, 2),
            stream_input_index: read_u16(data, 4),
            played_copy_offset: read_u16(data, 6) as i16,
            capture_delay_ns: read_u32(data, 8),
            playback_delay_ns: read_u32(data, 12),
            controls: VoiceControls {
                volume: read_u16(data, 16),
                mic_gain: read_u16(data, 18),
                aec: read_u16(data, 20),
                noise_suppression: read_u16(data, 22),
                wake_word: read_u16(data, 24),
                duck: read_u16(data, 26),
            },
            channels,
        })
    }

    /// Writes the fields after the common ones.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(Self::FIXED_LEN + self.channels.len() * 8);
        data.push(self.protocol_version);
        data.push(self.channel_count);
        data.extend_from_slice(&self.flags.to_be_bytes());
        data.extend_from_slice(&self.stream_input_index.to_be_bytes());
        data.extend_from_slice(&self.played_copy_offset.to_be_bytes());
        data.extend_from_slice(&self.capture_delay_ns.to_be_bytes());
        data.extend_from_slice(&self.playback_delay_ns.to_be_bytes());
        let controls = self.controls;
        for index in [
            controls.volume,
            controls.mic_gain,
            controls.aec,
            controls.noise_suppression,
            controls.wake_word,
            controls.duck,
        ] {
            data.extend_from_slice(&index.to_be_bytes());
        }
        for channel in &self.channels {
            data.push(channel.kind);
            data.push(channel.number);
            data.extend_from_slice(&channel.x_mm.to_be_bytes());
            data.extend_from_slice(&channel.y_mm.to_be_bytes());
            data.extend_from_slice(&channel.z_mm.to_be_bytes());
        }
        data
    }

    /// Whether a flag of [`capability`] is set.
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}

/// GET_VOICE_STATUS's response fields (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    pub state_flags: u8,
    pub indicator: u8,
    /// The echo return loss enhancement in dB, -128 when unknown.
    pub erle_db: i8,
    pub last_event_sequence: u16,
    pub playout_adjust_us: i32,
}

impl Status {
    /// The octets its fields take.
    pub const LEN: usize = 16 - COMMON_LEN;

    pub fn decode(data: &[u8]) -> Result<Self, VoiceError> {
        need(data, Self::LEN)?;
        Ok(Self {
            state_flags: data[0],
            indicator: data[1],
            erle_db: data[2] as i8,
            last_event_sequence: read_u16(data, 4),
            playout_adjust_us: read_u32(data, 8) as i32,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0; Self::LEN];
        data[0] = self.state_flags;
        data[1] = self.indicator;
        data[2] = self.erle_db as u8;
        data[4..6].copy_from_slice(&self.last_event_sequence.to_be_bytes());
        data[8..12].copy_from_slice(&self.playout_adjust_us.to_be_bytes());
        data
    }
}

/// SET_VOICE_STATE's fields, in the command and its response (§4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    pub state_flags: u8,
    pub indicator: u8,
}

impl State {
    /// The octets its fields take.
    pub const LEN: usize = 8 - COMMON_LEN;

    pub fn decode(data: &[u8]) -> Result<Self, VoiceError> {
        need(data, Self::LEN)?;
        Ok(Self {
            state_flags: data[0],
            indicator: data[1],
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        vec![self.state_flags, self.indicator, 0, 0]
    }
}

/// VOICE_EVENT's response fields (§4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Event {
    pub event_sequence: u16,
    /// 0 none, 1 WAKE_WORD, 2 BUTTON_DOWN, 3 BUTTON_UP,
    /// 4 LOCAL_PLAYBACK_START, 5 LOCAL_PLAYBACK_STOP, 6 MIC_MUTED,
    /// 7 MIC_UNMUTED.
    pub event_type: u8,
    pub event_detail: u8,
    pub event_time: u64,
    pub event_span_ns: u32,
}

impl Event {
    /// The octets its fields take.
    pub const LEN: usize = 24 - COMMON_LEN;
    /// The highest event type defined.
    pub const TYPE_MAX: u8 = 7;

    pub fn decode(data: &[u8]) -> Result<Self, VoiceError> {
        need(data, Self::LEN)?;
        Ok(Self {
            event_sequence: read_u16(data, 0),
            event_type: data[2],
            event_detail: data[3],
            event_time: read_u64(data, 4),
            event_span_ns: read_u32(data, 12),
        })
    }

    /// The `event_sequence` of the event after one numbered `previous`
    /// (§4.6): one more, starting at 1 after 0 (no event yet) and wrapping
    /// from `0xFFFF` to 1.
    pub fn next_sequence(previous: u16) -> u16 {
        previous.checked_add(1).unwrap_or(1)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0; Self::LEN];
        data[0..2].copy_from_slice(&self.event_sequence.to_be_bytes());
        data[2] = self.event_type;
        data[3] = self.event_detail;
        data[4..12].copy_from_slice(&self.event_time.to_be_bytes());
        data[12..16].copy_from_slice(&self.event_span_ns.to_be_bytes());
        data
    }
}

/// The event types of VOICE_EVENT (§4.6).
pub mod event_type {
    /// No event yet.
    pub const NONE: u8 = 0;
    pub const WAKE_WORD: u8 = 1;
    pub const BUTTON_DOWN: u8 = 2;
    pub const BUTTON_UP: u8 = 3;
    pub const LOCAL_PLAYBACK_START: u8 = 4;
    pub const LOCAL_PLAYBACK_STOP: u8 = 5;
    pub const MIC_MUTED: u8 = 6;
    pub const MIC_UNMUTED: u8 = 7;

    /// The name of an event type, for messages.
    pub fn name(event_type: u8) -> String {
        match event_type {
            NONE => "no event".to_owned(),
            WAKE_WORD => "WAKE_WORD".to_owned(),
            BUTTON_DOWN => "BUTTON_DOWN".to_owned(),
            BUTTON_UP => "BUTTON_UP".to_owned(),
            LOCAL_PLAYBACK_START => "LOCAL_PLAYBACK_START".to_owned(),
            LOCAL_PLAYBACK_STOP => "LOCAL_PLAYBACK_STOP".to_owned(),
            MIC_MUTED => "MIC_MUTED".to_owned(),
            MIC_UNMUTED => "MIC_UNMUTED".to_owned(),
            other => format!("reserved type {other}"),
        }
    }
}

/// One answer to a command: its time, its AECP header and status, and
/// what follows the command type (AEM) or the protocol ID (vendor
/// unique).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub time: Nanos,
    pub header: AecpHeader,
    pub payload: Vec<u8>,
}

impl Answer {
    /// Its status.
    pub fn status(&self) -> u8 {
        self.header.status
    }

    /// The status's name, as IEEE 1722.1-2021 Table 7-141 gives it.
    pub fn status_name(&self) -> String {
        status_name(self.header.status)
    }
}

/// A status's name, as IEEE 1722.1-2021 Table 7-141 gives it, or its
/// number.
pub fn status_name(status: u8) -> String {
    AemStatus(status)
        .name()
        .map_or_else(|| format!("status {status}"), str::to_owned)
}

/// A command and its answers: IN_PROGRESS ones, then the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// The time the command left.
    pub sent: Nanos,
    pub answers: Vec<Answer>,
}

impl Exchange {
    /// The answer that ends the exchange: the last, unless it is
    /// IN_PROGRESS.
    pub fn last(&self) -> Option<&Answer> {
        self.answers
            .last()
            .filter(|answer| answer.status() != AemStatus::IN_PROGRESS.0)
    }

    /// The longest the tester waited, from the command to its first
    /// answer or from one answer to the next.
    pub fn longest_wait(&self) -> Option<Nanos> {
        let mut previous = self.sent;
        let mut longest = None;
        for answer in &self.answers {
            let wait = answer.time - previous;
            longest = Some(longest.map_or(wait, |longest: Nanos| longest.max(wait)));
            previous = answer.time;
        }
        longest
    }

    /// The time from the command to its last answer.
    pub fn turnaround(&self) -> Option<Nanos> {
        self.last().map(|answer| answer.time - self.sent)
    }
}

/// A controller on the tester's side, under an entity ID of the test's
/// choosing, that sends AEM and vendor unique commands to the DUT's
/// entity one at a time.
#[derive(Debug, Clone)]
pub struct Controller {
    pub id: EntityId,
    sequence: u16,
}

/// What a command waits for among the frames that arrive.
enum Expect {
    Aem(AemCommandType),
    VendorUnique([u8; 6]),
}

impl Controller {
    /// A controller with this entity ID, whose first command has sequence
    /// ID `first_sequence`.
    pub fn new(id: EntityId, first_sequence: u16) -> Self {
        Self {
            id,
            sequence: first_sequence.wrapping_sub(1),
        }
    }

    fn next_sequence(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    fn header(&mut self, message_type: AecpMessageType, entity: &Entity) -> AecpHeader {
        AecpHeader {
            message_type,
            status: 0,
            target_entity_id: entity.id,
            controller_entity_id: self.id,
            sequence_id: self.next_sequence(),
        }
    }

    /// Sends an AEM command to `entity`, once, and gathers its answers:
    /// each waited for `wait` after the command or the IN_PROGRESS before.
    pub fn aem(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        entity: &Entity,
        command_type: AemCommandType,
        payload: &[u8],
        wait: Nanos,
    ) -> Result<Exchange, HarnessError> {
        let header = self.header(AecpMessageType::AEM_COMMAND, entity);
        let pdu = AemPdu {
            header,
            unsolicited: false,
            controller_request: false,
            command_type,
            payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
        let length = pdu.encode(&mut bytes).map_err(|error| {
            HarnessError::Io(format!("an AEM command that does not encode: {error:?}"))
        })?;
        bytes.truncate(length);
        self.exchange(
            harness,
            port,
            entity,
            header,
            bytes,
            Expect::Aem(command_type),
            wait,
        )
    }

    /// Sends a vendor unique command of `protocol_id` to `entity`, once,
    /// and gathers its answers as [`aem`](Self::aem) does. `payload` is
    /// what follows the protocol ID. A response whose payload starts with
    /// the `u` bit set, as the voice protocol's unsolicited ones do, is
    /// not an answer.
    pub fn vendor_unique(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        entity: &Entity,
        protocol_id: [u8; 6],
        payload: &[u8],
        wait: Nanos,
    ) -> Result<Exchange, HarnessError> {
        let header = self.header(AecpMessageType::VENDOR_UNIQUE_COMMAND, entity);
        let mut bytes = vec![0; AecpHeader::LEN + protocol_id.len() + payload.len()];
        let length = header
            .encode(&[&protocol_id, payload], &mut bytes)
            .map_err(|error| {
                HarnessError::Io(format!("a command that does not encode: {error:?}"))
            })?;
        bytes.truncate(length);
        self.exchange(
            harness,
            port,
            entity,
            header,
            bytes,
            Expect::VendorUnique(protocol_id),
            wait,
        )
    }

    /// Sends a voice command for the voice unit `stream_output_index`.
    #[allow(clippy::too_many_arguments, reason = "a voice command's parts")]
    pub fn voice(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        entity: &Entity,
        command: VoiceCommand,
        stream_output_index: u16,
        data: &[u8],
        wait: Nanos,
    ) -> Result<Exchange, HarnessError> {
        let message = VoiceMessage {
            unsolicited: false,
            command,
            stream_output_index,
            data,
        };
        self.vendor_unique(harness, port, entity, PROTOCOL_ID, &message.payload(), wait)
    }

    #[allow(clippy::too_many_arguments, reason = "one exchange's parts")]
    fn exchange(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        entity: &Entity,
        header: AecpHeader,
        bytes: Vec<u8>,
        expect: Expect,
        wait: Nanos,
    ) -> Result<Exchange, HarnessError> {
        let source = harness.mac(port);
        let sent = harness.send(
            port,
            &Frame {
                destination: entity.mac,
                source,
                ethertype: ETHERTYPE,
                payload: bytes,
            },
        )?;
        let mut exchange = Exchange {
            sent,
            answers: Vec::new(),
        };
        let mut others = Vec::new();
        let mut deadline = harness.now() + wait;
        while let Some((from, received)) = harness.receive(deadline)? {
            let answer = (from == port)
                .then(|| answer_to(&received, &header, &expect))
                .flatten();
            let Some(answer) = answer else {
                others.push((from, received));
                continue;
            };
            let in_progress = answer.status() == AemStatus::IN_PROGRESS.0;
            exchange.answers.push(answer);
            if !in_progress {
                break;
            }
            deadline = harness.now() + wait;
        }
        harness.give_back(others);
        Ok(exchange)
    }
}

/// The answer a frame carries to the command with `header`, if it does.
fn answer_to(received: &Received, header: &AecpHeader, expect: &Expect) -> Option<Answer> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let (response, body) = AecpHeader::decode(&received.frame.payload).ok()?;
    let ours = response.target_entity_id == header.target_entity_id
        && response.controller_entity_id == header.controller_entity_id
        && response.sequence_id == header.sequence_id;
    if !ours {
        return None;
    }
    let payload = match expect {
        Expect::Aem(command_type) => {
            let pdu = AemPdu::decode(&received.frame.payload).ok()?;
            let matches = pdu.header.message_type == AecpMessageType::AEM_RESPONSE
                && !pdu.unsolicited
                && pdu.command_type == *command_type;
            matches.then(|| pdu.payload.to_vec())?
        }
        Expect::VendorUnique(protocol_id) => {
            let matches = response.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE
                && body.get(..6) == Some(protocol_id.as_slice())
                && body.get(6).is_none_or(|first| first & 0x80 == 0);
            matches.then(|| body[6..].to_vec())?
        }
    };
    Some(Answer {
        time: received.time,
        header: response,
        payload,
    })
}

/// Receives until `deadline`, keeping the frames from `port` that `keep`
/// accepts and dropping every other.
pub fn listen(
    harness: &mut dyn Harness,
    port: PortIndex,
    deadline: Nanos,
    keep: &mut dyn FnMut(&Received) -> bool,
) -> Result<Vec<Received>, HarnessError> {
    let mut kept = Vec::new();
    while let Some((from, received)) = harness.receive(deadline)? {
        if from == port && keep(&received) {
            kept.push(received);
        }
    }
    Ok(kept)
}

/// The voice message an unsolicited response carries, with the
/// controller it was sent to, if the frame is one.
pub fn unsolicited_voice(received: &Received) -> Option<(EntityId, VoiceCommand, Vec<u8>)> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let pdu = atdecc::VendorUniquePdu::decode(&received.frame.payload).ok()?;
    if pdu.header.message_type != AecpMessageType::VENDOR_UNIQUE_RESPONSE {
        return None;
    }
    let message = VoiceMessage::decode(pdu.protocol_id, pdu.payload).ok()?;
    message.unsolicited.then(|| {
        (
            pdu.header.controller_entity_id,
            message.command,
            message.data.to_vec(),
        )
    })
}

/// The command type, controller and payload of an unsolicited AEM
/// response, if the frame is one.
pub fn unsolicited_aem(received: &Received) -> Option<(EntityId, AemCommandType, Vec<u8>)> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let pdu = AemPdu::decode(&received.frame.payload).ok()?;
    (pdu.header.message_type == AecpMessageType::AEM_RESPONSE && pdu.unsolicited).then(|| {
        (
            pdu.header.controller_entity_id,
            pdu.command_type,
            pdu.payload.to_vec(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_keep_their_fields() {
        let capabilities = Capabilities {
            protocol_version: 1,
            channel_count: 2,
            flags: capability::AUX | capability::PLAYED_COPY,
            stream_input_index: 3,
            played_copy_offset: -12,
            capture_delay_ns: 1_250_000,
            playback_delay_ns: 2_000_000,
            controls: VoiceControls {
                volume: 0,
                duck: 5,
                ..VoiceControls::default()
            },
            channels: vec![
                ChannelEntry {
                    kind: channel_kind::VOICE,
                    ..ChannelEntry::default()
                },
                ChannelEntry {
                    kind: channel_kind::MICROPHONE,
                    number: 0,
                    x_mm: 40,
                    y_mm: -20,
                    z_mm: 5,
                },
            ],
        };
        let data = capabilities.encode();
        assert_eq!(data.len(), 28 + 16);
        assert_eq!(&data[16..18], &[0, 0]);
        assert_eq!(&data[18..20], &[0xff, 0xff]);
        assert_eq!(Capabilities::decode(&data), Ok(capabilities));
        assert!(matches!(
            Capabilities::decode(&data[..40]),
            Err(VoiceError::Short { needed: 44, .. })
        ));
    }

    #[test]
    fn a_message_keeps_its_common_fields() {
        let status = Status {
            state_flags: state::GATE_CAPTURE | state::CAPTURE_RUNNING,
            indicator: 3,
            erle_db: -128,
            last_event_sequence: 7,
            playout_adjust_us: -1500,
        };
        let data = status.encode();
        let message = VoiceMessage {
            unsolicited: true,
            command: VoiceCommand::GET_VOICE_STATUS,
            stream_output_index: 2,
            data: &data,
        };
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            status: 0,
            target_entity_id: EntityId(1),
            controller_entity_id: EntityId(2),
            sequence_id: 3,
        };
        let bytes = message.encode(&header);
        let pdu = atdecc::VendorUniquePdu::decode(&bytes).expect("a vendor unique PDU");
        assert_eq!(pdu.protocol_id, [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x07]);
        assert_eq!(&pdu.payload[..4], &[0x80, 0x01, 0x00, 0x02]);
        let decoded = VoiceMessage::decode(pdu.protocol_id, pdu.payload).expect("a voice message");
        assert_eq!(decoded, message);
        assert_eq!(Status::decode(decoded.data), Ok(status));
        assert_eq!(
            VoiceMessage::decode([0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x09], pdu.payload),
            Err(VoiceError::WrongProtocol)
        );
    }

    #[test]
    fn state_and_event_keep_their_fields() {
        let state = State {
            state_flags: state::GATE_PLAYBACK,
            indicator: 1,
        };
        assert_eq!(State::decode(&state.encode()), Ok(state));
        let event = Event {
            event_sequence: 0xffff,
            event_type: 1,
            event_detail: 2,
            event_time: 1_000_000_123,
            event_span_ns: 450_000_000,
        };
        assert_eq!(Event::decode(&event.encode()), Ok(event));
    }

    #[test]
    fn an_exchange_measures_its_waits() {
        let answer = |time: Nanos, status: AemStatus| Answer {
            time,
            header: AecpHeader {
                status: status.0,
                ..AecpHeader::default()
            },
            payload: Vec::new(),
        };
        let exchange = Exchange {
            sent: 100,
            answers: vec![
                answer(200, AemStatus::IN_PROGRESS),
                answer(500, AemStatus::IN_PROGRESS),
                answer(550, AemStatus::SUCCESS),
            ],
        };
        assert_eq!(exchange.longest_wait(), Some(300));
        assert_eq!(exchange.turnaround(), Some(450));
        let unfinished = Exchange {
            sent: 100,
            answers: vec![answer(200, AemStatus::IN_PROGRESS)],
        };
        assert_eq!(unfinished.last(), None);
    }

    #[test]
    fn event_sequences_start_at_1_and_skip_0() {
        assert_eq!(Event::next_sequence(0), 1);
        assert_eq!(Event::next_sequence(41), 42);
        assert_eq!(Event::next_sequence(0xffff), 1);
    }
}
