//! The DUT's stream inputs and outputs, from its PICS, and the payload a
//! talker's stream carries.
//!
//! A stream output sends what its [`StreamPayload`] builds: AAF by
//! default ([`AafPayload`]). Another module adds a format, or a faulty
//! payload, with a [`PayloadBuilder`] listed in `payload_builders` in
//! lib.rs; the first builder that gives a payload for an output wins, and
//! AAF is used when none does.
//!
//! [`FaultyDut::start_stream_output`] and
//! [`FaultyDut::stop_stream_output`] start and stop an output without
//! MSRP, as AVB Lite's CVU SRP does.

use std::collections::VecDeque;

use atdecc::StreamFormat;
use tslan_cert_engine::pics::{Pics, SrClass, StreamPortPics};
use tslan_cert_engine::srp::{AafLayout, Tag, aaf_format, aaf_pdu, class_domain, class_intervals};
use tslan_cert_engine::{MILLISECOND, MacAddress, Nanos, SECOND};

use crate::{Fault, FaultyDut};

/// What a payload is given to build each frame of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkerFrame {
    /// The stream's ID.
    pub stream_id: u64,
    /// The AVTP sequence number.
    pub sequence: u8,
    /// The presentation time, in gPTP nanoseconds on the DUT's clock.
    pub presentation: u64,
    /// The stream's max transit time, which `presentation` has added.
    pub transit: Nanos,
    /// The timestamp is uncertain (tu), as after a grandmaster change.
    pub uncertain: bool,
    /// Frames the output sent before this one since it started.
    pub index: u64,
}

/// What a stream output sends: its format, the size and pace of its
/// frames, and each frame's AVTPDU.
pub trait StreamPayload {
    /// The stream format, as the output's descriptor and GET_STREAM_INFO
    /// give it.
    fn format(&self) -> StreamFormat;
    /// The largest AVTPDU it sends, header included: MSRP's MaxFrameSize.
    fn max_frame_size(&self) -> u16;
    /// The time between frames.
    fn interval(&self) -> Nanos;
    /// The most frames it sends in an interval of `class`: MSRP's
    /// MaxIntervalFrames.
    fn max_interval_frames(&self, class: SrClass) -> u16 {
        let frames_per_second = u64::try_from(SECOND / self.interval().max(1)).unwrap_or(1);
        let frames = frames_per_second.div_ceil(u64::from(class_intervals(class)));
        u16::try_from(frames.max(1)).unwrap_or(u16::MAX)
    }
    /// The stream starts, from its first frame.
    fn start(&mut self) {}
    /// Goes down to one frame an interval, if it sends more and can.
    /// Whether it did.
    fn fall_back(&mut self) -> bool {
        false
    }
    /// Raw video goes on in the transfer function `event`, from its next
    /// frame.
    fn set_transfer_function(&mut self, _event: u8) {}
    /// The AVTPDU of one frame, from its subtype on.
    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8>;
}

/// Gives the payload of the stream output `index` of a DUT with `pics` and
/// `fault`, or `None` to leave it to the next builder, and in the end to
/// AAF.
pub type PayloadBuilder = fn(
    pics: &Pics,
    output: &StreamPortPics,
    index: u16,
    fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>>;

/// AAF, its samples silent.
pub struct AafPayload {
    format: StreamFormat,
    layout: AafLayout,
}

impl AafPayload {
    /// An AAF payload of `format`, or of 48 kHz and 2 channels in `class`
    /// when `format` is not AAF.
    pub fn new(format: StreamFormat, class: SrClass) -> Self {
        let format = if AafLayout::of(format).is_some() {
            format
        } else {
            aaf_format(48_000, 2, class_intervals(class))
        };
        let layout = AafLayout::of(format).unwrap_or(AafLayout {
            nsr: 0x05,
            sample_rate: 48_000,
            sample_format: 2,
            bit_depth: 32,
            channels: 2,
            samples_per_frame: 6,
        });
        Self { format, layout }
    }
}

impl StreamPayload for AafPayload {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn max_frame_size(&self) -> u16 {
        u16::try_from(self.layout.pdu_length()).unwrap_or(u16::MAX)
    }

    fn interval(&self) -> Nanos {
        self.layout.interval()
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        aaf_pdu(
            &self.layout,
            frame.stream_id,
            frame.sequence,
            frame.presentation as u32,
            frame.uncertain,
        )
    }
}

/// A stream output: what it sends, and whether it sends now.
pub struct StreamOutput {
    /// Its descriptor index.
    pub index: u16,
    /// Its SR class.
    pub class: SrClass,
    /// What it sends.
    pub payload: Box<dyn StreamPayload>,
    /// Its stream's destination address.
    pub destination: MacAddress,
    /// It sends now.
    pub streaming: bool,
    /// Started without MSRP ([`FaultyDut::start_stream_output`]): it
    /// sends whatever MSRP registers.
    pub manual: bool,
    /// When its next frame goes.
    pub next_frame: Nanos,
    /// The next frame's AVTP sequence number.
    pub sequence: u8,
    /// Frames sent since it last started.
    pub sent: u64,
    /// The listeners connected with CONNECT_TX and not disconnected.
    pub connections: u16,
    /// Until when it advertises, for a talker that advertises when probed.
    pub advertise_until: Nanos,
    /// Until when it stays withdrawn before it advertises a smaller
    /// reservation.
    pub withdrawn_until: Nanos,
    /// Its priority and VLAN, from its class's Domain.
    pub tag: Tag,
}

/// A listener's binding of a stream input, as it stores it (AVB Core,
/// §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// The talker's entity ID.
    pub talker_entity: u64,
    /// The talker's stream output.
    pub talker_unique_id: u16,
    /// 0 until the listener learns it.
    pub stream_id: u64,
    /// When it was made, or the DUT last restarted with it.
    pub bound_at: Nanos,
    /// The listener has declared Listener Ready for it.
    pub ready_once: bool,
}

/// What a stream input has counted (IEEE 1722.1-2021, Table 7-157).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputCounters {
    /// Times it locked to its stream.
    pub media_locked: u32,
    /// Times it lost its stream.
    pub media_unlocked: u32,
    /// Frames of its stream in a format it does not take.
    pub unsupported_format: u32,
    /// Frames of its stream received.
    pub frames_rx: u32,
}

/// A stream input: its format, its binding, and what it receives.
pub struct StreamInput {
    /// Its SR class.
    pub class: SrClass,
    /// The stream format it takes.
    pub format: StreamFormat,
    /// What CONNECT_RX bound it to.
    pub binding: Option<Binding>,
    /// The talker's stream parameters, once it registers them.
    pub destination: Option<MacAddress>,
    /// The stream's VLAN, once the talker registers it.
    pub vlan: Option<u16>,
    /// STOP_STREAMING stopped it: it leaves its stream's frames alone.
    pub stopped: bool,
    /// It is receiving its stream: media locked.
    pub locked: bool,
    /// What it has counted.
    pub counters: InputCounters,
    /// Each AAF frame's interleaved samples it played lately, with their arrival time.
    pub played: VecDeque<(Nanos, Vec<i32>)>,
    /// When it next probes its talker.
    pub next_probe: Option<Nanos>,
    /// Probes sent since it was bound.
    pub probes: u32,
}

/// The payload of output `index`: from the first builder that gives one,
/// or AAF.
fn payload(
    pics: &Pics,
    output: &StreamPortPics,
    index: u16,
    fault: Option<Fault>,
) -> Box<dyn StreamPayload> {
    for builder in crate::payload_builders() {
        if let Some(payload) = builder(pics, output, index, fault) {
            return payload;
        }
    }
    let format = output
        .stream_format(&pics.audio)
        .unwrap_or_else(|| aaf_format(48_000, 2, class_intervals(output.sr_class())));
    Box::new(AafPayload::new(format, output.sr_class()))
}

/// The stream outputs a PICS lists.
pub(crate) fn outputs(pics: &Pics, fault: Option<Fault>) -> Vec<StreamOutput> {
    pics.streams
        .outputs
        .iter()
        .enumerate()
        .map(|(index, output)| {
            let index = u16::try_from(index).unwrap_or(u16::MAX);
            let domain = class_domain(output.sr_class());
            StreamOutput {
                index,
                class: output.sr_class(),
                payload: payload(pics, output, index, fault),
                destination: MacAddress([0x91, 0xe0, 0xf0, 0x00, 0xfe, index as u8]),
                streaming: false,
                manual: false,
                next_frame: 0,
                sequence: 0,
                sent: 0,
                connections: 0,
                advertise_until: 0,
                withdrawn_until: 0,
                tag: Tag {
                    priority: domain.priority,
                    vlan: domain.vlan_id,
                },
            }
        })
        .collect()
}

/// The stream inputs a PICS lists.
pub(crate) fn inputs(pics: &Pics) -> Vec<StreamInput> {
    pics.streams
        .inputs
        .iter()
        .map(|input| StreamInput {
            class: input.sr_class(),
            format: input
                .stream_format(&pics.audio)
                .unwrap_or_else(|| aaf_format(48_000, 2, class_intervals(input.sr_class()))),
            binding: None,
            destination: None,
            vlan: None,
            stopped: false,
            locked: false,
            counters: InputCounters::default(),
            played: VecDeque::new(),
            next_probe: None,
            probes: 0,
        })
        .collect()
}

/// How long after the link comes up, or the DUT starts, its first stream
/// frame may go.
pub(crate) const STREAM_START_DELAY: Nanos = MILLISECOND;

/// How long a talker that advertises when probed keeps advertising after
/// the last probe or listener (AVB Core, §4.2).
pub(crate) const PROBED_ADVERTISING: Nanos = 15 * SECOND;

impl FaultyDut {
    /// Starts sending stream output `index` now, whatever MSRP registers,
    /// as AVB Lite's CVU SRP does. `false` if there is no such output.
    pub fn start_stream_output(&mut self, now: Nanos, index: u16) -> bool {
        let Some(output) = self.srp.outputs.get_mut(usize::from(index)) else {
            return false;
        };
        output.manual = true;
        if !output.streaming {
            output.streaming = true;
            output.next_frame = now + STREAM_START_DELAY;
            output.sent = 0;
            output.payload.start();
        }
        true
    }

    /// Stops sending stream output `index` that
    /// [`Self::start_stream_output`] started; MSRP may still keep it
    /// going. `false` if there is no such output.
    pub fn stop_stream_output(&mut self, index: u16) -> bool {
        let Some(output) = self.srp.outputs.get_mut(usize::from(index)) else {
            return false;
        };
        output.manual = false;
        output.streaming = false;
        true
    }

    /// Whether stream output `index` is sending.
    pub fn stream_output_running(&self, index: u16) -> bool {
        self.srp
            .outputs
            .get(usize::from(index))
            .is_some_and(|output| output.streaming)
    }

    /// The stream ID of output `index`: the port's MAC address and the
    /// output's unique ID (AVB Core, §4.1).
    pub fn stream_id(&self, index: u16) -> u64 {
        let [a, b, c, d, e, f] = self.mac.0;
        let unique = self.stream_unique_id(index);
        let [high, low] = unique.to_be_bytes();
        u64::from_be_bytes([a, b, c, d, e, f, high, low])
    }
}
