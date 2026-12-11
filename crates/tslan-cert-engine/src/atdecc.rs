//! The tester's ATDECC controller: it finds the DUT's entity and reads the
//! DUT's state with GET_AVB_INFO, on a network port or in
//! [`sim`](crate::sim) alike.
//!
//! While it waits for an answer, every other frame it receives is given
//! back to the harness, so a test's emulated neighbors still see them, a
//! little later.

use core::fmt;

use atdecc::aem::{self, Addressing};
use atdecc::{
    AdpMessageType, Adpdu, AecpMessageType, AemCommandType, AemPdu, AemStatus, EntityCapabilities,
    EntityId, MacAddress as AtdeccMac,
};

use crate::{Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received};

pub use atdecc::aem::AvbInfo;

/// The ethertype ATDECC is carried in.
pub const ETHERTYPE: u16 = atdecc::ETHERTYPE_AVTP;

/// Where ADP is sent.
pub const ADP_DESTINATION: MacAddress = MacAddress(atdecc::ADP_ACMP_MULTICAST.0);

/// How long the DUT has to answer ENTITY_DISCOVER.
const DISCOVER_WAIT: Nanos = 3_000 * MILLISECOND;

/// How long the tester listens for more entities once one has answered.
const GATHER_WAIT: Nanos = 200 * MILLISECOND;

/// How long the DUT has to answer an AEM command, and how many times it is
/// sent (IEEE 1722.1-2021, 9.2.1.2.5).
const COMMAND_WAIT: Nanos = 250 * MILLISECOND;
const COMMAND_TRIES: u32 = 2;

/// A DUT's entity, as it advertised itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entity {
    pub id: EntityId,
    /// The MAC address it advertised from.
    pub mac: MacAddress,
    /// The AVB_INTERFACE that advertised it, which is the one on the
    /// tester's cable.
    pub interface: u16,
}

impl fmt::Display for Entity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "ATDECC entity {:016x} from {}, AVB_INTERFACE {}",
            self.id.0, self.mac, self.interface
        )
    }
}

/// Why the DUT's state could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtdeccError {
    /// No entity answered ENTITY_DISCOVER.
    NoEntity,
    /// More than one entity answered, so the tester cannot tell which is the
    /// DUT.
    SeveralEntities(Vec<EntityId>),
    /// The DUT did not answer a command, sent `COMMAND_TRIES` times.
    NoResponse(&'static str),
    /// The DUT answered with a status other than SUCCESS.
    Refused {
        command: &'static str,
        status: u8,
    },
    /// The answer did not decode.
    Malformed(&'static str),
    Harness(HarnessError),
}

impl fmt::Display for AtdeccError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEntity => write!(
                formatter,
                "no ATDECC entity answered ENTITY_DISCOVER within {} s",
                DISCOVER_WAIT / (1_000 * MILLISECOND)
            ),
            Self::SeveralEntities(ids) => {
                let ids: Vec<String> = ids.iter().map(|id| format!("{:016x}", id.0)).collect();
                write!(
                    formatter,
                    "several ATDECC entities answered ({}), so tslan-cert cannot tell which is the DUT",
                    ids.join(", ")
                )
            }
            Self::NoResponse(command) => write!(
                formatter,
                "the DUT did not answer {command}, sent {COMMAND_TRIES} times"
            ),
            Self::Refused { command, status } => {
                let name = AemStatus(*status).name().unwrap_or("an unknown status");
                write!(formatter, "the DUT answered {command} with {name}")
            }
            Self::Malformed(command) => {
                write!(formatter, "the DUT's answer to {command} does not decode")
            }
            Self::Harness(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for AtdeccError {}

impl From<HarnessError> for AtdeccError {
    fn from(error: HarnessError) -> Self {
        Self::Harness(error)
    }
}

/// Encodes a command, given its addressing, into a buffer.
/// Writes an AEM command's PDU, for the addressing given, into the buffer
/// and gives back its length, as `atdecc::aem`'s `encode_*` functions do.
pub type Encode<'a> = dyn Fn(Addressing, &mut [u8]) -> Result<usize, atdecc::EncodeError> + 'a;

/// The tester's ATDECC controller, for one test or one run.
pub struct Atdecc {
    controller: EntityId,
    sequence: u16,
    /// The DUT's entity on each port, once found.
    entities: Vec<Option<Entity>>,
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

/// The entity a frame advertises, if it is an ENTITY_AVAILABLE.
fn advertised(received: &Received) -> Option<Entity> {
    if received.frame.ethertype != ETHERTYPE {
        return None;
    }
    let adpdu = Adpdu::decode(&received.frame.payload).ok()?;
    if adpdu.message_type != AdpMessageType::ENTITY_AVAILABLE {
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
        id: adpdu.entity_id,
        mac: received.frame.source,
        interface,
    })
}

impl Atdecc {
    /// A controller whose entity ID comes from the MAC address of the
    /// tester's first port.
    pub fn new(harness: &dyn Harness) -> Self {
        Self {
            controller: EntityId::from_mac(AtdeccMac(harness.mac(0).0)),
            sequence: 0,
            entities: vec![None; harness.port_count()],
        }
    }

    /// The entity ID the tester's controller uses.
    pub fn controller_id(&self) -> EntityId {
        self.controller
    }

    /// The same controller under another entity ID, as a second controller
    /// on the network would be.
    pub fn with_controller(mut self, controller: EntityId) -> Self {
        self.controller = controller;
        self
    }

    /// The DUT's entity on `port`: the one entity that answers
    /// ENTITY_DISCOVER there.
    pub fn entity(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<Entity, AtdeccError> {
        if let Some(Some(entity)) = self.entities.get(port) {
            return Ok(*entity);
        }
        let discover = Adpdu::discover(EntityId(0))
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
        let deadline = harness.now() + DISCOVER_WAIT;
        let Some(first) = receive_matching(harness, port, deadline, &mut advertised)? else {
            return Err(AtdeccError::NoEntity);
        };
        let mut ids = vec![first.id];
        let gathered = harness.now() + GATHER_WAIT;
        while let Some(other) = receive_matching(harness, port, gathered, &mut advertised)? {
            if !ids.contains(&other.id) {
                ids.push(other.id);
            }
        }
        if ids.len() > 1 {
            return Err(AtdeccError::SeveralEntities(ids));
        }
        if let Some(slot) = self.entities.get_mut(port) {
            *slot = Some(first);
        }
        Ok(first)
    }

    /// Sends an AEM command to the DUT's entity on `port` and gives back
    /// the payload of its SUCCESS response. `name` is the command's name
    /// for messages, such as "GET_AVB_INFO"; `encode` writes the PDU, as
    /// `atdecc::aem`'s `encode_*` functions do. It waits 250 ms for the
    /// answer, sends the command twice at most, and waits longer when the
    /// entity answers IN_PROGRESS.
    pub fn command(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        name: &'static str,
        command_type: AemCommandType,
        encode: &Encode,
    ) -> Result<Vec<u8>, AtdeccError> {
        let entity = self.entity(harness, port)?;
        let controller = self.controller;
        let source = harness.mac(port);
        for _ in 0..COMMAND_TRIES {
            self.sequence = self.sequence.wrapping_add(1);
            let addressing = Addressing {
                target: entity.id,
                controller,
                sequence_id: self.sequence,
            };
            let mut payload = [0; 1500];
            let length =
                encode(addressing, &mut payload).map_err(|_| AtdeccError::Malformed(name))?;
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
                    if received.frame.ethertype != ETHERTYPE {
                        return None;
                    }
                    let pdu = AemPdu::decode(&received.frame.payload).ok()?;
                    let ours = pdu.header.message_type == AecpMessageType::AEM_RESPONSE
                        && !pdu.unsolicited
                        && pdu.header.target_entity_id == entity.id
                        && pdu.header.controller_entity_id == controller
                        && pdu.header.sequence_id == addressing.sequence_id
                        && pdu.command_type == command_type;
                    ours.then(|| (pdu.header.status, pdu.payload.to_vec()))
                })?;
                match answer {
                    None => break,
                    // The entity needs longer, and says so (9.2.1.2.5).
                    Some((status, _)) if status == AemStatus::IN_PROGRESS.0 => {
                        deadline = harness.now() + COMMAND_WAIT;
                    }
                    Some((status, payload)) if status == AemStatus::SUCCESS.0 => {
                        return Ok(payload);
                    }
                    Some((status, _)) => {
                        return Err(AtdeccError::Refused {
                            command: name,
                            status,
                        });
                    }
                }
            }
        }
        Err(AtdeccError::NoResponse(name))
    }

    /// GET_AVB_INFO of the DUT's AVB_INTERFACE on the tester's cable at
    /// `port`.
    pub fn avb_info(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<AvbInfo, AtdeccError> {
        let interface = self.entity(harness, port)?.interface;
        let payload = self.command(
            harness,
            port,
            "GET_AVB_INFO",
            AemCommandType::GET_AVB_INFO,
            &|addressing, out| aem::encode_get_avb_info(addressing, interface, out),
        )?;
        AvbInfo::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_AVB_INFO"))
    }

    /// Whether the DUT's port on the tester's cable is asCapable.
    pub fn as_capable(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<bool, AtdeccError> {
        self.avb_info(harness, port).map(|info| info.as_capable())
    }

    /// The link delay the DUT's port has measured, in nanoseconds.
    pub fn link_delay(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<f64, AtdeccError> {
        self.avb_info(harness, port)
            .map(|info| f64::from(signed_delay(info.propagation_delay)))
    }

    /// Takes `entity` as the DUT's entity on `port`, as when the PICS names
    /// it among several that answer there.
    pub fn assume_entity(&mut self, port: PortIndex, entity: Entity) {
        if let Some(slot) = self.entities.get_mut(port) {
            *slot = Some(entity);
        }
    }
}

/// GET_AVB_INFO's propagation_delay, read as a signed number. The field is
/// unsigned, so a DUT that measures a negative link delay either writes it
/// in two's complement, which reads back negative here, or writes 0. A
/// delay of 2^31 ns, over 2 s, is no cable's.
pub fn signed_delay(propagation_delay: u32) -> i32 {
    propagation_delay as i32
}

#[cfg(test)]
mod tests {
    use atdecc::AecpHeader;
    use atdecc::aem::AvbInfoFlags;

    use super::*;
    use crate::MICROSECOND;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x99]);
    const CHATTER: u16 = 0x88b5;

    /// A device with the entities given, that answers AEM commands with
    /// `status`, or not at all, and sends an unrelated frame before each
    /// answer.
    struct Responder {
        entities: Vec<u64>,
        status: Option<AemStatus>,
    }

    impl Responder {
        fn emit(
            destination: MacAddress,
            ethertype: u16,
            payload: Vec<u8>,
            delay: Nanos,
            out: &mut Vec<Emission>,
        ) {
            out.push(Emission {
                port: 0,
                frame: Frame {
                    destination,
                    source: DEVICE,
                    ethertype,
                    payload,
                },
                delay,
                token: None,
            });
        }
    }

    impl SimDevice for Responder {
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
            Self::emit(frame.source, CHATTER, vec![1, 2, 3], 50 * MICROSECOND, out);
            if let Ok(adpdu) = Adpdu::decode(&frame.payload) {
                if adpdu.message_type == AdpMessageType::ENTITY_DISCOVER {
                    for id in &self.entities {
                        let available = Adpdu {
                            message_type: AdpMessageType::ENTITY_AVAILABLE,
                            entity_id: EntityId(*id),
                            ..Adpdu::default()
                        };
                        let bytes = available.to_bytes().expect("an ADPDU");
                        Self::emit(
                            ADP_DESTINATION,
                            ETHERTYPE,
                            bytes.to_vec(),
                            100 * MICROSECOND,
                            out,
                        );
                    }
                }
                return;
            }
            let (Ok(command), Some(status)) = (AemPdu::decode(&frame.payload), self.status) else {
                return;
            };
            let mut payload = vec![0; 20];
            payload[12..16].copy_from_slice(&(-5i32 as u32).to_be_bytes());
            payload[17] = AvbInfoFlags::AS_CAPABLE.0;
            let response = AemPdu {
                header: AecpHeader {
                    message_type: AecpMessageType::AEM_RESPONSE,
                    status: status.0,
                    ..command.header
                },
                payload: &payload,
                ..command
            };
            let mut bytes = vec![0; 64];
            let length = response.encode(&mut bytes).expect("a response");
            bytes.truncate(length);
            Self::emit(frame.source, ETHERTYPE, bytes, 100 * MICROSECOND, out);
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    fn harness(entities: &[u64], status: Option<AemStatus>) -> SimHarness {
        let device = Responder {
            entities: entities.to_vec(),
            status,
        };
        SimHarness::new(Box::new(device), SimConfig::default())
    }

    #[test]
    fn reads_the_state_and_gives_back_other_frames() {
        let mut harness = harness(&[7], Some(AemStatus::SUCCESS));
        let mut atdecc = Atdecc::new(&harness);
        assert_eq!(atdecc.as_capable(&mut harness, 0), Ok(true));
        assert_eq!(atdecc.link_delay(&mut harness, 0), Ok(-5.0));
        let entity = atdecc.entity(&mut harness, 0).expect("the entity");
        assert_eq!((entity.id, entity.mac), (EntityId(7), DEVICE));
        let now = harness.now();
        let (_, given_back) = harness
            .receive(now)
            .expect("a harness")
            .expect("a frame given back");
        assert_eq!(given_back.frame.ethertype, CHATTER);
    }

    #[test]
    fn says_when_no_entity_or_several_answer() {
        let mut silent = harness(&[], Some(AemStatus::SUCCESS));
        let mut atdecc = Atdecc::new(&silent);
        assert_eq!(
            atdecc.as_capable(&mut silent, 0),
            Err(AtdeccError::NoEntity)
        );

        let mut crowded = harness(&[7, 8], Some(AemStatus::SUCCESS));
        let mut atdecc = Atdecc::new(&crowded);
        assert_eq!(
            atdecc.as_capable(&mut crowded, 0),
            Err(AtdeccError::SeveralEntities(vec![EntityId(7), EntityId(8)]))
        );
    }

    #[test]
    fn says_when_the_command_is_refused_or_unanswered() {
        let mut refusing = harness(&[7], Some(AemStatus::NOT_IMPLEMENTED));
        let mut atdecc = Atdecc::new(&refusing);
        let refused = atdecc.as_capable(&mut refusing, 0);
        assert_eq!(
            refused,
            Err(AtdeccError::Refused {
                command: "GET_AVB_INFO",
                status: AemStatus::NOT_IMPLEMENTED.0
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the DUT answered GET_AVB_INFO with NOT_IMPLEMENTED"
        );

        let mut mute = harness(&[7], None);
        let mut atdecc = Atdecc::new(&mute);
        let start = mute.now();
        assert_eq!(
            atdecc.as_capable(&mut mute, 0),
            Err(AtdeccError::NoResponse("GET_AVB_INFO"))
        );
        assert!(mute.now() - start >= COMMAND_TRIES as Nanos * COMMAND_WAIT);
    }

    #[test]
    fn a_negative_delay_reads_back_negative() {
        assert_eq!(signed_delay((-40i32) as u32), -40);
        assert_eq!(signed_delay(512), 512);
        assert_eq!(signed_delay(0), 0);
    }
}
