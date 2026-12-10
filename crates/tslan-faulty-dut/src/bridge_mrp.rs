//! The simulated bridge's MSRP and MVRP: the `avb-mrp` crate's `bridge`
//! on every port, with the bridge's SR class faults.

use std::collections::BTreeMap;
use std::time::Duration;

use avb_mrp::bridge::{Application, Bridge, Config, PortId, PortStatus, SrClass, Transmit};
use avb_mrp::mrpdu::{self, Message};
use avb_mrp::{msrp, mvrp};
use tslan_cert_engine::pics::{Pics, SrClass as PicsClass};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{MICROSECOND, MacAddress, Nanos, PortIndex};

use crate::bridge::{BRIDGE_PORTS, BridgeFault, FaultyBridge, duration};

pub use avb_mrp::{ETHERTYPE_MSRP, ETHERTYPE_MVRP};

/// The class ID of SR class C (IEEE 802.1Q-2022 Table 35-7).
const CLASS_C_ID: u8 = 4;

/// The NumberOfValues bits of a VectorHeader.
const NUMBER_OF_VALUES: u16 = 0x1fff;

/// The first ThreePackedEvent value that is not valid: three events of
/// at most 5 each pack into at most 215.
const INVALID_THREE_PACKED: u8 = 216;

/// The MRPDUs of `transmits` with each port's MSRP ones joined into one,
/// however long, for [`BridgeFault::OversizedMrpdu`].
fn in_one_mrpdu(transmits: Vec<Transmit>) -> Vec<Transmit> {
    let mut joined: Vec<Transmit> = Vec::new();
    for transmit in transmits {
        let earlier = joined.iter_mut().find(|earlier| {
            earlier.port == transmit.port
                && earlier.application == Application::Msrp
                && transmit.application == Application::Msrp
        });
        match earlier {
            Some(earlier) => {
                // Its messages, without its ProtocolVersion, in place of
                // the EndMark that ended the earlier one's.
                if earlier.pdu.ends_with(&[0, 0]) {
                    earlier.pdu.truncate(earlier.pdu.len() - 2);
                }
                earlier
                    .pdu
                    .extend_from_slice(transmit.pdu.get(1..).unwrap_or_default());
            }
            None => joined.push(transmit),
        }
    }
    joined
}

/// Where the message that holds an MRPDU's first invalid field starts,
/// if it has one (IEEE 802.1Q-2022, 10.8): an AttributeLength other than
/// its type's, an attribute list or a vector that runs past what holds
/// it, or a ThreePackedEvent over 215. The bridge reads an MRPDU only up
/// to there (AVB Core, §3.1). An MSRP message of a type it does not know
/// is skipped by its AttributeListLength; an MVRP one ends the reading.
pub(crate) fn first_invalid_message(pdu: &[u8], application: Application) -> Option<usize> {
    let format = match application {
        Application::Msrp => &msrp::FORMAT,
        Application::Mvrp => &mvrp::FORMAT,
    };
    let mut position = 1;
    while let (Some(&attribute_type), Some(&length)) = (pdu.get(position), pdu.get(position + 1)) {
        if attribute_type == 0 {
            // The EndMark that ends the messages.
            return None;
        }
        let message = position;
        let length = usize::from(length);
        let known = (format.first_value_length)(attribute_type);
        if known.is_some_and(|expected| expected != length) {
            return Some(message);
        }
        let (list_start, list_end) = if format.list_length {
            let Some(&[high, low]) = pdu.get(position + 2..position + 4) else {
                return Some(message);
            };
            let end = position + 4 + usize::from(u16::from_be_bytes([high, low]));
            if end > pdu.len() {
                return Some(message);
            }
            (position + 4, end)
        } else {
            (position + 2, pdu.len())
        };
        if known.is_none() {
            if !format.list_length {
                return None;
            }
            position = list_end;
            continue;
        }
        let four_packed = (format.four_packed)(attribute_type);
        let mut vector = list_start;
        while let Some(&[high, low]) = pdu.get(vector..vector + 2) {
            if vector + 2 > list_end {
                break;
            }
            vector += 2;
            let header = u16::from_be_bytes([high, low]);
            if header == 0 {
                break;
            }
            let count = usize::from(header & NUMBER_OF_VALUES);
            let events = vector + length;
            let three_packed = count.div_ceil(3);
            let end = events + three_packed + if four_packed { count.div_ceil(4) } else { 0 };
            if end > list_end {
                return Some(message);
            }
            if pdu[events..events + three_packed]
                .iter()
                .any(|packed| *packed >= INVALID_THREE_PACKED)
            {
                return Some(message);
            }
            vector = end;
        }
        position = if format.list_length { list_end } else { vector };
    }
    None
}

/// The LeaveTime of a bridge with [`BridgeFault::LongLeaveTime`].
const LONG_LEAVE_TIME: Duration = Duration::from_secs(3);

/// The bridge's MRP applications on all its ports.
pub struct BridgeMrp {
    bridge: Bridge,
    /// The link speed of every port, in Mb/s.
    link_speed: u32,
    /// How each port stood when MSRP was last told: up, and asCapable.
    statuses: BTreeMap<PortIndex, (bool, bool)>,
    /// MRPDUs to send, and since when they wait.
    waiting: Vec<Transmit>,
    waiting_since: Option<Nanos>,
    /// Leaves SR class C's Domain out of what it declares.
    hides_class_c: bool,
    /// Sends what MSRP has for a port in one MRPDU.
    oversized: bool,
    /// Takes in what follows an invalid field.
    reads_past_invalid: bool,
}

/// The bridge's MRP configuration for what its PICS claims, faults
/// included.
fn config(pics: &Pics, bridge_id: u64, fault: Option<BridgeFault>) -> Config {
    let class_c =
        pics.sr_classes.contains(&PicsClass::C) || fault == Some(BridgeFault::ClassCUnbounded);
    if !class_c {
        return Config::new(bridge_id);
    }
    let mut config = Config::robotics(bridge_id);
    for class in &mut config.classes {
        if class.domain.class_id != CLASS_C_ID {
            continue;
        }
        class.domain.priority = pics.bridge.class_c_priority;
        class.intervals_per_second = 1_000_000 / pics.bridge.class_c_interval_us.max(1);
        match fault {
            Some(BridgeFault::ClassCPriority) => class.domain.priority = 5,
            Some(BridgeFault::ClassCInterval) => class.intervals_per_second = 4000,
            _ => {}
        }
    }
    if fault == Some(BridgeFault::OverReserves) {
        // Class A may take what class C leaves of the whole link.
        for class in &mut config.classes {
            if class.domain.class_id == SrClass::A.domain.class_id {
                class.delta_bandwidth = 25;
            }
        }
    }
    config
}

/// An MRPDU with SR class C's Domain left out: what a bridge that
/// declares none sends.
fn without_class_c_domain(pdu: &[u8]) -> Vec<u8> {
    let decoded = mrpdu::decode(pdu, &msrp::FORMAT);
    let mut messages: Vec<Message> = Vec::new();
    for attribute_type in &decoded.leave_all {
        messages.push(Message {
            attribute_type: *attribute_type,
            leave_all: true,
            values: Vec::new(),
        });
    }
    for value in decoded.values {
        let hidden = value.attribute_type == msrp::attribute::DOMAIN
            && value.value.first() == Some(&CLASS_C_ID);
        if hidden {
            continue;
        }
        let entry = (value.value, value.event, value.four_packed);
        match messages
            .iter_mut()
            .find(|message| message.attribute_type == value.attribute_type)
        {
            Some(message) => message.values.push(entry),
            None => messages.push(Message {
                attribute_type: value.attribute_type,
                leave_all: false,
                values: vec![entry],
            }),
        }
    }
    mrpdu::encode(&messages, &msrp::FORMAT)
}

impl BridgeMrp {
    /// The MRP of a bridge with base address `mac`, as its PICS says,
    /// with its fault if it is an MRP one.
    pub fn new(pics: &Pics, mac: MacAddress, fault: Option<BridgeFault>) -> Self {
        let [a, b, c, d, e, f] = mac.0;
        let bridge_id = u64::from_be_bytes([0x80, 0x00, a, b, c, d, e, f]);
        let seed = u64::from_be_bytes([0, 0, a, b, c, d, e, f]);
        let hides_class_c = matches!(
            fault,
            Some(BridgeFault::ClassCUndeclared | BridgeFault::ClassCUnbounded)
        );
        let mut bridge = Bridge::new(config(pics, bridge_id, fault), seed);
        if fault == Some(BridgeFault::LongLeaveTime) {
            for port in 0..BRIDGE_PORTS {
                bridge.set_leave_time(
                    PortId(u32::try_from(port).unwrap_or(u32::MAX)),
                    LONG_LEAVE_TIME,
                );
            }
        }
        Self {
            bridge,
            link_speed: pics.bridge.link_speed_mbps,
            statuses: BTreeMap::new(),
            waiting: Vec::new(),
            waiting_since: None,
            hides_class_c,
            oversized: fault == Some(BridgeFault::OversizedMrpdu),
            reads_past_invalid: fault == Some(BridgeFault::ReadsPastInvalid),
        }
    }

    /// When MRP next has something to do, or MRPDUs are waiting.
    pub fn poll_timeout(&self) -> Option<Nanos> {
        let due = self.bridge.poll_timeout();
        let bridge =
            (due != Duration::MAX).then(|| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
        match (bridge, self.waiting_since) {
            (Some(bridge), Some(waiting)) => Some(bridge.min(waiting)),
            (bridge, None) => bridge,
            (None, waiting) => waiting,
        }
    }

    /// Tells MSRP and MVRP how each port stands: up, and asCapable. Only
    /// a change reaches them.
    pub fn set_ports(&mut self, now: Duration, statuses: &BTreeMap<PortIndex, (bool, bool)>) {
        for (port, status) in statuses {
            if self.statuses.get(port) == Some(status) {
                continue;
            }
            self.statuses.insert(*port, *status);
            let (up, as_capable) = *status;
            let port_status = if up {
                PortStatus::up(self.link_speed, as_capable)
            } else {
                PortStatus::down()
            };
            self.bridge.set_port(
                now,
                PortId(u32::try_from(*port).unwrap_or(u32::MAX)),
                port_status,
            );
        }
    }

    /// Whether port `port` is an SRP domain boundary for SR class
    /// `class_id`.
    pub fn boundary(&self, port: PortIndex, class_id: u8) -> bool {
        self.bridge
            .boundary(PortId(u32::try_from(port).unwrap_or(u32::MAX)), class_id)
    }

    /// The SR classes it runs, by class ID and priority.
    pub fn classes(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        self.bridge
            .config()
            .classes
            .iter()
            .map(|class| (class.domain.class_id, class.domain.priority))
    }

    /// Whether a talker declares a stream to `destination` on VLAN
    /// `vlan_id`, so that its frames go only where it is reserved.
    pub fn is_stream(&self, destination: MacAddress, vlan_id: u16) -> bool {
        self.bridge.talkers().any(|(_, talker, _)| {
            talker.destination.0 == destination.0 && talker.vlan_id == vlan_id
        })
    }

    /// The ports a stream to `destination` on VLAN `vlan_id` is reserved
    /// on.
    pub fn reserved_ports(&self, destination: MacAddress, vlan_id: u16) -> Vec<PortIndex> {
        self.bridge
            .reservations()
            .filter(|reservation| {
                reservation.destination.0 == destination.0 && reservation.vlan_id == vlan_id
            })
            .filter_map(|reservation| usize::try_from(reservation.port.0).ok())
            .collect()
    }
}

impl FaultyBridge {
    /// Sends the MRPDUs MSRP and MVRP have to send.
    pub(crate) fn drain_mrp(&mut self, _now: Nanos, out: &mut Vec<Emission>) {
        let mut transmits = std::mem::take(&mut self.mrp.waiting);
        self.mrp.waiting_since = None;
        while let Some(transmit) = self.mrp.bridge.poll_transmit() {
            transmits.push(transmit);
        }
        // Forwarding follows the reservations as they stand, so the
        // changes need not be kept.
        while self.mrp.bridge.poll_change().is_some() {}
        if self.mrp.oversized {
            transmits = in_one_mrpdu(transmits);
        }
        for transmit in transmits {
            let Ok(port) = usize::try_from(transmit.port.0) else {
                continue;
            };
            if port >= BRIDGE_PORTS {
                continue;
            }
            let payload = if self.mrp.hides_class_c && transmit.application == Application::Msrp {
                without_class_c_domain(&transmit.pdu)
            } else {
                transmit.pdu
            };
            self.emit_from(
                port,
                MacAddress(transmit.application.destination().0),
                transmit.application.ethertype(),
                payload,
                20 * MICROSECOND,
                None,
                out,
            );
        }
    }

    pub(crate) fn handle_mrp_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let due = self.mrp.bridge.poll_timeout();
        if due != Duration::MAX && due <= duration(now) {
            self.mrp.bridge.handle_timeout(duration(now));
        }
        self.drain_mrp(now, out);
    }

    pub(crate) fn handle_mrp_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &tslan_cert_engine::Frame,
        out: &mut Vec<Emission>,
    ) {
        let application = if frame.ethertype == ETHERTYPE_MSRP {
            Application::Msrp
        } else {
            Application::Mvrp
        };
        let cut;
        let invalid = if self.mrp.reads_past_invalid {
            None
        } else {
            first_invalid_message(&frame.payload, application)
        };
        let pdu = match invalid {
            Some(invalid) => {
                // What follows an invalid field is discarded: the messages
                // before it, then an EndMark.
                let mut valid = frame.payload[..invalid].to_vec();
                valid.extend_from_slice(&[0, 0]);
                cut = valid;
                &cut
            }
            None => &frame.payload,
        };
        self.mrp.bridge.handle_pdu(
            duration(now),
            PortId(u32::try_from(port).unwrap_or(u32::MAX)),
            application,
            pdu,
        );
        self.drain_mrp(now, out);
    }

    /// Holds what MSRP and MVRP queued outside a timer or a frame, as when
    /// a link changed, for the next timeout to send.
    pub(crate) fn hold_mrp(&mut self, now: Nanos) {
        let mut queued = false;
        while let Some(transmit) = self.mrp.bridge.poll_transmit() {
            self.mrp.waiting.push(transmit);
            queued = true;
        }
        if queued && self.mrp.waiting_since.is_none() {
            self.mrp.waiting_since = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use avb_mrp::msrp::{Domain, Event, TalkerDeclaration, attribute};
    use gptp::relay::SystemIdentity;
    use tslan_cert_engine::bridge_peer::{self, Control, NeighborEvent, Neighbors};
    use tslan_cert_engine::sim::{SimConfig, SimHarness};
    use tslan_cert_engine::{Frame, Harness, MILLISECOND, SECOND};

    use super::*;
    use crate::bridge::bridge_pics;

    const DOMAINS: [Domain; 2] = [Domain::CLASS_A, Domain::CLASS_B];

    /// A class A talker of the tester's, `index` telling it apart.
    fn talker(index: u16) -> TalkerDeclaration {
        let [high, low] = index.to_be_bytes();
        TalkerDeclaration {
            stream_id: 0x0200_5e00_0001_0000 | u64::from(index),
            destination: avb_mrp::MacAddress([0x91, 0xe0, 0xf0, 0x00, high, low]),
            vlan_id: Domain::CLASS_A.vlan_id,
            max_frame_size: 100,
            max_interval_frames: 1,
            priority: Domain::CLASS_A.priority,
            rank: true,
            accumulated_latency: 0,
            failure: None,
            event: Event::JoinIn,
        }
    }

    /// The simulated bridge with a gPTP neighbor and an endpoint's MRP on
    /// tester ports 0 and 1, the links measured and the Domains declared.
    fn bridge_with_neighbors() -> (SimHarness, Neighbors) {
        let bridge = FaultyBridge::for_pics(&bridge_pics(), None, false);
        let mut harness = SimHarness::new(Box::new(bridge), SimConfig::default());
        let mut neighbors = Neighbors::new(&harness);
        for port in 0..2 {
            let clock = neighbors.clock(port).unwrap();
            neighbors.add_gptp(
                &harness,
                port,
                SystemIdentity::not_grandmaster_capable(clock),
            );
            neighbors.add_mrp(&harness, port);
            neighbors.declare_domains(&harness, port, &DOMAINS);
        }
        let settled = harness.now() + 5 * SECOND;
        neighbors.wait_until(&mut harness, settled).unwrap();
        (harness, neighbors)
    }

    /// Runs the neighbors for `seconds`, and gives each MSRP MRPDU the
    /// bridge sent on `port`, with when it arrived.
    fn msrp_on(
        harness: &mut SimHarness,
        neighbors: &mut Neighbors,
        port: PortIndex,
        seconds: i128,
    ) -> Vec<(Nanos, Vec<u8>)> {
        let mut seen = Vec::new();
        let deadline = harness.now() + seconds * SECOND;
        neighbors
            .run_until(harness, deadline, &mut |event| {
                if let NeighborEvent::Mrpdu {
                    port: from,
                    application: bridge_peer::Application::Msrp,
                    received,
                } = event
                    && *from == port
                {
                    seen.push((received.time, received.frame.payload.clone()));
                }
                Control::Continue
            })
            .unwrap();
        seen
    }

    /// An MSRP MRPDU of two Talker Advertise messages, one vector each,
    /// the first with ThreePackedEvent `first_events`.
    fn two_talkers(
        first: &TalkerDeclaration,
        first_events: u8,
        second: &TalkerDeclaration,
    ) -> Vec<u8> {
        let messages = [first, second].map(|declaration| Message {
            attribute_type: attribute::TALKER_ADVERTISE,
            leave_all: false,
            values: vec![(msrp::talker_value(declaration), Event::JoinIn, None)],
        });
        let mut pdu = mrpdu::encode(&messages, &msrp::FORMAT);
        // Version, type, length, list length, vector header, first value.
        let events = 1 + 4 + 2 + 25;
        pdu[events] = first_events;
        pdu
    }

    #[test]
    fn finds_the_message_of_the_first_invalid_field() {
        let valid = two_talkers(&talker(1), 36, &talker(2));
        assert_eq!(first_invalid_message(&valid, Application::Msrp), None);
        let invalid = two_talkers(&talker(1), 255, &talker(2));
        assert_eq!(first_invalid_message(&invalid, Application::Msrp), Some(1));
        let mut wrong_length = valid.clone();
        wrong_length[2] = 24;
        assert_eq!(
            first_invalid_message(&wrong_length, Application::Msrp),
            Some(1)
        );
        let mut padded = valid;
        padded.resize(200, 0);
        assert_eq!(first_invalid_message(&padded, Application::Msrp), None);
    }

    /// AVB Core CORE-11, on a bridge: nothing after an invalid field is
    /// taken, so a talker declared after it is not passed on.
    #[test]
    fn discards_what_follows_an_invalid_field() {
        let (mut harness, mut neighbors) = bridge_with_neighbors();
        let (first, second) = (talker(1), talker(2));
        let frame = Frame {
            destination: MacAddress(avb_mrp::MSRP_DESTINATION.0),
            source: harness.mac(0),
            ethertype: ETHERTYPE_MSRP,
            payload: two_talkers(&first, 255, &second),
        };
        harness.send(0, &frame).unwrap();
        let deadline = harness.now() + 3 * SECOND;
        neighbors.wait_until(&mut harness, deadline).unwrap();
        assert!(neighbors.talker(1, first.stream_id).is_none());
        assert!(neighbors.talker(1, second.stream_id).is_none());

        neighbors.declare_talker(&harness, 0, &second);
        let deadline = harness.now() + 3 * SECOND;
        neighbors.wait_until(&mut harness, deadline).unwrap();
        assert!(neighbors.talker(1, second.stream_id).is_some());
    }

    /// AVB Core CORE-09, on a bridge: talker declarations that do not
    /// fit in one MRPDU are passed on in several, none over 1500 octets.
    #[test]
    fn splits_declarations_that_do_not_fit_one_mrpdu() {
        const TALKERS: u16 = 70;
        let (mut harness, mut neighbors) = bridge_with_neighbors();
        for index in 0..TALKERS {
            neighbors.declare_talker(&harness, 0, &talker(index));
        }
        let seen = msrp_on(&mut harness, &mut neighbors, 1, 4);
        let longest = seen.iter().map(|(_, pdu)| pdu.len()).max().unwrap();
        assert!(longest <= 1500, "an MRPDU of {longest} octets");
        for index in 0..TALKERS {
            let stream_id = talker(index).stream_id;
            assert!(neighbors.talker(1, stream_id).is_some(), "talker {index}");
        }
    }

    /// AVB Core CORE-10, on a bridge: a withdrawn talker is withdrawn on
    /// the other ports within 1.25 s, and a Domain withdrawn and declared
    /// again 190 ms later changes nothing.
    #[test]
    fn withdraws_a_talker_within_its_leave_time() {
        let (mut harness, mut neighbors) = bridge_with_neighbors();
        let declaration = talker(7);
        neighbors.declare_talker(&harness, 0, &declaration);
        let deadline = harness.now() + 3 * SECOND;
        neighbors.wait_until(&mut harness, deadline).unwrap();
        let before = neighbors.talker(1, declaration.stream_id).unwrap();
        assert!(before.failure.is_none());

        neighbors.withdraw_domains(&harness, 0, &[Domain::CLASS_A]);
        let deadline = harness.now() + 190 * MILLISECOND;
        neighbors.wait_until(&mut harness, deadline).unwrap();
        neighbors.declare_domains(&harness, 0, &[Domain::CLASS_A]);
        let seen = msrp_on(&mut harness, &mut neighbors, 1, 3);
        let key = declaration.stream_id.to_be_bytes();
        let changed = seen.iter().any(|(_, pdu)| {
            mrpdu::decode(pdu, &msrp::FORMAT)
                .values
                .iter()
                .any(|value| {
                    value.value.starts_with(&key)
                        && (value.event == Event::Lv
                            || value.attribute_type == attribute::TALKER_FAILED)
                })
        });
        assert!(
            !changed,
            "the Domain's quick return changed the talker on port 1"
        );
        assert_eq!(neighbors.talker(1, declaration.stream_id), Some(before));

        neighbors.withdraw_talker(&harness, 0, declaration.stream_id);
        let withdrawn = harness.now();
        let seen = msrp_on(&mut harness, &mut neighbors, 1, 3);
        let left = seen.iter().find_map(|(time, pdu)| {
            mrpdu::decode(pdu, &msrp::FORMAT)
                .values
                .iter()
                .any(|value| value.value.starts_with(&key) && value.event == Event::Lv)
                .then_some(*time)
        });
        let after = left.expect("no Leave for the talker on port 1") - withdrawn;
        assert!(after <= 1_250 * MILLISECOND, "withdrawn after {after} ns");
        assert!(neighbors.talker(1, declaration.stream_id).is_none());
    }
}
