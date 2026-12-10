//! AVB Lite on the tester's side (AVB Lite profile 1.0): what the tester
//! needs to play the other AVB Lite endpoints on a link of switches that
//! know nothing of AVB, and to read what the DUT does there.
//!
//! - VLAN tags ([`VlanTag`], [`untag`], [`tagged_frame`]): CVU SRP, media
//!   streams and, where the platform can, PTP go tagged (profile 7). In
//!   the harness a tagged frame has ethertype 0x8100, and its payload
//!   starts with the tag's TCI, then the inner ethertype.
//! - CVU SRP (profile 6): [`CvuSeen`] reads one of the DUT's messages,
//!   format and all; [`cvu_payload`] builds the tester's own.
//! - The beacon (profile 2.3), which makes the DUT fall back to AVB Lite
//!   (2.2, condition 1), and the Endpoint Declaration TLV it carries.
//! - The status query (profile 2.4): GET_LITE_STATUS and SET_LITE_CONFIG,
//!   with [`LiteController`].
//! - [`LitePeer`]: emulated AVB Lite endpoints on one tester port, which
//!   beacon and declare listeners, and hand every frame of the DUT's to
//!   the test.

use core::fmt;

use atdecc::acmp::{AcmpMessageType, AcmpStatus, Acmpdu};
use atdecc::lite::{LiteCommandType, LiteMessage};
use atdecc::{AecpHeader, AecpMessageType, AemStatus, EntityId, StreamId, VendorUniquePdu};
use avb_mrp::{Event as MrpEvent, mrpdu};

use crate::atdecc::{Atdecc, AtdeccError, ETHERTYPE as AVTP_ETHERTYPE};
use crate::peer::{Control, RunEnd, clock_identity};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

/// The status of an answer to the status query, as AEM's.
pub use atdecc::AemStatus as LiteAnswerStatus;
pub use atdecc::lite::{
    CVU_PROTOCOL_ID, FallbackReason, LiteConfigFlags, LiteFlags, LiteStatus, PtpProfile,
    STATUS_PROTOCOL_ID,
};
pub use avb_mrp::msrp::{self, ListenerState, TalkerDeclaration, TalkerFailure};

/// The ethertype of an IEEE 802.1Q VLAN tag.
pub const ETHERTYPE_VLAN: u16 = 0x8100;

/// Where talkers send their CVU SRP declarations (profile 6, item 1).
pub const BROADCAST: MacAddress = MacAddress([0xff; 6]);

/// A talker's declared destination while its stream goes unicast
/// (profile 6, Declaration content).
pub const UNICAST: MacAddress = MacAddress([0; 6]);

/// Where the AVB Lite PTP profile sends its messages (profile 5).
pub const PTP_DESTINATION: MacAddress = MacAddress(gptp::lite::PTP_DESTINATION);

/// Where gPTP sends its peer delay messages, and the beacon goes.
pub const PDELAY_DESTINATION: MacAddress = MacAddress(gptp::DESTINATION);

/// The media VLAN where none is configured, and the priority media
/// streams and CVU SRP carry (profile 7).
pub const MEDIA_VLAN: u16 = 2;
pub const MEDIA_PRIORITY: u8 = 5;

/// The priority PTP carries when it is tagged (profile 5).
pub const PTP_PRIORITY: u8 = 7;

/// CVU SRP's timing (profile 6, Declaration timing): a declaration is sent
/// again JoinTime after the first send, and all of them again every
/// LeaveAllTime to 1.5 LeaveAllTime; one not sent again within the
/// age-out is gone.
pub const JOIN_TIME: Nanos = 200 * MILLISECOND;
pub const LEAVE_ALL_TIME: Nanos = 10 * SECOND;
pub const AGE_OUT: Nanos = 16 * SECOND;

/// How often the beacon goes (profile 2.3).
pub const BEACON_INTERVAL: Nanos = 3 * SECOND;

/// How long the first beacon after the link comes up waits for the DUT's
/// first frame, which shows that the DUT's side of the link is up too: a
/// beacon sent the moment the tester's side comes up can be lost.
pub const FIRST_BEACON_WAIT: Nanos = SECOND;

/// MSRP's attribute types, which are also CVU SRP's message kinds.
pub const TALKER_ADVERTISE: u8 = msrp::attribute::TALKER_ADVERTISE;
pub const TALKER_FAILED: u8 = msrp::attribute::TALKER_FAILED;
pub const LISTENER: u8 = msrp::attribute::LISTENER;

/// How long the DUT has to answer a status query command, and how many
/// times it is sent (IEEE 1722.1-2021, 9.2.1.2.5).
const COMMAND_WAIT: Nanos = 250 * MILLISECOND;
const COMMAND_TRIES: u32 = 2;

/// An IEEE 802.1Q tag's priority and VLAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VlanTag {
    /// The 802.1p priority, 0 to 7.
    pub priority: u8,
    pub drop_eligible: bool,
    /// The VLAN ID, 0 for a priority tag.
    pub vlan_id: u16,
}

impl VlanTag {
    pub fn new(priority: u8, vlan_id: u16) -> Self {
        Self {
            priority: priority & 0x7,
            drop_eligible: false,
            vlan_id: vlan_id & 0x0fff,
        }
    }

    /// The tag a TCI holds.
    pub fn from_tci(tci: u16) -> Self {
        Self {
            priority: (tci >> 13) as u8,
            drop_eligible: tci & 0x1000 != 0,
            vlan_id: tci & 0x0fff,
        }
    }

    /// The TCI that carries it.
    pub fn tci(self) -> u16 {
        (u16::from(self.priority & 0x7) << 13)
            | if self.drop_eligible { 0x1000 } else { 0 }
            | (self.vlan_id & 0x0fff)
    }
}

impl fmt::Display for VlanTag {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.vlan_id == 0 {
            write!(formatter, "a priority tag, priority {}", self.priority)
        } else {
            write!(
                formatter,
                "a tag for VLAN {}, priority {}",
                self.vlan_id, self.priority
            )
        }
    }
}

/// How a frame was tagged, for messages: "untagged" or the tag.
pub fn describe_tag(tag: Option<VlanTag>) -> String {
    tag.map_or_else(|| "untagged".to_owned(), |tag| tag.to_string())
}

/// A frame seen through its VLAN tag: the tag, if it has one, and the
/// ethertype and payload inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inner<'a> {
    pub tag: Option<VlanTag>,
    pub ethertype: u16,
    pub payload: &'a [u8],
}

/// A frame's ethertype and payload inside its VLAN tag, and the tag; an
/// untagged frame as it is. `None` for a tagged frame too short to hold
/// the tag.
pub fn untag(frame: &Frame) -> Option<Inner<'_>> {
    if frame.ethertype != ETHERTYPE_VLAN {
        return Some(Inner {
            tag: None,
            ethertype: frame.ethertype,
            payload: &frame.payload,
        });
    }
    let [tci_high, tci_low, type_high, type_low, rest @ ..] = frame.payload.as_slice() else {
        return None;
    };
    Some(Inner {
        tag: Some(VlanTag::from_tci(u16::from_be_bytes([*tci_high, *tci_low]))),
        ethertype: u16::from_be_bytes([*type_high, *type_low]),
        payload: rest,
    })
}

/// The stream ID of an AVTP stream data frame, tagged or not, and its
/// tag: a subtype below 0x80, with the stream_id valid bit set.
pub fn stream_frame(frame: &Frame) -> Option<(u64, Option<VlanTag>)> {
    let inner = untag(frame)?;
    if inner.ethertype != AVTP_ETHERTYPE {
        return None;
    }
    let [subtype, flags, ..] = inner.payload else {
        return None;
    };
    if *subtype >= 0x80 || flags & 0x80 == 0 {
        return None;
    }
    let stream_id: [u8; 8] = inner.payload.get(4..12)?.try_into().ok()?;
    Some((u64::from_be_bytes(stream_id), inner.tag))
}

/// A frame carrying `payload` after `ethertype`, behind `tag` if there is
/// one.
pub fn tagged_frame(
    destination: MacAddress,
    source: MacAddress,
    tag: Option<VlanTag>,
    ethertype: u16,
    payload: &[u8],
) -> Frame {
    match tag {
        None => Frame {
            destination,
            source,
            ethertype,
            payload: payload.to_vec(),
        },
        Some(tag) => {
            let mut tagged = Vec::with_capacity(payload.len() + 4);
            tagged.extend_from_slice(&tag.tci().to_be_bytes());
            tagged.extend_from_slice(&ethertype.to_be_bytes());
            tagged.extend_from_slice(payload);
            Frame {
                destination,
                source,
                ethertype: ETHERTYPE_VLAN,
                payload: tagged,
            }
        }
    }
}

/// The beacon (profile 2.3): a `Pdelay_Req` carrying the Endpoint
/// Declaration TLV, from the clock of `source`, to gPTP's address.
pub fn beacon(source: MacAddress, sequence: u16) -> Frame {
    Frame {
        destination: PDELAY_DESTINATION,
        source,
        ethertype: gptp::ETHERTYPE_GPTP,
        payload: gptp::lite::pdelay_request(clock_identity(source), sequence),
    }
}

/// Whether TLVs, as a PTP message carries them after its body, hold the
/// Endpoint Declaration TLV (profile 2.1), of either type the profile
/// accepts.
pub fn has_endpoint_tlv(tlvs: &[u8]) -> bool {
    let mut at = 0;
    while let Some(head) = tlvs.get(at..at + 4) {
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let Some(body) = tlvs.get(at + 4..at + 4 + size) else {
            return false;
        };
        if matches!(kind, 0x8000 | 0x0003)
            && body.len() >= 7
            && body[..7] == gptp::lite::ENDPOINT_TLV[4..11]
        {
            return true;
        }
        at += 4 + size;
    }
    false
}

/// Whether a frame is the beacon: a `Pdelay_Req` with the Endpoint
/// Declaration TLV, to gPTP's address.
pub fn is_beacon(frame: &Frame) -> bool {
    let Some(inner) = untag(frame) else {
        return false;
    };
    if inner.ethertype != gptp::ETHERTYPE_GPTP {
        return false;
    }
    gptp::Message::decode(inner.payload).is_ok_and(|message| {
        message.message_type() == gptp::MessageType::PdelayReq && has_endpoint_tlv(message.tlvs)
    })
}

/// One declaration in a CVU SRP message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CvuDeclaration {
    /// The MSRP attribute type: Talker Advertise, Talker Failed or
    /// Listener.
    pub attribute_type: u8,
    pub event: MrpEvent,
    pub stream_id: u64,
    /// The talker's declaration, for Talker Advertise and Talker Failed.
    pub talker: Option<TalkerDeclaration>,
    /// The listener's state, for Listener.
    pub listener: Option<ListenerState>,
}

impl CvuDeclaration {
    /// Whether it declares (New, JoinIn or JoinMt) rather than withdraws.
    pub fn declares(&self) -> bool {
        self.event.declares()
    }

    /// Whether it withdraws the declaration, with Lv.
    pub fn withdraws(&self) -> bool {
        self.event == MrpEvent::Lv
    }

    /// Whether it is a Talker Failed.
    pub fn failed(&self) -> bool {
        self.attribute_type == TALKER_FAILED
    }
}

/// A CVU SRP message from the DUT, as the tester received it: an AECP
/// vendor unique PDU with CVU SRP's protocol_id (profile 6), tagged or
/// not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CvuSeen {
    pub time: Nanos,
    pub destination: MacAddress,
    pub source: MacAddress,
    pub tag: Option<VlanTag>,
    /// It came as a VENDOR_UNIQUE_RESPONSE; CVU SRP sends commands.
    pub response: bool,
    pub target: EntityId,
    /// The declaring endpoint's entity ID, its controller_entity_id.
    pub sender: EntityId,
    pub sequence: u16,
    /// The payload's first octet, none when the payload is empty.
    pub message_kind: Option<u8>,
    /// The octets of the MSRP message after `message_kind`.
    pub msrp: Vec<u8>,
    pub declarations: Vec<CvuDeclaration>,
}

/// The declarations of an MSRP message alone, from its AttributeType
/// through its EndMark, as CVU SRP carries it.
pub fn msrp_declarations(message: &[u8]) -> Vec<CvuDeclaration> {
    let mut pdu = vec![mrpdu::PROTOCOL_VERSION];
    pdu.extend_from_slice(message);
    pdu.extend_from_slice(&[0, 0]);
    mrpdu::decode(&pdu, &msrp::FORMAT)
        .values
        .into_iter()
        .filter_map(|value| {
            let stream_id = u64::from_be_bytes(value.value.get(..8)?.try_into().ok()?);
            let talker = matches!(value.attribute_type, TALKER_ADVERTISE | TALKER_FAILED)
                .then(|| msrp::decode_talker(value.attribute_type, &value.value, value.event))
                .flatten();
            let listener = (value.attribute_type == LISTENER)
                .then(|| ListenerState::from_number(value.four_packed.unwrap_or(0)));
            Some(CvuDeclaration {
                attribute_type: value.attribute_type,
                event: value.event,
                stream_id,
                talker,
                listener,
            })
        })
        .collect()
}

impl CvuSeen {
    /// The CVU SRP message a received frame carries, tagged or not, if it
    /// carries one.
    pub fn read(received: &Received) -> Option<Self> {
        let inner = untag(&received.frame)?;
        if inner.ethertype != AVTP_ETHERTYPE {
            return None;
        }
        let pdu = VendorUniquePdu::decode(inner.payload).ok()?;
        if pdu.protocol_id != CVU_PROTOCOL_ID {
            return None;
        }
        let (message_kind, msrp) = match pdu.payload.split_first() {
            Some((kind, msrp)) => (Some(*kind), msrp.to_vec()),
            None => (None, Vec::new()),
        };
        Some(Self {
            time: received.time,
            destination: received.frame.destination,
            source: received.frame.source,
            tag: inner.tag,
            response: pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            target: pdu.header.target_entity_id,
            sender: pdu.header.controller_entity_id,
            sequence: pdu.header.sequence_id,
            message_kind,
            declarations: msrp_declarations(&msrp),
            msrp,
        })
    }

    /// Whether it is a talker's message: Talker Advertise or Talker
    /// Failed.
    pub fn from_talker(&self) -> bool {
        matches!(self.message_kind, Some(TALKER_ADVERTISE | TALKER_FAILED))
    }

    /// Whether it is a listener's message.
    pub fn from_listener(&self) -> bool {
        self.message_kind == Some(LISTENER)
    }

    /// Whether it went to every endpoint, to the broadcast address.
    pub fn to_all(&self) -> bool {
        self.destination == BROADCAST
    }

    /// Its declaration about `stream_id`, if it has one.
    pub fn about(&self, stream_id: u64) -> Option<&CvuDeclaration> {
        self.declarations
            .iter()
            .find(|declaration| declaration.stream_id == stream_id)
    }

    /// What is wrong with its format (profile 6, Message format), in
    /// words, or `None` when nothing is.
    pub fn format_problem(&self) -> Option<String> {
        if self.response {
            return Some("is a VENDOR_UNIQUE_RESPONSE; CVU SRP sends commands".to_owned());
        }
        if self.target != EntityId(0) {
            return Some(format!(
                "has target_entity_id {:016x}, not 0",
                self.target.0
            ));
        }
        let Some(kind) = self.message_kind else {
            return Some("has no message_kind".to_owned());
        };
        if !matches!(kind, TALKER_ADVERTISE | TALKER_FAILED | LISTENER) {
            return Some(format!("has message_kind {kind}, not 1, 2 or 3"));
        }
        let Some(&attribute_type) = self.msrp.first() else {
            return Some("carries no MSRP message".to_owned());
        };
        if attribute_type != kind {
            return Some(format!(
                "has message_kind {kind} and an MSRP message of attribute type {attribute_type}"
            ));
        }
        // AttributeType, AttributeLength and AttributeListLength, then the
        // list, which ends with the message's own EndMark.
        let list_length = self
            .msrp
            .get(2..4)
            .map(|octets| usize::from(u16::from_be_bytes([octets[0], octets[1]])));
        if list_length.is_none_or(|length| 4 + length != self.msrp.len())
            || !self.msrp.ends_with(&[0, 0])
        {
            return Some(
                "carries an MSRP message that does not end with its EndMark at its \
                 AttributeListLength"
                    .to_owned(),
            );
        }
        if self.declarations.is_empty() {
            return Some("carries an MSRP message with no declaration that decodes".to_owned());
        }
        None
    }

    /// The message in a few words, for evidence: "Talker Advertise JoinIn
    /// for stream 0x..., to ff:ff:ff:ff:ff:ff, with a tag for VLAN 2".
    pub fn describe(&self) -> String {
        let what: Vec<String> = self
            .declarations
            .iter()
            .map(|declaration| {
                let name = match (declaration.attribute_type, declaration.listener) {
                    (TALKER_ADVERTISE, _) => "Talker Advertise".to_owned(),
                    (TALKER_FAILED, _) => {
                        let code = declaration
                            .talker
                            .and_then(|talker| talker.failure)
                            .map_or(0, |failure| failure.code);
                        format!("Talker Failed (code {code})")
                    }
                    (_, Some(state)) => format!("Listener {}", describe_listener(state)),
                    _ => "a declaration".to_owned(),
                };
                format!(
                    "{name} {:?} for stream {:016x}",
                    declaration.event, declaration.stream_id
                )
            })
            .collect();
        format!(
            "CVU SRP {} (sequence {}), to {}, {}",
            if what.is_empty() {
                "with nothing that decodes".to_owned()
            } else {
                what.join(", ")
            },
            self.sequence,
            self.destination,
            describe_tag(self.tag)
        )
    }
}

/// A listener state as MSRP names it.
pub fn describe_listener(state: ListenerState) -> &'static str {
    match state {
        ListenerState::Ignore => "Ignore",
        ListenerState::AskingFailed => "Asking Failed",
        ListenerState::Ready => "Ready",
        ListenerState::ReadyFailed => "Ready Failed",
    }
}

/// The AECP payload of a CVU SRP command (profile 6, Message format):
/// one MSRP message from `sender`, after its message_kind, with no
/// ProtocolVersion before it nor the MRPDU's EndMark after it.
pub fn cvu_payload(sender: EntityId, sequence: u16, message: &mrpdu::Message) -> Option<Vec<u8>> {
    let pdu = mrpdu::encode(core::slice::from_ref(message), &msrp::FORMAT);
    let msrp = pdu.get(1..pdu.len().checked_sub(2)?)?;
    let mut payload = vec![message.attribute_type];
    payload.extend_from_slice(msrp);
    let command = VendorUniquePdu {
        header: AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: EntityId(0),
            controller_entity_id: sender,
            sequence_id: sequence,
        },
        protocol_id: CVU_PROTOCOL_ID,
        payload: &payload,
    };
    let mut out = vec![0; 1500];
    let length = command.encode(&mut out).ok()?;
    out.truncate(length);
    Some(out)
}

/// The MSRP message giving a listener's state for `stream_id`, or
/// withdrawing it with Lv.
pub fn listener_message(stream_id: u64, state: ListenerState, event: MrpEvent) -> mrpdu::Message {
    mrpdu::Message {
        attribute_type: LISTENER,
        leave_all: false,
        values: vec![(
            stream_id.to_be_bytes().to_vec(),
            event,
            Some(state.number()),
        )],
    }
}

/// The MSRP message declaring a talker's stream, or withdrawing it.
pub fn talker_message(declaration: &TalkerDeclaration, event: MrpEvent) -> mrpdu::Message {
    mrpdu::Message {
        attribute_type: if declaration.failure.is_some() {
            TALKER_FAILED
        } else {
            TALKER_ADVERTISE
        },
        leave_all: false,
        values: vec![(msrp::talker_value(declaration), event, None)],
    }
}

/// A CVU SRP message an endpoint must ignore (profile 6): one sent as a
/// VENDOR_UNIQUE_RESPONSE, as earlier implementations did, or one with
/// another protocol_id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ignorable {
    Response,
    OtherProtocol,
}

/// A protocol_id in the AVB Lite MA-S that CVU SRP is not.
pub const OTHER_PROTOCOL_ID: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0xff];

/// Where an AECP PDU holds its message_type, in the low four bits, and a
/// vendor unique PDU its protocol_id.
const MESSAGE_TYPE_AT: usize = 1;
const PROTOCOL_ID_AT: usize = 22;

/// Makes a CVU SRP command's PDU into one an endpoint must ignore.
pub fn make_ignorable(pdu: &mut [u8], kind: Ignorable) {
    match kind {
        Ignorable::Response => {
            if let Some(octet) = pdu.get_mut(MESSAGE_TYPE_AT) {
                *octet = (*octet & 0xf0) | AecpMessageType::VENDOR_UNIQUE_RESPONSE.0;
            }
        }
        Ignorable::OtherProtocol => {
            if let Some(protocol) = pdu.get_mut(PROTOCOL_ID_AT..PROTOCOL_ID_AT + 6) {
                protocol.copy_from_slice(&OTHER_PROTOCOL_ID);
            }
        }
    }
}

/// The address of the `index`th endpoint the tester emulates, locally
/// administered.
pub fn emulated_mac(index: u8) -> MacAddress {
    MacAddress([0x02, 0x4c, 0x49, 0x54, 0x45, index])
}

/// Receives until `deadline`, until `matches` takes a frame from `port`,
/// giving every other frame back to the harness when done.
fn receive_matching<T>(
    harness: &mut dyn Harness,
    port: PortIndex,
    deadline: Nanos,
    matches: &mut dyn FnMut(&Received) -> Option<T>,
) -> Result<Option<T>, HarnessError> {
    let mut others = Vec::new();
    let found = loop {
        match harness.receive(deadline) {
            Ok(Some((from, received))) => {
                if from == port
                    && let Some(value) = matches(&received)
                {
                    break Ok(Some(value));
                }
                others.push((from, received));
            }
            Ok(None) => break Ok(None),
            Err(error) => break Err(error),
        }
    };
    harness.give_back(others);
    found
}

/// An answer to a status query command: its status, and what follows the
/// command_type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteAnswer {
    pub status: AemStatus,
    pub data: Vec<u8>,
}

/// The tester's side of the AVB Lite status query (profile 2.4):
/// GET_LITE_STATUS and SET_LITE_CONFIG, sent to the DUT's entity as the
/// tester's controller.
#[derive(Debug, Default)]
pub struct LiteController {
    sequence: u16,
}

impl LiteController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sends a status query command, `data` after its command_type, and
    /// gives back the response, whatever its status. It waits 250 ms for
    /// it and sends the command twice at most.
    pub fn exchange(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        name: &'static str,
        command_type: LiteCommandType,
        data: &[u8],
    ) -> Result<LiteAnswer, AtdeccError> {
        let entity = atdecc.entity(harness, port)?;
        let controller = atdecc.controller_id();
        let source = harness.mac(port);
        for _ in 0..COMMAND_TRIES {
            self.sequence = self.sequence.wrapping_add(1);
            let sequence = self.sequence;
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
                status: 0,
                target_entity_id: entity.id,
                controller_entity_id: controller,
                sequence_id: sequence,
            };
            let mut payload = [0; 256];
            let length = header
                .encode(
                    &[&STATUS_PROTOCOL_ID, &command_type.0.to_be_bytes(), data],
                    &mut payload,
                )
                .map_err(|_| AtdeccError::Malformed(name))?;
            harness.send(
                port,
                &Frame {
                    destination: entity.mac,
                    source,
                    ethertype: AVTP_ETHERTYPE,
                    payload: payload[..length].to_vec(),
                },
            )?;
            let deadline = harness.now() + COMMAND_WAIT;
            let answer = receive_matching(harness, port, deadline, &mut |received| {
                let inner = untag(&received.frame)?;
                if inner.ethertype != AVTP_ETHERTYPE {
                    return None;
                }
                let pdu = VendorUniquePdu::decode(inner.payload).ok()?;
                let message = LiteMessage::from_pdu(&pdu).ok()?;
                let ours = pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE
                    && pdu.header.target_entity_id == entity.id
                    && pdu.header.controller_entity_id == controller
                    && pdu.header.sequence_id == sequence
                    && !message.unsolicited
                    && message.command_type == command_type;
                ours.then(|| LiteAnswer {
                    status: AemStatus(pdu.header.status),
                    data: message.data.to_vec(),
                })
            })?;
            if let Some(answer) = answer {
                return Ok(answer);
            }
        }
        Err(AtdeccError::NoResponse(name))
    }

    /// GET_LITE_STATUS for AVB_INTERFACE `interface`, whatever the status
    /// of its answer.
    pub fn query(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
    ) -> Result<LiteAnswer, AtdeccError> {
        self.exchange(
            atdecc,
            harness,
            port,
            "GET_LITE_STATUS",
            LiteCommandType::GET_LITE_STATUS,
            &interface.to_be_bytes(),
        )
    }

    /// GET_LITE_STATUS of the DUT's AVB_INTERFACE on the tester's cable.
    pub fn status(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<LiteStatus, AtdeccError> {
        let interface = atdecc.entity(harness, port)?.interface;
        let answer = self.query(atdecc, harness, port, interface)?;
        if answer.status != AemStatus::SUCCESS {
            return Err(AtdeccError::Refused {
                command: "GET_LITE_STATUS",
                status: answer.status.0,
            });
        }
        LiteStatus::decode(&answer.data).map_err(|_| AtdeccError::Malformed("GET_LITE_STATUS"))
    }

    /// SET_LITE_CONFIG for AVB_INTERFACE `interface`, with `config_flags`
    /// and the reserved octets as given, whatever the status of its
    /// answer.
    pub fn configure(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
        config_flags: u8,
        reserved: [u8; 3],
    ) -> Result<LiteAnswer, AtdeccError> {
        let [high, low] = interface.to_be_bytes();
        let [first, second, third] = reserved;
        self.exchange(
            atdecc,
            harness,
            port,
            "SET_LITE_CONFIG",
            LiteCommandType::SET_LITE_CONFIG,
            &[high, low, config_flags, first, second, third],
        )
    }

    /// Allows or forbids escalation on the DUT's AVB_INTERFACE on the
    /// tester's cable with SET_LITE_CONFIG, and gives back whether the
    /// configuration it answers with allows it.
    pub fn set_escalation(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        allowed: bool,
    ) -> Result<bool, AtdeccError> {
        let interface = atdecc.entity(harness, port)?.interface;
        let flags = if allowed {
            LiteConfigFlags::ESCALATION_ALLOWED.0
        } else {
            0
        };
        let answer = self.configure(atdecc, harness, port, interface, flags, [0; 3])?;
        if answer.status != AemStatus::SUCCESS {
            return Err(AtdeccError::Refused {
                command: "SET_LITE_CONFIG",
                status: answer.status.0,
            });
        }
        let flags = answer
            .data
            .get(2)
            .ok_or(AtdeccError::Malformed("SET_LITE_CONFIG"))?;
        Ok(flags & LiteConfigFlags::ESCALATION_ALLOWED.0 != 0)
    }
}

/// A listener the tester emulates, and the declaration it keeps up.
#[derive(Debug, Clone, Copy)]
struct Listening {
    mac: MacAddress,
    entity: EntityId,
    stream_id: u64,
    talker: MacAddress,
    state: ListenerState,
    tag: Option<VlanTag>,
    /// When it sends its declaration next: JoinTime after a new one, then
    /// every LeaveAllTime.
    next: Nanos,
    /// Whether the next send is the second of a new declaration.
    repeat: bool,
}

/// A stream of the tester's own, which it advertises as an AVB Lite
/// talker: to all, twice JoinTime apart, and again every LeaveAllTime.
#[derive(Debug, Clone, Copy)]
struct Advertising {
    unique_id: u16,
    declaration: TalkerDeclaration,
    tag: Option<VlanTag>,
    next: Nanos,
    repeat: bool,
}

/// Where ACMP goes, untagged (IEEE 1722.1-2021, 8.2.1.1).
pub const ACMP_DESTINATION: MacAddress = MacAddress(atdecc::ADP_ACMP_MULTICAST.0);

/// The AVTP subtype of ACMP.
const SUBTYPE_ACMP: u8 = 0xfc;

/// The ACMP message in a frame, if it carries one.
pub fn acmp_of(frame: &Frame) -> Option<Acmpdu> {
    if frame.ethertype != AVTP_ETHERTYPE || frame.payload.first() != Some(&SUBTYPE_ACMP) {
        return None;
    }
    Acmpdu::decode(&frame.payload).ok()
}

/// Something the [`LitePeer`] saw, given to the test as it happens.
#[derive(Debug)]
pub enum LiteEvent<'a> {
    /// A CVU SRP message from the DUT.
    Cvu(&'a CvuSeen),
    /// An ACMP message from the DUT, after the tester answered it if it
    /// was a probe of the tester's own stream.
    Acmp(&'a Acmpdu),
    /// Any other frame from the DUT, such as its PTP or its beacon.
    Frame(&'a Received),
}

/// The AVB Lite endpoints the tester emulates on one port: one that has
/// fallen back and beacons, from the port's own address, and listeners
/// from addresses of their own, each declaring as CVU SRP asks: at once,
/// again JoinTime later, and again every LeaveAllTime.
pub struct LitePeer {
    port: PortIndex,
    mac: MacAddress,
    beacon_sequence: u16,
    next_beacon: Option<Nanos>,
    /// The link came up and the first beacon waits for the DUT's first
    /// frame, or [`FIRST_BEACON_WAIT`].
    awaiting_dut: bool,
    listening: Vec<Listening>,
    advertising: Vec<Advertising>,
    acmp_sequence: u16,
    /// The CVU SRP sequence_id of each emulated endpoint.
    sequences: Vec<(EntityId, u16)>,
}

impl LitePeer {
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        Self {
            port,
            mac: harness.mac(port),
            beacon_sequence: 0,
            next_beacon: None,
            awaiting_dut: false,
            listening: Vec::new(),
            advertising: Vec::new(),
            acmp_sequence: 0,
            sequences: Vec::new(),
        }
    }

    /// The port's own address, which the beaconing endpoint uses.
    pub fn mac(&self) -> MacAddress {
        self.mac
    }

    /// Starts sending the beacon, now and every 3 s.
    pub fn start_beacons(&mut self, harness: &dyn Harness) {
        self.next_beacon = Some(harness.now());
    }

    pub fn stop_beacons(&mut self) {
        self.next_beacon = None;
    }

    /// Takes the link down for `down_for`, then up again; what the
    /// emulated endpoints declared is gone, as the DUT forgets it too. The
    /// first beacon goes with the DUT's first frame on the new link, or
    /// [`FIRST_BEACON_WAIT`] after it came up.
    pub fn cycle_link(
        &mut self,
        harness: &mut dyn Harness,
        down_for: Nanos,
    ) -> Result<(), HarnessError> {
        harness.set_link(self.port, false)?;
        self.listening.clear();
        harness.wait_until(harness.now() + down_for)?;
        harness.set_link(self.port, true)?;
        if self.next_beacon.is_some() {
            self.next_beacon = Some(harness.now() + FIRST_BEACON_WAIT);
            self.awaiting_dut = true;
        }
        Ok(())
    }

    fn next_sequence(&mut self, entity: EntityId) -> u16 {
        if let Some((_, sequence)) = self.sequences.iter_mut().find(|(id, _)| *id == entity) {
            *sequence = sequence.wrapping_add(1);
            return *sequence;
        }
        self.sequences.push((entity, 1));
        1
    }

    /// Sends one CVU SRP message from the emulated endpoint at `mac`.
    #[allow(clippy::too_many_arguments, reason = "one per field of the message")]
    fn send_cvu(
        &mut self,
        harness: &mut dyn Harness,
        mac: MacAddress,
        entity: EntityId,
        destination: MacAddress,
        tag: Option<VlanTag>,
        message: &mrpdu::Message,
    ) -> Result<Nanos, HarnessError> {
        let sequence = self.next_sequence(entity);
        let payload = cvu_payload(entity, sequence, message)
            .ok_or_else(|| HarnessError::Io("a CVU SRP message did not encode".to_owned()))?;
        let frame = tagged_frame(destination, mac, tag, AVTP_ETHERTYPE, &payload);
        harness.send(self.port, &frame)
    }

    /// Declares a listener at `mac` in `state` for `stream_id`, to its
    /// talker at `talker`, behind `tag`: sent now, again JoinTime later,
    /// and kept up every LeaveAllTime until withdrawn. Declaring it again
    /// with another state sends the change at once.
    pub fn listen(
        &mut self,
        harness: &mut dyn Harness,
        mac: MacAddress,
        stream_id: u64,
        talker: MacAddress,
        state: ListenerState,
        tag: Option<VlanTag>,
    ) -> Result<Nanos, HarnessError> {
        let entity = EntityId::from_mac(atdecc::MacAddress(mac.0));
        let message = listener_message(stream_id, state, MrpEvent::New);
        let sent = self.send_cvu(harness, mac, entity, talker, tag, &message)?;
        let listening = Listening {
            mac,
            entity,
            stream_id,
            talker,
            state,
            tag,
            next: sent + JOIN_TIME,
            repeat: true,
        };
        match self
            .listening
            .iter_mut()
            .find(|known| known.mac == mac && known.stream_id == stream_id)
        {
            Some(known) => *known = listening,
            None => self.listening.push(listening),
        }
        Ok(sent)
    }

    /// Declares a listener at `mac` Ready for `stream_id` in a message the
    /// DUT must ignore, sent twice JoinTime apart and not kept up.
    #[allow(clippy::too_many_arguments, reason = "one per field of the message")]
    pub fn listen_ignorable(
        &mut self,
        harness: &mut dyn Harness,
        mac: MacAddress,
        stream_id: u64,
        talker: MacAddress,
        tag: Option<VlanTag>,
        kind: Ignorable,
    ) -> Result<Nanos, HarnessError> {
        let entity = EntityId::from_mac(atdecc::MacAddress(mac.0));
        let mut sent = harness.now();
        for event in [MrpEvent::New, MrpEvent::JoinIn] {
            let message = listener_message(stream_id, ListenerState::Ready, event);
            let sequence = self.next_sequence(entity);
            let mut payload = cvu_payload(entity, sequence, &message)
                .ok_or_else(|| HarnessError::Io("a CVU SRP message did not encode".to_owned()))?;
            make_ignorable(&mut payload, kind);
            let frame = tagged_frame(talker, mac, tag, AVTP_ETHERTYPE, &payload);
            sent = harness.send(self.port, &frame)?;
            harness.wait_until(sent + JOIN_TIME)?;
        }
        Ok(sent)
    }

    /// The tester's entity ID, which its talker and its controller use.
    pub fn entity(&self) -> EntityId {
        EntityId::from_mac(atdecc::MacAddress(self.mac.0))
    }

    /// The stream ID of the tester's stream output `unique_id`: the port's
    /// address, then the unique ID.
    pub fn stream_id(&self, unique_id: u16) -> u64 {
        let [a, b, c, d, e, f] = self.mac.0;
        let [high, low] = unique_id.to_be_bytes();
        u64::from_be_bytes([a, b, c, d, e, f, high, low])
    }

    /// Advertises the tester's stream output `unique_id` as `declaration`
    /// says, with the stream ID [`Self::stream_id`] gives: to all, at once,
    /// again JoinTime later and again every LeaveAllTime, behind `tag`. The
    /// tester answers the DUT's CONNECT_TX probes for it. The stream ID.
    pub fn advertise(
        &mut self,
        harness: &mut dyn Harness,
        unique_id: u16,
        declaration: TalkerDeclaration,
        tag: Option<VlanTag>,
    ) -> Result<u64, HarnessError> {
        let declaration = TalkerDeclaration {
            stream_id: self.stream_id(unique_id),
            ..declaration
        };
        let message = talker_message(&declaration, MrpEvent::New);
        let sent = self.send_cvu(harness, self.mac, self.entity(), BROADCAST, tag, &message)?;
        let advertising = Advertising {
            unique_id,
            declaration,
            tag,
            next: sent + JOIN_TIME,
            repeat: true,
        };
        match self
            .advertising
            .iter_mut()
            .find(|known| known.unique_id == unique_id)
        {
            Some(known) => *known = advertising,
            None => self.advertising.push(advertising),
        }
        Ok(declaration.stream_id)
    }

    /// Withdraws the tester's stream output `unique_id` with an Lv to all,
    /// sent once.
    pub fn stop_advertising(
        &mut self,
        harness: &mut dyn Harness,
        unique_id: u16,
    ) -> Result<(), HarnessError> {
        let Some(index) = self
            .advertising
            .iter()
            .position(|known| known.unique_id == unique_id)
        else {
            return Ok(());
        };
        let advertising = self.advertising.remove(index);
        let message = talker_message(&advertising.declaration, MrpEvent::Lv);
        self.send_cvu(
            harness,
            self.mac,
            self.entity(),
            BROADCAST,
            advertising.tag,
            &message,
        )?;
        Ok(())
    }

    /// Sends `pdu` to ACMP's multicast address, untagged.
    pub fn send_acmp(
        &mut self,
        harness: &mut dyn Harness,
        pdu: &Acmpdu,
    ) -> Result<Nanos, HarnessError> {
        let mut payload = vec![0; pdu.encoded_len()];
        let length = pdu
            .encode(&mut payload)
            .map_err(|_| HarnessError::Io("an ACMP message did not encode".to_owned()))?;
        payload.truncate(length);
        let frame = Frame {
            destination: ACMP_DESTINATION,
            source: self.mac,
            ethertype: AVTP_ETHERTYPE,
            payload,
        };
        harness.send(self.port, &frame)
    }

    /// As the DUT's controller, binds its stream input
    /// `listener_unique_id` to the tester's stream output
    /// `talker_unique_id` with CONNECT_RX, or unbinds it with DISCONNECT_RX
    /// for none, and runs until the DUT answers, handing everything else
    /// to `observer`. The answer, or none when the command's timeout
    /// passed or `observer` said stop first.
    pub fn bind(
        &mut self,
        harness: &mut dyn Harness,
        dut: EntityId,
        listener_unique_id: u16,
        talker_unique_id: Option<u16>,
        observer: &mut dyn FnMut(&LiteEvent) -> Control,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        let message_type = if talker_unique_id.is_some() {
            AcmpMessageType::CONNECT_RX_COMMAND
        } else {
            AcmpMessageType::DISCONNECT_RX_COMMAND
        };
        self.acmp_sequence = self.acmp_sequence.wrapping_add(1);
        let entity = self.entity();
        let command = Acmpdu::command(
            message_type,
            entity,
            (entity, talker_unique_id.unwrap_or(0)),
            (dut, listener_unique_id),
            self.acmp_sequence,
        );
        let sent = self.send_acmp(harness, &command)?;
        let wait = Nanos::from(message_type.timeout_ms().unwrap_or(4500)) * MILLISECOND;
        let mut answer = None;
        self.run_until(harness, sent + wait, &mut |event| {
            if let LiteEvent::Acmp(pdu) = event
                && command.is_answered_by(pdu)
            {
                answer = Some(**pdu);
                return Control::Stop;
            }
            observer(event)
        })?;
        Ok(answer)
    }

    /// Answers the DUT's CONNECT_TX probe of a stream output of the
    /// tester's: its stream ID, destination and VLAN as advertised.
    fn answer_probe(
        &mut self,
        harness: &mut dyn Harness,
        pdu: &Acmpdu,
    ) -> Result<(), HarnessError> {
        if pdu.message_type != AcmpMessageType::CONNECT_TX_COMMAND
            || pdu.talker_entity_id != self.entity()
        {
            return Ok(());
        }
        let mut response = *pdu;
        response.message_type = AcmpMessageType::CONNECT_TX_RESPONSE;
        match self
            .advertising
            .iter()
            .find(|advertising| advertising.unique_id == pdu.talker_unique_id)
        {
            Some(advertising) => {
                response.status = AcmpStatus::SUCCESS;
                response.stream_id = StreamId(advertising.declaration.stream_id);
                response.stream_dest_mac =
                    atdecc::MacAddress(advertising.declaration.destination.0);
                response.stream_vlan_id = advertising.declaration.vlan_id;
                response.connection_count = 1;
            }
            None => response.status = AcmpStatus::TALKER_UNKNOWN_ID,
        }
        self.send_acmp(harness, &response)?;
        Ok(())
    }

    /// Withdraws the listener at `mac` from `stream_id` with Lv, sent once.
    pub fn withdraw(
        &mut self,
        harness: &mut dyn Harness,
        mac: MacAddress,
        stream_id: u64,
    ) -> Result<(), HarnessError> {
        let Some(index) = self
            .listening
            .iter()
            .position(|known| known.mac == mac && known.stream_id == stream_id)
        else {
            return Ok(());
        };
        let listening = self.listening.remove(index);
        let message = listener_message(stream_id, listening.state, MrpEvent::Lv);
        self.send_cvu(
            harness,
            mac,
            listening.entity,
            listening.talker,
            listening.tag,
            &message,
        )?;
        Ok(())
    }

    /// Sends what is due by now: the beacon, and the emulated listeners'
    /// second sends and refreshes.
    fn send_due(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        let now = harness.now();
        if let Some(due) = self.next_beacon
            && due <= now
        {
            let frame = beacon(self.mac, self.beacon_sequence);
            self.beacon_sequence = self.beacon_sequence.wrapping_add(1);
            harness.send(self.port, &frame)?;
            self.next_beacon = Some(now + BEACON_INTERVAL);
            self.awaiting_dut = false;
        }
        for index in 0..self.listening.len() {
            let listening = self.listening[index];
            if listening.next > now {
                continue;
            }
            let event = if listening.repeat {
                MrpEvent::New
            } else {
                MrpEvent::JoinIn
            };
            let message = listener_message(listening.stream_id, listening.state, event);
            let sent = self.send_cvu(
                harness,
                listening.mac,
                listening.entity,
                listening.talker,
                listening.tag,
                &message,
            )?;
            // A refresh goes twice, JoinTime apart, as a new one does.
            let (next, repeat) = if listening.repeat {
                (sent + LEAVE_ALL_TIME - JOIN_TIME, false)
            } else {
                (sent + JOIN_TIME, true)
            };
            self.listening[index].next = next;
            self.listening[index].repeat = repeat;
        }
        for index in 0..self.advertising.len() {
            let advertising = self.advertising[index];
            if advertising.next > now {
                continue;
            }
            let message = talker_message(&advertising.declaration, MrpEvent::JoinIn);
            let sent = self.send_cvu(
                harness,
                self.mac,
                self.entity(),
                BROADCAST,
                advertising.tag,
                &message,
            )?;
            let (next, repeat) = if advertising.repeat {
                (sent + LEAVE_ALL_TIME - JOIN_TIME, false)
            } else {
                (sent + JOIN_TIME, true)
            };
            self.advertising[index].next = next;
            self.advertising[index].repeat = repeat;
        }
        Ok(())
    }

    /// When something is next due to be sent.
    fn next_due(&self) -> Option<Nanos> {
        self.listening
            .iter()
            .map(|listening| listening.next)
            .chain(self.advertising.iter().map(|advertising| advertising.next))
            .chain(self.next_beacon)
            .min()
    }

    /// Runs the emulated endpoints until `deadline`, or until `observer`
    /// says stop, handing it every frame the DUT sends on the port.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&LiteEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            self.send_due(harness)?;
            let now = harness.now();
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let wake = self.next_due().map_or(deadline, |due| due.min(deadline));
            let Some((port, received)) = harness.receive(wake.max(now))? else {
                continue;
            };
            if port != self.port {
                continue;
            }
            if self.awaiting_dut && received.frame.source != self.mac {
                self.awaiting_dut = false;
                if self.next_beacon.is_some() {
                    self.next_beacon = Some(harness.now());
                }
            }
            let control = if let Some(pdu) = acmp_of(&received.frame) {
                self.answer_probe(harness, &pdu)?;
                observer(&LiteEvent::Acmp(&pdu))
            } else {
                match CvuSeen::read(&received) {
                    Some(seen) => observer(&LiteEvent::Cvu(&seen)),
                    None => observer(&LiteEvent::Frame(&received)),
                }
            };
            if control == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn received(frame: Frame) -> Received {
        Received { frame, time: 7 }
    }

    fn declaration() -> TalkerDeclaration {
        TalkerDeclaration {
            stream_id: 0x0200_5e10_0001_0000,
            destination: atdecc::MacAddress([0; 6]),
            vlan_id: 2,
            max_frame_size: 216,
            max_interval_frames: 1,
            priority: 5,
            rank: true,
            accumulated_latency: 125_000,
            failure: None,
            event: MrpEvent::New,
        }
    }

    #[test]
    fn tags_round_trip() {
        let tag = VlanTag::new(5, 2);
        assert_eq!(tag.tci(), 0xa002);
        assert_eq!(VlanTag::from_tci(0xa002), tag);
        let frame = tagged_frame(BROADCAST, emulated_mac(1), Some(tag), 0x22f0, &[1, 2]);
        assert_eq!(frame.ethertype, ETHERTYPE_VLAN);
        let inner = untag(&frame).unwrap();
        assert_eq!(
            (inner.tag, inner.ethertype, inner.payload),
            (Some(tag), 0x22f0, &[1, 2][..])
        );
        let plain = tagged_frame(BROADCAST, emulated_mac(1), None, 0x22f0, &[1]);
        assert_eq!(untag(&plain).unwrap().tag, None);
    }

    #[test]
    fn reads_what_it_writes() {
        let message = talker_message(&declaration(), MrpEvent::JoinIn);
        let payload = cvu_payload(EntityId(9), 4, &message).unwrap();
        let frame = tagged_frame(
            BROADCAST,
            emulated_mac(2),
            Some(VlanTag::new(5, 2)),
            AVTP_ETHERTYPE,
            &payload,
        );
        let seen = CvuSeen::read(&received(frame)).unwrap();
        assert_eq!(seen.format_problem(), None, "{}", seen.describe());
        assert!(seen.from_talker() && seen.to_all());
        assert_eq!((seen.sender, seen.sequence), (EntityId(9), 4));
        let talker = seen.about(declaration().stream_id).unwrap().talker.unwrap();
        assert_eq!(talker.max_frame_size, 216);

        let ready = listener_message(7, ListenerState::Ready, MrpEvent::New);
        let payload = cvu_payload(EntityId(9), 5, &ready).unwrap();
        let frame = tagged_frame(emulated_mac(3), emulated_mac(2), None, 0x22f0, &payload);
        let seen = CvuSeen::read(&received(frame)).unwrap();
        assert_eq!(seen.format_problem(), None);
        assert_eq!(seen.about(7).unwrap().listener, Some(ListenerState::Ready));
    }

    #[test]
    fn reads_a_stream_frame_tagged_or_not() {
        let mut pdu = vec![0; 32];
        pdu[0] = 0x02;
        pdu[1] = 0x81;
        pdu[4..12].copy_from_slice(&7u64.to_be_bytes());
        let tag = Some(VlanTag::new(5, 2));
        let tagged = tagged_frame(BROADCAST, UNICAST, tag, AVTP_ETHERTYPE, &pdu);
        assert_eq!(stream_frame(&tagged), Some((7, tag)));
        let untagged = tagged_frame(BROADCAST, UNICAST, None, AVTP_ETHERTYPE, &pdu);
        assert_eq!(stream_frame(&untagged), Some((7, None)));
        pdu[0] = 0xfb;
        let control = tagged_frame(BROADCAST, UNICAST, None, AVTP_ETHERTYPE, &pdu);
        assert_eq!(stream_frame(&control), None);
    }

    #[test]
    fn makes_messages_to_ignore() {
        let ready = listener_message(7, ListenerState::Ready, MrpEvent::New);
        let mut response = cvu_payload(EntityId(9), 5, &ready).unwrap();
        let mut other = response.clone();
        make_ignorable(&mut response, Ignorable::Response);
        make_ignorable(&mut other, Ignorable::OtherProtocol);
        let response = VendorUniquePdu::decode(&response).unwrap();
        assert_eq!(
            response.header.message_type,
            AecpMessageType::VENDOR_UNIQUE_RESPONSE
        );
        assert_eq!(response.protocol_id, CVU_PROTOCOL_ID);
        let other = VendorUniquePdu::decode(&other).unwrap();
        assert_eq!(
            other.header.message_type,
            AecpMessageType::VENDOR_UNIQUE_COMMAND
        );
        assert_eq!(other.protocol_id, OTHER_PROTOCOL_ID);
        assert_eq!(other.header.sequence_id, 5);
    }

    #[test]
    fn finds_the_endpoint_tlv() {
        let frame = beacon(emulated_mac(1), 3);
        assert!(is_beacon(&frame));
        let message = gptp::Message::decode(&frame.payload).unwrap();
        assert!(has_endpoint_tlv(message.tlvs));
        assert!(!has_endpoint_tlv(&[]));
        // The earlier type, 0x0003, with a length of 7 and no pad.
        let mut earlier = gptp::lite::ENDPOINT_TLV[..11].to_vec();
        earlier[..4].copy_from_slice(&[0x00, 0x03, 0x00, 0x07]);
        assert!(has_endpoint_tlv(&earlier));
    }
}
