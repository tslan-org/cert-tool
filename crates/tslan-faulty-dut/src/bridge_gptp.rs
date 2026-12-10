//! The simulated bridge's gPTP: a time-aware relay across its ports, the
//! `gptp` crate's `relay`, with the bridge's gPTP faults.

use ::gptp::message::Body;
use ::gptp::relay::{Config, Destination, Event, Relay, Stamp, SystemIdentity, Transmit};
use ::gptp::{ClockIdentity, Message, MessageType, PortIdentity};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, PortIndex};

use crate::bridge::{BRIDGE_PORTS, BridgeFault, FaultyBridge, TOKEN_TAG, duration};

pub use ::gptp::ETHERTYPE_GPTP as ETHERTYPE;

/// The ethertype of a VLAN tag.
const VLAN_TAG: u16 = 0x8100;

/// The relay's port number for a port of the bridge: 1 for port 0.
fn number(port: PortIndex) -> u16 {
    u16::try_from(port + 1).unwrap_or(u16::MAX)
}

/// The bridge's gPTP: the relay, and what the faults need of it.
pub struct BridgeGptp {
    relay: Relay,
    own: ClockIdentity,
    /// Time from a request's arrival to its response leaving.
    turnaround: Nanos,
    /// Exchanges of each port's own requests completed since its link came
    /// up.
    exchanges: [u32; BRIDGE_PORTS],
    /// Frames the relay queued outside a timer or a frame, as when a link
    /// came up, and the time they were queued.
    waiting: Vec<Transmit>,
    waiting_since: Option<Nanos>,
}

impl BridgeGptp {
    /// The gPTP of a bridge with base address `mac`, with its fault if
    /// it is a gPTP one.
    pub fn new(mac: MacAddress, fault: Option<BridgeFault>, software_time: bool) -> Self {
        let [a, b, c, d, e, f] = mac.0;
        let own = ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f]));
        let mut config = Config::new(own);
        // A bridge that may lead its domain, but below any grandmaster an
        // endpoint or a tester offers with a lower priority1.
        config.identity = SystemIdentity::grandmaster_capable(own, 248, 247);
        if software_time {
            config.link.neighbor_prop_delay_thresh = 10_000_000.0;
            config.link.delay_outlier = 1_000_000.0;
        }
        match fault {
            Some(BridgeFault::SlowPdelay) => config.link.log_interval = 1,
            Some(BridgeFault::IgnoresMultipleResponders) => {
                config.link.cease_after_multiple = u8::MAX;
            }
            _ => {}
        }
        let turnaround = if fault == Some(BridgeFault::LateResponse) {
            20 * MILLISECOND
        } else {
            200 * MICROSECOND
        };
        Self {
            relay: Relay::new(config, u16::try_from(BRIDGE_PORTS).unwrap_or(u16::MAX)),
            own,
            turnaround,
            exchanges: [0; BRIDGE_PORTS],
            waiting: Vec::new(),
            waiting_since: None,
        }
    }

    /// Whether the relay counts port `port` asCapable.
    pub fn as_capable(&self, port: PortIndex) -> bool {
        self.relay.as_capable(number(port))
    }

    /// The link delay port `port` measures, in nanoseconds, rounded.
    pub fn link_delay(&self, port: PortIndex) -> Option<i32> {
        self.relay
            .link(number(port))
            .map(|measurement| measurement.mean_link_delay.round() as i32)
    }

    /// The grandmaster now: the one it follows, or itself.
    pub fn grandmaster(&self) -> ClockIdentity {
        self.relay
            .grandmaster()
            .map_or(self.own, |grandmaster| grandmaster.clock)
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

impl FaultyBridge {
    /// Whether port `port` is asCapable, as the bridge reports it, faults
    /// included.
    pub(crate) fn reported_as_capable(&self, port: PortIndex) -> bool {
        let as_capable = self.gptp.as_capable(port);
        let exchanges = self.gptp.exchanges.get(port).copied().unwrap_or(0);
        match self.fault {
            Some(BridgeFault::EarlyAsCapable) => as_capable || exchanges >= 1,
            Some(BridgeFault::LateAsCapable) => as_capable && exchanges >= 6,
            Some(BridgeFault::NegativeDelayIncapable) => {
                as_capable && self.gptp.link_delay(port).is_some_and(|delay| delay >= 0)
            }
            _ => as_capable,
        }
    }

    /// Sends what the relay has to send.
    fn drain_gptp(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let mut transmits = std::mem::take(&mut self.gptp.waiting);
        self.gptp.waiting_since = None;
        while let Some(transmit) = self.gptp.relay.poll_transmit() {
            transmits.push(transmit);
        }
        for transmit in transmits {
            self.emit_gptp(transmit, 0, out);
        }
        let mut changed = false;
        while let Some(event) = self.gptp.relay.poll_event() {
            changed |= matches!(event, Event::AsCapable { .. });
        }
        if changed {
            self.update_port_status(now);
            self.drain_mrp(now, out);
        }
    }

    /// Sends one of a relay's frames from its port, its token marked with
    /// `flag` to tell the relays apart.
    pub(crate) fn emit_gptp(&self, transmit: Transmit, flag: u64, out: &mut Vec<Emission>) {
        if transmit.destination != Destination::Group || transmit.port == 0 {
            return;
        }
        let port = usize::from(transmit.port - 1);
        let message_type = transmit.frame.first().map(|first| first & 0x0f);
        let delay = match message_type {
            Some(kind) if kind == MessageType::PdelayResp as u8 => self.gptp.turnaround,
            Some(kind)
                if kind == MessageType::PdelayRespFollowUp as u8
                    || kind == MessageType::FollowUp as u8 =>
            {
                50 * MICROSECOND
            }
            _ => 10 * MICROSECOND,
        };
        let token = transmit.stamp.map(|(kind, sequence)| {
            TOKEN_TAG << 48 | flag | (port as u64) << 32 | (kind as u64) << 16 | u64::from(sequence)
        });
        let tagged = self.fault == Some(BridgeFault::TagsGptp)
            && message_type == Some(MessageType::Signaling as u8);
        let (ethertype, payload) = if tagged {
            // Priority 7, VLAN 0: a priority tag.
            let mut payload = vec![0xe0, 0x00];
            payload.extend_from_slice(&ETHERTYPE.to_be_bytes());
            payload.extend_from_slice(&transmit.frame);
            (VLAN_TAG, payload)
        } else {
            (ETHERTYPE, transmit.frame)
        };
        out.push(Emission {
            port,
            frame: Frame {
                destination: MacAddress(::gptp::DESTINATION),
                source: self.port_mac(port),
                ethertype,
                payload,
            },
            delay,
            token,
        });
    }

    pub(crate) fn handle_gptp_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self
            .gptp
            .relay
            .poll_timeout()
            .is_some_and(|due| due <= duration(now))
        {
            self.gptp.relay.handle_timeout(duration(now));
        }
        self.drain_gptp(now, out);
    }

    pub(crate) fn handle_gptp_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let Ok(message) = Message::decode(&frame.payload) else {
            return;
        };
        if self.fault == Some(BridgeFault::NoBtca)
            && port != 0
            && message.message_type() == MessageType::Announce
        {
            return;
        }
        let requesting = PortIdentity {
            clock: self.gptp.own,
            port: number(port),
        };
        let completes_exchange = matches!(
            message.body,
            Body::PdelayRespFollowUp { requesting: asked, .. } if asked == requesting
        );
        let local = self.local(now);
        self.gptp.relay.handle_frame(
            duration(now),
            number(port),
            &frame.payload,
            Stamp::local(local),
        );
        if completes_exchange && let Some(exchanges) = self.gptp.exchanges.get_mut(port) {
            *exchanges = exchanges.saturating_add(1);
        }
        self.drain_gptp(now, out);
    }

    pub(crate) fn handle_gptp_transmitted(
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
        self.gptp.relay.handle_transmit_time(
            number(port),
            message_type,
            sequence,
            Stamp::local(local),
        );
        self.drain_gptp(now, out);
    }

    pub(crate) fn set_gptp_link(&mut self, now: Nanos, port: PortIndex, up: bool) {
        self.gptp.relay.set_port(duration(now), number(port), up);
        if let Some(exchanges) = self.gptp.exchanges.get_mut(port) {
            *exchanges = 0;
        }
        let mut queued = false;
        while let Some(transmit) = self.gptp.relay.poll_transmit() {
            self.gptp.waiting.push(transmit);
            queued = true;
        }
        if queued && self.gptp.waiting_since.is_none() {
            self.gptp.waiting_since = Some(now);
        }
        // Events are read at the next drain; the port's status is set by
        // the caller.
    }
}
