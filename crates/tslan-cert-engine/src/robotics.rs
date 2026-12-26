//! The Robotics Profile's frames, as pure functions: the IEEE 1722 TSCF
//! and NTSCF headers, the `ACF_GPC` message, the robotics payloads
//! (`JointCommandArray`, `JointStateArray`, `SafetyHeartbeat`), and the
//! Castagnoli CRC-32C with its implicit `data_id` (Robotics Profile, §4
//! and §5.1).
//!
//! The tester and the simulated DUT both build and read frames with
//! these, so a mistake here would show in the tests of the tests as a
//! good DUT failing.

use core::fmt;

use crate::{Frame, MacAddress};

/// IEEE 1722's ethertype.
pub const AVTP_ETHERTYPE: u16 = 0x22f0;

/// The ethertype of an IEEE 802.1Q VLAN tag.
pub const VLAN_ETHERTYPE: u16 = 0x8100;

/// The TSCF subtype (IEEE 1722-2016, Table 6).
pub const SUBTYPE_TSCF: u8 = 0x05;

/// The NTSCF subtype (IEEE 1722-2016, Table 6).
pub const SUBTYPE_NTSCF: u8 = 0x82;

/// The length of the TSCF header (IEEE 1722-2016, Figure 51).
pub const TSCF_HEADER_LEN: usize = 24;

/// The length of the NTSCF header (IEEE 1722-2016, Figure 50).
pub const NTSCF_HEADER_LEN: usize = 12;

/// `acf_msg_type` of `ACF_GPC` (IEEE 1722-2016, Table 22).
pub const ACF_GPC: u8 = 0x05;

/// `acf_msg_type` of `ACF_SENSOR` (IEEE 1722-2016, Table 22).
pub const ACF_SENSOR: u8 = 0x08;

/// The `gpc_msg_id` of every robotics frame (§4.2).
pub const GPC_MSG_ID: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x08];

/// The `group_id` a robot-wide `SafetyHeartbeat` stream derives its
/// `data_id` from (§4.3.4).
pub const ROBOT_WIDE_GROUP: u16 = 0xffff;

/// The length of a `JointCommand` or `JointState` slot.
pub const SLOT_LEN: usize = 24;

/// The length of the CRC-32C trailer.
pub const CRC_LEN: usize = 4;

/// `message_kind` values of the Cycle Header (§4.3.1).
pub mod kind {
    /// `JointCommandArray`.
    pub const JOINT_COMMAND_ARRAY: u8 = 0x01;
    /// `JointStateArray`.
    pub const JOINT_STATE_ARRAY: u8 = 0x02;
    /// `SafetyHeartbeat`.
    pub const SAFETY_HEARTBEAT: u8 = 0x03;
}

/// `system_flags` bits of the Cycle Header (§4.3.1).
pub mod system {
    /// `ARMED`.
    pub const ARMED: u16 = 0x0001;
    /// `ACTIVE`.
    pub const ACTIVE: u16 = 0x0002;
    /// `SOFT_ESTOP`.
    pub const SOFT_ESTOP: u16 = 0x0004;
    /// `HARD_STO_REQUEST`.
    pub const HARD_STO_REQUEST: u16 = 0x0008;
    /// `CLOCK_HOLDOVER`.
    pub const CLOCK_HOLDOVER: u16 = 0x0010;
    /// Bits 5 to 15, reserved and sent as 0.
    pub const RESERVED: u16 = 0xffe0;
}

/// `command_flags` bits of a `JointCommand` slot (§4.3.2).
pub mod command {
    /// `BRAKE_RELEASE_REQUEST`.
    pub const BRAKE_RELEASE_REQUEST: u8 = 0x01;
    /// `CLEAR_FAULT_REQUEST`.
    pub const CLEAR_FAULT_REQUEST: u8 = 0x02;
    /// Bits 2 to 7 of `command_flags`, reserved and sent as 0.
    pub const RESERVED: u8 = 0xfc;
    /// `command_mode` Impedance (PD+FF).
    pub const MODE_IMPEDANCE: u8 = 2;
}

/// `fault_flags` bits of a `JointState` slot (§4.3.3).
pub mod fault {
    /// `CRC_ERROR`.
    pub const CRC_ERROR: u16 = 0x0001;
    /// `SEQUENCE_SKIP`.
    pub const SEQUENCE_SKIP: u16 = 0x0002;
    /// `DEADLINE_MISS`.
    pub const DEADLINE_MISS: u16 = 0x0004;
    /// `WATCHDOG_TIMEOUT`.
    pub const WATCHDOG_TIMEOUT: u16 = 0x0008;
    /// `CLOCK_HOLDOVER`.
    pub const CLOCK_HOLDOVER: u16 = 0x0010;
    /// `CLOCK_LOST`.
    pub const CLOCK_LOST: u16 = 0x0020;
    /// `SOFT_ESTOP`.
    pub const SOFT_ESTOP: u16 = 0x0040;
    /// `HARD_STO`.
    pub const HARD_STO: u16 = 0x0080;
    /// `JOINT_UNREACHABLE`: the endpoint lost the device that drives the
    /// joint.
    pub const JOINT_UNREACHABLE: u16 = 0x0800;
    /// Bits 12 to 15, reserved and sent as 0.
    pub const RESERVED: u16 = 0xf000;
}

/// `status_flags` bits of a `JointState` slot (§4.3.3).
pub mod status {
    /// The `safety_state` field, bits 0 to 3.
    pub const SAFETY_STATE: u16 = 0x000f;
    /// `HOMED`.
    pub const HOMED: u16 = 0x0010;
    /// `BRAKE_ENGAGED`.
    pub const BRAKE_ENGAGED: u16 = 0x0020;
    /// `CALIBRATION_VALID`.
    pub const CALIBRATION_VALID: u16 = 0x0040;
    /// Bits 7 to 15, reserved and sent as 0.
    pub const RESERVED: u16 = 0xff80;
}

/// `estop_reason` codes of a `SafetyHeartbeat` (§4.3.4).
pub mod estop {
    /// `NOMINAL`: no e-stop.
    pub const NOMINAL: u16 = 0x0000;
    /// `OPERATOR_SOFT_ESTOP`.
    pub const OPERATOR_SOFT_ESTOP: u16 = 0x0001;
    /// `HARDWARE_STO_OPEN`.
    pub const HARDWARE_STO_OPEN: u16 = 0x0002;
    /// `SAFETY_BOUNDARY_FAULT`, the last code the profile defines.
    pub const LAST_DEFINED: u16 = 0x0007;
    /// The first vendor-specific code.
    pub const FIRST_VENDOR: u16 = 0x8000;

    /// Whether `code` is one the profile defines or a vendor-specific one,
    /// not a reserved one.
    pub fn is_valid(code: u16) -> bool {
        code <= LAST_DEFINED || code >= FIRST_VENDOR
    }
}

/// An actuator's safety state (§5.4), as `status_flags` carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SafetyState {
    Init,
    Armed,
    Active,
    CommandCoast,
    Damping,
    SafeTorqueOff,
}

impl SafetyState {
    /// The state a `status_flags` field carries, if it is one of the six.
    pub fn from_status(status_flags: u16) -> Option<Self> {
        match status_flags & status::SAFETY_STATE {
            0 => Some(Self::Init),
            1 => Some(Self::Armed),
            2 => Some(Self::Active),
            3 => Some(Self::CommandCoast),
            4 => Some(Self::Damping),
            5 => Some(Self::SafeTorqueOff),
            _ => None,
        }
    }

    /// Its value in `status_flags`.
    pub fn code(self) -> u16 {
        match self {
            Self::Init => 0,
            Self::Armed => 1,
            Self::Active => 2,
            Self::CommandCoast => 3,
            Self::Damping => 4,
            Self::SafeTorqueOff => 5,
        }
    }

    /// Its name, as the profile writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Init => "Init",
            Self::Armed => "Armed",
            Self::Active => "Active",
            Self::CommandCoast => "CommandCoast",
            Self::Damping => "Damping",
            Self::SafeTorqueOff => "SafeTorqueOff",
        }
    }

    /// Whether torque is energized: `Active` or `CommandCoast`.
    pub fn is_energized(self) -> bool {
        matches!(self, Self::Active | Self::CommandCoast)
    }
}

impl fmt::Display for SafetyState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// The default safety parameters (§5.3), in nanoseconds or cycles.
pub mod defaults {
    use crate::{MILLISECOND, Nanos};

    /// `max_missed_cycles`.
    pub const MAX_MISSED_CYCLES: u32 = 3;
    /// `damping_duration_ns`.
    pub const DAMPING_DURATION: Nanos = 50 * MILLISECOND;
    /// `heartbeat_timeout_ns`.
    pub const HEARTBEAT_TIMEOUT: Nanos = 50 * MILLISECOND;
    /// `max_clock_holdover_ns`.
    pub const MAX_CLOCK_HOLDOVER: Nanos = 50 * MILLISECOND;
    /// The longest `SafetyHeartbeat` period: 100 Hz (§4.3.4).
    pub const HEARTBEAT_PERIOD: Nanos = 10 * MILLISECOND;
}

/// Why a frame does not decode as a robotics or TSCF frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// It is not AVTP.
    NotAvtp,
    /// Its AVTP subtype is not the one expected.
    Subtype(u8),
    /// It is shorter than its fields say.
    Truncated,
    /// A length is not a whole number of quadlets.
    Unaligned,
    /// It carries no ACF message of the kind expected.
    NoMessage,
    /// Its `gpc_msg_id` is not the robotics one.
    MessageId,
    /// Its `message_kind` is not one of the three.
    Kind(u8),
    /// Its length does not match its `message_kind` and `slot_count`.
    Length,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvtp => write!(formatter, "not an AVTP frame"),
            Self::Subtype(subtype) => write!(formatter, "AVTP subtype 0x{subtype:02x}"),
            Self::Truncated => write!(formatter, "shorter than its fields say"),
            Self::Unaligned => write!(formatter, "a length that is not whole quadlets"),
            Self::NoMessage => write!(formatter, "no ACF message of the kind expected"),
            Self::MessageId => write!(formatter, "a gpc_msg_id other than 8C:1F:64:36:C0:08"),
            Self::Kind(kind) => write!(formatter, "message_kind 0x{kind:02x}"),
            Self::Length => write!(
                formatter,
                "a length that does not match its message_kind and slot_count"
            ),
        }
    }
}

impl std::error::Error for DecodeError {}

/// The CRC-32C (Castagnoli) table, reflected polynomial `0x82F63B78`.
const CRC32C_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x82f6_3b78
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

/// A CRC-32C computed over several pieces in turn.
#[derive(Debug, Clone, Copy)]
pub struct Crc32c(u32);

impl Default for Crc32c {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32c {
    /// A CRC with nothing taken in yet: initial value `0xFFFFFFFF`.
    pub fn new() -> Self {
        Self(0xffff_ffff)
    }

    /// Takes in more octets.
    pub fn update(&mut self, octets: &[u8]) {
        for octet in octets {
            let index = ((self.0 ^ u32::from(*octet)) & 0xff) as usize;
            self.0 = CRC32C_TABLE[index] ^ (self.0 >> 8);
        }
    }

    /// The CRC, after the final XOR.
    pub fn finish(self) -> u32 {
        self.0 ^ 0xffff_ffff
    }
}

/// The CRC-32C of `octets`.
pub fn crc32c(octets: &[u8]) -> u32 {
    let mut crc = Crc32c::new();
    crc.update(octets);
    crc.finish()
}

/// The direction octet a stream's `data_id` is derived with (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Command,
    State,
    Heartbeat,
}

impl Direction {
    /// Its octet.
    pub fn octet(self) -> u8 {
        match self {
            Self::Command => 0x01,
            Self::State => 0x02,
            Self::Heartbeat => 0x03,
        }
    }
}

/// A stream's `data_id`: the CRC-32C of its stream ID, direction and
/// `group_id`, big-endian (§5.1).
pub fn data_id(stream_id: u64, direction: Direction, group_id: u16) -> u32 {
    let mut buffer = [0; 11];
    buffer[..8].copy_from_slice(&stream_id.to_be_bytes());
    buffer[8] = direction.octet();
    buffer[9..].copy_from_slice(&group_id.to_be_bytes());
    crc32c(&buffer)
}

/// The CRC-32C a robotics frame carries: over `data_id`, `gpc_msg_id`,
/// `avtp_timestamp` (0 in NTSCF) and the payload before the trailer
/// (§5.1).
pub fn frame_crc(data_id: u32, gpc_msg_id: [u8; 6], avtp_timestamp: u32, payload: &[u8]) -> u32 {
    let mut crc = Crc32c::new();
    crc.update(&data_id.to_be_bytes());
    crc.update(&gpc_msg_id);
    crc.update(&avtp_timestamp.to_be_bytes());
    crc.update(payload);
    crc.finish()
}

/// A VLAN tag's priority and VID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    pub priority: u8,
    pub vid: u16,
}

impl Tag {
    /// Its tag control information.
    pub fn tci(self) -> u16 {
        (u16::from(self.priority & 0x07) << 13) | (self.vid & 0x0fff)
    }

    /// The tag a tag control information field carries.
    pub fn from_tci(tci: u16) -> Self {
        Self {
            priority: (tci >> 13) as u8,
            vid: tci & 0x0fff,
        }
    }
}

/// The AVTPDU an Ethernet frame carries, with its VLAN tag if it has one.
/// A tagged frame is one whose ethertype is the VLAN tag's, with the tag
/// control information and the inner ethertype at the start of its
/// payload.
pub fn avtpdu(frame: &Frame) -> Option<(Option<Tag>, &[u8])> {
    match frame.ethertype {
        AVTP_ETHERTYPE => Some((None, &frame.payload)),
        VLAN_ETHERTYPE => {
            let inner = frame.payload.get(2..4)?;
            if u16::from_be_bytes([inner[0], inner[1]]) != AVTP_ETHERTYPE {
                return None;
            }
            let tci = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
            Some((Some(Tag::from_tci(tci)), &frame.payload[4..]))
        }
        _ => None,
    }
}

/// An Ethernet frame carrying `avtpdu`, tagged when `tag` is given.
pub fn avtp_frame(
    destination: MacAddress,
    source: MacAddress,
    tag: Option<Tag>,
    avtpdu: Vec<u8>,
) -> Frame {
    match tag {
        None => Frame {
            destination,
            source,
            ethertype: AVTP_ETHERTYPE,
            payload: avtpdu,
        },
        Some(tag) => {
            let mut payload = Vec::with_capacity(avtpdu.len() + 4);
            payload.extend_from_slice(&tag.tci().to_be_bytes());
            payload.extend_from_slice(&AVTP_ETHERTYPE.to_be_bytes());
            payload.extend_from_slice(&avtpdu);
            Frame {
                destination,
                source,
                ethertype: VLAN_ETHERTYPE,
                payload,
            }
        }
    }
}

/// Which control format header an AVTPDU has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlFormat {
    Tscf,
    Ntscf,
}

/// The fields of a TSCF or NTSCF header a test looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlHeader {
    pub format: ControlFormat,
    /// `sv`.
    pub stream_valid: bool,
    /// `version`, 0 in IEEE 1722-2016.
    pub version: u8,
    /// `mr`, TSCF only.
    pub media_clock_restart: bool,
    /// `tv`, TSCF only.
    pub timestamp_valid: bool,
    pub sequence: u8,
    /// `tu`, TSCF only.
    pub timestamp_uncertain: bool,
    pub stream_id: u64,
    /// `avtp_timestamp`, TSCF only: 0 in NTSCF.
    pub avtp_timestamp: u32,
}

impl ControlHeader {
    /// A TSCF header with `sv` set, and `tv` set when a timestamp is given.
    pub fn tscf(stream_id: u64, sequence: u8, avtp_timestamp: Option<u32>) -> Self {
        Self {
            format: ControlFormat::Tscf,
            stream_valid: true,
            version: 0,
            media_clock_restart: false,
            timestamp_valid: avtp_timestamp.is_some(),
            sequence,
            timestamp_uncertain: false,
            stream_id,
            avtp_timestamp: avtp_timestamp.unwrap_or(0),
        }
    }

    /// The timestamp the CRC-32C covers: `avtp_timestamp` in TSCF, 0 in
    /// NTSCF (§5.1).
    pub fn protected_timestamp(&self) -> u32 {
        match self.format {
            ControlFormat::Tscf => self.avtp_timestamp,
            ControlFormat::Ntscf => 0,
        }
    }

    /// The AVTPDU of this header and the ACF messages given.
    pub fn encode(&self, acf: &[u8]) -> Vec<u8> {
        match self.format {
            ControlFormat::Tscf => {
                let mut out = vec![0; TSCF_HEADER_LEN];
                out[0] = SUBTYPE_TSCF;
                out[1] = (u8::from(self.stream_valid) << 7)
                    | ((self.version & 0x07) << 4)
                    | (u8::from(self.media_clock_restart) << 3)
                    | u8::from(self.timestamp_valid);
                out[2] = self.sequence;
                out[3] = u8::from(self.timestamp_uncertain);
                out[4..12].copy_from_slice(&self.stream_id.to_be_bytes());
                out[12..16].copy_from_slice(&self.avtp_timestamp.to_be_bytes());
                let length = u16::try_from(acf.len()).unwrap_or(u16::MAX);
                out[20..22].copy_from_slice(&length.to_be_bytes());
                out.extend_from_slice(acf);
                out
            }
            ControlFormat::Ntscf => {
                let mut out = vec![0; NTSCF_HEADER_LEN];
                let length = u16::try_from(acf.len()).unwrap_or(0x07ff).min(0x07ff);
                out[0] = SUBTYPE_NTSCF;
                out[1] = (u8::from(self.stream_valid) << 7)
                    | ((self.version & 0x07) << 4)
                    | (((length >> 8) as u8) & 0x07);
                out[2] = (length & 0xff) as u8;
                out[3] = self.sequence;
                out[4..12].copy_from_slice(&self.stream_id.to_be_bytes());
                out.extend_from_slice(acf);
                out
            }
        }
    }

    /// The header of a TSCF or NTSCF AVTPDU, and the ACF messages that
    /// follow it, as long as its length field says.
    pub fn decode(avtpdu: &[u8]) -> Result<(Self, &[u8]), DecodeError> {
        let subtype = *avtpdu.first().ok_or(DecodeError::Truncated)?;
        match subtype {
            SUBTYPE_TSCF => {
                let header = avtpdu
                    .get(..TSCF_HEADER_LEN)
                    .ok_or(DecodeError::Truncated)?;
                let length = usize::from(u16::from_be_bytes([header[20], header[21]]));
                let acf = avtpdu
                    .get(TSCF_HEADER_LEN..TSCF_HEADER_LEN + length)
                    .ok_or(DecodeError::Truncated)?;
                Ok((
                    Self {
                        format: ControlFormat::Tscf,
                        stream_valid: header[1] & 0x80 != 0,
                        version: (header[1] >> 4) & 0x07,
                        media_clock_restart: header[1] & 0x08 != 0,
                        timestamp_valid: header[1] & 0x01 != 0,
                        sequence: header[2],
                        timestamp_uncertain: header[3] & 0x01 != 0,
                        stream_id: read_u64(header, 4),
                        avtp_timestamp: read_u32(header, 12),
                    },
                    acf,
                ))
            }
            SUBTYPE_NTSCF => {
                let header = avtpdu
                    .get(..NTSCF_HEADER_LEN)
                    .ok_or(DecodeError::Truncated)?;
                let length = (usize::from(header[1] & 0x07) << 8) | usize::from(header[2]);
                let acf = avtpdu
                    .get(NTSCF_HEADER_LEN..NTSCF_HEADER_LEN + length)
                    .ok_or(DecodeError::Truncated)?;
                Ok((
                    Self {
                        format: ControlFormat::Ntscf,
                        stream_valid: header[1] & 0x80 != 0,
                        version: (header[1] >> 4) & 0x07,
                        media_clock_restart: false,
                        timestamp_valid: false,
                        sequence: header[3],
                        timestamp_uncertain: false,
                        stream_id: read_u64(header, 4),
                        avtp_timestamp: 0,
                    },
                    acf,
                ))
            }
            other => Err(DecodeError::Subtype(other)),
        }
    }
}

/// Reads a big-endian `u16` at `offset`; the caller has checked the
/// length.
pub(crate) fn read_u16(octets: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([octets[offset], octets[offset + 1]])
}

/// Reads a big-endian `u32` at `offset`; the caller has checked the
/// length.
pub(crate) fn read_u32(octets: &[u8], offset: usize) -> u32 {
    let mut value = [0; 4];
    value.copy_from_slice(&octets[offset..offset + 4]);
    u32::from_be_bytes(value)
}

/// Reads a big-endian `u64` at `offset`; the caller has checked the
/// length.
pub(crate) fn read_u64(octets: &[u8], offset: usize) -> u64 {
    let mut value = [0; 8];
    value.copy_from_slice(&octets[offset..offset + 8]);
    u64::from_be_bytes(value)
}

/// Reads a big-endian binary32 at `offset`; the caller has checked the
/// length.
pub(crate) fn read_f32(octets: &[u8], offset: usize) -> f32 {
    f32::from_bits(read_u32(octets, offset))
}

/// One ACF message: its type and its octets, its two-octet header
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcfMessage<'a> {
    pub message_type: u8,
    pub octets: &'a [u8],
}

/// The ACF messages of an AVTPDU's payload, in order (IEEE 1722-2016,
/// 9.4.1).
pub fn acf_messages(acf: &[u8]) -> Result<Vec<AcfMessage<'_>>, DecodeError> {
    if !acf.len().is_multiple_of(4) {
        return Err(DecodeError::Unaligned);
    }
    let mut messages = Vec::new();
    let mut rest = acf;
    while !rest.is_empty() {
        let word = read_u16(rest, 0);
        let length = usize::from(word & 0x01ff) * 4;
        if length == 0 {
            return Err(DecodeError::Truncated);
        }
        let octets = rest.get(..length).ok_or(DecodeError::Truncated)?;
        messages.push(AcfMessage {
            message_type: ((word >> 9) & 0x7f) as u8,
            octets,
        });
        rest = &rest[length..];
    }
    Ok(messages)
}

/// The two-octet header of an ACF message of `length` octets, padding
/// included.
fn acf_header(message_type: u8, length: usize) -> [u8; 2] {
    let quadlets = u16::try_from(length / 4).unwrap_or(0x01ff) & 0x01ff;
    ((u16::from(message_type & 0x7f) << 9) | quadlets).to_be_bytes()
}

/// An `ACF_GPC` message carrying `payload`, padded to whole quadlets
/// (IEEE 1722-2016, 9.4.7).
pub fn gpc_message(gpc_msg_id: [u8; 6], payload: &[u8]) -> Vec<u8> {
    let length = (8 + payload.len()).div_ceil(4) * 4;
    let mut out = vec![0; length];
    out[..2].copy_from_slice(&acf_header(ACF_GPC, length));
    out[2..8].copy_from_slice(&gpc_msg_id);
    out[8..8 + payload.len()].copy_from_slice(payload);
    out
}

/// The `gpc_msg_id` and payload of an `ACF_GPC` message.
pub fn decode_gpc<'a>(message: &AcfMessage<'a>) -> Result<([u8; 6], &'a [u8]), DecodeError> {
    if message.message_type != ACF_GPC {
        return Err(DecodeError::NoMessage);
    }
    let id = message.octets.get(2..8).ok_or(DecodeError::Truncated)?;
    let mut gpc_msg_id = [0; 6];
    gpc_msg_id.copy_from_slice(id);
    Ok((gpc_msg_id, &message.octets[8..]))
}

/// The robotics Cycle Header (§4.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CycleHeader {
    pub cycle_counter: u32,
    pub message_kind: u8,
    pub slot_count: u8,
    pub system_flags: u16,
}

/// A `JointCommand` slot (§4.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JointCommand {
    pub position_rad: f32,
    pub velocity_rad_s: f32,
    pub torque_ff_nm: f32,
    pub kp: f32,
    pub kd: f32,
    pub command_mode: u8,
    pub command_flags: u8,
    pub max_torque_q12_4: u16,
}

impl JointCommand {
    /// Whether all its floating-point fields are finite (§5.2, check 5).
    pub fn is_finite(&self) -> bool {
        [
            self.position_rad,
            self.velocity_rad_s,
            self.torque_ff_nm,
            self.kp,
            self.kd,
        ]
        .iter()
        .all(|value| value.is_finite())
    }

    fn encode(&self, out: &mut Vec<u8>) {
        for value in [
            self.position_rad,
            self.velocity_rad_s,
            self.torque_ff_nm,
            self.kp,
            self.kd,
        ] {
            out.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        out.push(self.command_mode);
        out.push(self.command_flags);
        out.extend_from_slice(&self.max_torque_q12_4.to_be_bytes());
    }

    fn decode(slot: &[u8]) -> Self {
        Self {
            position_rad: read_f32(slot, 0),
            velocity_rad_s: read_f32(slot, 4),
            torque_ff_nm: read_f32(slot, 8),
            kp: read_f32(slot, 12),
            kd: read_f32(slot, 16),
            command_mode: slot[20],
            command_flags: slot[21],
            max_torque_q12_4: read_u16(slot, 22),
        }
    }
}

/// A `JointState` slot (§4.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JointState {
    pub position_rad: f32,
    pub velocity_rad_s: f32,
    pub torque_meas_nm: f32,
    pub temp_c_ddeg: i16,
    pub bus_voltage_cv: u16,
    pub fault_flags: u16,
    pub status_flags: u16,
    pub obs_offset_ns: i32,
}

impl JointState {
    /// Its safety state, if `status_flags` carries one of the six.
    pub fn safety_state(&self) -> Option<SafetyState> {
        SafetyState::from_status(self.status_flags)
    }

    fn encode(&self, out: &mut Vec<u8>) {
        for value in [self.position_rad, self.velocity_rad_s, self.torque_meas_nm] {
            out.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        out.extend_from_slice(&self.temp_c_ddeg.to_be_bytes());
        out.extend_from_slice(&self.bus_voltage_cv.to_be_bytes());
        out.extend_from_slice(&self.fault_flags.to_be_bytes());
        out.extend_from_slice(&self.status_flags.to_be_bytes());
        out.extend_from_slice(&self.obs_offset_ns.to_be_bytes());
    }

    fn decode(slot: &[u8]) -> Self {
        Self {
            position_rad: read_f32(slot, 0),
            velocity_rad_s: read_f32(slot, 4),
            torque_meas_nm: read_f32(slot, 8),
            temp_c_ddeg: read_u16(slot, 12) as i16,
            bus_voltage_cv: read_u16(slot, 14),
            fault_flags: read_u16(slot, 16),
            status_flags: read_u16(slot, 18),
            obs_offset_ns: read_u32(slot, 20) as i32,
        }
    }
}

/// A `SafetyHeartbeat` body (§4.3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heartbeat {
    pub supervisor_epoch: u32,
    pub active_group_mask: u16,
    pub estop_reason: u16,
}

/// What follows the Cycle Header.
#[derive(Debug, Clone, PartialEq)]
pub enum RoboticsBody {
    Commands(Vec<JointCommand>),
    States {
        reference_obs_ns: u64,
        slots: Vec<JointState>,
    },
    Heartbeat(Heartbeat),
}

/// A robotics payload: its Cycle Header and body, without the CRC.
#[derive(Debug, Clone, PartialEq)]
pub struct RoboticsMessage {
    pub header: CycleHeader,
    pub body: RoboticsBody,
}

impl RoboticsMessage {
    /// A `JointCommandArray`.
    pub fn commands(cycle_counter: u32, system_flags: u16, slots: Vec<JointCommand>) -> Self {
        Self {
            header: CycleHeader {
                cycle_counter,
                message_kind: kind::JOINT_COMMAND_ARRAY,
                slot_count: u8::try_from(slots.len()).unwrap_or(u8::MAX),
                system_flags,
            },
            body: RoboticsBody::Commands(slots),
        }
    }

    /// A `JointStateArray`.
    pub fn states(
        cycle_counter: u32,
        system_flags: u16,
        reference_obs_ns: u64,
        slots: Vec<JointState>,
    ) -> Self {
        Self {
            header: CycleHeader {
                cycle_counter,
                message_kind: kind::JOINT_STATE_ARRAY,
                slot_count: u8::try_from(slots.len()).unwrap_or(u8::MAX),
                system_flags,
            },
            body: RoboticsBody::States {
                reference_obs_ns,
                slots,
            },
        }
    }

    /// A `SafetyHeartbeat`.
    pub fn heartbeat(cycle_counter: u32, heartbeat: Heartbeat) -> Self {
        Self {
            header: CycleHeader {
                cycle_counter,
                message_kind: kind::SAFETY_HEARTBEAT,
                slot_count: 0,
                system_flags: 0,
            },
            body: RoboticsBody::Heartbeat(heartbeat),
        }
    }

    /// Its octets, from the Cycle Header up to the CRC trailer.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&self.header.cycle_counter.to_be_bytes());
        out.push(self.header.message_kind);
        out.push(self.header.slot_count);
        out.extend_from_slice(&self.header.system_flags.to_be_bytes());
        match &self.body {
            RoboticsBody::Commands(slots) => slots.iter().for_each(|slot| slot.encode(&mut out)),
            RoboticsBody::States {
                reference_obs_ns,
                slots,
            } => {
                out.extend_from_slice(&reference_obs_ns.to_be_bytes());
                slots.iter().for_each(|slot| slot.encode(&mut out));
            }
            RoboticsBody::Heartbeat(heartbeat) => {
                out.extend_from_slice(&heartbeat.supervisor_epoch.to_be_bytes());
                out.extend_from_slice(&heartbeat.active_group_mask.to_be_bytes());
                out.extend_from_slice(&heartbeat.estop_reason.to_be_bytes());
            }
        }
        out
    }

    /// The message a payload carries, and the CRC in its trailer. Its
    /// length must match its `message_kind` and `slot_count`.
    pub fn decode(payload: &[u8]) -> Result<(Self, u32), DecodeError> {
        if payload.len() < 8 + CRC_LEN {
            return Err(DecodeError::Truncated);
        }
        let header = CycleHeader {
            cycle_counter: read_u32(payload, 0),
            message_kind: payload[4],
            slot_count: payload[5],
            system_flags: read_u16(payload, 6),
        };
        let slots = usize::from(header.slot_count);
        let expected = match header.message_kind {
            kind::JOINT_COMMAND_ARRAY => 8 + slots * SLOT_LEN + CRC_LEN,
            kind::JOINT_STATE_ARRAY => 16 + slots * SLOT_LEN + CRC_LEN,
            kind::SAFETY_HEARTBEAT => 8 + 8 + CRC_LEN,
            other => return Err(DecodeError::Kind(other)),
        };
        if payload.len() != expected {
            return Err(DecodeError::Length);
        }
        let body = match header.message_kind {
            kind::JOINT_COMMAND_ARRAY => RoboticsBody::Commands(
                payload[8..8 + slots * SLOT_LEN]
                    .as_chunks::<SLOT_LEN>()
                    .0
                    .iter()
                    .map(|slot| JointCommand::decode(slot))
                    .collect(),
            ),
            kind::JOINT_STATE_ARRAY => RoboticsBody::States {
                reference_obs_ns: read_u64(payload, 8),
                slots: payload[16..16 + slots * SLOT_LEN]
                    .as_chunks::<SLOT_LEN>()
                    .0
                    .iter()
                    .map(|slot| JointState::decode(slot))
                    .collect(),
            },
            _ => RoboticsBody::Heartbeat(Heartbeat {
                supervisor_epoch: read_u32(payload, 8),
                active_group_mask: read_u16(payload, 12),
                estop_reason: read_u16(payload, 14),
            }),
        };
        let crc = read_u32(payload, payload.len() - CRC_LEN);
        Ok((Self { header, body }, crc))
    }

    /// The command slots, if it is a `JointCommandArray`.
    pub fn command_slots(&self) -> Option<&[JointCommand]> {
        match &self.body {
            RoboticsBody::Commands(slots) => Some(slots),
            _ => None,
        }
    }

    /// The state slots and `reference_obs_ns`, if it is a
    /// `JointStateArray`.
    pub fn state_slots(&self) -> Option<(u64, &[JointState])> {
        match &self.body {
            RoboticsBody::States {
                reference_obs_ns,
                slots,
            } => Some((*reference_obs_ns, slots)),
            _ => None,
        }
    }

    /// The heartbeat body, if it is a `SafetyHeartbeat`.
    pub fn heartbeat_body(&self) -> Option<Heartbeat> {
        match &self.body {
            RoboticsBody::Heartbeat(heartbeat) => Some(*heartbeat),
            _ => None,
        }
    }
}

/// How a robotics frame is put together; the simulated DUT's faults
/// change one part at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Framing {
    pub header: ControlHeader,
    pub gpc_msg_id: [u8; 6],
    pub data_id: u32,
}

impl Framing {
    /// The AVTPDU carrying `message`, with the CRC-32C over `data_id`,
    /// `gpc_msg_id`, the protected timestamp and the payload.
    pub fn avtpdu(&self, message: &RoboticsMessage) -> Vec<u8> {
        let mut payload = message.encode();
        let crc = frame_crc(
            self.data_id,
            self.gpc_msg_id,
            self.header.protected_timestamp(),
            &payload,
        );
        payload.extend_from_slice(&crc.to_be_bytes());
        self.header.encode(&gpc_message(self.gpc_msg_id, &payload))
    }

    /// The AVTPDU carrying `message` with the CRC trailer given, right or
    /// wrong.
    pub fn avtpdu_with_crc(&self, message: &RoboticsMessage, crc: u32) -> Vec<u8> {
        let mut payload = message.encode();
        payload.extend_from_slice(&crc.to_be_bytes());
        self.header.encode(&gpc_message(self.gpc_msg_id, &payload))
    }
}

/// A robotics frame as the tester received it.
#[derive(Debug, Clone, PartialEq)]
pub struct RoboticsFrame {
    /// Its VLAN tag, if it arrived with one.
    pub tag: Option<Tag>,
    pub destination: MacAddress,
    pub header: ControlHeader,
    pub gpc_msg_id: [u8; 6],
    pub message: RoboticsMessage,
    /// The CRC its trailer carries.
    pub crc: u32,
    /// Its payload, from the Cycle Header up to the trailer.
    payload: Vec<u8>,
    /// How many ACF messages its AVTPDU carries.
    pub acf_message_count: usize,
}

impl RoboticsFrame {
    /// The robotics frame an Ethernet frame carries: a TSCF or NTSCF
    /// AVTPDU whose first ACF message is an `ACF_GPC` with a robotics
    /// payload. Its `gpc_msg_id` is not checked.
    pub fn decode(frame: &Frame) -> Result<Self, DecodeError> {
        let (tag, avtpdu) = avtpdu(frame).ok_or(DecodeError::NotAvtp)?;
        let (header, acf) = ControlHeader::decode(avtpdu)?;
        let messages = acf_messages(acf)?;
        let first = messages.first().ok_or(DecodeError::NoMessage)?;
        let (gpc_msg_id, gpc_payload) = decode_gpc(first)?;
        let (message, crc) = RoboticsMessage::decode(gpc_payload)?;
        Ok(Self {
            tag,
            destination: frame.destination,
            header,
            gpc_msg_id,
            message,
            crc,
            payload: gpc_payload[..gpc_payload.len() - CRC_LEN].to_vec(),
            acf_message_count: messages.len(),
        })
    }

    /// The CRC the frame should carry for a stream with `data_id`.
    pub fn expected_crc(&self, data_id: u32) -> u32 {
        frame_crc(
            data_id,
            self.gpc_msg_id,
            self.header.protected_timestamp(),
            &self.payload,
        )
    }

    /// The CRC over its fields with `avtp_timestamp` in place of its own,
    /// to tell which field a wrong CRC left out.
    pub fn crc_with_timestamp(&self, data_id: u32, avtp_timestamp: u32) -> u32 {
        frame_crc(data_id, self.gpc_msg_id, avtp_timestamp, &self.payload)
    }

    /// Whether its CRC is right for a stream with `data_id`.
    pub fn crc_matches(&self, data_id: u32) -> bool {
        self.expected_crc(data_id) == self.crc
    }
}

/// Whether a MAC address is a locally administered multicast address, as
/// the Robotics Profile's statically provisioned stream addresses are
/// (§6.1).
pub fn is_local_multicast(address: MacAddress) -> bool {
    address.0[0] & 0x03 == 0x03
}

/// Whether a MAC address lies in the MAAP dynamic allocation pool,
/// 91:E0:F0:00:00:00 to 91:E0:F0:00:FD:FF (IEEE 1722-2016, Annex B).
pub fn is_maap_dynamic(address: MacAddress) -> bool {
    let [a, b, c, d, e, _] = address.0;
    [a, b, c, d] == [0x91, 0xe0, 0xf0, 0x00] && e <= 0xfd
}

/// MAAP, the MAC Address Acquisition Protocol (IEEE 1722-2016, Annex B),
/// with which a hot-swappable tool takes its stream addresses (§6.1).
pub mod maap {
    use crate::{Frame, MILLISECOND, MacAddress, Nanos, SECOND};

    /// The MAAP subtype (IEEE 1722-2016, Table 6).
    pub const SUBTYPE: u8 = 0xfe;

    /// Where MAAP messages go, but for a DEFEND, which goes to the
    /// prober.
    pub const DESTINATION: MacAddress = MacAddress([0x91, 0xe0, 0xf0, 0x00, 0xff, 0x00]);

    /// The length of a MAAP PDU.
    pub const PDU_LEN: usize = 28;

    /// The probes a claim sends before it announces its block,
    /// MAAP_PROBE_RETRANSMITS.
    pub const PROBE_RETRANSMITS: u32 = 3;

    /// The least time between probes, MAAP_PROBE_INTERVAL_BASE.
    pub const PROBE_INTERVAL: Nanos = 500 * MILLISECOND;

    /// The most a probe interval adds at random,
    /// MAAP_PROBE_INTERVAL_VARIATION.
    pub const PROBE_VARIATION: Nanos = 100 * MILLISECOND;

    /// The time between announcements of a held block,
    /// MAAP_ANNOUNCE_INTERVAL_BASE.
    pub const ANNOUNCE_INTERVAL: Nanos = 30 * SECOND;

    /// The first address of the dynamic allocation pool.
    const POOL_START: u64 = 0x91e0_f000_0000;

    /// The number of addresses in the dynamic allocation pool.
    const POOL_SIZE: u64 = 0xfe00;

    /// A MAAP message type.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MessageType {
        Probe,
        Defend,
        Announce,
    }

    impl MessageType {
        fn code(self) -> u8 {
            match self {
                Self::Probe => 1,
                Self::Defend => 2,
                Self::Announce => 3,
            }
        }

        /// Its name, as Annex B writes it.
        pub fn name(self) -> &'static str {
            match self {
                Self::Probe => "MAAP_PROBE",
                Self::Defend => "MAAP_DEFEND",
                Self::Announce => "MAAP_ANNOUNCE",
            }
        }
    }

    /// A MAAP PDU's fields (IEEE 1722-2016, B.2).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Message {
        pub message_type: MessageType,
        pub requested_start: MacAddress,
        pub requested_count: u16,
        /// For a DEFEND, the part of the request that is taken.
        pub conflict_start: MacAddress,
        pub conflict_count: u16,
    }

    impl Message {
        /// A message about `count` addresses from `start`, with no
        /// conflict.
        pub fn new(message_type: MessageType, start: MacAddress, count: u16) -> Self {
            Self {
                message_type,
                requested_start: start,
                requested_count: count,
                conflict_start: MacAddress([0; 6]),
                conflict_count: 0,
            }
        }

        /// Its AVTPDU: version 1, 16 octets of control data, no stream ID.
        pub fn encode(&self) -> Vec<u8> {
            let mut out = vec![0; PDU_LEN];
            out[0] = SUBTYPE;
            out[1] = self.message_type.code();
            out[2..4].copy_from_slice(&((1u16 << 11) | 16).to_be_bytes());
            out[12..18].copy_from_slice(&self.requested_start.0);
            out[18..20].copy_from_slice(&self.requested_count.to_be_bytes());
            out[20..26].copy_from_slice(&self.conflict_start.0);
            out[26..28].copy_from_slice(&self.conflict_count.to_be_bytes());
            out
        }

        /// The message an AVTPDU carries, if it is a MAAP PDU.
        pub fn decode(avtpdu: &[u8]) -> Option<Self> {
            let pdu = avtpdu.get(..PDU_LEN)?;
            if pdu[0] != SUBTYPE {
                return None;
            }
            let message_type = match pdu[1] & 0x0f {
                1 => MessageType::Probe,
                2 => MessageType::Defend,
                3 => MessageType::Announce,
                _ => return None,
            };
            let address = |at: usize| {
                let mut octets = [0; 6];
                octets.copy_from_slice(&pdu[at..at + 6]);
                MacAddress(octets)
            };
            Some(Self {
                message_type,
                requested_start: address(12),
                requested_count: u16::from_be_bytes([pdu[18], pdu[19]]),
                conflict_start: address(20),
                conflict_count: u16::from_be_bytes([pdu[26], pdu[27]]),
            })
        }

        /// Whether its requested addresses overlap `count` addresses from
        /// `start`.
        pub fn overlaps(&self, start: MacAddress, count: u16) -> bool {
            let ours = number(self.requested_start);
            let theirs = number(start);
            theirs < ours + u64::from(self.requested_count) && ours < theirs + u64::from(count)
        }

        /// Whether `address` is one of its requested addresses.
        pub fn covers(&self, address: MacAddress) -> bool {
            self.overlaps(address, 1)
        }

        /// It in a frame from `source` to `destination`.
        pub fn frame(&self, destination: MacAddress, source: MacAddress) -> Frame {
            Frame {
                destination,
                source,
                ethertype: super::AVTP_ETHERTYPE,
                payload: self.encode(),
            }
        }
    }

    /// The address `offset` into the dynamic allocation pool, wrapping
    /// round it.
    pub fn pool_address(offset: u64) -> MacAddress {
        let number = POOL_START + offset % POOL_SIZE;
        let mut octets = [0; 6];
        octets.copy_from_slice(&number.to_be_bytes()[2..]);
        MacAddress(octets)
    }

    fn number(address: MacAddress) -> u64 {
        let mut octets = [0; 8];
        octets[2..].copy_from_slice(&address.0);
        u64::from_be_bytes(octets)
    }
}

/// The signed difference `later - earlier` of two times modulo 2^32, as
/// §5.2 compares them.
pub fn wrapping_difference(later: u32, earlier: u32) -> i32 {
    later.wrapping_sub(earlier) as i32
}

/// Whether `received` advances on `last` as a counter or epoch must:
/// by 1 to 2^31 - 1, modulo 2^32 (§5.2).
pub fn advances(received: u32, last: u32) -> bool {
    let step = received.wrapping_sub(last);
    (1..=0x7fff_ffff).contains(&step)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0x5e, 0x10, 0, 1]);
    const GROUP: MacAddress = MacAddress([0x03, 0, 0x5e, 0x52, 0, 1]);

    #[test]
    fn crc32c_has_its_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        let mut pieces = Crc32c::new();
        pieces.update(b"1234");
        pieces.update(b"56789");
        assert_eq!(pieces.finish(), 0xe306_9283);
    }

    #[test]
    fn data_id_covers_stream_direction_and_group() {
        let base = data_id(0x0200_5e10_0001_0001, Direction::Command, 2);
        assert_ne!(base, data_id(0x0200_5e10_0001_0002, Direction::Command, 2));
        assert_ne!(base, data_id(0x0200_5e10_0001_0001, Direction::State, 2));
        assert_ne!(base, data_id(0x0200_5e10_0001_0001, Direction::Command, 3));
        let mut buffer = [0u8; 11];
        buffer[..8].copy_from_slice(&0x0200_5e10_0001_0001u64.to_be_bytes());
        buffer[8] = 1;
        buffer[10] = 2;
        assert_eq!(base, crc32c(&buffer));
    }

    fn framing(timestamp: Option<u32>) -> Framing {
        let stream_id = 0x0200_5e10_0001_0001;
        Framing {
            header: ControlHeader::tscf(stream_id, 9, timestamp),
            gpc_msg_id: GPC_MSG_ID,
            data_id: data_id(stream_id, Direction::Command, 2),
        }
    }

    #[test]
    fn a_command_frame_reads_back_with_its_crc() {
        let slot = JointCommand {
            position_rad: 0.5,
            kp: 40.0,
            command_mode: command::MODE_IMPEDANCE,
            max_torque_q12_4: 16 * 20,
            ..JointCommand::default()
        };
        let message = RoboticsMessage::commands(77, system::ARMED, vec![slot, slot]);
        let framing = framing(Some(123_456));
        let frame = avtp_frame(
            GROUP,
            DEVICE,
            Some(Tag {
                priority: 6,
                vid: 2,
            }),
            framing.avtpdu(&message),
        );
        let read = RoboticsFrame::decode(&frame).expect("a robotics frame");
        assert_eq!(
            read.tag,
            Some(Tag {
                priority: 6,
                vid: 2
            })
        );
        assert_eq!(read.message, message);
        assert_eq!(read.header, framing.header);
        assert!(read.crc_matches(framing.data_id));
        assert!(!read.crc_matches(framing.data_id ^ 1));
        // 24 TSCF + 8 ACF_GPC + 8 header + 2 slots + 4 CRC.
        assert_eq!(framing.avtpdu(&message).len(), 24 + 8 + 8 + 48 + 4);
    }

    #[test]
    fn the_crc_covers_the_timestamp() {
        let message = RoboticsMessage::heartbeat(
            1,
            Heartbeat {
                supervisor_epoch: 3,
                active_group_mask: 0x0004,
                estop_reason: estop::NOMINAL,
            },
        );
        let framing = framing(Some(1000));
        let mut avtpdu = framing.avtpdu(&message);
        avtpdu[15] ^= 0x01;
        let frame = avtp_frame(GROUP, DEVICE, None, avtpdu);
        let read = RoboticsFrame::decode(&frame).expect("a robotics frame");
        assert!(!read.crc_matches(framing.data_id));
        assert_eq!(read.message, message);
    }

    #[test]
    fn a_state_frame_reads_back_in_ntscf() {
        let state = JointState {
            temp_c_ddeg: -125,
            obs_offset_ns: -300,
            status_flags: SafetyState::Damping.code() | status::HOMED,
            ..JointState::default()
        };
        let message = RoboticsMessage::states(5, 0, 1 << 40, vec![state]);
        let mut framing = framing(None);
        framing.header.format = ControlFormat::Ntscf;
        let frame = avtp_frame(GROUP, DEVICE, None, framing.avtpdu(&message));
        let read = RoboticsFrame::decode(&frame).expect("a robotics frame");
        assert_eq!(read.header.format, ControlFormat::Ntscf);
        assert_eq!(read.message, message);
        assert!(read.crc_matches(framing.data_id));
        let (_, slots) = read.message.state_slots().expect("states");
        assert_eq!(slots[0].safety_state(), Some(SafetyState::Damping));
    }

    #[test]
    fn a_wrong_length_does_not_decode() {
        let message = RoboticsMessage::commands(1, 0, vec![JointCommand::default()]);
        let mut payload = message.encode();
        payload.extend_from_slice(&[0; 8]);
        assert_eq!(RoboticsMessage::decode(&payload), Err(DecodeError::Length));
        payload[4] = 0x09;
        assert_eq!(RoboticsMessage::decode(&payload), Err(DecodeError::Kind(9)));
    }

    #[test]
    fn counters_advance_modulo_two_to_the_32() {
        assert!(advances(1, 0));
        assert!(advances(0, u32::MAX));
        assert!(!advances(5, 5));
        assert!(!advances(4, 5));
        assert_eq!(wrapping_difference(5, u32::MAX), 6);
        assert_eq!(wrapping_difference(u32::MAX, 5), -6);
    }

    #[test]
    fn addresses_are_classified() {
        assert!(is_local_multicast(GROUP));
        assert!(!is_local_multicast(MacAddress([0x91, 0xe0, 0xf0, 0, 1, 2])));
        assert!(is_maap_dynamic(MacAddress([0x91, 0xe0, 0xf0, 0, 1, 2])));
        assert!(!is_maap_dynamic(MacAddress([0x91, 0xe0, 0xf0, 0, 0xfe, 2])));
        assert!(estop::is_valid(estop::HARDWARE_STO_OPEN));
        assert!(!estop::is_valid(0x0100));
        assert!(estop::is_valid(0x8001));
    }

    #[test]
    fn maap_messages_round_trip() {
        let message = maap::Message {
            message_type: maap::MessageType::Defend,
            requested_start: MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x00]),
            requested_count: 4,
            conflict_start: MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x02]),
            conflict_count: 2,
        };
        let pdu = message.encode();
        assert_eq!(&pdu[..4], &[0xfe, 0x02, 0x08, 0x10]);
        assert_eq!(maap::Message::decode(&pdu), Some(message));
        assert_eq!(maap::Message::decode(&pdu[..20]), None);
        assert!(message.covers(MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x03])));
        assert!(!message.covers(MacAddress([0x91, 0xe0, 0xf0, 0x00, 0x12, 0x04])));
        assert!(is_maap_dynamic(maap::pool_address(0xfdff)));
        assert_eq!(maap::pool_address(0xfe00), maap::pool_address(0));
    }
}
