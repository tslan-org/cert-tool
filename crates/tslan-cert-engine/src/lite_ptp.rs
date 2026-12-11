//! The AVB Lite PTP profile (AVB Lite profile 1.0, 5): IEEE 1588 over
//! Layer 2 to `01:1B:19:00:00:00`, with end-to-end delay measurement.
//!
//! - [`LiteGrandmaster`]: a grandmaster of the profile, two-step, which
//!   announces its link speed in the Grandmaster Link TLV and answers
//!   `Delay_Req`, unicast ones unicast. It does no I/O: the caller hands it
//!   the times and sends what it gives back. The tester runs one in
//!   [`LitePtpPeer`]; the simulated DUT runs one too.
//! - [`LitePtpPeer`]: the tester's PTP on one port: a grandmaster when
//!   one is set, priority-tagged or not, and a follower that measures the
//!   DUT's time when the DUT is the grandmaster.

use std::collections::VecDeque;

use gptp::message::{Announce, Body, Flags, Header, Message, MessageType, PortIdentity, Timestamp};
use gptp::relay::SystemIdentity;
use gptp::{ClockIdentity, ETHERTYPE_GPTP};

use crate::lite::{PTP_DESTINATION, PTP_PRIORITY, VlanTag, tagged_frame, untag};
use crate::peer::{Control, RunEnd};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

/// How often a grandmaster sends Sync, Announce, and a follower
/// `Delay_Req` (profile 5).
pub const SYNC_INTERVAL: Nanos = 125 * MILLISECOND;
pub const ANNOUNCE_INTERVAL: Nanos = SECOND;
pub const DELAY_REQ_INTERVAL: Nanos = SECOND;

/// How long a follower keeps a grandmaster it hears nothing from: three
/// Announce intervals.
pub const ANNOUNCE_TIMEOUT: Nanos = 3 * ANNOUNCE_INTERVAL;

/// The default priority1 of an endpoint its manufacturer intends to be
/// grandmaster, of another grandmaster-capable endpoint, and of one that
/// cannot be grandmaster (profile 5); and the default priority2.
pub const PRIORITY1_INTENDED: u8 = 246;
pub const PRIORITY1_CAPABLE: u8 = 248;
pub const PRIORITY1_INCAPABLE: u8 = 255;
pub const PRIORITY2: u8 = 248;

/// The tag PTP carries when it is tagged: VLAN 0, priority 7 (profile 5).
pub fn ptp_tag() -> VlanTag {
    VlanTag::new(PTP_PRIORITY, 0)
}

/// The PTP message's controlField values (IEEE 1588-2019, Table 42).
const CONTROL_SYNC: u8 = 0;
const CONTROL_DELAY_REQ: u8 = 1;
const CONTROL_FOLLOW_UP: u8 = 2;
const CONTROL_DELAY_RESP: u8 = 3;
const CONTROL_OTHER: u8 = 5;

/// logMessageInterval of each message the grandmaster sends.
const LOG_SYNC: i8 = -3;
const LOG_ANNOUNCE: i8 = 0;
const LOG_DELAY_RESP: i8 = 0;
/// logMessageInterval of a message with no interval to give.
const NO_INTERVAL: i8 = 0x7f;

/// A header of the profile: domain 0, majorSdoId 0, PTP version 2.
pub fn header(
    source: PortIdentity,
    sequence: u16,
    control: u8,
    log_interval: i8,
    flags: u16,
) -> Header {
    Header {
        major_sdo_id: 0,
        minor_version: 0,
        version: 2,
        domain: 0,
        minor_sdo_id: 0,
        flags: Flags(flags),
        correction: 0,
        type_specific: 0,
        source,
        sequence_id: sequence,
        control,
        log_interval,
    }
}

/// The octets of a message, after the Ethernet header.
pub fn encode(message: &Message) -> Option<Vec<u8>> {
    let mut out = vec![0; message.encoded_len()];
    let length = message.encode(&mut out).ok()?;
    out.truncate(length);
    Some(out)
}

fn timestamp(time: Nanos) -> Timestamp {
    Timestamp::from_nanos(time.max(0)).unwrap_or_default()
}

/// A PTP message to send, and whether the sender wants its transmit time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtpTransmit {
    pub destination: MacAddress,
    /// The message, after the Ethernet header.
    pub payload: Vec<u8>,
    /// Set for a Sync, whose time the grandmaster needs for its Follow_Up.
    pub stamp: Option<(MessageType, u16)>,
}

/// A grandmaster of the AVB Lite PTP profile, two-step.
///
/// Scheduling times (`now`) are the caller's own, and time stamps are the
/// grandmaster's time, which the caller converts to.
#[derive(Debug, Clone)]
pub struct LiteGrandmaster {
    identity: PortIdentity,
    priority1: u8,
    /// Its link speed in Mb/s, for the Grandmaster Link TLV; none sends no
    /// TLV.
    link_speed: Option<u32>,
    announce_sequence: u16,
    sync_sequence: u16,
    sync_interval: Nanos,
    next_announce: Option<Nanos>,
    next_sync: Option<Nanos>,
    outgoing: VecDeque<PtpTransmit>,
}

impl LiteGrandmaster {
    pub fn new(clock: ClockIdentity, priority1: u8, link_speed: Option<u32>) -> Self {
        Self {
            identity: PortIdentity { clock, port: 1 },
            priority1,
            link_speed,
            announce_sequence: 0,
            sync_sequence: 0,
            sync_interval: SYNC_INTERVAL,
            next_announce: None,
            next_sync: None,
            outgoing: VecDeque::new(),
        }
    }

    pub fn identity(&self) -> PortIdentity {
        self.identity
    }

    /// Its identity as the BTCA ranks it.
    pub fn system(&self) -> SystemIdentity {
        SystemIdentity {
            priority1: self.priority1,
            clock_class: 248,
            clock_accuracy: 0xfe,
            offset_scaled_log_variance: 0xffff,
            priority2: PRIORITY2,
            clock: self.identity.clock,
        }
    }

    pub fn set_link_speed(&mut self, link_speed: Option<u32>) {
        self.link_speed = link_speed;
    }

    /// Sends Sync at another interval than the profile's 125 ms.
    pub fn set_sync_interval(&mut self, interval: Nanos) {
        self.sync_interval = interval;
    }

    /// Starts sending Announce and Sync, the first now.
    pub fn start(&mut self, now: Nanos) {
        self.next_announce = Some(now);
        self.next_sync = Some(now);
    }

    /// Stops sending, and drops what was still to go.
    pub fn stop(&mut self) {
        self.next_announce = None;
        self.next_sync = None;
        self.outgoing.clear();
    }

    pub fn running(&self) -> bool {
        self.next_sync.is_some()
    }

    pub fn poll_timeout(&self) -> Option<Nanos> {
        match (self.next_announce, self.next_sync) {
            (Some(announce), Some(sync)) => Some(announce.min(sync)),
            (announce, sync) => announce.or(sync),
        }
    }

    /// Queues the Announce and Sync due by `now`.
    pub fn handle_timeout(&mut self, now: Nanos) {
        if let Some(due) = self.next_announce
            && due <= now
        {
            self.next_announce = Some(due + ANNOUNCE_INTERVAL);
            self.queue_announce();
        }
        if let Some(due) = self.next_sync
            && due <= now
        {
            self.next_sync = Some(due + self.sync_interval);
            self.sync_sequence = self.sync_sequence.wrapping_add(1);
            let sequence = self.sync_sequence;
            let message = Message {
                header: header(
                    self.identity,
                    sequence,
                    CONTROL_SYNC,
                    LOG_SYNC,
                    Flags::TWO_STEP | Flags::PTP_TIMESCALE,
                ),
                body: Body::Sync {
                    origin: Timestamp::default(),
                },
                tlvs: &[],
            };
            if let Some(payload) = encode(&message) {
                self.outgoing.push_back(PtpTransmit {
                    destination: PTP_DESTINATION,
                    payload,
                    stamp: Some((MessageType::Sync, sequence)),
                });
            }
        }
    }

    fn queue_announce(&mut self) {
        self.announce_sequence = self.announce_sequence.wrapping_add(1);
        let system = self.system();
        let tlv = self.link_speed.map(gptp::lite::grandmaster_link_tlv);
        let message = Message {
            header: header(
                self.identity,
                self.announce_sequence,
                CONTROL_OTHER,
                LOG_ANNOUNCE,
                Flags::PTP_TIMESCALE,
            ),
            body: Body::Announce(Announce {
                origin: Timestamp::default(),
                current_utc_offset: 37,
                reserved: 0,
                priority1: system.priority1,
                clock_class: system.clock_class,
                clock_accuracy: system.clock_accuracy,
                offset_scaled_log_variance: system.offset_scaled_log_variance,
                priority2: system.priority2,
                grandmaster: system.clock,
                steps_removed: 0,
                time_source: 0xa0,
            }),
            tlvs: tlv.as_ref().map_or(&[], |tlv| tlv.as_slice()),
        };
        if let Some(payload) = encode(&message) {
            self.outgoing.push_back(PtpTransmit {
                destination: PTP_DESTINATION,
                payload,
                stamp: None,
            });
        }
    }

    /// A Sync it sent left at `time`, its own time: the Follow_Up follows.
    pub fn handle_sync_sent(&mut self, sequence: u16, time: Nanos) {
        let message = Message {
            header: header(
                self.identity,
                sequence,
                CONTROL_FOLLOW_UP,
                LOG_SYNC,
                Flags::PTP_TIMESCALE,
            ),
            body: Body::FollowUp {
                precise_origin: timestamp(time),
            },
            tlvs: &[],
        };
        if let Some(payload) = encode(&message) {
            self.outgoing.push_back(PtpTransmit {
                destination: PTP_DESTINATION,
                payload,
                stamp: None,
            });
        }
    }

    /// A `Delay_Req` arrived from `source` at `received`, its own time;
    /// `unicast` when it came to the grandmaster's own address, which the
    /// answer then goes to the requester's. Whether it was one to answer.
    pub fn handle_delay_req(
        &mut self,
        source: MacAddress,
        unicast: bool,
        payload: &[u8],
        received: Nanos,
    ) -> bool {
        if !self.running() {
            return false;
        }
        let Ok(request) = Message::decode(payload) else {
            return false;
        };
        if !matches!(request.body, Body::DelayReq { .. })
            || request.header.major_sdo_id != 0
            || request.header.domain != 0
        {
            return false;
        }
        let mut response_header = header(
            self.identity,
            request.header.sequence_id,
            CONTROL_DELAY_RESP,
            LOG_DELAY_RESP,
            Flags::PTP_TIMESCALE,
        );
        response_header.correction = request.header.correction;
        let message = Message {
            header: response_header,
            body: Body::DelayResp {
                receive: timestamp(received),
                requesting: request.header.source,
            },
            tlvs: &[],
        };
        let Some(answer) = encode(&message) else {
            return false;
        };
        self.outgoing.push_back(PtpTransmit {
            destination: if unicast { source } else { PTP_DESTINATION },
            payload: answer,
            stamp: None,
        });
        true
    }

    pub fn poll_transmit(&mut self) -> Option<PtpTransmit> {
        self.outgoing.pop_front()
    }
}

/// A PTP message of the profile from the DUT, as the tester received it.
#[derive(Debug)]
pub struct PtpSeen<'a> {
    pub message: &'a Message<'a>,
    /// The message's octets, after the Ethernet header and any tag.
    pub payload: &'a [u8],
    pub tag: Option<VlanTag>,
    pub received: &'a Received,
}

/// Something the [`LitePtpPeer`] saw or did, given to the test.
#[derive(Debug)]
pub enum PtpEvent<'a> {
    /// A PTP message from the DUT, majorSdoId 0.
    Ptp(PtpSeen<'a>),
    /// The tester's grandmaster answered a `Delay_Req` of the DUT's.
    Answered { time: Nanos, unicast: bool },
    /// The tester measured the DUT's time against its own: the DUT's
    /// clock less the tester's, in nanoseconds.
    Offset { time: Nanos, offset: Nanos },
    /// Any other frame from the DUT.
    Other(&'a Received),
}

/// A two-step Sync of the DUT's waiting for its Follow_Up.
#[derive(Debug, Clone, Copy)]
struct SyncHeard {
    source: PortIdentity,
    sequence: u16,
    received: Nanos,
    correction: i64,
}

/// The tester's PTP of the AVB Lite profile on one port.
pub struct LitePtpPeer {
    port: PortIndex,
    mac: MacAddress,
    /// The tester's grandmaster, when it runs one.
    pub grandmaster: Option<LiteGrandmaster>,
    /// The tag the grandmaster's messages carry, if any.
    pub tag: Option<VlanTag>,
    /// How far the grandmaster's time runs ahead of the tester's clock,
    /// in nanoseconds: a test steps it to move the DUT's offset.
    pub step: Nanos,
    /// The follower's identity, for its `Delay_Req`.
    follower: PortIdentity,
    /// Measures the DUT's time when the DUT is the grandmaster.
    measuring: bool,
    /// The DUT's last Sync and its precise origin: (origin, arrival).
    last_sync: Option<(Nanos, Nanos)>,
    waiting: Option<SyncHeard>,
    /// The grandmaster the follower takes the DUT for, and its address.
    dut_grandmaster: Option<(PortIdentity, MacAddress)>,
    request_sequence: u16,
    /// The follower's `Delay_Req` in flight: its sequence, when it left,
    /// and the Sync before it.
    request: Option<(u16, Nanos, (Nanos, Nanos))>,
    next_request: Option<Nanos>,
}

impl LitePtpPeer {
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        let mac = harness.mac(port);
        Self {
            port,
            mac,
            grandmaster: None,
            tag: None,
            step: 0,
            follower: PortIdentity {
                clock: crate::peer::clock_identity(mac),
                port: 1,
            },
            measuring: false,
            last_sync: None,
            waiting: None,
            dut_grandmaster: None,
            request_sequence: 0,
            request: None,
            next_request: None,
        }
    }

    /// Starts measuring the DUT's time, once it is the grandmaster: the
    /// tester follows its Sync and sends it `Delay_Req` every second.
    pub fn measure(&mut self, now: Nanos) {
        self.measuring = true;
        self.next_request = Some(now + DELAY_REQ_INTERVAL);
    }

    pub fn stop_measuring(&mut self) {
        self.measuring = false;
        self.next_request = None;
        self.request = None;
    }

    fn send_ptp(
        &mut self,
        harness: &mut dyn Harness,
        destination: MacAddress,
        payload: &[u8],
    ) -> Result<Nanos, HarnessError> {
        let frame = tagged_frame(destination, self.mac, self.tag, ETHERTYPE_GPTP, payload);
        harness.send(self.port, &frame)
    }

    fn send_due(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        let now = harness.now();
        if let Some(mut grandmaster) = self.grandmaster.take() {
            grandmaster.handle_timeout(now);
            let mut result = Ok(());
            while let Some(transmit) = grandmaster.poll_transmit() {
                match self.send_ptp(harness, transmit.destination, &transmit.payload) {
                    Ok(sent) => {
                        if let Some((MessageType::Sync, sequence)) = transmit.stamp {
                            grandmaster.handle_sync_sent(sequence, sent + self.step);
                        }
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            self.grandmaster = Some(grandmaster);
            result?;
        }
        if let Some(due) = self.next_request
            && due <= now
        {
            self.next_request = Some(now + DELAY_REQ_INTERVAL);
            if let (Some((_, address)), Some(sync)) = (self.dut_grandmaster, self.last_sync) {
                self.request_sequence = self.request_sequence.wrapping_add(1);
                let sequence = self.request_sequence;
                let message = Message {
                    header: header(self.follower, sequence, CONTROL_DELAY_REQ, NO_INTERVAL, 0),
                    body: Body::DelayReq {
                        origin: Timestamp::default(),
                    },
                    tlvs: &[],
                };
                if let Some(payload) = encode(&message) {
                    let sent = self.send_ptp(harness, address, &payload)?;
                    self.request = Some((sequence, sent, sync));
                }
            }
        }
        Ok(())
    }

    fn next_due(&self) -> Option<Nanos> {
        let grandmaster = self
            .grandmaster
            .as_ref()
            .and_then(LiteGrandmaster::poll_timeout);
        match (grandmaster, self.next_request) {
            (Some(first), Some(second)) => Some(first.min(second)),
            (first, second) => first.or(second),
        }
    }

    /// Takes in a PTP message from the DUT: a `Delay_Req` for the
    /// tester's grandmaster, or the DUT's own grandmaster's messages for
    /// the follower. An offset measured, if one was.
    fn take(&mut self, seen: &PtpSeen, unicast: bool) -> (bool, Option<Nanos>) {
        let header = &seen.message.header;
        let time = seen.received.time;
        match seen.message.body {
            Body::DelayReq { .. } => {
                let step = self.step;
                let answered = self.grandmaster.as_mut().is_some_and(|grandmaster| {
                    grandmaster.handle_delay_req(
                        seen.received.frame.source,
                        unicast,
                        seen.payload,
                        time + step,
                    )
                });
                (answered, None)
            }
            Body::Announce(announce) if self.measuring => {
                if announce.steps_removed == 0 && announce.grandmaster == header.source.clock {
                    self.dut_grandmaster = Some((header.source, seen.received.frame.source));
                }
                (false, None)
            }
            Body::Sync { origin } if self.measuring => {
                if header.flags.two_step() {
                    self.waiting = Some(SyncHeard {
                        source: header.source,
                        sequence: header.sequence_id,
                        received: time,
                        correction: header.correction,
                    });
                } else {
                    let origin = origin.nanos() + gptp::link::correction_nanos(header.correction);
                    self.last_sync = Some((origin, time));
                }
                (false, None)
            }
            Body::FollowUp { precise_origin } if self.measuring => {
                if let Some(waiting) = self.waiting.take()
                    && waiting.source == header.source
                    && waiting.sequence == header.sequence_id
                {
                    let origin = precise_origin.nanos()
                        + gptp::link::correction_nanos(waiting.correction)
                        + gptp::link::correction_nanos(header.correction);
                    self.last_sync = Some((origin, waiting.received));
                }
                (false, None)
            }
            Body::DelayResp {
                receive,
                requesting,
            } if self.measuring && requesting == self.follower => {
                let Some((sequence, sent, (origin, arrived))) = self.request else {
                    return (false, None);
                };
                if sequence != header.sequence_id {
                    return (false, None);
                }
                self.request = None;
                let reached = receive.nanos() - gptp::link::correction_nanos(header.correction);
                // The DUT's clock less the tester's, the path the same
                // both ways.
                let offset = ((reached - sent) - (arrived - origin)) / 2;
                (false, Some(offset))
            }
            _ => (false, None),
        }
    }

    /// Runs the tester's PTP until `deadline`, or until `observer` says
    /// stop, handing it every frame the DUT sends on the port.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&PtpEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            self.send_due(harness)?;
            let now = harness.now();
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let wake = self.next_due().map_or(deadline, |due| due.min(deadline));
            let Some((port, received)) = harness.receive(wake.max(now))? else {
                continue;
            };
            if port != self.port {
                continue;
            }
            let Some(inner) = untag(&received.frame) else {
                continue;
            };
            let decoded = (inner.ethertype == ETHERTYPE_GPTP)
                .then(|| Message::decode(inner.payload).ok())
                .flatten()
                .filter(|message| message.header.major_sdo_id == 0);
            let Some(message) = decoded else {
                if observer(&PtpEvent::Other(&received)) == Control::Stop {
                    return Ok(RunEnd::Stopped);
                }
                continue;
            };
            let seen = PtpSeen {
                message: &message,
                payload: inner.payload,
                tag: inner.tag,
                received: &received,
            };
            let unicast = received.frame.destination == self.mac;
            let (answered, offset) = self.take(&seen, unicast);
            let mut control = observer(&PtpEvent::Ptp(seen));
            if answered && control == Control::Continue {
                control = observer(&PtpEvent::Answered {
                    time: received.time,
                    unicast,
                });
            }
            if let Some(offset) = offset
                && control == Control::Continue
            {
                control = observer(&PtpEvent::Offset {
                    time: received.time,
                    offset,
                });
            }
            if control == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
        }
    }
}

/// The frame a [`PtpTransmit`] goes in, from `source`, behind `tag`.
pub fn ptp_frame(source: MacAddress, tag: Option<VlanTag>, transmit: &PtpTransmit) -> Frame {
    tagged_frame(
        transmit.destination,
        source,
        tag,
        ETHERTYPE_GPTP,
        &transmit.payload,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grandmaster_sends_two_step_with_its_link() {
        let mut grandmaster = LiteGrandmaster::new(ClockIdentity(7), PRIORITY1_INTENDED, Some(100));
        grandmaster.start(0);
        grandmaster.handle_timeout(0);
        let announce = grandmaster.poll_transmit().unwrap();
        assert_eq!(
            gptp::lite::grandmaster_link(&announce.payload),
            Some((ClockIdentity(7), 100))
        );
        let sync = grandmaster.poll_transmit().unwrap();
        assert_eq!(sync.stamp, Some((MessageType::Sync, 1)));
        grandmaster.handle_sync_sent(1, 5 * SECOND);
        let follow_up = grandmaster.poll_transmit().unwrap();
        let message = Message::decode(&follow_up.payload).unwrap();
        assert!(matches!(
            message.body,
            Body::FollowUp { precise_origin } if precise_origin.nanos() == 5 * SECOND
        ));
        assert_eq!(grandmaster.poll_timeout(), Some(SYNC_INTERVAL));
    }

    #[test]
    fn grandmaster_answers_unicast_unicast() {
        let mut grandmaster = LiteGrandmaster::new(ClockIdentity(7), PRIORITY1_INTENDED, None);
        grandmaster.start(0);
        let requester = PortIdentity {
            clock: ClockIdentity(9),
            port: 1,
        };
        let request = encode(&Message {
            header: header(requester, 4, CONTROL_DELAY_REQ, NO_INTERVAL, 0),
            body: Body::DelayReq {
                origin: Timestamp::default(),
            },
            tlvs: &[],
        })
        .unwrap();
        let source = MacAddress([2, 0, 0, 0, 0, 9]);
        assert!(grandmaster.handle_delay_req(source, true, &request, 3 * SECOND));
        let answer = grandmaster.poll_transmit().unwrap();
        assert_eq!(answer.destination, source);
        let message = Message::decode(&answer.payload).unwrap();
        assert_eq!(message.header.log_interval, 0);
        assert!(matches!(
            message.body,
            Body::DelayResp { receive, requesting }
                if receive.nanos() == 3 * SECOND && requesting == requester
        ));
    }
}
