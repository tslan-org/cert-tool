//! The DUT's ACMP: commands to its talker and its listener, and the
//! talkers' answers to its listener's probes.

use ::atdecc::acmp::{AcmpMessageType, Acmpdu};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::{ACMP_DESTINATION, ETHERTYPE_AVTP};
use tslan_cert_engine::{Frame, MICROSECOND, Nanos};

use crate::FaultyDut;

/// How long the DUT takes to answer an ACMP command.
const ACMP_TURNAROUND: Nanos = 300 * MICROSECOND;

impl FaultyDut {
    /// Hands an ACMP message to its talker or its listener.
    pub(crate) fn handle_acmp(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        if self.pics.streams.statically_provisioned {
            return;
        }
        let Ok(pdu) = Acmpdu::decode(&frame.payload) else {
            return;
        };
        let own = self.entity_id();
        match pdu.message_type {
            AcmpMessageType::CONNECT_TX_COMMAND
            | AcmpMessageType::DISCONNECT_TX_COMMAND
            | AcmpMessageType::GET_TX_STATE_COMMAND
                if pdu.talker_entity_id == own =>
            {
                self.handle_talker_acmp(now, &pdu, out);
            }
            AcmpMessageType::CONNECT_RX_COMMAND
            | AcmpMessageType::DISCONNECT_RX_COMMAND
            | AcmpMessageType::GET_RX_STATE_COMMAND
            | AcmpMessageType::CONNECT_TX_RESPONSE
                if pdu.listener_entity_id == own =>
            {
                self.handle_listener_acmp(now, &pdu, out);
            }
            _ => {}
        }
    }

    /// Sends an ACMP message to the ACMP multicast address.
    pub(crate) fn emit_acmp(&self, pdu: &Acmpdu, out: &mut Vec<Emission>) {
        let mut bytes = vec![0; pdu.encoded_len()];
        if let Ok(length) = pdu.encode(&mut bytes) {
            bytes.truncate(length);
            self.emit(
                ACMP_DESTINATION,
                ETHERTYPE_AVTP,
                bytes,
                ACMP_TURNAROUND,
                None,
                out,
            );
        }
    }
}
