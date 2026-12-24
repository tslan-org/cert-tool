//! Captures: every frame a test sends and receives, kept with its time
//! and tester port, and written as pcapng for the bundle.
//!
//! [`RecordingHarness`] wraps the harness a test runs on, so the test runs
//! unchanged. Its frames are written with [`write_pcapng`]: one interface
//! description for each tester port, at nanosecond resolution, and one
//! enhanced packet block for each frame, with a comment that says whether
//! the tester sent or received it. [`read_pcapng`] reads such a file back,
//! for `verify` and for the tests.

use std::collections::VecDeque;

use crate::playback::AudioRecording;
use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, OperatorTask, PortIndex, Received};

/// Whether the tester sent a frame or received it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Sent,
    Received,
}

impl Direction {
    /// The comment its packet block carries: `sent` or `received`.
    pub fn comment(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Received => "received",
        }
    }

    fn from_comment(comment: &str) -> Option<Self> {
        match comment {
            "sent" => Some(Self::Sent),
            "received" => Some(Self::Received),
            _ => None,
        }
    }
}

/// One frame the tester sent or received, with the time its port stamped
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedFrame {
    pub time: Nanos,
    pub port: PortIndex,
    pub direction: Direction,
    pub frame: Frame,
    /// Its length on the wire when the capture keeps only its first
    /// octets, as [`cut_stream_payloads`] does; `None` when it is whole.
    pub cut_from: Option<usize>,
}

/// A [`Harness`] that passes everything to another one, and keeps every
/// frame sent and received on the way.
///
/// Frames a test gives back are kept here and handed out again, so each
/// frame is recorded once, when it first arrived.
pub struct RecordingHarness<'a> {
    inner: &'a mut dyn Harness,
    frames: Vec<RecordedFrame>,
    given_back: VecDeque<(PortIndex, Received)>,
}

impl<'a> RecordingHarness<'a> {
    pub fn new(inner: &'a mut dyn Harness) -> Self {
        Self {
            inner,
            frames: Vec::new(),
            given_back: VecDeque::new(),
        }
    }

    /// The frames so far, in the order they were sent and received.
    pub fn frames(&self) -> &[RecordedFrame] {
        &self.frames
    }

    /// The frames, in time order.
    pub fn into_frames(self) -> Vec<RecordedFrame> {
        let mut frames = self.frames;
        frames.sort_by_key(|recorded| recorded.time);
        frames
    }
}

impl Harness for RecordingHarness<'_> {
    fn now(&self) -> Nanos {
        self.inner.now()
    }

    fn port_count(&self) -> usize {
        self.inner.port_count()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.inner.mac(port)
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        let time = self.inner.send(port, frame)?;
        self.frames.push(RecordedFrame {
            time,
            port,
            direction: Direction::Sent,
            frame: frame.clone(),
            cut_from: None,
        });
        Ok(time)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        if let Some(given_back) = self.given_back.pop_front() {
            return Ok(Some(given_back));
        }
        let received = self.inner.receive(deadline)?;
        if let Some((port, received)) = &received {
            self.frames.push(RecordedFrame {
                time: received.time,
                port: *port,
                direction: Direction::Received,
                frame: received.frame.clone(),
                cut_from: None,
            });
        }
        Ok(received)
    }

    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
        for frame in frames.into_iter().rev() {
            self.given_back.push_front(frame);
        }
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        self.inner.set_link(port, up)
    }

    fn precise_time_stamps(&self) -> bool {
        self.inner.precise_time_stamps()
    }

    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        self.inner.link_rate_mbps(port)
    }

    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        self.inner.ask_operator(task)
    }

    fn operator_answer(&mut self) -> Option<bool> {
        self.inner.operator_answer()
    }

    fn audio_inputs(&self) -> u16 {
        self.inner.audio_inputs()
    }

    fn start_recording(&mut self) -> Result<(), HarnessError> {
        self.inner.start_recording()
    }

    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        self.inner.stop_recording()
    }
}

/// The octets of a frame as they crossed the wire, without the FCS:
/// destination, source, ethertype, then the payload.
pub fn octets(frame: &Frame) -> Vec<u8> {
    let mut octets = Vec::with_capacity(14 + frame.payload.len());
    octets.extend_from_slice(&frame.destination.0);
    octets.extend_from_slice(&frame.source.0);
    octets.extend_from_slice(&frame.ethertype.to_be_bytes());
    octets.extend_from_slice(&frame.payload);
    octets
}

/// The frame in `octets`, as [`octets`] writes it, or `None` when they are
/// too short to hold an Ethernet header.
pub fn frame_from_octets(octets: &[u8]) -> Option<Frame> {
    let destination: [u8; 6] = octets.get(0..6)?.try_into().ok()?;
    let source: [u8; 6] = octets.get(6..12)?.try_into().ok()?;
    let ethertype = u16::from_be_bytes(octets.get(12..14)?.try_into().ok()?);
    Some(Frame {
        destination: MacAddress(destination),
        source: MacAddress(source),
        ethertype,
        payload: octets.get(14..)?.to_vec(),
    })
}

/// The ethertype of AVTP, which carries streams and ATDECC.
const ETHERTYPE_AVTP: u16 = 0x22f0;

/// Whether a frame carries stream data: AVTP whose subtype is not one of
/// the control subtypes (ATDECC, MAAP and the like, from 0x80 up), or is
/// NTSCF (0x82).
pub fn is_stream_frame(frame: &Frame) -> bool {
    frame.ethertype == ETHERTYPE_AVTP
        && frame
            .payload
            .first()
            .is_some_and(|subtype| *subtype < 0x80 || *subtype == 0x82)
}

/// Cuts the stream frames of a capture to their headers, as a bundle
/// keeps them: past the first `whole` stream frames, each keeps only its
/// first `octets` octets, enough for the Ethernet and AVTP stream headers,
/// and records the length it had. Every other frame stays whole.
pub fn cut_stream_payloads(frames: &mut [RecordedFrame], whole: usize, octets: usize) {
    let payload_octets = octets.saturating_sub(14);
    let mut seen = 0;
    for recorded in frames.iter_mut() {
        if !is_stream_frame(&recorded.frame) {
            continue;
        }
        seen += 1;
        if seen <= whole || recorded.frame.payload.len() <= payload_octets {
            continue;
        }
        let length = 14 + recorded.frame.payload.len();
        recorded.frame.payload.truncate(payload_octets);
        recorded.cut_from = Some(recorded.cut_from.unwrap_or(length));
    }
}

/// pcapng block types.
mod block {
    pub const SECTION_HEADER: u32 = 0x0a0d_0d0a;
    pub const INTERFACE_DESCRIPTION: u32 = 1;
    pub const ENHANCED_PACKET: u32 = 6;
}

/// pcapng option codes.
mod option {
    pub const END: u16 = 0;
    pub const COMMENT: u16 = 1;
    pub const SHB_USER_APPLICATION: u16 = 4;
    pub const IF_NAME: u16 = 2;
    pub const IF_TSRESOL: u16 = 9;
    pub const EPB_FLAGS: u16 = 2;
}

const BYTE_ORDER_MAGIC: u32 = 0x1a2b_3c4d;
/// LINKTYPE_ETHERNET.
pub const LINK_TYPE_ETHERNET: u16 = 1;
/// `epb_flags` direction bits: inbound and outbound.
const FLAG_INBOUND: u32 = 0b01;
const FLAG_OUTBOUND: u32 = 0b10;

/// A capture, as written to or read from a pcapng file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capture {
    /// The application that wrote it, such as "tslan-cert 0.1.0".
    pub application: String,
    /// What it holds, such as the test it was taken during.
    pub comment: String,
    /// The name of each tester port, by index.
    pub ports: Vec<String>,
    pub frames: Vec<RecordedFrame>,
}

/// Why a pcapng file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// It ends inside a block.
    Truncated,
    /// It does not start with a section header block.
    NotPcapng,
    /// A block or option is malformed, as described.
    Malformed(&'static str),
    /// A packet names an interface that was not described before it.
    UnknownInterface(u32),
    /// An interface is not Ethernet.
    NotEthernet(u16),
}

impl core::fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Truncated => write!(formatter, "the capture ends inside a block"),
            Self::NotPcapng => write!(formatter, "the file is not pcapng"),
            Self::Malformed(what) => write!(formatter, "the capture has a malformed {what}"),
            Self::UnknownInterface(interface) => {
                write!(
                    formatter,
                    "a packet names interface {interface}, which is not described"
                )
            }
            Self::NotEthernet(link_type) => {
                write!(
                    formatter,
                    "an interface has link type {link_type}, not Ethernet"
                )
            }
        }
    }
}

impl std::error::Error for CaptureError {}

fn padded_length(length: usize) -> usize {
    length.div_ceil(4) * 4
}

fn push_option(body: &mut Vec<u8>, code: u16, value: &[u8]) {
    body.extend_from_slice(&code.to_le_bytes());
    let length = u16::try_from(value.len()).unwrap_or(u16::MAX);
    body.extend_from_slice(&length.to_le_bytes());
    body.extend_from_slice(&value[..usize::from(length)]);
    body.resize(padded_length(body.len()), 0);
}

fn push_end_of_options(body: &mut Vec<u8>) {
    body.extend_from_slice(&option::END.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
}

fn push_block(out: &mut Vec<u8>, block_type: u32, body: &[u8]) {
    let total = u32::try_from(12 + padded_length(body.len())).unwrap_or(u32::MAX);
    out.extend_from_slice(&block_type.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(body);
    out.resize(out.len() + padded_length(body.len()) - body.len(), 0);
    out.extend_from_slice(&total.to_le_bytes());
}

/// A time as pcapng stores it: nanoseconds since 1970, which a negative
/// time cannot be, so it becomes 0.
fn timestamp(time: Nanos) -> u64 {
    u64::try_from(time.max(0)).unwrap_or(u64::MAX)
}

/// Writes a capture as pcapng, little-endian: a section header, an
/// interface description for each port, and an enhanced packet block for
/// each frame.
pub fn write_pcapng(capture: &Capture) -> Vec<u8> {
    let mut out = Vec::new();

    let mut body = Vec::new();
    body.extend_from_slice(&BYTE_ORDER_MAGIC.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&(-1i64).to_le_bytes());
    if !capture.comment.is_empty() {
        push_option(&mut body, option::COMMENT, capture.comment.as_bytes());
    }
    if !capture.application.is_empty() {
        push_option(
            &mut body,
            option::SHB_USER_APPLICATION,
            capture.application.as_bytes(),
        );
    }
    push_end_of_options(&mut body);
    push_block(&mut out, block::SECTION_HEADER, &body);

    let port_count = capture
        .frames
        .iter()
        .map(|recorded| recorded.port + 1)
        .max()
        .unwrap_or(0)
        .max(capture.ports.len());
    for port in 0..port_count {
        let mut body = Vec::new();
        body.extend_from_slice(&LINK_TYPE_ETHERNET.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        let name = capture
            .ports
            .get(port)
            .cloned()
            .unwrap_or_else(|| format!("port {port}"));
        push_option(&mut body, option::IF_NAME, name.as_bytes());
        push_option(&mut body, option::IF_TSRESOL, &[9]);
        push_end_of_options(&mut body);
        push_block(&mut out, block::INTERFACE_DESCRIPTION, &body);
    }

    for recorded in &capture.frames {
        let data = octets(&recorded.frame);
        let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let original = recorded.cut_from.map_or(length, |cut_from| {
            u32::try_from(cut_from).unwrap_or(u32::MAX)
        });
        let time = timestamp(recorded.time);
        let mut body = Vec::with_capacity(data.len() + 48);
        body.extend_from_slice(
            &u32::try_from(recorded.port)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        body.extend_from_slice(&((time >> 32) as u32).to_le_bytes());
        body.extend_from_slice(&((time & 0xffff_ffff) as u32).to_le_bytes());
        body.extend_from_slice(&length.to_le_bytes());
        body.extend_from_slice(&original.to_le_bytes());
        body.extend_from_slice(&data);
        body.resize(padded_length(body.len()), 0);
        push_option(
            &mut body,
            option::COMMENT,
            recorded.direction.comment().as_bytes(),
        );
        let flags = match recorded.direction {
            Direction::Sent => FLAG_OUTBOUND,
            Direction::Received => FLAG_INBOUND,
        };
        push_option(&mut body, option::EPB_FLAGS, &flags.to_le_bytes());
        push_end_of_options(&mut body);
        push_block(&mut out, block::ENHANCED_PACKET, &body);
    }
    out
}

/// Reads numbers in a section's byte order.
#[derive(Clone, Copy)]
struct Order {
    big_endian: bool,
}

impl Order {
    fn u16(self, bytes: &[u8], at: usize) -> Result<u16, CaptureError> {
        let octets: [u8; 2] = bytes
            .get(at..at + 2)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(CaptureError::Truncated)?;
        Ok(if self.big_endian {
            u16::from_be_bytes(octets)
        } else {
            u16::from_le_bytes(octets)
        })
    }

    fn u32(self, bytes: &[u8], at: usize) -> Result<u32, CaptureError> {
        let octets: [u8; 4] = bytes
            .get(at..at + 4)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(CaptureError::Truncated)?;
        Ok(if self.big_endian {
            u32::from_be_bytes(octets)
        } else {
            u32::from_le_bytes(octets)
        })
    }
}

/// The options of a block, from `at` to the end of its body, as
/// `(code, value)`.
fn options(order: Order, body: &[u8], mut at: usize) -> Result<Vec<(u16, &[u8])>, CaptureError> {
    let mut found = Vec::new();
    while at + 4 <= body.len() {
        let code = order.u16(body, at)?;
        let length = usize::from(order.u16(body, at + 2)?);
        if code == option::END {
            break;
        }
        let value = body
            .get(at + 4..at + 4 + length)
            .ok_or(CaptureError::Malformed("option"))?;
        found.push((code, value));
        at += 4 + padded_length(length);
    }
    Ok(found)
}

/// How many nanoseconds one unit of an interface's time stamps is, from
/// its `if_tsresol`.
fn nanoseconds_per_unit(resolution: u8) -> Result<f64, CaptureError> {
    let exponent = i32::from(resolution & 0x7f);
    let units_per_second = if resolution & 0x80 == 0 {
        10f64.powi(exponent)
    } else {
        2f64.powi(exponent)
    };
    if units_per_second == 0.0 || !units_per_second.is_finite() {
        return Err(CaptureError::Malformed("if_tsresol"));
    }
    Ok(1e9 / units_per_second)
}

fn text(value: &[u8]) -> String {
    String::from_utf8_lossy(value)
        .trim_end_matches('\0')
        .to_owned()
}

/// Reads a pcapng file: the first section's comment and application,
/// its Ethernet interfaces, and its enhanced packet blocks, whose
/// direction comes from their comment (`sent` or `received`), or else
/// from their flags. Other blocks are skipped.
pub fn read_pcapng(bytes: &[u8]) -> Result<Capture, CaptureError> {
    let mut capture = Capture::default();
    let mut order = Order { big_endian: false };
    let mut resolutions: Vec<f64> = Vec::new();
    let mut at = 0;
    let mut first = true;
    while at < bytes.len() {
        let raw_type: [u8; 4] = bytes
            .get(at..at + 4)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(CaptureError::Truncated)?;
        if u32::from_le_bytes(raw_type) == block::SECTION_HEADER {
            let magic: [u8; 4] = bytes
                .get(at + 8..at + 12)
                .and_then(|slice| slice.try_into().ok())
                .ok_or(CaptureError::Truncated)?;
            order.big_endian = if u32::from_le_bytes(magic) == BYTE_ORDER_MAGIC {
                false
            } else if u32::from_be_bytes(magic) == BYTE_ORDER_MAGIC {
                true
            } else {
                return Err(CaptureError::NotPcapng);
            };
        } else if first {
            return Err(CaptureError::NotPcapng);
        }
        let block_type = order.u32(bytes, at)?;
        let total = usize::try_from(order.u32(bytes, at + 4)?).unwrap_or(usize::MAX);
        if total < 12 || !total.is_multiple_of(4) {
            return Err(CaptureError::Malformed("block length"));
        }
        let block = bytes.get(at..at + total).ok_or(CaptureError::Truncated)?;
        if order.u32(block, total - 4)? != order.u32(block, 4)? {
            return Err(CaptureError::Malformed("block length"));
        }
        let body = &block[8..total - 4];
        match block_type {
            block::SECTION_HEADER => {
                if !first {
                    // Only the first section is read.
                    break;
                }
                for (code, value) in options(order, body, 16)? {
                    match code {
                        option::COMMENT => capture.comment = text(value),
                        option::SHB_USER_APPLICATION => capture.application = text(value),
                        _ => {}
                    }
                }
            }
            block::INTERFACE_DESCRIPTION => {
                let link_type = order.u16(body, 0)?;
                if link_type != LINK_TYPE_ETHERNET {
                    return Err(CaptureError::NotEthernet(link_type));
                }
                let mut name = format!("port {}", capture.ports.len());
                let mut resolution = 6;
                for (code, value) in options(order, body, 8)? {
                    match code {
                        option::IF_NAME => name = text(value),
                        option::IF_TSRESOL => {
                            resolution =
                                *value.first().ok_or(CaptureError::Malformed("if_tsresol"))?;
                        }
                        _ => {}
                    }
                }
                capture.ports.push(name);
                resolutions.push(nanoseconds_per_unit(resolution)?);
            }
            block::ENHANCED_PACKET => {
                let interface = order.u32(body, 0)?;
                let index = usize::try_from(interface).unwrap_or(usize::MAX);
                let per_unit = *resolutions
                    .get(index)
                    .ok_or(CaptureError::UnknownInterface(interface))?;
                let units = (u64::from(order.u32(body, 4)?) << 32) | u64::from(order.u32(body, 8)?);
                let captured = usize::try_from(order.u32(body, 12)?).unwrap_or(usize::MAX);
                let original = usize::try_from(order.u32(body, 16)?).unwrap_or(usize::MAX);
                let data = body
                    .get(20..20 + captured)
                    .ok_or(CaptureError::Malformed("enhanced packet block"))?;
                let mut direction = None;
                let mut flag_direction = None;
                for (code, value) in options(order, body, 20 + padded_length(captured))? {
                    match code {
                        option::COMMENT => {
                            direction = direction.or(Direction::from_comment(&text(value)));
                        }
                        option::EPB_FLAGS if value.len() == 4 => {
                            let flags = order.u32(value, 0)?;
                            flag_direction = match flags & 0b11 {
                                FLAG_INBOUND => Some(Direction::Received),
                                FLAG_OUTBOUND => Some(Direction::Sent),
                                _ => None,
                            };
                        }
                        _ => {}
                    }
                }
                let time = if per_unit == 1.0 {
                    Nanos::from(units)
                } else {
                    (units as f64 * per_unit).round() as Nanos
                };
                capture.frames.push(RecordedFrame {
                    time,
                    port: index,
                    direction: direction.or(flag_direction).unwrap_or(Direction::Received),
                    frame: frame_from_octets(data)
                        .ok_or(CaptureError::Malformed("Ethernet frame"))?,
                    cut_from: (original > captured).then_some(original),
                });
            }
            _ => {}
        }
        first = false;
        at += total;
    }
    if first {
        return Err(CaptureError::NotPcapng);
    }
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SECOND;
    use crate::sim::{SimConfig, SimDevice, SimHarness};

    fn frame(ethertype: u16, payload: &[u8]) -> Frame {
        Frame {
            destination: MacAddress([0x01, 0x80, 0xc2, 0, 0, 0x0e]),
            source: MacAddress([0x02, 0, 0, 0, 0, 1]),
            ethertype,
            payload: payload.to_vec(),
        }
    }

    /// A harness on imprecise time stamps, as a veth's are.
    struct Imprecise(SimHarness);

    impl Harness for Imprecise {
        fn now(&self) -> Nanos {
            self.0.now()
        }
        fn port_count(&self) -> usize {
            self.0.port_count()
        }
        fn mac(&self, port: PortIndex) -> MacAddress {
            self.0.mac(port)
        }
        fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
            self.0.send(port, frame)
        }
        fn receive(
            &mut self,
            deadline: Nanos,
        ) -> Result<Option<(PortIndex, Received)>, HarnessError> {
            self.0.receive(deadline)
        }
        fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
            self.0.give_back(frames);
        }
        fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
            self.0.set_link(port, up)
        }
        fn precise_time_stamps(&self) -> bool {
            false
        }
    }

    #[test]
    fn passes_on_whether_time_stamps_are_precise() {
        let mut imprecise = Imprecise(SimHarness::new(Box::new(Echo), SimConfig::default()));
        assert!(!RecordingHarness::new(&mut imprecise).precise_time_stamps());
        let mut sim = SimHarness::new(Box::new(Echo), SimConfig::default());
        assert!(RecordingHarness::new(&mut sim).precise_time_stamps());
    }

    #[test]
    fn passes_on_the_link_rate() {
        let config = SimConfig {
            link_rate_mbps: Some(100),
            ..SimConfig::default()
        };
        let mut sim = SimHarness::new(Box::new(Echo), config);
        assert_eq!(RecordingHarness::new(&mut sim).link_rate_mbps(0), Some(100));
    }

    fn sample() -> Capture {
        Capture {
            application: "tslan-cert 0.1.0".to_owned(),
            comment: "CORE-04.1".to_owned(),
            ports: vec!["tester0".to_owned(), "tester1".to_owned()],
            frames: vec![
                RecordedFrame {
                    time: 1_000 * SECOND + 7,
                    port: 0,
                    direction: Direction::Sent,
                    frame: frame(0x88f7, &[0x12, 0x02, 0, 54]),
                    cut_from: None,
                },
                RecordedFrame {
                    time: 1_000 * SECOND + 201_003,
                    port: 1,
                    direction: Direction::Received,
                    frame: frame(0x22f0, &[0xfa; 61]),
                    cut_from: None,
                },
                RecordedFrame {
                    // Past 2^32 ns, so the high word of the time is used.
                    time: 6 * SECOND,
                    port: 0,
                    direction: Direction::Received,
                    frame: frame(0x88f7, &[]),
                    cut_from: None,
                },
            ],
        }
    }

    #[test]
    fn reads_what_it_writes() {
        let capture = sample();
        let bytes = write_pcapng(&capture);
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(read_pcapng(&bytes).unwrap(), capture);
    }

    #[test]
    fn writes_the_blocks_the_format_needs() {
        let bytes = write_pcapng(&sample());
        // Section header, little-endian, version 1.0.
        assert_eq!(&bytes[0..4], &[0x0a, 0x0d, 0x0d, 0x0a]);
        assert_eq!(&bytes[8..12], &[0x4d, 0x3c, 0x2b, 0x1a]);
        assert_eq!(&bytes[12..16], &[1, 0, 0, 0]);
        let section_length = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        // The first interface description: Ethernet, nanoseconds.
        let interface = &bytes[section_length..];
        assert_eq!(u32::from_le_bytes(interface[0..4].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(interface[8..10].try_into().unwrap()), 1);
        let interface_length = u32::from_le_bytes(interface[4..8].try_into().unwrap()) as usize;
        let options = &interface[16..interface_length - 4];
        let tsresol = options
            .windows(5)
            .position(|window| window == [9, 0, 1, 0, 9])
            .is_some();
        assert!(tsresol, "if_tsresol 9 is written");
    }

    #[test]
    fn reads_a_big_endian_file_at_microseconds() {
        let mut bytes = Vec::new();
        let block = |bytes: &mut Vec<u8>, block_type: u32, body: &[u8]| {
            let total = (12 + body.len()) as u32;
            bytes.extend_from_slice(&block_type.to_be_bytes());
            bytes.extend_from_slice(&total.to_be_bytes());
            bytes.extend_from_slice(body);
            bytes.extend_from_slice(&total.to_be_bytes());
        };
        let mut section = Vec::new();
        section.extend_from_slice(&BYTE_ORDER_MAGIC.to_be_bytes());
        section.extend_from_slice(&[0, 1, 0, 0]);
        section.extend_from_slice(&(-1i64).to_be_bytes());
        block(&mut bytes, block::SECTION_HEADER, &section);
        let mut interface = Vec::new();
        interface.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        block(&mut bytes, block::INTERFACE_DESCRIPTION, &interface);
        let mut packet = Vec::new();
        packet.extend_from_slice(&0u32.to_be_bytes());
        packet.extend_from_slice(&0u32.to_be_bytes());
        packet.extend_from_slice(&1_500_000u32.to_be_bytes());
        packet.extend_from_slice(&16u32.to_be_bytes());
        packet.extend_from_slice(&16u32.to_be_bytes());
        packet.extend_from_slice(&octets(&frame(0x88f7, &[1, 2])));
        block(&mut bytes, block::ENHANCED_PACKET, &packet);

        let capture = read_pcapng(&bytes).unwrap();
        assert_eq!(capture.ports, vec!["port 0".to_owned()]);
        assert_eq!(capture.frames.len(), 1);
        assert_eq!(capture.frames[0].time, 1_500_000_000);
        assert_eq!(capture.frames[0].frame, frame(0x88f7, &[1, 2]));
    }

    #[test]
    fn cuts_stream_payloads_and_keeps_their_length() {
        let stream = |index: u8| RecordedFrame {
            time: Nanos::from(index) * SECOND,
            port: 0,
            direction: Direction::Received,
            // An AAF frame (subtype 0x02) of 300 octets on the wire.
            frame: frame(0x22f0, &[[0x02, index].as_slice(), &[0; 284]].concat()),
            cut_from: None,
        };
        let mut frames = vec![stream(0), stream(1), stream(2)];
        // ATDECC (subtype 0xfb) stays whole.
        frames.push(RecordedFrame {
            frame: frame(0x22f0, &[0xfb; 200]),
            ..stream(3)
        });
        cut_stream_payloads(&mut frames, 1, 64);
        assert_eq!(frames[0].frame.payload.len(), 286);
        assert_eq!(frames[0].cut_from, None);
        assert_eq!(frames[1].frame.payload.len(), 50);
        assert_eq!(frames[1].cut_from, Some(300));
        assert_eq!(frames[3].frame.payload.len(), 200);

        let capture = Capture {
            ports: vec!["port 0".to_owned()],
            frames,
            ..Capture::default()
        };
        let read = read_pcapng(&write_pcapng(&capture)).unwrap();
        assert_eq!(read, capture);
    }

    #[test]
    fn refuses_what_is_not_pcapng() {
        assert_eq!(read_pcapng(b"not a capture"), Err(CaptureError::NotPcapng));
        assert_eq!(read_pcapng(&[]), Err(CaptureError::NotPcapng));
        let bytes = write_pcapng(&sample());
        assert_eq!(
            read_pcapng(&bytes[..bytes.len() - 3]),
            Err(CaptureError::Truncated)
        );
    }

    /// A device that answers every frame with the same frame back, from
    /// its own address, 1 ms later.
    struct Echo;

    impl SimDevice for Echo {
        fn port_count(&self) -> usize {
            1
        }

        fn mac(&self, _port: PortIndex) -> MacAddress {
            MacAddress([0x02, 0, 0, 0, 0, 0x99])
        }

        fn handle_frame(
            &mut self,
            _now: Nanos,
            port: PortIndex,
            frame: &Frame,
            out: &mut Vec<crate::sim::Emission>,
        ) {
            let mut answer = frame.clone();
            answer.source = self.mac(port);
            out.push(crate::sim::Emission {
                port,
                frame: answer,
                delay: crate::MILLISECOND,
                token: None,
            });
        }

        fn handle_transmitted(
            &mut self,
            _now: Nanos,
            _token: u64,
            _out: &mut Vec<crate::sim::Emission>,
        ) {
        }

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}

        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }

        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<crate::sim::Emission>) {}
    }

    #[test]
    fn records_each_frame_once_with_its_time() {
        let mut sim = SimHarness::new(Box::new(Echo), SimConfig::default());
        let mut recorder = RecordingHarness::new(&mut sim);
        let source = recorder.mac(0);
        let mut sent = frame(0x88b5, b"hello");
        sent.source = source;
        let sent_at = recorder.send(0, &sent).unwrap();
        let deadline = recorder.now() + SECOND;
        let (port, echoed) = recorder.receive(deadline).unwrap().unwrap();
        // A frame given back is received again, but recorded once.
        recorder.give_back(vec![(port, echoed.clone())]);
        let again = recorder.receive(deadline).unwrap().unwrap();
        assert_eq!(again.1, echoed);
        assert!(recorder.receive(deadline).unwrap().is_none());

        let frames = recorder.into_frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].direction, Direction::Sent);
        assert_eq!(frames[0].time, sent_at);
        assert_eq!(frames[0].frame, sent);
        assert_eq!(frames[1].direction, Direction::Received);
        assert_eq!(frames[1].time, echoed.time);
        assert_eq!(frames[1].frame.payload, b"hello");
    }
}
