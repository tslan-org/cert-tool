//! The DUT's gPTP: an end station port, the `gptp` crate's link state
//! machine, with the gPTP faults.

use core::time::Duration;

use ::gptp::link::{Config, Link};
use ::gptp::message::Body;
use ::gptp::{ClockIdentity, Message, MessageType, PortIdentity};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND, Verdict};

use tslan_cert_engine::gptp_grandmaster::is_domain0_time;
use tslan_cert_engine::pics::Pics;

use crate::domain1;
use crate::{Fault, FaultKind, FaultyDut};

pub use ::gptp::ETHERTYPE_GPTP as ETHERTYPE;

/// A gPTP requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GptpFault {
    /// Sends `Pdelay_Req` every 2 s.
    SlowPdelay,
    /// Sets asCapable after its first exchange.
    EarlyAsCapable,
    /// Sets asCapable only after its sixth exchange.
    LateAsCapable,
    /// Answers `Pdelay_Req` 20 ms after it arrives.
    LateResponse,
    /// Drops asCapable when it measures a negative link delay.
    NegativeDelayIncapable,
    /// Keeps sending `Pdelay_Req` while several clocks answer each one.
    IgnoresMultipleResponders,
    /// Sends Announce every 2 s in domain 0, as grandmaster.
    SlowAnnounce,
    /// Times out Announce after 2 Announce intervals.
    EarlyAnnounceTimeout,
    /// Times out Sync after 7 Sync intervals, past the 750 ms allowed.
    LateSyncTimeout,
    /// Keeps the stop for several responders through a link cycle, until
    /// its 5 minutes are out.
    PdelayStoppedAfterLinkCycle,
    /// Never sends `Pdelay_Req` again after the stop for several
    /// responders, until the link goes down and up.
    PdelayStopsForGood,
    /// Takes no `Pdelay_Resp` that arrives more than 10 ms after its
    /// request left.
    DropsLateResponses,
    /// Sets `tu` 200 ms after a change of grandmaster, not at once.
    TuSetLate,
    /// Clears `tu` 50 ms after a change of grandmaster.
    TuClearedAtOnce,
    /// Drops its stream's frames for 200 ms when it loses the
    /// grandmaster.
    DropsSamplesOnGmLoss,
}

impl GptpFault {
    pub const ALL: &[Self] = &[
        Self::SlowPdelay,
        Self::EarlyAsCapable,
        Self::LateAsCapable,
        Self::LateResponse,
        Self::NegativeDelayIncapable,
        Self::IgnoresMultipleResponders,
        Self::SlowAnnounce,
        Self::EarlyAnnounceTimeout,
        Self::LateSyncTimeout,
        Self::PdelayStoppedAfterLinkCycle,
        Self::PdelayStopsForGood,
        Self::DropsLateResponses,
        Self::TuSetLate,
        Self::TuClearedAtOnce,
        Self::DropsSamplesOnGmLoss,
    ];
}

impl FaultKind for GptpFault {
    fn name(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "slow-pdelay",
            Self::EarlyAsCapable => "early-ascapable",
            Self::LateAsCapable => "late-ascapable",
            Self::LateResponse => "late-response",
            Self::NegativeDelayIncapable => "negative-delay-incapable",
            Self::IgnoresMultipleResponders => "ignores-multiple-responders",
            Self::SlowAnnounce => "slow-announce",
            Self::EarlyAnnounceTimeout => "early-announce-timeout",
            Self::LateSyncTimeout => "late-sync-timeout",
            Self::PdelayStoppedAfterLinkCycle => "pdelay-stopped-after-link-cycle",
            Self::PdelayStopsForGood => "pdelay-stops-for-good",
            Self::DropsLateResponses => "drops-late-responses",
            Self::TuSetLate => "tu-set-late",
            Self::TuClearedAtOnce => "tu-cleared-at-once",
            Self::DropsSamplesOnGmLoss => "drops-samples-on-gm-loss",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "CORE-01",
            Self::EarlyAsCapable | Self::LateAsCapable => "CORE-03",
            Self::LateResponse => "CORE-04",
            Self::NegativeDelayIncapable => "CORE-05",
            Self::IgnoresMultipleResponders => "CORE-06",
            Self::SlowAnnounce | Self::EarlyAnnounceTimeout | Self::LateSyncTimeout => "CORE-02",
            Self::PdelayStoppedAfterLinkCycle | Self::PdelayStopsForGood => "CORE-34",
            Self::DropsLateResponses => "CORE-35",
            Self::TuSetLate => "CORE-14",
            Self::TuClearedAtOnce => "CORE-37",
            Self::DropsSamplesOnGmLoss => "CORE-36",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "sends Pdelay_Req every 2 s",
            Self::EarlyAsCapable => "sets asCapable after its first exchange",
            Self::LateAsCapable => "sets asCapable only after its sixth exchange",
            Self::LateResponse => "answers Pdelay_Req after 20 ms",
            Self::NegativeDelayIncapable => {
                "drops asCapable when the link delay it measures is negative"
            }
            Self::IgnoresMultipleResponders => {
                "keeps sending Pdelay_Req while several clocks answer"
            }
            Self::SlowAnnounce => "sends Announce every 2 s in domain 0",
            Self::EarlyAnnounceTimeout => "times out Announce after 2 s",
            Self::LateSyncTimeout => "times out Sync after 875 ms",
            Self::PdelayStoppedAfterLinkCycle => {
                "keeps its stop for several responders through a link cycle"
            }
            Self::PdelayStopsForGood => {
                "never resumes Pdelay_Req after the stop for several responders"
            }
            Self::DropsLateResponses => "takes no Pdelay_Resp more than 10 ms after its request",
            Self::TuSetLate => "sets tu 200 ms after a change of grandmaster",
            Self::TuClearedAtOnce => "clears tu 50 ms after a change of grandmaster",
            Self::DropsSamplesOnGmLoss => {
                "drops its stream's frames for 200 ms when it loses the grandmaster"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::TuSetLate | Self::TuClearedAtOnce | Self::DropsSamplesOnGmLoss => {
                crate::srp::stream_endpoint()
            }
            _ => Pics::endpoint(),
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::DropsLateResponses | Self::TuClearedAtOnce | Self::DropsSamplesOnGmLoss => {
                Verdict::Warn
            }
            _ => Verdict::Fail,
        }
    }
}

/// The gPTP fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<GptpFault> {
    match fault {
        Some(Fault::Gptp(fault)) => Some(fault),
        _ => None,
    }
}

/// The kinds of simulated DUT gPTP's tests run on: an AVB Core endpoint.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![Pics::endpoint()]
}

/// The DUT's gPTP port.
pub struct GptpPort {
    pub own: PortIdentity,
    pub link: Link,
    /// Time from a request's arrival to its response leaving.
    turnaround: Nanos,
    /// Exchanges of its own requests completed since the link came up.
    exchanges: u32,
    /// When its latest `Pdelay_Req` left.
    request_left: Option<Nanos>,
    /// Until when its link stops asking, after several responders.
    ceased_until: Option<Nanos>,
    /// Until when it sends no `Pdelay_Req` whatever its link wants, for
    /// the faults of CORE-34: [`Nanos::MAX`] for good.
    held_until: Option<Nanos>,
    /// Its link's configuration, kept to build the link again with the
    /// Endpoint Declaration TLV once it knows it claims AVB Lite.
    config: Config,
}

/// How far ahead the link's next request must be for it to have stopped
/// for several responders, not just waited an interval.
const CEASED: Nanos = 100 * SECOND;

/// How late a response may come for a DUT with the drops-late-responses
/// fault.
const LATE_RESPONSE: Nanos = 10 * MILLISECOND;

/// How long its talker keeps `tu` set after a change of grandmaster,
/// beyond the 250 ms AVB Core §2.3 asks.
const TU_HOLD: Nanos = 300 * MILLISECOND;

/// When `tu` comes, and how long it stays, with the faults of CORE-14 and
/// CORE-37.
const TU_LATE: Nanos = 200 * MILLISECOND;
const TU_SHORT: Nanos = 50 * MILLISECOND;

/// How long its talker drops frames after it loses the grandmaster, with
/// the drops-samples-on-gm-loss fault.
const DROPPED_ON_LOSS: Nanos = 200 * MILLISECOND;

/// AVTP stream subtypes whose `tu` is bit 0 of the fourth octet and
/// follows domain 0's grandmaster: AAF, CVF and RVF.
const TU_SUBTYPES: [u8; 3] = [0x02, 0x03, 0x07];

impl GptpPort {
    pub fn new(mac: MacAddress, fault: Option<GptpFault>, software_time: bool) -> Self {
        let [a, b, c, d, e, f] = mac.0;
        let own = PortIdentity {
            clock: ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f])),
            port: 1,
        };
        let mut config = Config::default();
        if software_time {
            config.neighbor_prop_delay_thresh = 10_000_000.0;
            config.delay_outlier = 1_000_000.0;
        }
        match fault {
            Some(GptpFault::SlowPdelay) => config.log_interval = 1,
            Some(GptpFault::IgnoresMultipleResponders) => config.cease_after_multiple = u8::MAX,
            _ => {}
        }
        let turnaround = if fault == Some(GptpFault::LateResponse) {
            20 * MILLISECOND
        } else {
            200 * MICROSECOND
        };
        Self {
            own,
            link: Link::new(own, config),
            turnaround,
            exchanges: 0,
            request_left: None,
            ceased_until: None,
            held_until: None,
            config,
        }
    }
}

/// The tokens of frames whose time the DUT wants back. gPTP's are below
/// 2^24; other modules put a tag of their own in the top 16 bits.
fn token(message_type: MessageType, sequence: u16) -> u64 {
    (message_type as u64) << 16 | u64::from(sequence)
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

impl FaultyDut {
    /// Whether its port is asCapable, as it reports it, faults included.
    pub(crate) fn as_capable(&self) -> bool {
        let as_capable = self.gptp.link.as_capable();
        match fault(self.fault) {
            Some(GptpFault::EarlyAsCapable) => as_capable || self.gptp.exchanges >= 1,
            Some(GptpFault::LateAsCapable) => as_capable && self.gptp.exchanges >= 6,
            Some(GptpFault::NegativeDelayIncapable) => {
                as_capable
                    && self
                        .gptp
                        .link
                        .measurement()
                        .is_some_and(|measurement| measurement.mean_link_delay >= 0.0)
            }
            _ => as_capable,
        }
    }

    /// The link delay its port measures, in nanoseconds, rounded.
    pub(crate) fn link_delay(&self) -> Option<i32> {
        self.gptp
            .link
            .measurement()
            .map(|measurement| measurement.mean_link_delay.round() as i32)
    }

    fn emit_gptp(&self, message: &Message, delay: Nanos, stamp: bool, out: &mut Vec<Emission>) {
        let mut payload = vec![0; message.encoded_len()];
        let Ok(length) = message.encode(&mut payload) else {
            return;
        };
        payload.truncate(length);
        self.emit(
            MacAddress(::gptp::DESTINATION),
            ETHERTYPE,
            payload,
            delay,
            stamp.then(|| token(message.message_type(), message.header.sequence_id)),
            out,
        );
    }

    pub(crate) fn gptp_poll_timeout(&self) -> Option<Nanos> {
        let due = self
            .gptp
            .link
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
        match self.gptp.held_until {
            Some(Nanos::MAX) => None,
            Some(until) => due.map(|due| due.max(until)),
            None => due,
        }
    }

    pub(crate) fn handle_gptp_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self.gptp.held_until.is_some_and(|until| now < until) {
            return;
        }
        let transmit = self.gptp.link.handle_timeout(duration(now));
        if let Some(transmit) = transmit {
            self.emit_gptp(&transmit.message, 10 * MICROSECOND, transmit.stamp, out);
            return;
        }
        let next = self
            .gptp
            .link
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
        if let Some(next) = next.filter(|next| next - now >= CEASED) {
            self.gptp.ceased_until = Some(next);
            if fault(self.fault) == Some(GptpFault::PdelayStopsForGood) {
                self.gptp.held_until = Some(Nanos::MAX);
            }
        }
    }

    pub(crate) fn handle_gptp_frame(
        &mut self,
        now: Nanos,
        frame: &tslan_cert_engine::Frame,
        out: &mut Vec<Emission>,
    ) {
        let Ok(message) = Message::decode(&frame.payload) else {
            return;
        };
        if domain1::is_domain1(&message) {
            self.handle_domain1_frame(now, frame, &message, out);
            return;
        }
        if is_domain0_time(&message) {
            self.handle_domain0_message(now, &message);
            return;
        }
        if message.header.major_sdo_id != 1 || message.header.domain != 0 {
            return;
        }
        let completes_exchange = matches!(
            message.body,
            Body::PdelayRespFollowUp { requesting, .. } if requesting == self.gptp.own
        );
        let late = matches!(
            message.body,
            Body::PdelayResp { requesting, .. } if requesting == self.gptp.own
        ) && self
            .gptp
            .request_left
            .is_some_and(|left| now - left > LATE_RESPONSE);
        if late && fault(self.fault) == Some(GptpFault::DropsLateResponses) {
            return;
        }
        let local = self.local(now);
        if let Some(transmit) = self.gptp.link.handle_message(&message, local) {
            self.emit_gptp(&transmit.message, self.gptp.turnaround, transmit.stamp, out);
        }
        if completes_exchange {
            self.gptp.exchanges = self.gptp.exchanges.saturating_add(1);
        }
        self.refresh_domain0(now);
    }

    pub(crate) fn handle_gptp_transmitted(
        &mut self,
        now: Nanos,
        token: u64,
        out: &mut Vec<Emission>,
    ) {
        if token >> 48 == domain1::TOKEN_TAG {
            self.handle_domain1_transmitted(now, token, out);
            return;
        }
        if token >> 48 != 0 {
            return;
        }
        if token >> 16 == MessageType::Sync as u64 {
            self.handle_domain0_transmitted(now, (token & 0xffff) as u16, out);
            return;
        }
        let message_type = match token >> 16 {
            value if value == MessageType::PdelayReq as u64 => MessageType::PdelayReq,
            value if value == MessageType::PdelayResp as u64 => MessageType::PdelayResp,
            _ => return,
        };
        let sequence = (token & 0xffff) as u16;
        if message_type == MessageType::PdelayReq {
            self.gptp.request_left = Some(now);
        }
        let local = self.local(now);
        if let Some(transmit) = self
            .gptp
            .link
            .handle_transmit_time(message_type, sequence, local)
        {
            self.emit_gptp(&transmit.message, 50 * MICROSECOND, transmit.stamp, out);
        }
    }

    /// Whether its talker sets `tu` now: from a change of grandmaster for
    /// 300 ms, faults included.
    pub(crate) fn timing_uncertain(&self, now: Nanos) -> bool {
        let Some(changed) = self.grandmaster_changed() else {
            return false;
        };
        let since = now - changed;
        match fault(self.fault) {
            Some(GptpFault::TuSetLate) => (TU_LATE..TU_LATE + TU_HOLD).contains(&since),
            Some(GptpFault::TuClearedAtOnce) => (0..TU_SHORT).contains(&since),
            _ => (0..TU_HOLD).contains(&since),
        }
    }

    /// Whether its talker drops its stream's frames now, as the
    /// drops-samples-on-gm-loss fault does after it loses the grandmaster.
    pub(crate) fn drops_samples(&self, now: Nanos) -> bool {
        fault(self.fault) == Some(GptpFault::DropsSamplesOnGmLoss)
            && self
                .grandmaster_lost()
                .is_some_and(|lost| (0..DROPPED_ON_LOSS).contains(&(now - lost)))
    }

    /// An endpoint that claims AVB Lite sends the Endpoint Declaration TLV
    /// in every Pdelay message (AVB Lite profile 2.1): its link is built
    /// again with it, once, before it first sends.
    fn declare_lite_endpoint(&mut self) {
        let declares = self.pics.avb_lite
            && crate::lite::fault(self.fault) != Some(crate::lite::LiteFault::NoEndpointTlv);
        if declares && !self.gptp.config.endpoint_declaration {
            self.gptp.config.endpoint_declaration = true;
            self.gptp.link = Link::new(self.gptp.own, self.gptp.config);
        }
    }

    pub(crate) fn set_gptp_link(&mut self, now: Nanos, up: bool) {
        self.declare_lite_endpoint();
        self.gptp.link.set_enabled(duration(now), up);
        self.gptp.exchanges = 0;
        self.gptp.request_left = None;
        // A link cycle ends the stop for several responders, but for a fault.
        self.gptp.held_until = match fault(self.fault) {
            Some(GptpFault::PdelayStoppedAfterLinkCycle) => {
                self.gptp.ceased_until.filter(|until| *until > now)
            }
            _ => None,
        };
    }
}

/// Sets `tu` in an AVTPDU of a stream whose timestamps follow domain 0, as
/// its talker does after a change of grandmaster.
pub(crate) fn mark_uncertain(mut avtpdu: Vec<u8>, uncertain: bool) -> Vec<u8> {
    let follows_domain0 = avtpdu
        .first()
        .is_some_and(|subtype| TU_SUBTYPES.contains(&(subtype & 0x7f)));
    if uncertain
        && follows_domain0
        && let Some(octet) = avtpdu.get_mut(3)
    {
        *octet |= 0x01;
    }
    avtpdu
}
