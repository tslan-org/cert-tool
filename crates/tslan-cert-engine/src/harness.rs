//! What a test runs against: the tester's ports, cabled to the DUT.
//!
//! A test is blocking code that calls a [`Harness`]. On a network port,
//! [`receive`](Harness::receive) waits on the socket; in [`sim`](crate::sim)
//! it runs the simulated network up to the deadline. The test cannot tell
//! the two apart, so a test proven in simulation is the test that runs on
//! the cable.

use core::fmt;

use crate::playback::AudioRecording;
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
    /// Say whether the tone plays from audio output `output`, counted from 1, alone.
    ConfirmTone { output: u16 },
    /// Place a call from the DUT to tslan-cert, with pictures or with sound
    /// only, and with a preview allowed or not.
    PlaceCall { pictures: bool, preview: bool },
    /// End the call in progress on the DUT.
    EndCall,
    /// Decline the call from tslan-cert that rings on the DUT.
    DeclineCall,
    /// Restart the DUT: power it off, then on.
    RestartDut,
    /// Set the DUT's AVB Lite media VLAN to `vlan`.
    SetMediaVlan { vlan: u16 },
    /// Make the DUT's Wi-Fi station leave its access point and associate again.
    ReassociateStation,
    /// Make the DUT detect a voice event, such as its wake word.
    CauseVoiceEvent,
    /// Make the DUT play a sound of its own, such as an alarm.
    PlayLocalSound,
    /// Say whether the DUT's own sound is now quieter (`stopped` false) or
    /// has stopped.
    ConfirmLocalSound { stopped: bool },
    /// Say whether the DUT's indicator shows `state`, as Voice Assistant
    /// numbers the indicator states.
    ConfirmIndicator { state: u8 },
    /// Say whether the DUT's display shows tslan-cert's moving test
    /// pattern, sent in H.264 at `level_idc`, with pictures `height` lines
    /// high.
    ConfirmPicture {
        level_idc: u8,
        height: u16,
        frames_per_second: u8,
    },
    /// Disconnect the drive of a zonal endpoint's joint, or connect it
    /// again, and say when it is done.
    ConnectDrive { connected: bool },
}

/// The name of a Voice Assistant indicator state.
fn indicator_name(state: u8) -> &'static str {
    match state {
        0 => "idle",
        1 => "listening",
        2 => "thinking",
        3 => "speaking",
        4 => "muted",
        5 => "attention",
        _ => "a reserved state",
    }
}

impl OperatorTask {
    pub fn instruction(self) -> String {
        match self {
            Self::AnswerCall => "answer the call from tslan-cert that rings on the DUT".to_owned(),
            Self::ConfirmTone { output } => format!(
                "does a tone play from the DUT's audio output {output}{}, and from none of its \
                 other outputs?",
                match output {
                    1 => " (left, on a stereo device)",
                    2 => " (right, on a stereo device)",
                    _ => "",
                }
            ),
            Self::PlaceCall { pictures, preview } => format!(
                "place a call from the DUT to tslan-cert, {}{}",
                if pictures {
                    "with pictures"
                } else {
                    "with sound only"
                },
                if preview {
                    ", allowing a preview"
                } else {
                    ", allowing no preview"
                }
            ),
            Self::EndCall => "end the call in progress on the DUT".to_owned(),
            Self::DeclineCall => {
                "decline the call from tslan-cert that rings on the DUT".to_owned()
            }
            Self::RestartDut => "restart the DUT: power it off, then on".to_owned(),
            Self::SetMediaVlan { vlan } => {
                format!("set the DUT's AVB Lite media VLAN to {vlan}")
            }
            Self::ReassociateStation => {
                "make the DUT's Wi-Fi station leave its access point and associate again".to_owned()
            }
            Self::CauseVoiceEvent => {
                "make the DUT detect a voice event, such as its wake word".to_owned()
            }
            Self::PlayLocalSound => {
                "make the DUT play a sound of its own, such as an alarm, and keep it playing"
                    .to_owned()
            }
            Self::ConfirmLocalSound { stopped: false } => {
                "is the DUT's own sound quieter now than it was?".to_owned()
            }
            Self::ConfirmLocalSound { stopped: true } => {
                "has the DUT's own sound stopped?".to_owned()
            }
            Self::ConfirmIndicator { state } => format!(
                "does the DUT's indicator show the state {}?",
                indicator_name(state)
            ),
            Self::ConfirmPicture {
                level_idc,
                height,
                frames_per_second,
            } => format!(
                "does the DUT's display show a moving test pattern of coloured bars, with no \
                 broken pictures (H.264 level {}, {height}p at {frames_per_second} frames per \
                 second)?",
                crate::video_limits::level_name(level_idc)
            ),
            Self::ConnectDrive { connected: false } => {
                "disconnect from the DUT the drive of the joint under test, and leave the DUT on; \
                 is the drive disconnected?"
                    .to_owned()
            }
            Self::ConnectDrive { connected: true } => {
                "connect the drive to the DUT again and wait until it is ready; is it ready?"
                    .to_owned()
            }
        }
    }

    /// Whether it is answered through [`Harness::operator_answer`].
    pub fn is_question(self) -> bool {
        matches!(
            self,
            Self::ConfirmTone { .. }
                | Self::ConfirmLocalSound { .. }
                | Self::ConfirmIndicator { .. }
                | Self::ConfirmPicture { .. }
                | Self::ConnectDrive { .. }
        )
    }
}

fn no_audio_input() -> HarnessError {
    HarnessError::Io("the tester has no audio input".to_owned())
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
    /// A frame from an address other than the port's own, as from an
    /// endpoint the tester emulates, gives the tester's time as it went.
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

    /// The rate of the link on a tester port in Mb/s, if the harness knows
    /// it.
    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        let _ = port;
        None
    }

    /// Asks the operator to do `task` and goes on at once; `false` when no one is there.
    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        let _ = task;
        false
    }

    /// The answer to the question asked last, once given.
    fn operator_answer(&mut self) -> Option<bool> {
        None
    }

    /// The DUT outputs the audio input records, its channel 1 on output 1; 0 for none.
    fn audio_inputs(&self) -> u16 {
        0
    }

    /// Starts recording the audio input, and goes on at once.
    fn start_recording(&mut self) -> Result<(), HarnessError> {
        Err(no_audio_input())
    }

    /// Stops recording and gives what was recorded since it started.
    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        Err(no_audio_input())
    }
}
