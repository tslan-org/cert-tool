//! What a test runs against: the tester's ports, cabled to the DUT.
//!
//! A test is blocking code that calls a [`Harness`]. On a network port,
//! [`receive`](Harness::receive) waits on the socket; in [`sim`](crate::sim)
//! it runs the simulated network up to the deadline. The test cannot tell
//! the two apart, so a test proven in simulation is the test that runs on
//! the cable.

use core::fmt;

use crate::{Frame, MacAddress, Nanos, Received};

/// A tester port, counted from 0.
pub type PortIndex = usize;

/// Why the harness could not do what a test asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessError {
    /// The port does not exist.
    NoSuchPort(PortIndex),
    /// The port's link is down, so nothing can be sent on it.
    LinkDown(PortIndex),
    /// The operating system refused, with its reason.
    Io(String),
}

impl fmt::Display for HarnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchPort(port) => write!(formatter, "tslan-cert has no test port {port}"),
            Self::LinkDown(port) => write!(formatter, "the link on port {port} is down"),
            Self::Io(reason) => write!(formatter, "{reason}"),
        }
    }
}

impl std::error::Error for HarnessError {}

/// Something a test asks the operator to do at the DUT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorTask {
    /// Answer the call from tslan-cert that rings on the DUT.
    AnswerCall,
}

impl OperatorTask {
    /// What the operator is asked to do, as tslan-cert prints it.
    pub fn instruction(self) -> &'static str {
        match self {
            Self::AnswerCall => "answer the call from tslan-cert that rings on the DUT",
        }
    }
}

/// The tester's ports and what can be read of the DUT.
///
/// Times are on the tester's clock, which runs at a steady rate for the
/// whole run: a port's hardware clock on a network port, simulated time in
/// [`sim`](crate::sim).
pub trait Harness {
    /// The time now.
    fn now(&self) -> Nanos;

    /// How many ports the tester has.
    fn port_count(&self) -> usize;

    /// The MAC address of a tester port.
    fn mac(&self, port: PortIndex) -> MacAddress;

    /// Sends a frame, and gives back the time it left, as the port stamped
    /// it.
    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError>;

    /// Waits for the next frame on any port until `deadline`, and gives it
    /// back with its port, or `None` once the deadline has passed.
    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError>;

    /// Gives frames back, to be received again before any others, in the
    /// order given: those a test took while it waited for another, such as
    /// an answer from the DUT's ATDECC entity.
    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>);

    /// Takes a port's link down (`false`) or up.
    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError>;

    /// Lets time pass until `deadline`, dropping what arrives.
    fn wait_until(&mut self, deadline: Nanos) -> Result<(), HarnessError> {
        while self.receive(deadline)?.is_some() {}
        Ok(())
    }

    /// Whether its time stamps are precise enough to see how a stream is
    /// shaped, as a port's hardware clock's and simulated time are. A port
    /// on software time stamps, such as a veth, says no.
    fn precise_time_stamps(&self) -> bool {
        true
    }

    /// Asks the operator to do `task` at the DUT, and goes on at once:
    /// the test sees on the wire whether it was done. `false` when there
    /// is no one to ask.
    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        let _ = task;
        false
    }
}
