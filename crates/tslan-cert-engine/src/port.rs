//! A [`Harness`] on the tester's network ports, cabled to the DUT.
//!
//! Each port receives whole frames, of the ethertypes the tests use,
//! through a stamped capture, and sends through a stamped socket for each
//! ethertype. Times are the port's PTP hardware clock's, as the wire saw
//! each frame. A port without one, such as a veth, runs on the system
//! clock instead, with the times the kernel or the tester saw: good for
//! trying the tester, not for certifying.
//!
//! Nothing else may run gPTP on a tester port, such as ptp4l or gptpd:
//! it would answer the DUT too, and adjust the clock the tester runs on.
//!
//! Runs as root: it needs `CAP_NET_RAW` for the sockets, `CAP_NET_ADMIN`
//! to turn the port's time stamping on, and read access to the port's
//! `/dev/ptpN`, and it takes the link down and up by running `ip`, which
//! needs `CAP_NET_ADMIN` of its own. A program stopped in the middle of a
//! test, such as by Ctrl+C, calls [`stop_and_restore_links`] so that no
//! link stays down. Linux only.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use avb_net::stream::FrameSender;
use raw_ether::capture::{Capture, Clock, Direction};
use raw_ether::clock::{HardwareClock, SystemClock};
use raw_ether::stamped::{self, StampedSocket};

use crate::atdecc;
use crate::audio_input::AudioInput;
use crate::playback::AudioRecording;
use crate::sim::{Emission, SimDevice};
use crate::{
    Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, OperatorTask, PortIndex, Received,
};

/// The ethertypes a port receives, and the multicast groups the port
/// joins for each.
const LISTENS: &[(u16, &[[u8; 6]])] = &[
    (gptp::ETHERTYPE_GPTP, &[gptp::DESTINATION]),
    (atdecc::ETHERTYPE, &[atdecc::ADP_DESTINATION.0]),
    (avb_mrp::ETHERTYPE_MSRP, &[avb_mrp::MSRP_DESTINATION.0]),
    (avb_mrp::ETHERTYPE_MVRP, &[avb_mrp::MVRP_DESTINATION.0]),
    // IEEE 802 local experimental: the frames the bridge tests send
    // through the DUT, to see how it forwards and shapes them.
    (0x88b5, &[]),
];

/// The most of a received frame kept: a whole untagged frame and a tag.
const SNAP: u32 = 1522;

/// How long a port has to say when a frame it sent left.
const TRANSMIT_WAIT: Duration = Duration::from_millis(100);

/// How long a link has to come up, or go down, when a test asks.
const LINK_UP_WAIT: Duration = Duration::from_secs(15);
const LINK_DOWN_WAIT: Duration = Duration::from_secs(5);

/// A step of the port's clock smaller than this, plus what 100 ppm would
/// drift meanwhile, is taken for drift and left alone.
const STEP_FLOOR: Nanos = MILLISECOND;

/// How often a port played by [`PortHarness::serve`] looks at its link.
const CARRIER_POLL: Nanos = 20 * MILLISECOND;

/// The ethertype of an 802.1ad service tag, whose frames the tester
/// leaves out. Frames with an 802.1Q tag come as they are: ethertype
/// `0x8100`, and the tag control information first in the payload.
const ETHERTYPE_SERVICE_TAG: u16 = 0x88a8;

/// How the tester times frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    /// By the ports' PTP hardware clock, as each frame crossed the wire.
    Hardware { clock: u32 },
    /// By the system clock: when the kernel saw a frame sent, and when
    /// the tester read a frame received.
    Software,
}

impl Timing {
    pub fn describe(self) -> String {
        match self {
            Self::Hardware { clock } => format!("hardware time stamps, PTP clock {clock}"),
            Self::Software => {
                "software time stamps: fine for trying tslan-cert, not for certifying".to_owned()
            }
        }
    }
}

struct Port {
    name: String,
    mac: MacAddress,
    capture: Capture,
    /// One socket for each ethertype sent, those listened for first, which
    /// keep the port in their multicast groups while they are open.
    senders: Vec<(u16, StampedSocket)>,
    /// Sends whole frames from addresses other than the port's own, as
    /// the endpoints the tester emulates do, once one first does.
    frames: Option<FrameSender>,
    link_up: bool,
}

/// The link rate in Mb/s in a port's `speed` file, which has -1 while the
/// rate is unknown.
fn parse_speed(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|rate| *rate > 0)
}

/// The tester's ports, as a [`Harness`].
pub struct PortHarness {
    ports: Vec<Port>,
    timing: Timing,
    clock: Option<HardwareClock>,
    /// The hardware clock's lead on the system clock, as last read, for
    /// timing a frame the port did not stamp.
    system_offset: Nanos,
    /// Added to the hardware clock's readings, so the tester's time runs
    /// on when a link cycle steps that clock, as Intel's igc does by
    /// setting it to the system clock's time when it resets the port.
    correction: Nanos,
    unstamped: u64,
    buffer: Vec<u8>,
    given_back: VecDeque<(PortIndex, Received)>,
    operator: Option<Box<dyn Operator>>,
    audio_input: Option<AudioInput>,
}

/// Someone at the DUT who does what the tests ask of them.
pub trait Operator: Send {
    /// Asks them to do `task`; `false` when they cannot take it.
    fn ask(&mut self, task: OperatorTask) -> bool;

    /// Their answer to the question asked last, once they give it.
    fn answer(&mut self) -> Option<bool>;
}

fn io_error(context: impl std::fmt::Display, error: io::Error) -> HarnessError {
    HarnessError::Io(format!("{context}: {error}"))
}

fn nanos(duration: Duration) -> Nanos {
    Nanos::try_from(duration.as_nanos()).unwrap_or(Nanos::MAX)
}

fn system_now() -> Nanos {
    nanos(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

/// The frame in `bytes`, from its destination address on, unless it is
/// too short or has a service tag. A frame with an 802.1Q tag keeps it:
/// its ethertype is `0x8100`, and its payload starts with the tag control
/// information and the ethertype inside.
fn parse_frame(bytes: &[u8]) -> Option<Frame> {
    if bytes.len() < 14 {
        return None;
    }
    let ethertype = u16::from_be_bytes([bytes[12], bytes[13]]);
    if ethertype == ETHERTYPE_SERVICE_TAG {
        return None;
    }
    let mut destination = [0; 6];
    let mut source = [0; 6];
    destination.copy_from_slice(&bytes[..6]);
    source.copy_from_slice(&bytes[6..12]);
    Some(Frame {
        destination: MacAddress(destination),
        source: MacAddress(source),
        ethertype,
        payload: bytes[14..].to_vec(),
    })
}

fn carrier(name: &str) -> bool {
    std::fs::read_to_string(Path::new("/sys/class/net").join(name).join("carrier"))
        .is_ok_and(|text| text.trim() == "1")
}

/// The links tester ports have taken down, across the program, so that
/// [`stop_and_restore_links`] can bring them back up when the program is
/// stopped before its harness is dropped.
static LINKS: Mutex<Links> = Mutex::new(Links {
    down: Vec::new(),
    stopping: false,
});

struct Links {
    /// The interfaces whose link a tester port took down, or was taking
    /// down when it was stopped.
    down: Vec<String>,
    /// [`stop_and_restore_links`] has run, so no link may go down again.
    stopping: bool,
}

fn links() -> MutexGuard<'static, Links> {
    LINKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// For a program being stopped in the middle of a test, such as by
/// Ctrl+C: brings back up every link a tester port took down, and keeps
/// any test from taking one down again before the program ends. Returns,
/// for each link, the interface brought back up, or why it could not be.
pub fn stop_and_restore_links() -> Vec<Result<String, HarnessError>> {
    let mut links = links();
    links.stopping = true;
    std::mem::take(&mut links.down)
        .into_iter()
        .map(|name| run_ip(&name, true).map(|()| name))
        .collect()
}

/// Takes a link down or brings it up, and keeps [`LINKS`] in step. A link
/// is listed as down before `ip` runs, so that a stop while it runs still
/// brings the link back.
fn change_link(name: &str, up: bool) -> Result<(), HarnessError> {
    let mut links = links();
    if up {
        run_ip(name, true)?;
        links.down.retain(|down| down != name);
        Ok(())
    } else if links.stopping {
        Err(HarnessError::Io(format!(
            "not taking the link on {name} down: tslan-cert is stopping"
        )))
    } else {
        if !links.down.iter().any(|down| down == name) {
            links.down.push(name.to_owned());
        }
        run_ip(name, false)
    }
}

/// Runs `ip link set` on an interface.
fn run_ip(name: &str, up: bool) -> Result<(), HarnessError> {
    let state = if up { "up" } else { "down" };
    let output = Command::new("ip")
        .args(["link", "set", "dev", name, state])
        .output()
        .map_err(|error| {
            io_error(
                format_args!("running ip link set dev {name} {state}"),
                error,
            )
        })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(HarnessError::Io(format!(
            "ip link set dev {name} {state}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Waits until the link on an interface is up, or down, as asked.
fn wait_link(name: &str, up: bool) -> Result<(), HarnessError> {
    let wait = if up { LINK_UP_WAIT } else { LINK_DOWN_WAIT };
    let deadline = Instant::now() + wait;
    while carrier(name) != up {
        if Instant::now() >= deadline {
            return Err(HarnessError::Io(format!(
                "the link on {name} did not go {} within {} s",
                if up { "up" } else { "down" },
                wait.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

impl PortHarness {
    /// Opens the ports named, in order: port 0 is the first. They must
    /// share one hardware clock, or all have none.
    pub fn open(names: &[&str]) -> Result<Self, HarnessError> {
        if names.is_empty() {
            return Err(HarnessError::Io("no test port named".to_owned()));
        }
        let found = raw_ether::interfaces();
        let mut clocks = Vec::new();
        for name in names {
            let interface = found
                .iter()
                .find(|interface| interface.name == *name)
                .ok_or_else(|| HarnessError::Io(format!("there is no interface named {name}")))?;
            clocks.push(interface.hardware_clock);
        }
        let timing = match clocks.first().copied().flatten() {
            Some(clock) if clocks.iter().all(|other| *other == Some(clock)) => {
                Timing::Hardware { clock }
            }
            None if clocks.iter().all(Option::is_none) => Timing::Software,
            _ => {
                return Err(HarnessError::Io(
                    "test ports on different hardware clocks are not supported yet".to_owned(),
                ));
            }
        };
        let clock = match timing {
            Timing::Hardware { clock } => Some(
                HardwareClock::open(clock)
                    .map_err(|error| io_error(format_args!("opening /dev/ptp{clock}"), error))?,
            ),
            Timing::Software => None,
        };
        let mut ports = Vec::with_capacity(names.len());
        for name in names {
            ports.push(Self::open_port(name, &found, timing)?);
        }
        let mut harness = Self {
            ports,
            timing,
            clock,
            system_offset: 0,
            correction: 0,
            unstamped: 0,
            buffer: vec![0; SNAP as usize],
            given_back: VecDeque::new(),
            operator: None,
            audio_input: None,
        };
        harness.system_offset = harness.read_system_offset();
        Ok(harness)
    }

    fn open_port(
        name: &str,
        found: &[raw_ether::Interface],
        timing: Timing,
    ) -> Result<Port, HarnessError> {
        let interface = found
            .iter()
            .find(|interface| interface.name == name)
            .ok_or_else(|| HarnessError::Io(format!("there is no interface named {name}")))?;
        if !carrier(name) {
            return Err(HarnessError::Io(format!(
                "the link on {name} is down: is the DUT cabled to it and on?"
            )));
        }
        if timing != Timing::Software {
            stamped::enable(name).map_err(|error| {
                io_error(format_args!("turning on time stamping on {name}"), error)
            })?;
        }
        let ethertypes: Vec<u16> = LISTENS.iter().map(|(ethertype, _)| *ethertype).collect();
        // Promiscuous, to hear the streams the DUT sends to multicast
        // addresses the port has not joined.
        let capture = Capture::open_stamped(name, &ethertypes, SNAP, true)
            .map_err(|error| io_error(format_args!("opening a capture on {name}"), error))?;
        let mut senders = Vec::new();
        for (ethertype, groups) in LISTENS {
            let socket = StampedSocket::open(name, *ethertype).map_err(|error| {
                io_error(
                    format_args!("opening {name} for ethertype {ethertype:04x}"),
                    error,
                )
            })?;
            for group in *groups {
                socket
                    .join_multicast(raw_ether::MacAddress(*group))
                    .map_err(|error| {
                        io_error(
                            format_args!("joining {} on {name}", MacAddress(*group)),
                            error,
                        )
                    })?;
            }
            senders.push((*ethertype, socket));
        }
        Ok(Port {
            name: name.to_owned(),
            mac: MacAddress(interface.mac.0),
            capture,
            senders,
            frames: None,
            link_up: true,
        })
    }

    /// Whether the link on `port` is up now, as the kernel sees it.
    pub fn carrier(&self, port: PortIndex) -> bool {
        self.ports.get(port).is_some_and(|port| carrier(&port.name))
    }

    /// Plays `device` on the ports, its port `i` on port `i`, in real
    /// time, until `deadline`: a DUT for a tester on the other end of the
    /// links, for trying the tester without a device. Its frames leave from
    /// the ports' own addresses. It sees each link go down and up as the
    /// port's carrier does, and a frame that cannot be sent is dropped.
    pub fn serve(
        &mut self,
        device: &mut dyn SimDevice,
        deadline: Nanos,
    ) -> Result<(), HarnessError> {
        let ports = device.port_count().min(self.ports.len());
        let mut up: Vec<bool> = (0..ports).map(|port| self.carrier(port)).collect();
        for (port, link_up) in up.iter().enumerate() {
            device.set_link(self.now(), port, *link_up);
        }
        let mut pending: Vec<(Nanos, Emission)> = Vec::new();
        let mut out: Vec<Emission> = Vec::new();
        let mut polled = self.now();
        // A timer still due after it ran, with nothing sent, waits for
        // the device's next.
        let mut handled_timeout = None;
        loop {
            let now = self.now();
            if now - polled >= CARRIER_POLL {
                polled = now;
                for (port, link_up) in up.iter_mut().enumerate() {
                    let carrier = self.carrier(port);
                    if carrier != *link_up {
                        *link_up = carrier;
                        pending.retain(|(_, emission)| emission.port != port);
                        out.retain(|emission| emission.port != port);
                        device.set_link(now, port, carrier);
                    }
                }
            }
            for emission in out.drain(..) {
                pending.push((now + emission.delay.max(0), emission));
            }
            let due = pending
                .iter()
                .enumerate()
                .filter(|(_, (due, _))| *due <= now)
                .min_by_key(|(_, (due, _))| *due)
                .map(|(index, _)| index);
            if let Some(index) = due {
                let (_, emission) = pending.remove(index);
                let port = emission.port;
                let mut frame = emission.frame;
                if port < ports {
                    frame.source = self.mac(port);
                }
                if up.get(port).copied().unwrap_or(false)
                    && let Ok(sent) = self.send(port, &frame)
                    && let Some(token) = emission.token
                {
                    device.handle_transmitted(sent, token, &mut out);
                }
                continue;
            }
            let timeout = device
                .poll_timeout()
                .filter(|due| Some(*due) != handled_timeout);
            if let Some(due) = timeout
                && due <= now
            {
                handled_timeout = Some(due);
                device.handle_timeout(now, &mut out);
                continue;
            }
            if now >= deadline {
                return Ok(());
            }
            let mut wake = deadline.min(now + CARRIER_POLL);
            if let Some(due) = pending.iter().map(|(due, _)| *due).min() {
                wake = wake.min(due);
            }
            if let Some(due) = timeout {
                wake = wake.min(due);
            }
            if let Some((port, received)) = self.receive(wake)?
                && up.get(port).copied().unwrap_or(false)
            {
                device.handle_frame(received.time, port, &received.frame, &mut out);
            }
        }
    }

    /// Has `operator` do what the tests ask at the DUT.
    pub fn set_operator(&mut self, operator: impl Operator + 'static) {
        self.operator = Some(Box::new(operator));
    }

    /// Records the DUT's audio outputs through `input`.
    pub fn set_audio_input(&mut self, input: AudioInput) {
        self.audio_input = Some(input);
    }

    /// How the tester times frames.
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// A port's interface name.
    pub fn name(&self, port: PortIndex) -> Option<&str> {
        self.ports.get(port).map(|port| port.name.as_str())
    }

    /// Frames received that the port did not stamp, so timed by the system
    /// clock instead, on hardware timing. More than a few make the run's
    /// times suspect.
    pub fn unstamped(&self) -> u64 {
        self.unstamped
    }

    fn port(&self, port: PortIndex) -> Result<&Port, HarnessError> {
        self.ports.get(port).ok_or(HarnessError::NoSuchPort(port))
    }

    /// The hardware clock's reading, without the correction.
    fn read_clock(&self) -> Nanos {
        match &self.clock {
            Some(clock) => clock
                .now()
                .map_or_else(|_| system_now() + self.system_offset, nanos),
            None => system_now(),
        }
    }

    fn read_system_offset(&self) -> Nanos {
        self.clock
            .as_ref()
            .and_then(|clock| clock.offset_from_system_clock(SystemClock::Realtime).ok())
            .unwrap_or(self.system_offset)
    }

    /// The hardware clock's lead on the unadjusted system clock, which a
    /// link cycle does not step.
    fn raw_offset(&self) -> Option<Nanos> {
        self.clock
            .as_ref()
            .and_then(|clock| clock.offset_read_against(SystemClock::MonotonicRaw).ok())
    }

    /// The tester's time of a frame received.
    fn received_time(&mut self, time: Duration, clock: Clock) -> Nanos {
        match (self.timing, clock) {
            (Timing::Hardware { .. }, Clock::Hardware) | (Timing::Software, _) => {
                nanos(time) + self.correction
            }
            (Timing::Hardware { .. }, Clock::System) => {
                self.unstamped += 1;
                self.system_offset = self.read_system_offset();
                nanos(time) + self.system_offset + self.correction
            }
        }
    }

    /// The next frame already waiting on any port, without waiting.
    fn take(&mut self) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        for index in 0..self.ports.len() {
            while let Some(captured) = self.ports[index]
                .capture
                .receive(&mut self.buffer, Some(Duration::ZERO))
                .map_err(|error| {
                    io_error(
                        format_args!("receiving on {}", self.ports[index].name),
                        error,
                    )
                })?
            {
                if captured.direction == Direction::Outbound {
                    continue;
                }
                let length = captured.length.min(self.buffer.len());
                let Some(frame) = parse_frame(&self.buffer[..length]) else {
                    continue;
                };
                let time = self.received_time(captured.time, captured.clock);
                return Ok(Some((index, Received { frame, time })));
            }
        }
        Ok(None)
    }

    /// Sends on the socket for `ethertype`, opened if need be, and gives
    /// the time the frame left.
    fn transmit(
        &mut self,
        index: PortIndex,
        ethertype: u16,
        destination: MacAddress,
        payload: &[u8],
    ) -> Result<Nanos, HarnessError> {
        let port = &mut self.ports[index];
        if !port.senders.iter().any(|(kind, _)| *kind == ethertype) {
            let socket = StampedSocket::open(&port.name, ethertype).map_err(|error| {
                io_error(
                    format_args!("opening {} for ethertype {ethertype:04x}", port.name),
                    error,
                )
            })?;
            port.senders.push((ethertype, socket));
        }
        let name = port.name.clone();
        let Some((_, socket)) = port.senders.iter().find(|(kind, _)| *kind == ethertype) else {
            return Err(HarnessError::Io(format!("no socket for {ethertype:04x}")));
        };
        // The capture receives for the tester; what queues here would in
        // time crowd out the times of frames sent, which share its room.
        // This also takes the error a link cycle leaves on it.
        let mut scratch = [0u8; 64];
        for _ in 0..10_000 {
            match socket.receive(&mut scratch, Some(Duration::ZERO)) {
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => break,
            }
        }
        let destination = raw_ether::MacAddress(destination.0);
        match self.timing {
            Timing::Hardware { .. } => {
                socket
                    .send_stamped(destination, payload)
                    .map_err(|error| io_error(format_args!("sending on {name}"), error))?;
                let time = socket
                    .transmit_time(TRANSMIT_WAIT)
                    .map_err(|error| {
                        io_error(format_args!("reading a send time on {name}"), error)
                    })?
                    .ok_or_else(|| {
                        HarnessError::Io(format!(
                            "{name} did not say when the frame it sent left, within {} ms",
                            TRANSMIT_WAIT.as_millis()
                        ))
                    })?;
                Ok(nanos(time) + self.correction)
            }
            Timing::Software => {
                socket
                    .send(destination, payload)
                    .map_err(|error| io_error(format_args!("sending on {name}"), error))?;
                Ok(system_now())
            }
        }
    }
}

impl PortHarness {
    /// Sends a frame from an address other than the port's own, as an
    /// endpoint the tester emulates: whole, through a raw socket, at the
    /// tester's time as it goes rather than stamped.
    fn send_as(&mut self, index: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        let port = &mut self.ports[index];
        if port.frames.is_none() {
            let sender = FrameSender::open(&port.name).map_err(|error| {
                io_error(
                    format_args!("opening {} to send from other addresses", port.name),
                    error,
                )
            })?;
            port.frames = Some(sender);
        }
        let mut bytes = Vec::with_capacity(14 + frame.payload.len());
        bytes.extend_from_slice(&frame.destination.0);
        bytes.extend_from_slice(&frame.source.0);
        bytes.extend_from_slice(&frame.ethertype.to_be_bytes());
        bytes.extend_from_slice(&frame.payload);
        let time = self.now();
        let port = &self.ports[index];
        if let Some(sender) = &port.frames {
            sender.send(&bytes).map_err(|error| {
                io_error(
                    format_args!("sending from {} on {}", frame.source, port.name),
                    error,
                )
            })?;
        }
        Ok(time)
    }
}

impl Harness for PortHarness {
    fn now(&self) -> Nanos {
        self.read_clock() + self.correction
    }

    fn precise_time_stamps(&self) -> bool {
        matches!(self.timing, Timing::Hardware { .. })
    }

    /// A port with no hardware clock, such as a veth, reports a rate that
    /// is not a cable's, so it gives none.
    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        if !self.precise_time_stamps() {
            return None;
        }
        let name = &self.ports.get(port)?.name;
        parse_speed(&std::fs::read_to_string(format!("/sys/class/net/{name}/speed")).ok()?)
    }

    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        self.operator
            .as_mut()
            .is_some_and(|operator| operator.ask(task))
    }

    fn operator_answer(&mut self) -> Option<bool> {
        self.operator
            .as_mut()
            .and_then(|operator| operator.answer())
    }

    fn audio_inputs(&self) -> u16 {
        self.audio_input.as_ref().map_or(0, AudioInput::channels)
    }

    fn start_recording(&mut self) -> Result<(), HarnessError> {
        match self.audio_input.as_mut() {
            Some(input) => input.start().map_err(HarnessError::Io),
            None => Err(HarnessError::Io("the tester has no audio input".to_owned())),
        }
    }

    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        match self.audio_input.as_mut() {
            Some(input) => input.stop().map_err(HarnessError::Io),
            None => Err(HarnessError::Io("the tester has no audio input".to_owned())),
        }
    }

    fn port_count(&self) -> usize {
        self.ports.len()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.ports
            .get(port)
            .map(|port| port.mac)
            .unwrap_or_default()
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        let own = self.port(port)?;
        if !own.link_up {
            return Err(HarnessError::LinkDown(port));
        }
        if frame.source != own.mac {
            return self.send_as(port, frame);
        }
        self.transmit(port, frame.ethertype, frame.destination, &frame.payload)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        if let Some(given_back) = self.given_back.pop_front() {
            return Ok(Some(given_back));
        }
        loop {
            if let Some(received) = self.take()? {
                return Ok(Some(received));
            }
            let now = self.now();
            if now >= deadline {
                return Ok(None);
            }
            let left = Duration::from_nanos(u64::try_from(deadline - now).unwrap_or(u64::MAX));
            let captures: Vec<&Capture> = self.ports.iter().map(|port| &port.capture).collect();
            Capture::ready(&captures, Some(left))
                .map_err(|error| io_error("waiting for frames", error))?;
        }
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        let own = self.port(port)?;
        if own.link_up == up {
            return Ok(());
        }
        let name = own.name.clone();
        let before = self.raw_offset();
        let started = Instant::now();
        let result = change_link(&name, up).and_then(|()| wait_link(&name, up));
        if let (Some(before), Some(after)) = (before, self.raw_offset()) {
            let drift = nanos(started.elapsed()) / 10_000;
            if (after - before).abs() > STEP_FLOOR + drift {
                self.correction += before - after;
            }
        }
        self.ports[port].link_up = carrier(&name);
        result
    }

    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
        for frame in frames.into_iter().rev() {
            self.given_back.push_front(frame);
        }
    }
}

impl Drop for PortHarness {
    /// Leaves no link down that a test took down.
    fn drop(&mut self) {
        for port in &self.ports {
            let taken_down = links().down.contains(&port.name);
            if taken_down {
                let _ = change_link(&port.name, true).and_then(|()| wait_link(&port.name, true));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SECOND;

    #[test]
    fn reads_a_link_rate_the_port_knows() {
        assert_eq!(parse_speed("2500\n"), Some(2500));
        assert_eq!(parse_speed("-1\n"), None);
        assert_eq!(parse_speed("0\n"), None);
        assert_eq!(parse_speed(""), None);
    }

    fn bytes(ethertype: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x01, 0x80, 0xc2, 0x00, 0x00, 0x0e];
        bytes.extend([0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
        bytes.extend(ethertype.to_be_bytes());
        bytes.extend(payload);
        bytes
    }

    #[test]
    fn reads_an_untagged_frame() {
        let frame = parse_frame(&bytes(0x88f7, &[1, 2, 3])).expect("a frame");
        assert_eq!(frame.destination, MacAddress(gptp::DESTINATION));
        assert_eq!(frame.source, MacAddress([0x02, 0, 0, 0, 0, 1]));
        assert_eq!(frame.ethertype, 0x88f7);
        assert_eq!(frame.payload, [1, 2, 3]);
    }

    #[test]
    fn keeps_a_vlan_tag_and_leaves_out_service_tagged_and_short_frames() {
        let tagged = parse_frame(&bytes(0x8100, &[0x60, 0x02, 0x22, 0xf0, 0x02])).expect("a frame");
        assert_eq!(tagged.ethertype, 0x8100);
        assert_eq!(tagged.payload, [0x60, 0x02, 0x22, 0xf0, 0x02]);
        assert!(parse_frame(&bytes(0x88a8, &[0x20, 0x02, 0x81, 0x00])).is_none());
        assert!(parse_frame(&bytes(0x88f7, &[])[..13]).is_none());
    }

    #[test]
    fn times_convert_to_nanoseconds() {
        assert_eq!(nanos(Duration::from_secs(1)), SECOND);
        assert_eq!(nanos(Duration::new(1_000, 5)), 1_000 * SECOND + 5);
    }
}
