//! The DUT's listener: it stores the bindings CONNECT_RX makes, asks the
//! talker for each bound stream with CONNECT_TX, probing every 4 s while
//! it does not see the stream advertised, declares Listener Ready on a
//! matching Talker Advertise, and counts the frames it receives, those
//! not in its format apart.

use std::collections::BTreeMap;

use ::atdecc::acmp::{AcmpFlags, AcmpMessageType, AcmpStatus, Acmpdu};
use ::atdecc::{EntityId, MacAddress as AtdeccMac, StreamId};
use avb_mrp::msrp::ListenerState;
use avb_stream::aaf;
use tslan_cert_engine::media_raw::RawFormat;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::{AafHeader, AafLayout, avtp_stream_id};
use tslan_cert_engine::{Frame, MacAddress, Nanos, SECOND};

use crate::FaultyDut;
use crate::media::KEEP_PLAYED;
use crate::media_raw::{VideoFault, takes_video};
use crate::srp::SrpFault;
use crate::streams::Binding;

/// How often a listener probes a talker whose stream it does not see
/// advertised (AVB Core, §4.4).
const PROBE_INTERVAL: Nanos = 4 * SECOND;

/// How long the listener waits for the talker's advertisement before
/// giving up, with the listener-waits-for-controller fault.
const PATIENCE: Nanos = 2 * SECOND;

impl FaultyDut {
    /// Answers an ACMP command to its listener, or takes a talker's answer
    /// to its probe.
    pub(crate) fn handle_listener_acmp(
        &mut self,
        now: Nanos,
        pdu: &Acmpdu,
        out: &mut Vec<Emission>,
    ) {
        if pdu.message_type == AcmpMessageType::CONNECT_TX_RESPONSE {
            self.take_probe_answer(now, pdu);
            self.update_srp(now);
            self.transmit_mrp(out);
            return;
        }
        let index = usize::from(pdu.listener_unique_id);
        let mut response = *pdu;
        response.message_type = pdu.message_type.response();
        if index >= self.srp.inputs.len() {
            response.status = AcmpStatus::LISTENER_UNKNOWN_ID;
            self.emit_acmp(&response, out);
            return;
        }
        let controller = pdu.controller_entity_id;
        let binds = pdu.message_type != AcmpMessageType::GET_RX_STATE_COMMAND;
        if binds && self.entity.locked_against(now, controller) {
            self.fill_rx_state(index, &mut response);
            response.status = AcmpStatus::CONTROLLER_NOT_AUTHORIZED;
            self.emit_acmp(&response, out);
            return;
        }
        if binds {
            self.entity.acts_for(controller);
        }
        match pdu.message_type {
            AcmpMessageType::CONNECT_RX_COMMAND => {
                let binding = Binding {
                    talker_entity: pdu.talker_entity_id.0,
                    talker_unique_id: pdu.talker_unique_id,
                    stream_id: 0,
                    bound_at: now,
                    ready_once: false,
                };
                let input = &mut self.srp.inputs[index];
                let same = input.binding.is_some_and(|old| {
                    old.talker_entity == binding.talker_entity
                        && old.talker_unique_id == binding.talker_unique_id
                });
                if !same {
                    input.binding = Some(binding);
                    input.destination = None;
                    input.vlan = None;
                    input.locked = false;
                    input.stopped = false;
                    input.probes = 0;
                }
                input.next_probe = Some(now);
                input.probes = 0;
            }
            AcmpMessageType::DISCONNECT_RX_COMMAND => {
                let input = &mut self.srp.inputs[index];
                input.binding = None;
                input.destination = None;
                input.vlan = None;
                input.locked = false;
                input.stopped = false;
                input.next_probe = None;
            }
            _ => {}
        }
        self.update_srp(now);
        self.fill_rx_state(index, &mut response);
        self.emit_acmp(&response, out);
        self.send_probes(now, out);
        self.transmit_mrp(out);
    }

    /// The listener's state of input `index` in an ACMP response.
    fn fill_rx_state(&self, index: usize, response: &mut Acmpdu) {
        let input = &self.srp.inputs[index];
        response.status = AcmpStatus::SUCCESS;
        response.flags = AcmpFlags::default();
        match input.binding {
            Some(binding) => {
                response.talker_entity_id = EntityId(binding.talker_entity);
                response.talker_unique_id = binding.talker_unique_id;
                response.stream_id = StreamId(binding.stream_id);
                response.stream_dest_mac =
                    AtdeccMac(input.destination.unwrap_or(MacAddress([0; 6])).0);
                response.stream_vlan_id = input.vlan.unwrap_or(0);
                response.connection_count = 1;
            }
            None => {
                response.stream_id = StreamId(0);
                response.stream_dest_mac = AtdeccMac([0; 6]);
                response.stream_vlan_id = 0;
                response.connection_count = 0;
            }
        }
    }

    /// Takes a talker's answer to its CONNECT_TX: the stream's ID,
    /// destination and VLAN.
    fn take_probe_answer(&mut self, now: Nanos, pdu: &Acmpdu) {
        let keeps_stored = self.srp_fault() == Some(SrpFault::KeepsStoredStreamId);
        if pdu.status != AcmpStatus::SUCCESS || pdu.stream_id.0 == 0 {
            return;
        }
        let Some(input) = self.srp.inputs.get_mut(usize::from(pdu.listener_unique_id)) else {
            return;
        };
        let Some(binding) = input.binding.as_mut() else {
            return;
        };
        if binding.talker_entity != pdu.talker_entity_id.0
            || binding.talker_unique_id != pdu.talker_unique_id
        {
            return;
        }
        if keeps_stored && binding.stream_id != 0 {
            return;
        }
        binding.stream_id = pdu.stream_id.0;
        input.destination = Some(MacAddress(pdu.stream_dest_mac.0));
        input.vlan = Some(pdu.stream_vlan_id);
        if input.next_probe.is_none() {
            input.next_probe = Some(now + PROBE_INTERVAL);
        }
    }

    /// Declares Listener Ready for each bound stream whose Talker
    /// Advertise is registered, and Listener Asking Failed for each whose
    /// Talker Failed is.
    pub(crate) fn update_listeners(&mut self, now: Nanos) {
        let impatient = self.srp_fault() == Some(SrpFault::ListenerWaitsForController);
        let narrow = self.video_fault() == Some(VideoFault::RefusesWideReservation);
        let mut wanted = BTreeMap::new();
        for index in 0..self.srp.inputs.len() {
            let input = &self.srp.inputs[index];
            let Some(binding) = input.binding else {
                continue;
            };
            if binding.stream_id == 0 {
                continue;
            }
            let Some(talker) = self.srp.talkers.get(&binding.stream_id).copied() else {
                continue;
            };
            let compressed = input.format.is_video() && RawFormat::of(input.format).is_none();
            let wide = compressed && talker.max_interval_frames > 1;
            let refused = (wide && narrow) || self.refuses_raw(input.format, &talker);
            let state = if talker.failure.is_some() || refused {
                ListenerState::AskingFailed
            } else {
                ListenerState::Ready
            };
            let state = if self.srp_fault() == Some(SrpFault::ReadyOnTalkerFailed) {
                ListenerState::Ready
            } else {
                state
            };
            let given_up = impatient && !binding.ready_once && now - binding.bound_at > PATIENCE;
            if given_up {
                continue;
            }
            wanted.insert(binding.stream_id, state);
            let input = &mut self.srp.inputs[index];
            input.destination = Some(MacAddress(talker.destination.0));
            input.vlan = Some(talker.vlan_id);
            if let Some(binding) = input.binding.as_mut() {
                binding.ready_once = true;
            }
        }
        self.declare_listeners(now, wanted);
    }

    /// When its next probe goes.
    pub(crate) fn next_probe(&self) -> Option<Nanos> {
        self.srp
            .inputs
            .iter()
            .filter(|input| input.binding.is_some())
            .filter_map(|input| input.next_probe)
            .min()
    }

    /// Whether the stream input `index` is bound sees its stream
    /// advertised.
    fn sees_advertised(&self, index: usize) -> bool {
        self.srp.inputs[index].binding.is_some_and(|binding| {
            binding.stream_id != 0
                && self
                    .srp
                    .talkers
                    .get(&binding.stream_id)
                    .is_some_and(|talker| talker.failure.is_none())
        })
    }

    /// Sends the probes that are due: a CONNECT_TX to the talker of each
    /// bound input whose stream it does not see advertised.
    pub(crate) fn send_probes(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let never = self.srp_fault() == Some(SrpFault::NeverProbes);
        for index in 0..self.srp.inputs.len() {
            let input = &self.srp.inputs[index];
            let Some(binding) = input.binding else {
                continue;
            };
            if input.next_probe.is_none_or(|at| at > now) {
                continue;
            }
            let first = input.probes == 0;
            let advertised = self.sees_advertised(index);
            let input = &mut self.srp.inputs[index];
            input.next_probe = if never {
                None
            } else {
                Some(now + PROBE_INTERVAL)
            };
            if advertised && !first {
                continue;
            }
            input.probes = input.probes.saturating_add(1);
            if never && !first {
                continue;
            }
            self.srp.acmp_sequence = self.srp.acmp_sequence.wrapping_add(1);
            let own = self.entity_id();
            let mut probe = Acmpdu::command(
                AcmpMessageType::CONNECT_TX_COMMAND,
                own,
                (EntityId(binding.talker_entity), binding.talker_unique_id),
                (own, u16::try_from(index).unwrap_or(u16::MAX)),
                self.srp.acmp_sequence,
            );
            probe.flags = AcmpFlags::default();
            self.emit_acmp(&probe, out);
        }
    }

    /// Takes in a stream frame's AVTPDU: it counts it for the input bound
    /// to its stream, and those not in the input's format apart.
    pub(crate) fn handle_stream_pdu(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Some(stream_id) = avtp_stream_id(&frame.payload) else {
            return;
        };
        if self.lite_drops_stream_frame(frame) {
            return;
        }
        let accepts_any = self.srp_fault() == Some(SrpFault::AcceptsAnyFormat);
        let stops = self.video_fault() == Some(VideoFault::StopsAfterUnlisted);
        let plays_audio = self.pics.audio.listener_channels > 0;
        let refuses_event = self.refuses_event(&frame.payload);
        let mut taken_raw = None;
        for (index, input) in self.srp.inputs.iter_mut().enumerate() {
            if input
                .binding
                .is_none_or(|binding| binding.stream_id != stream_id)
                || input.stopped
            {
                continue;
            }
            input.counters.frames_rx = input.counters.frames_rx.wrapping_add(1);
            let matches = match AafLayout::of(input.format) {
                Some(layout) => {
                    AafHeader::decode(&frame.payload).is_some_and(|header| header.matches(&layout))
                }
                None => takes_video(input.format, &frame.payload) && !refuses_event,
            };
            if !matches && !accepts_any {
                input.counters.unsupported_format =
                    input.counters.unsupported_format.wrapping_add(1);
                input.stopped = stops && input.format.is_video();
                continue;
            }
            if RawFormat::of(input.format).is_some() {
                taken_raw = Some(index);
            }
            if !input.locked {
                input.locked = true;
                input.counters.media_locked = input.counters.media_locked.wrapping_add(1);
            }
            if plays_audio
                && let Some(layout) = aaf::Layout::of(input.format)
                && let Some((_, data)) = aaf::Header::decode(&frame.payload)
            {
                let mut words = Vec::new();
                aaf::read_words(data, &layout, &mut words);
                input.played.push_back((now, words));
                while input
                    .played
                    .front()
                    .is_some_and(|(time, _)| *time + KEEP_PLAYED < now)
                {
                    input.played.pop_front();
                }
            }
        }
        if let Some(index) = taken_raw {
            self.follow_event(index, &frame.payload, out);
        }
    }
}
