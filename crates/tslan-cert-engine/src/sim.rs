//! A simulated network on simulated time: one tester port cabled to one
//! port of a [`SimDevice`].
//!
//! Nothing waits on a real clock. [`receive`](Harness::receive) runs the
//! network from one event to the next, the DUT's timers and frames and the
//! tester's, until a frame reaches the tester or the deadline comes, so a
//! test of a minute runs in milliseconds and gives the same result every
//! time.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::{
    Frame, Harness, HarnessError, MICROSECOND, MacAddress, Nanos, PortIndex, Received, SECOND,
};

/// A frame a simulated device sends, `delay` after the event that made
/// it. With a `token`, the device is told the time the frame left, through
/// [`SimDevice::handle_transmitted`], as a port that stamps frames would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emission {
    pub frame: Frame,
    pub delay: Nanos,
    pub token: Option<u64>,
}

/// A simulated device under test with one port.
///
/// Every time it is given is the simulated time; a device that keeps a
/// clock of its own, with an offset or a rate of its own, works its own
/// time out from it.
pub trait SimDevice {
    /// Its port's MAC address.
    fn mac(&self) -> MacAddress;

    /// When [`handle_timeout`](Self::handle_timeout) is next due.
    fn poll_timeout(&self) -> Option<Nanos>;

    /// Runs the timers due at `now`.
    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>);

    /// A frame arrived at `now`.
    fn handle_frame(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>);

    /// The frame sent with `token` left at `now`.
    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>);

    /// The link came up (`true`) or went down at `now`.
    fn set_link(&mut self, now: Nanos, up: bool);

    /// Whether its port is asCapable, if it reports that.
    fn as_capable(&self) -> Option<bool>;

    /// The mean link delay its port has measured, if it reports that.
    fn link_delay(&self) -> Option<f64>;
}

/// How the simulated cable and tester behave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimConfig {
    /// The time a frame takes from one end of the cable to the other.
    pub link_delay: Nanos,
    /// The tester's MAC address.
    pub tester_mac: MacAddress,
    /// The time the simulation starts at. gPTP timestamps cannot be
    /// negative, so it starts well after zero.
    pub start: Nanos,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            link_delay: 500,
            tester_mac: MacAddress([0x02, 0x74, 0x73, 0x6c, 0x00, 0x01]),
            start: 1_000 * SECOND,
        }
    }
}

#[derive(Debug)]
enum Event {
    /// A frame reaches the device.
    ToDevice(Frame),
    /// The device's frame leaves its port.
    DeviceSends(Emission),
    /// A frame reaches the tester.
    ToTester(Frame),
}

#[derive(Debug)]
struct Scheduled {
    time: Nanos,
    order: u64,
    event: Event,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        (self.time, self.order) == (other.time, other.order)
    }
}

impl Eq for Scheduled {}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Scheduled {
    /// Earliest first out of the max-heap.
    fn cmp(&self, other: &Self) -> Ordering {
        (other.time, other.order).cmp(&(self.time, self.order))
    }
}

/// A [`Harness`] whose one port is cabled to a simulated device.
pub struct SimHarness {
    config: SimConfig,
    now: Nanos,
    device: Box<dyn SimDevice>,
    link_up: bool,
    events: BinaryHeap<Scheduled>,
    next_order: u64,
    emissions: Vec<Emission>,
}

impl SimHarness {
    pub fn new(device: Box<dyn SimDevice>, config: SimConfig) -> Self {
        let mut harness = Self {
            config,
            now: config.start,
            device,
            link_up: true,
            events: BinaryHeap::new(),
            next_order: 0,
            emissions: Vec::new(),
        };
        harness.device.set_link(harness.now, true);
        harness
    }

    fn schedule(&mut self, time: Nanos, event: Event) {
        self.events.push(Scheduled {
            time,
            order: self.next_order,
            event,
        });
        self.next_order += 1;
    }

    /// Puts what the device just emitted on the queue.
    fn schedule_emissions(&mut self) {
        for emission in std::mem::take(&mut self.emissions) {
            let time = self.now + emission.delay.max(0);
            self.schedule(time, Event::DeviceSends(emission));
        }
    }

    fn check_port(&self, port: PortIndex) -> Result<(), HarnessError> {
        if port == 0 {
            Ok(())
        } else {
            Err(HarnessError::NoSuchPort(port))
        }
    }
}

impl Harness for SimHarness {
    fn now(&self) -> Nanos {
        self.now
    }

    fn port_count(&self) -> usize {
        1
    }

    fn mac(&self, _port: PortIndex) -> MacAddress {
        self.config.tester_mac
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        self.check_port(port)?;
        if !self.link_up {
            return Err(HarnessError::LinkDown(port));
        }
        let arrival = self.now + self.config.link_delay;
        self.schedule(arrival, Event::ToDevice(frame.clone()));
        Ok(self.now)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        // A device whose timer stays due without doing anything would spin
        // here forever; this many in a row at one instant ends the wait.
        let mut idle_timeouts = 0;
        loop {
            let next_event = self.events.peek().map(|scheduled| scheduled.time);
            let next_timeout = self.device.poll_timeout();
            let timeout_first = match (next_timeout, next_event) {
                (Some(timeout), Some(event)) => timeout <= event,
                (Some(_), None) => true,
                (None, _) => false,
            };
            let next = if timeout_first {
                next_timeout
            } else {
                next_event
            };
            let Some(next) = next.filter(|time| *time <= deadline) else {
                self.now = self.now.max(deadline);
                return Ok(None);
            };
            let before = self.now;
            self.now = self.now.max(next);
            if timeout_first {
                self.device.handle_timeout(self.now, &mut self.emissions);
                if self.emissions.is_empty()
                    && self.now == before
                    && self
                        .device
                        .poll_timeout()
                        .is_some_and(|due| due <= self.now)
                {
                    idle_timeouts += 1;
                    if idle_timeouts > 1_000 {
                        self.now += MICROSECOND;
                    }
                } else {
                    idle_timeouts = 0;
                }
                self.schedule_emissions();
                continue;
            }
            let Some(scheduled) = self.events.pop() else {
                continue;
            };
            match scheduled.event {
                Event::ToDevice(frame) => {
                    if self.link_up {
                        self.device
                            .handle_frame(self.now, &frame, &mut self.emissions);
                        self.schedule_emissions();
                    }
                }
                Event::DeviceSends(emission) => {
                    if let Some(token) = emission.token {
                        self.device
                            .handle_transmitted(self.now, token, &mut self.emissions);
                        self.schedule_emissions();
                    }
                    if self.link_up {
                        let arrival = self.now + self.config.link_delay;
                        self.schedule(arrival, Event::ToTester(emission.frame));
                    }
                }
                Event::ToTester(frame) => {
                    if self.link_up {
                        return Ok(Some((
                            0,
                            Received {
                                frame,
                                time: self.now,
                            },
                        )));
                    }
                }
            }
        }
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        self.check_port(port)?;
        if up != self.link_up {
            self.link_up = up;
            self.device.set_link(self.now, up);
        }
        Ok(())
    }

    fn dut_as_capable(&mut self, port: PortIndex) -> Option<bool> {
        self.check_port(port).ok()?;
        self.device.as_capable()
    }

    fn dut_link_delay(&mut self, port: PortIndex) -> Option<f64> {
        self.check_port(port).ok()?;
        self.device.link_delay()
    }
}
