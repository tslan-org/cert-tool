//! The simulated bridge's Working Clock, gPTP domain 1, on the ports its
//! PICS names (`bridge.working_clock_ports`): a second time-aware relay,
//! the `gptp` crate's working-clock relay. Its port roles are fixed by
//! configuration (externalPortConfigurationEnabled): the first of those
//! ports takes time from the Working Clock grandmaster, and the others
//! pass it on, whatever any Announce says. Its links are measured by the
//! Common Mean Link Delay Service at a Pdelay interval of 31.25 ms
//! (log -5), and it sends Sync at log -7. Its other ports carry no
//! domain 1 at all, the ports that face outside the robot
//! (`bridge.external_ports`) among them.

use core::time::Duration;

use ::gptp::relay::{Config, Relay, Role, Stamp, SystemIdentity, Transmit};
use ::gptp::{ClockIdentity, Message, MessageType};
use tslan_cert_engine::pics::Pics;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, Nanos, PortIndex};

use crate::bridge::{BRIDGE_PORTS, BridgeFault, FaultyBridge, duration};

/// The Working Clock's domainNumber.
pub const DOMAIN: u8 = 1;

/// The Common Mean Link Delay Service's majorSdoId.
const CMLDS: u8 = 2;

/// The bit that marks a transmit token as domain 1's.
pub(crate) const DOMAIN1_TOKEN: u64 = 1 << 40;

/// The relay's port number for a port of the bridge: 1 for port 0.
fn number(port: PortIndex) -> u16 {
    u16::try_from(port + 1).unwrap_or(u16::MAX)
}

/// The bridge's Working Clock relay, the ports it runs on, and what it
/// queued outside a timer or a frame.
pub struct BridgeWorkingClock {
    relay: Relay,
    ports: Vec<PortIndex>,
    waiting: Vec<Transmit>,
    waiting_since: Option<Nanos>,
}

impl BridgeWorkingClock {
    /// The Working Clock of a bridge with clock identity `own`, as its
    /// PICS configures it, or none if it relays none.
    pub fn for_pics(
        pics: &Pics,
        own: ClockIdentity,
        fault: Option<BridgeFault>,
        software_time: bool,
    ) -> Option<Self> {
        let ports: Vec<PortIndex> = pics
            .bridge
            .working_clock_ports
            .iter()
            .map(|port| usize::from(*port))
            .filter(|port| *port < BRIDGE_PORTS)
            .collect();
        if ports.is_empty() || fault == Some(BridgeFault::WorkingClockNotRelayed) {
            return None;
        }
        let mut config = Config::working_clock(own, DOMAIN);
        // A bridge passes the Working Clock on; it is never its
        // grandmaster here.
        config.identity = SystemIdentity::not_grandmaster_capable(own);
        if software_time {
            config.link.neighbor_prop_delay_thresh = 10_000_000.0;
            config.link.delay_outlier = 1_000_000.0;
        }
        match fault {
            Some(BridgeFault::WorkingClockBtca) => config.external_port_configuration = false,
            Some(BridgeFault::WorkingClockSlowSync) => config.log_sync_interval = -3,
            Some(BridgeFault::WorkingClockSlowStart) => config.link.log_interval = 0,
            _ => {}
        }
        let mut relay = Relay::new(config, u16::try_from(BRIDGE_PORTS).unwrap_or(u16::MAX));
        for (index, port) in ports.iter().enumerate() {
            let role = if index == 0 {
                Role::TimeReceiver
            } else {
                Role::TimeTransmitter
            };
            relay.set_external_role(Duration::ZERO, number(*port), role);
        }
        while relay.poll_transmit().is_some() {}
        while relay.poll_event().is_some() {}
        Some(Self {
            relay,
            ports,
            waiting: Vec::new(),
            waiting_since: None,
        })
    }

    /// Whether it runs on port `port`.
    fn runs_on(&self, port: PortIndex) -> bool {
        self.ports.contains(&port)
    }

    /// Runs domain 1 on port `port` too, as a PassivePort: what a bridge
    /// with [`BridgeFault::ExternalPortTimeReceiver`] does when a Working
    /// Clock neighbor speaks on a port that faces outside the robot.
    fn join(&mut self, now: Nanos, port: PortIndex, up: bool) {
        self.ports.push(port);
        self.relay.set_port(duration(now), number(port), up);
        self.relay
            .set_external_role(duration(now), number(port), Role::Passive);
    }

    /// Makes port `port` its TimeReceiverPort, and the port that took time
    /// before pass it on.
    fn take_time_from(&mut self, now: Nanos, port: PortIndex) {
        if self.ports.first() == Some(&port) {
            return;
        }
        if let Some(&receiver) = self.ports.first() {
            self.relay
                .set_external_role(duration(now), number(receiver), Role::TimeTransmitter);
        }
        self.ports.retain(|other| *other != port);
        self.ports.insert(0, port);
        self.relay
            .set_external_role(duration(now), number(port), Role::TimeReceiver);
    }

    /// When the relay next has something to do, or frames are waiting.
    pub fn poll_timeout(&self) -> Option<Nanos> {
        let relay = self
            .relay
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
        match (relay, self.waiting_since) {
            (Some(relay), Some(waiting)) => Some(relay.min(waiting)),
            (relay, None) => relay,
            (None, waiting) => waiting,
        }
    }
}

/// The type of a gPTP message the Working Clock relay takes: a Common
/// Mean Link Delay Service Pdelay message or a domain 1 message.
fn working_clock_message(payload: &[u8]) -> Option<MessageType> {
    let message = Message::decode(payload).ok()?;
    let message_type = message.message_type();
    let header = &message.header;
    let pdelay = matches!(
        message_type,
        MessageType::PdelayReq | MessageType::PdelayResp | MessageType::PdelayRespFollowUp
    );
    let taken = if pdelay {
        header.major_sdo_id == CMLDS
    } else {
        header.domain == DOMAIN
    };
    taken.then_some(message_type)
}

impl FaultyBridge {
    /// Sends what the Working Clock relay has to send.
    fn drain_working_clock(&mut self, out: &mut Vec<Emission>) {
        let Some(working_clock) = self.working_clock.as_mut() else {
            return;
        };
        let mut transmits = std::mem::take(&mut working_clock.waiting);
        working_clock.waiting_since = None;
        while let Some(transmit) = working_clock.relay.poll_transmit() {
            transmits.push(transmit);
        }
        while working_clock.relay.poll_event().is_some() {}
        for transmit in transmits {
            self.emit_gptp(transmit, DOMAIN1_TOKEN, out);
        }
    }

    pub(crate) fn working_clock_poll_timeout(&self) -> Option<Nanos> {
        self.working_clock
            .as_ref()
            .and_then(BridgeWorkingClock::poll_timeout)
    }

    pub(crate) fn handle_working_clock_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if let Some(working_clock) = self.working_clock.as_mut()
            && working_clock
                .relay
                .poll_timeout()
                .is_some_and(|due| due <= duration(now))
        {
            working_clock.relay.handle_timeout(duration(now));
        }
        self.drain_working_clock(out);
    }

    /// Hands a gPTP frame to the Working Clock relay, which takes the
    /// Common Mean Link Delay Service's and domain 1's messages and
    /// leaves the rest.
    pub(crate) fn handle_working_clock_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let local = self.local(now);
        let outside = self.fault == Some(BridgeFault::ExternalPortTimeReceiver)
            && u8::try_from(port)
                .is_ok_and(|number| self.pics.bridge.external_ports.contains(&number));
        let heard = if outside {
            working_clock_message(&frame.payload)
        } else {
            None
        };
        let up = self.link_up.get(port).copied().unwrap_or(false);
        let Some(working_clock) = self.working_clock.as_mut() else {
            return;
        };
        if heard.is_some() && !working_clock.runs_on(port) {
            working_clock.join(now, port, up);
        }
        if heard == Some(MessageType::Announce) {
            working_clock.take_time_from(now, port);
        }
        if !working_clock.runs_on(port) {
            return;
        }
        working_clock.relay.handle_frame(
            duration(now),
            number(port),
            &frame.payload,
            Stamp::local(local),
        );
        self.drain_working_clock(out);
    }

    /// Takes the send time of a frame of the Working Clock relay's, its
    /// token marked with [`DOMAIN1_TOKEN`].
    pub(crate) fn handle_working_clock_transmitted(
        &mut self,
        now: Nanos,
        token: u64,
        out: &mut Vec<Emission>,
    ) {
        let port = ((token >> 32) & 0xff) as usize;
        let message_type = match (token >> 16) & 0xffff {
            value if value == MessageType::PdelayReq as u64 => MessageType::PdelayReq,
            value if value == MessageType::PdelayResp as u64 => MessageType::PdelayResp,
            value if value == MessageType::Sync as u64 => MessageType::Sync,
            _ => return,
        };
        let sequence = (token & 0xffff) as u16;
        let local = self.local(now);
        if let Some(working_clock) = self.working_clock.as_mut() {
            working_clock.relay.handle_transmit_time(
                number(port),
                message_type,
                sequence,
                Stamp::local(local),
            );
        }
        self.drain_working_clock(out);
    }

    pub(crate) fn set_working_clock_link(&mut self, now: Nanos, port: PortIndex, up: bool) {
        let Some(working_clock) = self.working_clock.as_mut() else {
            return;
        };
        if !working_clock.runs_on(port) {
            return;
        }
        working_clock
            .relay
            .set_port(duration(now), number(port), up);
        let mut queued = false;
        while let Some(transmit) = working_clock.relay.poll_transmit() {
            working_clock.waiting.push(transmit);
            queued = true;
        }
        if queued && working_clock.waiting_since.is_none() {
            working_clock.waiting_since = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use ::gptp::message::Body;
    use tslan_cert_engine::bridge_peer::{Control, NeighborEvent, Neighbors};
    use tslan_cert_engine::sim::{SimConfig, SimHarness};
    use tslan_cert_engine::{Harness, MILLISECOND, SECOND};

    use super::*;
    use crate::bridge::robotics_tscf_pics;

    /// What a Working Clock neighbor saw of the bridge's domain 1 on its
    /// port: Sync intervals, the first CMLDS Pdelay_Req interval, and the
    /// grandmaster of its last Announce.
    #[derive(Default)]
    struct Seen {
        syncs: Vec<(Nanos, i8)>,
        first_pdelay_interval: Option<i8>,
        announced: Option<ClockIdentity>,
    }

    fn watch(
        harness: &mut SimHarness,
        neighbors: &mut Neighbors,
        port: PortIndex,
        seconds: i128,
    ) -> Seen {
        let mut seen = Seen::default();
        let deadline = harness.now() + seconds * SECOND;
        neighbors
            .run_until(harness, deadline, &mut |event| {
                if let NeighborEvent::Gptp {
                    port: from,
                    message,
                    time,
                } = event
                    && *from == port
                {
                    let header = &message.header;
                    match message.body {
                        Body::Sync { .. } if header.domain == DOMAIN => {
                            seen.syncs.push((*time, header.log_interval));
                        }
                        Body::PdelayReq { .. } if header.major_sdo_id == 2 => {
                            seen.first_pdelay_interval
                                .get_or_insert(header.log_interval);
                        }
                        Body::Announce(announce) if header.domain == DOMAIN => {
                            seen.announced = Some(announce.grandmaster);
                        }
                        _ => {}
                    }
                }
                Control::Continue
            })
            .unwrap();
        seen
    }

    #[test]
    fn relays_the_working_clock_with_fixed_port_roles() {
        let bridge = FaultyBridge::for_pics(&robotics_tscf_pics(), None, false);
        let mut harness = SimHarness::new(Box::new(bridge), SimConfig::default());
        let mut neighbors = Neighbors::new(&harness);
        neighbors.add_working_clock(&harness, 1, Some(246));
        neighbors.add_working_clock(&harness, 2, None);
        let grandmaster = neighbors.clock(1).unwrap();

        let seen = watch(&mut harness, &mut neighbors, 2, 10);
        assert_eq!(seen.first_pdelay_interval, Some(-5));
        assert_eq!(seen.announced, Some(grandmaster));
        let late: Vec<_> = seen.syncs.iter().skip(seen.syncs.len() / 2).collect();
        assert!(late.len() > 100, "{} Sync", late.len());
        assert!(late.iter().all(|(_, interval)| *interval == -7));
        let gaps = late.windows(2).map(|pair| pair[1].0 - pair[0].0);
        assert!(
            gaps.clone()
                .all(|gap| gap > 7 * MILLISECOND && gap < 9 * MILLISECOND)
        );
        assert_eq!(
            neighbors
                .working_clock(2)
                .unwrap()
                .grandmaster()
                .unwrap()
                .clock,
            grandmaster
        );

        // A better grandmaster beyond port 2 changes nothing: the roles are
        // fixed.
        neighbors.offer_working_clock(&harness, 2, 10);
        let seen = watch(&mut harness, &mut neighbors, 1, 5);
        assert!(seen.syncs.is_empty(), "{} Sync on port 1", seen.syncs.len());
        let seen = watch(&mut harness, &mut neighbors, 2, 5);
        assert_eq!(seen.announced, Some(grandmaster));
    }

    #[test]
    fn takes_time_from_an_external_port_only_under_its_fault() {
        let pics = robotics_tscf_pics();
        for fault in [None, Some(BridgeFault::ExternalPortTimeReceiver)] {
            let bridge = FaultyBridge::for_pics(&pics, fault.map(crate::Fault::Bridge), false);
            let mut harness = SimHarness::new(Box::new(bridge), SimConfig::default());
            let mut neighbors = Neighbors::new(&harness);
            neighbors.add_working_clock(&harness, 1, Some(246));
            neighbors.add_working_clock(&harness, 2, None);
            let grandmaster = neighbors.clock(1).unwrap();
            watch(&mut harness, &mut neighbors, 2, 4);
            neighbors.add_working_clock(&harness, 0, Some(10));
            let outsider = neighbors.clock(0).unwrap();
            let seen = watch(&mut harness, &mut neighbors, 2, 6);
            let expected = if fault.is_some() {
                outsider
            } else {
                grandmaster
            };
            assert_eq!(seen.announced, Some(expected), "{fault:?}");
        }
    }

    #[test]
    fn runs_no_working_clock_unless_its_pics_names_ports() {
        let bridge = FaultyBridge::for_pics(&crate::bridge::bridge_pics(), None, false);
        assert!(bridge.working_clock.is_none());
        let bridge = FaultyBridge::for_pics(&robotics_tscf_pics(), None, false);
        assert!(bridge.working_clock.is_some());
    }
}
