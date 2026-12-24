//! The AV Calling protocol (AV Calling Profile, §3 and §4), on top of
//! the `atdecc` crate's `call` module, with the fields of protocol
//! version 3 that it does not have yet, and [`CallPeer`]: the other side
//! of a call on a tester port.
//!
//! The peer rings the DUT's call entity as a caller would, answers the
//! DUT's commands as its policy says, sends CALL_ALIVE every 2 s once a
//! call rings, and sends its own commands again after 0.5 s without a
//! response, three times in all. Every call message it sees from the DUT
//! goes into its log, with its time, its addresses and its header, for
//! the tests to examine.
//!
//! As a callee, the peer also has a call entity of its own: it advertises
//! the entity in ADP, answers CALL_PROBE and CALL_RING addressed to it as
//! its [`EntityPolicy`] says, and sends CALL_RINGING, CALL_PREVIEW and
//! CALL_ACCEPT from a controller of its own.

use atdecc::acmp::Acmpdu;
use atdecc::call::{CALL_PROTOCOL_ID, CallMessageType, CallStatus, CallStreams};
use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, EntityCapabilities, EntityId, StreamFormat,
    VendorUniquePdu,
};

use crate::atdecc::{ADP_DESTINATION, ETHERTYPE, Entity};
use crate::call_model::plain_model;
use crate::model_responder::ModelResponder;
use crate::peer::Control;
use crate::srp::{SrpEvent, SrpPeer, StreamFrame, avtp_stream_id};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

pub use atdecc::call::{COMMON_LEN, CallStream, NAME_MAX};

/// CALL_PREVIEW, from protocol version 3 (§4.8).
pub const PREVIEW: CallMessageType = CallMessageType(0x000a);

/// The status a caller answers a preview it does not permit with
/// (IEEE 1722.1-2021, Table 7-141).
pub const NOT_SUPPORTED: u8 = 11;

/// The protocol version the tester speaks.
pub const TESTER_VERSION: u16 = 3;

/// How long a side waits for a response before it sends a command
/// again (§3.2). The timers of §3.7, §4.1 and §4.3 follow.
pub const RETRY_AFTER: Nanos = 500 * MILLISECOND;
/// How many times a command is sent without a response.
pub const TRIES: u32 = 3;
/// How often each side sends CALL_ALIVE.
pub const ALIVE_EVERY: Nanos = 2 * SECOND;
/// How long a side waits in silence before it ends a call.
pub const SILENCE: Nanos = 10 * SECOND;
/// How long a caller waits for CALL_RINGING.
pub const UNREACHABLE: Nanos = 20 * SECOND;
/// How long a call may ring.
pub const UNANSWERED: Nanos = 30 * SECOND;
/// How long a call entity keeps a ring it took.
pub const RING_KEPT: Nanos = 30 * SECOND;
/// The least time between new rings from one controller.
pub const RING_GAP_PER_CONTROLLER: Nanos = 2 * SECOND;
/// The least time between new rings from any controllers.
pub const RING_GAP: Nanos = SECOND;

/// CALL_PROBE response flags (§3.4).
pub mod probe_flags {
    /// It takes calls.
    pub const TAKES_CALLS: u8 = 0x01;
    /// Its call application runs.
    pub const APP_OPEN: u8 = 0x02;
    /// It sends or shows pictures.
    pub const PICTURES: u8 = 0x04;
    /// It answers some calls without a person.
    pub const AUTO_ANSWER: u8 = 0x08;
    /// It can send and receive its call streams in Class A.
    pub const CLASS_A: u8 = 0x10;
    /// It supports call preview.
    pub const PREVIEW: u8 = 0x20;
    /// The flags of protocol version 2.
    pub const VERSION_2: u8 = 0x03;
    /// The flags of protocol version 3.
    pub const VERSION_3: u8 = 0x3f;
}

/// CALL_RING's `ring_flags`, from protocol version 3 (§4.4, §4.8).
pub mod ring_flags {
    /// The caller wants sound alone.
    pub const AUDIO_ONLY: u8 = 0x01;
    /// The caller permits a preview.
    pub const PREVIEW_OK: u8 = 0x02;
}

/// A side's `stream_classes`, from protocol version 3 (§4.6).
pub mod stream_classes {
    /// The picture stream is in Class A.
    pub const PICTURE_CLASS_A: u8 = 0x01;
    /// The sound stream is in Class A.
    pub const SOUND_CLASS_A: u8 = 0x02;
}

/// CALL_ACCEPT's `accept_flags`, from protocol version 3 (§4.5).
pub mod accept_flags {
    /// The callee answered without a person.
    pub const AUTO_ANSWERED: u8 = 0x01;
}

/// CALL_DECLINE's and CALL_HANG_UP's `reason`, from protocol version 3.
pub mod reason {
    /// No reason given.
    pub const NONE: u8 = 0;
    /// The two ends cannot match a stream's format.
    pub const NO_MATCHING_FORMAT: u8 = 1;
}

/// An AAF stream format at 48 kHz in 32-bit integers.
pub const fn aaf_48k(channels: u16, bit_depth: u8, samples_per_frame: u16) -> StreamFormat {
    StreamFormat(
        0x0205_0200_0000_0000
            | (bit_depth as u64) << 32
            | (channels as u64) << 22
            | (samples_per_frame as u64) << 12,
    )
}

/// The call sound every call endpoint shares (§2.2): 2-channel AAF at
/// 48 kHz, 24 bits in 32, Class B.
pub const SOUND_CLASS_B: StreamFormat = aaf_48k(2, 24, 12);

/// The same in Class A: 6 samples per frame.
pub const SOUND_CLASS_A: StreamFormat = aaf_48k(2, 24, 6);

/// MJPEG at 720p, progressive, RFC 2435 type 0: the picture format every
/// call endpoint with pictures shares (§4.6).
pub const MJPEG_720P: StreamFormat = StreamFormat(0x0302_0080_0000_a05a);

/// A message type's name, for messages.
pub fn message_name(message: CallMessageType) -> &'static str {
    match message {
        PREVIEW => "CALL_PREVIEW",
        CallMessageType::PROBE => "CALL_PROBE",
        CallMessageType::RING => "CALL_RING",
        CallMessageType::RINGING => "CALL_RINGING",
        CallMessageType::ACCEPT => "CALL_ACCEPT",
        CallMessageType::DECLINE => "CALL_DECLINE",
        CallMessageType::BUSY => "CALL_BUSY",
        CallMessageType::CANCEL => "CALL_CANCEL",
        CallMessageType::HANG_UP => "CALL_HANG_UP",
        CallMessageType::ALIVE => "CALL_ALIVE",
        _ => "an unknown call message",
    }
}

/// A status's name, as IEEE 1722.1-2021 Table 7-141 gives it.
pub fn status_name(status: u8) -> String {
    crate::atdecc::status_name(atdecc::AemStatus(status))
}

/// CALL_RING's fields: the caller's name, then, from protocol version 3,
/// `ring_flags`.
pub fn ring_data(name: &str, flags: Option<u8>) -> Vec<u8> {
    let mut data = vec![name.len() as u8];
    data.extend_from_slice(name.as_bytes());
    data.extend(flags);
    data
}

/// A name's length octet and UTF-8 at the start of `data`, as §3.2 has
/// it, and the octets that follow it; `None` when it is not a valid name.
pub fn read_name(data: &[u8]) -> Option<(&str, &[u8])> {
    let (&length, rest) = data.split_first()?;
    let length = usize::from(length);
    if length > NAME_MAX {
        return None;
    }
    let bytes = rest.get(..length)?;
    let name = core::str::from_utf8(bytes).ok()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    Some((name, &rest[length..]))
}

/// A side's streams (§3.6) and, from protocol version 3, its
/// `stream_classes` and, in CALL_ACCEPT, `accept_flags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SideStreams {
    pub streams: CallStreams,
    /// `stream_classes`, if the message has the octet.
    pub stream_classes: Option<u8>,
    /// `accept_flags`, if the message has the octet.
    pub accept_flags: Option<u8>,
}

impl SideStreams {
    /// Reads them from the fields after the common ones, ignoring any
    /// that follow; `None` when the streams are missing or short.
    pub fn decode(data: &[u8]) -> Option<Self> {
        let streams = CallStreams::decode(data).ok()?;
        Some(Self {
            streams,
            stream_classes: data.get(CallStreams::LEN).copied(),
            accept_flags: data.get(CallStreams::LEN + 1).copied(),
        })
    }

    /// Writes them, with `stream_classes` and `accept_flags` where they
    /// are given.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0; CallStreams::LEN];
        if self.streams.encode(&mut data).is_err() {
            return Vec::new();
        }
        if let Some(classes) = self.stream_classes {
            data.push(classes);
            data.extend(self.accept_flags);
        }
        data
    }

    /// Whether the sound stream is stated in Class A: by `stream_classes`
    /// where it is given, or else by its format's samples per frame.
    pub fn sound_class_a(&self) -> bool {
        match self.stream_classes {
            Some(classes) => classes & stream_classes::SOUND_CLASS_A != 0,
            None => self
                .streams
                .audio
                .is_some_and(|stream| !stream.format.is_class_b()),
        }
    }
}

/// A call message on the wire: who sent it to whom, its AECP header and
/// its call fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallFrame {
    pub time: Nanos,
    pub source: MacAddress,
    pub destination: MacAddress,
    pub header: AecpHeader,
    pub unsolicited: bool,
    pub message: CallMessageType,
    pub version: u16,
    pub call_id: u64,
    /// The fields after the common ones.
    pub data: Vec<u8>,
}

impl CallFrame {
    /// The call message a received frame carries, if it carries one whose
    /// common fields can be read. A version of 0 is kept, to be judged.
    pub fn decode(received: &Received) -> Option<Self> {
        if received.frame.ethertype != ETHERTYPE {
            return None;
        }
        let pdu = VendorUniquePdu::decode(&received.frame.payload).ok()?;
        if pdu.protocol_id != CALL_PROTOCOL_ID {
            return None;
        }
        let common = pdu.payload.get(..COMMON_LEN)?;
        let word = u16::from_be_bytes([common[0], common[1]]);
        let mut call_id = [0; 8];
        call_id.copy_from_slice(&common[4..COMMON_LEN]);
        Some(Self {
            time: received.time,
            source: received.frame.source,
            destination: received.frame.destination,
            header: pdu.header,
            unsolicited: word & 0x8000 != 0,
            message: CallMessageType(word & 0x7fff),
            version: u16::from_be_bytes([common[2], common[3]]),
            call_id: u64::from_be_bytes(call_id),
            data: pdu.payload[COMMON_LEN..].to_vec(),
        })
    }

    /// Whether it is a command, not a response.
    pub fn is_command(&self) -> bool {
        self.header.message_type == AecpMessageType::VENDOR_UNIQUE_COMMAND
    }

    /// Its status.
    pub fn status(&self) -> u8 {
        self.header.status
    }

    /// Whether it is the command `message` for the call `call_id`.
    pub fn is(&self, message: CallMessageType, call_id: u64) -> bool {
        self.is_command() && self.message == message && self.call_id == call_id
    }

    /// One line for the evidence.
    pub fn describe(&self) -> String {
        let kind = if self.is_command() {
            "command".to_owned()
        } else {
            format!("response {}", status_name(self.status()))
        };
        format!(
            "{} {kind} for call {:016x}, version {}, to {:016x} at {}, sequence {}",
            message_name(self.message),
            self.call_id,
            self.version,
            self.header.target_entity_id.0,
            self.destination,
            self.header.sequence_id
        )
    }
}

/// Encodes a call message under `header`: the protocol ID, the common
/// fields of `version` and the fields after them, which may be anything,
/// a version's own fields or not.
pub fn encode(
    header: &AecpHeader,
    message: CallMessageType,
    version: u16,
    call_id: u64,
    data: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(COMMON_LEN + data.len());
    payload.extend_from_slice(&message.0.to_be_bytes());
    payload.extend_from_slice(&version.to_be_bytes());
    payload.extend_from_slice(&call_id.to_be_bytes());
    payload.extend_from_slice(data);
    let mut out = vec![0; AecpHeader::LEN + CALL_PROTOCOL_ID.len() + payload.len()];
    match header.encode(&[&CALL_PROTOCOL_ID, &payload], &mut out) {
        Ok(length) => {
            out.truncate(length);
            out
        }
        Err(_) => Vec::new(),
    }
}

/// What the tester's side answers the DUT's commands with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerPolicy {
    /// Whether it answers them at all.
    pub answer: bool,
    /// The status it answers CALL_RINGING with, carrying its streams when
    /// it is SUCCESS.
    pub ringing: u8,
    /// The status it answers CALL_ACCEPT with.
    pub accept: u8,
    /// The status it answers CALL_ALIVE with.
    pub alive: u8,
    /// The status it answers CALL_PREVIEW with.
    pub preview: u8,
    /// Its streams, in its response to CALL_RINGING.
    pub streams: SideStreams,
    /// The commands it leaves unanswered.
    pub ignore: Vec<CallMessageType>,
    /// The commands it answers late, and how late.
    pub delay: Vec<(CallMessageType, Nanos)>,
}

/// What the tester's call entity answers, when the peer plays a callee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityPolicy {
    /// Its entity ID, which it advertises in ADP.
    pub id: EntityId,
    /// The name it answers CALL_PROBE with.
    pub name: String,
    /// The flags it answers CALL_PROBE with.
    pub flags: u8,
    /// The status it answers CALL_PROBE with, or none.
    pub probe: Option<u8>,
    /// The status it answers CALL_RING with, or none.
    pub ring: Option<u8>,
}

impl EntityPolicy {
    /// A call entity named tslan-cert that takes calls in Class B, with
    /// pictures and preview, and answers every probe and ring SUCCESS.
    pub fn callee() -> Self {
        Self {
            id: CALLEE_ENTITY,
            name: TESTER_NAME.to_owned(),
            flags: probe_flags::TAKES_CALLS
                | probe_flags::APP_OPEN
                | probe_flags::PICTURES
                | probe_flags::PREVIEW,
            probe: Some(CallStatus::SUCCESS.0),
            ring: Some(CallStatus::SUCCESS.0),
        }
    }

    /// Its answer to CALL_PROBE after the common fields: its flags and
    /// name.
    pub fn probe_data(&self) -> Vec<u8> {
        let mut data = vec![self.flags];
        data.extend(ring_data(&self.name, None));
        data
    }
}

/// How often the peer advertises its call entity in ADP.
pub const ADVERTISE_EVERY: Nanos = 2 * SECOND;

/// A command of the tester's own that waits for its response.
#[derive(Debug, Clone)]
struct Pending {
    sequence_id: u16,
    controller: EntityId,
    destination: MacAddress,
    bytes: Vec<u8>,
    /// Tries so far, and in all.
    tries: u32,
    max_tries: u32,
    next_try: Nanos,
}

/// The call the peer sends CALL_ALIVE in, to the DUT's controller.
#[derive(Debug, Clone, Copy)]
struct KeepAlive {
    call_id: u64,
    target: EntityId,
    destination: MacAddress,
    next: Nanos,
}

/// A command of the tester's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub target: EntityId,
    pub destination: MacAddress,
    /// The controller it comes from: the peer's own when `None`.
    pub controller: Option<EntityId>,
    pub message: CallMessageType,
    pub version: u16,
    pub call_id: u64,
    /// The fields after the common ones.
    pub data: Vec<u8>,
    /// How many times it is sent without a response, from 1.
    pub tries: u32,
}

impl Command {
    /// `message` for the call `call_id` to the DUT's call entity, in the
    /// tester's version, with no fields of its own, sent up to three
    /// times.
    pub fn to_entity(entity: &Entity, message: CallMessageType, call_id: u64) -> Self {
        Self {
            target: entity.id,
            destination: entity.mac,
            controller: None,
            message,
            version: TESTER_VERSION,
            call_id,
            data: Vec::new(),
            tries: TRIES,
        }
    }

    /// The same, with these fields after the common ones.
    pub fn with_data(self, data: Vec<u8>) -> Self {
        Self { data, ..self }
    }

    /// The same, in this protocol version.
    pub fn with_version(self, version: u16) -> Self {
        Self { version, ..self }
    }

    /// The same, sent this many times without a response.
    pub fn with_tries(self, tries: u32) -> Self {
        Self { tries, ..self }
    }

    /// The same, from this controller.
    pub fn from_controller(self, controller: EntityId) -> Self {
        Self {
            controller: Some(controller),
            ..self
        }
    }
}

/// Something the peer saw, given to the test as it happens.
#[derive(Debug)]
pub enum CallEvent<'a> {
    /// A call command from the DUT, which the peer has answered as its
    /// policy says.
    Command(&'a CallFrame),
    /// A response from the DUT to one of the peer's commands.
    Response(&'a CallFrame),
    /// One of the peer's commands went unanswered three times.
    Unanswered { sequence_id: u16 },
}

/// The other side of a call, on a tester port.
pub struct CallPeer {
    pub port: PortIndex,
    /// The controller entity ID its messages come from.
    pub controller: EntityId,
    /// The protocol version it sends.
    pub version: u16,
    pub policy: AnswerPolicy,
    /// Every call message from the DUT, in order.
    pub log: Vec<CallFrame>,
    /// The times of the tester's own call messages, with the call each
    /// was for: what the DUT last heard of each call.
    pub sent: Vec<(Nanos, u64)>,
    sequence: u16,
    pending: Vec<Pending>,
    alive: Option<KeepAlive>,
    /// A stream neighbor that runs beside it on the same port, for the
    /// tests of a call's streams.
    pub streams: Option<StreamSide>,
    /// Its call entity, when it plays a callee.
    pub entity: Option<EntityPolicy>,
    /// Responses it holds back, each with when it sends it, where to,
    /// and the call it is for.
    held: Vec<(Nanos, MacAddress, Vec<u8>, u64)>,
    /// The tester's entities a controller can read: its call entity, when
    /// it plays a callee, and the one with its call outputs, once it has
    /// [`serve_model`](Self::serve_model).
    pub models: Vec<ModelResponder>,
    /// When it next advertises the entities of `models`, and the
    /// available_index it gives.
    advertise: Option<(Nanos, u32)>,
}

/// A stream neighbor that runs beside a [`CallPeer`] on its port: it
/// keeps the tester's MSRP going while the call peer runs, and keeps the
/// frames of the DUT's streams it is told to watch, and the DUT's ACMP
/// messages.
pub struct StreamSide {
    pub peer: SrpPeer,
    /// The DUT's streams whose frames it keeps.
    pub watched: Vec<u64>,
    /// The frames of the watched streams, in order.
    pub frames: Vec<StreamFrame>,
    /// The DUT's ACMP messages, in order, with their times.
    pub acmp: Vec<(Nanos, Acmpdu)>,
}

impl StreamSide {
    /// A stream side around `peer`, watching nothing yet.
    pub fn new(peer: SrpPeer) -> Self {
        Self {
            peer,
            watched: Vec::new(),
            frames: Vec::new(),
            acmp: Vec::new(),
        }
    }

    /// Runs the neighbor until a frame that is not its own arrives, which
    /// it gives, or until `wake`.
    fn next_other(
        &mut self,
        harness: &mut dyn Harness,
        wake: Nanos,
    ) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        let Self {
            peer,
            watched,
            frames,
            acmp,
        } = self;
        let port = peer.port();
        let mut other = None;
        peer.run_until(harness, wake, &mut |event| match event {
            SrpEvent::Other { received } => {
                other = Some((port, (*received).clone()));
                Control::Stop
            }
            SrpEvent::Stream { received, inner } => {
                if avtp_stream_id(inner.payload).is_some_and(|id| watched.contains(&id)) {
                    frames.push(StreamFrame {
                        time: received.time,
                        destination: received.frame.destination,
                        tag: inner.tag,
                        avtpdu: inner.payload.to_vec(),
                    });
                }
                Control::Continue
            }
            SrpEvent::Acmp { pdu, time } => {
                acmp.push((*time, **pdu));
                Control::Continue
            }
            _ => Control::Continue,
        })?;
        Ok(other)
    }
}

/// The entity ID tslan-cert's callers use: not one any MAC address
/// gives, so that a DUT that addresses its commands by the caller's MAC
/// address is seen to.
pub const CALLER: EntityId = EntityId(0x0274_736c_ca11_0001);

/// A second caller, for the limits on ringing.
pub const SECOND_CALLER: EntityId = EntityId(0x0274_736c_ca11_0002);

/// The entity the tester states as the one with its call outputs.
pub const TESTER_ENTITY: EntityId = EntityId(0x0274_736c_ca11_0000);

/// The tester's call entity, when it plays a callee.
pub const CALLEE_ENTITY: EntityId = EntityId(0x0274_736c_ca11_0010);

/// The controller of the tester's call application, when it plays a
/// callee.
pub const CALLEE_CONTROLLER: EntityId = EntityId(0x0274_736c_ca11_0011);

/// The name the tester calls by, and answers CALL_PROBE with.
pub const TESTER_NAME: &str = "tslan-cert";

impl CallPeer {
    /// A caller on `port` whose controller is `controller`, which answers
    /// every command with SUCCESS and states sound in Class B.
    pub fn new(port: PortIndex, controller: EntityId) -> Self {
        Self {
            port,
            controller,
            version: TESTER_VERSION,
            policy: AnswerPolicy {
                answer: true,
                ringing: CallStatus::SUCCESS.0,
                accept: CallStatus::SUCCESS.0,
                alive: CallStatus::SUCCESS.0,
                preview: CallStatus::SUCCESS.0,
                streams: SideStreams {
                    streams: CallStreams {
                        entity: TESTER_ENTITY,
                        video: None,
                        audio: Some(CallStream {
                            output: 0,
                            format: SOUND_CLASS_B,
                        }),
                    },
                    stream_classes: Some(0),
                    accept_flags: None,
                },
                ignore: Vec::new(),
                delay: Vec::new(),
            },
            log: Vec::new(),
            sent: Vec::new(),
            sequence: 0x0c00,
            pending: Vec::new(),
            alive: None,
            streams: None,
            entity: None,
            held: Vec::new(),
            models: Vec::new(),
            advertise: None,
        }
    }

    /// A callee on `port`: the tester's call entity, with `entity`'s
    /// policy, advertised in ADP from now, and its call application's
    /// controller.
    pub fn callee(port: PortIndex, entity: EntityPolicy) -> Self {
        let model = ModelResponder::new(entity.id, plain_model(entity.id));
        Self {
            models: vec![model],
            entity: Some(entity),
            advertise: Some((0, 0)),
            ..Self::new(port, CALLEE_CONTROLLER)
        }
    }

    /// Has a controller find and read `model`, advertised in ADP from now.
    pub fn serve_model(&mut self, now: Nanos, model: ModelResponder) {
        self.models.push(model);
        let available_index = self.advertise.map_or(0, |(_, index)| index);
        self.advertise = Some((now, available_index));
    }

    /// Stops advertising its entities.
    pub fn depart(&mut self) {
        self.advertise = None;
    }

    fn next_sequence(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    /// Sends a command, to be sent again after 0.5 s without a response
    /// as many times as it says. Gives back its sequence ID.
    pub fn send(
        &mut self,
        harness: &mut dyn Harness,
        command: &Command,
    ) -> Result<u16, HarnessError> {
        let sequence_id = self.next_sequence();
        let controller = command.controller.unwrap_or(self.controller);
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: command.target,
            controller_entity_id: controller,
            sequence_id,
        };
        let bytes = encode(
            &header,
            command.message,
            command.version,
            command.call_id,
            &command.data,
        );
        let sent = self.transmit(harness, command.destination, bytes.clone())?;
        self.sent.push((sent, command.call_id));
        self.pending.push(Pending {
            sequence_id,
            controller,
            destination: command.destination,
            bytes,
            tries: 1,
            max_tries: command.tries.max(1),
            next_try: sent + RETRY_AFTER,
        });
        Ok(sequence_id)
    }

    /// Sends a command and runs until its response, or until it has gone
    /// unanswered as many times as it says; answers the DUT's commands
    /// meanwhile.
    pub fn request(
        &mut self,
        harness: &mut dyn Harness,
        command: &Command,
    ) -> Result<Option<CallFrame>, HarnessError> {
        let sequence_id = self.send(harness, command)?;
        let mut response = None;
        let deadline = harness.now() + RETRY_AFTER * Nanos::from(command.tries.max(1) + 1);
        self.run_until(harness, deadline, &mut |event| match event {
            CallEvent::Response(frame) if frame.header.sequence_id == sequence_id => {
                response = Some(frame.clone());
                Control::Stop
            }
            CallEvent::Unanswered { sequence_id: done } if done == sequence_id => Control::Stop,
            _ => Control::Continue,
        })?;
        Ok(response)
    }

    /// Starts sending CALL_ALIVE in the call `call_id` to the DUT's
    /// controller every 2 s, the first one now.
    pub fn keep_alive(
        &mut self,
        harness: &dyn Harness,
        call_id: u64,
        target: EntityId,
        destination: MacAddress,
    ) {
        self.alive = Some(KeepAlive {
            call_id,
            target,
            destination,
            next: harness.now(),
        });
    }

    /// Stops sending CALL_ALIVE, and goes on with its own commands still
    /// waiting for their responses.
    pub fn stop_keep_alive(&mut self) {
        self.alive = None;
    }

    /// Stops sending CALL_ALIVE, and drops its own commands still waiting
    /// to be sent again and the responses it holds back.
    pub fn fall_silent(&mut self) {
        self.alive = None;
        self.pending.clear();
        self.held.clear();
    }

    fn transmit(
        &mut self,
        harness: &mut dyn Harness,
        destination: MacAddress,
        bytes: Vec<u8>,
    ) -> Result<Nanos, HarnessError> {
        let source = harness.mac(self.port);
        harness.send(
            self.port,
            &Frame {
                destination,
                source,
                ethertype: ETHERTYPE,
                payload: bytes,
            },
        )
    }

    /// The time the peer next has something to do on its own.
    pub fn next_due(&self) -> Option<Nanos> {
        let retries = self.pending.iter().map(|pending| pending.next_try);
        let alive = self.alive.map(|alive| alive.next);
        let held = self.held.iter().map(|(due, _, _, _)| *due);
        let advertise = self.advertise.map(|(next, _)| next);
        retries.chain(alive).chain(held).chain(advertise).min()
    }

    /// Sends the held responses now due, and the ADP advertisements of its
    /// entities when they are due.
    fn send_due(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        let now = harness.now();
        let mut index = 0;
        while index < self.held.len() {
            if self.held[index].0 > now {
                index += 1;
                continue;
            }
            let (_, destination, bytes, call_id) = self.held.remove(index);
            let sent = self.transmit(harness, destination, bytes)?;
            self.sent.push((sent, call_id));
        }
        if let Some((next, available_index)) = self.advertise
            && next <= now
        {
            self.advertise = Some((now + ADVERTISE_EVERY, available_index + 1));
            for model in &self.models {
                if let Some(adpdu) = model.advertisement(available_index) {
                    send_adpdu(harness, self.port, &adpdu)?;
                }
            }
        }
        Ok(())
    }

    /// Sends what is due: retries and CALL_ALIVE. Gives back the commands
    /// that have now gone unanswered three times.
    fn tick(&mut self, harness: &mut dyn Harness) -> Result<Vec<u16>, HarnessError> {
        self.send_due(harness)?;
        let now = harness.now();
        let mut unanswered = Vec::new();
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].next_try > now {
                index += 1;
                continue;
            }
            if self.pending[index].tries >= self.pending[index].max_tries {
                unanswered.push(self.pending.remove(index).sequence_id);
                continue;
            }
            let destination = self.pending[index].destination;
            let bytes = self.pending[index].bytes.clone();
            let sent = self.transmit(harness, destination, bytes)?;
            let pending = &mut self.pending[index];
            pending.tries += 1;
            pending.next_try = sent + RETRY_AFTER;
            index += 1;
        }
        if let Some(alive) = self.alive
            && alive.next <= now
        {
            self.alive = Some(KeepAlive {
                next: now + ALIVE_EVERY,
                ..alive
            });
            let command = Command {
                target: alive.target,
                destination: alive.destination,
                controller: None,
                message: CallMessageType::ALIVE,
                version: self.version,
                call_id: alive.call_id,
                data: Vec::new(),
                tries: 1,
            };
            self.send(harness, &command)?;
        }
        Ok(unanswered)
    }

    /// Answers a DUT command as the policy says.
    fn answer(
        &mut self,
        harness: &mut dyn Harness,
        command: &CallFrame,
    ) -> Result<(), HarnessError> {
        let to_entity = self
            .entity
            .as_ref()
            .filter(|entity| entity.id == command.header.target_entity_id);
        let (status, data) = match (to_entity, command.message) {
            (Some(entity), CallMessageType::PROBE) => {
                let Some(status) = entity.probe else {
                    return Ok(());
                };
                let data = if status == CallStatus::SUCCESS.0 {
                    entity.probe_data()
                } else {
                    Vec::new()
                };
                (status, data)
            }
            (Some(entity), CallMessageType::RING) => {
                let Some(status) = entity.ring else {
                    return Ok(());
                };
                (status, Vec::new())
            }
            _ if !self.policy.answer || self.policy.ignore.contains(&command.message) => {
                return Ok(());
            }
            (_, CallMessageType::RINGING) if self.policy.ringing == CallStatus::SUCCESS.0 => {
                (self.policy.ringing, self.policy.streams.encode())
            }
            (_, CallMessageType::RINGING) => (self.policy.ringing, Vec::new()),
            (_, CallMessageType::ACCEPT) => (self.policy.accept, Vec::new()),
            (_, CallMessageType::ALIVE) => (self.policy.alive, Vec::new()),
            (_, PREVIEW) => (self.policy.preview, Vec::new()),
            (_, CallMessageType::PROBE | CallMessageType::RING) => {
                (CallStatus::NOT_IMPLEMENTED.0, Vec::new())
            }
            _ => (CallStatus::SUCCESS.0, Vec::new()),
        };
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            status,
            ..command.header
        };
        let bytes = encode(
            &header,
            command.message,
            self.version,
            command.call_id,
            &data,
        );
        let late = self
            .policy
            .delay
            .iter()
            .find(|(message, _)| *message == command.message)
            .map(|(_, delay)| *delay);
        if let Some(delay) = late {
            self.held.push((
                harness.now() + delay,
                command.source,
                bytes,
                command.call_id,
            ));
            return Ok(());
        }
        let sent = self.transmit(harness, command.source, bytes)?;
        self.sent.push((sent, command.call_id));
        Ok(())
    }

    /// Sends what is due on the peer's own, retries and CALL_ALIVE, and
    /// tells `on_event` of the commands that went unanswered.
    pub fn service(
        &mut self,
        harness: &mut dyn Harness,
        on_event: &mut dyn FnMut(CallEvent<'_>) -> Control,
    ) -> Result<Control, HarnessError> {
        for sequence_id in self.tick(harness)? {
            if on_event(CallEvent::Unanswered { sequence_id }) == Control::Stop {
                return Ok(Control::Stop);
            }
        }
        Ok(Control::Continue)
    }

    /// Answers a controller that looks for the tester's entities or reads
    /// their models.
    fn take_controller_frame(
        &mut self,
        harness: &mut dyn Harness,
        received: &Received,
    ) -> Result<(), HarnessError> {
        let frame = &received.frame;
        if frame.ethertype != ETHERTYPE || frame.source == harness.mac(self.port) {
            return Ok(());
        }
        if let Ok(adpdu) = Adpdu::decode(&frame.payload) {
            let wanted = adpdu.message_type == AdpMessageType::ENTITY_DISCOVER
                && (adpdu.entity_id == EntityId(0)
                    || self
                        .models
                        .iter()
                        .any(|model| model.entity == adpdu.entity_id));
            if let Some((next, _)) = self.advertise.as_mut().filter(|_| wanted) {
                *next = harness.now();
            }
            return Ok(());
        }
        for model in &mut self.models {
            if model.handle(harness, self.port, received)? {
                break;
            }
        }
        Ok(())
    }

    /// Takes one frame from the DUT: logs it if it is a call message,
    /// answers it if it is a command, and matches it if it is a response
    /// to one of the peer's own. A controller's AEM command to one of its
    /// entities is answered too, and other frames are left alone.
    pub fn take(
        &mut self,
        harness: &mut dyn Harness,
        from: PortIndex,
        received: &Received,
        on_event: &mut dyn FnMut(CallEvent<'_>) -> Control,
    ) -> Result<Control, HarnessError> {
        if from != self.port {
            return Ok(Control::Continue);
        }
        let Some(frame) = CallFrame::decode(received) else {
            self.take_controller_frame(harness, received)?;
            return Ok(Control::Continue);
        };
        if frame.source == harness.mac(self.port) {
            return Ok(Control::Continue);
        }
        self.log.push(frame.clone());
        if frame.is_command() {
            self.answer(harness, &frame)?;
            return Ok(on_event(CallEvent::Command(&frame)));
        }
        let Some(position) = self.pending.iter().position(|pending| {
            pending.sequence_id == frame.header.sequence_id
                && pending.controller == frame.header.controller_entity_id
        }) else {
            return Ok(Control::Continue);
        };
        self.pending.remove(position);
        Ok(on_event(CallEvent::Response(&frame)))
    }

    /// Runs the peer until `deadline`, or until `on_event` says stop:
    /// answers the DUT's commands, matches the responses to its own,
    /// sends its retries and CALL_ALIVE, and logs every call message from
    /// the DUT. Frames that are not call messages go to its stream side,
    /// if it has one, and are dropped if not.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        on_event: &mut dyn FnMut(CallEvent<'_>) -> Control,
    ) -> Result<(), HarnessError> {
        loop {
            if self.service(harness, on_event)? == Control::Stop {
                return Ok(());
            }
            let wake = self.next_due().map_or(deadline, |due| due.min(deadline));
            let next = match self.streams.as_mut() {
                Some(side) => side.next_other(harness, wake)?,
                None => harness.receive(wake)?,
            };
            let Some((from, received)) = next else {
                if harness.now() >= deadline {
                    return Ok(());
                }
                continue;
            };
            if self.take(harness, from, &received, on_event)? == Control::Stop {
                return Ok(());
            }
        }
    }

    /// The DUT's commands `message` for the call `call_id`, in order.
    pub fn commands(&self, message: CallMessageType, call_id: u64) -> Vec<&CallFrame> {
        self.log
            .iter()
            .filter(|frame| frame.is(message, call_id))
            .collect()
    }

    /// The time the tester last sent anything in the call `call_id`.
    pub fn last_sent(&self, call_id: u64) -> Option<Nanos> {
        self.sent
            .iter()
            .filter(|(_, call)| *call == call_id)
            .map(|(time, _)| *time)
            .max()
    }
}

/// An ENTITY_AVAILABLE the DUT sent: when, from where, and what it
/// says of the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Advertisement {
    pub time: Nanos,
    pub source: MacAddress,
    pub entity_id: EntityId,
    pub capabilities: EntityCapabilities,
}

/// Sends ENTITY_DISCOVER on `port` and gives back every ENTITY_AVAILABLE
/// that arrives within `wait`, the DUT's or not. Other frames are given
/// back to the harness.
pub fn discover(
    harness: &mut dyn Harness,
    port: PortIndex,
    wait: Nanos,
) -> Result<Vec<Advertisement>, HarnessError> {
    let Ok(discover) = Adpdu::discover(EntityId(0)).to_bytes() else {
        return Ok(Vec::new());
    };
    let source = harness.mac(port);
    harness.send(
        port,
        &Frame {
            destination: ADP_DESTINATION,
            source,
            ethertype: ETHERTYPE,
            payload: discover.to_vec(),
        },
    )?;
    let deadline = harness.now() + wait;
    let mut found = Vec::new();
    let mut others = Vec::new();
    while let Some((from, received)) = harness.receive(deadline)? {
        let advertised = (from == port && received.frame.ethertype == ETHERTYPE)
            .then(|| Adpdu::decode(&received.frame.payload).ok())
            .flatten()
            .filter(|adpdu| adpdu.message_type == AdpMessageType::ENTITY_AVAILABLE);
        match advertised {
            Some(adpdu) => found.push(Advertisement {
                time: received.time,
                source: received.frame.source,
                entity_id: adpdu.entity_id,
                capabilities: adpdu.entity_capabilities,
            }),
            None => others.push((from, received)),
        }
    }
    harness.give_back(others);
    Ok(found)
}

/// Sends ENTITY_AVAILABLE from `port` for an entity of the tester's,
/// with `capabilities`.
pub fn advertise_entity(
    harness: &mut dyn Harness,
    port: PortIndex,
    entity: EntityId,
    capabilities: EntityCapabilities,
    available_index: u32,
) -> Result<(), HarnessError> {
    let adpdu = Adpdu {
        message_type: AdpMessageType::ENTITY_AVAILABLE,
        valid_time: 10,
        entity_id: entity,
        entity_capabilities: capabilities,
        available_index,
        ..Adpdu::default()
    };
    send_adpdu(harness, port, &adpdu)
}

fn send_adpdu(
    harness: &mut dyn Harness,
    port: PortIndex,
    adpdu: &Adpdu,
) -> Result<(), HarnessError> {
    let Ok(bytes) = adpdu.to_bytes() else {
        return Ok(());
    };
    let source = harness.mac(port);
    harness.send(
        port,
        &Frame {
            destination: ADP_DESTINATION,
            source,
            ethertype: ETHERTYPE,
            payload: bytes.to_vec(),
        },
    )?;
    Ok(())
}

/// A call ID for a test: random enough to differ from run to run on a
/// device, and the same in the simulation, where `now` is.
pub fn call_id(now: Nanos, salt: u64) -> u64 {
    let mut value = (now as u64) ^ salt.rotate_left(17) ^ 0x9e37_79b9_7f4a_7c15;
    value ^= value >> 33;
    value = value.wrapping_mul(0xff51_afd7_ed55_8ccd);
    value ^= value >> 33;
    value.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atdecc::stream_format::FormatKind;

    #[test]
    fn the_shared_formats_are_what_they_say() {
        let FormatKind::Aaf(sound) = SOUND_CLASS_B.kind() else {
            panic!("AAF");
        };
        assert_eq!(
            (sound.channels, sound.bit_depth, sound.samples_per_frame),
            (2, 24, 12)
        );
        assert_eq!(SOUND_CLASS_B.sample_rate(), Some(48_000));
        assert!(SOUND_CLASS_B.is_class_b());
        assert!(!SOUND_CLASS_A.is_class_b());
        let FormatKind::Cvf(atdecc::stream_format::Cvf::Mjpeg(picture)) = MJPEG_720P.kind() else {
            panic!("MJPEG");
        };
        assert_eq!((picture.width, picture.height), (1280, 720));
        assert!(picture.progressive);
    }

    #[test]
    fn side_streams_keep_their_version_3_fields() {
        let side = SideStreams {
            streams: CallStreams {
                entity: TESTER_ENTITY,
                video: Some(CallStream {
                    output: 1,
                    format: MJPEG_720P,
                }),
                audio: Some(CallStream {
                    output: 0,
                    format: SOUND_CLASS_A,
                }),
            },
            stream_classes: Some(stream_classes::SOUND_CLASS_A),
            accept_flags: Some(accept_flags::AUTO_ANSWERED),
        };
        let data = side.encode();
        assert_eq!(data.len(), CallStreams::LEN + 2);
        assert_eq!(SideStreams::decode(&data), Some(side));
        assert!(side.sound_class_a());
        let version_2 = SideStreams::decode(&data[..CallStreams::LEN]).expect("streams");
        assert_eq!(version_2.stream_classes, None);
        assert!(version_2.sound_class_a());
        assert_eq!(SideStreams::decode(&data[..20]), None);
    }

    #[test]
    fn a_ring_s_name_and_flags_read_back() {
        let data = ring_data("tslan-cert", Some(ring_flags::PREVIEW_OK));
        let (name, rest) = read_name(&data).expect("a name");
        assert_eq!((name, rest), ("tslan-cert", &[ring_flags::PREVIEW_OK][..]));
        assert_eq!(read_name(&[2, b'a', b'\n']), None);
        assert_eq!(read_name(&[65]), None);
        assert_eq!(read_name(&[]), None);
    }

    #[test]
    fn a_frame_decodes_with_its_addresses() {
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: CALLER,
            controller_entity_id: EntityId(7),
            sequence_id: 9,
        };
        let payload = encode(&header, CallMessageType::ALIVE, 3, 0x1234, &[0xee]);
        let received = Received {
            frame: Frame {
                destination: MacAddress([2, 0, 0, 0, 0, 1]),
                source: MacAddress([2, 0, 0, 0, 0, 2]),
                ethertype: ETHERTYPE,
                payload,
            },
            time: 5,
        };
        let frame = CallFrame::decode(&received).expect("a call message");
        assert!(frame.is(CallMessageType::ALIVE, 0x1234));
        assert_eq!((frame.version, frame.data.as_slice()), (3, &[0xee][..]));
        assert_eq!(frame.header.target_entity_id, CALLER);
    }
}
