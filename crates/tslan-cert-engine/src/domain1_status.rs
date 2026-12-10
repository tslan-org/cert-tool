//! The Working Clock status query: what a DUT's domain 1 does, read
//! through ATDECC.
//!
//! The wire shows a Working Clock grandmaster's time, but not what an
//! endpoint that follows the clock does with it: whether it took or
//! rejected a Sync, whether it is in holdover, whether it has lost the
//! clock, and the time it recovered. IEEE 1722.1's descriptors have no
//! field for these, so the AVB Core Profile defines this query (§2.5), an
//! AECP VENDOR_UNIQUE_COMMAND, which a device with an ATDECC entity should
//! answer (CORE-33). A DUT that does not answer leaves the tests that need
//! it INCONCLUSIVE.
//!
//! The command's data is the AVB_INTERFACE's descriptor type and index.
//! The response's data, after them, is 40 octets in protocol version 1:
//!
//! | Octets | Field |
//! |---|---|
//! | 0 | flags ([`StatusFlags`]) |
//! | 1 | logMessageInterval of the domain 1 Syncs it takes or sends |
//! | 2 to 3 | sequenceId of the last Sync it took as valid |
//! | 4 to 11 | the domain 1 grandmaster's clock identity |
//! | 12 to 15 | Syncs taken as valid |
//! | 16 to 19 | Syncs the plausibility check rejected |
//! | 20 to 23 | times it entered holdover |
//! | 24 to 27 | times it lost the clock |
//! | 28 to 37 | the Working Clock time when the command arrived, as a PTP timestamp (TIME_VALID) |
//! | 38 | protocol_version, 1 |
//! | 39 | reserved |
//!
//! A later version only adds fields at the end, which the tester skips.

use atdecc::{AecpHeader, AecpMessageType, DescriptorType, EntityId, VendorUniquePdu};
use gptp::{ClockIdentity, Timestamp};

use crate::Nanos;

/// The query's protocol ID (§2.5): the tsLAN MA-S `8C-1F-64-36-C` with
/// the sub-protocol `0x00A`.
pub const PROTOCOL_ID: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x0a];

/// The version of the query this tester implements, in the response's
/// `protocol_version`.
pub const PROTOCOL_VERSION: u8 = 1;

/// The status query's command type.
pub const GET_WORKING_CLOCK_STATUS: u16 = 0x0000;

/// AECP status codes of the response (IEEE 1722.1-2021 9.2.1.1.6).
pub const SUCCESS: u8 = 0;
/// The status of a DUT that has no Working Clock status to give.
pub const NOT_IMPLEMENTED: u8 = 1;
/// The status for an interface the entity does not have.
pub const NO_SUCH_DESCRIPTOR: u8 = 2;

/// The length of the response's data after the descriptor.
const DATA_LENGTH: usize = 40;

/// What the DUT says of its Working Clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct StatusFlags(pub u8);

impl StatusFlags {
    /// It runs domain 1 on this interface.
    pub const RUNNING: u8 = 0x01;
    /// It is the Working Clock grandmaster.
    pub const GRANDMASTER: u8 = 0x02;
    /// The port that carries domain 1 is asCapable.
    pub const AS_CAPABLE: u8 = 0x04;
    /// It follows a grandmaster, from valid Syncs.
    pub const LOCKED: u8 = 0x08;
    /// It holds over on its local oscillator.
    pub const HOLDOVER: u8 = 0x10;
    /// The holdover time ended before valid Syncs returned.
    pub const LOST: u8 = 0x20;
    /// The time field holds the Working Clock time.
    pub const TIME_VALID: u8 = 0x40;
    /// Bit 7, which is zero.
    pub const RESERVED: u8 = 0x80;

    /// Whether every bit of `flag` is set.
    pub fn contains(self, flag: u8) -> bool {
        self.0 & flag == flag
    }
}

/// A Working Clock status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkingClockStatus {
    /// Its state, as [`StatusFlags`] bits.
    pub flags: StatusFlags,
    /// logMessageInterval of the domain 1 Syncs it takes or sends.
    pub log_sync_interval: i8,
    /// sequenceId of the last Sync it took as valid.
    pub last_sequence: u16,
    /// The domain 1 grandmaster: itself, or the one it follows.
    pub grandmaster: ClockIdentity,
    /// Syncs it took as valid since it started.
    pub valid_syncs: u32,
    /// Syncs its plausibility check rejected.
    pub rejected_syncs: u32,
    /// Times it entered holdover.
    pub holdovers: u32,
    /// Times it lost the clock.
    pub losses: u32,
    /// The Working Clock time when the command arrived, in nanoseconds.
    pub time: Option<Nanos>,
    /// The version of the query the DUT implements.
    pub protocol_version: u8,
}

impl Default for WorkingClockStatus {
    /// Not running, in this tester's protocol version.
    fn default() -> Self {
        Self {
            flags: StatusFlags::default(),
            log_sync_interval: 0,
            last_sequence: 0,
            grandmaster: ClockIdentity(0),
            valid_syncs: 0,
            rejected_syncs: 0,
            holdovers: 0,
            losses: 0,
            time: None,
            protocol_version: PROTOCOL_VERSION,
        }
    }
}

impl WorkingClockStatus {
    /// Whether the port that carries domain 1 is asCapable.
    pub fn as_capable(&self) -> bool {
        self.flags.contains(StatusFlags::AS_CAPABLE)
    }

    /// Whether it follows a grandmaster from valid Syncs.
    pub fn locked(&self) -> bool {
        self.flags.contains(StatusFlags::LOCKED)
    }

    /// Whether it holds over on its own oscillator.
    pub fn holdover(&self) -> bool {
        self.flags.contains(StatusFlags::HOLDOVER)
    }

    /// Whether it has lost the clock.
    pub fn lost(&self) -> bool {
        self.flags.contains(StatusFlags::LOST)
    }

    /// Its state in a word, for messages.
    pub fn describe(&self) -> &'static str {
        if !self.flags.contains(StatusFlags::RUNNING) {
            "not running"
        } else if self.flags.contains(StatusFlags::GRANDMASTER) {
            "grandmaster"
        } else if self.lost() {
            "lost"
        } else if self.holdover() {
            "holdover"
        } else if self.locked() {
            "locked"
        } else {
            "unlocked"
        }
    }

    /// The response's data after the descriptor.
    pub fn encode(&self) -> [u8; DATA_LENGTH] {
        let mut data = [0; DATA_LENGTH];
        let mut flags = self.flags.0 & !StatusFlags::TIME_VALID;
        let timestamp = self.time.and_then(Timestamp::from_nanos);
        if timestamp.is_some() {
            flags |= StatusFlags::TIME_VALID;
        }
        data[0] = flags;
        data[1] = self.log_sync_interval as u8;
        data[2..4].copy_from_slice(&self.last_sequence.to_be_bytes());
        data[4..12].copy_from_slice(&self.grandmaster.0.to_be_bytes());
        data[12..16].copy_from_slice(&self.valid_syncs.to_be_bytes());
        data[16..20].copy_from_slice(&self.rejected_syncs.to_be_bytes());
        data[20..24].copy_from_slice(&self.holdovers.to_be_bytes());
        data[24..28].copy_from_slice(&self.losses.to_be_bytes());
        if let Some(timestamp) = timestamp {
            data[28..34].copy_from_slice(&timestamp.seconds.to_be_bytes()[2..]);
            data[34..38].copy_from_slice(&timestamp.nanoseconds.to_be_bytes());
        }
        data[38] = self.protocol_version;
        data
    }

    /// Reads the response's data after the descriptor.
    pub fn decode(data: &[u8]) -> Option<Self> {
        let data: &[u8; DATA_LENGTH] = data.get(..DATA_LENGTH)?.try_into().ok()?;
        let read_u32 =
            |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let flags = StatusFlags(data[0]);
        let mut seconds = [0; 8];
        seconds[2..].copy_from_slice(&data[28..34]);
        let time = flags.contains(StatusFlags::TIME_VALID).then(|| {
            Timestamp {
                seconds: u64::from_be_bytes(seconds),
                nanoseconds: read_u32(34),
            }
            .nanos()
        });
        Some(Self {
            flags,
            log_sync_interval: data[1] as i8,
            last_sequence: u16::from_be_bytes([data[2], data[3]]),
            grandmaster: ClockIdentity(u64::from_be_bytes(data[4..12].try_into().ok()?)),
            valid_syncs: read_u32(12),
            rejected_syncs: read_u32(16),
            holdovers: read_u32(20),
            losses: read_u32(24),
            time,
            protocol_version: data[38],
        })
    }
}

/// The command's payload after the protocol ID: the command type and the
/// AVB_INTERFACE.
fn command_payload(interface: u16) -> [u8; 6] {
    let mut payload = [0; 6];
    payload[0..2].copy_from_slice(&GET_WORKING_CLOCK_STATUS.to_be_bytes());
    payload[2..4].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
    payload[4..6].copy_from_slice(&interface.to_be_bytes());
    payload
}

/// The command, for `interface` of `target`.
pub fn encode_command(
    target: EntityId,
    controller: EntityId,
    sequence_id: u16,
    interface: u16,
) -> Vec<u8> {
    let header = AecpHeader {
        message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
        status: 0,
        target_entity_id: target,
        controller_entity_id: controller,
        sequence_id,
    };
    let mut out = vec![0; AecpHeader::LEN + 12];
    let length = header
        .encode(&[&PROTOCOL_ID, &command_payload(interface)], &mut out)
        .unwrap_or(0);
    out.truncate(length);
    out
}

/// The AVB_INTERFACE a command asks about, if the PDU is this query's
/// command.
pub fn decode_command(pdu: &VendorUniquePdu) -> Option<u16> {
    let ours = pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_COMMAND
        && pdu.protocol_id == PROTOCOL_ID
        && pdu.payload.get(0..2) == Some(&GET_WORKING_CLOCK_STATUS.to_be_bytes()[..]);
    if !ours {
        return None;
    }
    let interface = pdu.payload.get(4..6)?;
    Some(u16::from_be_bytes([interface[0], interface[1]]))
}

/// Whether an AECPDU is this query's command, for a DUT that dispatches
/// vendor unique commands by protocol.
pub fn is_command(payload: &[u8]) -> bool {
    VendorUniquePdu::decode(payload)
        .ok()
        .and_then(|pdu| decode_command(&pdu))
        .is_some()
}

/// The response to `command`: `status` with no data, or SUCCESS with
/// the status given.
pub fn encode_response(
    command: &VendorUniquePdu,
    status: Result<&WorkingClockStatus, u8>,
) -> Vec<u8> {
    let header = AecpHeader {
        message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
        status: match status {
            Ok(_) => SUCCESS,
            Err(code) => code,
        },
        ..command.header
    };
    let echoed = command.payload.get(..6).unwrap_or(command.payload);
    let data = status.map(WorkingClockStatus::encode).ok();
    let data: &[u8] = data.as_ref().map_or(&[], |data| &data[..]);
    let mut out = vec![0; AecpHeader::LEN + 6 + echoed.len() + data.len()];
    let length = header
        .encode(&[&PROTOCOL_ID, echoed, data], &mut out)
        .unwrap_or(0);
    out.truncate(length);
    out
}

/// What a response says: the status code, and on SUCCESS the Working
/// Clock status. `None` when the PDU is not the response to the command
/// with these entities and sequence.
pub fn decode_response(
    payload: &[u8],
    target: EntityId,
    controller: EntityId,
    sequence_id: u16,
) -> Option<Result<WorkingClockStatus, u8>> {
    let pdu = VendorUniquePdu::decode(payload).ok()?;
    let ours = pdu.header.message_type == AecpMessageType::VENDOR_UNIQUE_RESPONSE
        && pdu.protocol_id == PROTOCOL_ID
        && pdu.header.target_entity_id == target
        && pdu.header.controller_entity_id == controller
        && pdu.header.sequence_id == sequence_id;
    if !ours {
        return None;
    }
    if pdu.header.status != SUCCESS {
        return Some(Err(pdu.header.status));
    }
    Some(
        pdu.payload
            .get(6..)
            .and_then(WorkingClockStatus::decode)
            .ok_or(u8::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_reads_back_as_written() {
        let status = WorkingClockStatus {
            flags: StatusFlags(StatusFlags::RUNNING | StatusFlags::LOCKED),
            log_sync_interval: -7,
            last_sequence: 513,
            grandmaster: ClockIdentity(0x0274_73ff_fe6c_0001),
            valid_syncs: 1_000,
            rejected_syncs: 2,
            holdovers: 1,
            losses: 0,
            time: Some(5_000_000_123),
            protocol_version: PROTOCOL_VERSION,
        };
        let command = encode_command(EntityId(7), EntityId(9), 42, 0);
        let pdu = VendorUniquePdu::decode(&command).unwrap();
        assert_eq!(decode_command(&pdu), Some(0));
        assert!(is_command(&command));
        let response = encode_response(&pdu, Ok(&status));
        let read = decode_response(&response, EntityId(7), EntityId(9), 42).unwrap();
        let mut expected = status;
        expected.flags.0 |= StatusFlags::TIME_VALID;
        assert_eq!(read, Ok(expected));
        assert_eq!(
            decode_response(&response, EntityId(7), EntityId(9), 43),
            None
        );
        let refused = encode_response(&pdu, Err(NOT_IMPLEMENTED));
        assert_eq!(
            decode_response(&refused, EntityId(7), EntityId(9), 42),
            Some(Err(NOT_IMPLEMENTED))
        );
    }

    #[test]
    fn speaks_the_profiles_protocol_and_version() {
        let command = encode_command(EntityId(7), EntityId(9), 1, 3);
        let pdu = VendorUniquePdu::decode(&command).unwrap();
        assert_eq!(pdu.protocol_id, [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x0a]);
        assert_eq!(pdu.payload, [0x00, 0x00, 0x00, 0x09, 0x00, 0x03]);
        let response = encode_response(&pdu, Ok(&WorkingClockStatus::default()));
        let response = VendorUniquePdu::decode(&response).unwrap();
        assert_eq!(response.payload.len(), 6 + 40);
        assert_eq!(response.payload[6 + 38], 1);
        assert_eq!(response.payload[6 + 39], 0);
        // A later version's longer response still reads.
        let mut longer = response.payload.to_vec();
        longer.extend_from_slice(&[0xaa; 8]);
        let read = WorkingClockStatus::decode(&longer[6..]).unwrap();
        assert_eq!(read.protocol_version, 1);
    }
}
