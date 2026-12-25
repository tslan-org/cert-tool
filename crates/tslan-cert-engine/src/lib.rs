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
//! - [`playback`]: tones for a listener, and which of them each recorded DUT output plays.
//! - `audio_input`: the tester's audio input, recorded with `arecord`, Linux only.
//! - [`peer`]: emulated neighbors built on the protocol crates, that
//!   behave as the standards say or misbehave on request.
//! - [`atdecc`] and [`atdecc_commands`]: the tester's ATDECC controller,
//!   which reads the DUT's state and sends it AEM commands.
//! - [`entity_model`] and [`media_model`]: the DUT's whole entity model,
//!   and the units, stream ports, clusters and maps in it.
//! - [`media_access`]: the units, clusters and mappings of the DUT read in
//!   one go, its advertisement, and several of its streams at once.
//! - [`media_raw`]: raw video streams, checked and made.
//! - [`video_limits`]: Basic Video's picture sizes, rates and levels by link rate.
//! - [`model_responder`]: the tester as an entity a controller reads.
//! - [`link_rate`]: the rate of the link to the DUT, from the PICS or the
//!   tester's port.
//! - [`pics`]: what the DUT is and does, which decides the tests that
//!   apply.
//! - [`verdict`]: what a test concludes, and the evidence for it.
//! - [`robotics`] and [`tscf`]: the Robotics Profile's frames and the
//!   Robotics TSCF Streams Profile's formats, as pure functions.
//! - [`robotics_peer`]: the tester as a robot's controller and safety
//!   supervisor, for testing an actuator.
//! - [`robotics_atdecc`]: the robotics tests' reads of the DUT's sensor
//!   model.
//! - [`restart`]: restarting the DUT as its PICS says, with REBOOT or by
//!   the operator.

pub mod atdecc;
pub mod atdecc_commands;
#[cfg(target_os = "linux")]
pub mod audio_input;
pub mod bridge_peer;
pub mod call_model;
pub mod calling;
pub mod calling_streams;
pub mod domain1;
pub mod domain1_status;
pub mod entity_model;
pub mod frame;
pub mod gptp_grandmaster;
pub mod gptp_pics;
pub mod h264;
pub mod harness;
pub mod link_rate;
pub mod lite;
pub mod lite_ptp;
pub mod media;
pub mod media_access;
pub mod media_audio;
pub mod media_model;
pub mod media_raw;
pub mod media_video;
pub mod model_responder;
pub mod peer;
pub mod pics;
pub mod playback;
#[cfg(target_os = "linux")]
pub mod port;
pub mod profiles_query;
pub mod raw_limits;
pub mod raw_samples;
pub mod record;
pub mod restart;
pub mod robotics;
pub mod robotics_atdecc;
pub mod robotics_peer;
pub mod sim;
pub mod srp;
pub mod tscf;
pub mod verdict;
pub mod video_extended;
pub mod video_limits;
pub mod voice;
pub mod voice_endpoint;
pub mod voice_streams;
pub mod wireless;
pub mod wireless_air;
pub mod wireless_air_data;
pub mod wireless_air_time;
pub mod wireless_air_wired;
pub mod wireless_capture;

pub use frame::{Frame, MacAddress, Received};
pub use harness::{Harness, HarnessError, OperatorTask, PortIndex};
pub use pics::{Pics, Role, SrClass};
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
