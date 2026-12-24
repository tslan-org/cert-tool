//! A simulated network on simulated time: each tester port cabled to the
//! port of a [`SimDevice`] with the same index, one port for an endpoint,
//! several for a bridge.
//!
//! Nothing waits on a real clock. [`receive`](Harness::receive) runs the
//! network from one event to the next, the DUT's timers and frames and the
//! tester's, until a frame reaches the tester or the deadline comes, so a
//! test of a minute runs in milliseconds and gives the same result every
//! time.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};

use crate::playback::AudioRecording;
use crate::{
    Frame, Harness, HarnessError, MICROSECOND, MacAddress, Nanos, OperatorTask, PortIndex,
    Received, SECOND,
};

/// A frame a simulated device sends from one of its ports, `delay` after
/// the event that made it. With a `token`, the device is told the time the
/// frame left, through [`SimDevice::handle_transmitted`], as a port that
/// stamps frames would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emission {
    /// The device's port it leaves from.
    pub port: PortIndex,
    pub frame: Frame,
    pub delay: Nanos,
    pub token: Option<u64>,
}

/// A simulated device under test, with one port or several.
///
/// Every time it is given is the simulated time; a device that keeps a
/// clock of its own, with an offset or a rate of its own, works its own
/// time out from it.
pub trait SimDevice {
    /// How many ports it has. The simulation cables tester port `i` to
    /// its port `i`.
    fn port_count(&self) -> usize {
        1
    }

    /// A port's MAC address.
    fn mac(&self, port: PortIndex) -> MacAddress;

    /// When [`handle_timeout`](Self::handle_timeout) is next due.
    fn poll_timeout(&self) -> Option<Nanos>;

    /// Runs the timers due at `now`.
    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>);

    /// A frame arrived on `port` at `now`.
    fn handle_frame(&mut self, now: Nanos, port: PortIndex, frame: &Frame, out: &mut Vec<Emission>);

    /// The frame sent with `token` left at `now`.
    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>);

    /// The link on `port` came up (`true`) or went down at `now`.
    fn set_link(&mut self, now: Nanos, port: PortIndex, up: bool);

    /// The operator was asked at `now` to do `task`: a device that plays
    /// the operator's part as well does it in its own time, and says so
    /// with `true`.
    fn ask_operator(&mut self, now: Nanos, task: OperatorTask) -> bool {
        let _ = (now, task);
        false
    }

    /// The answer by `now` to the question asked last, from a device playing the operator.
    fn operator_answer(&mut self, now: Nanos) -> Option<bool> {
        let _ = now;
        None
    }

    /// What its audio outputs played from `from` to `to`, from output 1 up; `None` if none.
    fn audio_outputs(&mut self, from: Nanos, to: Nanos) -> Option<AudioRecording> {
        let _ = (from, to);
        None
    }
}

/// How the simulated cable and tester behave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimConfig {
    /// The time a frame takes from one end of the cable to the other.
    pub link_delay: Nanos,
    /// The MAC address of tester port 0; port `i` has this address with
    /// `i` added to its last byte.
    pub tester_mac: MacAddress,
    /// The time the simulation starts at. gPTP timestamps cannot be
    /// negative, so it starts well after zero.
    pub start: Nanos,
    /// The rate of every port's link in Mb/s, if the tester knows it.
    pub link_rate_mbps: Option<u32>,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            link_delay: 500,
            tester_mac: MacAddress([0x02, 0x74, 0x73, 0x6c, 0x00, 0x01]),
            start: 1_000 * SECOND,
            link_rate_mbps: None,
        }
    }
}

#[derive(Debug)]
enum Event {
    /// A frame reaches the device's port.
    ToDevice(PortIndex, Frame),
    /// The device's frame leaves its port.
    DeviceSends(Emission),
    /// A frame reaches the tester's port.
    ToTester(PortIndex, Frame),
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

/// A [`Harness`] whose ports are cabled to a simulated device's, port `i`
/// to port `i`.
pub struct SimHarness {
    config: SimConfig,
    now: Nanos,
    device: Box<dyn SimDevice>,
    /// Each port's link.
    link_up: Vec<bool>,
    events: BinaryHeap<Scheduled>,
    next_order: u64,
    emissions: Vec<Emission>,
    given_back: VecDeque<(PortIndex, Received)>,
    /// The channels of the simulated audio input on the device's outputs; 0 for none.
    audio_inputs: u16,
    /// When the audio input started recording, while it is.
    recording_since: Option<Nanos>,
}

impl SimHarness {
    pub fn new(device: Box<dyn SimDevice>, config: SimConfig) -> Self {
        let ports = device.port_count().max(1);
        let mut harness = Self {
            config,
            now: config.start,
            device,
            link_up: vec![true; ports],
            events: BinaryHeap::new(),
            next_order: 0,
            emissions: Vec::new(),
            given_back: VecDeque::new(),
            audio_inputs: 0,
            recording_since: None,
        };
        for port in 0..ports {
            harness.device.set_link(harness.now, port, true);
        }
        harness
    }

    /// Cables a simulated audio input of `channels` channels to the device's outputs.
    pub fn set_audio_inputs(&mut self, channels: u16) {
        self.audio_inputs = channels;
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
        if port < self.link_up.len() {
            Ok(())
        } else {
            Err(HarnessError::NoSuchPort(port))
        }
    }

    fn link_up(&self, port: PortIndex) -> bool {
        self.link_up.get(port).copied().unwrap_or(false)
    }
}

impl Harness for SimHarness {
    fn now(&self) -> Nanos {
        self.now
    }

    fn port_count(&self) -> usize {
        self.link_up.len()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        let mut mac = self.config.tester_mac;
        mac.0[5] = mac.0[5].wrapping_add(u8::try_from(port).unwrap_or(u8::MAX));
        mac
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        self.check_port(port)?;
        if !self.link_up(port) {
            return Err(HarnessError::LinkDown(port));
        }
        let arrival = self.now + self.config.link_delay;
        self.schedule(arrival, Event::ToDevice(port, frame.clone()));
        Ok(self.now)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        if let Some(given_back) = self.given_back.pop_front() {
            return Ok(Some(given_back));
        }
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
                Event::ToDevice(port, frame) => {
                    if self.link_up(port) {
                        self.device
                            .handle_frame(self.now, port, &frame, &mut self.emissions);
                        self.schedule_emissions();
                    }
                }
                Event::DeviceSends(emission) => {
                    if let Some(token) = emission.token {
                        self.device
                            .handle_transmitted(self.now, token, &mut self.emissions);
                        self.schedule_emissions();
                    }
                    if self.link_up(emission.port) {
                        let arrival = self.now + self.config.link_delay;
                        self.schedule(arrival, Event::ToTester(emission.port, emission.frame));
                    }
                }
                Event::ToTester(port, frame) => {
                    if self.link_up(port) {
                        return Ok(Some((
                            port,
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

    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        self.link_up(port)
            .then_some(self.config.link_rate_mbps)
            .flatten()
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        self.check_port(port)?;
        if up != self.link_up(port) {
            self.link_up[port] = up;
            self.device.set_link(self.now, port, up);
        }
        Ok(())
    }

    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
        for frame in frames.into_iter().rev() {
            self.given_back.push_front(frame);
        }
    }

    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        self.device.ask_operator(self.now, task)
    }

    fn operator_answer(&mut self) -> Option<bool> {
        self.device.operator_answer(self.now)
    }

    fn audio_inputs(&self) -> u16 {
        self.audio_inputs
    }

    fn start_recording(&mut self) -> Result<(), HarnessError> {
        if self.audio_inputs == 0 {
            return Err(HarnessError::Io("the tester has no audio input".to_owned()));
        }
        self.recording_since = Some(self.now);
        Ok(())
    }

    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        let since = self
            .recording_since
            .take()
            .ok_or_else(|| HarnessError::Io("the audio input is not recording".to_owned()))?;
        let mut recording = self
            .device
            .audio_outputs(since, self.now)
            .ok_or_else(|| HarnessError::Io("the simulated DUT has no audio outputs".to_owned()))?;
        // The input records its own channel count, whatever the device plays.
        let length = recording.channels.first().map_or(0, Vec::len);
        recording
            .channels
            .resize(usize::from(self.audio_inputs), vec![0.0; length]);
        Ok(recording)
    }
}
