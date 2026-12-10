//! Emulated neighbors of the DUT.
//!
//! [`GptpPeer`] is the gPTP neighbor on one tester port, built on the
//! `gptp` crate's link state machine: it answers the DUT's `Pdelay_Req`
//! and measures the link with requests of its own, as a conformant
//! neighbor does. [`PeerFaults`] make it misbehave in the ways the tests
//! need, one knob each.

use core::time::Duration;

use gptp::link::{Config, Link, Measurement};
use gptp::message::Body;
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message, MessageType, PortIdentity, Timestamp};

use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, Received};

/// How the emulated gPTP neighbor departs from the standard.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PeerFaults {
    /// Added to the time each `Pdelay_Resp` leaves after its request
    /// arrives.
    pub response_delay: Nanos,
    /// Taken from the request receipt time (t2) of each `Pdelay_Resp`, so
    /// that the DUT measures the link delay shorter by about half of it.
    pub request_receipt_shift: Nanos,
    /// Further clocks that answer each of the DUT's requests too, as the
    /// devices behind a switch without gPTP do.
    pub extra_responders: Vec<ClockIdentity>,
    /// Leaves the DUT's requests unanswered.
    pub silent: bool,
    /// Sends no requests of its own.
    pub no_requests: bool,
}

/// Something the peer saw or did, given to the test as it happens.
#[derive(Debug)]
pub enum PeerEvent<'a> {
    /// A gPTP message from the DUT, and when it arrived.
    Message {
        message: &'a Message<'a>,
        time: Nanos,
    },
    /// The peer's own `Pdelay_Req` left at `time`.
    Requested { sequence: u16, time: Nanos },
    /// The peer has answered a DUT request whole: its `Pdelay_Resp` and
    /// `Pdelay_Resp_Follow_Up` have left.
    Answered { sequence: u16, time: Nanos },
    /// A frame from the DUT that is not gPTP, or gPTP that does not decode.
    Other { received: &'a Received },
}

/// What the test tells the peer after each event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Continue,
    Stop,
}

/// Why [`GptpPeer::run_until`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Deadline,
    Stopped,
}

/// A `Pdelay_Resp` waiting for its time to leave.
#[derive(Debug, Clone, Copy)]
struct PendingAnswer {
    due: Nanos,
    response: Message<'static>,
}

/// The gPTP neighbor on one tester port.
pub struct GptpPeer {
    port: PortIndex,
    mac: MacAddress,
    own: PortIdentity,
    link: Link,
    pending: Vec<PendingAnswer>,
    pub faults: PeerFaults,
}

/// The clock identity the tester uses, from its port's MAC address as
/// IEEE EUI-64 forms one.
pub fn clock_identity(mac: MacAddress) -> ClockIdentity {
    let [a, b, c, d, e, f] = mac.0;
    ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f]))
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn encode(message: &Message) -> Vec<u8> {
    let mut payload = vec![0; message.encoded_len()];
    let length = message.encode(&mut payload).unwrap_or(0);
    payload.truncate(length);
    payload
}

impl GptpPeer {
    /// A conformant neighbor on `port`, its link enabled from now.
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        let mac = harness.mac(port);
        let own = PortIdentity {
            clock: clock_identity(mac),
            port: 1,
        };
        let mut link = Link::new(own, Config::default());
        link.set_enabled(duration(harness.now()), true);
        Self {
            port,
            mac,
            own,
            link,
            pending: Vec::new(),
            faults: PeerFaults::default(),
        }
    }

    /// The peer's own port identity.
    pub fn identity(&self) -> PortIdentity {
        self.own
    }

    /// What the peer has measured of the link and the DUT, once it has.
    pub fn measurement(&self) -> Option<Measurement> {
        self.link.measurement()
    }

    /// Takes the link down for `down_for`, then up again, as pulling the
    /// cable and plugging it back would. The DUT and the peer start their
    /// measurements afresh.
    pub fn cycle_link(
        &mut self,
        harness: &mut dyn Harness,
        down_for: Nanos,
    ) -> Result<(), HarnessError> {
        harness.set_link(self.port, false)?;
        self.link.set_enabled(duration(harness.now()), false);
        self.pending.clear();
        harness.wait_until(harness.now() + down_for)?;
        harness.set_link(self.port, true)?;
        self.link.set_enabled(duration(harness.now()), true);
        Ok(())
    }

    fn frame(&self, message: &Message) -> Frame {
        Frame {
            destination: MacAddress(gptp::DESTINATION),
            source: self.mac,
            ethertype: ETHERTYPE_GPTP,
            payload: encode(message),
        }
    }

    fn send(&self, harness: &mut dyn Harness, message: &Message) -> Result<Nanos, HarnessError> {
        harness.send(self.port, &self.frame(message))
    }

    /// Runs the peer until `deadline`, or until `observer` says stop,
    /// handing it each event as it happens.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        observer: &mut dyn FnMut(&PeerEvent) -> Control,
    ) -> Result<RunEnd, HarnessError> {
        loop {
            let now = harness.now();
            if let Some(index) = self.pending.iter().position(|answer| answer.due <= now) {
                let answer = self.pending.remove(index);
                let sequence = answer.response.header.sequence_id;
                self.answer(harness, answer.response)?;
                if observer(&PeerEvent::Answered {
                    sequence,
                    time: harness.now(),
                }) == Control::Stop
                {
                    return Ok(RunEnd::Stopped);
                }
                continue;
            }
            if !self.faults.no_requests
                && let Some(transmit) = self.link.handle_timeout(duration(now))
            {
                let sequence = transmit.message.header.sequence_id;
                let sent = self.send(harness, &transmit.message)?;
                self.link
                    .handle_transmit_time(MessageType::PdelayReq, sequence, sent);
                if observer(&PeerEvent::Requested {
                    sequence,
                    time: sent,
                }) == Control::Stop
                {
                    return Ok(RunEnd::Stopped);
                }
                continue;
            }
            if now >= deadline {
                return Ok(RunEnd::Deadline);
            }
            let mut wake = deadline;
            if let Some(due) = self.pending.iter().map(|answer| answer.due).min() {
                wake = wake.min(due);
            }
            if !self.faults.no_requests
                && let Some(due) = self.link.poll_timeout()
            {
                wake = wake.min(i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
            }
            let Some((port, received)) = harness.receive(wake)? else {
                continue;
            };
            if port != self.port {
                continue;
            }
            if self.handle_received(&received, observer) == Control::Stop {
                return Ok(RunEnd::Stopped);
            }
        }
    }

    fn handle_received(
        &mut self,
        received: &Received,
        observer: &mut dyn FnMut(&PeerEvent) -> Control,
    ) -> Control {
        let message = (received.frame.ethertype == ETHERTYPE_GPTP)
            .then(|| Message::decode(&received.frame.payload).ok())
            .flatten();
        let Some(message) = message else {
            return observer(&PeerEvent::Other { received });
        };
        let control = observer(&PeerEvent::Message {
            message: &message,
            time: received.time,
        });
        // The peer measures the link for domain 0 alone: the Common Mean
        // Link Delay Service's messages, which a domain 1 port sends, and
        // every other domain's are for others.
        if message.header.major_sdo_id != 1 || message.header.domain != 0 {
            return control;
        }
        match message.body {
            Body::PdelayReq { .. } => {
                if !self.faults.silent
                    && let Some(transmit) = self.link.handle_message(&message, received.time)
                {
                    let mut response = transmit.message;
                    if let Body::PdelayResp {
                        request_receipt,
                        requesting,
                    } = response.body
                        && let Some(shifted) = Timestamp::from_nanos(
                            request_receipt.nanos() - self.faults.request_receipt_shift,
                        )
                    {
                        response.body = Body::PdelayResp {
                            request_receipt: shifted,
                            requesting,
                        };
                    }
                    self.pending.push(PendingAnswer {
                        due: received.time + self.faults.response_delay,
                        response,
                    });
                }
            }
            Body::PdelayResp { .. } | Body::PdelayRespFollowUp { .. } => {
                self.link.handle_message(&message, received.time);
            }
            _ => {}
        }
        control
    }

    /// Sends a response and its follow up, and those of any extra
    /// responders: every response first, as devices answering at once
    /// would, so the DUT sees them all before any follow up.
    fn answer(
        &mut self,
        harness: &mut dyn Harness,
        response: Message<'static>,
    ) -> Result<(), HarnessError> {
        let sequence = response.header.sequence_id;
        let own_sent = self.send(harness, &response)?;
        let mut extra_sent = Vec::with_capacity(self.faults.extra_responders.len());
        for clock in &self.faults.extra_responders {
            let mut extra = response;
            extra.header.source = PortIdentity {
                clock: *clock,
                port: 1,
            };
            extra_sent.push((extra.header.source, self.send(harness, &extra)?));
        }
        let Some(follow_up) =
            self.link
                .handle_transmit_time(MessageType::PdelayResp, sequence, own_sent)
        else {
            return Ok(());
        };
        self.send(harness, &follow_up.message)?;
        for (source, sent) in extra_sent {
            let mut extra = follow_up.message;
            extra.header.source = source;
            if let (Body::PdelayRespFollowUp { requesting, .. }, Some(origin)) =
                (extra.body, Timestamp::from_nanos(sent))
            {
                extra.body = Body::PdelayRespFollowUp {
                    response_origin: origin,
                    requesting,
                };
                self.send(harness, &extra)?;
            }
        }
        Ok(())
    }

    /// The tester port the peer runs on.
    pub fn port(&self) -> PortIndex {
        self.port
    }

    /// When the peer next has something to send: an answer, or a request
    /// of its own. For a loop that runs the peer beside others, as
    /// [`TimePeer`](crate::domain1::TimePeer) does.
    pub fn next_due(&self) -> Option<Nanos> {
        let answer = self.pending.iter().map(|answer| answer.due).min();
        let request = (!self.faults.no_requests)
            .then(|| self.link.poll_timeout())
            .flatten()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX));
        match (answer, request) {
            (Some(answer), Some(request)) => Some(answer.min(request)),
            (answer, None) => answer,
            (None, request) => request,
        }
    }

    /// Sends one thing that is due now, if any, and tells `observer`.
    /// `None` when nothing was due.
    pub fn send_due(
        &mut self,
        harness: &mut dyn Harness,
        observer: &mut dyn FnMut(&PeerEvent) -> Control,
    ) -> Result<Option<Control>, HarnessError> {
        let now = harness.now();
        if let Some(index) = self.pending.iter().position(|answer| answer.due <= now) {
            let answer = self.pending.remove(index);
            let sequence = answer.response.header.sequence_id;
            self.answer(harness, answer.response)?;
            return Ok(Some(observer(&PeerEvent::Answered {
                sequence,
                time: harness.now(),
            })));
        }
        if !self.faults.no_requests
            && let Some(transmit) = self.link.handle_timeout(duration(now))
        {
            let sequence = transmit.message.header.sequence_id;
            let sent = self.send(harness, &transmit.message)?;
            self.link
                .handle_transmit_time(MessageType::PdelayReq, sequence, sent);
            return Ok(Some(observer(&PeerEvent::Requested {
                sequence,
                time: sent,
            })));
        }
        Ok(None)
    }

    /// Takes a frame received on the peer's port, as
    /// [`run_until`](Self::run_until) does, and tells `observer`.
    pub fn take_received(
        &mut self,
        received: &Received,
        observer: &mut dyn FnMut(&PeerEvent) -> Control,
    ) -> Control {
        self.handle_received(received, observer)
    }
}
