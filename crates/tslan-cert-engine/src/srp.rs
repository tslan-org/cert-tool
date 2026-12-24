//! Stream reservation on a tester port: an MRP participant for MSRP and
//! MVRP that declares and withdraws what a test asks, keeps its
//! declarations alive, records and decodes the DUT's MRPDUs with their
//! times, answers the DUT's probes as a talker, and sends streams.
//!
//! [`SrpPeer`] is a well-behaved neighbor: a bridge port's MSRP and MVRP,
//! with the gPTP neighbor of [`peer`](crate::peer) on the same port so
//! that the DUT stays asCapable. A test calls [`SrpPeer::run_until`] to
//! let time pass, and sees each MRPDU, registration change, stream frame
//! and ACMP message as it happens.
//!
//! - A DUT talker streams to the tester once the tester declares Listener
//!   Ready for the stream the DUT advertises: [`SrpPeer::wait_for_talker`],
//!   [`SrpPeer::declare_listener`], then [`SrpPeer::collect_stream`].
//! - A DUT listener takes a stream from the tester: bind its input to the
//!   tester's stream ([`SrpPeer::bind_dut_listener`]), add a
//!   [`TesterStream`] with [`SrpPeer::add_stream`], wait for the DUT's
//!   Listener Ready ([`SrpPeer::wait_for_listener`]), then
//!   [`SrpPeer::set_sending`].
//!
//! Frames with a VLAN tag have the ethertype [`ETHERTYPE_VLAN`], and
//! their payload starts with the tag control information (TCI), then the
//! inner ethertype ([`tagged`], [`inner`]).

use core::time::Duration;
use std::collections::BTreeMap;

use atdecc::acmp::{AcmpMessageType, AcmpStatus, Acmpdu};
use atdecc::stream_format::{FormatKind, StreamFormat, nsr_hertz};
use atdecc::{EntityId, MacAddress as AtdeccMac, StreamId};
use avb_mrp::mrpdu::{self, Decoded};
use avb_mrp::msrp;
use avb_mrp::{Participant, Registration};

use crate::gptp_grandmaster::Domain0Grandmaster;
use crate::peer::{Control, GptpPeer, PeerEvent, RunEnd};
use crate::pics::{AudioPics, SrClass, StreamPortPics};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

pub use avb_mrp::mrpdu::Event;
pub use avb_mrp::msrp::{Domain, ListenerState, TalkerDeclaration, attribute};
pub use avb_mrp::{ETHERTYPE_MSRP, ETHERTYPE_MVRP, mvrp};

/// Where MSRP is sent: the nearest bridge group address.
pub const MSRP_DESTINATION: MacAddress = MacAddress(avb_mrp::MSRP_DESTINATION.0);

/// Where MVRP is sent.
pub const MVRP_DESTINATION: MacAddress = MacAddress(avb_mrp::MVRP_DESTINATION.0);

/// The ethertype of an IEEE 802.1Q VLAN tag.
pub const ETHERTYPE_VLAN: u16 = 0x8100;

/// IEEE 1722's ethertype, which ATDECC and the streams share.
pub const ETHERTYPE_AVTP: u16 = atdecc::ETHERTYPE_AVTP;

/// Where ACMP messages go.
pub const ACMP_DESTINATION: MacAddress = MacAddress(atdecc::ADP_ACMP_MULTICAST.0);

/// AVTP subtypes that are not streams: ADP, AECP, ACMP and MAAP.
const CONTROL_SUBTYPES: [u8; 4] = [0xfa, 0xfb, 0xfc, 0xfe];

/// The AVTP subtype of AAF.
pub const SUBTYPE_AAF: u8 = 0x02;

/// The octets of an AAF header.
pub const AAF_HEADER_LEN: usize = 24;

/// The shortest payload of an Ethernet frame: shorter ones are padded.
pub const MINIMUM_PAYLOAD: usize = 46;

// ---------------------------------------------------------------------
// VLAN tags

/// A VLAN tag's priority and VLAN ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    /// The priority code point, 0 to 7.
    pub priority: u8,
    /// The VLAN ID, 0 to 4095.
    pub vlan: u16,
}

impl Tag {
    /// The tag control information: priority, a DEI of 0, and the VLAN.
    pub fn tci(self) -> u16 {
        (u16::from(self.priority & 0x7) << 13) | (self.vlan & 0x0fff)
    }

    /// The priority and VLAN of tag control information `tci`.
    pub fn from_tci(tci: u16) -> Self {
        Self {
            priority: (tci >> 13) as u8,
            vlan: tci & 0x0fff,
        }
    }
}

/// `frame` in a VLAN tag: its ethertype becomes [`ETHERTYPE_VLAN`], and its
/// payload the TCI, its own ethertype and its own payload.
pub fn tagged(frame: Frame, tag: Tag) -> Frame {
    let mut payload = Vec::with_capacity(frame.payload.len() + 4);
    payload.extend_from_slice(&tag.tci().to_be_bytes());
    payload.extend_from_slice(&frame.ethertype.to_be_bytes());
    payload.extend_from_slice(&frame.payload);
    Frame {
        ethertype: ETHERTYPE_VLAN,
        payload,
        ..frame
    }
}

/// What a frame carries, inside its VLAN tag if it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inner<'a> {
    /// The frame's VLAN tag, if it has one.
    pub tag: Option<Tag>,
    /// The ethertype inside the tag, or the frame's own.
    pub ethertype: u16,
    /// What follows that ethertype.
    pub payload: &'a [u8],
}

/// What `frame` carries, inside its VLAN tag if it has one; `None` for a
/// tagged frame too short to hold its tag.
pub fn inner(frame: &Frame) -> Option<Inner<'_>> {
    if frame.ethertype != ETHERTYPE_VLAN {
        return Some(Inner {
            tag: None,
            ethertype: frame.ethertype,
            payload: &frame.payload,
        });
    }
    let [high, low, type_high, type_low, rest @ ..] = frame.payload.as_slice() else {
        return None;
    };
    Some(Inner {
        tag: Some(Tag::from_tci(u16::from_be_bytes([*high, *low]))),
        ethertype: u16::from_be_bytes([*type_high, *type_low]),
        payload: rest,
    })
}

/// The stream ID of an AVTP stream PDU, when its sv bit says it has one.
pub fn avtp_stream_id(avtpdu: &[u8]) -> Option<u64> {
    let valid = avtpdu.get(1).is_some_and(|octet| octet & 0x80 != 0);
    let id = avtpdu.get(4..12)?;
    let mut octets = [0; 8];
    octets.copy_from_slice(id);
    valid.then(|| u64::from_be_bytes(octets))
}

/// Whether an AVTPDU belongs to a stream: not ADP, AECP, ACMP or MAAP.
pub fn is_stream_pdu(avtpdu: &[u8]) -> bool {
    avtpdu
        .first()
        .is_some_and(|subtype| !CONTROL_SUBTYPES.contains(subtype))
}

// ---------------------------------------------------------------------
// SR classes and stream formats

/// A class's Domain with its default values (AVB Core, §3.2).
pub fn class_domain(class: SrClass) -> Domain {
    match class {
        SrClass::A => Domain::CLASS_A,
        SrClass::B => Domain::CLASS_B,
        SrClass::C => Domain::CLASS_C,
    }
}

/// A class's SRclassID.
pub fn class_id(class: SrClass) -> u8 {
    class_domain(class).class_id
}

/// The class with this SRclassID, of A, B and C.
pub fn class_of_id(class_id: u8) -> Option<SrClass> {
    [SrClass::A, SrClass::B, SrClass::C]
        .into_iter()
        .find(|class| class_domain(*class).class_id == class_id)
}

/// A class's measurement intervals in a second: 8000 for Class A, 4000
/// for Class B, 2000 for Class C at its default interval.
pub fn class_intervals(class: SrClass) -> u32 {
    match class {
        SrClass::A => msrp::intervals::CLASS_A,
        SrClass::B => msrp::intervals::CLASS_B,
        SrClass::C => msrp::intervals::CLASS_C,
    }
}

/// The AAF nominal sample rate code of a rate (IEEE 1722-2016, Table 11).
pub fn nsr_code(rate: u32) -> Option<u8> {
    (0u8..=0x0f).find(|code| nsr_hertz(*code) == Some(rate))
}

/// AAF in 32-bit integers, all bits used, at `rate` with `channels`, sent
/// `frames_per_second` times a second.
pub fn aaf_format(rate: u32, channels: u16, frames_per_second: u32) -> StreamFormat {
    let nsr = u64::from(nsr_code(rate).unwrap_or(0x05));
    let samples = u64::from(rate / frames_per_second.max(1));
    StreamFormat(
        (u64::from(SUBTYPE_AAF) << 56)
            | (nsr << 48)
            | (0x02 << 40)
            | (32 << 32)
            | (u64::from(channels & 0x3ff) << 22)
            | ((samples & 0x3ff) << 12),
    )
}

/// What an AAF stream format carries, for building and checking frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AafLayout {
    /// The nominal sample rate code.
    pub nsr: u8,
    /// The sample rate, in Hz.
    pub sample_rate: u32,
    /// The AAF sample format code, such as 0x02 for 32-bit integers.
    pub sample_format: u8,
    /// The bits of each sample that carry audio.
    pub bit_depth: u8,
    /// The channels in each frame.
    pub channels: u16,
    /// The samples of each channel in one AVTPDU.
    pub samples_per_frame: u16,
}

impl AafLayout {
    /// The layout of an AAF format, if `format` is one with a known rate,
    /// channels and samples.
    pub fn of(format: StreamFormat) -> Option<Self> {
        let FormatKind::Aaf(aaf) = format.kind() else {
            return None;
        };
        let sample_rate = nsr_hertz(aaf.nsr)?;
        (aaf.channels > 0 && aaf.samples_per_frame > 0).then_some(Self {
            nsr: aaf.nsr,
            sample_rate,
            sample_format: aaf.sample_format,
            bit_depth: aaf.bit_depth,
            channels: aaf.channels,
            samples_per_frame: aaf.samples_per_frame,
        })
    }

    /// Octets of one sample: 2, 3 or 4.
    pub fn sample_octets(&self) -> usize {
        match self.sample_format {
            3 => 3,
            4 => 2,
            _ => 4,
        }
    }

    /// The AVTPDU's octets, header included, as MSRP's MaxFrameSize counts.
    pub fn pdu_length(&self) -> usize {
        AAF_HEADER_LEN
            + usize::from(self.channels)
                * usize::from(self.samples_per_frame)
                * self.sample_octets()
    }

    /// The time between frames.
    pub fn interval(&self) -> Nanos {
        SECOND * Nanos::from(self.samples_per_frame) / Nanos::from(self.sample_rate.max(1))
    }

    /// Frames a second.
    pub fn frames_per_second(&self) -> u32 {
        self.sample_rate / u32::from(self.samples_per_frame.max(1))
    }
}

/// The fields of an AAF header (IEEE 1722-2016, 7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AafHeader {
    /// The AVTP sequence number.
    pub sequence: u8,
    /// The stream ID.
    pub stream_id: u64,
    /// The presentation time, when valid (tv).
    pub timestamp: Option<u32>,
    /// The media clock restarted (mr).
    pub media_reset: bool,
    /// The timestamp uncertain bit.
    pub uncertain: bool,
    /// The sample format code.
    pub sample_format: u8,
    /// The nominal sample rate code.
    pub nsr: u8,
    /// The channels in each frame.
    pub channels: u16,
    /// The bits of each sample that carry audio.
    pub bit_depth: u8,
    /// The octets of stream data after the header.
    pub data_length: u16,
}

impl AafHeader {
    /// The header of an AAF AVTPDU, if `avtpdu` is one.
    pub fn decode(avtpdu: &[u8]) -> Option<Self> {
        let header = avtpdu.get(..AAF_HEADER_LEN)?;
        if header[0] != SUBTYPE_AAF || header[1] & 0x80 == 0 {
            return None;
        }
        let mut stream_id = [0; 8];
        stream_id.copy_from_slice(&header[4..12]);
        Some(Self {
            sequence: header[2],
            stream_id: u64::from_be_bytes(stream_id),
            timestamp: (header[1] & 0x01 != 0)
                .then(|| u32::from_be_bytes([header[12], header[13], header[14], header[15]])),
            media_reset: header[1] & 0x08 != 0,
            uncertain: header[3] & 0x01 != 0,
            sample_format: header[16],
            nsr: header[17] >> 4,
            channels: (u16::from(header[17] & 0x03) << 8) | u16::from(header[18]),
            bit_depth: header[19],
            data_length: u16::from_be_bytes([header[20], header[21]]),
        })
    }

    /// Writes the header to the start of `out`, which holds at least
    /// [`AAF_HEADER_LEN`] octets.
    pub fn encode(&self, out: &mut [u8]) {
        if out.len() < AAF_HEADER_LEN {
            return;
        }
        out[0] = SUBTYPE_AAF;
        out[1] =
            0x80 | if self.media_reset { 0x08 } else { 0 } | u8::from(self.timestamp.is_some());
        out[2] = self.sequence;
        out[3] = u8::from(self.uncertain);
        out[4..12].copy_from_slice(&self.stream_id.to_be_bytes());
        out[12..16].copy_from_slice(&self.timestamp.unwrap_or(0).to_be_bytes());
        out[16] = self.sample_format;
        out[17] = (self.nsr << 4) | ((self.channels >> 8) as u8 & 0x03);
        out[18] = self.channels as u8;
        out[19] = self.bit_depth;
        out[20..22].copy_from_slice(&self.data_length.to_be_bytes());
        out[22] = 0;
        out[23] = 0;
    }

    /// Whether the frame carries what `layout` describes: its rate, sample
    /// format, depth and channels.
    pub fn matches(&self, layout: &AafLayout) -> bool {
        self.nsr == layout.nsr
            && self.sample_format == layout.sample_format
            && self.bit_depth == layout.bit_depth
            && self.channels == layout.channels
            && usize::from(self.data_length) == layout.pdu_length().saturating_sub(AAF_HEADER_LEN)
    }
}

/// An AAF AVTPDU of `layout`, its samples silent.
pub fn aaf_pdu(
    layout: &AafLayout,
    stream_id: u64,
    sequence: u8,
    timestamp: u32,
    uncertain: bool,
) -> Vec<u8> {
    let mut pdu = vec![0; layout.pdu_length()];
    AafHeader {
        sequence,
        stream_id,
        timestamp: Some(timestamp),
        media_reset: false,
        uncertain,
        sample_format: layout.sample_format,
        nsr: layout.nsr,
        channels: layout.channels,
        bit_depth: layout.bit_depth,
        data_length: u16::try_from(layout.pdu_length() - AAF_HEADER_LEN).unwrap_or(u16::MAX),
    }
    .encode(&mut pdu);
    pdu
}

/// Reads a stream format written in hex, as the PICS gives it.
pub fn parse_format(text: &str) -> Option<StreamFormat> {
    let digits: String = text
        .trim()
        .trim_start_matches("0x")
        .chars()
        .filter(|character| !matches!(character, '_' | ' ' | ':' | '-'))
        .collect();
    if digits.is_empty() {
        return None;
    }
    u64::from_str_radix(&digits, 16).ok().map(StreamFormat)
}

impl StreamPortPics {
    /// Its SR class: the one given, or Class A.
    pub fn sr_class(&self) -> SrClass {
        self.class.unwrap_or(SrClass::A)
    }

    /// Its stream format: the one given, or AAF from `audio` (see
    /// [`StreamPortPics::format`]).
    pub fn stream_format(&self, audio: &AudioPics) -> Option<StreamFormat> {
        if !self.format.trim().is_empty() {
            return parse_format(&self.format);
        }
        let rate = audio.sample_rates.first().copied().unwrap_or(48_000);
        let channels = audio.channel_counts.first().copied().unwrap_or(2);
        Some(aaf_format(rate, channels, class_intervals(self.sr_class())))
    }
}

// ---------------------------------------------------------------------
// MRPDUs as the DUT sends them

/// An MRP application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Application {
    Msrp,
    Mvrp,
}

impl Application {
    /// Its ethertype.
    pub fn ethertype(self) -> u16 {
        match self {
            Self::Msrp => ETHERTYPE_MSRP,
            Self::Mvrp => ETHERTYPE_MVRP,
        }
    }

    /// The address its MRPDUs are sent to.
    pub fn destination(self) -> MacAddress {
        match self {
            Self::Msrp => MSRP_DESTINATION,
            Self::Mvrp => MVRP_DESTINATION,
        }
    }

    /// The application whose ethertype is `ethertype`.
    pub fn of_ethertype(ethertype: u16) -> Option<Self> {
        match ethertype {
            ETHERTYPE_MSRP => Some(Self::Msrp),
            ETHERTYPE_MVRP => Some(Self::Mvrp),
            _ => None,
        }
    }

    /// Its attribute types and their value lengths.
    pub fn format(self) -> &'static mrpdu::Format {
        match self {
            Self::Msrp => &msrp::FORMAT,
            Self::Mvrp => &mvrp::FORMAT,
        }
    }

    /// Its name, as a report gives it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Msrp => "MSRP",
            Self::Mvrp => "MVRP",
        }
    }
}

/// The octets of an attribute type's first value, as MSRP and MVRP define
/// them, or `None` for a type they do not.
pub fn first_value_length(application: Application, attribute_type: u8) -> Option<usize> {
    match application {
        Application::Msrp => match attribute_type {
            attribute::TALKER_ADVERTISE => Some(25),
            attribute::TALKER_FAILED => Some(34),
            attribute::LISTENER => Some(8),
            attribute::DOMAIN => Some(4),
            _ => None,
        },
        Application::Mvrp => (attribute_type == mvrp::VID).then_some(2),
    }
}

/// How an MRPDU's octets fall, read strictly (IEEE 802.1Q-2022, 10.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Layout {
    /// The messages it holds.
    pub messages: usize,
    /// Where the messages end: the offset of the EndMark, or of what
    /// follows the last message when there is none.
    pub messages_end: usize,
    /// The messages end with an EndMark of `0x0000`.
    pub end_mark: bool,
    /// Octets after the EndMark, or after the last message when there is
    /// none: padding, or something else.
    pub trailing: usize,
    /// The first field that is not valid, by its offset and what is wrong.
    pub invalid: Option<(usize, &'static str)>,
}

/// Reads an MRPDU's payload, from its ProtocolVersion on, strictly.
pub fn layout(pdu: &[u8], application: Application) -> Layout {
    let mut layout = Layout::default();
    let mut position = 1;
    let list_length = application == Application::Msrp;
    let four_packed = |attribute_type: u8| {
        application == Application::Msrp && attribute_type == attribute::LISTENER
    };
    loop {
        if position + 2 > pdu.len() {
            layout.messages_end = position.min(pdu.len());
            layout.trailing = pdu.len() - layout.messages_end;
            return layout;
        }
        if pdu[position] == 0 && pdu[position + 1] == 0 {
            layout.end_mark = true;
            layout.messages_end = position;
            layout.trailing = pdu.len() - position - 2;
            return layout;
        }
        let attribute_type = pdu[position];
        let length = usize::from(pdu[position + 1]);
        let invalid = |layout: &mut Layout, at: usize, what: &'static str| {
            layout.invalid = Some((at, what));
            layout.messages_end = position;
            layout.trailing = pdu.len() - position;
        };
        if attribute_type == 0 {
            invalid(&mut layout, position, "an AttributeType of 0");
            return layout;
        }
        match first_value_length(application, attribute_type) {
            None => {
                invalid(
                    &mut layout,
                    position,
                    "an AttributeType the application does not define",
                );
                return layout;
            }
            Some(expected) if expected != length => {
                invalid(
                    &mut layout,
                    position + 1,
                    "an AttributeLength other than its type's",
                );
                return layout;
            }
            Some(_) => {}
        }
        let (list_start, list_end) = if list_length {
            if position + 4 > pdu.len() {
                invalid(&mut layout, position, "a message cut short");
                return layout;
            }
            let declared = usize::from(u16::from_be_bytes([pdu[position + 2], pdu[position + 3]]));
            if position + 4 + declared > pdu.len() {
                invalid(
                    &mut layout,
                    position + 2,
                    "an AttributeListLength past the end of the MRPDU",
                );
                return layout;
            }
            (position + 4, position + 4 + declared)
        } else {
            (position + 2, pdu.len())
        };
        let mut vector = list_start;
        let mut ended = false;
        while vector + 2 <= list_end {
            let header = u16::from_be_bytes([pdu[vector], pdu[vector + 1]]);
            if header == 0 {
                vector += 2;
                ended = true;
                break;
            }
            let count = usize::from(header & 0x1fff);
            let threes = count.div_ceil(3);
            let fours = if four_packed(attribute_type) {
                count.div_ceil(4)
            } else {
                0
            };
            let end = vector + 2 + length + threes + fours;
            if end > list_end {
                invalid(&mut layout, vector, "a vector longer than its list");
                return layout;
            }
            let events = vector + 2 + length;
            if let Some(offset) = (events..events + threes).find(|at| pdu[*at] > 215) {
                invalid(&mut layout, offset, "a ThreePackedEvent over 215");
                return layout;
            }
            vector = end;
        }
        if list_length {
            if !ended && vector != list_end {
                invalid(
                    &mut layout,
                    vector,
                    "a vector list that does not fill its AttributeListLength",
                );
                return layout;
            }
            position = list_end;
        } else {
            if !ended {
                invalid(&mut layout, vector, "a vector list without its EndMark");
                return layout;
            }
            position = vector;
        }
        layout.messages += 1;
    }
}

/// An MRPDU's payload with one message: `values` of `attribute_type`,
/// each with its event and, for a Listener, its four-packed event.
pub fn mrpdu_of(
    application: Application,
    attribute_type: u8,
    values: Vec<(Vec<u8>, Event, Option<u8>)>,
) -> Vec<u8> {
    mrpdu::encode(
        &[mrpdu::Message {
            attribute_type,
            leave_all: false,
            values,
        }],
        application.format(),
    )
}

/// An MRPDU's payload with a LeaveAll for every attribute type of the
/// application, as a participant's LeaveAll timer sends it.
pub fn leave_all_pdu(application: Application) -> Vec<u8> {
    let types: &[u8] = match application {
        Application::Msrp => &[
            attribute::TALKER_ADVERTISE,
            attribute::TALKER_FAILED,
            attribute::LISTENER,
            attribute::DOMAIN,
        ],
        Application::Mvrp => &[mvrp::VID],
    };
    let messages: Vec<mrpdu::Message> = types
        .iter()
        .map(|attribute_type| mrpdu::Message {
            attribute_type: *attribute_type,
            leave_all: true,
            values: Vec::new(),
        })
        .collect();
    mrpdu::encode(&messages, application.format())
}

/// An MRPDU the DUT sent, as the tester received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mrpdu {
    /// When it arrived, or for the tester's own, when it left.
    pub time: Nanos,
    /// MSRP or MVRP.
    pub application: Application,
    /// The frame's payload, from the ProtocolVersion on, padding included.
    pub payload: Vec<u8>,
    /// What the protocol crate reads in it.
    pub decoded: Decoded,
    /// How its octets fall, read strictly.
    pub layout: Layout,
}

impl Mrpdu {
    /// Reads the MRPDU `payload` of `application` that arrived at `time`.
    pub fn read(time: Nanos, application: Application, payload: &[u8]) -> Self {
        Self {
            time,
            application,
            payload: payload.to_vec(),
            decoded: mrpdu::decode(payload, application.format()),
            layout: layout(payload, application),
        }
    }

    /// Whether it declares the attribute of `attribute_type` whose value
    /// starts with `key`.
    pub fn declares(&self, attribute_type: u8, key: &[u8]) -> bool {
        self.decoded.values.iter().any(|value| {
            value.attribute_type == attribute_type
                && value.event.declares()
                && value.value.starts_with(key)
        })
    }

    /// Whether it withdraws (Lv) the attribute of `attribute_type` whose
    /// value starts with `key`.
    pub fn leaves(&self, attribute_type: u8, key: &[u8]) -> bool {
        self.decoded.values.iter().any(|value| {
            value.attribute_type == attribute_type
                && value.event == mrpdu::Event::Lv
                && value.value.starts_with(key)
        })
    }

    /// Whether it carries a LeaveAll.
    pub fn leave_all(&self) -> bool {
        !self.decoded.leave_all.is_empty()
    }
}

// ---------------------------------------------------------------------
// The tester's streams

/// What a tester stream's payload builder is given for each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameContext {
    /// The stream's ID.
    pub stream_id: u64,
    /// The AVTP sequence number.
    pub sequence: u8,
    /// The frame's presentation time, the low 32 bits of the domain 0
    /// time it was due at plus the stream's
    /// [`transit`](TesterStream::transit).
    pub timestamp: u32,
    /// Frames sent before this one.
    pub index: u64,
}

/// Builds each AVTPDU of a tester stream.
pub type PayloadBuilder = Box<dyn FnMut(&FrameContext) -> Vec<u8>>;

/// A stream the tester advertises and sends, as a talker.
pub struct TesterStream {
    /// Its STREAM_OUTPUT index, as the tester answers CONNECT_TX for it.
    pub unique_id: u16,
    /// Its Talker Advertise.
    pub declaration: TalkerDeclaration,
    /// The format it is in, as the tester answers for it.
    pub format: StreamFormat,
    /// The time between frames.
    pub interval: Nanos,
    /// The times between frames, over and over, for a stream whose frames
    /// are not evenly spaced; empty when `interval` holds throughout.
    pub gaps: Vec<Nanos>,
    /// How far ahead of its frames their presentation times are.
    pub transit: Nanos,
    /// Builds each frame's AVTPDU.
    pub builder: PayloadBuilder,
    sending: bool,
    sequence: u8,
    next_due: Nanos,
    /// Frames sent so far.
    pub sent: u64,
}

impl TesterStream {
    /// A stream of `format`, with its builder, in `domain`'s class, from
    /// the tester's port with address `mac`.
    pub fn new(
        mac: MacAddress,
        unique_id: u16,
        domain: Domain,
        format: StreamFormat,
        max_frame_size: u16,
        interval: Nanos,
        builder: PayloadBuilder,
    ) -> Self {
        let class = class_of_id(domain.class_id).unwrap_or(SrClass::A);
        let frames_per_second = u64::try_from(SECOND / interval.max(1)).unwrap_or(1);
        let max_interval_frames = u16::try_from(
            frames_per_second
                .div_ceil(u64::from(class_intervals(class)))
                .max(1),
        )
        .unwrap_or(1);
        let [a, b, c, d, e, f] = mac.0;
        let [high, low] = unique_id.to_be_bytes();
        let declaration = TalkerDeclaration {
            stream_id: u64::from_be_bytes([a, b, c, d, e, f, high, low]),
            destination: avb_mrp::MacAddress([0x91, 0xe0, 0xf0, 0x00, 0xfd, low]),
            vlan_id: domain.vlan_id,
            max_frame_size,
            max_interval_frames,
            priority: domain.priority,
            rank: true,
            accumulated_latency: 0,
            failure: None,
            event: mrpdu::Event::New,
        };
        Self {
            unique_id,
            declaration,
            format,
            interval,
            gaps: Vec::new(),
            transit: 2 * MILLISECOND,
            builder,
            sending: false,
            sequence: 0,
            next_due: 0,
            sent: 0,
        }
    }

    /// An AAF stream of `format`, its samples silent.
    pub fn aaf(mac: MacAddress, unique_id: u16, domain: Domain, format: StreamFormat) -> Self {
        let layout = AafLayout::of(format).unwrap_or(AafLayout {
            nsr: 0x05,
            sample_rate: 48_000,
            sample_format: 2,
            bit_depth: 32,
            channels: 2,
            samples_per_frame: 6,
        });
        let max_frame_size = u16::try_from(layout.pdu_length()).unwrap_or(u16::MAX);
        Self::new(
            mac,
            unique_id,
            domain,
            format,
            max_frame_size,
            layout.interval(),
            aaf_builder(layout),
        )
    }

    /// The time from the next frame to the one after it.
    fn gap(&self) -> Nanos {
        let place = usize::try_from(self.sent).unwrap_or(0) % self.gaps.len().max(1);
        self.gaps.get(place).copied().unwrap_or(self.interval)
    }

    /// The stream's ID: the tester's MAC address and its unique ID.
    pub fn stream_id(&self) -> u64 {
        self.declaration.stream_id
    }

    /// Whether it is sending frames.
    pub fn sending(&self) -> bool {
        self.sending
    }
}

/// Builds silent AAF frames of `layout`.
pub fn aaf_builder(layout: AafLayout) -> PayloadBuilder {
    Box::new(move |context: &FrameContext| {
        aaf_pdu(
            &layout,
            context.stream_id,
            context.sequence,
            context.timestamp,
            false,
        )
    })
}

/// A stream frame from the DUT, as the tester received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamFrame {
    /// When it arrived.
    pub time: Nanos,
    /// The stream's destination address.
    pub destination: MacAddress,
    /// Its VLAN tag, if it had one.
    pub tag: Option<Tag>,
    /// The AVTPDU, from its subtype on.
    pub avtpdu: Vec<u8>,
}

// ---------------------------------------------------------------------
// The peer

/// Something the peer saw, given to the test as it happens.
#[derive(Debug)]
pub enum SrpEvent<'a> {
    /// An MRPDU from the DUT.
    Mrpdu(&'a Mrpdu),
    /// What the DUT declares changed, as the tester registers it.
    Registered {
        application: Application,
        registration: &'a Registration,
        time: Nanos,
    },
    /// A stream frame from the DUT.
    Stream {
        received: &'a Received,
        inner: Inner<'a>,
    },
    /// An ACMP message from the DUT.
    Acmp { pdu: &'a Acmpdu, time: Nanos },
    /// A gPTP message, or any other frame.
    Other { received: &'a Received },
}

/// A declaration the tester makes, kept to make it again after a link
/// cycle.
type Declared = BTreeMap<(Application, u8, Vec<u8>), (Vec<u8>, Option<u8>)>;

/// The tester's MSRP and MVRP on one port, with its gPTP neighbor.
pub struct SrpPeer {
    port: PortIndex,
    mac: MacAddress,
    /// The time the participants count from.
    start: Nanos,
    msrp: Participant,
    mvrp: Participant,
    leave_all: bool,
    declared: Declared,
    gptp: Option<GptpPeer>,
    /// The DUT's MRPDUs, in the order they came.
    pub records: Vec<Mrpdu>,
    /// The tester's own MRPDUs, with the times they left.
    pub sent: Vec<Mrpdu>,
    streams: Vec<TesterStream>,
    /// The entity ID the tester answers CONNECT_TX as, as a talker.
    entity: EntityId,
    acmp_sequence: u16,
    /// ACMP responses waiting to go.
    acmp_out: Vec<Acmpdu>,
    /// The tester as domain 0's grandmaster, for tests that change it.
    domain0: Option<Domain0Grandmaster>,
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(duration: Duration) -> Nanos {
    Nanos::try_from(duration.as_nanos()).unwrap_or(Nanos::MAX)
}

/// The key MSRP names an attribute by: a domain's class ID, a talker's or
/// listener's stream ID.
fn msrp_key(attribute_type: u8, value: &[u8]) -> Vec<u8> {
    let length = if attribute_type == attribute::DOMAIN {
        1
    } else {
        8
    };
    value[..length.min(value.len())].to_vec()
}

impl SrpPeer {
    /// A well-behaved neighbor on `port` that declares nothing yet, with a
    /// gPTP neighbor that answers the DUT's Pdelay_Req.
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        let start = harness.now();
        let mac = harness.mac(port);
        Self {
            port,
            mac,
            start,
            msrp: Self::participant(&msrp::FORMAT, true, 0x5eed),
            mvrp: Self::participant(&mvrp::FORMAT, true, 0x5eee),
            leave_all: true,
            declared: Declared::new(),
            gptp: Some(GptpPeer::new(harness, port)),
            records: Vec::new(),
            sent: Vec::new(),
            streams: Vec::new(),
            entity: EntityId::from_mac(AtdeccMac(mac.0)),
            acmp_sequence: 0,
            acmp_out: Vec::new(),
            domain0: None,
        }
    }

    /// The same peer, with the tester as domain 0's grandmaster on the
    /// port from now, so a test can change the grandmaster or lose it
    /// while streams run.
    pub fn with_domain0_grandmaster(mut self, harness: &dyn Harness) -> Self {
        self.domain0 = Some(Domain0Grandmaster::new(harness, self.port));
        self
    }

    /// The tester's domain 0 grandmaster, if the peer has one.
    pub fn domain0(&mut self) -> Option<&mut Domain0Grandmaster> {
        self.domain0.as_mut()
    }

    fn participant(format: &mrpdu::Format, leave_all: bool, seed: u64) -> Participant {
        let participant = Participant::new(*format, Duration::ZERO, seed);
        let participant = if format.list_length {
            participant.with_twins(msrp::twin)
        } else {
            participant
        };
        if leave_all {
            participant
        } else {
            participant.sharing_port()
        }
    }

    /// The same peer, sending no LeaveAll of its own, so that the DUT's
    /// LeaveAll timer runs undisturbed (a peer's LeaveAll restarts it).
    /// Call it before declaring anything.
    pub fn without_leave_all(mut self) -> Self {
        self.leave_all = false;
        self.reset_participants(0);
        self
    }

    /// The same peer without its gPTP neighbor: nothing answers the DUT's
    /// Pdelay_Req.
    pub fn without_gptp(mut self) -> Self {
        self.gptp = None;
        self
    }

    /// The gPTP neighbor on the port, to set its faults.
    pub fn gptp(&mut self) -> Option<&mut GptpPeer> {
        self.gptp.as_mut()
    }

    /// The tester port it runs on.
    pub fn port(&self) -> PortIndex {
        self.port
    }

    /// The tester port's MAC address.
    pub fn mac(&self) -> MacAddress {
        self.mac
    }

    /// The entity ID the tester uses as a talker and as a controller.
    pub fn entity(&self) -> EntityId {
        self.entity
    }

    fn clock(&self, now: Nanos) -> Duration {
        duration(now - self.start)
    }

    fn participant_mut(&mut self, application: Application) -> &mut Participant {
        match application {
            Application::Msrp => &mut self.msrp,
            Application::Mvrp => &mut self.mvrp,
        }
    }

    /// Starts both participants afresh from `now`, as after a link cycle,
    /// and declares again what the tester declares.
    fn reset_participants(&mut self, now: Nanos) {
        self.start = now;
        self.msrp = Self::participant(&msrp::FORMAT, self.leave_all, 0x5eed);
        self.mvrp = Self::participant(&mvrp::FORMAT, self.leave_all, 0x5eee);
        let declared = std::mem::take(&mut self.declared);
        for ((application, attribute_type, _), (value, four_packed)) in &declared {
            self.participant_mut(*application).declare(
                Duration::ZERO,
                *attribute_type,
                value.clone(),
                *four_packed,
            );
        }
        self.declared = declared;
    }

    fn declare(
        &mut self,
        now: Nanos,
        application: Application,
        attribute_type: u8,
        value: Vec<u8>,
        four_packed: Option<u8>,
    ) {
        let clock = self.clock(now);
        let key = match application {
            Application::Msrp => msrp_key(attribute_type, &value),
            Application::Mvrp => value.clone(),
        };
        self.declared.insert(
            (application, attribute_type, key),
            (value.clone(), four_packed),
        );
        self.participant_mut(application)
            .declare(clock, attribute_type, value, four_packed);
    }

    fn withdraw(&mut self, now: Nanos, application: Application, attribute_type: u8, key: &[u8]) {
        let clock = self.clock(now);
        self.declared
            .remove(&(application, attribute_type, key.to_vec()));
        self.participant_mut(application)
            .withdraw(clock, attribute_type, key);
    }

    /// Declares an MSRP Domain.
    pub fn declare_domain(&mut self, now: Nanos, domain: Domain) {
        self.declare(
            now,
            Application::Msrp,
            attribute::DOMAIN,
            domain.value(),
            None,
        );
    }

    /// Withdraws the Domain of the class with `class_id`.
    pub fn withdraw_domain(&mut self, now: Nanos, class_id: u8) {
        self.withdraw(now, Application::Msrp, attribute::DOMAIN, &[class_id]);
    }

    /// Declares a Talker Advertise, or a Talker Failed when its `failure`
    /// says why.
    pub fn advertise(&mut self, now: Nanos, declaration: &TalkerDeclaration) {
        let (attribute_type, other) = if declaration.failure.is_some() {
            (attribute::TALKER_FAILED, attribute::TALKER_ADVERTISE)
        } else {
            (attribute::TALKER_ADVERTISE, attribute::TALKER_FAILED)
        };
        let key = declaration.stream_id.to_be_bytes();
        self.declared
            .remove(&(Application::Msrp, other, key.to_vec()));
        self.declare(
            now,
            Application::Msrp,
            attribute_type,
            msrp::talker_value(declaration),
            None,
        );
    }

    /// Withdraws the Talker attribute of `stream_id`.
    pub fn withdraw_talker(&mut self, now: Nanos, stream_id: u64) {
        let key = stream_id.to_be_bytes();
        for attribute_type in [attribute::TALKER_ADVERTISE, attribute::TALKER_FAILED] {
            if self
                .declared
                .contains_key(&(Application::Msrp, attribute_type, key.to_vec()))
            {
                self.withdraw(now, Application::Msrp, attribute_type, &key);
            }
        }
    }

    /// Declares a Listener attribute for `stream_id`.
    pub fn declare_listener(&mut self, now: Nanos, stream_id: u64, state: ListenerState) {
        self.declare(
            now,
            Application::Msrp,
            attribute::LISTENER,
            stream_id.to_be_bytes().to_vec(),
            Some(state.number()),
        );
    }

    /// Withdraws the Listener attribute of `stream_id`.
    pub fn withdraw_listener(&mut self, now: Nanos, stream_id: u64) {
        self.withdraw(
            now,
            Application::Msrp,
            attribute::LISTENER,
            &stream_id.to_be_bytes(),
        );
    }

    /// Declares membership of a VLAN through MVRP.
    pub fn declare_vlan(&mut self, now: Nanos, vlan: u16) {
        self.declare(now, Application::Mvrp, mvrp::VID, mvrp::value(vlan), None);
    }

    /// Withdraws membership of a VLAN.
    pub fn withdraw_vlan(&mut self, now: Nanos, vlan: u16) {
        self.withdraw(now, Application::Mvrp, mvrp::VID, &mvrp::value(vlan));
    }

    /// Sends LeaveAll for MSRP and MVRP at the next chance, as the
    /// LeaveAll timer would: the DUT declares everything again.
    pub fn leave_all_now(&mut self, now: Nanos) {
        let clock = self.clock(now);
        self.msrp.leave_all_at(clock);
        self.mvrp.leave_all_at(clock);
    }

    /// Sends a LeaveAll of `application` now, whether or not the peer has
    /// a LeaveAll timer, and declares again within JoinTime what it still
    /// declares, once the peer runs on. What the DUT declares stays
    /// registered here.
    pub fn send_leave_all(
        &mut self,
        harness: &mut dyn Harness,
        application: Application,
    ) -> Result<Nanos, HarnessError> {
        let pdu = leave_all_pdu(application);
        let time = self.send_raw(harness, application, pdu.clone())?;
        self.sent.push(Mrpdu::read(time, application, &pdu));
        let clock = self.clock(time);
        self.participant_mut(application)
            .handle_host_pdu(clock, &pdu);
        Ok(time)
    }

    /// Stops declaring an attribute and sends no Leave for it, so that the
    /// DUT learns of it only from the next LeaveAll.
    fn drop_quietly(
        &mut self,
        now: Nanos,
        application: Application,
        attribute_type: u8,
        key: Vec<u8>,
    ) {
        let clock = self.clock(now);
        let Some((value, four_packed)) =
            self.declared
                .remove(&(application, attribute_type, key.clone()))
        else {
            return;
        };
        // A participant withdraws with no Leave what its host declares too.
        let hosted = |event| {
            mrpdu_of(
                application,
                attribute_type,
                vec![(value.clone(), event, four_packed)],
            )
        };
        let participant = self.participant_mut(application);
        participant.handle_host_pdu(clock, &hosted(Event::JoinIn));
        participant.withdraw(clock, attribute_type, &key);
        participant.handle_host_pdu(clock, &hosted(Event::Lv));
    }

    /// Stops declaring the Talker attribute of `stream_id`, with no Leave.
    pub fn drop_talker(&mut self, now: Nanos, stream_id: u64) {
        for attribute_type in [attribute::TALKER_ADVERTISE, attribute::TALKER_FAILED] {
            let key = stream_id.to_be_bytes().to_vec();
            self.drop_quietly(now, Application::Msrp, attribute_type, key);
        }
    }

    /// Stops declaring the Listener attribute of `stream_id`, with no
    /// Leave.
    pub fn drop_listener(&mut self, now: Nanos, stream_id: u64) {
        let key = stream_id.to_be_bytes().to_vec();
        self.drop_quietly(now, Application::Msrp, attribute::LISTENER, key);
    }

    /// Sends an MRPDU payload of `application` as it is, such as a
    /// malformed one.
    pub fn send_raw(
        &mut self,
        harness: &mut dyn Harness,
        application: Application,
        payload: Vec<u8>,
    ) -> Result<Nanos, HarnessError> {
        harness.send(
            self.port,
            &Frame {
                destination: application.destination(),
                source: self.mac,
                ethertype: application.ethertype(),
                payload,
            },
        )
    }

    /// Takes the link down for `down_for`, then up, as pulling the cable
    /// would. Both ends start MRP afresh, and the tester declares again
    /// what it declared.
    pub fn cycle_link(
        &mut self,
        harness: &mut dyn Harness,
        down_for: Nanos,
    ) -> Result<(), HarnessError> {
        match self.gptp.as_mut() {
            Some(gptp) => gptp.cycle_link(harness, down_for)?,
            None => {
                harness.set_link(self.port, false)?;
                harness.wait_until(harness.now() + down_for)?;
                harness.set_link(self.port, true)?;
            }
        }
        let now = harness.now();
        self.reset_participants(now);
        if let Some(domain0) = self.domain0.as_mut() {
            domain0.restart(now);
        }
        Ok(())
    }

    /// The streams the DUT declares, as Talker Advertise or Talker Failed.
    pub fn registered_talkers(&self) -> Vec<TalkerDeclaration> {
        self.msrp
            .registered()
            .filter_map(|(attribute_type, value, _)| {
                msrp::decode_talker(attribute_type, value, mrpdu::Event::JoinIn)
            })
            .collect()
    }

    /// The stream the DUT declares with `stream_id`.
    pub fn registered_talker(&self, stream_id: u64) -> Option<TalkerDeclaration> {
        self.registered_talkers()
            .into_iter()
            .find(|talker| talker.stream_id == stream_id)
    }

    /// The Listener state the DUT declares for `stream_id`.
    pub fn registered_listener(&self, stream_id: u64) -> Option<ListenerState> {
        let key = stream_id.to_be_bytes();
        self.msrp
            .registered()
            .find(|(attribute_type, value, _)| {
                *attribute_type == attribute::LISTENER && value.get(..8) == Some(&key[..])
            })
            .map(|(_, _, four_packed)| ListenerState::from_number(four_packed.unwrap_or(0)))
    }

    /// The Domains the DUT declares.
    pub fn registered_domains(&self) -> Vec<Domain> {
        self.msrp
            .registered()
            .filter(|(attribute_type, ..)| *attribute_type == attribute::DOMAIN)
            .filter_map(|(_, value, _)| Domain::decode(value))
            .collect()
    }

    /// The VLANs the DUT declares through MVRP.
    pub fn registered_vlans(&self) -> Vec<u16> {
        self.mvrp
            .registered()
            .filter(|(attribute_type, value, _)| *attribute_type == mvrp::VID && value.len() >= 2)
            .map(|(_, value, _)| u16::from_be_bytes([value[0], value[1]]) & 0x0fff)
            .collect()
    }

    /// Adds a stream of the tester's, which it answers CONNECT_TX for from
    /// now, and advertises when `advertise` says so (or later, with
    /// [`Self::advertise_stream`]). It sends nothing until
    /// [`Self::set_sending`].
    pub fn add_stream(&mut self, now: Nanos, stream: TesterStream, advertise: bool) {
        let declaration = stream.declaration;
        self.streams
            .retain(|other| other.stream_id() != stream.stream_id());
        self.streams.push(stream);
        if advertise {
            self.advertise(now, &declaration);
        }
    }

    /// Declares the Talker Advertise of a tester stream added before.
    pub fn advertise_stream(&mut self, now: Nanos, stream_id: u64) {
        let declaration = self
            .streams
            .iter()
            .find(|stream| stream.stream_id() == stream_id)
            .map(|stream| stream.declaration);
        if let Some(declaration) = declaration {
            self.advertise(now, &declaration);
        }
    }

    /// Stops advertising a tester stream, and sending it.
    pub fn remove_stream(&mut self, now: Nanos, stream_id: u64) {
        self.streams
            .retain(|stream| stream.stream_id() != stream_id);
        self.withdraw_talker(now, stream_id);
    }

    /// The tester stream with `stream_id`.
    pub fn stream_mut(&mut self, stream_id: u64) -> Option<&mut TesterStream> {
        self.streams
            .iter_mut()
            .find(|stream| stream.stream_id() == stream_id)
    }

    /// Starts or stops sending a tester stream's frames.
    pub fn set_sending(&mut self, now: Nanos, stream_id: u64, sending: bool) {
        if let Some(stream) = self.stream_mut(stream_id) {
            if sending && !stream.sending {
                stream.next_due = now;
            }
            stream.sending = sending;
        }
    }

    /// Withdraws everything the tester declares and stops its streams, and
    /// lets the Leaves go out: a test's tidy end on a real DUT.
    pub fn finish(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        let now = harness.now();
        for stream in &mut self.streams {
            stream.sending = false;
        }
        let declared: Vec<_> = self.declared.keys().cloned().collect();
        for (application, attribute_type, key) in declared {
            self.withdraw(now, application, attribute_type, &key);
        }
        self.run_until(harness, now + 400 * MILLISECOND, &mut |_| Control::Continue)?;
        Ok(())
    }

    /// When something of the peer's own is next due.
    fn next_due(&self) -> Nanos {
        let mut due = self.start + nanos(self.msrp.poll_timeout());
        due = due.min(self.start + nanos(self.mvrp.poll_timeout()));
        for stream in &self.streams {
            if stream.sending {
                due = due.min(stream.next_due);
            }
        }
        if let Some(domain0) = self.domain0.as_ref().and_then(Domain0Grandmaster::next_due) {
            due = due.min(domain0);
        }
        if !self.acmp_out.is_empty() {
            due = Nanos::MIN;
        }
        due
    }

    /// Runs the peer's timers due now, and sends what is due.
    fn service(
        &mut self,
        harness: &mut dyn Harness,
        observer: &mut dyn FnMut(&SrpEvent) -> Control,
    ) -> Result<Control, HarnessError> {
        let now = harness.now();
        let clock = self.clock(now);
        let mut control = Control::Continue;
        for application in [Application::Msrp, Application::Mvrp] {
            let participant = self.participant_mut(application);
            if participant.poll_timeout() <= clock {
                participant.handle_timeout(clock);
            }
            let mut outgoing = Vec::new();
            while let Some(pdu) = participant.poll_transmit() {
                outgoing.push(pdu);
            }
            let mut events = Vec::new();
            while let Some(event) = participant.poll_event() {
                events.push(event);
            }
            for pdu in outgoing {
                let time = self.send_raw(harness, application, pdu.clone())?;
                self.sent.push(Mrpdu::read(time, application, &pdu));
            }
            for registration in &events {
                if observer(&SrpEvent::Registered {
                    application,
                    registration,
                    time: now,
                }) == Control::Stop
                {
                    control = Control::Stop;
                }
            }
        }
        for pdu in std::mem::take(&mut self.acmp_out) {
            let mut bytes = vec![0; pdu.encoded_len()];
            if let Ok(length) = pdu.encode(&mut bytes) {
                bytes.truncate(length);
                harness.send(
                    self.port,
                    &Frame {
                        destination: ACMP_DESTINATION,
                        source: self.mac,
                        ethertype: ETHERTYPE_AVTP,
                        payload: bytes,
                    },
                )?;
            }
        }
        if let Some(domain0) = self.domain0.as_mut() {
            while domain0.send_due(harness)?.is_some() {}
        }
        self.send_streams(harness)?;
        Ok(control)
    }

    /// The domain 0 time when the tester's clock reads `local`: its own
    /// grandmaster's while it leads the domain, else its clock's.
    pub fn domain0_time(&self, local: Nanos) -> Nanos {
        self.domain0
            .as_ref()
            .map_or(local, |grandmaster| grandmaster.time(local))
    }

    /// Sends the frames of the tester's streams that are due, and no more
    /// than a few late ones, or a millisecond's worth.
    fn send_streams(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        const MOST_LATE: Nanos = 4;
        let mac = self.mac;
        let port = self.port;
        let grandmaster = self.domain0.as_ref();
        for stream in &mut self.streams {
            let most_late = MOST_LATE.max(MILLISECOND / 2 / stream.interval.max(1));
            let mut late = 0;
            while stream.sending && stream.next_due <= harness.now() {
                let now = harness.now();
                if late >= most_late {
                    // Too far behind: start again from now.
                    stream.next_due = now + stream.interval;
                    break;
                }
                let time = grandmaster.map_or(stream.next_due, |grandmaster| {
                    grandmaster.time(stream.next_due)
                });
                let gap = stream.gap();
                let context = FrameContext {
                    stream_id: stream.stream_id(),
                    sequence: stream.sequence,
                    timestamp: (time + stream.transit) as u32,
                    index: stream.sent,
                };
                let avtpdu = (stream.builder)(&context);
                let frame = tagged(
                    Frame {
                        destination: MacAddress(stream.declaration.destination.0),
                        source: mac,
                        ethertype: ETHERTYPE_AVTP,
                        payload: avtpdu,
                    },
                    Tag {
                        priority: stream.declaration.priority,
                        vlan: stream.declaration.vlan_id,
                    },
                );
                harness.send(port, &frame)?;
                stream.sequence = stream.sequence.wrapping_add(1);
                stream.sent += 1;
                stream.next_due += gap;
                late += 1;
            }
        }
        Ok(())
    }

    /// Takes in a frame from the DUT.
    fn handle_received(
        &mut self,
        received: &Received,
        observer: &mut dyn FnMut(&SrpEvent) -> Control,
    ) -> Control {
        let Some(inner) = inner(&received.frame) else {
            return observer(&SrpEvent::Other { received });
        };
        if let Some(application) = Application::of_ethertype(inner.ethertype) {
            let record = Mrpdu::read(received.time, application, inner.payload);
            let clock = self.clock(received.time);
            let participant = self.participant_mut(application);
            participant.handle_pdu(clock, inner.payload);
            let mut events = Vec::new();
            while let Some(event) = participant.poll_event() {
                events.push(event);
            }
            let mut control = observer(&SrpEvent::Mrpdu(&record));
            self.records.push(record);
            for registration in &events {
                if observer(&SrpEvent::Registered {
                    application,
                    registration,
                    time: received.time,
                }) == Control::Stop
                {
                    control = Control::Stop;
                }
            }
            return control;
        }
        if inner.ethertype == ETHERTYPE_AVTP {
            if inner.payload.first() == Some(&0xfc)
                && let Ok(pdu) = Acmpdu::decode(inner.payload)
            {
                self.answer_acmp(&pdu);
                return observer(&SrpEvent::Acmp {
                    pdu: &pdu,
                    time: received.time,
                });
            }
            if is_stream_pdu(inner.payload) {
                return observer(&SrpEvent::Stream { received, inner });
            }
        }
        observer(&SrpEvent::Other { received })
    }

    /// Answers a CONNECT_TX for one of the tester's streams, as a talker.
    fn answer_acmp(&mut self, pdu: &Acmpdu) {
        if pdu.message_type != AcmpMessageType::CONNECT_TX_COMMAND
            || pdu.talker_entity_id != self.entity
        {
            return;
        }
        let stream = self
            .streams
            .iter()
            .find(|stream| stream.unique_id == pdu.talker_unique_id);
        let mut response = Acmpdu {
            message_type: AcmpMessageType::CONNECT_TX_RESPONSE,
            ..*pdu
        };
        match stream {
            Some(stream) => {
                response.status = AcmpStatus::SUCCESS;
                response.stream_id = StreamId(stream.stream_id());
                response.stream_dest_mac = AtdeccMac(stream.declaration.destination.0);
                response.stream_vlan_id = stream.declaration.vlan_id;
                response.connection_count = 1;
            }
            None => response.status = AcmpStatus::TALKER_NO_STREAM_INDEX,
        }
        self.acmp_out.push(response);
    }

    /// Sends an ACMP command from the tester, as a controller or a
    /// listener, and gives its sequence ID.
    pub fn send_acmp(
        &mut self,
        harness: &mut dyn Harness,
        mut command: Acmpdu,
    ) -> Result<u16, HarnessError> {
        self.acmp_sequence = self.acmp_sequence.wrapping_add(1);
        command.sequence_id = self.acmp_sequence;
        let mut bytes = vec![0; command.encoded_len()];
        let length = command
            .encode(&mut bytes)
            .map_err(|_| HarnessError::Io("an ACMP command that does not encode".to_owned()))?;
        bytes.truncate(length);
        harness.send(
            self.port,
            &Frame {
                destination: ACMP_DESTINATION,
                source: self.mac,
                ethertype: ETHERTYPE_AVTP,
                payload: bytes,
            },
        )?;
        Ok(command.sequence_id)
    }

    /// Sends an ACMP command and runs the peer until its response comes,
    /// or `wait` has passed: the peer keeps declaring and answering the
    /// DUT meanwhile, as a listener's CONNECT_TX to the tester needs.
    pub fn acmp(
        &mut self,
        harness: &mut dyn Harness,
        command: Acmpdu,
        wait: Nanos,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        let sequence = self.send_acmp(harness, command)?;
        let deadline = harness.now() + wait;
        let mut answer = None;
        self.run_until(harness, deadline, &mut |event| {
            if let SrpEvent::Acmp { pdu, .. } = event
                && pdu.message_type == command.message_type.response()
                && pdu.controller_entity_id == command.controller_entity_id
                && pdu.sequence_id == sequence
            {
                answer = Some(**pdu);
                return Control::Stop;
            }
            Control::Continue
        })?;
        Ok(answer)
    }

    /// Binds the DUT's stream input `input` to the tester's stream output
    /// `unique_id` with CONNECT_RX, the tester as the controller and the
    /// talker. Gives the DUT's response, if it answered within 4.5 s.
    pub fn bind_dut_listener(
        &mut self,
        harness: &mut dyn Harness,
        dut: EntityId,
        input: u16,
        unique_id: u16,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        let command = Acmpdu::command(
            AcmpMessageType::CONNECT_RX_COMMAND,
            self.entity,
            (self.entity, unique_id),
            (dut, input),
            0,
        );
        let timeout = Nanos::from(
            AcmpMessageType::CONNECT_RX_COMMAND
                .timeout_ms()
                .unwrap_or(4500),
        );
        self.acmp(harness, command, timeout * MILLISECOND)
    }

    /// Sends CONNECT_TX for the DUT's stream output `output`, the tester
    /// as the listener and the controller, and gives the DUT's answer, if
    /// it came within 2 s. To a talker that advertises when probed, it is
    /// the probe.
    pub fn connect_dut_talker(
        &mut self,
        harness: &mut dyn Harness,
        dut: EntityId,
        output: u16,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        self.talker_command(harness, AcmpMessageType::CONNECT_TX_COMMAND, dut, output)
    }

    /// Sends DISCONNECT_TX for the DUT's stream output `output`, undoing
    /// [`Self::connect_dut_talker`], and gives the DUT's answer.
    pub fn disconnect_dut_talker(
        &mut self,
        harness: &mut dyn Harness,
        dut: EntityId,
        output: u16,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        self.talker_command(harness, AcmpMessageType::DISCONNECT_TX_COMMAND, dut, output)
    }

    fn talker_command(
        &mut self,
        harness: &mut dyn Harness,
        message_type: AcmpMessageType,
        dut: EntityId,
        output: u16,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        let command = Acmpdu::command(
            message_type,
            self.entity,
            (dut, output),
            (self.entity, 0),
            0,
        );
        let wait = Nanos::from(message_type.timeout_ms().unwrap_or(2000)).max(1000);
        self.acmp(harness, command, wait * MILLISECOND)
    }

    /// Unbinds the DUT's stream input `input` with DISCONNECT_RX, and gives
    /// the DUT's answer, if it came within 1 s.
    pub fn unbind_dut_listener(
        &mut self,
        harness: &mut dyn Harness,
        dut: EntityId,
        input: u16,
    ) -> Result<Option<Acmpdu>, HarnessError> {
        let command = Acmpdu::command(
            AcmpMessageType::DISCONNECT_RX_COMMAND,
            self.entity,
            (self.entity, 0),
            (dut, input),
            0,
        );
        self.acmp(harness, command, SECOND)
    }

    /// Runs the peer until `deadline`, or until `observer` says stop,
    /// handing it each event as it happens.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&SrpEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            if self.service(harness, observer)? == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
            let now = harness.now();
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let wake = deadline.min(self.next_due()).max(now);
            let mut stopped = false;
            let mut gptp = self.gptp.take();
            let result = match gptp.as_mut() {
                Some(neighbor) => neighbor
                    .run_until(harness, wake, &mut |event| match event {
                        PeerEvent::Other { received } => {
                            if self.handle_received(received, observer) == Control::Stop {
                                stopped = true;
                            }
                            Control::Stop
                        }
                        _ => Control::Continue,
                    })
                    .map(|_| ()),
                None => match harness.receive(wake) {
                    Ok(Some((port, received))) if port == self.port => {
                        if self.handle_received(&received, observer) == Control::Stop {
                            stopped = true;
                        }
                        Ok(())
                    }
                    Ok(_) => Ok(()),
                    Err(error) => Err(error),
                },
            };
            self.gptp = gptp;
            result?;
            if stopped {
                return Ok(RunEnd::Stopped);
            }
        }
    }

    /// Lets `time` pass, the peer doing its part.
    pub fn run_for(&mut self, harness: &mut dyn Harness, time: Nanos) -> Result<(), HarnessError> {
        let deadline = harness.now() + time;
        self.run_until(harness, deadline, &mut |_| Control::Continue)?;
        Ok(())
    }

    /// Runs until `condition` holds of the peer, checking it after each
    /// MRPDU and registration change, or until `deadline`. Whether it held.
    pub fn wait_for(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        condition: &mut dyn FnMut(&SrpPeer) -> bool,
    ) -> Result<bool, HarnessError> {
        loop {
            if condition(self) {
                return Ok(true);
            }
            if harness.now() >= deadline {
                return Ok(false);
            }
            self.run_until(harness, deadline, &mut |event| match event {
                SrpEvent::Mrpdu(_) | SrpEvent::Registered { .. } => Control::Stop,
                _ => Control::Continue,
            })?;
        }
    }

    /// Waits until the DUT declares a Talker Advertise for which `wanted`
    /// holds, or `deadline`.
    pub fn wait_for_talker(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        wanted: &mut dyn FnMut(&TalkerDeclaration) -> bool,
    ) -> Result<Option<TalkerDeclaration>, HarnessError> {
        let mut found = None;
        self.wait_for(harness, deadline, &mut |peer| {
            found = peer
                .registered_talkers()
                .into_iter()
                .find(|talker| talker.failure.is_none() && wanted(talker));
            found.is_some()
        })?;
        Ok(found)
    }

    /// Waits until the DUT declares a Listener attribute for `stream_id` in
    /// one of `states`, or `deadline`.
    pub fn wait_for_listener(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        stream_id: u64,
        states: &[ListenerState],
    ) -> Result<Option<ListenerState>, HarnessError> {
        let mut found = None;
        self.wait_for(harness, deadline, &mut |peer| {
            found = peer
                .registered_listener(stream_id)
                .filter(|state| states.contains(state));
            found.is_some()
        })?;
        Ok(found)
    }

    /// The DUT's stream frames of `stream_id` until `deadline`.
    pub fn collect_stream(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        stream_id: u64,
    ) -> Result<Vec<StreamFrame>, HarnessError> {
        let mut frames = Vec::new();
        self.run_until(harness, deadline, &mut |event| {
            if let SrpEvent::Stream { received, inner } = event
                && avtp_stream_id(inner.payload) == Some(stream_id)
            {
                frames.push(StreamFrame {
                    time: received.time,
                    destination: received.frame.destination,
                    tag: inner.tag,
                    avtpdu: inner.payload.to_vec(),
                });
            }
            Control::Continue
        })?;
        Ok(frames)
    }

    /// Waits until the first frame of the DUT's stream `stream_id`, or
    /// `deadline`: its time.
    pub fn wait_for_stream(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        stream_id: u64,
    ) -> Result<Option<Nanos>, HarnessError> {
        let mut first = None;
        self.run_until(harness, deadline, &mut |event| {
            if let SrpEvent::Stream { received, inner } = event
                && avtp_stream_id(inner.payload) == Some(stream_id)
            {
                first = Some(received.time);
                return Control::Stop;
            }
            Control::Continue
        })?;
        Ok(first)
    }

    /// Runs until the DUT's stream `stream_id` has sent nothing for `quiet`,
    /// or `deadline`: the time of its last frame before it went quiet, and
    /// whether it did.
    pub fn wait_for_stream_end(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        stream_id: u64,
        quiet: Nanos,
    ) -> Result<(Option<Nanos>, bool), HarnessError> {
        let start = harness.now();
        let mut last = None;
        loop {
            let now = harness.now();
            let since = last.unwrap_or(start);
            if now - since >= quiet {
                return Ok((last, true));
            }
            if now >= deadline {
                return Ok((last, false));
            }
            let wake = deadline.min(since + quiet);
            self.run_until(harness, wake, &mut |event| {
                if let SrpEvent::Stream { received, inner } = event
                    && avtp_stream_id(inner.payload) == Some(stream_id)
                {
                    last = Some(received.time);
                }
                Control::Continue
            })?;
        }
    }
}

/// The class measurement interval of `class`.
pub fn class_interval(class: SrClass) -> Nanos {
    SECOND / Nanos::from(class_intervals(class))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};

    #[test]
    fn a_tag_reads_back() {
        let tag = Tag {
            priority: 3,
            vlan: 2,
        };
        assert_eq!(tag.tci(), 0x6002);
        assert_eq!(Tag::from_tci(tag.tci()), tag);
    }

    #[test]
    fn a_padded_mrpdu_shows_its_end_mark() {
        let domain = class_domain(SrClass::A).value();
        let mut pdu = mrpdu_of(
            Application::Msrp,
            attribute::DOMAIN,
            vec![(domain, Event::JoinIn, None)],
        );
        let messages = pdu.len();
        pdu.resize(MINIMUM_PAYLOAD, 0);
        let read = layout(&pdu, Application::Msrp);
        assert_eq!(read.messages, 1);
        assert!(read.end_mark);
        assert_eq!(read.messages_end, messages - 2);
        assert_eq!(read.trailing, MINIMUM_PAYLOAD - messages);
        assert_eq!(read.invalid, None);
    }

    #[test]
    fn an_invalid_three_packed_event_stops_the_reading() {
        // One Listener message: a vector with ThreePackedEvent 255.
        let mut pdu = vec![0, attribute::LISTENER, 8, 0, 14, 0, 1];
        pdu.extend_from_slice(&[0; 8]);
        pdu.extend_from_slice(&[0xff, 0x80, 0, 0, 0, 0]);
        let read = layout(&pdu, Application::Msrp);
        assert!(read.invalid.is_some(), "{read:?}");
    }

    #[test]
    fn an_aaf_header_reads_back() {
        let format = aaf_format(48_000, 2, 8000);
        let layout = AafLayout::of(format).expect("AAF");
        assert_eq!(layout.samples_per_frame, 6);
        assert_eq!(layout.pdu_length(), 24 + 6 * 2 * 4);
        let pdu = aaf_pdu(&layout, 0x0200_5e10_0001_0000, 7, 1234, false);
        let header = AafHeader::decode(&pdu).expect("a header");
        assert_eq!(header.sequence, 7);
        assert_eq!(header.timestamp, Some(1234));
        assert!(header.matches(&layout));
        assert_eq!(avtp_stream_id(&pdu), Some(0x0200_5e10_0001_0000));
    }

    /// A device that registers nothing and says nothing.
    struct Quiet;

    impl SimDevice for Quiet {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            MacAddress([0x02, 0, 0, 0, 0, 0x99])
        }

        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }

        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}

        fn handle_frame(
            &mut self,
            _now: Nanos,
            _port: PortIndex,
            _frame: &Frame,
            _out: &mut Vec<Emission>,
        ) {
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    /// A tester stream whose frames carry only their presentation time.
    fn timed_stream(mac: MacAddress) -> TesterStream {
        TesterStream::new(
            mac,
            0,
            class_domain(SrClass::B),
            StreamFormat(0),
            64,
            MILLISECOND,
            Box::new(|context| context.timestamp.to_be_bytes().to_vec()),
        )
    }

    /// Records when each stream frame came and what it carries.
    #[derive(Default)]
    struct Recorder(std::rc::Rc<std::cell::RefCell<Vec<(Nanos, u32)>>>);

    impl SimDevice for Recorder {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            MacAddress([2, 0, 0, 0, 0, 9])
        }

        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }

        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}

        fn handle_frame(
            &mut self,
            now: Nanos,
            _port: PortIndex,
            frame: &Frame,
            _out: &mut Vec<Emission>,
        ) {
            if let Some(inner) = inner(frame).filter(|inner| inner.tag.is_some())
                && let Some(timestamp) = inner.payload.first_chunk()
            {
                self.0
                    .borrow_mut()
                    .push((now, u32::from_be_bytes(*timestamp)));
            }
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    /// The frames a stream sends in 10 ms, by a tester that leads domain 0
    /// or not.
    fn sent_frames(leads: bool, change: impl Fn(&mut TesterStream)) -> (Nanos, Vec<(Nanos, u32)>) {
        let recorder = Recorder::default();
        let frames = recorder.0.clone();
        let mut harness = SimHarness::new(Box::new(recorder), SimConfig::default());
        let mut peer = SrpPeer::new(&harness, 0).without_gptp();
        if leads {
            peer = peer.with_domain0_grandmaster(&harness);
        }
        let mut stream = timed_stream(harness.mac(0));
        change(&mut stream);
        let now = harness.now();
        stream.sending = true;
        stream.next_due = now;
        peer.streams.push(stream);
        peer.run_for(&mut harness, 10 * MILLISECOND)
            .expect("harness");
        let offset = peer.domain0_time(now) - now;
        let taken = frames.borrow().clone();
        (offset, taken)
    }

    #[test]
    fn presentation_times_are_in_the_domain_0_time_the_tester_gives() {
        let delay = SimConfig::default().link_delay;
        for (leads, transit) in [
            (true, 2 * MILLISECOND),
            (true, 50 * MILLISECOND),
            (false, 0),
        ] {
            let (offset, frames) = sent_frames(leads, |stream| stream.transit = transit);
            assert_eq!(offset != 0, leads);
            assert!(frames.len() >= 10);
            for (arrival, timestamp) in frames {
                assert_eq!(timestamp, (arrival - delay + offset + transit) as u32);
            }
        }
    }

    #[test]
    fn a_stream_with_uneven_frames_repeats_its_gaps() {
        let gaps = [MILLISECOND, 2 * MILLISECOND];
        let (_, frames) = sent_frames(false, |stream| stream.gaps = gaps.to_vec());
        let between: Vec<Nanos> = frames
            .windows(2)
            .map(|pair| pair[1].0 - pair[0].0)
            .collect();
        assert_eq!(between[..4], [gaps[0], gaps[1], gaps[0], gaps[1]]);
    }

    #[test]
    fn a_dropped_declaration_goes_with_the_next_leave_all_and_no_leave() {
        const KEPT: u64 = 1;
        const DROPPED: u64 = 2;
        let mut harness = SimHarness::new(Box::new(Quiet), SimConfig::default());
        let mut peer = SrpPeer::new(&harness, 0).without_gptp().without_leave_all();
        for stream_id in [KEPT, DROPPED] {
            peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
        }
        peer.run_for(&mut harness, 2 * SECOND).expect("harness");
        let declares = |mrpdu: &Mrpdu, stream_id: u64| {
            mrpdu.declares(attribute::LISTENER, &stream_id.to_be_bytes())
        };
        assert!(peer.sent.iter().any(|mrpdu| declares(mrpdu, DROPPED)));

        let dropped = harness.now();
        peer.drop_listener(dropped, DROPPED);
        peer.run_for(&mut harness, 2 * SECOND).expect("harness");
        let asked = peer
            .send_leave_all(&mut harness, Application::Msrp)
            .expect("harness");
        peer.run_for(&mut harness, 2 * SECOND).expect("harness");
        let after: Vec<&Mrpdu> = peer
            .sent
            .iter()
            .filter(|mrpdu| mrpdu.time > dropped)
            .collect();
        assert_eq!(after.iter().filter(|mrpdu| mrpdu.leave_all()).count(), 1);
        assert!(!after.iter().any(|mrpdu| {
            declares(mrpdu, DROPPED) || mrpdu.leaves(attribute::LISTENER, &DROPPED.to_be_bytes())
        }));
        assert!(after.iter().any(|mrpdu| {
            mrpdu.time > asked && mrpdu.time < asked + SECOND && declares(mrpdu, KEPT)
        }));

        // Declared once more, it goes out as any other does.
        let again = harness.now();
        peer.declare_listener(again, DROPPED, ListenerState::Ready);
        peer.run_for(&mut harness, 2 * SECOND).expect("harness");
        let declared = |mrpdu: &&Mrpdu| mrpdu.time > again && declares(mrpdu, DROPPED);
        assert!(peer.sent.iter().any(|mrpdu| declared(&mrpdu)));
        peer.withdraw_listener(harness.now(), DROPPED);
        peer.run_for(&mut harness, 2 * SECOND).expect("harness");
        assert!(
            peer.sent
                .iter()
                .any(|mrpdu| mrpdu.leaves(attribute::LISTENER, &DROPPED.to_be_bytes()))
        );
    }
}
