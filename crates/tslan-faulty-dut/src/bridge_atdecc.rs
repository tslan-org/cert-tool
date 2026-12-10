//! The simulated bridge's ATDECC entity: one AVB_INTERFACE for each port,
//! advertised on its own port, and GET_AVB_INFO from that port's gPTP.

use ::atdecc::aem::AvbInfoFlags;
use ::atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    DescriptorType, EntityCapabilities, EntityId, EntityModelId,
};
use tslan_cert_engine::atdecc::{ADP_DESTINATION, ETHERTYPE};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MacAddress, Nanos, PortIndex};

use crate::bridge::{BRIDGE_PORTS, FaultyBridge};

/// How long the bridge takes to answer an ATDECC message.
const ATDECC_TURNAROUND: Nanos = 300 * MICROSECOND;

/// Its entity model ID.
const ENTITY_MODEL_ID: u64 = 0x0200_5e20_0000_0001;

/// AVTP subtypes of ADP and AECP (IEEE 1722-2016 Table 6).
const ADP: u8 = 0xfa;
const AECP: u8 = 0xfb;

impl FaultyBridge {
    pub(crate) fn entity_id(&self) -> EntityId {
        EntityId::from_mac(::atdecc::MacAddress(self.mac.0))
    }

    /// Takes an ATDECC frame meant for the bridge's entity: answers it and
    /// says whether the frame stops here. ENTITY_DISCOVER goes on to the
    /// other ports as well, as any group frame does.
    pub(crate) fn handle_entity_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) -> bool {
        if frame.ethertype != ETHERTYPE {
            return false;
        }
        match frame.payload.first() {
            Some(&ADP) => {
                self.handle_bridge_adp(port, frame, out);
                false
            }
            Some(&AECP) => self.handle_bridge_aecp(now, port, frame, out),
            _ => false,
        }
    }

    /// Answers ENTITY_DISCOVER on the port it came in on, with that port's
    /// AVB_INTERFACE.
    fn handle_bridge_adp(&mut self, port: PortIndex, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok(adpdu) = Adpdu::decode(&frame.payload) else {
            return;
        };
        let for_it = adpdu.entity_id == EntityId(0) || adpdu.entity_id == self.entity_id();
        if adpdu.message_type != AdpMessageType::ENTITY_DISCOVER || !for_it {
            return;
        }
        let available = Adpdu {
            message_type: AdpMessageType::ENTITY_AVAILABLE,
            valid_time: 31,
            entity_id: self.entity_id(),
            entity_model_id: EntityModelId(ENTITY_MODEL_ID),
            entity_capabilities: EntityCapabilities::AEM_SUPPORTED
                | EntityCapabilities::GPTP_SUPPORTED
                | EntityCapabilities::AEM_INTERFACE_INDEX_VALID,
            gptp_grandmaster_id: ::atdecc::ClockIdentity(self.gptp.grandmaster().0),
            interface_index: u16::try_from(port).unwrap_or(u16::MAX),
            ..Adpdu::default()
        };
        if let Ok(bytes) = available.to_bytes() {
            self.emit_from(
                port,
                ADP_DESTINATION,
                ETHERTYPE,
                bytes.to_vec(),
                ATDECC_TURNAROUND,
                None,
                out,
            );
        }
    }

    /// GET_AVB_INFO's response payload for the AVB_INTERFACE of port
    /// `port`. A negative link delay goes in two's complement.
    fn bridge_avb_info(&self, port: PortIndex) -> Vec<u8> {
        let delay = self.gptp.link_delay(port).unwrap_or(0);
        let mut flags = AvbInfoFlags::GPTP_ENABLED;
        if self.reported_as_capable(port) {
            flags |= AvbInfoFlags::AS_CAPABLE;
        }
        let mut payload = vec![0; 20];
        payload[0..2].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
        payload[2..4].copy_from_slice(&u16::try_from(port).unwrap_or(u16::MAX).to_be_bytes());
        payload[4..12].copy_from_slice(&self.gptp.grandmaster().0.to_be_bytes());
        payload[12..16].copy_from_slice(&(delay as u32).to_be_bytes());
        payload[17] = flags.0;
        payload
    }

    /// The status and payload the bridge answers an AEM command with.
    fn bridge_aem_response(
        &mut self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let interface = payload.get(..4).and_then(|target| {
            let is_interface = target[..2] == DescriptorType::AVB_INTERFACE.0.to_be_bytes();
            let index = usize::from(u16::from_be_bytes([target[2], target[3]]));
            (is_interface && index < BRIDGE_PORTS).then_some(index)
        });
        match (command_type, interface) {
            (AemCommandType::GET_AVB_INFO, Some(port)) => {
                (AemStatus::SUCCESS, self.bridge_avb_info(port))
            }
            (AemCommandType::GET_AVB_INFO, None) => {
                (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec())
            }
            _ => (AemStatus::NOT_IMPLEMENTED, payload.to_vec()),
        }
    }

    /// Answers an AEM command to the bridge's entity, and says whether the
    /// frame was for it.
    fn handle_bridge_aecp(
        &mut self,
        _now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) -> bool {
        let Ok((header, _)) = AecpHeader::decode(&frame.payload) else {
            return false;
        };
        if header.target_entity_id != self.entity_id() {
            return false;
        }
        if header.message_type != AecpMessageType::AEM_COMMAND {
            return true;
        }
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return true;
        };
        let (status, payload) = self.bridge_aem_response(command.command_type, command.payload);
        let response = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_RESPONSE,
                status: status.0,
                ..command.header
            },
            unsolicited: false,
            controller_request: false,
            command_type: command.command_type,
            payload: &payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
        if let Ok(length) = response.encode(&mut bytes) {
            bytes.truncate(length);
            let destination: MacAddress = frame.source;
            self.emit_from(
                port,
                destination,
                ETHERTYPE,
                bytes,
                ATDECC_TURNAROUND,
                None,
                out,
            );
        }
        true
    }
}
