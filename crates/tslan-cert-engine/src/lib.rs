//! The engine of tslan-cert.
//!
//! - [`harness`]: what a test runs against. A test sends frames, receives
//!   the device under test's (DUT's) frames with their hardware time
//!   stamps, and takes its own link down and up. The same test runs on a
//!   network port and in [`sim`].
//! - [`sim`]: a simulated network, on simulated time, that connects the
//!   tester to a [`SimDevice`](sim::SimDevice). A test that takes minutes
//!   on a cable takes milliseconds here, with the same result every run.
//! - `port`: the harness on the tester's network ports, Linux only. It
//!   times frames by the ports' PTP hardware clock.
//! - [`peer`]: emulated neighbors built on the protocol crates, that
//!   behave as the standards say or misbehave on request.
//! - [`atdecc`]: the tester's ATDECC controller, which reads the DUT's
//!   state, such as asCapable, with GET_AVB_INFO.
//! - [`verdict`]: what a test concludes, and the evidence for it.

pub mod atdecc;
pub mod frame;
pub mod harness;
pub mod peer;
#[cfg(target_os = "linux")]
pub mod port;
pub mod sim;
pub mod verdict;

pub use frame::{Frame, MacAddress, Received};
pub use harness::{Harness, HarnessError, PortIndex};
pub use verdict::{Evidence, Outcome, Verdict};

/// A time on the tester's clock, in nanoseconds.
pub type Nanos = i128;

pub const MICROSECOND: Nanos = 1_000;
pub const MILLISECOND: Nanos = 1_000_000;
pub const SECOND: Nanos = 1_000_000_000;

/// `count` and the noun for it, singular or plural: "1 test", "5 tests".
pub fn plural(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// `time` in milliseconds, for messages.
pub fn milliseconds(time: Nanos) -> f64 {
    time as f64 / MILLISECOND as f64
}
