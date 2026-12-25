//! The DUT's ATDECC entity: ADP discovery and the AEM commands it
//! answers.

use ::atdecc::aem::AvbInfoFlags;
use ::atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    DescriptorType, EntityId,
};
use tslan_cert_engine::atdecc::ADP_DESTINATION;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MacAddress, Nanos};

use crate::FaultyDut;
use crate::entity::Sender;

pub use tslan_cert_engine::atdecc::ETHERTYPE;

/// How long the DUT takes to answer an ATDECC message.
const ATDECC_TURNAROUND: Nanos = 300 * MICROSECOND;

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

    /// GET_AVB_INFO's response payload for its wired AVB_INTERFACE. A
    /// negative link delay goes in two's complement.
    pub(crate) fn avb_info(&self) -> Vec<u8> {
        let delay = self.link_delay().unwrap_or(0);
        let mut flags = AvbInfoFlags::GPTP_ENABLED;
        if self.as_capable() {
            flags |= AvbInfoFlags::AS_CAPABLE;
        }
        let mut payload = vec![0; 20];
        payload[0..2].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
        let grandmaster = self.grandmaster().unwrap_or(self.gptp.own.clock.0);
        payload[4..12].copy_from_slice(&grandmaster.to_be_bytes());
        payload[12..16].copy_from_slice(&(delay as u32).to_be_bytes());
        payload[17] = flags.0;
        payload
    }

    /// The status and payload it answers an AEM command with. A module
    /// that answers more commands adds an arm here, before the last.
    pub(crate) fn aem_response(
        &mut self,
        now: Nanos,
        sender: Sender,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        if let Some(answer) = self.entity_aem_response(now, sender, command_type, payload) {
            return answer;
        }
        match command_type {
            command if self.answers_media_command(command, payload) => {
                self.media_aem_response(now, command, payload)
            }
            command if self.answers_video_command(command, payload) => {
                self.video_aem_response(now, command, payload)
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
            command if self.answers_extended_video(command, payload) => {
                self.extended_video_aem_response(command, payload)
            }
            _ if self.robotics_answers(command_type) => {
                self.restart_robotics(now);
                (AemStatus::SUCCESS, payload.to_vec())
            }
            command if self.answers_stream_command(command) => {
                self.stream_aem_response(now, command, payload)
            }
            _ => (AemStatus::NOT_IMPLEMENTED, payload.to_vec()),
        }
    }

    pub(crate) fn emit_atdecc(
        &self,
        destination: MacAddress,
        payload: Vec<u8>,
        out: &mut Vec<Emission>,
    ) {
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
            let mut available = Adpdu {
                message_type: AdpMessageType::ENTITY_AVAILABLE,
                valid_time: 31,
                entity_id: self.entity_id(),
                gptp_grandmaster_id: ::atdecc::ClockIdentity(
                    self.grandmaster().unwrap_or(self.gptp.own.clock.0),
                ),
                ..Adpdu::default()
            };
            self.describe_in_adp(&mut available);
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
        if header.message_type == AecpMessageType::AEM_RESPONSE {
            self.take_controller_answer(now, frame);
            return;
        }
        if header.target_entity_id != self.entity_id() {
            return;
        }
        self.entity.hear(now, header.controller_entity_id);
        match header.message_type {
            AecpMessageType::AEM_COMMAND => self.handle_aem_command(now, frame, out),
            AecpMessageType::VENDOR_UNIQUE_COMMAND
                if tslan_cert_engine::domain1_status::is_command(&frame.payload) =>
            {
                self.handle_domain1_status(now, frame, out)
            }
            AecpMessageType::VENDOR_UNIQUE_COMMAND
                if tslan_cert_engine::profiles_query::is_command(&frame.payload) =>
            {
                self.handle_get_profiles(frame, out)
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

    /// Takes a controller's answer to the DUT's own CONTROLLER_AVAILABLE,
    /// in which the DUT's ID stands as the controller's.
    fn take_controller_answer(&mut self, now: Nanos, frame: &Frame) {
        if let Ok(answer) = AemPdu::decode(&frame.payload)
            && answer.command_type == AemCommandType::CONTROLLER_AVAILABLE
            && !answer.unsolicited
            && answer.header.controller_entity_id == self.entity_id()
        {
            self.entity.hear(now, answer.header.target_entity_id);
        }
    }

    /// Answers an AEM command, and tells the other registered controllers
    /// of what it changed.
    fn handle_aem_command(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return;
        };
        let controller = command.header.controller_entity_id;
        let sender = Sender {
            controller,
            mac: frame.source,
        };
        if command.command_type == AemCommandType::REBOOT
            && !self.entity.locked_against(now, controller)
        {
            // The restart drops the registrations.
            self.notify(
                AemCommandType::REBOOT,
                command.payload,
                Some(controller),
                out,
            );
        }
        let (status, payload, changed) =
            self.carry_out(now, sender, command.command_type, command.payload);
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
        if changed
            && !self.voice_mutes(command.command_type)
            && !self.transfer_mutes(command.command_type)
        {
            self.notify(command.command_type, &payload, Some(controller), out);
        }
        self.tell_transfers(out);
    }
}
