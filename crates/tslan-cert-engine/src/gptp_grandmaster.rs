//! The tester as the grandmaster of gPTP domain 0 on one port: Announce,
//! and Sync with its Follow_Up, at the intervals a test chooses, on a time
//! base the test can step, speed up or slow down, or hand to another
//! grandmaster.
//!
//! It sends; it answers nothing. The link's Pdelay is
//! [`GptpPeer`](crate::peer::GptpPeer)'s, and
//! [`TimePeer`](crate::domain1::TimePeer) runs the two together.

use gptp::message::{Announce, Body, Flags, FollowUpInformation, Header};
use gptp::relay::TimeBase;
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message, MessageType, PortIdentity, Timestamp, Tlv};

use crate::peer::clock_identity;
use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, SECOND};

/// The priority1 the tester announces as grandmaster: better than the 248
/// of an endpoint and the 246 of a bridge, so it is chosen.
pub const GRANDMASTER_PRIORITY1: u8 = 100;

/// The priority1 of a clock that may never be grandmaster.
pub const NOT_GRANDMASTER_CAPABLE: u8 = 255;

/// The control field of each message (IEEE 802.1AS-2020 10.6.2.2.13).
const SYNC_CONTROL: u8 = 0;
const FOLLOW_UP_CONTROL: u8 = 2;
const ANNOUNCE_CONTROL: u8 = 5;

/// timeSource of a grandmaster on its own oscillator.
const INTERNAL_OSCILLATOR: u8 = 0xa0;

/// cumulativeScaledRateOffset's scale: 2^41.
const RATE_SCALE: f64 = (1u64 << 41) as f64;

/// The seconds between the PTP epoch and the time the tester's
/// grandmaster starts from, about 2024, so its time looks like TAI.
const START_SECONDS: i128 = 1_700_000_000;

/// 2^log seconds, in nanoseconds.
pub fn interval(log: i8) -> Nanos {
    let log = i32::from(log.clamp(-20, 20));
    if log >= 0 {
        SECOND << log
    } else {
        SECOND >> -log
    }
}

/// What the tester's grandmaster sent, given to the test as it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// An Announce, and when it left.
    Announce { sequence: u16, time: Nanos },
    /// A Sync and its Follow_Up, the time the Sync left, and the time the
    /// Follow_Up says it left.
    Sync {
        sequence: u16,
        time: Nanos,
        origin: Nanos,
    },
}

/// The tester's domain 0 grandmaster on one port.
pub struct Domain0Grandmaster {
    port: PortIndex,
    mac: MacAddress,
    own: PortIdentity,
    /// The grandmaster it announces: itself, or, after
    /// [`change_grandmaster`](Self::change_grandmaster), one it seems to
    /// relay from one step away.
    pub grandmaster: ClockIdentity,
    /// What it announces of itself.
    pub priority1: u8,
    pub priority2: u8,
    /// log2 of the seconds between its Announce, and its Sync.
    pub log_announce_interval: i8,
    pub log_sync_interval: i8,
    /// Whether it sends Announce now.
    pub announcing: bool,
    /// Whether it sends Sync and Follow_Up now.
    pub syncing: bool,
    time_base: TimeBase,
    time_base_indicator: u16,
    last_phase_change: i128,
    last_frequency_change: i32,
    next_announce: Option<Nanos>,
    next_sync: Option<Nanos>,
    announce_sequence: u16,
    sync_sequence: u16,
}

fn encode(message: &Message) -> Vec<u8> {
    let mut payload = vec![0; message.encoded_len()];
    let length = message.encode(&mut payload).unwrap_or(0);
    payload.truncate(length);
    payload
}

impl Domain0Grandmaster {
    /// A grandmaster on `port` with the default intervals, 1 s for Announce
    /// and 125 ms for Sync, priority1 [`GRANDMASTER_PRIORITY1`], and a
    /// time that runs at the tester's rate. It sends from now.
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        let mac = harness.mac(port);
        let clock = clock_identity(mac);
        let now = harness.now();
        Self {
            port,
            mac,
            own: PortIdentity { clock, port: 1 },
            grandmaster: clock,
            priority1: GRANDMASTER_PRIORITY1,
            priority2: 248,
            log_announce_interval: 0,
            log_sync_interval: -3,
            announcing: true,
            syncing: true,
            time_base: TimeBase {
                local: now,
                time: START_SECONDS * SECOND + now,
                rate: 1.0,
            },
            time_base_indicator: 0,
            last_phase_change: 0,
            last_frequency_change: 0,
            next_announce: Some(now),
            next_sync: Some(now),
            announce_sequence: 0,
            sync_sequence: 0,
        }
    }

    /// The tester port it sends on.
    pub fn port(&self) -> PortIndex {
        self.port
    }

    /// Its time when the tester's clock reads `local`.
    pub fn time(&self, local: Nanos) -> Nanos {
        self.time_base.at(local)
    }

    /// Its rate over the tester's clock.
    pub fn rate(&self) -> f64 {
        self.time_base.rate
    }

    fn set_time_base(&mut self, time_base: TimeBase) {
        let local = self.time_base.local.max(time_base.local);
        let phase = time_base.at(local) - self.time_base.at(local);
        self.last_phase_change = phase << 16;
        self.last_frequency_change =
            ((time_base.rate / self.time_base.rate - 1.0) * RATE_SCALE) as i32;
        self.time_base_indicator = self.time_base_indicator.wrapping_add(1);
        self.time_base = time_base;
    }

    /// Steps its time by `by` at `now`.
    pub fn step(&mut self, now: Nanos, by: Nanos) {
        let time_base = TimeBase {
            local: now,
            time: self.time_base.at(now) + by,
            rate: self.time_base.rate,
        };
        self.set_time_base(time_base);
    }

    /// From `now`, runs `ppm` parts per million faster than the tester's
    /// clock (slower when negative).
    pub fn set_rate(&mut self, now: Nanos, ppm: f64) {
        let time_base = TimeBase {
            local: now,
            time: self.time_base.at(now),
            rate: 1.0 + ppm * 1e-6,
        };
        self.set_time_base(time_base);
    }

    /// Announces `grandmaster` from now, as a bridge does when the
    /// grandmaster behind it changes, with its time `step` from the old
    /// one's.
    pub fn change_grandmaster(&mut self, now: Nanos, grandmaster: ClockIdentity, step: Nanos) {
        self.grandmaster = grandmaster;
        self.step(now, step);
        self.next_announce = Some(now);
    }

    /// Starts sending again from `now`, as after its link came back.
    pub fn restart(&mut self, now: Nanos) {
        self.next_announce = Some(now);
        self.next_sync = Some(now);
    }

    /// When it next sends something.
    pub fn next_due(&self) -> Option<Nanos> {
        let announce = self.next_announce.filter(|_| self.announcing);
        let sync = self.next_sync.filter(|_| self.syncing);
        match (announce, sync) {
            (Some(announce), Some(sync)) => Some(announce.min(sync)),
            (announce, None) => announce,
            (None, sync) => sync,
        }
    }

    fn header(&self, sequence: u16, flags: u16, control: u8, log_interval: i8) -> Header {
        Header {
            major_sdo_id: 1,
            minor_version: 0,
            version: 2,
            domain: 0,
            minor_sdo_id: 0,
            flags: Flags(flags),
            correction: 0,
            type_specific: 0,
            source: self.own,
            sequence_id: sequence,
            control,
            log_interval,
        }
    }

    fn frame(&self, message: &Message) -> Frame {
        Frame {
            destination: MacAddress(gptp::DESTINATION),
            source: self.mac,
            ethertype: ETHERTYPE_GPTP,
            payload: encode(message),
        }
    }

    /// The Announce it sends now.
    pub fn announce(&self, sequence: u16) -> Vec<u8> {
        let relayed = self.grandmaster != self.own.clock;
        let mut path = self.grandmaster.0.to_be_bytes().to_vec();
        if relayed {
            path.extend_from_slice(&self.own.clock.0.to_be_bytes());
        }
        let Some(tlv) = Tlv::path_trace(&path) else {
            return Vec::new();
        };
        let mut tlvs = vec![0; tlv.encoded_len()];
        if tlv.encode(&mut tlvs).is_err() {
            return Vec::new();
        }
        let message = Message {
            header: self.header(
                sequence,
                Flags::PTP_TIMESCALE,
                ANNOUNCE_CONTROL,
                self.log_announce_interval,
            ),
            body: Body::Announce(Announce {
                origin: Timestamp::default(),
                current_utc_offset: 37,
                reserved: 0,
                priority1: self.priority1,
                clock_class: 248,
                clock_accuracy: 0xfe,
                offset_scaled_log_variance: 0x436a,
                priority2: self.priority2,
                grandmaster: self.grandmaster,
                steps_removed: u16::from(relayed),
                time_source: INTERNAL_OSCILLATOR,
            }),
            tlvs: &tlvs,
        };
        encode(&message)
    }

    /// Sends what is due at the harness's time, if anything: an Announce,
    /// or a Sync and its Follow_Up.
    pub fn send_due(&mut self, harness: &mut dyn Harness) -> Result<Option<Sent>, HarnessError> {
        let now = harness.now();
        if self.announcing
            && let Some(due) = self.next_announce.filter(|due| *due <= now)
        {
            let every = interval(self.log_announce_interval);
            self.next_announce = Some(if now - due < every {
                due + every
            } else {
                now + every
            });
            self.announce_sequence = self.announce_sequence.wrapping_add(1);
            let sequence = self.announce_sequence;
            let frame = Frame {
                destination: MacAddress(gptp::DESTINATION),
                source: self.mac,
                ethertype: ETHERTYPE_GPTP,
                payload: self.announce(sequence),
            };
            let time = harness.send(self.port, &frame)?;
            return Ok(Some(Sent::Announce { sequence, time }));
        }
        if self.syncing
            && let Some(due) = self.next_sync.filter(|due| *due <= now)
        {
            let every = interval(self.log_sync_interval);
            self.next_sync = Some(if now - due < every {
                due + every
            } else {
                now + every
            });
            self.sync_sequence = self.sync_sequence.wrapping_add(1);
            let sequence = self.sync_sequence;
            let sync = Message {
                header: self.header(
                    sequence,
                    Flags::TWO_STEP | Flags::PTP_TIMESCALE,
                    SYNC_CONTROL,
                    self.log_sync_interval,
                ),
                body: Body::Sync {
                    origin: Timestamp::default(),
                },
                tlvs: &[],
            };
            let time = harness.send(self.port, &self.frame(&sync))?;
            let origin = self.time_base.at(time);
            let information = FollowUpInformation {
                cumulative_scaled_rate_offset: ((self.time_base.rate - 1.0) * RATE_SCALE) as i32,
                gm_time_base_indicator: self.time_base_indicator,
                last_gm_phase_change: self.last_phase_change,
                scaled_last_gm_freq_change: self.last_frequency_change,
            };
            let mut tlv = [0; 32];
            let length = Tlv::FollowUpInformation(information)
                .encode(&mut tlv)
                .unwrap_or(0);
            let follow_up = Message {
                header: self.header(
                    sequence,
                    Flags::PTP_TIMESCALE,
                    FOLLOW_UP_CONTROL,
                    self.log_sync_interval,
                ),
                body: Body::FollowUp {
                    precise_origin: Timestamp::from_nanos(origin).unwrap_or_default(),
                },
                tlvs: &tlv[..length],
            };
            harness.send(self.port, &self.frame(&follow_up))?;
            return Ok(Some(Sent::Sync {
                sequence,
                time,
                origin,
            }));
        }
        Ok(None)
    }
}

/// Whether a message is one of domain 0's, other than the link's Pdelay.
pub fn is_domain0_time(message: &Message) -> bool {
    message.header.major_sdo_id == 1
        && message.header.domain == 0
        && matches!(
            message.message_type(),
            MessageType::Announce | MessageType::Sync | MessageType::FollowUp
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Emission, SimConfig, SimDevice, SimHarness};

    struct Quiet;

    impl SimDevice for Quiet {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            MacAddress([2, 0, 0, 0, 0, 9])
        }
        fn poll_timeout(&self) -> Option<Nanos> {
            None
        }
        fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}
        fn handle_frame(&mut self, _: Nanos, _: PortIndex, _: &Frame, _: &mut Vec<Emission>) {}
        fn handle_transmitted(&mut self, _: Nanos, _: u64, _: &mut Vec<Emission>) {}
        fn set_link(&mut self, _: Nanos, _: PortIndex, _: bool) {}
    }

    #[test]
    fn sends_at_its_intervals_on_a_time_it_can_step() {
        let mut harness = SimHarness::new(Box::new(Quiet), SimConfig::default());
        let mut grandmaster = Domain0Grandmaster::new(&harness, 0);
        let start = harness.now();
        let mut announces = 0;
        let mut syncs = Vec::new();
        while harness.now() < start + 2 * SECOND {
            let due = grandmaster.next_due().expect("something due");
            harness.wait_until(due).expect("time passes");
            match grandmaster.send_due(&mut harness).expect("sent") {
                Some(Sent::Announce { .. }) => announces += 1,
                Some(Sent::Sync { time, origin, .. }) => syncs.push((time, origin)),
                None => {}
            }
        }
        assert_eq!(announces, 3);
        assert_eq!(syncs.len(), 16);
        let (first_time, first_origin) = syncs[0];
        assert_eq!(first_origin - first_time, START_SECONDS * SECOND);
        let now = harness.now();
        grandmaster.step(now, 1_000);
        assert_eq!(grandmaster.time(now), START_SECONDS * SECOND + now + 1_000);
        grandmaster.set_rate(now, 100.0);
        let later = grandmaster.time(now + SECOND) - grandmaster.time(now);
        assert!((later - SECOND - 100_000).abs() <= 1, "{later}");
    }
}
