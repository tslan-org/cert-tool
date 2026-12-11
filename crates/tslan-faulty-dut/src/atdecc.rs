//! The DUT's ATDECC entity: ADP discovery and the AEM commands it
//! answers.

use ::atdecc::aem::AvbInfoFlags;
use ::atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    DescriptorType, EntityCapabilities, EntityId, EntityModelId,
};
use tslan_cert_engine::atdecc::ADP_DESTINATION;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MacAddress, Nanos};

use crate::FaultyDut;

pub use tslan_cert_engine::atdecc::ETHERTYPE;

/// How long the DUT takes to answer an ATDECC message.
const ATDECC_TURNAROUND: Nanos = 300 * MICROSECOND;

/// Its entity model ID.
const ENTITY_MODEL_ID: u64 = 0x0200_5e10_0000_0001;

impl FaultyDut {
    pub(crate) fn entity_id(&self) -> EntityId {
        EntityId::from_mac(::atdecc::MacAddress(self.mac.0))
    }

    /// Whether an AEM command's descriptor is `descriptor_type` with
    /// index 0.
    fn targets(payload: &[u8], descriptor_type: DescriptorType) -> bool {
        payload.get(..4).is_some_and(|target| {
            target[..2] == descriptor_type.0.to_be_bytes() && target[2..] == [0, 0]
        })
    }

    /// GET_AVB_INFO's response payload for its one AVB_INTERFACE. A
    /// negative link delay goes in two's complement.
    fn avb_info(&self) -> Vec<u8> {
        let delay = self.link_delay().unwrap_or(0);
        let mut flags = AvbInfoFlags::GPTP_ENABLED;
        if self.as_capable() {
            flags |= AvbInfoFlags::AS_CAPABLE;
        }
        let mut payload = vec![0; 20];
        payload[0..2].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
        payload[4..12].copy_from_slice(&self.gptp.own.clock.0.to_be_bytes());
        payload[12..16].copy_from_slice(&(delay as u32).to_be_bytes());
        payload[17] = flags.0;
        payload
    }

    /// The status and payload it answers an AEM command with. A module
    /// that answers more commands adds an arm here, before the last.
    pub(crate) fn aem_response(
        &mut self,
        _now: Nanos,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        match command_type {
            command if self.answers_media_command(command, payload) => {
                self.media_aem_response(command, payload)
            }
            AemCommandType::GET_AVB_INFO
                if Self::targets(payload, DescriptorType::AVB_INTERFACE) =>
            {
                (AemStatus::SUCCESS, self.avb_info())
            }
            AemCommandType::GET_AVB_INFO => (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()),
            command_type if self.answers_voice_aem(command_type, payload) => {
                self.voice_aem_response(command_type, payload)
            }
            _ if self.robotics_answers(command_type) => {
                self.robotics_aem_response(_now, command_type, payload)
            }
            command if self.answers_stream_command(command) => {
                self.stream_aem_response(_now, command, payload)
            }
            command if self.answers_lite_aem(command) => (AemStatus::SUCCESS, payload.to_vec()),
            _ => (AemStatus::NOT_IMPLEMENTED, payload.to_vec()),
        }
    }

    fn emit_atdecc(&self, destination: MacAddress, payload: Vec<u8>, out: &mut Vec<Emission>) {
        self.emit(
            destination,
            ETHERTYPE,
            payload,
            ATDECC_TURNAROUND,
            None,
            out,
        );
    }

    /// Answers ENTITY_DISCOVER.
    pub(crate) fn handle_adp(&mut self, _now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok(adpdu) = Adpdu::decode(&frame.payload) else {
            return;
        };
        let for_it = adpdu.entity_id == EntityId(0) || adpdu.entity_id == self.entity_id();
        if adpdu.message_type == AdpMessageType::ENTITY_DISCOVER && for_it {
            let available = Adpdu {
                message_type: AdpMessageType::ENTITY_AVAILABLE,
                valid_time: 31,
                entity_id: self.entity_id(),
                entity_model_id: EntityModelId(ENTITY_MODEL_ID),
                entity_capabilities: EntityCapabilities::AEM_SUPPORTED
                    | EntityCapabilities::GPTP_SUPPORTED
                    | self.vendor_unique_capabilities()
                    | EntityCapabilities::AEM_INTERFACE_INDEX_VALID,
                gptp_grandmaster_id: ::atdecc::ClockIdentity(self.gptp.own.clock.0),
                ..Adpdu::default()
            };
            if let Ok(bytes) = available.to_bytes() {
                self.emit_atdecc(ADP_DESTINATION, bytes.to_vec(), out);
            }
        }
    }

    /// Hands an AECPDU to the handler for its message type. A module that
    /// takes another AECP message type, such as VENDOR_UNIQUE_COMMAND,
    /// adds an arm here.
    #[allow(clippy::single_match, reason = "other modules add arms")]
    pub(crate) fn handle_aecp(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok((header, _)) = AecpHeader::decode(&frame.payload) else {
            return;
        };
        if header.target_entity_id != self.entity_id() {
            return;
        }
        self.robotics_note_sender(header.controller_entity_id, frame.source);
        match header.message_type {
            AecpMessageType::AEM_COMMAND => self.handle_aem_command(now, frame, out),
            AecpMessageType::VENDOR_UNIQUE_COMMAND
                if tslan_cert_engine::domain1_status::is_command(&frame.payload) =>
            {
                self.handle_domain1_status(now, frame, out)
            }
            AecpMessageType::VENDOR_UNIQUE_COMMAND if crate::voice::is_voice(frame) => {
                self.handle_voice_command(now, frame, out)
            }
            AecpMessageType::VENDOR_UNIQUE_COMMAND if crate::calling::is_call(frame) => {
                self.handle_call_command(now, frame, out)
            }
            AecpMessageType::VENDOR_UNIQUE_COMMAND if Self::is_lite_status(frame) => {
                self.handle_lite_status(now, frame, out);
            }
            _ => {}
        }
    }

    /// Answers an AEM command, with `aem_response`.
    fn handle_aem_command(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return;
        };
        let (status, payload) = self.aem_response(now, command.command_type, command.payload);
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
            self.emit_atdecc(frame.source, bytes, out);
        }
    }
}
