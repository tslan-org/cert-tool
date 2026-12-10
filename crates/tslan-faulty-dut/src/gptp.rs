//! The DUT's gPTP: an end station port, the `gptp` crate's link state
//! machine, with the gPTP faults.

use core::time::Duration;

use ::gptp::link::{Config, Link};
use ::gptp::message::Body;
use ::gptp::{ClockIdentity, Message, MessageType, PortIdentity};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{MICROSECOND, MILLISECOND, MacAddress, Nanos};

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
        }
    }

    fn pics(&self) -> Pics {
        Pics::endpoint()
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
}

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
        self.gptp
            .link
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX))
    }

    pub(crate) fn handle_gptp_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if let Some(transmit) = self.gptp.link.handle_timeout(duration(now)) {
            self.emit_gptp(&transmit.message, 10 * MICROSECOND, transmit.stamp, out);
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
        let local = self.local(now);
        if let Some(transmit) = self
            .gptp
            .link
            .handle_transmit_time(message_type, sequence, local)
        {
            self.emit_gptp(&transmit.message, 50 * MICROSECOND, transmit.stamp, out);
        }
    }

    pub(crate) fn set_gptp_link(&mut self, now: Nanos, up: bool) {
        self.gptp.link.set_enabled(duration(now), up);
        self.gptp.exchanges = 0;
    }
}
