//! The DUT's talker: it advertises its stream outputs through MSRP,
//! streams each while a Listener Ready is registered for it, stops when
//! none remains, and answers CONNECT_TX, DISCONNECT_TX and GET_TX_STATE.

use std::collections::BTreeMap;

use ::atdecc::acmp::{AcmpFlags, AcmpMessageType, AcmpStatus, Acmpdu};
use ::atdecc::{MacAddress as AtdeccMac, StreamId};
use avb_mrp::mrpdu::Event;
use avb_mrp::msrp::{self, ListenerState, TalkerDeclaration};
use tslan_cert_engine::pics::{Advertise, SrClass};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Nanos, SECOND};

use crate::FaultyDut;
use crate::media_raw::VideoFault;
use crate::srp::{SrpFault, VLAN_ETHERTYPE, tagged_avtp};
use crate::streams::{PROBED_ADVERTISING, STREAM_START_DELAY, StreamOutput, TalkerFrame};

/// The latency the talker declares for itself.
const TALKER_LATENCY: u32 = 50_000;

/// How long it stays withdrawn before it declares a smaller reservation.
const WITHDRAWN: Nanos = SECOND;

/// The most frames it sends at once to catch up.
const MOST_LATE_FRAMES: u32 = 8;

impl FaultyDut {
    /// The unique ID of stream output `index`, which its stream ID ends
    /// with: the index itself, or a new one each restart with the
    /// new-stream-id-after-restart fault.
    pub(crate) fn stream_unique_id(&self, index: u16) -> u16 {
        if self.srp_fault() == Some(SrpFault::NewStreamIdAfterRestart) {
            index.wrapping_add(0x100u16.wrapping_mul(self.srp.restarts))
        } else {
            index
        }
    }

    /// The output whose unique ID is `unique_id`.
    fn output_with_unique_id(&self, unique_id: u16) -> Option<usize> {
        (0..self.srp.outputs.len()).find(|index| {
            u16::try_from(*index).is_ok_and(|index| self.stream_unique_id(index) == unique_id)
        })
    }

    /// Whether it advertises `output` now.
    pub(crate) fn advertises(&self, output: &StreamOutput, now: Nanos) -> bool {
        if self.srp_fault() == Some(SrpFault::AdvertisesFirstOutputOnly) && output.index > 0 {
            return false;
        }
        if now < output.withdrawn_until {
            return false;
        }
        if self.raw_beyond_link(output.payload.format(), output.class) {
            return false;
        }
        match self.pics.streams.advertise {
            Advertise::Always => true,
            Advertise::WhenProbed => now < output.advertise_until,
        }
    }

    /// The Talker Advertise of `output`.
    pub(crate) fn talker_declaration(&self, output: &StreamOutput) -> TalkerDeclaration {
        let mut max_frame_size = output.payload.max_frame_size();
        if self.srp_fault() == Some(SrpFault::TspecTooSmall) {
            max_frame_size = max_frame_size.saturating_sub(8);
        }
        TalkerDeclaration {
            stream_id: self.stream_id(output.index),
            destination: avb_mrp::MacAddress(output.destination.0),
            vlan_id: output.tag.vlan,
            max_frame_size,
            max_interval_frames: output.payload.max_interval_frames(output.class),
            priority: output.tag.priority,
            rank: true,
            accumulated_latency: TALKER_LATENCY,
            failure: None,
            event: Event::New,
        }
    }

    /// Whether a listener that can receive stream output `index` is
    /// registered.
    pub(crate) fn listener_ready(&self, index: u16) -> bool {
        self.srp
            .listeners
            .get(&self.stream_id(index))
            .is_some_and(|state| state.ready())
    }

    /// Withdraws the outputs whose listener has no bandwidth for them, to
    /// declare them again with one frame an interval (Basic Video, §4).
    fn fall_back(&mut self, now: Nanos) {
        if self.video_fault() == Some(VideoFault::NoFallback) {
            return;
        }
        for index in 0..self.srp.outputs.len() {
            let unique = u16::try_from(index).unwrap_or(u16::MAX);
            let refused = self.srp.listeners.get(&self.stream_id(unique))
                == Some(&ListenerState::AskingFailed);
            let output = &mut self.srp.outputs[index];
            if refused && output.payload.fall_back() {
                output.withdrawn_until = now + WITHDRAWN;
            }
        }
    }

    /// Declares its outputs' Talker Advertise, and starts and stops their
    /// streams, after a change.
    pub(crate) fn update_talkers(&mut self, now: Nanos) {
        let fault = self.srp_fault();
        self.fall_back(now);
        for index in 0..self.srp.outputs.len() {
            let class = self.srp.outputs[index].class;
            let domain = self.class_domain(class);
            let unique = u16::try_from(index).unwrap_or(u16::MAX);
            let listened = self.listener_ready(unique);
            let output = &mut self.srp.outputs[index];
            output.tag.priority = domain.priority;
            output.tag.vlan = domain.vlan_id;
            if listened && self.pics.streams.advertise == Advertise::WhenProbed {
                output.advertise_until = output.advertise_until.max(now + PROBED_ADVERTISING);
            }
        }
        let mut wanted = BTreeMap::new();
        let mut expiry: Option<Nanos> = None;
        for output in &self.srp.outputs {
            if self.advertises(output, now) {
                let declaration = self.talker_declaration(output);
                wanted.insert(declaration.stream_id, msrp::talker_value(&declaration));
            }
            for until in [output.advertise_until, output.withdrawn_until] {
                if until > now {
                    expiry = Some(expiry.map_or(until, |at| at.min(until)));
                }
            }
        }
        self.srp.next_advertise_expiry = expiry;
        self.declare_talkers(now, wanted);
        for index in 0..self.srp.outputs.len() {
            let unique = u16::try_from(index).unwrap_or(u16::MAX);
            let output = &self.srp.outputs[index];
            let reserved = self.advertises(output, now)
                && self.listener_ready(unique)
                && self.class_reaches_neighbor(output.class)
                && !self.holds_back_pair(unique)
                && (fault != Some(SrpFault::NeedsConnectTx) || output.connections > 0);
            let keeps_on = fault == Some(SrpFault::StreamsOnAfterLeave) && output.streaming;
            let wanted = output.manual || reserved || keeps_on;
            let output = &mut self.srp.outputs[index];
            if wanted && !output.streaming {
                output.streaming = true;
                output.next_frame = now + STREAM_START_DELAY;
                output.sent = 0;
                output.payload.start();
            } else if !wanted {
                output.streaming = false;
            }
        }
    }

    /// When its next stream frame goes.
    pub(crate) fn next_stream_frame(&self) -> Option<Nanos> {
        self.srp
            .outputs
            .iter()
            .filter(|output| output.streaming)
            .map(|output| output.next_frame)
            .min()
    }

    /// Sends the stream frames that are due.
    pub(crate) fn send_stream_frames(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let bursts = self.srp_fault() == Some(SrpFault::BurstyTalker);
        let uncertain = false;
        let uncertain = uncertain || self.timing_uncertain(now);
        let time = self.domain0_time(now);
        for index in 0..self.srp.outputs.len() {
            let unique = u16::try_from(index).unwrap_or(u16::MAX);
            let stream_id = self.stream_id(unique);
            let transit = Nanos::from(self.entity.transit_time(unique));
            let presentation = u64::try_from(time + transit).unwrap_or(0);
            let mut frames = Vec::new();
            let output = &mut self.srp.outputs[index];
            let mut late = 0;
            while output.streaming && output.next_frame <= now && late < MOST_LATE_FRAMES {
                let interval = output.payload.interval().max(1);
                let count = if bursts { 4 } else { 1 };
                for _ in 0..count {
                    let frame = TalkerFrame {
                        stream_id,
                        sequence: output.sequence,
                        presentation,
                        transit,
                        uncertain,
                        index: output.sent,
                    };
                    let avtpdu = output.payload.pdu(&frame);
                    let avtpdu = crate::gptp::mark_uncertain(avtpdu, uncertain);
                    frames.push(tagged_avtp(output.tag.priority, output.tag.vlan, &avtpdu));
                    output.sequence = output.sequence.wrapping_add(1);
                    output.sent += 1;
                }
                output.next_frame += interval * count;
                late += 1;
            }
            if output.streaming && output.next_frame <= now {
                output.next_frame = now + output.payload.interval().max(1);
            }
            let destination = output.destination;
            if self.drops_samples(now) {
                frames.clear();
            }
            for payload in frames {
                self.emit(destination, VLAN_ETHERTYPE, payload, 0, None, out);
            }
        }
    }

    /// Answers an ACMP command to its talker.
    pub(crate) fn handle_talker_acmp(
        &mut self,
        now: Nanos,
        command: &Acmpdu,
        out: &mut Vec<Emission>,
    ) {
        let Some(index) = self.output_with_unique_id(command.talker_unique_id) else {
            let mut response = *command;
            response.message_type = command.message_type.response();
            response.status = AcmpStatus::TALKER_UNKNOWN_ID;
            self.emit_acmp(&response, out);
            return;
        };
        match command.message_type {
            AcmpMessageType::CONNECT_TX_COMMAND => {
                let output = &mut self.srp.outputs[index];
                output.connections = output.connections.saturating_add(1);
                if self.pics.streams.advertise == Advertise::WhenProbed {
                    output.advertise_until = now + PROBED_ADVERTISING;
                }
            }
            AcmpMessageType::DISCONNECT_TX_COMMAND => {
                let output = &mut self.srp.outputs[index];
                output.connections = output.connections.saturating_sub(1);
            }
            _ => {}
        }
        self.update_srp(now);
        let response = self.talker_response(command, index);
        self.emit_acmp(&response, out);
        self.transmit_mrp(out);
    }

    /// The response to an ACMP command for output `index`, with the
    /// stream's parameters.
    fn talker_response(&self, command: &Acmpdu, index: usize) -> Acmpdu {
        let output = &self.srp.outputs[index];
        let declaration = self.talker_declaration(output);
        let zero = self.srp_fault() == Some(SrpFault::ZeroFieldsWhenIdle) && !output.streaming;
        let mut response = *command;
        response.message_type = command.message_type.response();
        response.status = AcmpStatus::SUCCESS;
        response.connection_count = output.connections;
        response.flags = if output.class == SrClass::B {
            AcmpFlags::CLASS_B
        } else {
            AcmpFlags::default()
        };
        if zero {
            response.stream_id = StreamId(0);
            response.stream_dest_mac = AtdeccMac([0; 6]);
            response.stream_vlan_id = 0;
        } else {
            response.stream_id = StreamId(declaration.stream_id);
            response.stream_dest_mac = AtdeccMac(output.destination.0);
            response.stream_vlan_id = declaration.vlan_id;
        }
        response
    }
}
