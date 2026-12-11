//! The tester's side of AVB Wireless's status query (AVB Wireless Profile
//! §5): GET_WIRELESS_STATUS and SET_WIRELESS_CONFIG, which are AECP vendor
//! unique commands under the AVB Lite MA-S, and the AEM commands a test
//! of a wireless interface needs besides: GET_AVB_INFO of any
//! AVB_INTERFACE, and registering for unsolicited notifications.
//!
//! [`Atdecc`] finds the DUT's entity and sends the AEM commands. As there,
//! every other frame received while waiting for an answer is given back
//! to the harness.

use atdecc::acmp::{AcmpFlags, AcmpMessageType, AcmpStatus, Acmpdu};
use atdecc::aem::{self, Addressing};
use atdecc::wireless::{
    WIRELESS_PROTOCOL_ID, WirelessCommandType, WirelessMessage, encode_get_wireless_status,
    encode_set_wireless_config,
};
use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, EncodeError,
    EntityCapabilities, EntityId, MacAddress as AtdeccMac, StreamId, VendorUniquePdu,
};

use crate::atdecc::{ADP_DESTINATION, Atdecc, AtdeccError, AvbInfo, ETHERTYPE, Entity};
use crate::{Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received};

pub use atdecc::AemStatus;
pub use atdecc::wireless::{
    AsCapableReason, Band, Station, StationFlags, TimeMode, WirelessConfigFlags, WirelessFlags,
    WirelessStatus,
};

/// How long the DUT has to answer a command, and how many times it is
/// sent, as for AEM commands (IEEE 1722.1-2021, 9.2.1.2.5).
const COMMAND_WAIT: Nanos = 250 * MILLISECOND;
const COMMAND_TRIES: u32 = 2;

/// The AVB_INTERFACE indexes the tester asks, from 0, when it looks for
/// the wireless one.
pub const MOST_INTERFACES: u16 = 16;

/// The flags bits GET_WIRELESS_STATUS defines; the others are zero.
pub const DEFINED_FLAGS: u8 = 0x3f;

/// An answer to GET_WIRELESS_STATUS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReply {
    /// The AECP status: SUCCESS, or why there is no status.
    pub status: AemStatus,
    /// The status, with SUCCESS, if it decodes.
    pub wireless: Option<WirelessStatus>,
    /// The access point's station list, as far as the response holds it.
    pub stations: Vec<Station>,
    /// The octets after the command type, as received.
    pub data: Vec<u8>,
}

/// An answer to SET_WIRELESS_CONFIG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReply {
    /// The AECP status.
    pub status: AemStatus,
    /// The configuration the response carries, after the command was
    /// applied, if it has one.
    pub flags: Option<WirelessConfigFlags>,
    /// The octets after the command type, as received: the interface,
    /// `config_flags` and the reserved field.
    pub data: Vec<u8>,
}

impl ConfigReply {
    /// The reserved octets after `config_flags`, if the response has them.
    pub fn reserved(&self) -> Option<&[u8]> {
        self.data.get(3..6)
    }
}

/// What the tester found when it looked for the wireless AVB_INTERFACE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    /// The wireless interface and its status, once one answered SUCCESS.
    pub found: Option<(u16, StatusReply)>,
    /// Each interface asked, and its answer's status.
    pub asked: Vec<(u16, AemStatus)>,
}

/// An AEM status's name, for messages.
pub fn status_name(status: AemStatus) -> String {
    status
        .name()
        .map_or_else(|| format!("status {}", status.0), str::to_owned)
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

/// A status query response, as [`wireless_response`] reads it.
struct Response {
    header: AecpHeader,
    unsolicited: bool,
    command_type: WirelessCommandType,
    /// The octets after the command type.
    data: Vec<u8>,
}

/// The status query response a frame carries, if it is a vendor unique
/// response of the wireless protocol from `entity` to `controller`.
fn wireless_response(
    received: &Received,
    entity: EntityId,
    controller: EntityId,
) -> Option<Response> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let pdu = VendorUniquePdu::decode(&received.frame.payload).ok()?;
    let ours = pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE
        && pdu.header.target_entity_id == entity
        && pdu.header.controller_entity_id == controller
        && pdu.protocol_id == WIRELESS_PROTOCOL_ID;
    if !ours {
        return None;
    }
    let message = WirelessMessage::from_pdu(&pdu).ok()?;
    Some(Response {
        header: pdu.header,
        unsolicited: message.unsolicited,
        command_type: message.command_type,
        data: message.data.to_vec(),
    })
}

/// An unsolicited GET_WIRELESS_STATUS response from `entity` to the
/// registered `controller`, if the frame is one.
pub fn unsolicited_status(
    received: &Received,
    entity: EntityId,
    controller: EntityId,
) -> Option<WirelessStatus> {
    let response = wireless_response(received, entity, controller)?;
    let wanted = response.unsolicited
        && response.command_type == WirelessCommandType::GET_WIRELESS_STATUS
        && response.header.status == AemStatus::SUCCESS.0;
    if !wanted {
        return None;
    }
    WirelessStatus::decode(&response.data).ok()
}

/// Waits until `deadline` for an unsolicited GET_WIRELESS_STATUS response
/// from the DUT's entity on `port` to the tester's controller, and gives
/// it back with the time it came.
pub fn wait_unsolicited(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    deadline: Nanos,
) -> Result<Option<(Nanos, WirelessStatus)>, AtdeccError> {
    let entity = atdecc.entity(harness, port)?.id;
    let controller = atdecc.controller_id();
    let found = receive_matching(harness, port, deadline, &mut |received| {
        unsolicited_status(received, entity, controller).map(|status| (received.time, status))
    })?;
    Ok(found)
}

/// GET_AVB_INFO of any AVB_INTERFACE of the DUT's entity on `port`.
pub fn avb_info_of(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    interface: u16,
) -> Result<AvbInfo, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_AVB_INFO",
        AemCommandType::GET_AVB_INFO,
        &|addressing, out| aem::encode_get_avb_info(addressing, interface, out),
    )?;
    AvbInfo::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_AVB_INFO"))
}

/// Registers the tester's controller for the DUT's unsolicited
/// notifications.
pub fn register_unsolicited(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<(), AtdeccError> {
    atdecc
        .command(
            harness,
            port,
            "REGISTER_UNSOLICITED_NOTIFICATION",
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION,
            &|addressing, out| aem::encode_register_unsolicited(addressing, out),
        )
        .map(|_| ())
}

/// Encodes DEREGISTER_UNSOLICITED_NOTIFICATION.
fn encode_deregister(addressing: Addressing, out: &mut [u8]) -> Result<usize, EncodeError> {
    AemPdu {
        header: AecpHeader {
            message_type: AecpMessageType::AEM_COMMAND,
            status: AemStatus::SUCCESS.0,
            target_entity_id: addressing.target,
            controller_entity_id: addressing.controller,
            sequence_id: addressing.sequence_id,
        },
        unsolicited: false,
        controller_request: false,
        command_type: AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION,
        payload: &[],
    }
    .encode(out)
}

/// Takes the tester's controller off the DUT's list for unsolicited
/// notifications.
pub fn deregister_unsolicited(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<(), AtdeccError> {
    atdecc
        .command(
            harness,
            port,
            "DEREGISTER_UNSOLICITED_NOTIFICATION",
            AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION,
            &encode_deregister,
        )
        .map(|_| ())
}

/// Writes a status query command, given its target, controller and
/// sequence ID, into a buffer, and gives back its length.
type EncodeQuery<'a> =
    dyn Fn(EntityId, EntityId, u16, &mut [u8]) -> Result<usize, EncodeError> + 'a;

/// The tester's status queries to the DUT, with a sequence of their own.
#[derive(Debug, Clone)]
pub struct WirelessQuery {
    sequence: u16,
}

impl Default for WirelessQuery {
    fn default() -> Self {
        Self::new()
    }
}

impl WirelessQuery {
    /// Queries whose sequence IDs start apart from the AEM commands'.
    pub fn new() -> Self {
        Self { sequence: 0x8000 }
    }

    /// Sends a status query command to the DUT's entity on `port` and
    /// gives back the response's status and the octets after its command
    /// type. It waits 250 ms for the answer, sends the command twice at
    /// most, and waits longer when the entity answers IN_PROGRESS.
    fn exchange(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        name: &'static str,
        command_type: WirelessCommandType,
        encode: &EncodeQuery,
    ) -> Result<(AemStatus, Vec<u8>), AtdeccError> {
        let entity = atdecc.entity(harness, port)?;
        let controller = atdecc.controller_id();
        let source = harness.mac(port);
        for _ in 0..COMMAND_TRIES {
            self.sequence = self.sequence.wrapping_add(1);
            let sequence = self.sequence;
            let mut payload = [0; 128];
            let length = encode(entity.id, controller, sequence, &mut payload)
                .map_err(|_| AtdeccError::Malformed(name))?;
            harness.send(
                port,
                &Frame {
                    destination: entity.mac,
                    source,
                    ethertype: ETHERTYPE,
                    payload: payload[..length].to_vec(),
                },
            )?;
            let mut deadline = harness.now() + COMMAND_WAIT;
            loop {
                let answer = receive_matching(harness, port, deadline, &mut |received| {
                    let response = wireless_response(received, entity.id, controller)?;
                    (!response.unsolicited
                        && response.header.sequence_id == sequence
                        && response.command_type == command_type)
                        .then_some((AemStatus(response.header.status), response.data))
                })?;
                match answer {
                    None => break,
                    Some((status, _)) if status == AemStatus::IN_PROGRESS => {
                        deadline = harness.now() + COMMAND_WAIT;
                    }
                    Some(answer) => return Ok(answer),
                }
            }
        }
        Err(AtdeccError::NoResponse(name))
    }

    /// GET_WIRELESS_STATUS of an AVB_INTERFACE of the DUT's entity on
    /// `port`, whatever status it answers with.
    pub fn status(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
    ) -> Result<StatusReply, AtdeccError> {
        let (status, data) = self.exchange(
            atdecc,
            harness,
            port,
            "GET_WIRELESS_STATUS",
            WirelessCommandType::GET_WIRELESS_STATUS,
            &|target, controller, sequence, out| {
                encode_get_wireless_status(target, controller, sequence, interface, out)
            },
        )?;
        let wireless = if status == AemStatus::SUCCESS {
            Some(
                WirelessStatus::decode(&data)
                    .map_err(|_| AtdeccError::Malformed("GET_WIRELESS_STATUS"))?,
            )
        } else {
            None
        };
        let stations = wireless
            .map(|wireless| wireless.stations(&data).collect())
            .unwrap_or_default();
        Ok(StatusReply {
            status,
            wireless,
            stations,
            data,
        })
    }

    /// SET_WIRELESS_CONFIG of an AVB_INTERFACE of the DUT's entity on
    /// `port`, whatever status it answers with.
    pub fn set_config(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
        flags: WirelessConfigFlags,
    ) -> Result<ConfigReply, AtdeccError> {
        let (status, data) = self.exchange(
            atdecc,
            harness,
            port,
            "SET_WIRELESS_CONFIG",
            WirelessCommandType::SET_WIRELESS_CONFIG,
            &|target, controller, sequence, out| {
                encode_set_wireless_config(target, controller, sequence, interface, flags, out)
            },
        )?;
        Ok(ConfigReply {
            status,
            flags: data.get(2).map(|flags| WirelessConfigFlags(*flags)),
            data,
        })
    }

    /// SET_WIRELESS_CONFIG with `config` as the four octets after the
    /// interface, `config_flags` and the reserved field, whatever their
    /// bits: for the answers to reserved bits set.
    pub fn set_config_octets(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        interface: u16,
        config: [u8; 4],
    ) -> Result<ConfigReply, AtdeccError> {
        let (status, data) = self.exchange(
            atdecc,
            harness,
            port,
            "SET_WIRELESS_CONFIG",
            WirelessCommandType::SET_WIRELESS_CONFIG,
            &|target, controller, sequence, out| {
                let mut payload = WirelessCommandType::SET_WIRELESS_CONFIG
                    .0
                    .to_be_bytes()
                    .to_vec();
                payload.extend_from_slice(&interface.to_be_bytes());
                payload.extend_from_slice(&config);
                VendorUniquePdu {
                    header: AecpHeader {
                        message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
                        status: 0,
                        target_entity_id: target,
                        controller_entity_id: controller,
                        sequence_id: sequence,
                    },
                    protocol_id: WIRELESS_PROTOCOL_ID,
                    payload: &payload,
                }
                .encode(out)
            },
        )?;
        Ok(ConfigReply {
            status,
            flags: data.get(2).map(|flags| WirelessConfigFlags(*flags)),
            data,
        })
    }

    /// Finds the wireless AVB_INTERFACE of the DUT's entity on `port`: the
    /// one the PICS names, or else the first, from 0, that answers
    /// GET_WIRELESS_STATUS with SUCCESS. It stops at an interface the
    /// entity does not have (NO_SUCH_DESCRIPTOR), or at any status but
    /// NOT_SUPPORTED, which an interface that is not wireless answers.
    pub fn find_interface(
        &mut self,
        atdecc: &mut Atdecc,
        harness: &mut dyn Harness,
        port: PortIndex,
        named: Option<u16>,
    ) -> Result<Search, AtdeccError> {
        let mut search = Search {
            found: None,
            asked: Vec::new(),
        };
        let candidates = match named {
            Some(interface) => interface..interface.saturating_add(1),
            None => 0..MOST_INTERFACES,
        };
        for interface in candidates {
            let reply = self.status(atdecc, harness, port, interface)?;
            search.asked.push((interface, reply.status));
            if reply.status == AemStatus::SUCCESS {
                search.found = Some((interface, reply));
                break;
            }
            if reply.status != AemStatus::NOT_SUPPORTED {
                break;
            }
        }
        Ok(search)
    }
}

/// How long the tester waits for the entity the PICS names to answer a
/// directed ENTITY_DISCOVER.
const NAMED_DISCOVER_WAIT: Nanos = 3_000 * MILLISECOND;

/// An entity ID as a PICS writes it: 16 hexadecimal digits, with or
/// without `0x`, and with or without `:` or `-` between octets.
pub fn parse_entity_id(text: &str) -> Option<EntityId> {
    let trimmed = text.trim();
    let digits: String = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed)
        .chars()
        .filter(|character| *character != ':' && *character != '-')
        .collect();
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    u64::from_str_radix(&digits, 16).ok().map(EntityId)
}

/// The entity `id` advertises, if a frame is its ENTITY_AVAILABLE.
fn advertised_by(received: &Received, id: EntityId) -> Option<Entity> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let adpdu = Adpdu::decode(&received.frame.payload).ok()?;
    if adpdu.message_type != AdpMessageType::ENTITY_AVAILABLE || adpdu.entity_id != id {
        return None;
    }
    let interface = if adpdu
        .entity_capabilities
        .contains(EntityCapabilities::AEM_INTERFACE_INDEX_VALID)
    {
        adpdu.interface_index
    } else {
        0
    };
    Some(Entity {
        id,
        mac: received.frame.source,
        interface,
    })
}

/// The DUT's entity on `port`. Where several entities answer there, as
/// when the stations' ADP crosses an access point, it is the one the
/// PICS names in `named` (`device.entity_id`), asked for by its ID.
pub fn dut_entity(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    named: &str,
) -> Result<Entity, AtdeccError> {
    let ids = match atdecc.entity(harness, port) {
        Err(AtdeccError::SeveralEntities(ids)) => ids,
        other => return other,
    };
    let Some(id) = parse_entity_id(named).filter(|id| ids.contains(id)) else {
        return Err(AtdeccError::SeveralEntities(ids));
    };
    let discover = Adpdu::discover(id)
        .to_bytes()
        .map_err(|_| AtdeccError::Malformed("ENTITY_DISCOVER"))?;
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
    let deadline = harness.now() + NAMED_DISCOVER_WAIT;
    let entity = receive_matching(harness, port, deadline, &mut |received| {
        advertised_by(received, id)
    })?
    .ok_or(AtdeccError::NoEntity)?;
    atdecc.assume_entity(port, entity);
    Ok(entity)
}

/// Sends LOCK_ENTITY, or with `unlock` its undoing, to `entity` on `port`
/// as the controller `controller`, another than the tester's own, and
/// gives back the status of its answer, if one came.
pub fn lock_entity_as(
    harness: &mut dyn Harness,
    port: PortIndex,
    entity: Entity,
    controller: EntityId,
    unlock: bool,
    sequence: u16,
) -> Result<Option<AemStatus>, HarnessError> {
    let addressing = Addressing {
        target: entity.id,
        controller,
        sequence_id: sequence,
    };
    let mut payload = [0; 64];
    let Ok(length) = aem::encode_lock_entity(addressing, unlock, &mut payload) else {
        return Ok(None);
    };
    let source = harness.mac(port);
    for _ in 0..COMMAND_TRIES {
        harness.send(
            port,
            &Frame {
                destination: entity.mac,
                source,
                ethertype: ETHERTYPE,
                payload: payload[..length].to_vec(),
            },
        )?;
        let deadline = harness.now() + COMMAND_WAIT;
        let answer = receive_matching(harness, port, deadline, &mut |received| {
            if received.frame.ethertype != ETHERTYPE {
                return None;
            }
            let pdu = AemPdu::decode(&received.frame.payload).ok()?;
            let ours = pdu.header.message_type == AecpMessageType::AEM_RESPONSE
                && pdu.header.target_entity_id == entity.id
                && pdu.header.controller_entity_id == controller
                && pdu.header.sequence_id == sequence
                && pdu.command_type == AemCommandType::LOCK_ENTITY;
            ours.then_some(AemStatus(pdu.header.status))
        })?;
        if answer.is_some() {
            return Ok(answer);
        }
    }
    Ok(None)
}

/// A GET_WIRELESS_STATUS response, solicited or not, in an AECPDU's
/// octets: whether it was unsolicited, and the status.
pub fn status_response(payload: &[u8]) -> Option<(bool, WirelessStatus)> {
    let pdu = VendorUniquePdu::decode(payload).ok()?;
    if pdu.header.message_type != AecpMessageType::VENDOR_UNIQUE_RESPONSE
        || pdu.header.status != AemStatus::SUCCESS.0
    {
        return None;
    }
    let message = WirelessMessage::from_pdu(&pdu).ok()?;
    if message.command_type != WirelessCommandType::GET_WIRELESS_STATUS {
        return None;
    }
    let status = WirelessStatus::decode(message.data).ok()?;
    Some((message.unsolicited, status))
}

/// A SUCCESS response to SET_WIRELESS_CONFIG in an AECPDU's octets: the
/// configuration flags it carries.
pub fn config_response(payload: &[u8]) -> Option<WirelessConfigFlags> {
    let pdu = VendorUniquePdu::decode(payload).ok()?;
    if pdu.header.message_type != AecpMessageType::VENDOR_UNIQUE_RESPONSE
        || pdu.header.status != AemStatus::SUCCESS.0
    {
        return None;
    }
    let message = WirelessMessage::from_pdu(&pdu).ok()?;
    if message.command_type != WirelessCommandType::SET_WIRELESS_CONFIG {
        return None;
    }
    message.data.get(2).map(|flags| WirelessConfigFlags(*flags))
}

/// The stream the tester's talker offers a station listener: its
/// destination, from the MAAP range, and its VLAN.
pub const TESTER_STREAM_DESTINATION: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0xfe, 0x48]);
pub const TESTER_STREAM_VLAN: u16 = 2;
/// How long a listener has to answer CONNECT_RX (IEEE 1722.1-2021
/// Table 8-3), and how long after the tester waits for its probe.
const CONNECT_RX_WAIT: Nanos = 4_500 * MILLISECOND;
const PROBE_WAIT: Nanos = 1_000 * MILLISECOND;

/// What a listener did when the tester bound one of its stream inputs to
/// the tester's own talker.
#[derive(Debug, Clone, Default)]
pub struct ListenerBinding {
    /// The CONNECT_TX command the listener sent the tester's talker, if
    /// it sent one; the tester answered it.
    pub probe: Option<Acmpdu>,
    /// The listener's response to CONNECT_RX, if it answered.
    pub response: Option<Acmpdu>,
}

/// An ACMP frame from `port`, decoded.
fn acmp_from(received: &Received) -> Option<Acmpdu> {
    if received.frame.ethertype != ETHERTYPE || received.frame.payload.first() != Some(&0xfc) {
        return None;
    }
    Acmpdu::decode(&received.frame.payload).ok()
}

fn send_acmp(harness: &mut dyn Harness, port: PortIndex, pdu: &Acmpdu) -> Result<(), AtdeccError> {
    let mut bytes = vec![0; pdu.encoded_len()];
    let length = pdu
        .encode(&mut bytes)
        .map_err(|_| AtdeccError::Malformed("ACMP"))?;
    bytes.truncate(length);
    let source = harness.mac(port);
    harness.send(
        port,
        &Frame {
            destination: ADP_DESTINATION,
            source,
            ethertype: ETHERTYPE,
            payload: bytes,
        },
    )?;
    Ok(())
}

/// Binds the DUT's stream input `input` to the tester's stream output 0
/// with CONNECT_RX, the tester as controller and as talker. The tester
/// answers the listener's CONNECT_TX with SUCCESS and with CLASS_B set as
/// `class_b` says, the class the stream is sent in.
pub fn bind_listener(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    input: u16,
    class_b: bool,
    sequence: u16,
) -> Result<ListenerBinding, AtdeccError> {
    let entity = atdecc.entity(harness, port)?;
    let tester = atdecc.controller_id();
    let command = Acmpdu::command(
        AcmpMessageType::CONNECT_RX_COMMAND,
        tester,
        (tester, 0),
        (entity.id, input),
        sequence,
    );
    send_acmp(harness, port, &command)?;
    let mut binding = ListenerBinding::default();
    let mut deadline = harness.now() + CONNECT_RX_WAIT;
    while binding.response.is_none() || binding.probe.is_none() {
        let Some(pdu) = receive_matching(harness, port, deadline, &mut acmp_from)? else {
            break;
        };
        let probe = pdu.message_type == AcmpMessageType::CONNECT_TX_COMMAND
            && pdu.talker_entity_id == tester
            && pdu.listener_entity_id == entity.id;
        if probe {
            let mut answer = Acmpdu {
                message_type: AcmpMessageType::CONNECT_TX_RESPONSE,
                status: AcmpStatus::SUCCESS,
                stream_id: StreamId(tester.0 & !0xffff),
                stream_dest_mac: AtdeccMac(TESTER_STREAM_DESTINATION.0),
                stream_vlan_id: TESTER_STREAM_VLAN,
                connection_count: 1,
                ..pdu
            };
            answer.flags = if class_b {
                AcmpFlags::CLASS_B
            } else {
                AcmpFlags::default()
            };
            send_acmp(harness, port, &answer)?;
            binding.probe = Some(pdu);
            if binding.response.is_some() {
                deadline = deadline.min(harness.now() + PROBE_WAIT);
            }
        }
        let response = pdu.message_type == AcmpMessageType::CONNECT_RX_RESPONSE
            && pdu.controller_entity_id == tester
            && pdu.sequence_id == sequence;
        if response {
            binding.response = Some(pdu);
            deadline = deadline.min(harness.now() + PROBE_WAIT);
        }
    }
    Ok(binding)
}

/// Unbinds the DUT's stream input `input` with DISCONNECT_RX, and gives
/// back whether it answered.
pub fn unbind_listener(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    input: u16,
    sequence: u16,
) -> Result<bool, AtdeccError> {
    let entity = atdecc.entity(harness, port)?;
    let tester = atdecc.controller_id();
    let command = Acmpdu::command(
        AcmpMessageType::DISCONNECT_RX_COMMAND,
        tester,
        (tester, 0),
        (entity.id, input),
        sequence,
    );
    send_acmp(harness, port, &command)?;
    let deadline = harness.now() + PROBE_WAIT;
    let answered = receive_matching(harness, port, deadline, &mut |received| {
        let pdu = acmp_from(received)?;
        (pdu.message_type == AcmpMessageType::DISCONNECT_RX_RESPONSE
            && pdu.controller_entity_id == tester
            && pdu.sequence_id == sequence)
            .then_some(())
    })?;
    Ok(answered.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MICROSECOND;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x77]);
    const ENTITY: EntityId = EntityId(0x0200_00ff_fe00_0077);

    /// A station's entity on the wired side of an access point, advertised
    /// beside that of another station.
    const OTHER_ENTITY: EntityId = EntityId(0x0200_00ff_fe00_0078);

    /// An entity whose AVB_INTERFACE 1 is wireless, of 2, that sends an
    /// unsolicited status after each query; with `crowded`, the ADP of
    /// another entity answers ENTITY_DISCOVER too.
    struct Station {
        crowded: bool,
    }

    impl Station {
        fn emit(payload: Vec<u8>, destination: MacAddress, out: &mut Vec<Emission>) {
            out.push(Emission {
                port: 0,
                frame: Frame {
                    destination,
                    source: DEVICE,
                    ethertype: ETHERTYPE,
                    payload,
                },
                delay: 100 * MICROSECOND,
                token: None,
            });
        }

        fn status() -> WirelessStatus {
            let mut data = [0; WirelessStatus::LEN];
            data[1] = 1;
            data[2] = WirelessFlags::LOCKED.0;
            data[3] = TimeMode::MODE_B.0;
            WirelessStatus::decode(&data).expect("a status")
        }

        fn respond(
            header: AecpHeader,
            status: AemStatus,
            word: u16,
            data: &[u8],
            destination: MacAddress,
            out: &mut Vec<Emission>,
        ) {
            let mut payload = word.to_be_bytes().to_vec();
            payload.extend_from_slice(data);
            let response = VendorUniquePdu {
                header: AecpHeader {
                    message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                    status: status.0,
                    ..header
                },
                protocol_id: WIRELESS_PROTOCOL_ID,
                payload: &payload,
            };
            let mut bytes = vec![0; 256];
            let length = response.encode(&mut bytes).expect("a response");
            bytes.truncate(length);
            Self::emit(bytes, destination, out);
        }
    }

    impl SimDevice for Station {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            DEVICE
        }

        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }

        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}

        fn handle_frame(
            &mut self,
            _now: Nanos,
            _port: PortIndex,
            frame: &Frame,
            out: &mut Vec<Emission>,
        ) {
            if let Ok(adpdu) = Adpdu::decode(&frame.payload) {
                if adpdu.message_type != AdpMessageType::ENTITY_DISCOVER {
                    return;
                }
                let mut entities = vec![ENTITY];
                if self.crowded {
                    entities.push(OTHER_ENTITY);
                }
                for entity in entities {
                    if adpdu.entity_id != EntityId(0) && adpdu.entity_id != entity {
                        continue;
                    }
                    let available = Adpdu {
                        message_type: AdpMessageType::ENTITY_AVAILABLE,
                        entity_id: entity,
                        entity_capabilities: EntityCapabilities::AEM_INTERFACE_INDEX_VALID,
                        interface_index: 1,
                        ..Adpdu::default()
                    };
                    let bytes = available.to_bytes().expect("an ADPDU");
                    Self::emit(bytes.to_vec(), ADP_DESTINATION, out);
                }
                return;
            }
            let Ok(command) = VendorUniquePdu::decode(&frame.payload) else {
                return;
            };
            let Ok(message) = WirelessMessage::from_pdu(&command) else {
                return;
            };
            let interface = message.data.get(..2).map_or(u16::MAX, |octets| {
                u16::from_be_bytes([octets[0], octets[1]])
            });
            let (status, data) = match (message.command_type, interface) {
                (WirelessCommandType::GET_WIRELESS_STATUS, 0) => {
                    (AemStatus::NOT_SUPPORTED, message.data.to_vec())
                }
                (WirelessCommandType::GET_WIRELESS_STATUS, 1) => {
                    (AemStatus::SUCCESS, Self::status().to_bytes().to_vec())
                }
                (WirelessCommandType::SET_WIRELESS_CONFIG, 1) => {
                    (AemStatus::BAD_ARGUMENTS, message.data.to_vec())
                }
                _ => (AemStatus::NO_SUCH_DESCRIPTOR, message.data.to_vec()),
            };
            Self::respond(
                command.header,
                status,
                message.command_type.0,
                &data,
                frame.source,
                out,
            );
            let unsolicited = 0x8000 | WirelessCommandType::GET_WIRELESS_STATUS.0;
            Self::respond(
                command.header,
                AemStatus::SUCCESS,
                unsolicited,
                &Self::status().to_bytes(),
                frame.source,
                out,
            );
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    fn harness() -> SimHarness {
        SimHarness::new(Box::new(Station { crowded: false }), SimConfig::default())
    }

    #[test]
    fn reads_entity_ids_as_a_pics_writes_them() {
        let id = Some(EntityId(0x0200_00ff_fe00_0077));
        assert_eq!(parse_entity_id("020000fffe000077"), id);
        assert_eq!(parse_entity_id("0x020000FFFE000077"), id);
        assert_eq!(parse_entity_id("02:00:00:ff:fe:00:00:77"), id);
        assert_eq!(parse_entity_id(""), None);
        assert_eq!(parse_entity_id("not an id"), None);
        assert_eq!(parse_entity_id("0200 00ff fe00 0077"), None);
    }

    #[test]
    fn takes_the_named_entity_among_several() {
        let crowded = || SimHarness::new(Box::new(Station { crowded: true }), SimConfig::default());
        let mut harness = crowded();
        let mut atdecc = Atdecc::new(&harness);
        let entity =
            dut_entity(&mut atdecc, &mut harness, 0, "020000fffe000077").expect("the entity");
        assert_eq!(
            (entity.id, entity.mac, entity.interface),
            (ENTITY, DEVICE, 1)
        );
        let mut query = WirelessQuery::new();
        let reply = query
            .status(&mut atdecc, &mut harness, 0, 1)
            .expect("an answer");
        assert_eq!(reply.status, AemStatus::SUCCESS);

        let mut harness = crowded();
        let mut atdecc = Atdecc::new(&harness);
        match dut_entity(&mut atdecc, &mut harness, 0, "") {
            Err(AtdeccError::SeveralEntities(ids)) => assert_eq!(ids.len(), 2),
            other => panic!("{other:?}"),
        }
        let mut harness = self::harness();
        let mut atdecc = Atdecc::new(&harness);
        let alone = dut_entity(&mut atdecc, &mut harness, 0, "0123").expect("the one entity");
        assert_eq!(alone.id, ENTITY);
    }

    #[test]
    fn finds_the_wireless_interface() {
        let mut harness = harness();
        let mut atdecc = Atdecc::new(&harness);
        let mut query = WirelessQuery::new();
        let search = query
            .find_interface(&mut atdecc, &mut harness, 0, None)
            .expect("a search");
        let (interface, reply) = search.found.expect("the wireless interface");
        assert_eq!(interface, 1);
        let status = reply.wireless.expect("a status");
        assert_eq!(status.time_mode, TimeMode::MODE_B);
        assert_eq!(
            search.asked,
            vec![(0, AemStatus::NOT_SUPPORTED), (1, AemStatus::SUCCESS)]
        );
    }

    #[test]
    fn gives_the_status_it_was_answered_with() {
        let mut harness = harness();
        let mut atdecc = Atdecc::new(&harness);
        let mut query = WirelessQuery::new();
        let reply = query
            .status(&mut atdecc, &mut harness, 0, 5)
            .expect("an answer");
        assert_eq!(reply.status, AemStatus::NO_SUCH_DESCRIPTOR);
        assert_eq!(reply.wireless, None);
        let config = query
            .set_config(
                &mut atdecc,
                &mut harness,
                0,
                1,
                WirelessConfigFlags::CLASS_A_ALLOWED,
            )
            .expect("an answer");
        assert_eq!(config.status, AemStatus::BAD_ARGUMENTS);
        assert_eq!(config.flags, Some(WirelessConfigFlags::CLASS_A_ALLOWED));
    }

    #[test]
    fn takes_an_unsolicited_status_given_back() {
        let mut harness = harness();
        let mut atdecc = Atdecc::new(&harness);
        let mut query = WirelessQuery::new();
        query
            .status(&mut atdecc, &mut harness, 0, 1)
            .expect("an answer");
        let deadline = harness.now() + 10 * MILLISECOND;
        let (_, status) = wait_unsolicited(&mut atdecc, &mut harness, 0, deadline)
            .expect("a harness")
            .expect("the unsolicited status");
        assert!(status.flags.contains(WirelessFlags::LOCKED));
        assert_eq!(status_name(AemStatus::NOT_SUPPORTED), "NOT_SUPPORTED");
    }
}
