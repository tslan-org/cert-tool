//! The DUT's Working Clock, gPTP domain 1 (AVB Core Profile §2.4), when
//! its PICS says `working_clock`: the `gptp` crate's relay with its one
//! port's role configured and its link measured by CMLDS at the fast start
//! interval, as a Working Clock grandmaster or an endpoint that follows
//! one.
//!
//! An endpoint checks each Sync for plausibility against its own clock,
//! enters holdover after `syncReceiptTimeout` Sync intervals without a
//! valid one, and loses the clock when the holdover time, counted from the
//! last valid Sync, ends. It reports all of it with the Working Clock
//! status query (`tslan_cert_engine::domain1_status`), with the time it
//! recovered.
//!
//! Its faults are of a kind of their own, [`Domain1Fault`], each breaking
//! one of CORE-26 to CORE-32.

use core::time::Duration;

use ::atdecc::VendorUniquePdu;
use ::gptp::link::CMLDS;
use ::gptp::message::Body;
use ::gptp::relay::{Config, Destination, Relay, Role, Stamp, TimeBase};
use ::gptp::{Message, MessageType};
use tslan_cert_engine::domain1_status::{
    NO_SUCH_DESCRIPTOR, NOT_IMPLEMENTED, PROTOCOL_VERSION, StatusFlags, WorkingClockStatus,
    decode_command, encode_response,
};
use tslan_cert_engine::gptp_grandmaster::interval;
use tslan_cert_engine::pics::{Pics, Role as PicsRole, SrClass};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, PortIndex, SECOND};

use crate::gptp::ETHERTYPE;
use crate::{Fault, FaultKind, FaultyDut};

/// The tag in the top 16 bits of the tokens of domain 1's frames.
pub(crate) const TOKEN_TAG: u64 = 6;

/// The Working Clock's domainNumber.
const DOMAIN: u8 = 1;

/// The Working Clock time the DUT starts at as grandmaster.
const START: Nanos = 7_000 * SECOND;

/// The plausibility bounds of AVB Core §2.4: a Sync more than 5 µs from
/// the time expected, or with a rate ratio outside ±200 ppm, is rejected.
/// On software time stamps, which scatter, they are wider.
const PLAUSIBLE_OFFSET: Nanos = 5 * MICROSECOND;
const PLAUSIBLE_RATE: f64 = 200e-6;
const SOFTWARE_PLAUSIBLE_OFFSET: Nanos = 2 * MILLISECOND;
const SOFTWARE_PLAUSIBLE_RATE: f64 = 0.02;

/// A Working Clock requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Domain1Fault {
    /// As grandmaster, steps and drifts its Working Clock with domain 0's
    /// time.
    GrandmasterFollowsDomain0,
    /// As endpoint, adds domain 0's steps and rate changes to the time it
    /// recovers.
    EndpointFollowsDomain0,
    /// Measures the link of domain 1 at 1 s from the start, not 31.25 ms.
    SlowDomain1Pdelay,
    /// As endpoint, runs the BTCA in domain 1: it leads when it hears no
    /// better grandmaster.
    Domain1Btca,
    /// As grandmaster, gives its port up to a better grandmaster's
    /// Announce.
    GrandmasterYields,
    /// As grandmaster, sends Sync every 31.25 ms.
    SlowWorkingClockSync,
    /// As endpoint, takes only Syncs sent every 7.8125 ms.
    OnlyFastWorkingClockSync,
    /// As grandmaster, steps its time by 10 µs every 2 s.
    GrandmasterSteps,
    /// As grandmaster, swings its rate by 3 ppm within each second.
    GrandmasterRateSwing,
    /// As grandmaster, runs 150 ppm fast.
    GrandmasterOffNominal,
    /// As grandmaster, sends Sync only after the fourth exchange.
    LateDomain1AsCapable,
    /// As endpoint, says domain 1 is asCapable after the first exchange.
    EarlyDomain1AsCapable,
    /// As endpoint, takes every Sync without a plausibility check.
    NoPlausibilityCheck,
    /// As endpoint, enters holdover after 6 Sync intervals.
    LateHoldover,
    /// As endpoint, counts the holdover time from the start of holdover.
    HoldoverFromHoldoverStart,
    /// As endpoint, never says it is in holdover, only that it lost the
    /// clock.
    NoHoldoverIndication,
    /// Answers the status query in the provisional layout from before
    /// §2.5, with protocol_version 0.
    ProvisionalStatusLayout,
    /// As grandmaster, sets LOCKED in its Working Clock status.
    StatusLockedAsGrandmaster,
    /// Answers the status query with its status for any AVB_INTERFACE.
    StatusForAnyInterface,
    /// Without the Working Clock, answers the status query with SUCCESS.
    StatusWithoutWorkingClock,
}

impl Domain1Fault {
    /// Every fault of the kind, in the order a run takes them.
    pub const ALL: &[Self] = &[
        Self::GrandmasterFollowsDomain0,
        Self::EndpointFollowsDomain0,
        Self::SlowDomain1Pdelay,
        Self::Domain1Btca,
        Self::GrandmasterYields,
        Self::SlowWorkingClockSync,
        Self::OnlyFastWorkingClockSync,
        Self::GrandmasterSteps,
        Self::GrandmasterRateSwing,
        Self::GrandmasterOffNominal,
        Self::LateDomain1AsCapable,
        Self::EarlyDomain1AsCapable,
        Self::NoPlausibilityCheck,
        Self::LateHoldover,
        Self::HoldoverFromHoldoverStart,
        Self::NoHoldoverIndication,
        Self::ProvisionalStatusLayout,
        Self::StatusLockedAsGrandmaster,
        Self::StatusForAnyInterface,
        Self::StatusWithoutWorkingClock,
    ];

    /// Whether the fault is a grandmaster's, tried on a Working Clock
    /// grandmaster, or an endpoint's, tried on one that follows.
    fn of_grandmaster(self) -> bool {
        matches!(
            self,
            Self::GrandmasterFollowsDomain0
                | Self::GrandmasterYields
                | Self::SlowWorkingClockSync
                | Self::GrandmasterSteps
                | Self::GrandmasterRateSwing
                | Self::GrandmasterOffNominal
                | Self::LateDomain1AsCapable
                | Self::StatusLockedAsGrandmaster
        )
    }
}

impl FaultKind for Domain1Fault {
    fn name(&self) -> &'static str {
        match self {
            Self::GrandmasterFollowsDomain0 => "working-clock-grandmaster-follows-domain-0",
            Self::EndpointFollowsDomain0 => "working-clock-endpoint-follows-domain-0",
            Self::SlowDomain1Pdelay => "slow-domain-1-pdelay",
            Self::Domain1Btca => "domain-1-btca",
            Self::GrandmasterYields => "working-clock-grandmaster-yields",
            Self::SlowWorkingClockSync => "slow-working-clock-sync",
            Self::OnlyFastWorkingClockSync => "only-fast-working-clock-sync",
            Self::GrandmasterSteps => "working-clock-grandmaster-steps",
            Self::GrandmasterRateSwing => "working-clock-grandmaster-rate-swing",
            Self::GrandmasterOffNominal => "working-clock-grandmaster-off-nominal",
            Self::LateDomain1AsCapable => "late-domain-1-ascapable",
            Self::EarlyDomain1AsCapable => "early-domain-1-ascapable",
            Self::NoPlausibilityCheck => "no-plausibility-check",
            Self::LateHoldover => "late-holdover",
            Self::HoldoverFromHoldoverStart => "holdover-from-holdover-start",
            Self::NoHoldoverIndication => "no-holdover-indication",
            Self::ProvisionalStatusLayout => "provisional-status-layout",
            Self::StatusLockedAsGrandmaster => "status-locked-as-grandmaster",
            Self::StatusForAnyInterface => "status-success-for-any-interface",
            Self::StatusWithoutWorkingClock => "status-without-working-clock",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::GrandmasterFollowsDomain0 | Self::EndpointFollowsDomain0 => "CORE-26",
            Self::SlowDomain1Pdelay => "CORE-27",
            Self::Domain1Btca | Self::GrandmasterYields => "CORE-28",
            Self::SlowWorkingClockSync | Self::OnlyFastWorkingClockSync => "CORE-29",
            Self::GrandmasterSteps | Self::GrandmasterRateSwing | Self::GrandmasterOffNominal => {
                "CORE-30"
            }
            Self::LateDomain1AsCapable | Self::EarlyDomain1AsCapable => "CORE-31",
            Self::NoPlausibilityCheck
            | Self::LateHoldover
            | Self::HoldoverFromHoldoverStart
            | Self::NoHoldoverIndication => "CORE-32",
            Self::ProvisionalStatusLayout => "CORE-33",
            Self::StatusLockedAsGrandmaster
            | Self::StatusForAnyInterface
            | Self::StatusWithoutWorkingClock => "CORE-43",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::GrandmasterFollowsDomain0 => {
                "as Working Clock grandmaster, steps and drifts with domain 0"
            }
            Self::EndpointFollowsDomain0 => {
                "as Working Clock endpoint, takes domain 0's steps into the time it recovers"
            }
            Self::SlowDomain1Pdelay => "measures domain 1's link every 1 s from the start",
            Self::Domain1Btca => "runs the BTCA in domain 1, leading when it hears no better",
            Self::GrandmasterYields => {
                "as Working Clock grandmaster, gives its port up to a better Announce"
            }
            Self::SlowWorkingClockSync => "as Working Clock grandmaster, sends Sync every 31.25 ms",
            Self::OnlyFastWorkingClockSync => {
                "as Working Clock endpoint, takes only Syncs sent every 7.8125 ms"
            }
            Self::GrandmasterSteps => "as Working Clock grandmaster, steps 10 us every 2 s",
            Self::GrandmasterRateSwing => {
                "as Working Clock grandmaster, swings its rate by 3 ppm within a second"
            }
            Self::GrandmasterOffNominal => "as Working Clock grandmaster, runs 150 ppm fast",
            Self::LateDomain1AsCapable => {
                "as Working Clock grandmaster, sends Sync only after the fourth exchange"
            }
            Self::EarlyDomain1AsCapable => "says domain 1 is asCapable after one exchange",
            Self::NoPlausibilityCheck => "takes every Working Clock Sync, plausible or not",
            Self::LateHoldover => "enters holdover after 6 Sync intervals",
            Self::HoldoverFromHoldoverStart => "counts the holdover time from holdover's start",
            Self::NoHoldoverIndication => "never says it is in holdover",
            Self::ProvisionalStatusLayout => {
                "answers the Working Clock status query with protocol_version 0"
            }
            Self::StatusLockedAsGrandmaster => {
                "as Working Clock grandmaster, sets LOCKED in its status"
            }
            Self::StatusForAnyInterface => "answers the status query for any AVB_INTERFACE",
            Self::StatusWithoutWorkingClock => {
                "without the Working Clock, answers the status query with SUCCESS"
            }
        }
    }

    fn pics(&self) -> Pics {
        if *self == Self::StatusWithoutWorkingClock {
            Pics::endpoint()
        } else if self.of_grandmaster() {
            grandmaster_pics()
        } else {
            endpoint_pics()
        }
    }
}

/// The domain 1 fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<Domain1Fault> {
    match fault {
        Some(Fault::Domain1(fault)) => Some(fault),
        _ => None,
    }
}

/// An AVB Core talker and listener that follows the Working Clock.
pub fn endpoint_pics() -> Pics {
    let mut pics = Pics::endpoint();
    pics.working_clock = true;
    pics.roles = [PicsRole::Talker, PicsRole::Listener].into();
    pics.sr_classes = [SrClass::A, SrClass::B].into();
    pics
}

/// An AVB Core talker and listener that is the Working Clock grandmaster.
pub fn grandmaster_pics() -> Pics {
    let mut pics = endpoint_pics();
    pics.gptp.working_clock_grandmaster = true;
    pics
}

/// The kinds of simulated DUT the Working Clock's tests run on: an
/// endpoint that follows the clock, and one that is its grandmaster.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![endpoint_pics(), grandmaster_pics()]
}

/// Whether a gPTP message is for domain 1's side of the port: CMLDS's
/// Pdelay, or a message of domain 1.
pub(crate) fn is_domain1(message: &Message) -> bool {
    tslan_cert_engine::domain1::is_domain1(message)
}

/// How an endpoint stands with the Working Clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockState {
    /// No valid Sync yet, or none since the clock was lost.
    Unlocked,
    Locked,
    Holdover,
    Lost,
}

/// The DUT's domain 1.
pub(crate) struct Domain1 {
    running: bool,
    grandmaster: bool,
    fault: Option<Domain1Fault>,
    relay: Relay,
    own: ::gptp::PortIdentity,
    sync_receipt_timeout: u8,
    holdover_time: Nanos,
    plausible_offset: Nanos,
    plausible_rate: f64,
    /// The grandmaster's time base, on the DUT's clock.
    time_base: Option<TimeBase>,
    /// The time recovered from the last valid Sync, on the DUT's clock.
    line: Option<TimeBase>,
    /// When the last valid Sync arrived, in simulated time, and the Sync
    /// interval it said.
    last_valid: Option<(Nanos, Nanos)>,
    state: ClockState,
    valid_syncs: u32,
    rejected_syncs: u32,
    holdovers: u32,
    losses: u32,
    last_sequence: u16,
    log_sync_interval: i8,
    /// The relay's last line, to see a new Follow_Up taken.
    last_line: Option<i128>,
    /// The last Sync from the grandmaster: its sequenceId and interval.
    last_sync: Option<(u16, i8)>,
    /// Exchanges of the domain 1 port's own requests since its link came
    /// up.
    exchanges: u32,
    link_up_at: Option<Nanos>,
    /// When a grandmaster fault next acts.
    next_fault: Option<Nanos>,
    /// Domain 0's disturbance already taken on, for the faults that take
    /// it.
    taken_disturbance: Nanos,
    /// When the BTCA fault last heard a better grandmaster.
    better_heard: Option<Nanos>,
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(due: Duration) -> Nanos {
    i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX)
}

impl Domain1 {
    pub(crate) fn new(
        pics: &Pics,
        mac: MacAddress,
        fault: Option<Domain1Fault>,
        software_time: bool,
    ) -> Self {
        let own = ::gptp::PortIdentity {
            clock: tslan_cert_engine::peer::clock_identity(mac),
            port: 1,
        };
        let grandmaster = pics.gptp.working_clock_grandmaster;
        let mut config = Config::working_clock(own.clock, DOMAIN);
        config.log_announce_interval = 0;
        config.log_sync_interval = match fault {
            Some(Domain1Fault::SlowWorkingClockSync) => -5,
            _ => pics.gptp.working_clock_log_sync_interval,
        };
        config.sync_receipt_timeout = pics.gptp.working_clock_sync_receipt_timeout;
        if fault == Some(Domain1Fault::SlowDomain1Pdelay) {
            config.link.log_interval = 0;
        }
        if software_time {
            config.link.neighbor_prop_delay_thresh = 10_000_000.0;
            config.link.delay_outlier = 1_000_000.0;
            config.link.plausible_rate = SOFTWARE_PLAUSIBLE_RATE;
        }
        let mut relay = Relay::new(config, 1);
        let role = if grandmaster {
            Role::TimeTransmitter
        } else {
            Role::TimeReceiver
        };
        relay.set_external_role(Duration::ZERO, 1, role);
        Self {
            running: pics.working_clock,
            grandmaster,
            fault,
            relay,
            own,
            sync_receipt_timeout: pics.gptp.working_clock_sync_receipt_timeout.max(1),
            holdover_time: Nanos::from(pics.gptp.max_clock_holdover_ns),
            plausible_offset: if software_time {
                SOFTWARE_PLAUSIBLE_OFFSET
            } else {
                PLAUSIBLE_OFFSET
            },
            plausible_rate: if software_time {
                SOFTWARE_PLAUSIBLE_RATE
            } else {
                PLAUSIBLE_RATE
            },
            time_base: None,
            line: None,
            last_valid: None,
            state: ClockState::Unlocked,
            valid_syncs: 0,
            rejected_syncs: 0,
            holdovers: 0,
            losses: 0,
            last_sequence: 0,
            log_sync_interval: pics.gptp.working_clock_log_sync_interval,
            last_line: None,
            last_sync: None,
            exchanges: 0,
            link_up_at: None,
            next_fault: None,
            taken_disturbance: 0,
            better_heard: None,
        }
    }

    /// When the clock enters holdover and is lost, from the last valid
    /// Sync, faults included.
    fn holdover_due(&self) -> Option<(Nanos, Nanos)> {
        let (arrival, sync_interval) = self.last_valid?;
        let timeouts = match self.fault {
            Some(Domain1Fault::LateHoldover) => 6,
            _ => Nanos::from(self.sync_receipt_timeout),
        };
        let holdover = arrival + timeouts * sync_interval;
        let lost = match self.fault {
            Some(Domain1Fault::HoldoverFromHoldoverStart) => holdover + self.holdover_time,
            _ => arrival + self.holdover_time,
        };
        Some((holdover, lost))
    }
}

impl FaultyDut {
    fn emit_domain1(&mut self, out: &mut Vec<Emission>) {
        while let Some(transmit) = self.domain1.relay.poll_transmit() {
            if transmit.destination != Destination::Group {
                continue;
            }
            let message_type = Message::decode(&transmit.frame)
                .ok()
                .map(|message| message.message_type());
            let holds_sync = self.domain1.fault == Some(Domain1Fault::LateDomain1AsCapable)
                && self.domain1.exchanges < 4
                && matches!(
                    message_type,
                    Some(MessageType::Sync | MessageType::FollowUp)
                );
            if holds_sync {
                continue;
            }
            let token = transmit.stamp.map(|(message_type, sequence)| {
                TOKEN_TAG << 48 | (message_type as u64) << 16 | u64::from(sequence)
            });
            self.emit(
                MacAddress(::gptp::DESTINATION),
                ETHERTYPE,
                transmit.frame,
                10 * MICROSECOND,
                token,
                out,
            );
        }
        while self.domain1.relay.poll_event().is_some() {}
    }

    pub(crate) fn domain1_poll_timeout(&self) -> Option<Nanos> {
        let domain1 = &self.domain1;
        if !domain1.running {
            return None;
        }
        let holdover = match domain1.state {
            ClockState::Locked => domain1.holdover_due().map(|(holdover, _)| holdover),
            ClockState::Holdover => domain1.holdover_due().map(|(_, lost)| lost),
            ClockState::Unlocked | ClockState::Lost => None,
        };
        [
            domain1.relay.poll_timeout().map(nanos),
            holdover,
            domain1.next_fault,
            domain1
                .better_heard
                .or(domain1.link_up_at)
                .filter(|_| {
                    domain1.fault == Some(Domain1Fault::Domain1Btca) && !domain1.grandmaster
                })
                .map(|since| since + 3 * SECOND),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn handle_domain1_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if !self.domain1.running {
            return;
        }
        if self
            .domain1
            .relay
            .poll_timeout()
            .is_some_and(|due| nanos(due) <= now)
        {
            self.domain1.relay.handle_timeout(duration(now));
        }
        self.update_holdover(now);
        self.run_grandmaster_fault(now);
        self.run_btca_fault(now);
        self.emit_domain1(out);
    }

    /// Enters holdover, and loses the clock, when their times come.
    fn update_holdover(&mut self, now: Nanos) {
        let domain1 = &mut self.domain1;
        let Some((holdover, lost)) = domain1.holdover_due() else {
            return;
        };
        if domain1.state == ClockState::Locked && now >= holdover {
            domain1.state = ClockState::Holdover;
            domain1.holdovers += 1;
        }
        if domain1.state == ClockState::Holdover && now >= lost {
            domain1.state = ClockState::Lost;
            domain1.losses += 1;
            domain1.line = None;
            domain1.last_valid = None;
        }
    }

    /// The grandmaster faults that move its time: steps, rate swings, and
    /// following domain 0.
    fn run_grandmaster_fault(&mut self, now: Nanos) {
        let local = self.local(now);
        let disturbance = self.domain0.disturbance();
        let domain1 = &mut self.domain1;
        let (Some(base), true) = (domain1.time_base, domain1.grandmaster) else {
            // Not the grandmaster: a fault's timer waits for it to be.
            if domain1.next_fault.is_some_and(|due| due <= now) {
                domain1.next_fault = Some(now + SECOND);
            }
            return;
        };
        let mut changed = None;
        match domain1.fault {
            Some(Domain1Fault::GrandmasterFollowsDomain0)
                if disturbance != domain1.taken_disturbance =>
            {
                let step = disturbance - domain1.taken_disturbance;
                domain1.taken_disturbance = disturbance;
                changed = Some(TimeBase {
                    local,
                    time: base.at(local) + step,
                    rate: base.rate,
                });
            }
            Some(Domain1Fault::GrandmasterSteps)
                if domain1.next_fault.is_some_and(|due| due <= now) =>
            {
                domain1.next_fault = Some(now + 2 * SECOND);
                changed = Some(TimeBase {
                    local,
                    time: base.at(local) + 10 * MICROSECOND,
                    rate: base.rate,
                });
            }
            Some(Domain1Fault::GrandmasterRateSwing)
                if domain1.next_fault.is_some_and(|due| due <= now) =>
            {
                domain1.next_fault = Some(now + 100 * MILLISECOND);
                // Up 3 ppm over one second, and down over the next.
                let tenths = (now / (100 * MILLISECOND)) % 20;
                let swing = if tenths < 10 { tenths } else { 20 - tenths };
                changed = Some(TimeBase {
                    local,
                    time: base.at(local),
                    rate: 1.0 + 3e-6 * swing as f64 / 10.0,
                });
            }
            _ => {}
        }
        if let Some(time_base) = changed {
            domain1.time_base = Some(time_base);
            domain1.relay.set_time_base(time_base);
        }
    }

    /// The BTCA fault: an endpoint that has heard no better grandmaster for
    /// 3 s leads.
    fn run_btca_fault(&mut self, now: Nanos) {
        let local = self.local(now);
        let domain1 = &mut self.domain1;
        if domain1.fault != Some(Domain1Fault::Domain1Btca) || domain1.grandmaster {
            return;
        }
        let since = domain1.better_heard.or(domain1.link_up_at);
        if since.is_some_and(|since| now >= since + 3 * SECOND) {
            domain1.grandmaster = true;
            let time = domain1.line.map_or(START, |line| line.at(local));
            let time_base = TimeBase {
                local,
                time,
                rate: 1.0,
            };
            domain1.time_base = Some(time_base);
            domain1.relay.set_time_base(time_base);
            domain1
                .relay
                .set_external_role(duration(now), 1, Role::TimeTransmitter);
        }
    }

    pub(crate) fn handle_domain1_frame(
        &mut self,
        now: Nanos,
        frame: &Frame,
        message: &Message,
        out: &mut Vec<Emission>,
    ) {
        if !self.domain1.running {
            return;
        }
        let only_fast = self.domain1.fault == Some(Domain1Fault::OnlyFastWorkingClockSync)
            && matches!(
                message.message_type(),
                MessageType::Sync | MessageType::FollowUp
            )
            && message.header.log_interval != -7;
        if only_fast {
            return;
        }
        match message.body {
            Body::PdelayRespFollowUp { requesting, .. }
                if requesting == self.domain1.own && message.header.major_sdo_id == CMLDS =>
            {
                self.domain1.exchanges = self.domain1.exchanges.saturating_add(1);
            }
            Body::Announce(announce) => self.hear_domain1_announce(now, announce.priority1),
            Body::Sync { .. } => {
                self.domain1.last_sync =
                    Some((message.header.sequence_id, message.header.log_interval));
            }
            _ => {}
        }
        let local = self.local(now);
        self.domain1
            .relay
            .handle_frame(duration(now), 1, &frame.payload, Stamp::local(local));
        if message.message_type() == MessageType::FollowUp {
            self.take_working_clock_sync(now, message.header.sequence_id);
        }
        self.emit_domain1(out);
    }

    /// A domain 1 Announce naming a grandmaster with `priority1`: the
    /// faults that run the BTCA take it in.
    fn hear_domain1_announce(&mut self, now: Nanos, priority1: u8) {
        let own_priority1 = 248;
        let better = priority1 < own_priority1;
        let domain1 = &mut self.domain1;
        match domain1.fault {
            Some(Domain1Fault::GrandmasterYields) if better && domain1.grandmaster => {
                domain1.grandmaster = false;
                domain1
                    .relay
                    .set_external_role(duration(now), 1, Role::TimeReceiver);
            }
            Some(Domain1Fault::Domain1Btca) if better => {
                domain1.better_heard = Some(now);
                if domain1.grandmaster {
                    domain1.grandmaster = false;
                    domain1
                        .relay
                        .set_external_role(duration(now), 1, Role::TimeReceiver);
                }
            }
            _ => {}
        }
    }

    /// After a Follow_Up of domain 1: if the relay took a new Sync from
    /// the grandmaster, checks it for plausibility and takes it or rejects
    /// it.
    fn take_working_clock_sync(&mut self, now: Nanos, sequence: u16) {
        let domain1 = &mut self.domain1;
        if domain1.grandmaster {
            return;
        }
        let Some((arrival, time, rate)) = domain1.relay.time_line() else {
            return;
        };
        if domain1.last_line == Some(arrival) {
            return;
        }
        domain1.last_line = Some(arrival);
        let log_interval = domain1
            .last_sync
            .filter(|(synced, _)| *synced == sequence)
            .map_or(domain1.log_sync_interval, |(_, log)| log);
        let plausible = match domain1.line {
            None => true,
            Some(line) => {
                let offset = time - line.at(arrival);
                offset.abs() <= domain1.plausible_offset
                    && (rate - 1.0).abs() <= domain1.plausible_rate
            }
        };
        if !plausible && domain1.fault != Some(Domain1Fault::NoPlausibilityCheck) {
            domain1.rejected_syncs += 1;
            return;
        }
        domain1.line = Some(TimeBase {
            local: arrival,
            time,
            rate,
        });
        domain1.last_valid = Some((now, interval(log_interval)));
        domain1.log_sync_interval = log_interval;
        domain1.state = ClockState::Locked;
        domain1.valid_syncs += 1;
        domain1.last_sequence = sequence;
    }

    pub(crate) fn handle_domain1_transmitted(
        &mut self,
        now: Nanos,
        token: u64,
        out: &mut Vec<Emission>,
    ) {
        let message_type = match (token >> 16) & 0xffff {
            value if value == MessageType::Sync as u64 => MessageType::Sync,
            value if value == MessageType::PdelayReq as u64 => MessageType::PdelayReq,
            value if value == MessageType::PdelayResp as u64 => MessageType::PdelayResp,
            _ => return,
        };
        let sequence = (token & 0xffff) as u16;
        let local = self.local(now);
        self.domain1
            .relay
            .handle_transmit_time(1, message_type, sequence, Stamp::local(local));
        self.emit_domain1(out);
    }

    pub(crate) fn set_domain1_link(&mut self, now: Nanos, _port: PortIndex, up: bool) {
        if !self.domain1.running {
            return;
        }
        let local = self.local(now);
        let domain1 = &mut self.domain1;
        if domain1.grandmaster && domain1.time_base.is_none() {
            let rate = match domain1.fault {
                Some(Domain1Fault::GrandmasterOffNominal) => 1.0 + 150e-6,
                _ => 1.0,
            };
            let time_base = TimeBase {
                local,
                time: START,
                rate,
            };
            domain1.time_base = Some(time_base);
            domain1.relay.set_time_base(time_base);
        }
        if matches!(
            domain1.fault,
            Some(Domain1Fault::GrandmasterSteps | Domain1Fault::GrandmasterRateSwing)
        ) && domain1.next_fault.is_none()
        {
            domain1.next_fault = Some(now + SECOND);
        }
        domain1.relay.set_port(duration(now), 1, up);
        domain1.exchanges = 0;
        domain1.link_up_at = up.then_some(now);
        domain1.better_heard = None;
        domain1.last_line = None;
    }

    /// What the status query reports at `now`. Other modules read the
    /// DUT's Working Clock state here, and its time, `time`: its own as
    /// grandmaster, or the time it recovered while it has one.
    pub(crate) fn working_clock_status(&self, now: Nanos) -> WorkingClockStatus {
        let domain1 = &self.domain1;
        if !domain1.running {
            return WorkingClockStatus::default();
        }
        let mut flags = StatusFlags::RUNNING;
        let as_capable = match domain1.fault {
            Some(Domain1Fault::EarlyDomain1AsCapable) => {
                domain1.relay.as_capable(1) || domain1.exchanges >= 1
            }
            _ => domain1.relay.as_capable(1),
        };
        if as_capable {
            flags |= StatusFlags::AS_CAPABLE;
        }
        let local = self.local(now);
        let (time, grandmaster) = if domain1.grandmaster {
            flags |= StatusFlags::GRANDMASTER;
            if domain1.fault == Some(Domain1Fault::StatusLockedAsGrandmaster) {
                flags |= StatusFlags::LOCKED;
            }
            (
                domain1.time_base.map(|base| base.at(local)),
                domain1.own.clock,
            )
        } else {
            flags |= match domain1.state {
                ClockState::Locked => StatusFlags::LOCKED,
                ClockState::Holdover
                    if domain1.fault == Some(Domain1Fault::NoHoldoverIndication) =>
                {
                    StatusFlags::LOCKED
                }
                ClockState::Holdover => StatusFlags::HOLDOVER,
                ClockState::Lost => StatusFlags::LOST,
                ClockState::Unlocked => 0,
            };
            (
                domain1.line.map(|line| line.at(local)),
                domain1
                    .relay
                    .grandmaster()
                    .map_or(::gptp::ClockIdentity(0), |grandmaster| grandmaster.clock),
            )
        };
        WorkingClockStatus {
            flags: StatusFlags(flags),
            log_sync_interval: domain1.log_sync_interval,
            last_sequence: domain1.last_sequence,
            grandmaster,
            valid_syncs: domain1.valid_syncs,
            rejected_syncs: domain1.rejected_syncs,
            holdovers: domain1.holdovers,
            losses: domain1.losses,
            time,
            protocol_version: match domain1.fault {
                Some(Domain1Fault::ProvisionalStatusLayout) => 0,
                _ => PROTOCOL_VERSION,
            },
        }
    }

    /// Whether it answers the Working Clock status query.
    pub(crate) fn answers_working_clock_status(&self) -> bool {
        self.domain1.running || self.domain1.fault == Some(Domain1Fault::StatusWithoutWorkingClock)
    }

    /// Answers the Working Clock status query.
    pub(crate) fn handle_domain1_status(
        &mut self,
        now: Nanos,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let Ok(pdu) = VendorUniquePdu::decode(&frame.payload) else {
            return;
        };
        let Some(interface) = decode_command(&pdu) else {
            return;
        };
        let status = self.working_clock_status(now);
        let fault = self.domain1.fault;
        let response = if !self.answers_working_clock_status() {
            encode_response(&pdu, Err(NOT_IMPLEMENTED))
        } else if interface == 0 || fault == Some(Domain1Fault::StatusForAnyInterface) {
            encode_response(&pdu, Ok(&status))
        } else {
            encode_response(&pdu, Err(NO_SUCH_DESCRIPTOR))
        };
        self.emit(
            frame.source,
            crate::atdecc::ETHERTYPE,
            response,
            300 * MICROSECOND,
            None,
            out,
        );
    }

    /// Takes on domain 0's steps and rate changes, as the endpoint fault
    /// that follows domain 0 does: the recovered time moves with them.
    pub(crate) fn follow_domain0_disturbance(&mut self) {
        let disturbance = self.domain0.disturbance();
        let domain1 = &mut self.domain1;
        if domain1.fault != Some(Domain1Fault::EndpointFollowsDomain0)
            || disturbance == domain1.taken_disturbance
        {
            return;
        }
        let step = disturbance - domain1.taken_disturbance;
        domain1.taken_disturbance = disturbance;
        if let Some(line) = domain1.line.as_mut() {
            line.time += step;
        }
    }
}
