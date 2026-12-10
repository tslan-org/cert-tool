//! The tester's side of a bridge's ports: on each tester port, as a test
//! asks, a gPTP neighbor, a Working Clock neighbor and the MSRP and MVRP
//! participants of an endpoint, all run by one loop, so that a test can
//! drive several ports of the DUT at once.
//!
//! The gPTP neighbor is the `gptp` crate's time-aware relay with one
//! port: it answers and sends Pdelay, and, given a grandmaster's
//! priority, leads its domain with Announce and Sync, as an endpoint
//! that is grandmaster does. The Working Clock neighbor is the same
//! crate's working-clock relay on gPTP domain 1, its port role fixed:
//! the Working Clock grandmaster, or a port taking time from the DUT.
//! The participants are `avb-mrp`'s, as an endpoint's are; a test
//! declares through them and reads what the DUT declares to it.

use core::time::Duration;

use avb_mrp::msrp::{self, Domain, ListenerState, TalkerDeclaration};
use avb_mrp::participant::{Participant, Registration};
use avb_mrp::{mrpdu, mvrp};
use gptp::message::MessageType;
use gptp::relay::{Config, Relay, Role, Stamp, SystemIdentity};
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message};

use crate::peer::clock_identity;
use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, Received};

pub use crate::peer::{Control, RunEnd};

/// The ethertype of a VLAN tag.
pub const VLAN_TAG: u16 = 0x8100;

/// The SR VLAN, VID 2 by default.
pub const SR_VLAN: u16 = 2;

/// The Working Clock's domainNumber.
pub const WORKING_CLOCK_DOMAIN: u8 = 1;

/// Which MRP application a participant runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Application {
    Msrp,
    Mvrp,
}

impl Application {
    /// The ethertype of its MRPDUs.
    pub fn ethertype(self) -> u16 {
        match self {
            Self::Msrp => avb_mrp::ETHERTYPE_MSRP,
            Self::Mvrp => avb_mrp::ETHERTYPE_MVRP,
        }
    }

    fn destination(self) -> MacAddress {
        match self {
            Self::Msrp => MacAddress(avb_mrp::MSRP_DESTINATION.0),
            Self::Mvrp => MacAddress(avb_mrp::MVRP_DESTINATION.0),
        }
    }
}

/// Something the neighbors saw, given to the test as it happens.
#[derive(Debug)]
pub enum NeighborEvent<'a> {
    /// A gPTP message from the DUT on `port`, untagged, and when it
    /// arrived.
    Gptp {
        port: PortIndex,
        message: &'a Message<'a>,
        time: Nanos,
    },
    /// A change in what the DUT declares to a participant on `port`.
    Registered {
        port: PortIndex,
        application: Application,
        registration: &'a Registration,
        time: Nanos,
    },
    /// An MSRP or MVRP MRPDU from the DUT on `port`, as it arrived,
    /// before the participant there takes it.
    Mrpdu {
        port: PortIndex,
        application: Application,
        received: &'a Received,
    },
    /// Any other frame from the DUT on `port`.
    Frame {
        port: PortIndex,
        received: &'a Received,
    },
}

/// The tester's side of one port.
struct Neighbor {
    mac: MacAddress,
    gptp: Option<Relay>,
    /// The Working Clock, gPTP domain 1, on its own relay.
    working_clock: Option<Relay>,
    msrp: Option<Participant>,
    mvrp: Option<Participant>,
    /// MSRPDUs heard from the DUT on this port.
    msrp_heard: u32,
    /// When the Working Clock relay last sent a Sync, and the longest
    /// time between two: how long the tester's own Sync stalled, which
    /// can make a DUT lose the clock with no fault of its own.
    last_working_clock_sync: Option<Nanos>,
    longest_working_clock_gap: Nanos,
}

/// The tester's neighbors of the DUT, one for each tester port.
pub struct Neighbors {
    ports: Vec<Neighbor>,
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(time: Duration) -> Nanos {
    i128::try_from(time.as_nanos()).unwrap_or(Nanos::MAX)
}

/// A grandmaster capable system with `priority1`, as an endpoint offers
/// itself, on the clock of tester port `port`.
pub fn grandmaster(harness: &dyn Harness, port: PortIndex, priority1: u8) -> SystemIdentity {
    SystemIdentity::grandmaster_capable(clock_identity(harness.mac(port)), priority1, 248)
}

/// A tagged frame: priority `priority` on VLAN `vlan_id`, carrying
/// `ethertype` and `data`.
pub fn tagged_frame(
    destination: MacAddress,
    source: MacAddress,
    priority: u8,
    vlan_id: u16,
    ethertype: u16,
    data: &[u8],
) -> Frame {
    let control = u16::from(priority & 0x7) << 13 | (vlan_id & 0x0fff);
    let mut payload = control.to_be_bytes().to_vec();
    payload.extend_from_slice(&ethertype.to_be_bytes());
    payload.extend_from_slice(data);
    Frame {
        destination,
        source,
        ethertype: VLAN_TAG,
        payload,
    }
}

/// A frame's VLAN tag, if it has one: its priority, VLAN and the
/// ethertype it carries.
pub fn tag_of(frame: &Frame) -> Option<(u8, u16, u16)> {
    if frame.ethertype != VLAN_TAG {
        return None;
    }
    let [high, low, inner_high, inner_low, ..] = frame.payload[..] else {
        return None;
    };
    let control = u16::from_be_bytes([high, low]);
    Some((
        (control >> 13) as u8,
        control & 0x0fff,
        u16::from_be_bytes([inner_high, inner_low]),
    ))
}

impl Neighbors {
    /// No neighbor on any port yet: frames from the DUT reach the test
    /// alone.
    pub fn new(harness: &dyn Harness) -> Self {
        let ports = (0..harness.port_count())
            .map(|port| Neighbor {
                mac: harness.mac(port),
                gptp: None,
                working_clock: None,
                msrp: None,
                mvrp: None,
                msrp_heard: 0,
                last_working_clock_sync: None,
                longest_working_clock_gap: 0,
            })
            .collect();
        Self { ports }
    }

    /// Runs a gPTP neighbor on `port` from now, ranked as `identity`:
    /// [`SystemIdentity::not_grandmaster_capable`] for one that never
    /// leads, or [`grandmaster`] for one that may.
    pub fn add_gptp(&mut self, harness: &dyn Harness, port: PortIndex, identity: SystemIdentity) {
        let Some(neighbor) = self.ports.get_mut(port) else {
            return;
        };
        let mut config = Config::new(clock_identity(neighbor.mac));
        config.identity = identity;
        // The neighbor is the tester's: it takes any link a DUT might be
        // on as good enough to lead or follow on, software time stamps
        // and their scatter included, so that the test, not the tester,
        // judges the DUT.
        config.link.neighbor_prop_delay_thresh = 10_000_000.0;
        config.link.delay_outlier = 1_000_000.0;
        let mut relay = Relay::new(config, 1);
        relay.set_port(duration(harness.now()), 1, true);
        neighbor.gptp = Some(relay);
    }

    /// Runs a Working Clock (gPTP domain 1) neighbor on `port` from now,
    /// its port role fixed: with `priority1`, the Working Clock
    /// grandmaster, passing its time to the DUT; with none, taking time
    /// from the DUT. Its link is measured by the Common Mean Link Delay
    /// Service.
    pub fn add_working_clock(
        &mut self,
        harness: &dyn Harness,
        port: PortIndex,
        priority1: Option<u8>,
    ) {
        let now = duration(harness.now());
        let Some(neighbor) = self.ports.get_mut(port) else {
            return;
        };
        let clock = clock_identity(neighbor.mac);
        let mut config = Config::working_clock(clock, WORKING_CLOCK_DOMAIN);
        config.link.neighbor_prop_delay_thresh = 10_000_000.0;
        config.link.delay_outlier = 1_000_000.0;
        let role = match priority1 {
            Some(priority1) => {
                config.identity = SystemIdentity::grandmaster_capable(clock, priority1, 248);
                Role::TimeTransmitter
            }
            None => {
                config.identity = SystemIdentity::not_grandmaster_capable(clock);
                Role::TimeReceiver
            }
        };
        let mut relay = Relay::new(config, 1);
        relay.set_external_role(now, 1, role);
        relay.set_port(now, 1, true);
        neighbor.working_clock = Some(relay);
    }

    /// A port's Working Clock neighbor, to read or change.
    pub fn working_clock(&mut self, port: PortIndex) -> Option<&mut Relay> {
        self.ports.get_mut(port)?.working_clock.as_mut()
    }

    /// Makes the Working Clock neighbor on `port` offer itself as
    /// grandmaster with `priority1`, sending Announce and Sync to the DUT,
    /// as a port's neighbor would if roles were not fixed.
    pub fn offer_working_clock(&mut self, harness: &dyn Harness, port: PortIndex, priority1: u8) {
        let now = duration(harness.now());
        if let Some(relay) = self.working_clock(port) {
            let clock = relay.identity().clock;
            relay.set_identity(
                now,
                SystemIdentity::grandmaster_capable(clock, priority1, 248),
            );
            relay.set_external_role(now, 1, Role::TimeTransmitter);
        }
    }

    /// A port's gPTP neighbor, to read or change.
    pub fn gptp(&mut self, port: PortIndex) -> Option<&mut Relay> {
        self.ports.get_mut(port)?.gptp.as_mut()
    }

    /// Changes how `port`'s gPTP neighbor ranks, as when it is made a
    /// better grandmaster.
    pub fn set_gptp_identity(
        &mut self,
        harness: &dyn Harness,
        port: PortIndex,
        identity: SystemIdentity,
    ) {
        if let Some(relay) = self.gptp(port) {
            relay.set_identity(duration(harness.now()), identity);
        }
    }

    /// Runs an endpoint's MSRP and MVRP participants on `port` from now.
    pub fn add_mrp(&mut self, harness: &dyn Harness, port: PortIndex) {
        let now = duration(harness.now());
        let Some(neighbor) = self.ports.get_mut(port) else {
            return;
        };
        let [a, b, c, d, e, f] = neighbor.mac.0;
        let seed = u64::from_be_bytes([0, 0, a, b, c, d, e, f]);
        neighbor.msrp = Some(Participant::new(msrp::FORMAT, now, seed).with_twins(msrp::twin));
        neighbor.mvrp = Some(Participant::new(mvrp::FORMAT, now, seed.rotate_left(17)));
    }

    fn msrp(&mut self, port: PortIndex) -> Option<&mut Participant> {
        self.ports.get_mut(port)?.msrp.as_mut()
    }

    /// Withdraws SR class domains on `port`.
    pub fn withdraw_domains(&mut self, harness: &dyn Harness, port: PortIndex, domains: &[Domain]) {
        let now = duration(harness.now());
        if let Some(participant) = self.msrp(port) {
            for domain in domains {
                participant.withdraw(now, msrp::attribute::DOMAIN, &domain.value());
            }
        }
    }

    /// Declares SR class domains on `port`.
    pub fn declare_domains(&mut self, harness: &dyn Harness, port: PortIndex, domains: &[Domain]) {
        let now = duration(harness.now());
        if let Some(participant) = self.msrp(port) {
            for domain in domains {
                participant.declare(now, msrp::attribute::DOMAIN, domain.value(), None);
            }
        }
    }

    /// Declares VLAN `vlan_id` on `port` through MVRP.
    pub fn declare_vlan(&mut self, harness: &dyn Harness, port: PortIndex, vlan_id: u16) {
        let now = duration(harness.now());
        if let Some(participant) = self
            .ports
            .get_mut(port)
            .and_then(|neighbor| neighbor.mvrp.as_mut())
        {
            participant.declare(now, mvrp::VID, mvrp::value(vlan_id), None);
        }
    }

    /// Declares a talker on `port`: Talker Advertise, or Talker Failed
    /// when the declaration says why.
    pub fn declare_talker(
        &mut self,
        harness: &dyn Harness,
        port: PortIndex,
        declaration: &TalkerDeclaration,
    ) {
        let now = duration(harness.now());
        let attribute_type = if declaration.failure.is_some() {
            msrp::attribute::TALKER_FAILED
        } else {
            msrp::attribute::TALKER_ADVERTISE
        };
        if let Some(participant) = self.msrp(port) {
            participant.declare(now, attribute_type, msrp::talker_value(declaration), None);
        }
    }

    /// Withdraws the talker of `stream_id` on `port`.
    pub fn withdraw_talker(&mut self, harness: &dyn Harness, port: PortIndex, stream_id: u64) {
        let now = duration(harness.now());
        if let Some(participant) = self.msrp(port) {
            let key = stream_id.to_be_bytes();
            participant.withdraw(now, msrp::attribute::TALKER_ADVERTISE, &key);
            participant.withdraw(now, msrp::attribute::TALKER_FAILED, &key);
        }
    }

    /// Declares a listener of `stream_id` on `port`, in `state`.
    pub fn declare_listener(
        &mut self,
        harness: &dyn Harness,
        port: PortIndex,
        stream_id: u64,
        state: ListenerState,
    ) {
        let now = duration(harness.now());
        if let Some(participant) = self.msrp(port) {
            participant.declare(
                now,
                msrp::attribute::LISTENER,
                stream_id.to_be_bytes().to_vec(),
                Some(state.number()),
            );
        }
    }

    /// Withdraws the listener of `stream_id` on `port`.
    pub fn withdraw_listener(&mut self, harness: &dyn Harness, port: PortIndex, stream_id: u64) {
        let now = duration(harness.now());
        if let Some(participant) = self.msrp(port) {
            participant.withdraw(now, msrp::attribute::LISTENER, &stream_id.to_be_bytes());
        }
    }

    /// Whether the tester has heard MSRP from the DUT on `port`, with
    /// participants there: without it, what the DUT declares cannot be
    /// seen.
    pub fn heard_msrp(&self, port: PortIndex) -> bool {
        self.ports
            .get(port)
            .is_some_and(|neighbor| neighbor.msrp_heard > 0)
    }

    /// The SR class domains the DUT declares on `port`.
    pub fn domains(&self, port: PortIndex) -> Vec<Domain> {
        self.registered(port)
            .into_iter()
            .filter(|(attribute_type, ..)| *attribute_type == msrp::attribute::DOMAIN)
            .filter_map(|(_, value, _)| Domain::decode(&value))
            .collect()
    }

    /// The talker the DUT declares on `port` for `stream_id`, if any.
    pub fn talker(&self, port: PortIndex, stream_id: u64) -> Option<TalkerDeclaration> {
        self.registered(port)
            .into_iter()
            .filter_map(|(attribute_type, value, _)| {
                msrp::decode_talker(attribute_type, &value, mrpdu::Event::JoinIn)
            })
            .find(|talker| talker.stream_id == stream_id)
    }

    /// The listener state the DUT declares on `port` for `stream_id`, if
    /// any.
    pub fn listener(&self, port: PortIndex, stream_id: u64) -> Option<ListenerState> {
        self.registered(port)
            .into_iter()
            .find(|(attribute_type, value, _)| {
                *attribute_type == msrp::attribute::LISTENER
                    && value.get(..8) == Some(&stream_id.to_be_bytes()[..])
            })
            .map(|(_, _, four_packed)| ListenerState::from_number(four_packed.unwrap_or(0)))
    }

    /// What the DUT declares to the MSRP participant on `port`: each
    /// attribute's type, value and four-packed event.
    fn registered(&self, port: PortIndex) -> Vec<(u8, Vec<u8>, Option<u8>)> {
        self.ports
            .get(port)
            .and_then(|neighbor| neighbor.msrp.as_ref())
            .map(|participant| {
                participant
                    .registered()
                    .map(|(attribute_type, value, four_packed)| {
                        (attribute_type, value.to_vec(), four_packed)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// When the neighbors are next due to act.
    fn next_due(&self) -> Option<Nanos> {
        self.ports
            .iter()
            .flat_map(|neighbor| {
                [
                    neighbor.gptp.as_ref().and_then(Relay::poll_timeout),
                    neighbor
                        .working_clock
                        .as_ref()
                        .and_then(Relay::poll_timeout),
                    neighbor.msrp.as_ref().map(Participant::poll_timeout),
                    neighbor.mvrp.as_ref().map(Participant::poll_timeout),
                ]
            })
            .flatten()
            .filter(|due| *due != Duration::MAX)
            .map(nanos)
            .min()
    }

    /// Runs the neighbors' timers due by now.
    fn run_timers(&mut self, now: Nanos) {
        let now = duration(now);
        for neighbor in &mut self.ports {
            for relay in [neighbor.gptp.as_mut(), neighbor.working_clock.as_mut()]
                .into_iter()
                .flatten()
            {
                if relay.poll_timeout().is_some_and(|due| due <= now) {
                    relay.handle_timeout(now);
                }
            }
            for participant in [neighbor.msrp.as_mut(), neighbor.mvrp.as_mut()]
                .into_iter()
                .flatten()
            {
                if participant.poll_timeout() <= now {
                    participant.handle_timeout(now);
                }
            }
        }
    }

    /// Sends what the neighbors have to send, and gives the test the
    /// registration changes.
    fn flush(
        &mut self,
        harness: &mut dyn Harness,
        observer: &mut dyn FnMut(&NeighborEvent) -> Control,
    ) -> Result<Control, HarnessError> {
        let mut control = Control::Continue;
        for (port, neighbor) in self.ports.iter_mut().enumerate() {
            for (is_working_clock, relay) in [
                (false, neighbor.gptp.as_mut()),
                (true, neighbor.working_clock.as_mut()),
            ] {
                let Some(relay) = relay else {
                    continue;
                };
                while let Some(transmit) = relay.poll_transmit() {
                    let frame = Frame {
                        destination: MacAddress(gptp::DESTINATION),
                        source: neighbor.mac,
                        ethertype: ETHERTYPE_GPTP,
                        payload: transmit.frame,
                    };
                    let sent = harness.send(port, &frame)?;
                    if let Some((message_type, sequence)) = transmit.stamp {
                        relay.handle_transmit_time(1, message_type, sequence, Stamp::local(sent));
                        if is_working_clock && message_type == MessageType::Sync {
                            if let Some(last) = neighbor.last_working_clock_sync {
                                neighbor.longest_working_clock_gap =
                                    neighbor.longest_working_clock_gap.max(sent - last);
                            }
                            neighbor.last_working_clock_sync = Some(sent);
                        }
                    }
                }
                while relay.poll_event().is_some() {}
            }
            for (application, participant) in [
                (Application::Msrp, neighbor.msrp.as_mut()),
                (Application::Mvrp, neighbor.mvrp.as_mut()),
            ] {
                let Some(participant) = participant else {
                    continue;
                };
                while let Some(pdu) = participant.poll_transmit() {
                    let frame = Frame {
                        destination: application.destination(),
                        source: neighbor.mac,
                        ethertype: application.ethertype(),
                        payload: pdu,
                    };
                    harness.send(port, &frame)?;
                }
                while let Some(registration) = participant.poll_event() {
                    let event = NeighborEvent::Registered {
                        port,
                        application,
                        registration: &registration,
                        time: harness.now(),
                    };
                    if observer(&event) == Control::Stop {
                        control = Control::Stop;
                    }
                }
            }
        }
        Ok(control)
    }

    /// Hands a frame from the DUT to the neighbor on its port, and to the
    /// test.
    fn take(
        &mut self,
        now: Nanos,
        port: PortIndex,
        received: &Received,
        observer: &mut dyn FnMut(&NeighborEvent) -> Control,
    ) -> Control {
        let Some(neighbor) = self.ports.get_mut(port) else {
            return Control::Continue;
        };
        let frame = &received.frame;
        if frame.ethertype == ETHERTYPE_GPTP
            && let Ok(message) = Message::decode(&frame.payload)
        {
            let control = observer(&NeighborEvent::Gptp {
                port,
                message: &message,
                time: received.time,
            });
            for relay in [neighbor.gptp.as_mut(), neighbor.working_clock.as_mut()]
                .into_iter()
                .flatten()
            {
                relay.handle_frame(
                    duration(now),
                    1,
                    &frame.payload,
                    Stamp::local(received.time),
                );
            }
            return control;
        }
        if frame.ethertype == avb_mrp::ETHERTYPE_MSRP {
            neighbor.msrp_heard = neighbor.msrp_heard.saturating_add(1);
        }
        let (application, participant) = match frame.ethertype {
            avb_mrp::ETHERTYPE_MSRP => (Application::Msrp, neighbor.msrp.as_mut()),
            avb_mrp::ETHERTYPE_MVRP => (Application::Mvrp, neighbor.mvrp.as_mut()),
            _ => (Application::Msrp, None),
        };
        if let Some(participant) = participant {
            let control = observer(&NeighborEvent::Mrpdu {
                port,
                application,
                received,
            });
            participant.handle_pdu(duration(now), &frame.payload);
            return control;
        }
        observer(&NeighborEvent::Frame { port, received })
    }

    /// Runs the neighbors until `deadline`, or until `observer` says stop,
    /// handing it each event as it happens.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&NeighborEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            let now = harness.now();
            self.run_timers(now);
            if self.flush(harness, observer)? == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let wake = self
                .next_due()
                .map_or(deadline, |due| due.clamp(now + 1, deadline));
            let Some((port, received)) = harness.receive(wake)? else {
                continue;
            };
            let now = harness.now();
            if self.take(now, port, &received, observer) == Control::Stop {
                self.flush(harness, &mut |_| Control::Continue)?;
                return Ok(RunEnd::Stopped);
            }
        }
    }

    /// Lets time pass until `deadline`, the neighbors running.
    pub fn wait_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
    ) -> Result<(), HarnessError> {
        self.run_until(harness, deadline, &mut |_| Control::Continue)
            .map(|_| ())
    }

    /// The longest time between two Working Clock Syncs the tester sent
    /// on `port` since the last [`Neighbors::clear_working_clock_gap`]:
    /// over the DUT's receipt timeout, a DUT may lose the clock because
    /// the tester stalled, as a loaded computer can.
    pub fn longest_working_clock_gap(&self, port: PortIndex) -> Nanos {
        self.ports
            .get(port)
            .map_or(0, |neighbor| neighbor.longest_working_clock_gap)
    }

    /// Starts [`Neighbors::longest_working_clock_gap`] again on every port.
    pub fn clear_working_clock_gap(&mut self) {
        for neighbor in &mut self.ports {
            neighbor.last_working_clock_sync = None;
            neighbor.longest_working_clock_gap = 0;
        }
    }

    /// The clock identity of the neighbor on `port`.
    pub fn clock(&self, port: PortIndex) -> Option<ClockIdentity> {
        self.ports
            .get(port)
            .map(|neighbor| clock_identity(neighbor.mac))
    }
}
