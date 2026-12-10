//! The tester's side of AVB Wireless's status query (AVB Wireless Profile
//! §5): GET_WIRELESS_STATUS and SET_WIRELESS_CONFIG, which are AECP vendor
//! unique commands under the AVB Lite MA-S, and the AEM commands a test
//! of a wireless interface needs besides: GET_AVB_INFO of any
//! AVB_INTERFACE, and registering for unsolicited notifications.
//!
//! [`Atdecc`] finds the DUT's entity and sends the AEM commands. As there,
//! every other frame received while waiting for an answer is given back
//! to the harness.

use atdecc::aem::{self, Addressing};
use atdecc::wireless::{
    WIRELESS_PROTOCOL_ID, WirelessCommandType, WirelessMessage, encode_get_wireless_status,
    encode_set_wireless_config,
};
use atdecc::{
    AecpHeader, AecpMessageType, AemCommandType, AemPdu, EncodeError, EntityId, VendorUniquePdu,
};

use crate::atdecc::{Atdecc, AtdeccError, AvbInfo, ETHERTYPE};
use crate::{Frame, Harness, HarnessError, MILLISECOND, Nanos, PortIndex, Received};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigReply {
    /// The AECP status.
    pub status: AemStatus,
    /// The configuration the response carries, after the command was
    /// applied, if it has one.
    pub flags: Option<WirelessConfigFlags>,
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

#[cfg(test)]
mod tests {
    use atdecc::{AdpMessageType, Adpdu, EntityCapabilities};

    use super::*;
    use crate::atdecc::ADP_DESTINATION;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};
    use crate::{MICROSECOND, MacAddress};

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x77]);
    const ENTITY: EntityId = EntityId(0x0200_00ff_fe00_0077);

    /// An entity whose AVB_INTERFACE 1 is wireless, of 2, that sends an
    /// unsolicited status after each query.
    struct Station;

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
                if adpdu.message_type == AdpMessageType::ENTITY_DISCOVER {
                    let available = Adpdu {
                        message_type: AdpMessageType::ENTITY_AVAILABLE,
                        entity_id: ENTITY,
                        entity_capabilities: EntityCapabilities::AEM_INTERFACE_INDEX_VALID,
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
        SimHarness::new(Box::new(Station), SimConfig::default())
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
