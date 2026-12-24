//! The DUT's domain 0 beyond its link's Pdelay: the BTCA of an end
//! station with one port, and Announce, Sync and Follow_Up as grandmaster,
//! with the faults of CORE-02. It also follows the grandmaster's time,
//! noting each step and rate change, so that a domain 1 fault can wrongly
//! take them on (CORE-26).

use ::gptp::message::{Announce, Body, Flags, FollowUpInformation, Header};
use ::gptp::{Message, MessageType, PortIdentity, Timestamp, Tlv};
use tslan_cert_engine::gptp_grandmaster::interval;
use tslan_cert_engine::pics::Pics;
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::{MICROSECOND, MacAddress, Nanos, PortIndex};

use crate::FaultyDut;
use crate::gptp::{ETHERTYPE, GptpFault};

/// A clock as the BTCA ranks it, lower first: priority1, clockClass,
/// clockAccuracy, offsetScaledLogVariance, priority2, clockIdentity.
type Rank = (u8, u8, u8, u16, u8, u64);

/// The control field of each message.
const SYNC_CONTROL: u8 = 0;
const FOLLOW_UP_CONTROL: u8 = 2;
const ANNOUNCE_CONTROL: u8 = 5;

/// A jump in the grandmaster's time, from one Sync to the next, larger
/// than this is taken for a step or a change of rate.
const DISTURBANCE: Nanos = MICROSECOND;

/// What the port last heard in an Announce, while it lasts.
#[derive(Debug, Clone, Copy)]
struct Heard {
    rank: Rank,
    source: PortIdentity,
    expires: Nanos,
}

/// The grandmaster's last Sync, waiting for its Follow_Up.
#[derive(Debug, Clone, Copy)]
struct Upstream {
    sequence: u16,
    source: PortIdentity,
    /// Its arrival on the DUT's clock.
    arrival: Nanos,
}

/// The DUT's domain 0, beyond the link.
pub(crate) struct Domain0 {
    priority1: u8,
    log_announce_interval: i8,
    log_sync_interval: i8,
    /// The time between Announces it sends: its interval, or with the
    /// `slow-announce` fault twice that.
    announce_every: Nanos,
    announce_receipt_timeout: u8,
    sync_receipt_timeout: u8,
    heard: Option<Heard>,
    /// The path trace of that Announce.
    heard_path: Vec<u64>,
    sync_expires: Option<Nanos>,
    was_capable: bool,
    /// Until when it only listens, after its port became asCapable, so the
    /// grandmaster's Announce reaches it before it leads.
    listening_until: Option<Nanos>,
    leading: bool,
    next_announce: Option<Nanos>,
    next_sync: Option<Nanos>,
    announce_sequence: u16,
    sync_sequence: u16,
    upstream: Option<Upstream>,
    /// The last Sync's arrival on the DUT's clock and the grandmaster's
    /// time then, and the grandmaster's rate over the DUT's clock.
    sample: Option<(Nanos, Nanos)>,
    rate: Option<f64>,
    /// The steps and rate changes of domain 0's time seen so far, added
    /// up, in nanoseconds.
    disturbance: Nanos,
    /// The grandmaster it takes its time from, itself when it leads.
    grandmaster: Option<u64>,
    /// When the grandmaster last changed from one to another, which sets
    /// its talker's `tu` for a while (AVB Core §2.3).
    grandmaster_changed: Option<Nanos>,
    /// When it last lost the grandmaster it heard.
    grandmaster_lost: Option<Nanos>,
}

impl Domain0 {
    pub(crate) fn new(pics: &Pics, fault: Option<GptpFault>) -> Self {
        let log_announce_interval = 0;
        let announce_every = match fault {
            Some(GptpFault::SlowAnnounce) => 2 * interval(log_announce_interval),
            _ => interval(log_announce_interval),
        };
        Self {
            priority1: pics.gptp.priority1,
            log_announce_interval,
            log_sync_interval: -3,
            announce_every,
            announce_receipt_timeout: match fault {
                Some(GptpFault::EarlyAnnounceTimeout) => 2,
                _ => 3,
            },
            sync_receipt_timeout: match fault {
                Some(GptpFault::LateSyncTimeout) => 7,
                _ => 3,
            },
            heard: None,
            heard_path: Vec::new(),
            sync_expires: None,
            was_capable: false,
            listening_until: None,
            leading: false,
            next_announce: None,
            next_sync: None,
            announce_sequence: 0,
            sync_sequence: 0,
            upstream: None,
            sample: None,
            rate: None,
            disturbance: 0,
            grandmaster: None,
            grandmaster_changed: None,
            grandmaster_lost: None,
        }
    }

    /// The steps and rate changes of domain 0's time seen so far, added up.
    pub(crate) fn disturbance(&self) -> Nanos {
        self.disturbance
    }

    /// When it is next due.
    pub(crate) fn poll_timeout(&self) -> Option<Nanos> {
        [
            self.heard.map(|heard| heard.expires),
            self.sync_expires,
            self.listening_until,
            self.next_announce,
            self.next_sync,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Takes a sample of the grandmaster's time: `arrival` on the DUT's
    /// clock, `time` the grandmaster's then.
    fn take_sample(&mut self, arrival: Nanos, time: Nanos) {
        if let Some((previous_arrival, previous_time)) = self.sample {
            let local = arrival - previous_arrival;
            let grandmaster = time - previous_time;
            if local > 0 {
                match self.rate {
                    Some(rate) => {
                        let jump = grandmaster - (local as f64 * rate) as Nanos;
                        if jump.abs() > DISTURBANCE {
                            self.disturbance += jump;
                        } else {
                            self.rate = Some(grandmaster as f64 / local as f64);
                        }
                    }
                    None => self.rate = Some(grandmaster as f64 / local as f64),
                }
            }
        }
        self.sample = Some((arrival, time));
    }
}

fn rank_of(announce: &Announce) -> Rank {
    (
        announce.priority1,
        announce.clock_class,
        announce.clock_accuracy,
        announce.offset_scaled_log_variance,
        announce.priority2,
        announce.grandmaster.0,
    )
}

fn encode(message: &Message) -> Option<Vec<u8>> {
    let mut payload = vec![0; message.encoded_len()];
    let length = message.encode(&mut payload).ok()?;
    payload.truncate(length);
    Some(payload)
}

impl FaultyDut {
    /// The domain 0 time at `now`: its grandmaster's while it follows one,
    /// else its own clock's.
    pub(crate) fn domain0_time(&self, now: Nanos) -> Nanos {
        let local = self.local(now);
        match self.domain0.sample {
            Some((arrival, time)) if !self.domain0.leading => {
                let elapsed = (local - arrival) as f64 * self.domain0.rate.unwrap_or(1.0);
                time + elapsed as Nanos
            }
            _ => local,
        }
    }

    fn own_rank(&self) -> Rank {
        (
            self.domain0.priority1,
            248,
            0xfe,
            0x436a,
            248,
            self.gptp.own.clock.0,
        )
    }

    fn domain0_header(&self, sequence: u16, flags: u16, control: u8, log_interval: i8) -> Header {
        Header {
            major_sdo_id: 1,
            minor_version: 0,
            version: 2,
            domain: 0,
            minor_sdo_id: 0,
            flags: Flags(flags),
            correction: 0,
            type_specific: 0,
            source: self.gptp.own,
            sequence_id: sequence,
            control,
            log_interval,
        }
    }

    fn emit_domain0(&self, message: &Message, token: Option<u64>, out: &mut Vec<Emission>) {
        if let Some(payload) = encode(message) {
            self.emit(
                MacAddress(::gptp::DESTINATION),
                ETHERTYPE,
                payload,
                10 * MICROSECOND,
                token,
                out,
            );
        }
    }

    pub(crate) fn domain0_poll_timeout(&self) -> Option<Nanos> {
        self.domain0.poll_timeout()
    }

    pub(crate) fn set_domain0_link(&mut self, now: Nanos, _port: PortIndex, _up: bool) {
        self.refresh_domain0(now);
    }

    /// Ages what it heard, and chooses whether it leads.
    pub(crate) fn refresh_domain0(&mut self, now: Nanos) {
        let capable = self.gptp.link.as_capable();
        let had_heard = self.domain0.heard.is_some();
        let domain0 = &mut self.domain0;
        if capable && !domain0.was_capable && !domain0.leading {
            domain0.listening_until = Some(
                now + interval(domain0.log_announce_interval)
                    * Nanos::from(domain0.announce_receipt_timeout),
            );
        }
        if !capable {
            domain0.heard = None;
            domain0.sync_expires = None;
            domain0.upstream = None;
            domain0.listening_until = None;
        }
        domain0.was_capable = capable;
        if domain0.heard.is_some_and(|heard| heard.expires <= now) {
            domain0.heard = None;
            domain0.sync_expires = None;
        }
        if domain0.sync_expires.is_some_and(|expires| expires <= now) {
            // IEEE 802.1AS-2020 10.3.11: no Sync for too long ages what the
            // port heard, as no Announce would.
            domain0.heard = None;
            domain0.sync_expires = None;
        }
        if domain0.listening_until.is_some_and(|until| until <= now) {
            domain0.listening_until = None;
        }
        let own = self.own_rank();
        let domain0 = &mut self.domain0;
        let leads = domain0.priority1 < 255
            && capable
            && domain0.listening_until.is_none()
            && domain0.heard.is_none_or(|heard| own < heard.rank);
        if leads && !domain0.leading {
            domain0.next_announce = Some(now);
            domain0.next_sync = Some(now);
        } else if !leads {
            domain0.next_announce = None;
            domain0.next_sync = None;
        }
        domain0.leading = leads;
        if had_heard && domain0.heard.is_none() {
            domain0.grandmaster_lost = Some(now);
        }
        let current = if leads {
            Some(own.5)
        } else {
            domain0.heard.map(|heard| heard.rank.5)
        };
        if current != domain0.grandmaster {
            if domain0.grandmaster.is_some() && current.is_some() {
                domain0.grandmaster_changed = Some(now);
            }
            domain0.grandmaster = current;
        }
    }

    /// Its current grandmaster's clock identity, if it has one.
    pub(crate) fn grandmaster(&self) -> Option<u64> {
        self.domain0.grandmaster
    }

    /// The clock identities that time comes to it through, from its
    /// grandmaster's to its own.
    pub(crate) fn time_path(&self) -> Vec<u64> {
        let mut path = match self.domain0.heard {
            Some(_) if !self.domain0.leading => self.domain0.heard_path.clone(),
            _ => Vec::new(),
        };
        path.push(self.gptp.own.clock.0);
        path
    }

    /// Since when the grandmaster has been another, if it changed.
    pub(crate) fn grandmaster_changed(&self) -> Option<Nanos> {
        self.domain0.grandmaster_changed
    }

    /// When it last lost the grandmaster it heard.
    pub(crate) fn grandmaster_lost(&self) -> Option<Nanos> {
        self.domain0.grandmaster_lost
    }

    pub(crate) fn handle_domain0_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.refresh_domain0(now);
        if self.domain0.next_announce.is_some_and(|due| due <= now) {
            self.send_domain0_announce(now, out);
        }
        if let Some(due) = self.domain0.next_sync.filter(|due| *due <= now) {
            let every = interval(self.domain0.log_sync_interval);
            self.domain0.next_sync = Some(if now - due < every {
                due + every
            } else {
                now + every
            });
            self.domain0.sync_sequence = self.domain0.sync_sequence.wrapping_add(1);
            let sequence = self.domain0.sync_sequence;
            let sync = Message {
                header: self.domain0_header(
                    sequence,
                    Flags::TWO_STEP | Flags::PTP_TIMESCALE,
                    SYNC_CONTROL,
                    self.domain0.log_sync_interval,
                ),
                body: Body::Sync {
                    origin: Timestamp::default(),
                },
                tlvs: &[],
            };
            let token = (MessageType::Sync as u64) << 16 | u64::from(sequence);
            self.emit_domain0(&sync, Some(token), out);
        }
    }

    fn send_domain0_announce(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let every = self.domain0.announce_every;
        let due = self.domain0.next_announce.unwrap_or(now);
        self.domain0.next_announce = Some(if now - due < every {
            due + every
        } else {
            now + every
        });
        self.domain0.announce_sequence = self.domain0.announce_sequence.wrapping_add(1);
        let path = self.gptp.own.clock.0.to_be_bytes();
        let Some(tlv) = Tlv::path_trace(&path) else {
            return;
        };
        let mut tlvs = vec![0; tlv.encoded_len()];
        if tlv.encode(&mut tlvs).is_err() {
            return;
        }
        let message = Message {
            header: self.domain0_header(
                self.domain0.announce_sequence,
                Flags::PTP_TIMESCALE,
                ANNOUNCE_CONTROL,
                self.domain0.log_announce_interval,
            ),
            body: Body::Announce(Announce {
                origin: Timestamp::default(),
                current_utc_offset: 37,
                reserved: 0,
                priority1: self.domain0.priority1,
                clock_class: 248,
                clock_accuracy: 0xfe,
                offset_scaled_log_variance: 0x436a,
                priority2: 248,
                grandmaster: self.gptp.own.clock,
                steps_removed: 0,
                time_source: 0xa0,
            }),
            tlvs: &tlvs,
        };
        self.emit_domain0(&message, None, out);
    }

    /// The Follow_Up of its own Sync, which left at `now`.
    pub(crate) fn handle_domain0_transmitted(
        &mut self,
        now: Nanos,
        sequence: u16,
        out: &mut Vec<Emission>,
    ) {
        if !self.domain0.leading {
            return;
        }
        let mut tlv = [0; 32];
        let length = Tlv::FollowUpInformation(FollowUpInformation::default())
            .encode(&mut tlv)
            .unwrap_or(0);
        let follow_up = Message {
            header: self.domain0_header(
                sequence,
                Flags::PTP_TIMESCALE,
                FOLLOW_UP_CONTROL,
                self.domain0.log_sync_interval,
            ),
            body: Body::FollowUp {
                precise_origin: Timestamp::from_nanos(self.local(now)).unwrap_or_default(),
            },
            tlvs: &tlv[..length],
        };
        self.emit_domain0(&follow_up, None, out);
    }

    /// An Announce, Sync or Follow_Up of domain 0 from the neighbor.
    pub(crate) fn handle_domain0_message(&mut self, now: Nanos, message: &Message) {
        if message.header.source.clock == self.gptp.own.clock {
            return;
        }
        let capable = self.gptp.link.as_capable();
        match message.body {
            Body::Announce(announce) => {
                let looped = message
                    .path_trace()
                    .is_some_and(|path| path.iter().any(|clock| clock == self.gptp.own.clock));
                if !capable || looped || announce.steps_removed >= 255 {
                    return;
                }
                let lasts = interval(message.header.log_interval)
                    * Nanos::from(self.domain0.announce_receipt_timeout);
                self.domain0.heard_path = message
                    .path_trace()
                    .map(|path| path.iter().map(|clock| clock.0).collect())
                    .unwrap_or_else(|| vec![announce.grandmaster.0]);
                self.domain0.heard = Some(Heard {
                    rank: rank_of(&announce),
                    source: message.header.source,
                    expires: now + lasts,
                });
                self.refresh_domain0(now);
            }
            Body::Sync { .. } => {
                let from_grandmaster = self
                    .domain0
                    .heard
                    .is_some_and(|heard| heard.source == message.header.source)
                    && !self.domain0.leading;
                if !capable || !from_grandmaster || !message.header.flags.two_step() {
                    return;
                }
                let lasts = interval(message.header.log_interval)
                    * Nanos::from(self.domain0.sync_receipt_timeout);
                self.domain0.sync_expires = Some(now + lasts);
                self.domain0.upstream = Some(Upstream {
                    sequence: message.header.sequence_id,
                    source: message.header.source,
                    arrival: self.local(now),
                });
            }
            Body::FollowUp { precise_origin } => {
                let Some(upstream) = self.domain0.upstream else {
                    return;
                };
                if upstream.sequence != message.header.sequence_id
                    || upstream.source != message.header.source
                {
                    return;
                }
                self.domain0.upstream = None;
                let delay = self
                    .gptp
                    .link
                    .measurement()
                    .map_or(0.0, |measured| measured.mean_link_delay);
                let time = precise_origin.nanos()
                    + ::gptp::link::correction_nanos(message.header.correction)
                    + delay as Nanos;
                self.domain0.take_sample(upstream.arrival, time);
                self.follow_domain0_disturbance();
            }
            _ => {}
        }
    }
}
