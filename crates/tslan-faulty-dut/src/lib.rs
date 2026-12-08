//! A simulated device under test that meets the tsLAN requirements, or
//! breaks one of them on request, for testing the tests.
//!
//! Every test is run against [`FaultyDut`] with no fault, where it must
//! pass, and with each [`Fault`], where it must fail if the fault breaks
//! its requirement and pass otherwise. A test that cannot tell a fault
//! from a good device, or that fails a good one, is caught before it is
//! run against a real device.
//!
//! Its port is a gPTP end station port, the `gptp` crate's link state
//! machine on a clock with an offset and a rate of its own.

use core::time::Duration;

use gptp::link::{Config, Link};
use gptp::message::Body;
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message, MessageType, PortIdentity};
use tslan_cert_engine::sim::{Emission, SimDevice};
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND};

/// One requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fault {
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
}

impl Fault {
    pub const ALL: [Self; 6] = [
        Self::SlowPdelay,
        Self::EarlyAsCapable,
        Self::LateAsCapable,
        Self::LateResponse,
        Self::NegativeDelayIncapable,
        Self::IgnoresMultipleResponders,
    ];

    /// Its name on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::SlowPdelay => "slow-pdelay",
            Self::EarlyAsCapable => "early-ascapable",
            Self::LateAsCapable => "late-ascapable",
            Self::LateResponse => "late-response",
            Self::NegativeDelayIncapable => "negative-delay-incapable",
            Self::IgnoresMultipleResponders => "ignores-multiple-responders",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fault| fault.name() == name)
    }

    /// The requirement it breaks.
    pub fn requirement(self) -> &'static str {
        match self {
            Self::SlowPdelay => "CORE-01",
            Self::EarlyAsCapable | Self::LateAsCapable => "CORE-03",
            Self::LateResponse => "CORE-04",
            Self::NegativeDelayIncapable => "CORE-05",
            Self::IgnoresMultipleResponders => "CORE-06",
        }
    }

    pub fn describe(self) -> &'static str {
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
        }
    }
}

/// The simulated DUT.
pub struct FaultyDut {
    fault: Option<Fault>,
    mac: MacAddress,
    own: PortIdentity,
    link: Link,
    /// Its clock's offset from simulated time, and its rate's, in parts
    /// per million.
    clock_offset: Nanos,
    clock_ppm: f64,
    /// Time from a request's arrival to its response leaving.
    turnaround: Nanos,
    /// Exchanges of its own requests completed since the link came up.
    exchanges: u32,
}

/// The tokens of frames whose time the DUT wants back.
fn token(message_type: MessageType, sequence: u16) -> u64 {
    (message_type as u64) << 16 | u64::from(sequence)
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

impl FaultyDut {
    pub fn new(fault: Option<Fault>) -> Self {
        let mac = MacAddress([0x02, 0x00, 0x5e, 0x10, 0x00, 0x01]);
        let [a, b, c, d, e, f] = mac.0;
        let own = PortIdentity {
            clock: ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f])),
            port: 1,
        };
        let mut config = Config::default();
        match fault {
            Some(Fault::SlowPdelay) => config.log_interval = 1,
            Some(Fault::IgnoresMultipleResponders) => config.cease_after_multiple = u8::MAX,
            _ => {}
        }
        let turnaround = if fault == Some(Fault::LateResponse) {
            20 * MILLISECOND
        } else {
            200 * MICROSECOND
        };
        Self {
            fault,
            mac,
            own,
            link: Link::new(own, config),
            clock_offset: 37 * SECOND + 123_456,
            clock_ppm: 12.5,
            turnaround,
            exchanges: 0,
        }
    }

    /// Its own clock's time at simulated time `now`.
    fn local(&self, now: Nanos) -> Nanos {
        now + self.clock_offset + (now as f64 * self.clock_ppm * 1e-6) as Nanos
    }

    fn emit(&self, message: &Message, delay: Nanos, stamp: bool, out: &mut Vec<Emission>) {
        let mut payload = vec![0; message.encoded_len()];
        let Ok(length) = message.encode(&mut payload) else {
            return;
        };
        payload.truncate(length);
        out.push(Emission {
            frame: Frame {
                destination: MacAddress(gptp::DESTINATION),
                source: self.mac,
                ethertype: ETHERTYPE_GPTP,
                payload,
            },
            delay,
            token: stamp.then(|| token(message.message_type(), message.header.sequence_id)),
        });
    }
}

impl SimDevice for FaultyDut {
    fn mac(&self) -> MacAddress {
        self.mac
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        self.link
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX))
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if let Some(transmit) = self.link.handle_timeout(duration(now)) {
            self.emit(&transmit.message, 10 * MICROSECOND, transmit.stamp, out);
        }
    }

    fn handle_frame(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        if frame.ethertype != ETHERTYPE_GPTP {
            return;
        }
        let Ok(message) = Message::decode(&frame.payload) else {
            return;
        };
        let completes_exchange = matches!(
            message.body,
            Body::PdelayRespFollowUp { requesting, .. } if requesting == self.own
        );
        if let Some(transmit) = self.link.handle_message(&message, self.local(now)) {
            self.emit(&transmit.message, self.turnaround, transmit.stamp, out);
        }
        if completes_exchange {
            self.exchanges = self.exchanges.saturating_add(1);
        }
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        let message_type = match token >> 16 {
            value if value == MessageType::PdelayReq as u64 => MessageType::PdelayReq,
            value if value == MessageType::PdelayResp as u64 => MessageType::PdelayResp,
            _ => return,
        };
        let sequence = (token & 0xffff) as u16;
        if let Some(transmit) =
            self.link
                .handle_transmit_time(message_type, sequence, self.local(now))
        {
            self.emit(&transmit.message, 50 * MICROSECOND, transmit.stamp, out);
        }
    }

    fn set_link(&mut self, now: Nanos, up: bool) {
        self.link.set_enabled(duration(now), up);
        self.exchanges = 0;
    }

    fn as_capable(&self) -> Option<bool> {
        let as_capable = self.link.as_capable();
        Some(match self.fault {
            Some(Fault::EarlyAsCapable) => as_capable || self.exchanges >= 1,
            Some(Fault::LateAsCapable) => as_capable && self.exchanges >= 6,
            Some(Fault::NegativeDelayIncapable) => {
                as_capable
                    && self
                        .link
                        .measurement()
                        .is_some_and(|measurement| measurement.mean_link_delay >= 0.0)
            }
            _ => as_capable,
        })
    }

    fn link_delay(&self) -> Option<f64> {
        self.link
            .measurement()
            .map(|measurement| measurement.mean_link_delay)
    }
}
