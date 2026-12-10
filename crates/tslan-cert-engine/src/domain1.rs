//! The Working Clock, gPTP domain 1 (AVB Core Profile §2.4), on the
//! tester's side, with domain 0 beside it on the same port.
//!
//! - [`WorkingClockPeer`]: domain 1 on one tester port, built on the
//!   `gptp` crate's relay with each port's role configured
//!   (externalPortConfigurationEnabled) and its links measured by the
//!   Common Mean Link Delay Service (CMLDS). As
//!   [`WorkingClockRole::Grandmaster`] it is the Working Clock grandmaster,
//!   sending Sync and Follow_Up at log -7, -6 or another interval, on a
//!   time the test can step or speed up, with gaps and implausible Syncs
//!   on request ([`WorkingClockFaults`]). As
//!   [`WorkingClockRole::Neighbor`] it takes the DUT's domain 1 Syncs and
//!   gives the test the DUT's Working Clock time at each one.
//! - [`TimePeer`]: everything gPTP on one tester port, run together: the
//!   domain 0 Pdelay neighbor ([`GptpPeer`]), the tester as domain 0's
//!   grandmaster if the test wants one ([`Domain0Grandmaster`], which it
//!   can step, speed up or replace for CORE-26), and the Working Clock.
//!   It also reads the DUT's Working Clock status through ATDECC while the
//!   clock keeps running ([`TimePeer::status`]).

use core::time::Duration;

use gptp::link::CMLDS;
use gptp::message::{Announce, Body, Flags, Header};
use gptp::relay::{Config, Relay, Role, Stamp, SystemIdentity, TimeBase};
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message, MessageType, PortIdentity, Timestamp, Tlv};

use crate::atdecc::{Atdecc, AtdeccError, ETHERTYPE as ATDECC_ETHERTYPE};
use crate::domain1_status::{WorkingClockStatus, decode_response, encode_command};
use crate::gptp_grandmaster::{Domain0Grandmaster, Sent};
use crate::peer::{Control, GptpPeer, PeerEvent, RunEnd, clock_identity};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

/// The Working Clock's domainNumber.
pub const DOMAIN: u8 = 1;

/// log2 of the seconds between Working Clock Syncs that every device
/// supports, the faster first: 7.8125 ms and 15.625 ms.
pub const LOG_SYNC_INTERVALS: [i8; 2] = [-7, -6];

/// The fast start Pdelay interval of a port that carries domain 1: log2
/// of 31.25 ms.
pub const FAST_START_LOG_PDELAY_INTERVAL: i8 = -5;

/// The priority1 the tester announces as the Working Clock grandmaster:
/// better than the 248 of an endpoint, so a DUT that wrongly runs the BTCA
/// in domain 1 still follows it.
pub const GRANDMASTER_PRIORITY1: u8 = 246;

/// The Working Clock time the tester's grandmaster starts at: arbitrary,
/// as the Working Clock's timescale is.
const START: Nanos = 5_000 * SECOND;

/// How long the DUT has to answer the status query, and how many times it
/// is sent, as for AEM commands.
const COMMAND_WAIT: Nanos = 250 * MILLISECOND;
const COMMAND_TRIES: u32 = 2;

/// The control field of Announce.
const ANNOUNCE_CONTROL: u8 = 5;

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(due: Duration) -> Nanos {
    i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX)
}

fn encode(message: &Message) -> Option<Vec<u8>> {
    let mut payload = vec![0; message.encoded_len()];
    let length = message.encode(&mut payload).ok()?;
    payload.truncate(length);
    Some(payload)
}

/// Whether a gPTP message belongs to domain 1's side of a port: the
/// Common Mean Link Delay Service's Pdelay, or a message of domain 1.
pub fn is_domain1(message: &Message) -> bool {
    match message.message_type() {
        MessageType::PdelayReq | MessageType::PdelayResp | MessageType::PdelayRespFollowUp => {
            message.header.major_sdo_id == CMLDS
        }
        _ => message.header.domain == DOMAIN,
    }
}

/// The tester's part in the Working Clock on its port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkingClockRole {
    /// The Working Clock grandmaster: its port a TimeTransmitterPort.
    Grandmaster,
    /// A neighbor that takes the DUT's time: its port a TimeReceiverPort.
    Neighbor,
}

/// How the tester's Working Clock departs from the profile, one knob each.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WorkingClockFaults {
    /// Sends no Sync, nor its Follow_Up, before this time: a gap.
    pub hold_syncs_until: Option<Nanos>,
    /// Sends no domain 1 Announce of its own.
    pub no_announce: bool,
    /// Added to the time the next Follow_Up carries, once: an implausible
    /// Sync when it is over 5 µs.
    pub next_time_offset: Nanos,
    /// Added to the rate the next Follow_Up carries, once, in parts per
    /// million: an implausible Sync when it is over 200 ppm.
    pub next_rate_offset_ppm: f64,
    /// Announces this grandmaster in domain 1 instead, priority1 and
    /// clock, once a second, whatever its role: to tempt a DUT that wrongly
    /// runs the BTCA in domain 1.
    pub announce_as: Option<(u8, ClockIdentity)>,
}

/// Something the Working Clock did or saw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WorkingClockEvent {
    /// The tester's Sync left at `time`, and its Follow_Up says the
    /// Working Clock read `origin` then (as sent, faults included).
    Sync {
        sequence: u16,
        time: Nanos,
        origin: Nanos,
    },
    /// The tester answered one of the DUT's CMLDS Pdelay_Req whole.
    Exchange { sequence: u16, time: Nanos },
    /// The DUT's Working Clock time at the arrival of its Sync, `arrival`
    /// on the tester's clock, and its rate over the tester's clock.
    Sample {
        sequence: u16,
        arrival: Nanos,
        time: Nanos,
        rate: f64,
    },
}

/// Domain 1 on one tester port.
pub struct WorkingClockPeer {
    port: PortIndex,
    mac: MacAddress,
    own: PortIdentity,
    role: WorkingClockRole,
    relay: Relay,
    /// The grandmaster's time base, on the tester's clock.
    time_base: TimeBase,
    /// log2 of the Sync interval the relay runs at, and of the one sent.
    base_log_sync_interval: i8,
    log_sync_interval: i8,
    /// Syncs the relay made, of which every so many are sent.
    syncs_made: u64,
    /// How it departs from the profile, set by the test.
    pub faults: WorkingClockFaults,
    next_own_announce: Option<Nanos>,
    own_announce_sequence: u16,
    /// The DUT's last Sync's arrival whose sample was given.
    last_sample: Option<Nanos>,
    /// The tester's last Sync sent, waiting for its Follow_Up.
    pending_sync: Option<(u16, Nanos)>,
}

impl WorkingClockPeer {
    /// Domain 1 on `port` in `role`, sending Sync at `log_sync_interval`
    /// as grandmaster, its link enabled from now.
    pub fn new(
        harness: &dyn Harness,
        port: PortIndex,
        role: WorkingClockRole,
        log_sync_interval: i8,
    ) -> Self {
        let mac = harness.mac(port);
        let clock = clock_identity(mac);
        let base_log_sync_interval = log_sync_interval.min(LOG_SYNC_INTERVALS[0]);
        let mut config = Config::working_clock(clock, DOMAIN);
        config.identity = SystemIdentity::grandmaster_capable(clock, GRANDMASTER_PRIORITY1, 248);
        config.log_sync_interval = base_log_sync_interval;
        config.log_announce_interval = 0;
        config.link.log_interval = FAST_START_LOG_PDELAY_INTERVAL;
        // The tester takes any link the DUT can run on, a virtual one on
        // software time stamps too, which scatter by tens of microseconds;
        // the tests judge the DUT's timing, and say when the link is too
        // coarse to (see [`precise_link`]).
        config.link.neighbor_prop_delay_thresh = 10_000_000.0;
        config.link.delay_outlier = 1_000_000.0;
        config.link.plausible_rate = 0.02;
        let now = harness.now();
        let time_base = TimeBase {
            local: now,
            time: START,
            rate: 1.0,
        };
        let mut relay = Relay::new(config, 1);
        relay.set_time_base(time_base);
        let external = match role {
            WorkingClockRole::Grandmaster => Role::TimeTransmitter,
            WorkingClockRole::Neighbor => Role::TimeReceiver,
        };
        relay.set_external_role(duration(now), 1, external);
        relay.set_port(duration(now), 1, true);
        Self {
            port,
            mac,
            own: PortIdentity { clock, port: 1 },
            role,
            relay,
            time_base,
            base_log_sync_interval,
            log_sync_interval,
            syncs_made: 0,
            faults: WorkingClockFaults::default(),
            next_own_announce: Some(now),
            own_announce_sequence: 0,
            last_sample: None,
            pending_sync: None,
        }
    }

    /// The tester port it runs on.
    pub fn port(&self) -> PortIndex {
        self.port
    }

    /// Its part in the Working Clock.
    pub fn role(&self) -> WorkingClockRole {
        self.role
    }

    /// The tester's clock identity in domain 1.
    pub fn identity(&self) -> PortIdentity {
        self.own
    }

    /// log2 of the interval it sends Sync at as grandmaster.
    pub fn log_sync_interval(&self) -> i8 {
        self.log_sync_interval
    }

    /// Sends Sync at another interval from now: every Sync of the relay's
    /// at its own interval, or every second or fourth, with the interval
    /// said in the header to match. Shorter than the relay's own is not
    /// possible.
    pub fn set_log_sync_interval(&mut self, log_sync_interval: i8) {
        self.log_sync_interval = log_sync_interval.max(self.base_log_sync_interval);
    }

    /// From `now`, announces `grandmaster` (priority1 and clock) once a
    /// second in place of its own Announce, or with `None` goes back to its
    /// own (see [`WorkingClockFaults::announce_as`]).
    pub fn announce_as(&mut self, now: Nanos, grandmaster: Option<(u8, ClockIdentity)>) {
        self.faults.announce_as = grandmaster;
        self.next_own_announce = Some(now);
    }

    /// Whether the port is asCapable in domain 1, by CMLDS.
    pub fn as_capable(&self) -> bool {
        self.relay.as_capable(1)
    }

    /// The grandmaster's Working Clock time when the tester's clock reads
    /// `local`: its own as grandmaster, the DUT's as neighbor, once known.
    pub fn time(&self, local: Nanos) -> Option<Nanos> {
        match self.role {
            WorkingClockRole::Grandmaster => Some(self.time_base.at(local)),
            WorkingClockRole::Neighbor => self.relay.grandmaster_time(local),
        }
    }

    /// The domain 1 grandmaster the DUT's Announce names, as neighbor.
    pub fn grandmaster(&self) -> Option<SystemIdentity> {
        self.relay.grandmaster()
    }

    /// The link delay CMLDS measured, in nanoseconds.
    pub fn link_delay(&self) -> Option<f64> {
        self.relay.link(1).map(|measured| measured.mean_link_delay)
    }

    fn set_time_base(&mut self, time_base: TimeBase) {
        self.time_base = time_base;
        self.relay.set_time_base(time_base);
    }

    /// Steps the grandmaster's time by `by` at `now`.
    pub fn step(&mut self, now: Nanos, by: Nanos) {
        let time_base = TimeBase {
            local: now,
            time: self.time_base.at(now) + by,
            rate: self.time_base.rate,
        };
        self.set_time_base(time_base);
    }

    /// From `now`, runs the grandmaster `ppm` parts per million faster than
    /// the tester's clock.
    pub fn set_rate(&mut self, now: Nanos, ppm: f64) {
        let time_base = TimeBase {
            local: now,
            time: self.time_base.at(now),
            rate: 1.0 + ppm * 1e-6,
        };
        self.set_time_base(time_base);
    }

    /// The link came up (`true`) or went down at `now`.
    pub fn set_link(&mut self, now: Nanos, up: bool) {
        self.relay.set_port(duration(now), 1, up);
        self.last_sample = None;
        if up {
            self.next_own_announce = Some(now);
        }
    }

    /// When it next has something to do.
    pub fn next_due(&self) -> Option<Nanos> {
        let relay = self.relay.poll_timeout().map(nanos);
        let announce = self
            .next_own_announce
            .filter(|_| self.faults.announce_as.is_some());
        match (relay, announce) {
            (Some(relay), Some(announce)) => Some(relay.min(announce)),
            (relay, None) => relay,
            (None, announce) => announce,
        }
    }

    /// Runs what is due at the harness's time, and sends what it makes.
    pub fn handle_timeout(
        &mut self,
        harness: &mut dyn Harness,
        events: &mut Vec<WorkingClockEvent>,
    ) -> Result<(), HarnessError> {
        let now = harness.now();
        if self
            .relay
            .poll_timeout()
            .is_some_and(|due| nanos(due) <= now)
        {
            self.relay.handle_timeout(duration(now));
        }
        if let Some((priority1, grandmaster)) = self.faults.announce_as
            && self.next_own_announce.is_some_and(|due| due <= now)
        {
            self.next_own_announce = Some(now + SECOND);
            self.send_own_announce(harness, priority1, grandmaster)?;
        }
        self.flush(harness, events)
    }

    /// Takes a domain 1 frame from the DUT (see [`is_domain1`]).
    pub fn take_received(
        &mut self,
        harness: &mut dyn Harness,
        received: &Received,
        events: &mut Vec<WorkingClockEvent>,
    ) -> Result<(), HarnessError> {
        let now = harness.now();
        let follow_up = Message::decode(&received.frame.payload)
            .ok()
            .filter(|message| message.message_type() == MessageType::FollowUp)
            .map(|message| message.header.sequence_id);
        self.relay.handle_frame(
            duration(now),
            1,
            &received.frame.payload,
            Stamp::local(received.time),
        );
        if self.role == WorkingClockRole::Neighbor
            && let Some(sequence) = follow_up
            && let Some((arrival, time, rate)) = self.relay.time_line()
            && self.last_sample != Some(arrival)
        {
            self.last_sample = Some(arrival);
            events.push(WorkingClockEvent::Sample {
                sequence,
                arrival,
                time,
                rate,
            });
        }
        self.flush(harness, events)
    }

    fn send(&self, harness: &mut dyn Harness, payload: Vec<u8>) -> Result<Nanos, HarnessError> {
        harness.send(
            self.port,
            &Frame {
                destination: MacAddress(gptp::DESTINATION),
                source: self.mac,
                ethertype: ETHERTYPE_GPTP,
                payload,
            },
        )
    }

    /// Whether the relay's Sync is one to send: every one at its own
    /// interval, every second at twice it, and so on, outside a gap.
    fn sends_sync(&mut self, now: Nanos) -> bool {
        self.syncs_made += 1;
        let shift = (self.log_sync_interval - self.base_log_sync_interval).clamp(0, 20);
        let every = 1u64 << shift;
        let held = self
            .faults
            .hold_syncs_until
            .is_some_and(|until| now < until);
        self.syncs_made.is_multiple_of(every) && !held
    }

    /// Sends what the relay queued, faults applied.
    fn flush(
        &mut self,
        harness: &mut dyn Harness,
        events: &mut Vec<WorkingClockEvent>,
    ) -> Result<(), HarnessError> {
        while let Some(transmit) = self.relay.poll_transmit() {
            let Ok(mut message) = Message::decode(&transmit.frame) else {
                continue;
            };
            let message_type = message.message_type();
            let sequence = message.header.sequence_id;
            match message_type {
                MessageType::Sync => {
                    if !self.sends_sync(harness.now()) {
                        continue;
                    }
                    message.header.log_interval = self.log_sync_interval;
                    let Some(payload) = encode(&message) else {
                        continue;
                    };
                    let sent = self.send(harness, payload)?;
                    self.relay
                        .handle_transmit_time(1, message_type, sequence, Stamp::local(sent));
                    self.pending_sync = Some((sequence, sent));
                }
                MessageType::FollowUp => {
                    message.header.log_interval = self.log_sync_interval;
                    let mut origin = match message.body {
                        Body::FollowUp { precise_origin } => precise_origin.nanos(),
                        _ => continue,
                    };
                    origin += std::mem::take(&mut self.faults.next_time_offset);
                    message.body = Body::FollowUp {
                        precise_origin: Timestamp::from_nanos(origin).unwrap_or_default(),
                    };
                    let rate_offset = std::mem::take(&mut self.faults.next_rate_offset_ppm);
                    let mut information = message.follow_up_information().unwrap_or_default();
                    information.cumulative_scaled_rate_offset = information
                        .cumulative_scaled_rate_offset
                        .saturating_add((rate_offset * 1e-6 * (1u64 << 41) as f64) as i32);
                    let mut tlv = [0; 32];
                    let length = Tlv::FollowUpInformation(information)
                        .encode(&mut tlv)
                        .unwrap_or(0);
                    let message = Message {
                        tlvs: &tlv[..length],
                        ..message
                    };
                    let Some(payload) = encode(&message) else {
                        continue;
                    };
                    self.send(harness, payload)?;
                    if let Some((synced, time)) = self.pending_sync.take()
                        && synced == sequence
                    {
                        events.push(WorkingClockEvent::Sync {
                            sequence,
                            time,
                            origin,
                        });
                    }
                }
                MessageType::Announce => {
                    if self.faults.no_announce || self.faults.announce_as.is_some() {
                        continue;
                    }
                    self.send(harness, transmit.frame)?;
                }
                _ => {
                    let sent = self.send(harness, transmit.frame)?;
                    if let Some((stamped, stamped_sequence)) = transmit.stamp {
                        self.relay.handle_transmit_time(
                            1,
                            stamped,
                            stamped_sequence,
                            Stamp::local(sent),
                        );
                    }
                    if message_type == MessageType::PdelayRespFollowUp {
                        events.push(WorkingClockEvent::Exchange {
                            sequence,
                            time: sent,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// A domain 1 Announce naming `grandmaster` with `priority1`.
    fn send_own_announce(
        &mut self,
        harness: &mut dyn Harness,
        priority1: u8,
        grandmaster: ClockIdentity,
    ) -> Result<(), HarnessError> {
        self.own_announce_sequence = self.own_announce_sequence.wrapping_add(1);
        let mut path = grandmaster.0.to_be_bytes().to_vec();
        if grandmaster != self.own.clock {
            path.extend_from_slice(&self.own.clock.0.to_be_bytes());
        }
        let Some(tlv) = Tlv::path_trace(&path) else {
            return Ok(());
        };
        let mut tlvs = vec![0; tlv.encoded_len()];
        if tlv.encode(&mut tlvs).is_err() {
            return Ok(());
        }
        let message = Message {
            header: Header {
                major_sdo_id: 1,
                minor_version: 0,
                version: 2,
                domain: DOMAIN,
                minor_sdo_id: 0,
                flags: Flags(0),
                correction: 0,
                type_specific: 0,
                source: self.own,
                sequence_id: self.own_announce_sequence,
                control: ANNOUNCE_CONTROL,
                log_interval: 0,
            },
            body: Body::Announce(Announce {
                origin: Timestamp::default(),
                current_utc_offset: 0,
                reserved: 0,
                priority1,
                clock_class: 248,
                clock_accuracy: 0xfe,
                offset_scaled_log_variance: 0x436a,
                priority2: 248,
                grandmaster,
                steps_removed: u16::from(grandmaster != self.own.clock),
                time_source: 0xa0,
            }),
            tlvs: &tlvs,
        };
        if let Some(payload) = encode(&message) {
            self.send(harness, payload)?;
        }
        Ok(())
    }
}

/// A Working Clock status the DUT gave, and when the tester sent the
/// query, on its own clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusReading {
    /// What the DUT said.
    pub status: WorkingClockStatus,
    /// When the query left the tester.
    pub sent: Nanos,
}

/// Something that happened on a [`TimePeer`]'s port, given to the test as
/// it happens.
#[derive(Debug)]
pub enum TimeEvent<'a> {
    /// A gPTP message from the DUT, and when it arrived.
    Message {
        message: &'a Message<'a>,
        time: Nanos,
    },
    /// A frame from the DUT that is not gPTP, or a frame on another port.
    Other {
        port: PortIndex,
        received: &'a Received,
    },
    /// The domain 0 neighbor answered one of the DUT's Pdelay_Req whole.
    Domain0Exchange { sequence: u16, time: Nanos },
    /// The tester's domain 0 grandmaster sent something.
    Domain0Sent(Sent),
    /// The Working Clock did or saw something.
    WorkingClock(WorkingClockEvent),
}

/// gPTP on one tester port: domain 0's Pdelay neighbor, the tester as
/// domain 0's grandmaster if the test sets one, and the Working Clock if
/// the test sets one, all run by one loop.
pub struct TimePeer {
    /// Domain 0's Pdelay neighbor, which answers the DUT's requests and
    /// measures the link.
    pub pdelay: GptpPeer,
    /// The tester as domain 0's grandmaster, if the test set it.
    pub domain0: Option<Domain0Grandmaster>,
    /// Domain 1, if the test set it.
    pub working_clock: Option<WorkingClockPeer>,
    /// The sequenceId of the last status query.
    sequence: u16,
}

impl TimePeer {
    /// A conformant domain 0 neighbor on `port`, with no grandmaster and no
    /// Working Clock yet.
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        Self {
            pdelay: GptpPeer::new(harness, port),
            domain0: None,
            working_clock: None,
            sequence: 0x8000,
        }
    }

    /// The tester as Working Clock grandmaster on `port`, sending Sync at
    /// `log_sync_interval`, beside the domain 0 neighbor.
    pub fn working_clock_grandmaster(
        harness: &dyn Harness,
        port: PortIndex,
        log_sync_interval: i8,
    ) -> Self {
        let mut peer = Self::new(harness, port);
        peer.working_clock = Some(WorkingClockPeer::new(
            harness,
            port,
            WorkingClockRole::Grandmaster,
            log_sync_interval,
        ));
        peer
    }

    /// The tester as a domain 1 neighbor that takes the DUT's Working Clock
    /// on `port`, beside the domain 0 neighbor.
    pub fn working_clock_neighbor(harness: &dyn Harness, port: PortIndex) -> Self {
        let mut peer = Self::new(harness, port);
        peer.working_clock = Some(WorkingClockPeer::new(
            harness,
            port,
            WorkingClockRole::Neighbor,
            LOG_SYNC_INTERVALS[0],
        ));
        peer
    }

    /// Adds the tester as domain 0's grandmaster, sending from now.
    pub fn with_domain0_grandmaster(mut self, harness: &dyn Harness) -> Self {
        self.domain0 = Some(Domain0Grandmaster::new(harness, self.port()));
        self
    }

    /// The tester port it runs on.
    pub fn port(&self) -> PortIndex {
        self.pdelay.port()
    }

    /// The Working Clock, which the test set.
    pub fn working_clock(&mut self) -> Option<&mut WorkingClockPeer> {
        self.working_clock.as_mut()
    }

    /// Takes the link down for `down_for`, then up again; every part starts
    /// afresh.
    pub fn cycle_link(
        &mut self,
        harness: &mut dyn Harness,
        down_for: Nanos,
    ) -> Result<(), HarnessError> {
        if let Some(working_clock) = self.working_clock.as_mut() {
            working_clock.set_link(harness.now(), false);
        }
        self.pdelay.cycle_link(harness, down_for)?;
        let now = harness.now();
        if let Some(working_clock) = self.working_clock.as_mut() {
            working_clock.set_link(now, true);
        }
        if let Some(domain0) = self.domain0.as_mut() {
            domain0.restart(now);
        }
        Ok(())
    }

    /// When any part next has something to do.
    pub fn next_due(&self) -> Option<Nanos> {
        [
            self.pdelay.next_due(),
            self.domain0.as_ref().and_then(Domain0Grandmaster::next_due),
            self.working_clock
                .as_ref()
                .and_then(WorkingClockPeer::next_due),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Runs every part until `deadline`, or until `observer` says stop,
    /// handing it each event as it happens.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&TimeEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        Self::run_ports(
            core::slice::from_mut(self),
            harness,
            deadline,
            &mut |_, event| observer(event),
        )
    }

    /// Runs the peers of several ports together, as a test of a bridge
    /// does with the grandmaster on one port and a neighbor on another,
    /// until `deadline` or until `observer` says stop. `observer` is told
    /// the port of each event; a frame on a port no peer runs on comes as
    /// [`TimeEvent::Other`].
    pub fn run_ports(
        peers: &mut [TimePeer],
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(PortIndex, &TimeEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        // A part that stays due after it ran waits for time to pass.
        let mut ran_at: Vec<Option<Nanos>> = vec![None; peers.len()];
        'run: loop {
            for (peer, ran_at) in peers.iter_mut().zip(ran_at.iter_mut()) {
                let port = peer.port();
                if let Some(control) =
                    peer.send_due(harness, ran_at, &mut |event| observer(port, event))?
                {
                    if control == Control::Stop {
                        return Ok(RunEnd::Stopped);
                    }
                    continue 'run;
                }
            }
            let now = harness.now();
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let mut wake = deadline;
            if let Some(due) = peers.iter().filter_map(TimePeer::next_due).min() {
                wake = wake.min(due);
            }
            if wake <= now {
                wake = now + 1;
            }
            let Some((port, received)) = harness.receive(wake)? else {
                continue;
            };
            let control = match peers.iter_mut().find(|peer| peer.port() == port) {
                Some(peer) => {
                    peer.take(harness, port, &received, &mut |event| observer(port, event))?
                }
                None => observer(
                    port,
                    &TimeEvent::Other {
                        port,
                        received: &received,
                    },
                ),
            };
            if control == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
        }
    }

    /// Sends one thing that is due now, if any part has one, and tells
    /// `observer`: `None` when nothing was due. `ran_at` is when the Working
    /// Clock last ran, so that it runs once at each instant.
    fn send_due(
        &mut self,
        harness: &mut dyn Harness,
        ran_at: &mut Option<Nanos>,
        observer: &mut dyn FnMut(&TimeEvent) -> Control,
    ) -> Result<Option<Control>, HarnessError> {
        let now = harness.now();
        if let Some(control) = self.pdelay.send_due(harness, &mut |event| match event {
            PeerEvent::Answered { sequence, time } => observer(&TimeEvent::Domain0Exchange {
                sequence: *sequence,
                time: *time,
            }),
            _ => Control::Continue,
        })? {
            return Ok(Some(control));
        }
        if let Some(domain0) = self.domain0.as_mut()
            && let Some(sent) = domain0.send_due(harness)?
        {
            return Ok(Some(observer(&TimeEvent::Domain0Sent(sent))));
        }
        if *ran_at != Some(now)
            && let Some(working_clock) = self.working_clock.as_mut()
            && working_clock.next_due().is_some_and(|due| due <= now)
        {
            *ran_at = Some(now);
            let mut events = Vec::new();
            working_clock.handle_timeout(harness, &mut events)?;
            let mut control = Control::Continue;
            for event in events {
                if observer(&TimeEvent::WorkingClock(event)) == Control::Stop {
                    control = Control::Stop;
                }
            }
            return Ok(Some(control));
        }
        Ok(None)
    }

    /// Hands a received frame to the part it is for, and to `observer`.
    fn take(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
        received: &Received,
        observer: &mut dyn FnMut(&TimeEvent) -> Control,
    ) -> Result<Control, HarnessError> {
        let message = (port == self.port() && received.frame.ethertype == ETHERTYPE_GPTP)
            .then(|| Message::decode(&received.frame.payload).ok())
            .flatten();
        let Some(message) = message else {
            return Ok(observer(&TimeEvent::Other { port, received }));
        };
        let mut control = observer(&TimeEvent::Message {
            message: &message,
            time: received.time,
        });
        if is_domain1(&message) {
            if let Some(working_clock) = self.working_clock.as_mut() {
                let mut events = Vec::new();
                working_clock.take_received(harness, received, &mut events)?;
                for event in events {
                    if observer(&TimeEvent::WorkingClock(event)) == Control::Stop {
                        control = Control::Stop;
                    }
                }
            }
        } else {
            self.pdelay
                .take_received(received, &mut |_| Control::Continue);
        }
        Ok(control)
    }

    /// Reads the DUT's Working Clock status with the status query (see
    /// [`domain1_status`](crate::domain1_status)), while every part keeps
    /// running. The DUT's entity is found first if it has not been; as
    /// that stops the clock while it waits, a test finds it before it
    /// starts the clock, with [`Atdecc::entity`].
    pub fn status(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
    ) -> Result<StatusReading, AtdeccError> {
        self.status_observing(harness, atdecc, &mut |_| Control::Continue)
    }

    /// How far the Working Clock time in a status the DUT read stands from
    /// the tester's Working Clock time when the query arrived, in
    /// nanoseconds: the DUT's error, with the time the DUT took to stamp
    /// the query's arrival. `None` without both times.
    pub fn time_error(&self, reading: &StatusReading) -> Option<Nanos> {
        let working_clock = self.working_clock.as_ref()?;
        let delay = working_clock.link_delay()?;
        let arrival = reading.sent + delay.round() as Nanos;
        Some(reading.status.time? - working_clock.time(arrival)?)
    }

    /// [`status`](Self::status), handing `observer` every other event
    /// while it waits.
    pub fn status_observing(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        observer: &mut dyn FnMut(&TimeEvent) -> Control,
    ) -> Result<StatusReading, AtdeccError> {
        self.query_status(harness, atdecc, None, observer)
    }

    /// [`status`](Self::status) of the AVB_INTERFACE `interface`, not
    /// the one the DUT's entity advertises on this port.
    pub fn status_of(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        interface: u16,
    ) -> Result<StatusReading, AtdeccError> {
        self.query_status(harness, atdecc, Some(interface), &mut |_| Control::Continue)
    }

    fn query_status(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        interface: Option<u16>,
        observer: &mut dyn FnMut(&TimeEvent) -> Control,
    ) -> Result<StatusReading, AtdeccError> {
        const NAME: &str = "GET_WORKING_CLOCK_STATUS";
        let port = self.port();
        let entity = atdecc.entity(harness, port)?;
        let interface = interface.unwrap_or(entity.interface);
        let controller = atdecc.controller_id();
        for _ in 0..COMMAND_TRIES {
            self.sequence = self.sequence.wrapping_add(1).max(0x8000);
            let sequence = self.sequence;
            let source = harness.mac(port);
            let sent = harness.send(
                port,
                &Frame {
                    destination: entity.mac,
                    source,
                    ethertype: ATDECC_ETHERTYPE,
                    payload: encode_command(entity.id, controller, sequence, interface),
                },
            )?;
            let mut answer = None;
            let deadline = harness.now() + COMMAND_WAIT;
            self.run_until(harness, deadline, &mut |event| {
                if let TimeEvent::Other {
                    port: from,
                    received,
                } = event
                    && *from == port
                    && received.frame.ethertype == ATDECC_ETHERTYPE
                    && let Some(result) =
                        decode_response(&received.frame.payload, entity.id, controller, sequence)
                {
                    answer = Some(result);
                    return Control::Stop;
                }
                observer(event);
                Control::Continue
            })?;
            match answer {
                Some(Ok(status)) => return Ok(StatusReading { status, sent }),
                Some(Err(u8::MAX)) => return Err(AtdeccError::Malformed(NAME)),
                Some(Err(status)) => {
                    return Err(AtdeccError::Refused {
                        command: NAME,
                        status,
                    });
                }
                None => {}
            }
        }
        Err(AtdeccError::NoResponse(NAME))
    }
}

/// The longest link delay, in nanoseconds, over which the tests can judge
/// the Working Clock to the profile's microseconds: neighborPropDelayThresh
/// (802.1AS-2020 11.2.13.7). A link that measures longer is a virtual one
/// on software time stamps, or not one gPTP runs on.
pub const PRECISE_LINK_DELAY: f64 = 800.0;

/// Whether the Working Clock's link is measured finely enough to judge the
/// DUT's timing to microseconds, and if not, why: for an INCONCLUSIVE.
pub fn precise_link(working_clock: &WorkingClockPeer) -> Result<(), String> {
    match working_clock.link_delay() {
        Some(delay) if delay.abs() <= PRECISE_LINK_DELAY => Ok(()),
        Some(delay) => Err(format!(
            "the link measures {delay:.0} ns, over the {PRECISE_LINK_DELAY:.0} ns \
             neighborPropDelayThresh: its time stamps are too coarse to judge the \
             Working Clock to microseconds"
        )),
        None => Err("the tester never measured the link to the DUT".to_owned()),
    }
}
