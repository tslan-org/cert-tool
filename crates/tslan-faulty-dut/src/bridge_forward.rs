//! The simulated bridge's forwarding: a learning bridge for ordinary
//! frames, a stream's frames only out the ports MSRP reserved it on, SR
//! class priorities regenerated to 0 on SRP domain boundary ports, and
//! priority 7 policed on ingress.

use std::collections::BTreeMap;

use tslan_cert_engine::pics::Pics;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MacAddress, Nanos, PortIndex, SECOND};

use crate::bridge::{BRIDGE_PORTS, BridgeFault, FaultyBridge};

/// The ethertype of a VLAN tag.
pub const VLAN_TAG: u16 = 0x8100;

/// The time a frame spends in the bridge.
const RESIDENCE: Nanos = 5 * MICROSECOND;

/// The class ID of SR class C (IEEE 802.1Q-2022 Table 35-7).
const CLASS_C_ID: u8 = 4;

/// The priority of the safety heartbeat, which the bridge polices.
const SAFETY_PRIORITY: u8 = 7;

/// A tagged frame's priority, VLAN and the rest of its tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tag {
    priority: u8,
    drop_eligible: bool,
    vlan_id: u16,
}

impl Tag {
    /// The tag a frame carries, if it carries one.
    fn of(frame: &Frame) -> Option<Self> {
        if frame.ethertype != VLAN_TAG {
            return None;
        }
        let [high, low, ..] = frame.payload[..] else {
            return None;
        };
        let control = u16::from_be_bytes([high, low]);
        Some(Self {
            priority: (control >> 13) as u8,
            drop_eligible: control & 0x1000 != 0,
            vlan_id: control & 0x0fff,
        })
    }

    fn control(self) -> [u8; 2] {
        let control = u16::from(self.priority & 0x7) << 13
            | u16::from(self.drop_eligible) << 12
            | (self.vlan_id & 0x0fff);
        control.to_be_bytes()
    }
}

/// A token bucket of octets, refilled at a steady rate.
#[derive(Debug, Clone, Copy)]
struct Bucket {
    octets: f64,
    updated: Nanos,
}

/// What the bridge keeps to forward frames.
pub struct Forwarding {
    /// The port each source address was last heard on.
    learned: BTreeMap<MacAddress, PortIndex>,
    /// Each port's priority 7 policer.
    buckets: [Option<Bucket>; BRIDGE_PORTS],
    /// The largest priority 7 frame let in, and the policer's rate and
    /// burst, in octets.
    safety_frame_size: usize,
    safety_rate: f64,
    safety_burst: f64,
}

impl Forwarding {
    /// Forwarding with nothing learned yet, its policers from the PICS.
    pub fn new(pics: &Pics) -> Self {
        let frame_size = usize::from(pics.bridge.safety_frame_size);
        let burst_frames = pics.bridge.safety_burst_frames.max(1);
        Self {
            learned: BTreeMap::new(),
            buckets: [None; BRIDGE_PORTS],
            safety_frame_size: frame_size,
            safety_rate: f64::from(pics.bridge.safety_rate_hz) * frame_size as f64,
            safety_burst: f64::from(burst_frames) * frame_size as f64,
        }
    }

    /// A port's link went down or came up: what was learned there goes.
    pub fn set_link(&mut self, port: PortIndex, _up: bool) {
        self.learned.retain(|_, learned| *learned != port);
        if let Some(bucket) = self.buckets.get_mut(port) {
            *bucket = None;
        }
    }

    /// Whether port `port`'s policer lets a priority 7 frame of `length`
    /// octets in at `now`.
    fn admits_safety(&mut self, port: PortIndex, now: Nanos, length: usize) -> bool {
        if length > self.safety_frame_size {
            return false;
        }
        let (rate, burst) = (self.safety_rate, self.safety_burst);
        let Some(slot) = self.buckets.get_mut(port) else {
            return false;
        };
        let bucket = slot.get_or_insert(Bucket {
            octets: burst,
            updated: now,
        });
        let elapsed = (now - bucket.updated).max(0) as f64 / SECOND as f64;
        bucket.octets = (bucket.octets + elapsed * rate).min(burst);
        bucket.updated = now;
        if bucket.octets >= length as f64 {
            bucket.octets -= length as f64;
            true
        } else {
            false
        }
    }
}

/// Whether an address is one a bridge never forwards: the reserved group
/// addresses 01-80-C2-00-00-00 to 0F (IEEE 802.1Q-2022 Table 8-1).
fn reserved(destination: MacAddress) -> bool {
    let [a, b, c, d, e, f] = destination.0;
    [a, b, c, d, e] == [0x01, 0x80, 0xc2, 0x00, 0x00] && f <= 0x0f
}

fn is_group(destination: MacAddress) -> bool {
    destination.0[0] & 1 == 1
}

impl FaultyBridge {
    /// The priority a frame of priority `priority` that came in on `port`
    /// goes on at: 0 where the port is an SRP domain boundary for the SR
    /// class of that priority (IEEE 802.1Q-2022 6.9.4, Table 6-5).
    fn regenerated(&self, port: PortIndex, priority: u8) -> u8 {
        let mut priority = priority;
        let class = self
            .mrp
            .classes()
            .find(|(_, class_priority)| *class_priority == priority);
        if let Some((class_id, _)) = class {
            let kept =
                class_id == CLASS_C_ID && self.fault == Some(BridgeFault::ClassCNotRegenerated);
            if !kept && self.mrp.boundary(port, class_id) {
                priority = 0;
            }
        }
        if priority == 6 && self.fault == Some(BridgeFault::RemapsPriorities) {
            priority = 5;
        }
        priority
    }

    /// Forwards a frame that came in on `port` and is not the bridge's
    /// own.
    pub(crate) fn forward(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if reserved(frame.destination) || self.is_own(frame.destination) {
            return;
        }
        if !is_group(frame.source) {
            self.forwarding.learned.insert(frame.source, port);
        }
        let mut frame = frame.clone();
        let tag = Tag::of(&frame);
        if let Some(tag) = tag {
            if tag.priority == SAFETY_PRIORITY && self.fault != Some(BridgeFault::NoSafetyPolicing)
            {
                let length = 14 + frame.payload.len();
                if !self.forwarding.admits_safety(port, now, length) {
                    return;
                }
            }
            let priority = self.regenerated(port, tag.priority);
            if priority != tag.priority {
                let control = Tag { priority, ..tag }.control();
                frame.payload[..2].copy_from_slice(&control);
            }
        }
        let egress: Vec<PortIndex> = match tag {
            Some(tag) if self.mrp.is_stream(frame.destination, tag.vlan_id) => self
                .mrp
                .reserved_ports(frame.destination, tag.vlan_id)
                .into_iter()
                .filter(|egress| *egress != port)
                .collect(),
            _ => match self.forwarding.learned.get(&frame.destination) {
                Some(learned) if !is_group(frame.destination) => {
                    if *learned == port {
                        Vec::new()
                    } else {
                        vec![*learned]
                    }
                }
                _ => (0..BRIDGE_PORTS).filter(|egress| *egress != port).collect(),
            },
        };
        for egress in egress {
            if self.link_up.get(egress).copied().unwrap_or(false) {
                out.push(Emission {
                    port: egress,
                    frame: frame.clone(),
                    delay: RESIDENCE,
                    token: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_reads_back_as_written() {
        let tag = Tag {
            priority: 6,
            drop_eligible: false,
            vlan_id: 2,
        };
        let mut payload = tag.control().to_vec();
        payload.extend_from_slice(&[0x22, 0xf0]);
        let frame = Frame {
            destination: MacAddress([0xff; 6]),
            source: MacAddress([2, 0, 0, 0, 0, 1]),
            ethertype: VLAN_TAG,
            payload,
        };
        assert_eq!(Tag::of(&frame), Some(tag));
    }

    #[test]
    fn the_policer_lets_a_burst_in_and_then_the_rate() {
        let mut pics = Pics::default();
        pics.bridge.safety_rate_hz = 100;
        pics.bridge.safety_burst_frames = 2;
        let mut forwarding = Forwarding::new(&pics);
        let start = 1_000 * SECOND;
        let admitted = (0..10)
            .filter(|i| forwarding.admits_safety(0, start + i * MICROSECOND, 100))
            .count();
        assert_eq!(admitted, 2);
        assert!(!forwarding.admits_safety(0, start + SECOND, 200));
        assert!(forwarding.admits_safety(0, start + SECOND, 100));
    }
}
