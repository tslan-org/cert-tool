//! Monitor-mode 802.11 captures, read without I/O: pcap and pcapng files
//! whose frames carry radiotap headers.
//!
//! [`read_capture`] takes a whole file's octets and gives back every
//! frame it holds, in file order, with its radiotap fields and its 802.11
//! MAC header decoded. A frame whose radiotap header says its FCS failed
//! is dropped and counted; a frame that does not decode is counted too.
//! The body of a data frame is read into MSDUs ([`AirFrame::msdus`]) when
//! it is not protected: over a protected BSS only the headers are seen.
//!
//! [`read_wired_capture`] reads a capture of the access point's wired
//! port, Ethernet frames, for the checks that compare the two sides.
//!
//! [`build`] makes such frames and [`write_pcap`] writes them, for the
//! tests and for anyone who wants a synthetic capture.

use core::fmt;

use crate::{MacAddress, Nanos};

/// The link type of 802.11 frames that start with a radiotap header.
pub const LINKTYPE_RADIOTAP: u32 = 127;
/// The link type of 802.11 frames with no radiotap header.
pub const LINKTYPE_IEEE802_11: u32 = 105;
/// The link type of Ethernet frames.
pub const LINKTYPE_ETHERNET: u32 = 1;

/// pcap's magic numbers, as written in the file's own byte order.
const PCAP_MICROSECONDS: u32 = 0xa1b2_c3d4;
const PCAP_NANOSECONDS: u32 = 0xa1b2_3c4d;
/// pcapng's Section Header Block type and its byte order magic.
const PCAPNG_SECTION: u32 = 0x0a0d_0d0a;
const PCAPNG_BYTE_ORDER: u32 = 0x1a2b_3c4d;
const PCAPNG_INTERFACE: u32 = 1;
const PCAPNG_SIMPLE_PACKET: u32 = 3;
const PCAPNG_ENHANCED_PACKET: u32 = 6;
/// The if_tsresol option of an Interface Description Block.
const OPTION_TIME_RESOLUTION: u16 = 9;

/// The radiotap flags field's bits.
const FLAG_FCS_AT_END: u8 = 0x10;
const FLAG_BAD_FCS: u8 = 0x40;

/// Why a capture could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// Neither a pcap nor a pcapng file.
    UnknownFormat,
    /// The frames are of a link type other than 802.11.
    UnsupportedLinkType(u32),
    /// A wired capture's frames are of a link type other than Ethernet.
    NotEthernet(u32),
    /// The file ends inside a header or a block, at this octet.
    Truncated(usize),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFormat => formatter.write_str("neither a pcap nor a pcapng file"),
            Self::UnsupportedLinkType(link_type) => write!(
                formatter,
                "frames of link type {link_type}, not 802.11 with radiotap (127) or without (105)"
            ),
            Self::NotEthernet(link_type) => write!(
                formatter,
                "frames of link type {link_type}, not Ethernet (1)"
            ),
            Self::Truncated(at) => write!(formatter, "the file is cut short at octet {at}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// The radiotap fields the checks use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Radiotap {
    /// The TSF of the BSS as the frame began on air, in microseconds.
    pub tsft: Option<u64>,
    /// The flags field.
    pub flags: u8,
    /// The channel's centre frequency in MHz.
    pub frequency: Option<u16>,
    /// The signal in dBm.
    pub signal: Option<i8>,
}

/// The type field of an 802.11 frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameType {
    Management,
    Control,
    Data,
    Extension,
}

/// Management subtypes the checks use.
pub mod subtype {
    /// An Association Response.
    pub const ASSOCIATION_RESPONSE: u8 = 1;
    /// A Reassociation Response.
    pub const REASSOCIATION_RESPONSE: u8 = 3;
    /// A Probe Response.
    pub const PROBE_RESPONSE: u8 = 5;
    /// A Beacon.
    pub const BEACON: u8 = 8;
    /// An Action frame.
    pub const ACTION: u8 = 13;
    /// An Action frame that is not acknowledged.
    pub const ACTION_NO_ACK: u8 = 14;
}

/// An 802.11 MAC header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacHeader {
    pub frame_type: FrameType,
    pub subtype: u8,
    pub to_ds: bool,
    pub from_ds: bool,
    pub retry: bool,
    /// The power management bit: the sender goes into power save.
    pub power_management: bool,
    /// The protected frame bit: the body is encrypted.
    pub protected: bool,
    pub address1: MacAddress,
    pub address2: Option<MacAddress>,
    pub address3: Option<MacAddress>,
    pub address4: Option<MacAddress>,
    /// The sequence number, without the fragment number.
    pub sequence: u16,
    /// A QoS data frame's TID, its user priority.
    pub tid: Option<u8>,
    /// A QoS data frame's body is an A-MSDU.
    pub amsdu: bool,
}

/// An 802.1Q tag inside an MSDU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VlanTag {
    pub pcp: u8,
    pub vid: u16,
}

/// One MSDU of a data frame: an Ethernet frame as it crossed the air.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msdu {
    pub destination: MacAddress,
    pub source: MacAddress,
    /// The ethertype after any 802.1Q tag.
    pub ethertype: u16,
    pub vlan: Option<VlanTag>,
    pub payload: Vec<u8>,
}

/// One frame of a capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirFrame {
    /// Its number in the file, counted from 1, as Wireshark numbers it.
    pub number: usize,
    /// When it was captured, in nanoseconds since 1970.
    pub time: Nanos,
    pub radiotap: Radiotap,
    pub header: MacHeader,
    /// What follows the MAC header, without the FCS.
    pub body: Vec<u8>,
}

/// An element: its ID and its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Element<'a> {
    pub id: u8,
    pub body: &'a [u8],
}

/// The elements in `octets`, as far as they are whole.
pub fn elements(mut octets: &[u8]) -> Vec<Element<'_>> {
    let mut found = Vec::new();
    while octets.len() >= 2 {
        let length = usize::from(octets[1]);
        let Some(body) = octets.get(2..2 + length) else {
            break;
        };
        found.push(Element {
            id: octets[0],
            body,
        });
        octets = &octets[2 + length..];
    }
    found
}

/// A Beacon's or Probe Response's fixed fields and elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beacon<'a> {
    /// The TSF as the frame left, in microseconds.
    pub timestamp: u64,
    /// In time units of 1024 µs.
    pub interval: u16,
    pub capabilities: u16,
    pub elements: Vec<Element<'a>>,
}

/// The fixed fields before a Beacon's elements.
const BEACON_FIXED: usize = 12;

impl AirFrame {
    /// Whether it is a management frame of `subtype`.
    pub fn is_management(&self, subtype: u8) -> bool {
        self.header.frame_type == FrameType::Management && self.header.subtype == subtype
    }

    /// Whether it is a Beacon or a Probe Response.
    pub fn is_beacon_or_probe_response(&self) -> bool {
        self.is_management(subtype::BEACON) || self.is_management(subtype::PROBE_RESPONSE)
    }

    /// Whether it is an Action frame, acknowledged or not.
    pub fn is_action(&self) -> bool {
        self.is_management(subtype::ACTION) || self.is_management(subtype::ACTION_NO_ACK)
    }

    /// Whether it is a data frame, with data or without.
    pub fn is_data(&self) -> bool {
        self.header.frame_type == FrameType::Data
    }

    /// The receiver: address 1.
    pub fn receiver(&self) -> MacAddress {
        self.header.address1
    }

    /// The transmitter: address 2, which control frames such as an ACK
    /// lack.
    pub fn transmitter(&self) -> Option<MacAddress> {
        self.header.address2
    }

    /// The BSSID, where the header names one.
    pub fn bssid(&self) -> Option<MacAddress> {
        let header = &self.header;
        match header.frame_type {
            FrameType::Management => header.address3,
            FrameType::Data => match (header.to_ds, header.from_ds) {
                (false, false) => header.address3,
                (false, true) => header.address2,
                (true, false) => Some(header.address1),
                (true, true) => None,
            },
            _ => None,
        }
    }

    /// A Beacon's or Probe Response's body.
    pub fn beacon(&self) -> Option<Beacon<'_>> {
        if !self.is_beacon_or_probe_response() || self.body.len() < BEACON_FIXED {
            return None;
        }
        let mut timestamp = [0; 8];
        timestamp.copy_from_slice(&self.body[..8]);
        Some(Beacon {
            timestamp: u64::from_le_bytes(timestamp),
            interval: u16::from_le_bytes([self.body[8], self.body[9]]),
            capabilities: u16::from_le_bytes([self.body[10], self.body[11]]),
            elements: elements(&self.body[BEACON_FIXED..]),
        })
    }

    /// An Action frame's Action field, from its Category on.
    pub fn action(&self) -> Option<&[u8]> {
        (self.is_action() && !self.header.protected && !self.body.is_empty())
            .then_some(self.body.as_slice())
    }

    /// The MSDU's destination and source addresses, from the DS bits.
    fn msdu_addresses(&self) -> Option<(MacAddress, MacAddress)> {
        let header = &self.header;
        match (header.to_ds, header.from_ds) {
            (false, false) => Some((header.address1, header.address2?)),
            (false, true) => Some((header.address1, header.address3?)),
            (true, false) => Some((header.address3?, header.address2?)),
            (true, true) => Some((header.address3?, header.address4?)),
        }
    }

    /// The MSDUs a data frame carries: none for a protected frame, a frame
    /// with no data, or a body that does not decode.
    pub fn msdus(&self) -> Vec<Msdu> {
        let header = &self.header;
        // Subtypes with bit 2 set carry no data (Null, QoS Null).
        if header.frame_type != FrameType::Data || header.protected || header.subtype & 0x04 != 0 {
            return Vec::new();
        }
        let Some((destination, source)) = self.msdu_addresses() else {
            return Vec::new();
        };
        if header.amsdu {
            return amsdu_subframes(&self.body);
        }
        llc_msdu(destination, source, &self.body)
            .into_iter()
            .collect()
    }
}

/// The MSDU in an LLC/SNAP body.
fn llc_msdu(destination: MacAddress, source: MacAddress, body: &[u8]) -> Option<Msdu> {
    // AA AA 03, an OUI, then the ethertype.
    if body.len() < 8 || body[..3] != [0xaa, 0xaa, 0x03] {
        return None;
    }
    let ethertype = u16::from_be_bytes([body[6], body[7]]);
    let mut payload = &body[8..];
    let (ethertype, vlan) = if ethertype == 0x8100 && payload.len() >= 4 {
        let tag = u16::from_be_bytes([payload[0], payload[1]]);
        let inner = u16::from_be_bytes([payload[2], payload[3]]);
        payload = &payload[4..];
        (
            inner,
            Some(VlanTag {
                pcp: (tag >> 13) as u8,
                vid: tag & 0x0fff,
            }),
        )
    } else {
        (ethertype, None)
    };
    Some(Msdu {
        destination,
        source,
        ethertype,
        vlan,
        payload: payload.to_vec(),
    })
}

/// The MSDUs of an A-MSDU, each subframe padded to four octets.
fn amsdu_subframes(mut body: &[u8]) -> Vec<Msdu> {
    let mut found = Vec::new();
    while body.len() >= 14 {
        let destination = mac_at(body, 0);
        let source = mac_at(body, 6);
        let length = usize::from(u16::from_be_bytes([body[12], body[13]]));
        let Some(subframe) = body.get(14..14 + length) else {
            break;
        };
        if let Some(msdu) = llc_msdu(destination, source, subframe) {
            found.push(msdu);
        }
        let padded = (14 + length).div_ceil(4) * 4;
        body = body.get(padded..).unwrap_or_default();
    }
    found
}

fn mac_at(octets: &[u8], at: usize) -> MacAddress {
    let mut mac = [0; 6];
    mac.copy_from_slice(&octets[at..at + 6]);
    MacAddress(mac)
}

/// The frames of a capture, and how many could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capture {
    pub frames: Vec<AirFrame>,
    /// Frames whose FCS failed.
    pub bad_fcs: usize,
    /// Frames that did not decode as 802.11.
    pub undecodable: usize,
}

impl Capture {
    /// The time from the first frame to the last.
    pub fn span(&self) -> Nanos {
        match (self.frames.first(), self.frames.last()) {
            (Some(first), Some(last)) => last.time - first.time,
            _ => 0,
        }
    }
}

/// One frame of a wired capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WiredFrame {
    /// Its number in the file, counted from 1, as Wireshark numbers it.
    pub number: usize,
    /// Its capture time.
    pub time: Nanos,
    /// Its addresses, ethertype, 802.1Q tag and payload, padding and all.
    pub ethernet: Msdu,
}

/// The frames of a capture of the access point's wired port.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WiredCapture {
    pub frames: Vec<WiredFrame>,
    /// Frames too short to hold an Ethernet header.
    pub undecodable: usize,
}

/// Reads a pcap or pcapng file of Ethernet frames, such as dumpcap makes on
/// a port, a tap or a mirror port.
pub fn read_wired_capture(file: &[u8]) -> Result<WiredCapture, CaptureError> {
    let magic = read_u32(file, 0, false).ok_or(CaptureError::Truncated(0))?;
    let raw = if magic == PCAPNG_SECTION {
        read_pcapng(file)?
    } else {
        read_pcap(file)?
    };
    let mut capture = WiredCapture::default();
    for (index, frame) in raw.iter().enumerate() {
        if frame.link_type != LINKTYPE_ETHERNET {
            return Err(CaptureError::NotEthernet(frame.link_type));
        }
        let octets = frame.octets;
        let Some(ethertype) = read_u16(octets, 12, true) else {
            capture.undecodable += 1;
            continue;
        };
        let (ethertype, vlan, payload_start) = match (ethertype, read_u16(octets, 14, true)) {
            (0x8100 | 0x88a8, Some(tag)) => match read_u16(octets, 16, true) {
                Some(inner) => (
                    inner,
                    Some(VlanTag {
                        pcp: (tag >> 13) as u8,
                        vid: tag & 0x0fff,
                    }),
                    18,
                ),
                None => {
                    capture.undecodable += 1;
                    continue;
                }
            },
            _ => (ethertype, None, 14),
        };
        capture.frames.push(WiredFrame {
            number: index + 1,
            time: frame.time,
            ethernet: Msdu {
                destination: mac_at(octets, 0),
                source: mac_at(octets, 6),
                ethertype,
                vlan,
                payload: octets[payload_start..].to_vec(),
            },
        });
    }
    Ok(capture)
}

/// A frame as the file holds it: its time, its link type and its octets.
struct RawFrame<'a> {
    time: Nanos,
    link_type: u32,
    octets: &'a [u8],
}

/// Reads a pcap or pcapng file of 802.11 frames.
pub fn read_capture(file: &[u8]) -> Result<Capture, CaptureError> {
    let magic = read_u32(file, 0, false).ok_or(CaptureError::Truncated(0))?;
    let raw = if magic == PCAPNG_SECTION {
        read_pcapng(file)?
    } else {
        read_pcap(file)?
    };
    let mut capture = Capture::default();
    for (index, frame) in raw.iter().enumerate() {
        let radiotap = match frame.link_type {
            LINKTYPE_RADIOTAP => radiotap(frame.octets),
            LINKTYPE_IEEE802_11 => Some((Radiotap::default(), 0)),
            other => return Err(CaptureError::UnsupportedLinkType(other)),
        };
        let Some((radiotap, header_length)) = radiotap else {
            capture.undecodable += 1;
            continue;
        };
        if radiotap.flags & FLAG_BAD_FCS != 0 {
            capture.bad_fcs += 1;
            continue;
        }
        let mut mpdu = frame.octets.get(header_length..).unwrap_or_default();
        if radiotap.flags & FLAG_FCS_AT_END != 0 {
            mpdu = mpdu.get(..mpdu.len().saturating_sub(4)).unwrap_or_default();
        }
        let Some((header, body_start)) = mac_header(mpdu) else {
            capture.undecodable += 1;
            continue;
        };
        capture.frames.push(AirFrame {
            number: index + 1,
            time: frame.time,
            radiotap,
            header,
            body: mpdu[body_start..].to_vec(),
        });
    }
    Ok(capture)
}

fn read_u16(octets: &[u8], at: usize, big_endian: bool) -> Option<u16> {
    let bytes: [u8; 2] = octets.get(at..at + 2)?.try_into().ok()?;
    Some(if big_endian {
        u16::from_be_bytes(bytes)
    } else {
        u16::from_le_bytes(bytes)
    })
}

fn read_u32(octets: &[u8], at: usize, big_endian: bool) -> Option<u32> {
    let bytes: [u8; 4] = octets.get(at..at + 4)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

/// The frames of a pcap file.
fn read_pcap(file: &[u8]) -> Result<Vec<RawFrame<'_>>, CaptureError> {
    let little = read_u32(file, 0, false).ok_or(CaptureError::Truncated(0))?;
    let big = read_u32(file, 0, true).ok_or(CaptureError::Truncated(0))?;
    let (big_endian, nanoseconds) = match (little, big) {
        (PCAP_MICROSECONDS, _) => (false, false),
        (PCAP_NANOSECONDS, _) => (false, true),
        (_, PCAP_MICROSECONDS) => (true, false),
        (_, PCAP_NANOSECONDS) => (true, true),
        _ => return Err(CaptureError::UnknownFormat),
    };
    let link_type = read_u32(file, 20, big_endian).ok_or(CaptureError::Truncated(20))?;
    let mut frames = Vec::new();
    let mut at = 24;
    while at < file.len() {
        let field = |offset: usize| {
            read_u32(file, at + offset, big_endian).ok_or(CaptureError::Truncated(at))
        };
        let seconds = Nanos::from(field(0)?);
        let fraction = Nanos::from(field(4)?);
        let length = field(8)? as usize;
        let octets = file
            .get(at + 16..at + 16 + length)
            .ok_or(CaptureError::Truncated(at))?;
        let fraction = if nanoseconds {
            fraction
        } else {
            fraction * 1_000
        };
        frames.push(RawFrame {
            time: seconds * 1_000_000_000 + fraction,
            link_type,
            octets,
        });
        at += 16 + length;
    }
    Ok(frames)
}

/// An interface of a pcapng section: its link type and its time unit.
#[derive(Debug, Clone, Copy)]
struct Interface {
    link_type: u32,
    /// Units of its time stamps in a second.
    units_per_second: u64,
}

/// The time resolution an if_tsresol option gives: units a second.
fn resolution(value: u8) -> u64 {
    let exponent = u32::from(value & 0x7f);
    if value & 0x80 != 0 {
        2u64.checked_pow(exponent).unwrap_or(u64::MAX)
    } else {
        10u64.checked_pow(exponent).unwrap_or(u64::MAX)
    }
}

/// An Interface Description Block's body.
fn interface(body: &[u8], big_endian: bool) -> Interface {
    let link_type = u32::from(read_u16(body, 0, big_endian).unwrap_or(0));
    let mut units_per_second = 1_000_000;
    let mut at = 8;
    while let (Some(code), Some(length)) = (
        read_u16(body, at, big_endian),
        read_u16(body, at + 2, big_endian),
    ) {
        if code == 0 {
            break;
        }
        if code == OPTION_TIME_RESOLUTION
            && let Some(value) = body.get(at + 4)
        {
            units_per_second = resolution(*value);
        }
        at += 4 + usize::from(length).div_ceil(4) * 4;
    }
    Interface {
        link_type,
        units_per_second,
    }
}

/// The frames of a pcapng file, of every section.
fn read_pcapng(file: &[u8]) -> Result<Vec<RawFrame<'_>>, CaptureError> {
    let mut frames = Vec::new();
    let mut interfaces: Vec<Interface> = Vec::new();
    let mut big_endian = false;
    let mut at = 0;
    while at + 12 <= file.len() {
        let first = read_u32(file, at, false).ok_or(CaptureError::Truncated(at))?;
        if first == PCAPNG_SECTION {
            let order = read_u32(file, at + 8, false).ok_or(CaptureError::Truncated(at))?;
            big_endian = order != PCAPNG_BYTE_ORDER;
            interfaces.clear();
        }
        let block_type = read_u32(file, at, big_endian).ok_or(CaptureError::Truncated(at))?;
        let length =
            read_u32(file, at + 4, big_endian).ok_or(CaptureError::Truncated(at))? as usize;
        if length < 12 {
            return Err(CaptureError::Truncated(at));
        }
        let body = file
            .get(at + 8..at + length - 4)
            .ok_or(CaptureError::Truncated(at))?;
        match block_type {
            PCAPNG_INTERFACE => interfaces.push(interface(body, big_endian)),
            PCAPNG_ENHANCED_PACKET => {
                if let Some(frame) = enhanced_packet(body, big_endian, &interfaces) {
                    frames.push(frame);
                }
            }
            PCAPNG_SIMPLE_PACKET => {
                if let Some(frame) = simple_packet(body, big_endian, &interfaces) {
                    frames.push(frame);
                }
            }
            _ => {}
        }
        at += length;
    }
    Ok(frames)
}

fn enhanced_packet<'a>(
    body: &'a [u8],
    big_endian: bool,
    interfaces: &[Interface],
) -> Option<RawFrame<'a>> {
    let interface = interfaces.get(read_u32(body, 0, big_endian)? as usize)?;
    let high = u64::from(read_u32(body, 4, big_endian)?);
    let low = u64::from(read_u32(body, 8, big_endian)?);
    let length = read_u32(body, 12, big_endian)? as usize;
    let octets = body.get(20..20 + length)?;
    let units = i128::from(high << 32 | low);
    let per_second = i128::from(interface.units_per_second.max(1));
    let time = units / per_second * 1_000_000_000 + units % per_second * 1_000_000_000 / per_second;
    Some(RawFrame {
        time,
        link_type: interface.link_type,
        octets,
    })
}

fn simple_packet<'a>(
    body: &'a [u8],
    big_endian: bool,
    interfaces: &[Interface],
) -> Option<RawFrame<'a>> {
    let interface = interfaces.first()?;
    let length = read_u32(body, 0, big_endian)? as usize;
    let octets = body.get(4..4 + length.min(body.len().saturating_sub(4)))?;
    Some(RawFrame {
        time: 0,
        link_type: interface.link_type,
        octets,
    })
}

/// Alignment and size of radiotap fields 0 to 22, by bit; the fields
/// after them are not needed and are not walked past.
const RADIOTAP_FIELDS: [(usize, usize); 23] = [
    (8, 8),  // TSFT
    (1, 1),  // flags
    (1, 1),  // rate
    (2, 4),  // channel
    (1, 2),  // FHSS
    (1, 1),  // antenna signal
    (1, 1),  // antenna noise
    (2, 2),  // lock quality
    (2, 2),  // TX attenuation
    (2, 2),  // dB TX attenuation
    (1, 1),  // dBm TX power
    (1, 1),  // antenna
    (1, 1),  // dB antenna signal
    (1, 1),  // dB antenna noise
    (2, 2),  // RX flags
    (2, 2),  // TX flags
    (1, 1),  // RTS retries
    (1, 1),  // data retries
    (4, 8),  // XChannel
    (1, 3),  // MCS
    (4, 8),  // A-MPDU status
    (2, 12), // VHT
    (8, 12), // timestamp
];

const RADIOTAP_TSFT: usize = 0;
const RADIOTAP_FLAGS: usize = 1;
const RADIOTAP_CHANNEL: usize = 3;
const RADIOTAP_SIGNAL: usize = 5;

/// The radiotap fields of a frame, and the radiotap header's length.
fn radiotap(frame: &[u8]) -> Option<(Radiotap, usize)> {
    let header_length = usize::from(read_u16(frame, 2, false)?);
    let header = frame.get(..header_length)?;
    let present = read_u32(header, 4, false)?;
    let mut offset = 8;
    let mut word = present;
    while word & 1 << 31 != 0 {
        word = read_u32(header, offset, false)?;
        offset += 4;
    }
    let mut fields = Radiotap::default();
    for (bit, (align, size)) in RADIOTAP_FIELDS.iter().enumerate() {
        if present & 1 << bit == 0 {
            continue;
        }
        offset = offset.div_ceil(*align) * align;
        let Some(field) = header.get(offset..offset + size) else {
            break;
        };
        match bit {
            RADIOTAP_TSFT => fields.tsft = field.try_into().ok().map(u64::from_le_bytes),
            RADIOTAP_FLAGS => fields.flags = field[0],
            RADIOTAP_CHANNEL => fields.frequency = read_u16(field, 0, false),
            RADIOTAP_SIGNAL => fields.signal = Some(field[0] as i8),
            _ => {}
        }
        offset += size;
    }
    Some((fields, header_length))
}

/// The MAC header at the start of an MPDU, and where its body starts.
fn mac_header(mpdu: &[u8]) -> Option<(MacHeader, usize)> {
    let control = read_u16(mpdu, 0, false)?;
    let frame_type = match (control >> 2) & 0x3 {
        0 => FrameType::Management,
        1 => FrameType::Control,
        2 => FrameType::Data,
        _ => FrameType::Extension,
    };
    let subtype = ((control >> 4) & 0xf) as u8;
    let flags = (control >> 8) as u8;
    let to_ds = flags & 0x01 != 0;
    let from_ds = flags & 0x02 != 0;
    let order = flags & 0x80 != 0;
    let address = |at: usize| mpdu.get(at..at + 6).map(|_| mac_at(mpdu, at));
    let mut header = MacHeader {
        frame_type,
        subtype,
        to_ds,
        from_ds,
        retry: flags & 0x08 != 0,
        power_management: flags & 0x10 != 0,
        protected: flags & 0x40 != 0,
        address1: address(4)?,
        address2: None,
        address3: None,
        address4: None,
        sequence: 0,
        tid: None,
        amsdu: false,
    };
    match frame_type {
        FrameType::Control | FrameType::Extension => {
            // An ACK or CTS has one address; RTS, Block Ack and the rest
            // two. Their bodies are not used.
            header.address2 = address(10);
            Some((header, mpdu.len().min(16)))
        }
        FrameType::Management | FrameType::Data => {
            header.address2 = Some(address(10)?);
            header.address3 = Some(address(16)?);
            header.sequence = read_u16(mpdu, 22, false)? >> 4;
            let mut at = 24;
            if frame_type == FrameType::Data && to_ds && from_ds {
                header.address4 = Some(address(24)?);
                at += 6;
            }
            let qos = frame_type == FrameType::Data && subtype & 0x08 != 0;
            if qos {
                let qos_control = read_u16(mpdu, at, false)?;
                header.tid = Some((qos_control & 0x07) as u8);
                header.amsdu = qos_control & 0x80 != 0;
                at += 2;
            }
            // HT Control, in QoS data and in management frames with Order.
            if order && (qos || frame_type == FrameType::Management) {
                at += 4;
            }
            (at <= mpdu.len()).then_some((header, at))
        }
    }
}

/// Writes frames, each with its radiotap header, as a pcap file with
/// nanosecond time stamps.
pub fn write_pcap(frames: &[(Nanos, Vec<u8>)]) -> Vec<u8> {
    write_pcap_of(LINKTYPE_RADIOTAP, frames)
}

/// Writes frames of `link_type` as a pcap file with nanosecond time
/// stamps.
pub fn write_pcap_of(link_type: u32, frames: &[(Nanos, Vec<u8>)]) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend_from_slice(&PCAP_NANOSECONDS.to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&4u16.to_le_bytes());
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&65_535u32.to_le_bytes());
    file.extend_from_slice(&link_type.to_le_bytes());
    for (time, octets) in frames {
        let seconds = time.div_euclid(1_000_000_000) as u32;
        let nanoseconds = time.rem_euclid(1_000_000_000) as u32;
        let length = octets.len() as u32;
        file.extend_from_slice(&seconds.to_le_bytes());
        file.extend_from_slice(&nanoseconds.to_le_bytes());
        file.extend_from_slice(&length.to_le_bytes());
        file.extend_from_slice(&length.to_le_bytes());
        file.extend_from_slice(octets);
    }
    file
}

/// Builds 802.11 frames with radiotap headers, for synthetic captures.
pub mod build {
    use crate::MacAddress;

    /// The radiotap header: TSFT when given, then flags, then the channel
    /// at `frequency` MHz.
    pub fn radiotap(tsft: Option<u64>, frequency: u16) -> Vec<u8> {
        let mut present: u32 = 1 << 1 | 1 << 3;
        if tsft.is_some() {
            present |= 1;
        }
        let mut header = vec![0, 0, 0, 0];
        header.extend_from_slice(&present.to_le_bytes());
        if let Some(tsft) = tsft {
            header.extend_from_slice(&tsft.to_le_bytes());
        }
        header.push(0); // flags
        header.push(0); // pads the channel to two octets
        header.extend_from_slice(&frequency.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes());
        let length = header.len() as u16;
        header[2..4].copy_from_slice(&length.to_le_bytes());
        header
    }

    /// A frame with a radiotap header carrying no TSFT, on 5180 MHz.
    pub fn on_air(frame: &[u8]) -> Vec<u8> {
        let mut octets = radiotap(None, 5180);
        octets.extend_from_slice(frame);
        octets
    }

    /// A management frame's header, from `source` to `destination` in
    /// `bssid`.
    fn management_header(
        subtype: u8,
        destination: MacAddress,
        source: MacAddress,
        bssid: MacAddress,
        sequence: u16,
    ) -> Vec<u8> {
        let mut header = vec![subtype << 4, 0, 0, 0];
        header.extend_from_slice(&destination.0);
        header.extend_from_slice(&source.0);
        header.extend_from_slice(&bssid.0);
        header.extend_from_slice(&(sequence << 4).to_le_bytes());
        header
    }

    /// A Beacon from `bssid` with the TSF `timestamp` and `elements`, each
    /// given whole, ID and length included.
    pub fn beacon(bssid: MacAddress, timestamp: u64, sequence: u16, elements: &[u8]) -> Vec<u8> {
        let mut frame = management_header(
            super::subtype::BEACON,
            MacAddress([0xff; 6]),
            bssid,
            bssid,
            sequence,
        );
        frame.extend_from_slice(&timestamp.to_le_bytes());
        frame.extend_from_slice(&100u16.to_le_bytes());
        frame.extend_from_slice(&0x0401u16.to_le_bytes());
        frame.extend_from_slice(elements);
        frame
    }

    /// An Association Response, or with `again` a Reassociation Response,
    /// from the access point `bssid` to `station`: success, AID 1.
    pub fn association_response(
        station: MacAddress,
        bssid: MacAddress,
        again: bool,
        sequence: u16,
    ) -> Vec<u8> {
        let kind = if again {
            super::subtype::REASSOCIATION_RESPONSE
        } else {
            super::subtype::ASSOCIATION_RESPONSE
        };
        let mut frame = management_header(kind, station, bssid, bssid, sequence);
        frame.extend_from_slice(&0x0401u16.to_le_bytes());
        frame.extend_from_slice(&0u16.to_le_bytes());
        frame.extend_from_slice(&0xc001u16.to_le_bytes());
        frame
    }

    /// An Action frame whose Action field, from the Category on, is
    /// `action`.
    pub fn action(
        destination: MacAddress,
        source: MacAddress,
        bssid: MacAddress,
        sequence: u16,
        action: &[u8],
    ) -> Vec<u8> {
        let mut frame =
            management_header(super::subtype::ACTION, destination, source, bssid, sequence);
        frame.extend_from_slice(action);
        frame
    }

    /// How a data frame crosses the BSS.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        /// From the access point to a station, or to a group.
        Downlink,
        /// From a station to the access point.
        Uplink,
    }

    /// The fields of a QoS data frame.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Data {
        pub direction: Direction,
        pub bssid: MacAddress,
        /// The station: the receiver downlink, the transmitter uplink; a
        /// group address downlink.
        pub station: MacAddress,
        /// The MSDU's other address: its source downlink, its destination
        /// uplink.
        pub other: MacAddress,
        pub tid: u8,
        pub power_management: bool,
        pub protected: bool,
        pub sequence: u16,
    }

    /// An Ethernet frame, with an 802.1Q tag when `vlan` gives its PCP and
    /// VID, padded to the 60-octet minimum.
    pub fn ethernet(
        destination: MacAddress,
        source: MacAddress,
        vlan: Option<(u8, u16)>,
        ethertype: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut frame = destination.0.to_vec();
        frame.extend_from_slice(&source.0);
        if let Some((pcp, vid)) = vlan {
            frame.extend_from_slice(&0x8100u16.to_be_bytes());
            frame.extend_from_slice(&((u16::from(pcp) << 13) | (vid & 0x0fff)).to_be_bytes());
        }
        frame.extend_from_slice(&ethertype.to_be_bytes());
        frame.extend_from_slice(payload);
        if frame.len() < 60 {
            frame.resize(60, 0);
        }
        frame
    }

    /// A QoS data frame carrying one MSDU of `ethertype`, with an 802.1Q
    /// tag when `vlan` gives its PCP and VID.
    pub fn data(fields: &Data, ethertype: u16, vlan: Option<(u8, u16)>, payload: &[u8]) -> Vec<u8> {
        let (mut flags, address1, address2, address3) = match fields.direction {
            Direction::Downlink => (0x02u8, fields.station, fields.bssid, fields.other),
            Direction::Uplink => (0x01u8, fields.bssid, fields.station, fields.other),
        };
        if fields.power_management {
            flags |= 0x10;
        }
        if fields.protected {
            flags |= 0x40;
        }
        let mut frame = vec![0x88, flags, 0, 0];
        frame.extend_from_slice(&address1.0);
        frame.extend_from_slice(&address2.0);
        frame.extend_from_slice(&address3.0);
        frame.extend_from_slice(&(fields.sequence << 4).to_le_bytes());
        frame.extend_from_slice(&u16::from(fields.tid & 0x07).to_le_bytes());
        frame.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0]);
        match vlan {
            Some((pcp, vid)) => {
                frame.extend_from_slice(&0x8100u16.to_be_bytes());
                frame.extend_from_slice(&(u16::from(pcp) << 13 | vid & 0x0fff).to_be_bytes());
                frame.extend_from_slice(&ethertype.to_be_bytes());
            }
            None => frame.extend_from_slice(&ethertype.to_be_bytes()),
        }
        frame.extend_from_slice(payload);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::build::{Data, Direction};
    use super::*;

    const BSSID: MacAddress = MacAddress([0x30, 0xed, 0xa0, 0x11, 0x22, 0x33]);
    const STATION: MacAddress = MacAddress([0xfc, 0x01, 0x2c, 0xfd, 0x80, 0x00]);
    const TALKER: MacAddress = MacAddress([0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);

    fn with_radiotap(tsft: Option<u64>, frame: Vec<u8>) -> Vec<u8> {
        let mut octets = build::radiotap(tsft, 5180);
        octets.extend_from_slice(&frame);
        octets
    }

    fn data(direction: Direction, protected: bool) -> Data {
        Data {
            direction,
            bssid: BSSID,
            station: STATION,
            other: TALKER,
            tid: 5,
            power_management: false,
            protected,
            sequence: 7,
        }
    }

    #[test]
    fn reads_what_it_writes() {
        let beacon = build::beacon(BSSID, 123_456, 3, &[0, 4, b't', b'e', b's', b't']);
        let downlink = build::data(
            &data(Direction::Downlink, false),
            0x22f0,
            Some((3, 2)),
            &[2, 0x80],
        );
        let file = write_pcap(&[
            (1_000_000_000_123, with_radiotap(Some(99), beacon)),
            (1_000_000_100_000, with_radiotap(None, downlink)),
        ]);
        let capture = read_capture(&file).unwrap();
        assert_eq!(capture.frames.len(), 2);
        let first = &capture.frames[0];
        assert_eq!((first.number, first.time), (1, 1_000_000_000_123));
        assert_eq!(first.radiotap.tsft, Some(99));
        assert_eq!(first.radiotap.frequency, Some(5180));
        assert_eq!(first.bssid(), Some(BSSID));
        let beacon = first.beacon().unwrap();
        assert_eq!(beacon.timestamp, 123_456);
        assert_eq!(
            beacon.elements,
            [Element {
                id: 0,
                body: b"test"
            }]
        );
        let second = &capture.frames[1];
        assert_eq!(second.header.tid, Some(5));
        assert_eq!(second.bssid(), Some(BSSID));
        let msdus = second.msdus();
        assert_eq!(msdus.len(), 1);
        assert_eq!((msdus[0].destination, msdus[0].source), (STATION, TALKER));
        assert_eq!(msdus[0].ethertype, 0x22f0);
        assert_eq!(msdus[0].vlan, Some(VlanTag { pcp: 3, vid: 2 }));
        assert_eq!(msdus[0].payload, [2, 0x80]);
        assert_eq!(capture.span(), 99_877);
    }

    #[test]
    fn uplink_addresses_and_protected_frames() {
        let uplink = build::data(&data(Direction::Uplink, false), 0x88f7, None, &[0x1b]);
        let protected = build::data(&data(Direction::Uplink, true), 0x88f7, None, &[0x1b]);
        let file = write_pcap(&[
            (0, with_radiotap(None, uplink)),
            (1, with_radiotap(None, protected)),
        ]);
        let capture = read_capture(&file).unwrap();
        let msdus = capture.frames[0].msdus();
        assert_eq!((msdus[0].destination, msdus[0].source), (TALKER, STATION));
        assert_eq!(capture.frames[0].receiver(), BSSID);
        assert!(capture.frames[1].header.protected);
        assert!(capture.frames[1].msdus().is_empty());
    }

    #[test]
    fn drops_frames_whose_fcs_failed() {
        let mut bad = build::radiotap(None, 2437);
        // The flags field follows the presence word: FCS at the end, bad.
        bad[8] = FLAG_FCS_AT_END | FLAG_BAD_FCS;
        bad.extend_from_slice(&build::beacon(BSSID, 1, 1, &[]));
        bad.extend_from_slice(&[0; 4]);
        let mut good = build::radiotap(None, 2437);
        good[8] = FLAG_FCS_AT_END;
        good.extend_from_slice(&build::beacon(BSSID, 2, 2, &[]));
        good.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        let capture = read_capture(&write_pcap(&[(0, bad), (1, good)])).unwrap();
        assert_eq!(capture.bad_fcs, 1);
        assert_eq!(capture.frames.len(), 1);
        assert_eq!(capture.frames[0].number, 2);
        assert!(capture.frames[0].beacon().unwrap().elements.is_empty());
    }

    #[test]
    fn splits_an_amsdu() {
        let mut frame = build::data(&data(Direction::Downlink, false), 0, None, &[]);
        // Keeps the header and QoS Control, marks an A-MSDU, and puts two
        // subframes after it.
        frame.truncate(26);
        frame[24] |= 0x80;
        for payload in [[1u8, 2, 3], [4, 5, 6]] {
            let mut subframe = Vec::new();
            subframe.extend_from_slice(&STATION.0);
            subframe.extend_from_slice(&TALKER.0);
            subframe.extend_from_slice(&11u16.to_be_bytes());
            subframe.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x22, 0xf0]);
            subframe.extend_from_slice(&payload);
            while subframe.len() % 4 != 0 {
                subframe.push(0);
            }
            frame.extend_from_slice(&subframe);
        }
        let capture = read_capture(&write_pcap(&[(0, with_radiotap(None, frame))])).unwrap();
        let msdus = capture.frames[0].msdus();
        assert_eq!(msdus.len(), 2);
        assert_eq!(msdus[1].payload, [4, 5, 6]);
    }

    /// A pcapng file, big-endian, with nanosecond resolution.
    #[test]
    fn reads_pcapng() {
        let frame = with_radiotap(Some(5), build::beacon(BSSID, 9, 1, &[]));
        let block = |block_type: u32, body: &[u8]| {
            let mut padded = body.to_vec();
            while !padded.len().is_multiple_of(4) {
                padded.push(0);
            }
            let length = (padded.len() + 12) as u32;
            let mut out = block_type.to_be_bytes().to_vec();
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(&padded);
            out.extend_from_slice(&length.to_be_bytes());
            out
        };
        let mut section = PCAPNG_BYTE_ORDER.to_be_bytes().to_vec();
        section.extend_from_slice(&[0, 1, 0, 0]);
        section.extend_from_slice(&[0xff; 8]);
        let mut description = (LINKTYPE_RADIOTAP as u16).to_be_bytes().to_vec();
        description.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff]);
        description.extend_from_slice(&OPTION_TIME_RESOLUTION.to_be_bytes());
        description.extend_from_slice(&1u16.to_be_bytes());
        description.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 0]);
        let time: u64 = 1_700_000_000_123_456_789;
        let mut packet = 0u32.to_be_bytes().to_vec();
        packet.extend_from_slice(&((time >> 32) as u32).to_be_bytes());
        packet.extend_from_slice(&(time as u32).to_be_bytes());
        packet.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        packet.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        packet.extend_from_slice(&frame);
        let mut file = block(PCAPNG_SECTION, &section);
        file.extend_from_slice(&block(PCAPNG_INTERFACE, &description));
        file.extend_from_slice(&block(PCAPNG_ENHANCED_PACKET, &packet));
        let capture = read_capture(&file).unwrap();
        assert_eq!(capture.frames.len(), 1);
        assert_eq!(capture.frames[0].time, 1_700_000_000_123_456_789);
        assert_eq!(capture.frames[0].radiotap.tsft, Some(5));
        assert_eq!(capture.frames[0].beacon().unwrap().timestamp, 9);
    }

    #[test]
    fn reads_a_wired_capture() {
        let source = MacAddress([0x00, 0x1b, 0x21, 0, 0, 7]);
        let tagged = build::ethernet(
            MacAddress([0x91, 0xe0, 0xf0, 0, 0x12, 0x34]),
            source,
            Some((3, 2)),
            0x22f0,
            &[0x02; 50],
        );
        let short = build::ethernet(
            MacAddress([0x91, 0xe0, 0xf0, 1, 0, 0]),
            source,
            None,
            0x22f0,
            &[0xfa; 8],
        );
        let file = write_pcap_of(
            LINKTYPE_ETHERNET,
            &[(5, tagged), (6, short), (7, vec![0; 10])],
        );
        let capture = read_wired_capture(&file).unwrap();
        assert_eq!(capture.frames.len(), 2);
        assert_eq!(capture.undecodable, 1);
        let first = &capture.frames[0].ethernet;
        assert_eq!(first.ethertype, 0x22f0);
        assert_eq!(first.vlan, Some(VlanTag { pcp: 3, vid: 2 }));
        assert_eq!(first.payload.len(), 50);
        assert_eq!(capture.frames[1].number, 2);
        assert_eq!(capture.frames[1].ethernet.payload.len(), 46);
        assert_eq!(
            read_wired_capture(&write_pcap(&[(0, vec![0; 20])])),
            Err(CaptureError::NotEthernet(LINKTYPE_RADIOTAP))
        );
    }

    #[test]
    fn refuses_other_files() {
        assert_eq!(
            read_capture(&[1, 2, 3, 4, 5]),
            Err(CaptureError::UnknownFormat)
        );
        let mut ethernet = write_pcap(&[(0, vec![0; 20])]);
        ethernet[20] = 1;
        assert_eq!(
            read_capture(&ethernet),
            Err(CaptureError::UnsupportedLinkType(1))
        );
    }
}
