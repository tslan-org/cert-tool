//! Voice Assistant Profile 1.0: the voice endpoint's protocol (§4), its
//! capture layout (§2.2) and its controls (§5).
//!
//! The tests talk to the DUT's voice unit as an assistant would: as an
//! ATDECC controller that reads its capabilities and status, sets its
//! state, registers for its unsolicited notifications and reads and sets
//! its controls.

use atdecc::control::{ControlDescriptor, ControlType, Number, Scalar, UnitCode, ValueType};
use atdecc::stream_format::FormatKind;
use atdecc::{AemCommandType, AemStatus, DescriptorType, EntityId, StreamFormat};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError, Entity};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::playback::{SILENCE, level};
use tslan_cert_engine::restart::{self, RestartError, restartable};
use tslan_cert_engine::srp::{AafHeader, SrpPeer, StreamFrame};
use tslan_cert_engine::srp_atdecc;
use tslan_cert_engine::voice::{
    Capabilities, Controller, Exchange, NO_CONTROL, PLAYED_COPY_NOT_FIXED,
    PLAYOUT_DELAY_CONTROL_TYPE, RESPONSE_TIME, SettingKind, State, Status, VoiceCommand,
    capability, channel_kind, listen, state, status_name, unsolicited_aem, unsolicited_voice,
};
use tslan_cert_engine::voice_endpoint::{CommandKind, EndpointPeer, ReceivedCommand};
use tslan_cert_engine::voice_streams::{
    INT_32BIT, STREAM_WAIT, aaf_samples, carries_sound, listen_to_output, neighbor, stop_listening,
    stream_samples, wait_for_restart,
};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, OperatorTask, Outcome, SECOND, Verdict,
    milliseconds,
};

use crate::{Observes, Pics, Role, TestCase, Untested, UntestedRequirement};

/// The Voice Assistant requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "VA-06",
        how: Untested::NotTestable(
            "when playback leaves the DUT can be seen only at its analog output, with the media \
             probe, which tslan-cert does not have yet",
        ),
    },
    UntestedRequirement {
        requirement: "VA-14",
        how: Untested::NotTestable(
            "not tested here: the AVB Wireless Profile's own tests check a voice endpoint on a \
             wireless hop, when its PICS claims that profile",
        ),
    },
    UntestedRequirement {
        requirement: "VA-16",
        how: Untested::NotTestable(
            "an assistant binds and gates its streams around conversations, which start only \
             when a person speaks to it, and tslan-cert cannot start one",
        ),
    },
    UntestedRequirement {
        requirement: "VA-17",
        how: Untested::NotTestable(
            "how the assistant reads its capture samples happens inside it, and nothing on the \
             wire shows it",
        ),
    },
];

pub static TESTS: [TestCase; 23] = [
    TestCase {
        id: "VA-01.1",
        requirement: "VA-01",
        title: "Voice unit streams exist",
        purpose: "Reads GET_VOICE_CAPABILITIES for the voice unit's playback STREAM_INPUT, reads \
            the capture STREAM_OUTPUT's and the playback STREAM_INPUT's descriptors, and checks \
            that both exist and offer AAF at 48 kHz in 2 or 8 channels. The Basic Audio \
            Profile's own tests check the rest of that profile.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: voice_unit_streams,
    },
    TestCase {
        id: "VA-02.1",
        requirement: "VA-02",
        title: "Voice on capture channel 1",
        purpose: "Reads GET_VOICE_CAPABILITIES and checks that capture channel 1 is the voice, \
            that no other channel is, and that every channel is one of the kinds of §2.2.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: channel_layout,
    },
    TestCase {
        id: "VA-03.1",
        requirement: "VA-03",
        title: "32-bit capture format with AUX",
        purpose: "If the voice unit sets AUX, reads the capture STREAM_OUTPUT's formats and \
            checks that each 24-bit AAF format at 48 kHz has a twin with a bit_depth of 32.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: wide_capture,
    },
    TestCase {
        id: "VA-04.1",
        requirement: "VA-04",
        title: "Played copy in the capture layout",
        purpose: "Reads GET_VOICE_CAPABILITIES and checks that a DUT that sets PLAYED_COPY lists a \
            played channel and reports its offset, and that one that does not lists none and \
            reports an offset of 0.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: played_copy,
    },
    TestCase {
        id: "VA-05.1",
        requirement: "VA-05",
        title: "Capture and playback delays fixed",
        purpose: "Reads GET_VOICE_CAPABILITIES six times over 10 s and checks that the capture \
            and playback delays it reports never change.",
        observes: Observes::WireAndManagement,
        duration_seconds: 11,
        applies: voice_endpoints,
        ports: 1,
        run: fixed_delays,
    },
    TestCase {
        id: "VA-07.1",
        requirement: "VA-07",
        title: "Voice activity byte on channel 1",
        purpose: "If the voice unit sets AUX, sets its capture stream to a bit_depth of 32, \
            listens to it for 2 s and checks that only channel 1 carries a low byte. \
            Inconclusive when no one speaks near the DUT, since the byte is then zero. VA-19.1 \
            checks the byte's bits.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: voice_stream_endpoints,
        ports: 1,
        run: voice_activity_byte,
    },
    TestCase {
        id: "VA-08.1",
        requirement: "VA-08",
        title: "Unused bits zero at 24 bits",
        purpose: "Sets the capture stream to a bit_depth of 24, listens to it for 2 s and checks \
            that the low byte of every sample is zero.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: voice_stream_endpoints,
        ports: 1,
        run: unused_bits_at_24,
    },
    TestCase {
        id: "VA-09.1",
        requirement: "VA-09",
        title: "Voice commands answered in 240 ms",
        purpose: "Sends each of the four voice commands for the voice unit, then an unknown \
            command, an unknown and another stream output, and SET_VOICE_STATE with a reserved \
            bit and with an unknown indicator, and checks that each is answered within 240 ms \
            with the status §4.2 gives it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: voice_endpoints,
        ports: 1,
        run: commands_and_status,
    },
    TestCase {
        id: "VA-10.1",
        requirement: "VA-10",
        title: "Unsolicited status on a change",
        purpose: "Registers one tester controller for unsolicited notifications, changes the \
            voice unit's indicator from another, and checks that the registered one is sent an \
            unsolicited GET_VOICE_STATUS response with the new state within 1 s.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: voice_endpoints,
        ports: 1,
        run: unsolicited_status,
    },
    TestCase {
        id: "VA-11.1",
        requirement: "VA-11",
        title: "Gates keep streams, not restarts",
        purpose: "Listens to the capture stream, closes the capture gate with SET_VOICE_STATE, \
            and checks over 1 s that the stream keeps running and advertised, every sample \
            zero from 50 ms after the gate closed. Then closes both gates, restarts the DUT \
            with REBOOT or by asking the operator, as its PICS says, waits until its MRP shows \
            it back, and checks with GET_VOICE_STATUS that both gates are open.",
        observes: Observes::WireAndManagement,
        duration_seconds: 16,
        applies: restartable_stream_endpoints,
        ports: 1,
        run: gates,
    },
    TestCase {
        id: "VA-12.1",
        requirement: "VA-12",
        title: "Settings as standard controls",
        purpose: "Reads each CONTROL descriptor that GET_VOICE_CAPABILITIES names and checks its \
            control type, value type and unit against §5; then sets one of them from one tester \
            controller and checks that another, registered, is notified within 1 s.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: voice_endpoints,
        ports: 1,
        run: standard_controls,
    },
    TestCase {
        id: "VA-13.1",
        requirement: "VA-13",
        title: "Read-only playout delay control",
        purpose: "Reads the playout delay CONTROL the PICS names and checks its control type, \
            that it is read-only LINEAR_INT32 in microseconds on the voice unit's playback \
            stream, and that SET_CONTROL does not change it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: playout_delay_controls,
        ports: 1,
        run: playout_delay_control,
    },
    TestCase {
        id: "VA-15.1",
        requirement: "VA-15",
        title: "Assistant registers with its endpoint",
        purpose: "Plays a voice endpoint that advertises itself in ADP, waits up to 30 s for the \
            assistant to send it a command, and checks that the same controller registers for \
            its unsolicited notifications within 10 s of that.",
        observes: Observes::Wire,
        duration_seconds: 15,
        applies: assistants,
        ports: 1,
        run: assistant_registers,
    },
    TestCase {
        id: "VA-18.1",
        requirement: "VA-18",
        title: "erle_db polled at most once a second",
        purpose: "Plays a voice endpoint that the assistant serves, and checks over 12 s that \
            the assistant sends GET_VOICE_STATUS no more often than once a second.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: assistants,
        ports: 1,
        run: status_polling,
    },
    TestCase {
        id: "VA-19.1",
        requirement: "VA-19",
        title: "Voice activity byte zero in silence",
        purpose: "If the voice unit sets AUX, sets its capture stream to a bit_depth of 32, \
            listens to it for 3 s and checks that channel 1's voice activity byte sets only the \
            bits its capabilities allow, and is zero in every sample once channel 1 has been \
            below -60 dBFS for 800 ms: 300 ms, and 500 ms of hangover. Inconclusive when the \
            room is never that quiet.",
        observes: Observes::WireAndManagement,
        duration_seconds: 7,
        applies: voice_stream_endpoints,
        ports: 1,
        run: byte_in_silence,
    },
    TestCase {
        id: "VA-20.1",
        requirement: "VA-20",
        title: "Reserved bits and fields zero",
        purpose: "Sends each of the four voice commands for the voice unit and checks that the \
            responses leave the MIX bit, the other reserved flags and every reserved field \
            zero.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: reserved_fields,
    },
    TestCase {
        id: LOCAL_SOUND,
        requirement: "VA-21",
        title: "Own sound ducked; indicator shown",
        purpose: "If the voice unit sets INDICATOR, sets another indicator state and asks the \
            operator whether the DUT shows it. If it sets LOCAL_PLAYBACK, asks the operator to \
            make the DUT play its own sound, waits for LOCAL_PLAYING, then sets DUCK_LOCAL and \
            STOP_LOCAL, and checks with the audio input that the sound falls by the ducking \
            level within 3 dB and then stops; without an audio input, asks the operator.",
        observes: Observes::WireAndOutputs,
        duration_seconds: 10,
        applies: voice_endpoints,
        ports: 1,
        run: local_sound_and_indicator,
    },
    TestCase {
        id: "VA-22.1",
        requirement: "VA-22",
        title: "SET_VOICE_STATE answers the result",
        purpose: "Sets DUCK_LOCAL, STOP_LOCAL and another indicator state with SET_VOICE_STATE \
            and checks that the response, and GET_VOICE_STATUS after it, carry that state, \
            whether or not the DUT can act on those fields.",
        observes: Observes::WireAndManagement,
        duration_seconds: 1,
        applies: voice_endpoints,
        ports: 1,
        run: state_response,
    },
    TestCase {
        id: "VA-23.1",
        requirement: "VA-23",
        title: "Capture gate closes within 5 ms",
        purpose: "Listens to the capture stream, closes the capture gate with SET_VOICE_STATE, \
            and checks that every frame that comes from 6 to 20 ms after the command is \
            silent, and that no frame turns silent partway; VA-11.1 judges the silence after \
            that. A recommendation: a fault gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: voice_stream_endpoints,
        ports: 1,
        run: gate_timing,
    },
    TestCase {
        id: "VA-24.1",
        requirement: "VA-24",
        title: "Voice events numbered and timed",
        purpose: "Learns the PTP time the DUT follows, leading domain 0 when the DUT does not; \
            registers for its notifications; causes events with the mute control the PICS \
            names, or by asking the operator; and checks that each event's event_sequence is \
            one more than the one before, from last_event_sequence on, that a repeat keeps its \
            fields, that event_time is on that PTP time, and that VOICE_EVENT and \
            GET_VOICE_STATUS then give the latest event.",
        observes: Observes::WireAndManagement,
        duration_seconds: 14,
        applies: voice_endpoints,
        ports: 1,
        run: crate::voice_events::events_numbered,
    },
    TestCase {
        id: "VA-25.1",
        requirement: "VA-25",
        title: "Voice events sent within 10 ms",
        purpose: "Causes events as VA-24.1 does and checks that each arrives within 10 ms of \
            its event_time, on the PTP time the DUT follows. A recommendation: a fault gives \
            WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 14,
        applies: voice_endpoints,
        ports: 1,
        run: crate::voice_events::events_prompt,
    },
    TestCase {
        id: "VA-26.1",
        requirement: "VA-26",
        title: "Controls named and kept over restart",
        purpose: "Reads every CONTROL descriptor that GET_VOICE_CAPABILITIES or the PICS names \
            and checks that each has a name; then sets one, restarts the DUT with REBOOT or by \
            asking the operator, as its PICS says, and checks that the setting is kept.",
        observes: Observes::WireAndManagement,
        duration_seconds: 16,
        applies: restartable_voice_endpoints,
        ports: 1,
        run: settings_kept,
    },
    TestCase {
        id: "VA-27.1",
        requirement: "VA-27",
        title: "Assistant drops a repeated event",
        purpose: "Plays a voice endpoint that the assistant serves, sends it a WAKE_WORD event \
            and learns its reaction from the commands that follow, sends the event again with \
            the same event_sequence and checks that the reaction does not come again, then \
            sends a new event and checks that it does.",
        observes: Observes::Wire,
        duration_seconds: 14,
        applies: assistants,
        ports: 1,
        run: crate::voice_events::repeated_event,
    },
];

/// A test for assistants.
pub fn assistants(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::Assistant)).then_some("the DUT is not an assistant")
}

/// A test for voice endpoints.
pub fn voice_endpoints(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::VoiceEndpoint)).then_some("the DUT is not a voice endpoint")
}

/// A test for voice endpoints that the tester can have stream their
/// capture output: those that run MRP.
pub fn voice_stream_endpoints(pics: &Pics) -> Option<&'static str> {
    voice_endpoints(pics).or_else(|| {
        pics.streams.statically_provisioned.then_some(
            "the DUT's streams are statically provisioned, so the tester cannot have it stream \
             its capture output",
        )
    })
}

/// A test for voice endpoints that offer the playout delay control.
pub fn playout_delay_controls(pics: &Pics) -> Option<&'static str> {
    voice_endpoints(pics).or_else(|| {
        pics.voice
            .playout_delay_control
            .is_none()
            .then_some("the PICS names no playout delay control")
    })
}

/// The tester controller that sends the voice tests' commands.
pub const COMMANDER: EntityId = EntityId(0x0274_736c_7c00_0001);

/// The tester controller that registers for unsolicited notifications.
pub const OBSERVER: EntityId = EntityId(0x0274_736c_7c00_0002);

/// How long a command's answer is waited for before it counts as none.
const ANSWER_WAIT: Nanos = SECOND;

/// How long an unsolicited notification is waited for.
const NOTIFICATION_WAIT: Nanos = SECOND;

/// Why a test stopped before its end: the harness failed, or the test
/// has its outcome already.
pub enum Stop {
    Harness(HarnessError),
    Outcome(Outcome),
}

impl From<HarnessError> for Stop {
    fn from(error: HarnessError) -> Self {
        Self::Harness(error)
    }
}

/// A test's result from the outcome or the stop it came to.
pub fn finish(result: Result<Outcome, Stop>) -> Result<Outcome, HarnessError> {
    match result {
        Ok(outcome) | Err(Stop::Outcome(outcome)) => Ok(outcome),
        Err(Stop::Harness(error)) => Err(error),
    }
}

/// A line of evidence at `time`.
pub fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// The DUT's ATDECC entity on port 0, or an inconclusive stop.
pub fn find_entity(harness: &mut dyn Harness) -> Result<Entity, Stop> {
    let mut atdecc = Atdecc::new(harness);
    atdecc
        .entity(harness, 0)
        .map_err(|error| Stop::Outcome(Outcome::inconclusive(error.to_string(), Vec::new())))
}

/// What a test knows of the DUT's voice unit.
pub(crate) struct VoiceUnit {
    pub(crate) entity: Entity,
    pub(crate) capture: u16,
    pub(crate) commander: Controller,
    pub(crate) evidence: Vec<Evidence>,
}

impl VoiceUnit {
    pub(crate) fn find(harness: &mut dyn Harness, pics: &Pics) -> Result<Self, Stop> {
        let entity = find_entity(harness)?;
        Ok(Self {
            entity,
            capture: pics.voice.capture_output,
            commander: Controller::new(COMMANDER, 0x7c00),
            evidence: vec![note(
                harness.now(),
                format!(
                    "voice unit of STREAM_OUTPUT {} of {entity}",
                    pics.voice.capture_output
                ),
            )],
        })
    }

    /// Sends a voice command for the voice unit, or for `index`.
    pub(crate) fn command(
        &mut self,
        harness: &mut dyn Harness,
        command: VoiceCommand,
        index: Option<u16>,
        data: &[u8],
    ) -> Result<Exchange, Stop> {
        let index = index.unwrap_or(self.capture);
        Ok(self
            .commander
            .voice(harness, 0, &self.entity, command, index, data, ANSWER_WAIT)?)
    }

    /// The fields of a SUCCESS answer to a voice command, or a failing
    /// stop: the DUT must answer the four commands for its voice unit.
    pub(crate) fn success(
        &mut self,
        harness: &mut dyn Harness,
        command: VoiceCommand,
        data: &[u8],
    ) -> Result<(Nanos, Vec<u8>), Stop> {
        let exchange = self.command(harness, command, None, data)?;
        let Some(answer) = exchange.last() else {
            return Err(self.fail(format!(
                "the DUT did not answer {} within {} ms",
                command.name(),
                milliseconds(ANSWER_WAIT)
            )));
        };
        if answer.status() != AemStatus::SUCCESS.0 {
            return Err(self.fail(format!(
                "the DUT answered {} for its voice unit with {}",
                command.name(),
                answer.status_name()
            )));
        }
        let Some(data) = answer.payload.get(4..) else {
            return Err(self.fail(format!(
                "the DUT's answer to {} is shorter than the common fields",
                command.name()
            )));
        };
        Ok((answer.time, data.to_vec()))
    }

    pub(crate) fn capabilities(
        &mut self,
        harness: &mut dyn Harness,
    ) -> Result<(Nanos, Capabilities), Stop> {
        let (time, data) = self.success(harness, VoiceCommand::GET_VOICE_CAPABILITIES, &[])?;
        match Capabilities::decode(&data) {
            Ok(capabilities) => Ok((time, capabilities)),
            Err(error) => Err(self.fail(format!(
                "the DUT's GET_VOICE_CAPABILITIES response does not decode: {error}"
            ))),
        }
    }

    pub(crate) fn status(&mut self, harness: &mut dyn Harness) -> Result<Status, Stop> {
        let (_, data) = self.success(harness, VoiceCommand::GET_VOICE_STATUS, &[])?;
        Status::decode(&data).map_err(|error| {
            self.fail(format!(
                "the DUT's GET_VOICE_STATUS response does not decode: {error}"
            ))
        })
    }

    pub(crate) fn fail(&self, summary: String) -> Stop {
        Stop::Outcome(Outcome::fail(summary, self.evidence.clone()))
    }

    /// Registers `controller` for the DUT's unsolicited notifications.
    pub(crate) fn register(
        &mut self,
        harness: &mut dyn Harness,
        controller: &mut Controller,
    ) -> Result<(), Stop> {
        let exchange = controller.aem(
            harness,
            0,
            &self.entity,
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION,
            &[],
            ANSWER_WAIT,
        )?;
        match exchange.last() {
            Some(answer) if answer.status() == AemStatus::SUCCESS.0 => {
                self.evidence.push(note(
                    answer.time,
                    format!(
                        "controller {:016x} registered for unsolicited notifications",
                        controller.id.0
                    ),
                ));
                Ok(())
            }
            Some(answer) => Err(self.fail(format!(
                "the DUT answered REGISTER_UNSOLICITED_NOTIFICATION with {}",
                answer.status_name()
            ))),
            None => {
                Err(self
                    .fail("the DUT did not answer REGISTER_UNSOLICITED_NOTIFICATION".to_owned()))
            }
        }
    }

    /// Takes `controller` off the DUT's list again, whatever it answers.
    pub(crate) fn deregister(
        &mut self,
        harness: &mut dyn Harness,
        controller: &mut Controller,
    ) -> Result<(), Stop> {
        controller.aem(
            harness,
            0,
            &self.entity,
            AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION,
            &[],
            ANSWER_WAIT,
        )?;
        Ok(())
    }
}

/// What is wrong with a capture layout (§2.2, §4.3), if anything.
pub fn layout_problems(capabilities: &Capabilities) -> Vec<String> {
    let mut problems = Vec::new();
    match capabilities.channels.first() {
        None => problems.push("lists no capture channels".to_owned()),
        Some(first) if first.kind != channel_kind::VOICE => problems.push(format!(
            "lists capture channel 1 as kind {}, not the voice (1)",
            first.kind
        )),
        Some(_) => {}
    }
    for (channel, entry) in capabilities.channels.iter().enumerate().skip(1) {
        if entry.kind == channel_kind::VOICE {
            problems.push(format!(
                "lists capture channel {} as the voice, which only channel 1 carries",
                channel + 1
            ));
        }
    }
    for (channel, entry) in capabilities.channels.iter().enumerate() {
        if entry.kind > channel_kind::PLAYED {
            problems.push(format!(
                "lists capture channel {} as kind {}, none of the kinds of §2.2",
                channel + 1,
                entry.kind
            ));
        }
    }
    problems
}

/// What is wrong with the played copy's place in a capture layout
/// (§2.2, §4.3), if anything.
pub fn played_copy_problems(capabilities: &Capabilities) -> Vec<String> {
    let played = capabilities
        .channels
        .iter()
        .filter(|entry| entry.kind == channel_kind::PLAYED)
        .count();
    let mut problems = Vec::new();
    if capabilities.has(capability::PLAYED_COPY) {
        if played == 0 {
            problems.push("sets PLAYED_COPY but lists no played channel".to_owned());
        }
    } else {
        if played > 0 {
            problems.push(format!(
                "lists {played} played channels without setting PLAYED_COPY"
            ));
        }
        if capabilities.played_copy_offset != 0 {
            problems.push(format!(
                "reports a played_copy_offset of {} without setting PLAYED_COPY, where §4.3 \
                 asks for 0",
                capabilities.played_copy_offset
            ));
        }
    }
    problems
}

/// How the played copy's offset reads, for the evidence.
fn describe_offset(offset: i16) -> String {
    if offset == PLAYED_COPY_NOT_FIXED {
        "not fixed (0x7FFF)".to_owned()
    } else {
        format!("{offset} frames")
    }
}

fn channel_layout(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (time, capabilities) = unit.capabilities(harness)?;
        let kinds: Vec<String> = capabilities
            .channels
            .iter()
            .map(|entry| entry.kind.to_string())
            .collect();
        unit.evidence.push(note(
            time,
            format!(
                "capture channel kinds, from channel 1: {}",
                kinds.join(", ")
            ),
        ));
        let problems = layout_problems(&capabilities);
        if let Some(first) = problems.first() {
            return Ok(Outcome::fail(format!("the DUT {first}"), unit.evidence));
        }
        Ok(Outcome::pass(
            format!(
                "the voice on channel 1 of {}, every channel of a kind of §2.2",
                capabilities.channels.len()
            ),
            unit.evidence,
        ))
    })())
}

fn played_copy(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (time, capabilities) = unit.capabilities(harness)?;
        let set = capabilities.has(capability::PLAYED_COPY);
        unit.evidence.push(note(
            time,
            format!(
                "PLAYED_COPY {}, played_copy_offset {}",
                if set { "set" } else { "clear" },
                describe_offset(capabilities.played_copy_offset)
            ),
        ));
        let problems = played_copy_problems(&capabilities);
        if let Some(first) = problems.first() {
            return Ok(Outcome::fail(format!("the DUT {first}"), unit.evidence));
        }
        let summary = if set {
            format!(
                "sets PLAYED_COPY, lists a played channel, offset {}",
                describe_offset(capabilities.played_copy_offset)
            )
        } else {
            "carries no played copy, and says so".to_owned()
        };
        Ok(Outcome::pass(summary, unit.evidence))
    })())
}

/// The first change in a run of reported delays, if any: each is a time
/// with the capture and playback delays read then.
pub fn delay_change(reads: &[(Nanos, u32, u32)]) -> Option<String> {
    let (_, capture, playback) = *reads.first()?;
    reads
        .iter()
        .find_map(|(time, read_capture, read_playback)| {
            (*read_capture != capture || *read_playback != playback).then(|| {
                format!(
                    "reported capture and playback delays of {read_capture} and {read_playback} ns \
                 at {:.0} ms, after {capture} and {playback} ns",
                    milliseconds(*time - reads[0].0)
                )
            })
        })
}

fn fixed_delays(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const READS: usize = 6;
    const EVERY: Nanos = 2 * SECOND;
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let mut reads = Vec::new();
        for read in 0..READS {
            if read > 0 {
                let next = harness.now() + EVERY;
                harness.wait_until(next)?;
            }
            let (time, capabilities) = unit.capabilities(harness)?;
            reads.push((
                time,
                capabilities.capture_delay_ns,
                capabilities.playback_delay_ns,
            ));
        }
        let (start, capture, playback) = reads[0];
        unit.evidence.push(note(
            start,
            format!("capture delay {capture} ns, playback delay {playback} ns"),
        ));
        if let Some(change) = delay_change(&reads) {
            return Ok(Outcome::fail(format!("the DUT {change}"), unit.evidence));
        }
        Ok(Outcome::pass(
            format!(
                "capture delay {capture} ns and playback delay {playback} ns in all {READS} reads"
            ),
            unit.evidence,
        ))
    })())
}

/// Why an exchange breaks the 240 ms rule of §4.2, if it does.
pub fn slow_answer(what: &str, exchange: &Exchange) -> Option<String> {
    match exchange.longest_wait() {
        None => Some(format!("did not answer {what}")),
        Some(wait) if wait > RESPONSE_TIME => Some(format!(
            "took {:.1} ms to answer {what}, over the 240 ms limit",
            milliseconds(wait)
        )),
        Some(_) if exchange.last().is_none() => {
            Some(format!("answered {what} with IN_PROGRESS and then nothing"))
        }
        Some(_) => None,
    }
}

/// A voice command VA-09.1 sends: what it is, for messages, its type,
/// the stream output it names if not the voice unit's, its fields, and
/// the statuses it may be answered with.
type Check = (
    String,
    VoiceCommand,
    Option<u16>,
    Vec<u8>,
    &'static [AemStatus],
);

fn commands_and_status(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let current = unit.status(harness)?;
        let settable = State {
            state_flags: current.state_flags & state::SETTABLE,
            indicator: current.indicator,
        };
        let capture = unit.capture;
        // Each command, and what it must be answered with.
        let checks: [Check; 9] = [
            (
                "GET_VOICE_CAPABILITIES".to_owned(),
                VoiceCommand::GET_VOICE_CAPABILITIES,
                None,
                Vec::new(),
                &[AemStatus::SUCCESS],
            ),
            (
                "GET_VOICE_STATUS".to_owned(),
                VoiceCommand::GET_VOICE_STATUS,
                None,
                Vec::new(),
                &[AemStatus::SUCCESS],
            ),
            (
                "SET_VOICE_STATE, with the state it has".to_owned(),
                VoiceCommand::SET_VOICE_STATE,
                None,
                settable.encode(),
                &[AemStatus::SUCCESS],
            ),
            (
                "VOICE_EVENT".to_owned(),
                VoiceCommand::VOICE_EVENT,
                None,
                Vec::new(),
                &[AemStatus::SUCCESS],
            ),
            (
                "command type 0x0004, which the profile does not define".to_owned(),
                VoiceCommand(0x0004),
                None,
                Vec::new(),
                &[AemStatus::NOT_IMPLEMENTED],
            ),
            (
                "GET_VOICE_STATUS for STREAM_OUTPUT 65535".to_owned(),
                VoiceCommand::GET_VOICE_STATUS,
                Some(0xffff),
                Vec::new(),
                &[AemStatus::NO_SUCH_DESCRIPTOR],
            ),
            (
                format!(
                    "GET_VOICE_STATUS for STREAM_OUTPUT {}",
                    capture.wrapping_add(1)
                ),
                VoiceCommand::GET_VOICE_STATUS,
                Some(capture.wrapping_add(1)),
                Vec::new(),
                &[AemStatus::NOT_SUPPORTED, AemStatus::NO_SUCH_DESCRIPTOR],
            ),
            (
                "SET_VOICE_STATE with reserved state bit 7 set".to_owned(),
                VoiceCommand::SET_VOICE_STATE,
                None,
                State {
                    state_flags: settable.state_flags | 0x80,
                    ..settable
                }
                .encode(),
                &[AemStatus::BAD_ARGUMENTS],
            ),
            (
                "SET_VOICE_STATE with the reserved indicator 6".to_owned(),
                VoiceCommand::SET_VOICE_STATE,
                None,
                State {
                    indicator: 6,
                    ..settable
                }
                .encode(),
                &[AemStatus::BAD_ARGUMENTS],
            ),
        ];
        let mut longest = 0;
        for (what, command, index, data, expected) in checks {
            let exchange = unit.command(harness, command, index, &data)?;
            if let Some(problem) = slow_answer(&what, &exchange) {
                unit.evidence
                    .push(note(exchange.sent, format!("sent {what}")));
                return Ok(Outcome::fail(format!("the DUT {problem}"), unit.evidence));
            }
            longest = longest.max(exchange.longest_wait().unwrap_or(0));
            let Some(answer) = exchange.last() else {
                continue;
            };
            unit.evidence.push(note(
                answer.time,
                format!(
                    "{what}: {} after {:.2} ms",
                    answer.status_name(),
                    milliseconds(answer.time - exchange.sent)
                ),
            ));
            if !expected.iter().any(|status| status.0 == answer.status()) {
                let names: Vec<String> = expected
                    .iter()
                    .map(|status| status_name(status.0))
                    .collect();
                return Ok(Outcome::fail(
                    format!(
                        "the DUT answered {what} with {}, where §4.2 gives {}",
                        answer.status_name(),
                        names.join(" or ")
                    ),
                    unit.evidence,
                ));
            }
        }
        Ok(Outcome::pass(
            format!(
                "answered 9 voice commands with the statuses of §4.2, the slowest in {:.2} ms",
                milliseconds(longest)
            ),
            unit.evidence,
        ))
    })())
}

fn unsolicited_status(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let mut observer = Controller::new(OBSERVER, 0x7d00);
        unit.register(harness, &mut observer)?;
        let current = unit.status(harness)?;
        let before = State {
            state_flags: current.state_flags & state::SETTABLE,
            indicator: current.indicator,
        };
        let after = State {
            indicator: if before.indicator == 1 { 0 } else { 1 },
            ..before
        };
        let (time, _) = unit.success(harness, VoiceCommand::SET_VOICE_STATE, &after.encode())?;
        unit.evidence.push(note(
            time,
            format!(
                "controller {:016x} set the indicator from {} to {}",
                COMMANDER.0, before.indicator, after.indicator
            ),
        ));
        let deadline = harness.now() + NOTIFICATION_WAIT;
        let notifications = listen(harness, 0, deadline, &mut |received| {
            unsolicited_voice(received).is_some_and(|(controller, command, data)| {
                controller == OBSERVER
                    && command == VoiceCommand::GET_VOICE_STATUS
                    && Status::decode(&data).is_ok_and(|status| status.indicator == after.indicator)
            })
        })?;
        unit.success(harness, VoiceCommand::SET_VOICE_STATE, &before.encode())?;
        unit.deregister(harness, &mut observer)?;
        let Some(first) = notifications.first() else {
            return Ok(Outcome::fail(
                format!(
                    "the DUT sent the registered controller no unsolicited GET_VOICE_STATUS with \
                     the new indicator within {} ms",
                    milliseconds(NOTIFICATION_WAIT)
                ),
                unit.evidence,
            ));
        };
        unit.evidence.push(note(
            first.time,
            "unsolicited GET_VOICE_STATUS to the registered controller",
        ));
        Ok(Outcome::pass(
            format!(
                "told the registered controller of the change in {:.2} ms",
                milliseconds((first.time - time).max(0))
            ),
            unit.evidence,
        ))
    })())
}

/// What is wrong with a setting's CONTROL descriptor (§5), if anything.
pub fn control_problems(
    setting: &str,
    kind: SettingKind,
    control: &ControlDescriptor,
) -> Vec<String> {
    let mut problems = Vec::new();
    let linear = control.linear().next();
    match kind {
        SettingKind::Gain => {
            if control.control_type != ControlType::GAIN {
                problems.push(format!(
                    "gives its {setting} control type {:016x}, not GAIN",
                    control.control_type.0
                ));
            }
            match linear {
                None => problems.push(format!("gives its {setting} control no linear value")),
                Some(value) if !(0xb0..=0xbd).contains(&value.unit.code.0) => {
                    problems.push(format!(
                        "gives its {setting} control unit code {:#04x}, not a level in dB",
                        value.unit.code.0
                    ));
                }
                Some(value) if setting == "ducking level" && value.maximum.to_f64() > 0.0 => {
                    problems.push(format!(
                        "lets its ducking level go above 0 dB, to {}",
                        value.maximum.to_f64()
                    ));
                }
                Some(_) => {}
            }
        }
        SettingKind::Enable => {
            if control.control_type != ControlType::ENABLE {
                problems.push(format!(
                    "gives its {setting} control type {:016x}, not ENABLE",
                    control.control_type.0
                ));
            }
            if control.value_type != ValueType::LINEAR_UINT8 {
                problems.push(format!(
                    "gives its {setting} control value type {:#06x}, not LINEAR_UINT8",
                    control.value_type.0
                ));
            }
            if let Some(value) = linear
                && value.maximum.to_f64() != 255.0
            {
                problems.push(format!(
                    "gives its {setting} control a maximum of {}, not 255 for on",
                    value.maximum.to_f64()
                ));
            }
        }
    }
    problems
}

/// Reads a CONTROL descriptor, or a failing stop.
pub(crate) fn read_control(
    unit: &mut VoiceUnit,
    harness: &mut dyn Harness,
    index: u16,
) -> Result<Vec<u8>, Stop> {
    let mut payload = vec![0; 8];
    payload[4..6].copy_from_slice(&DescriptorType::CONTROL.0.to_be_bytes());
    payload[6..8].copy_from_slice(&index.to_be_bytes());
    let entity = unit.entity;
    let exchange = unit.commander.aem(
        harness,
        0,
        &entity,
        AemCommandType::READ_DESCRIPTOR,
        &payload,
        ANSWER_WAIT,
    )?;
    match exchange.last() {
        Some(answer) if answer.status() == AemStatus::SUCCESS.0 && answer.payload.len() > 4 => {
            Ok(answer.payload[4..].to_vec())
        }
        Some(answer) => Err(unit.fail(format!(
            "the DUT answered READ_DESCRIPTOR for CONTROL {index} with {}",
            answer.status_name()
        ))),
        None => Err(unit.fail(format!(
            "the DUT did not answer READ_DESCRIPTOR for CONTROL {index}"
        ))),
    }
}

/// SET_CONTROL of one linear value, and the status and value the DUT
/// answers with, and when the command was sent.
pub(crate) fn set_control(
    unit: &mut VoiceUnit,
    harness: &mut dyn Harness,
    index: u16,
    scalar: Scalar,
    value: Number,
) -> Result<Option<(u8, Vec<u8>, Nanos)>, Stop> {
    let mut payload = DescriptorType::CONTROL.0.to_be_bytes().to_vec();
    payload.extend_from_slice(&index.to_be_bytes());
    let mut bytes = vec![0; scalar.size()];
    scalar.write(value, &mut bytes);
    payload.extend_from_slice(&bytes);
    let entity = unit.entity;
    let exchange = unit.commander.aem(
        harness,
        0,
        &entity,
        AemCommandType::SET_CONTROL,
        &payload,
        ANSWER_WAIT,
    )?;
    Ok(exchange.last().map(|answer| {
        (
            answer.status(),
            answer.payload.get(4..).unwrap_or_default().to_vec(),
            exchange.sent,
        )
    }))
}

/// Another value a linear control can take than its current one: a
/// step up, or else a step down.
fn other_value(control: &ControlDescriptor) -> Option<Number> {
    let value = control.linear().next()?;
    let current = value.current.to_f64();
    let step = value.step.to_f64().abs().max(1.0);
    let up = current + step;
    let down = current - step;
    let chosen = if up <= value.maximum.to_f64() {
        up
    } else if down >= value.minimum.to_f64() {
        down
    } else {
        return None;
    };
    Some(match value.current {
        Number::Float(_) => Number::Float(chosen),
        _ => Number::Int(chosen as i64),
    })
}

fn standard_controls(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        let settings: Vec<(&str, u16, SettingKind)> = capabilities
            .controls
            .settings()
            .into_iter()
            .filter(|(_, index, _)| *index != NO_CONTROL)
            .collect();
        if settings.is_empty() {
            return Ok(Outcome::inconclusive(
                "the DUT's capabilities name no CONTROL descriptors to check",
                unit.evidence,
            ));
        }
        // A control to set: the first writable one.
        let mut writable = None;
        for (setting, index, kind) in &settings {
            let bytes = read_control(&mut unit, harness, *index)?;
            let control = match ControlDescriptor::decode(&bytes) {
                Ok(control) => control,
                Err(error) => {
                    return Ok(Outcome::fail(
                        format!("the DUT's CONTROL {index} descriptor does not decode: {error:?}"),
                        unit.evidence,
                    ));
                }
            };
            unit.evidence.push(note(
                harness.now(),
                format!(
                    "{setting}: CONTROL {index}, \"{}\", type {:016x}",
                    control.object_name, control.control_type.0
                ),
            ));
            let problems = control_problems(setting, *kind, &control);
            if let Some(first) = problems.first() {
                return Ok(Outcome::fail(format!("the DUT {first}"), unit.evidence));
            }
            if writable.is_none()
                && !control.read_only
                && let (Some(scalar), Some(value), Some(old)) = (
                    control.value_type.scalar(),
                    other_value(&control),
                    control.linear().next().map(|value| value.current),
                )
            {
                writable = Some((*index, scalar, value, old));
            }
        }
        let Some((index, scalar, value, old)) = writable else {
            return Ok(Outcome::inconclusive(
                "every control the DUT names is read-only, so none can be changed to see its \
                 notification",
                unit.evidence,
            ));
        };
        let mut observer = Controller::new(OBSERVER, 0x7d00);
        unit.register(harness, &mut observer)?;
        let set = set_control(&mut unit, harness, index, scalar, value)?;
        let set_at = set.as_ref().map_or(harness.now(), |(_, _, sent)| *sent);
        match set {
            Some((status, _, _)) if status == AemStatus::SUCCESS.0 => {}
            Some((status, _, _)) => {
                return Ok(Outcome::inconclusive(
                    format!(
                        "the DUT answered SET_CONTROL for CONTROL {index} with {}, so no change \
                         could be made to see its notification",
                        status_name(status)
                    ),
                    unit.evidence,
                ));
            }
            None => {
                return Ok(Outcome::fail(
                    format!("the DUT did not answer SET_CONTROL for CONTROL {index}"),
                    unit.evidence,
                ));
            }
        }
        unit.evidence.push(note(
            set_at,
            format!("controller {:016x} set CONTROL {index}", COMMANDER.0),
        ));
        let deadline = harness.now() + NOTIFICATION_WAIT;
        let notifications = listen(harness, 0, deadline, &mut |received| {
            unsolicited_aem(received).is_some_and(|(controller, command_type, payload)| {
                controller == OBSERVER
                    && matches!(
                        command_type,
                        AemCommandType::SET_CONTROL | AemCommandType::GET_CONTROL
                    )
                    && atdecc::aem::target_descriptor(&payload)
                        == Some((DescriptorType::CONTROL, index))
            })
        })?;
        set_control(&mut unit, harness, index, scalar, old)?;
        unit.deregister(harness, &mut observer)?;
        let Some(first) = notifications.first() else {
            return Ok(Outcome::fail(
                format!(
                    "the DUT sent the registered controller no unsolicited notification within \
                     {} ms of CONTROL {index} changing",
                    milliseconds(NOTIFICATION_WAIT)
                ),
                unit.evidence,
            ));
        };
        unit.evidence.push(note(
            first.time,
            "unsolicited SET_CONTROL to the registered controller",
        ));
        Ok(Outcome::pass(
            format!(
                "{} controls of the standard types, and a change notified in {:.2} ms",
                settings.len(),
                milliseconds((first.time - set_at).max(0))
            ),
            unit.evidence,
        ))
    })())
}

/// What is wrong with the playout delay control (§5), if anything.
pub fn playout_control_problems(control: &ControlDescriptor, playback_input: u16) -> Vec<String> {
    let mut problems = Vec::new();
    if control.control_type.0 != PLAYOUT_DELAY_CONTROL_TYPE {
        problems.push(format!(
            "gives it control type {:016x}, not {PLAYOUT_DELAY_CONTROL_TYPE:016x}",
            control.control_type.0
        ));
    }
    if control.value_type != ValueType::LINEAR_INT32 {
        problems.push(format!(
            "gives it value type {:#06x}, not LINEAR_INT32",
            control.value_type.0
        ));
    }
    if !control.read_only {
        problems.push("does not mark it read-only".to_owned());
    }
    match control.linear().next() {
        Some(value) if value.unit.code == UnitCode::SECONDS && value.unit.multiplier == -6 => {}
        Some(value) => problems.push(format!(
            "gives it unit code {:#04x} with multiplier {}, not microseconds",
            value.unit.code.0, value.unit.multiplier
        )),
        None => problems.push("gives it no linear value".to_owned()),
    }
    if control.signal_type != DescriptorType::STREAM_INPUT || control.signal_index != playback_input
    {
        problems.push(format!(
            "ties it to descriptor type {:#06x} index {}, not the voice unit's playback \
             STREAM_INPUT {playback_input}",
            control.signal_type.0, control.signal_index
        ));
    }
    problems
}

fn playout_delay_control(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let Some(index) = pics.voice.playout_delay_control else {
            return Ok(Outcome::inconclusive(
                "the PICS names no playout delay control",
                Vec::new(),
            ));
        };
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        let bytes = read_control(&mut unit, harness, index)?;
        let control = match ControlDescriptor::decode(&bytes) {
            Ok(control) => control,
            Err(error) => {
                return Ok(Outcome::fail(
                    format!("the DUT's CONTROL {index} descriptor does not decode: {error:?}"),
                    unit.evidence,
                ));
            }
        };
        let current = control.linear().next().map(|value| value.current);
        unit.evidence.push(note(
            harness.now(),
            format!(
                "CONTROL {index}, \"{}\", type {:016x}, current {:?}",
                control.object_name, control.control_type.0, current
            ),
        ));
        let problems = playout_control_problems(&control, capabilities.stream_input_index);
        if let Some(first) = problems.first() {
            return Ok(Outcome::fail(
                format!("the DUT's playout delay control: it {first}"),
                unit.evidence,
            ));
        }
        let Some(current) = current else {
            return Ok(Outcome::fail(
                "the DUT's playout delay control has no value",
                unit.evidence,
            ));
        };
        let changed = Number::Int(current.to_f64() as i64 + 1_000);
        let set = set_control(&mut unit, harness, index, Scalar::I32, changed)?;
        if let Some((status, values, _)) = set
            && status == AemStatus::SUCCESS.0
        {
            let mut written = vec![0; 4];
            Scalar::I32.write(changed, &mut written);
            if values == written {
                return Ok(Outcome::fail(
                    "the DUT took SET_CONTROL on its read-only playout delay control",
                    unit.evidence,
                ));
            }
        }
        Ok(Outcome::pass(
            format!(
                "a read-only LINEAR_INT32 playout delay in microseconds, now {} us",
                current.to_f64()
            ),
            unit.evidence,
        ))
    })())
}

/// How long the stream tests listen to the capture stream.
const LISTEN: Nanos = 2 * SECOND;

/// How long after SET_VOICE_STATE closed the gate the tester lets frames
/// already on their way arrive before it judges the gate: the 5 ms §4.5
/// gives the endpoint, a block, and a maximum transit time, with room.
const GATE_GRACE: Nanos = 50 * MILLISECOND;

/// The longest pause a gated capture stream may show.
const ALLOWED_PAUSE: Nanos = 50 * MILLISECOND;

/// Whether `formats` include AAF at 48 kHz in a stream size that the
/// Basic Audio Profile requires of every device: 2 or 8 channels.
pub fn basic_audio_size(formats: &[StreamFormat]) -> bool {
    formats.iter().any(|format| {
        matches!(format.kind(), FormatKind::Aaf(aaf)
            if format.sample_rate() == Some(48_000) && matches!(aaf.channels, 2 | 8))
    })
}

/// The format of `formats` in 32-bit integers with `bit_depth`, as like
/// `current` as there is: the same channels and samples per frame if one
/// has them.
pub fn format_with_depth(
    formats: &[StreamFormat],
    current: StreamFormat,
    bit_depth: u8,
) -> Option<StreamFormat> {
    let aaf = |format: &StreamFormat| match format.kind() {
        FormatKind::Aaf(aaf) if aaf.sample_format == INT_32BIT => Some(aaf),
        _ => None,
    };
    let candidates: Vec<StreamFormat> = formats
        .iter()
        .copied()
        .filter(|format| aaf(format).is_some_and(|aaf| aaf.bit_depth == bit_depth))
        .collect();
    let same_size = aaf(&current).and_then(|now| {
        candidates.iter().copied().find(|format| {
            aaf(format).is_some_and(|aaf| {
                aaf.channels == now.channels && aaf.samples_per_frame == now.samples_per_frame
            })
        })
    });
    same_size.or_else(|| candidates.first().copied())
}

/// The capture stream as the tester hears it.
struct Capture {
    peer: SrpPeer,
    atdecc: Atdecc,
    stream_id: u64,
    /// The format the capture output had before the test set another.
    original: Option<StreamFormat>,
}

impl VoiceUnit {
    pub(crate) fn inconclusive(&self, summary: impl Into<String>) -> Stop {
        Stop::Outcome(Outcome::inconclusive(summary, self.evidence.clone()))
    }

    pub(crate) fn not_applicable(&self, summary: impl Into<String>) -> Stop {
        Stop::Outcome(Outcome::new(
            Verdict::NotApplicable,
            summary,
            self.evidence.clone(),
        ))
    }

    /// The current format and the formats of the DUT's STREAM_INPUT or
    /// STREAM_OUTPUT `index`: a failing stop if the DUT has no such
    /// descriptor, which its voice unit names.
    fn stream_formats(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<(StreamFormat, Vec<StreamFormat>), Stop> {
        let kind = if descriptor_type == DescriptorType::STREAM_INPUT {
            "STREAM_INPUT"
        } else {
            "STREAM_OUTPUT"
        };
        let read = srp_atdecc::with_stream_descriptor(
            atdecc,
            harness,
            0,
            descriptor_type,
            index,
            |read| (read.current_format, read.formats().collect::<Vec<_>>()),
        );
        match read {
            Ok(formats) => Ok(formats),
            Err(AtdeccError::Refused { status, .. })
                if status == AemStatus::NO_SUCH_DESCRIPTOR.0 =>
            {
                Err(self.fail(format!(
                    "the DUT has no {kind} {index}, which its voice unit names"
                )))
            }
            Err(AtdeccError::Harness(error)) => Err(Stop::Harness(error)),
            Err(error) => Err(self.inconclusive(format!("could not read {kind} {index}: {error}"))),
        }
    }

    /// Has the DUT stream its capture output to the tester, set first to
    /// a format with `bit_depth` if one is given.
    fn listen_to_capture(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
        bit_depth: Option<u8>,
    ) -> Result<Capture, Stop> {
        let capture = self.capture;
        let mut atdecc = Atdecc::new(harness);
        let (current, formats) =
            self.stream_formats(harness, &mut atdecc, DescriptorType::STREAM_OUTPUT, capture)?;
        let mut original = None;
        if let Some(bit_depth) = bit_depth {
            let Some(format) = format_with_depth(&formats, current, bit_depth) else {
                return Err(self.not_applicable(format!(
                    "the DUT offers no capture format in 32-bit integers with a bit_depth of \
                     {bit_depth}"
                )));
            };
            if format != current {
                match srp_atdecc::set_stream_format(
                    &mut atdecc,
                    harness,
                    0,
                    DescriptorType::STREAM_OUTPUT,
                    capture,
                    format,
                ) {
                    Ok(_) => original = Some(current),
                    Err(AtdeccError::Harness(error)) => return Err(Stop::Harness(error)),
                    Err(error) => {
                        return Err(self.inconclusive(format!(
                            "the DUT would not set its capture stream to {:016x}: {error}",
                            format.0
                        )));
                    }
                }
                self.evidence.push(note(
                    harness.now(),
                    format!("capture stream set to {:016x}", format.0),
                ));
            }
        }
        let mut peer = neighbor(harness, pics, 0);
        let declaration = match listen_to_output(&mut peer, harness, self.entity.id, capture)? {
            Ok(declaration) => declaration,
            Err(reason) => {
                peer.finish(harness)?;
                return Err(self.inconclusive(reason));
            }
        };
        let deadline = harness.now() + STREAM_WAIT;
        let Some(first) = peer.wait_for_stream(harness, deadline, declaration.stream_id)? else {
            peer.finish(harness)?;
            return Err(self.inconclusive(format!(
                "the DUT did not send its capture stream within {} s of Listener Ready",
                STREAM_WAIT / SECOND
            )));
        };
        self.evidence.push(note(
            first,
            format!("capture stream {:016x} starts", declaration.stream_id),
        ));
        Ok(Capture {
            peer,
            atdecc,
            stream_id: declaration.stream_id,
            original,
        })
    }

    /// Stops listening to the capture stream, and puts its format back.
    fn stop_capture(&mut self, harness: &mut dyn Harness, capture: Capture) -> Result<(), Stop> {
        let Capture {
            mut peer,
            mut atdecc,
            stream_id,
            original,
        } = capture;
        let output = self.capture;
        stop_listening(&mut peer, harness, self.entity.id, output, stream_id)?;
        peer.finish(harness)?;
        if let Some(format) = original {
            let restored = srp_atdecc::set_stream_format(
                &mut atdecc,
                harness,
                0,
                DescriptorType::STREAM_OUTPUT,
                output,
                format,
            );
            if let Err(AtdeccError::Harness(error)) = restored {
                return Err(Stop::Harness(error));
            }
        }
        Ok(())
    }

    /// Listens to the capture stream at `bit_depth` for `listen`: its
    /// header and samples.
    fn capture_samples(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
        bit_depth: u8,
        listen: Nanos,
    ) -> Result<(AafHeader, Vec<u32>), Stop> {
        let mut capture = self.listen_to_capture(harness, pics, Some(bit_depth))?;
        let until = harness.now() + listen;
        let frames = capture
            .peer
            .collect_stream(harness, until, capture.stream_id)?;
        self.stop_capture(harness, capture)?;
        let Some((header, samples)) = stream_samples(&frames) else {
            return Err(self.inconclusive(
                "the capture stream carried no AAF frame in 32-bit integers to read",
            ));
        };
        if header.bit_depth != bit_depth {
            return Err(self.inconclusive(format!(
                "the capture stream came with a bit_depth of {} after SET_STREAM_FORMAT asked \
                 for {bit_depth}",
                header.bit_depth
            )));
        }
        self.evidence.push(note(
            harness.now(),
            format!(
                "{} samples in {} channels at a bit_depth of {bit_depth}",
                samples.len(),
                header.channels
            ),
        ));
        Ok((header, samples))
    }
}

fn voice_unit_streams(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (time, capabilities) = unit.capabilities(harness)?;
        let capture = unit.capture;
        let playback = capabilities.stream_input_index;
        unit.evidence.push(note(
            time,
            format!("capture STREAM_OUTPUT {capture}, playback STREAM_INPUT {playback}"),
        ));
        let mut atdecc = Atdecc::new(harness);
        let (_, capture_formats) =
            unit.stream_formats(harness, &mut atdecc, DescriptorType::STREAM_OUTPUT, capture)?;
        let (_, playback_formats) =
            unit.stream_formats(harness, &mut atdecc, DescriptorType::STREAM_INPUT, playback)?;
        let streams = [
            ("capture STREAM_OUTPUT", capture_formats),
            ("playback STREAM_INPUT", playback_formats),
        ];
        for (name, formats) in &streams {
            if !basic_audio_size(formats) {
                return Err(unit.fail(format!(
                    "the DUT's {name} offers no AAF format at 48 kHz in 2 or 8 channels"
                )));
            }
        }
        Ok(Outcome::pass(
            format!(
                "capture STREAM_OUTPUT {capture} and playback STREAM_INPUT {playback} exist and \
                 offer AAF at 48 kHz"
            ),
            unit.evidence,
        ))
    })())
}

fn wide_capture(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (time, capabilities) = unit.capabilities(harness)?;
        if capabilities.flags & capability::AUX == 0 {
            return Err(
                unit.not_applicable("the DUT does not set AUX, so VA-03 asks nothing of it")
            );
        }
        unit.evidence.push(note(time, "it sets AUX"));
        let capture = unit.capture;
        let mut atdecc = Atdecc::new(harness);
        let (_, formats) =
            unit.stream_formats(harness, &mut atdecc, DescriptorType::STREAM_OUTPUT, capture)?;
        if let Some(problem) = aux_format_problem(&formats) {
            return Err(unit.fail(format!("its capture STREAM_OUTPUT {problem}")));
        }
        Ok(Outcome::pass(
            format!(
                "its capture STREAM_OUTPUT offers a bit_depth of 32 beside each 24-bit format, \
                 in {} formats",
                formats.len()
            ),
            unit.evidence,
        ))
    })())
}

fn voice_activity_byte(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        if capabilities.flags & capability::AUX == 0 {
            return Err(
                unit.not_applicable("the DUT does not set AUX, so VA-07 asks nothing of it")
            );
        }
        let (header, samples) = unit.capture_samples(harness, pics, 32, LISTEN)?;
        let channels = usize::from(header.channels).max(1);
        if let Some(problem) = voice_activity_problem(&samples, channels, capabilities.flags) {
            return Err(unit.fail(format!("the DUT {problem}")));
        }
        let active = samples
            .iter()
            .step_by(channels)
            .filter(|sample| **sample & 0xff != 0)
            .count();
        if active == 0 {
            return Err(unit.inconclusive(format!(
                "no voice activity byte was set in {} s of the capture stream: with no one \
                 speaking near the DUT the byte is zero, so it could not be seen",
                LISTEN / SECOND
            )));
        }
        Ok(Outcome::pass(
            format!(
                "wrote the voice activity byte on channel 1 only, set in {active} of {} sample \
                 frames",
                samples.len() / channels
            ),
            unit.evidence,
        ))
    })())
}

fn unused_bits_at_24(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (header, samples) = unit.capture_samples(harness, pics, 24, LISTEN)?;
        let channels = usize::from(header.channels).max(1);
        if let Some(problem) = unused_bits_problem(&samples, channels) {
            return Err(unit.fail(format!("the DUT {problem}")));
        }
        Ok(Outcome::pass(
            format!(
                "left the low byte of all {} samples zero at a bit_depth of 24",
                samples.len()
            ),
            unit.evidence,
        ))
    })())
}

impl VoiceUnit {
    /// Listens to the capture stream, closes the capture gate, and checks
    /// that the stream keeps running and advertised, in silence (§4.5):
    /// the silent frames it saw.
    fn gate_keeps_stream(&mut self, harness: &mut dyn Harness, pics: &Pics) -> Result<usize, Stop> {
        const BEFORE: Nanos = 300 * MILLISECOND;
        const WATCH: Nanos = SECOND;
        let status = self.status(harness)?;
        let original = State {
            state_flags: status.state_flags & state::SETTABLE,
            indicator: status.indicator,
        };
        let mut capture = self.listen_to_capture(harness, pics, None)?;
        let until = harness.now() + BEFORE;
        let before = capture
            .peer
            .collect_stream(harness, until, capture.stream_id)?;
        if !before.iter().any(|frame| carries_sound(&frame.avtpdu)) {
            self.stop_capture(harness, capture)?;
            return Err(self.inconclusive(
                "the capture stream carried only silence before the gate closed, so the gate's \
                 silence could not be told from it",
            ));
        }
        let gate = State {
            state_flags: original.state_flags | state::GATE_CAPTURE,
            ..original
        };
        let (closed, _) = self.success(harness, VoiceCommand::SET_VOICE_STATE, &gate.encode())?;
        self.evidence
            .push(note(closed, "SET_VOICE_STATE closed the capture gate"));
        let until = harness.now() + WATCH;
        let after = capture
            .peer
            .collect_stream(harness, until, capture.stream_id)?;
        let advertised = capture.peer.registered_talker(capture.stream_id).is_some();
        self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
        self.stop_capture(harness, capture)?;
        let times: Vec<Nanos> = after.iter().map(|frame| frame.time).collect();
        if let Some((start, length)) = stream_pause(&times, closed, until, ALLOWED_PAUSE) {
            self.evidence.push(note(
                start,
                "the capture stream's last frame before the pause",
            ));
            return Err(self.fail(format!(
                "sent no capture frame for {:.0} ms while its gate was closed, where §4.5 keeps \
                 the stream running",
                milliseconds(length)
            )));
        }
        if !advertised {
            return Err(self.fail(
                "withdrew its capture stream's Talker Advertise when its gate closed, where \
                 §4.5 keeps the reservation"
                    .to_owned(),
            ));
        }
        let gated: Vec<StreamFrame> = after
            .into_iter()
            .filter(|frame| frame.time >= closed + GATE_GRACE)
            .collect();
        let Some((header, samples)) = stream_samples(&gated) else {
            return Err(
                self.inconclusive("no AAF frame in 32-bit integers came while the gate was closed")
            );
        };
        if let Some(problem) = gated_problem(&samples, usize::from(header.channels)) {
            return Err(self.fail(format!("the DUT {problem}")));
        }
        Ok(gated.len())
    }

    /// Closes both gates, restarts the DUT as its PICS says, and checks
    /// that both are open when it is back (§4.5).
    fn no_gate_after_restart(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
    ) -> Result<(), Stop> {
        const GATES: u8 = state::GATE_CAPTURE | state::GATE_PLAYBACK;
        let status = self.status(harness)?;
        let original = State {
            state_flags: status.state_flags & state::SETTABLE,
            indicator: status.indicator,
        };
        let gate = State {
            state_flags: original.state_flags | GATES,
            ..original
        };
        let (closed, _) = self.success(harness, VoiceCommand::SET_VOICE_STATE, &gate.encode())?;
        self.evidence.push(note(closed, "both gates closed"));
        if let Err(reason) = self.restart(harness, pics)? {
            self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
            return Err(self.inconclusive(reason));
        }
        let after = self.status(harness)?;
        let kept = after.state_flags & GATES;
        if kept != 0 {
            self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
            return Err(self.fail(format!(
                "kept state_flags {kept:#04x} across its restart, where §4.5 opens both gates"
            )));
        }
        Ok(())
    }
}

fn gates(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let silent = unit.gate_keeps_stream(harness, pics)?;
        unit.no_gate_after_restart(harness, pics)?;
        Ok(Outcome::pass(
            format!(
                "kept its capture stream running and advertised, {silent} frames of silence, \
                 while its gate was closed, and opened both gates after a restart"
            ),
            unit.evidence,
        ))
    })())
}

/// Why a capture output's formats break §2.2, if they do: an endpoint
/// that sets AUX offers, for every 24-bit AAF format in 32-bit integers
/// at 48 kHz, the same size and class with a `bit_depth` of 32.
pub fn aux_format_problem(formats: &[StreamFormat]) -> Option<String> {
    let aaf_48k = |format: &StreamFormat| match format.kind() {
        FormatKind::Aaf(aaf)
            if aaf.sample_format == INT_32BIT && format.sample_rate() == Some(48_000) =>
        {
            Some(aaf)
        }
        _ => None,
    };
    let offered: Vec<_> = formats.iter().filter_map(aaf_48k).collect();
    if offered.is_empty() {
        return Some("offers no AAF format in 32-bit integers at 48 kHz".to_owned());
    }
    offered
        .iter()
        .filter(|aaf| aaf.bit_depth == 24)
        .find(|narrow| {
            !offered.iter().any(|wide| {
                wide.bit_depth == 32
                    && wide.channels == narrow.channels
                    && wide.samples_per_frame == narrow.samples_per_frame
            })
        })
        .map(|narrow| {
            format!(
                "offers {} channels at {} samples per frame with a bit_depth of 24 but not of 32",
                narrow.channels, narrow.samples_per_frame
            )
        })
}

/// The first sample in `samples`, interleaved over `channels`, whose low
/// byte is set, among the channels `checked` picks by number from 1:
/// its frame, its channel and its low byte.
fn first_low_byte(
    samples: &[u32],
    channels: usize,
    checked: impl Fn(usize) -> bool,
) -> Option<(usize, usize, u8)> {
    if channels == 0 {
        return None;
    }
    samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            (
                index / channels,
                index % channels + 1,
                (sample & 0xff) as u8,
            )
        })
        .find(|(_, channel, low)| checked(*channel) && *low != 0)
}

/// Why samples at a `bit_depth` of 24 break IEEE 1722-2016 §7.3.4, if
/// they do: every unused low bit is zero.
pub fn unused_bits_problem(samples: &[u32], channels: usize) -> Option<String> {
    first_low_byte(samples, channels, |_| true).map(|(frame, channel, low)| {
        format!(
            "set low bits {low:#04x} in channel {channel} of frame {frame} at a bit_depth of 24"
        )
    })
}

/// Why samples at a `bit_depth` of 32 break §3, if they do, for an
/// endpoint whose capability flags are `flags`: only channel 1 carries
/// the voice activity byte.
pub fn voice_activity_problem(samples: &[u32], channels: usize, flags: u16) -> Option<String> {
    if flags & capability::AUX == 0 {
        return None;
    }
    first_low_byte(samples, channels, |channel| channel != 1).map(|(frame, channel, low)| {
        format!(
            "set low byte {low:#04x} in channel {channel} of frame {frame}, where only channel 1 \
             carries the voice activity byte"
        )
    })
}

/// Why samples sent while the capture gate is closed are not silence, if
/// they are not: every sample is zero.
pub fn gated_problem(samples: &[u32], channels: usize) -> Option<String> {
    if channels == 0 {
        return None;
    }
    samples.iter().position(|sample| *sample != 0).map(|index| {
        format!(
            "sent sample {:#010x} in channel {} of frame {} with its capture gate closed",
            samples[index],
            index % channels + 1,
            index / channels
        )
    })
}

/// The longest pause in a stream whose frames came at `times`, between
/// `from` and `until`, if it is longer than `allowed`: its start and its
/// length. A gate keeps the stream running (§4.5), so a pause this long
/// means the endpoint stopped it.
pub fn stream_pause(
    times: &[Nanos],
    from: Nanos,
    until: Nanos,
    allowed: Nanos,
) -> Option<(Nanos, Nanos)> {
    let mut previous = from;
    let mut longest: Option<(Nanos, Nanos)> = None;
    for time in times
        .iter()
        .copied()
        .filter(|time| *time > from && *time <= until)
        .chain(std::iter::once(until))
    {
        let pause = time - previous;
        if pause > allowed && longest.is_none_or(|(_, length)| pause > length) {
            longest = Some((previous, pause));
        }
        previous = time;
    }
    longest
}

/// How long the tester's endpoint waits for the assistant to contact it.
const CONTACT_WAIT: Nanos = 30 * SECOND;

/// Plays a voice endpoint until the DUT first sends it a command: the
/// endpoint, and that command; or an inconclusive stop.
pub(crate) fn served_endpoint(
    harness: &mut dyn Harness,
) -> Result<(EndpointPeer, ReceivedCommand), Stop> {
    let mut endpoint = EndpointPeer::new(harness, 0);
    let deadline = harness.now() + CONTACT_WAIT;
    let mut first = None;
    endpoint.run_until(harness, deadline, &mut |command| {
        first = Some(*command);
        Control::Stop
    })?;
    match first {
        Some(command) => Ok((endpoint, command)),
        None => {
            endpoint.depart(harness)?;
            Err(Stop::Outcome(Outcome::inconclusive(
                format!(
                    "the DUT sent the tester's voice endpoint, entity {:016x}, no command within \
                     {} s of its advertisement: set the assistant to serve it",
                    endpoint.entity.0,
                    CONTACT_WAIT / SECOND
                ),
                Vec::new(),
            )))
        }
    }
}

fn assistant_registers(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const REGISTER_WAIT: Nanos = 10 * SECOND;
    let registration_kind = CommandKind::Aem(AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION);
    finish((|| {
        let (mut endpoint, first) = served_endpoint(harness)?;
        let controller = first.controller();
        let mut evidence = vec![note(
            first.time,
            format!("first contact: {}", first.describe()),
        )];
        let mut registration = endpoint
            .log
            .iter()
            .find(|command| command.kind == registration_kind && command.controller() == controller)
            .copied();
        if registration.is_none() {
            endpoint.run_until(harness, first.time + REGISTER_WAIT, &mut |command| {
                if command.kind == registration_kind && command.controller() == controller {
                    registration = Some(*command);
                    Control::Stop
                } else {
                    Control::Continue
                }
            })?;
        }
        endpoint.depart(harness)?;
        let Some(registration) = registration else {
            return Ok(Outcome::fail(
                format!(
                    "the assistant's controller {:016x} served the tester's endpoint but did not \
                     register for its unsolicited notifications within {} s",
                    controller.0,
                    REGISTER_WAIT / SECOND
                ),
                evidence,
            ));
        };
        evidence.push(note(registration.time, registration.describe()));
        Ok(Outcome::pass(
            format!(
                "registered {:.0} ms after it first contacted the endpoint",
                milliseconds(registration.time - first.time)
            ),
            evidence,
        ))
    })())
}

/// The times of distinct commands, one per sequence ID and controller.
fn distinct_times(commands: &[&ReceivedCommand]) -> Vec<Nanos> {
    let mut seen = Vec::new();
    let mut times = Vec::new();
    for command in commands {
        let key = (command.controller(), command.header.sequence_id);
        if !seen.contains(&key) {
            seen.push(key);
            times.push(command.time);
        }
    }
    times
}

/// The shortest time between two of `times`, in order, if there are two.
pub fn shortest_gap(times: &[Nanos]) -> Option<Nanos> {
    times.windows(2).map(|pair| pair[1] - pair[0]).min()
}

fn status_polling(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 12 * SECOND;
    /// Once a second, with room for the assistant's own timing.
    const SOONEST: Nanos = 950 * MILLISECOND;
    finish((|| {
        let (mut endpoint, first) = served_endpoint(harness)?;
        endpoint.run_until(harness, first.time + WATCH, &mut |_| Control::Continue)?;
        endpoint.depart(harness)?;
        let polls =
            distinct_times(&endpoint.commands(CommandKind::Voice(VoiceCommand::GET_VOICE_STATUS)));
        let mut evidence = vec![note(
            first.time,
            format!("first contact: {}", first.describe()),
        )];
        evidence.push(note(
            first.time + WATCH,
            format!("{} GET_VOICE_STATUS in {} s", polls.len(), WATCH / SECOND),
        ));
        match shortest_gap(&polls) {
            Some(gap) if gap < SOONEST => Ok(Outcome::fail(
                format!(
                    "the assistant sent GET_VOICE_STATUS twice {:.0} ms apart, more often than \
                     once a second",
                    milliseconds(gap)
                ),
                evidence,
            )),
            Some(gap) => Ok(Outcome::pass(
                format!(
                    "{} GET_VOICE_STATUS in {} s, at least {:.0} ms apart",
                    polls.len(),
                    WATCH / SECOND,
                    milliseconds(gap)
                ),
                evidence,
            )),
            None => Ok(Outcome::pass(
                format!(
                    "sent GET_VOICE_STATUS {} times in {} s, so polled no more than once a second",
                    polls.len(),
                    WATCH / SECOND
                ),
                evidence,
            )),
        }
    })())
}

/// A test that restarts a voice endpoint whose capture output the tester
/// can have it stream.
pub fn restartable_stream_endpoints(pics: &Pics) -> Option<&'static str> {
    voice_stream_endpoints(pics).or_else(|| restartable(pics.restart))
}

/// A test that restarts a voice endpoint.
pub fn restartable_voice_endpoints(pics: &Pics) -> Option<&'static str> {
    voice_endpoints(pics).or_else(|| restartable(pics.restart))
}

/// The tests that need the operator on a voice endpoint whose PICS
/// says so.
pub fn needs_operator(test: &str, pics: &Pics) -> bool {
    if !pics.has_role(Role::VoiceEndpoint) {
        return false;
    }
    test == LOCAL_SOUND || (EVENT_TESTS.contains(&test) && pics.voice.mute_control.is_none())
}

/// The test that has the operator make the DUT play its own sound and
/// say what it shows.
pub const LOCAL_SOUND: &str = "VA-21.1";

/// The tests that cause voice events: with the PICS's mute control, or
/// by asking the operator.
pub const EVENT_TESTS: &[&str] = &["VA-24.1", "VA-25.1"];

/// How long the operator has to act, or to answer a question.
pub const OPERATOR_WAIT: Nanos = 60 * SECOND;

/// Lets `length` pass, dropping what arrives.
pub(crate) fn pass_time(harness: &mut dyn Harness, length: Nanos) -> Result<(), HarnessError> {
    let until = harness.now() + length;
    listen(harness, 0, until, &mut |_| false)?;
    Ok(())
}

impl VoiceUnit {
    /// Restarts the DUT as its PICS says, with REBOOT or by asking the
    /// operator, and runs a neighbor until its MRP shows it back, and a
    /// second more. Why not, when it could not be restarted or did not
    /// come back.
    pub(crate) fn restart(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
    ) -> Result<Result<(), String>, Stop> {
        let mut peer = neighbor(harness, pics, 0);
        peer.run_for(harness, 2 * SECOND)?;
        let mut atdecc = Atdecc::new(harness);
        let restarting = match restart::restart_dut(&mut atdecc, harness, 0, pics.restart) {
            Ok(restarting) => restarting,
            Err(RestartError::Reboot(AtdeccError::Harness(error))) => {
                return Err(Stop::Harness(error));
            }
            Err(error) => {
                peer.finish(harness)?;
                return Ok(Err(error.to_string()));
            }
        };
        self.evidence.push(note(restarting.asked, restarting.how));
        let Some(back) = wait_for_restart(&mut peer, harness, &restarting)? else {
            peer.finish(harness)?;
            return Ok(Err(format!(
                "the DUT's MRP never went quiet for 3 s in the {}, so it seems not to have \
                 restarted",
                restarting.limit()
            )));
        };
        self.evidence
            .push(note(back, "the DUT's first MRPDU after the restart"));
        peer.run_for(harness, SECOND)?;
        peer.finish(harness)?;
        Ok(Ok(()))
    }

    /// Asks the operator to do `task` and, for a question, waits for the
    /// answer: the answer, or true for a task asked. An inconclusive stop
    /// when no operator is there or no answer comes.
    pub(crate) fn ask_operator(
        &mut self,
        harness: &mut dyn Harness,
        task: OperatorTask,
    ) -> Result<bool, Stop> {
        let asked = harness.now();
        if !harness.ask_operator(task) {
            return Err(
                self.inconclusive(format!("there is no operator to {}", task.instruction()))
            );
        }
        self.evidence.push(note(
            asked,
            format!("asks the operator: {}", task.instruction()),
        ));
        if !task.is_question() {
            return Ok(true);
        }
        let deadline = asked + OPERATOR_WAIT;
        loop {
            if let Some(answer) = harness.operator_answer() {
                self.evidence.push(note(
                    harness.now(),
                    format!("the operator answers {}", if answer { "yes" } else { "no" }),
                ));
                return Ok(answer);
            }
            if harness.now() >= deadline {
                return Err(self.inconclusive(format!(
                    "the operator did not answer within {} s: {}",
                    OPERATOR_WAIT / SECOND,
                    task.instruction()
                )));
            }
            pass_time(harness, 100 * MILLISECOND)?;
        }
    }

    /// The state SET_VOICE_STATE last set, from GET_VOICE_STATUS.
    pub(crate) fn settable_state(&mut self, harness: &mut dyn Harness) -> Result<State, Stop> {
        let status = self.status(harness)?;
        Ok(State {
            state_flags: status.state_flags & state::SETTABLE,
            indicator: status.indicator,
        })
    }
}

/// The level below which channel 1 counts as quiet (§3, as VA-19.1
/// reads "no one speaking"): -60 dBFS, in the upper 24 bits of a sample.
const QUIET_BELOW: u32 = 8_389;

/// How many sample frames at 48 kHz channel 1 stays quiet before its
/// byte must be zero: 300 ms below the level, and 500 ms of hangover.
const QUIET_FRAMES: usize = 38_400;

/// How long VA-19.1 listens to the capture stream.
const QUIET_LISTEN: Nanos = 3 * SECOND;

/// Why channel 1's voice activity byte breaks §3, if it does, in samples
/// at a `bit_depth` of 32 from an endpoint whose capability flags are
/// `flags`: it sets only the parts the flags allow, and it is zero in
/// every sample after channel 1 has been quiet for 800 ms. Also how
/// many samples came that long after quiet began.
pub fn byte_in_silence_problem(
    samples: &[u32],
    channels: usize,
    flags: u16,
) -> (Option<String>, usize) {
    let mut allowed = 0x01;
    if flags & capability::DOUBLE_TALK != 0 {
        allowed |= 0x02;
    }
    if flags & capability::SPEECH_PROBABILITY != 0 {
        allowed |= 0xfc;
    }
    let mut quiet_run = 0;
    let mut judged = 0;
    for (frame, sample) in samples.iter().step_by(channels.max(1)).enumerate() {
        let byte = sample & 0xff;
        if byte & !allowed != 0 {
            return (
                Some(format!(
                    "wrote voice activity byte {byte:#04x} in frame {frame}, with bits its \
                     capabilities do not set"
                )),
                judged,
            );
        }
        let audio = (*sample as i32) >> 8;
        if audio.unsigned_abs() < QUIET_BELOW {
            quiet_run += 1;
        } else {
            quiet_run = 0;
        }
        if quiet_run > QUIET_FRAMES {
            judged += 1;
            if byte != 0 {
                return (
                    Some(format!(
                        "wrote voice activity byte {byte:#04x} in frame {frame}, after channel 1 \
                         had been below -60 dBFS for 800 ms, where §3 writes zero while no one \
                         is speaking"
                    )),
                    judged,
                );
            }
        }
    }
    (None, judged)
}

fn byte_in_silence(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        if !capabilities.has(capability::AUX) {
            return Err(
                unit.not_applicable("the DUT does not set AUX, so VA-19 asks nothing of it")
            );
        }
        let (header, samples) = unit.capture_samples(harness, pics, 32, QUIET_LISTEN)?;
        let channels = usize::from(header.channels).max(1);
        let (problem, judged) = byte_in_silence_problem(&samples, channels, capabilities.flags);
        if let Some(problem) = problem {
            return Err(unit.fail(format!("the DUT {problem}")));
        }
        if judged == 0 {
            return Err(unit.inconclusive(format!(
                "channel 1 was never below -60 dBFS for 800 ms in {} s of the capture stream, so \
                 the byte's silence could not be seen: keep the room quiet",
                QUIET_LISTEN / SECOND
            )));
        }
        Ok(Outcome::pass(
            format!(
                "wrote only the bits its capabilities allow, and a byte of zero in all {judged} \
                 samples after 800 ms below -60 dBFS"
            ),
            unit.evidence,
        ))
    })())
}

/// What a voice response sets of the bits and fields that §4.2 to §4.6
/// reserve, if anything: `data` follows the common fields of the
/// response to `command`. Offsets are the profile's, from the common
/// fields' start.
pub fn reserved_problem(command: VoiceCommand, data: &[u8]) -> Option<String> {
    let octet = |at: usize| data.get(at).copied().unwrap_or(0);
    let set_octets = |range: core::ops::Range<usize>| {
        range
            .clone()
            .find(|at| octet(*at) != 0)
            .map(|at| (at + 4, octet(at)))
    };
    let name = command.name();
    match command {
        VoiceCommand::GET_VOICE_CAPABILITIES => {
            let flags = u16::from_be_bytes([octet(2), octet(3)]);
            if flags & capability::MIX != 0 {
                return Some(format!("sets the reserved MIX bit in its {name} response"));
            }
            let reserved = flags & !capability::DEFINED & !capability::MIX;
            (reserved != 0)
                .then(|| format!("sets reserved flags {reserved:#06x} in its {name} response"))
        }
        VoiceCommand::GET_VOICE_STATUS => {
            set_octets(3..4)
                .or_else(|| set_octets(6..8))
                .map(|(at, value)| {
                    format!("sets reserved octet {at} of its {name} response to {value:#04x}")
                })
        }
        VoiceCommand::SET_VOICE_STATE => {
            let flags = octet(0) & !state::SETTABLE;
            if flags != 0 {
                return Some(format!(
                    "sets reserved state_flags {flags:#04x} in its {name} response"
                ));
            }
            set_octets(2..4).map(|(at, value)| {
                format!("sets reserved octet {at} of its {name} response to {value:#04x}")
            })
        }
        VoiceCommand::VOICE_EVENT => set_octets(16..20).map(|(at, value)| {
            format!("sets reserved octet {at} of its {name} response to {value:#04x}")
        }),
        _ => None,
    }
}

fn reserved_fields(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let current = unit.settable_state(harness)?;
        for (command, data) in [
            (VoiceCommand::GET_VOICE_CAPABILITIES, Vec::new()),
            (VoiceCommand::GET_VOICE_STATUS, Vec::new()),
            (VoiceCommand::SET_VOICE_STATE, current.encode()),
            (VoiceCommand::VOICE_EVENT, Vec::new()),
        ] {
            let (time, answer) = unit.success(harness, command, &data)?;
            unit.evidence.push(note(
                time,
                format!(
                    "{}: {} octets after the common fields",
                    command.name(),
                    answer.len()
                ),
            ));
            if let Some(problem) = reserved_problem(command, &answer) {
                return Err(unit.fail(format!("the DUT {problem}")));
            }
        }
        Ok(Outcome::pass(
            "left MIX and the other reserved bits and fields zero in its responses to the four \
             voice commands",
            unit.evidence,
        ))
    })())
}

/// How long VA-21.1 records each state of the DUT's own sound.
const RECORD_FOR: Nanos = 500 * MILLISECOND;

/// How far the measured ducking may be from the ducking level, in dB.
const DUCK_TOLERANCE: f64 = 3.0;

/// The indicator states VA-21.1 shows: thinking, or speaking when the
/// DUT shows thinking already.
const THINKING: u8 = 2;
const SPEAKING: u8 = 3;

/// The name of an indicator state (§4.5).
fn indicator_name(indicator: u8) -> &'static str {
    match indicator {
        0 => "idle",
        1 => "listening",
        THINKING => "thinking",
        SPEAKING => "speaking",
        4 => "muted",
        5 => "attention",
        _ => "a reserved state",
    }
}

/// Records the DUT's outputs for [`RECORD_FOR`]: the level of the
/// loudest, in dBFS.
fn record_level(harness: &mut dyn Harness) -> Result<f64, HarnessError> {
    harness.start_recording()?;
    pass_time(harness, RECORD_FOR)?;
    let recording = harness.stop_recording()?;
    Ok(recording
        .channels
        .iter()
        .map(|channel| level(channel))
        .fold(f64::NEG_INFINITY, f64::max))
}

/// The ducking level the DUT's duck control holds, in dB, if its
/// capabilities name one.
fn ducking_level(
    unit: &mut VoiceUnit,
    harness: &mut dyn Harness,
    capabilities: &Capabilities,
) -> Result<Option<f64>, Stop> {
    let index = capabilities.controls.duck;
    if index == NO_CONTROL {
        return Ok(None);
    }
    let bytes = read_control(unit, harness, index)?;
    Ok(ControlDescriptor::decode(&bytes)
        .ok()
        .and_then(|control| control.linear().next())
        .map(|value| value.current.to_f64() * 10f64.powi(i32::from(value.unit.multiplier))))
}

/// Why the measured levels of the DUT's own sound break §4.5, if they
/// do: `full` before DUCK_LOCAL, `ducked` with it and `stopped` with
/// STOP_LOCAL, in dBFS, for a ducking level of `duck` dB if known.
pub fn local_levels_problem(
    full: f64,
    ducked: f64,
    stopped: f64,
    duck: Option<f64>,
) -> Option<String> {
    let fell = ducked - full;
    match duck {
        Some(duck) if duck <= -DUCK_TOLERANCE && (fell - duck).abs() > DUCK_TOLERANCE => {
            return Some(format!(
                "lowered its own sound by {:.1} dB with DUCK_LOCAL set, where its ducking level \
                 is {duck:.1} dB",
                -fell
            ));
        }
        None if fell > -DUCK_TOLERANCE => {
            return Some(format!(
                "lowered its own sound by {:.1} dB with DUCK_LOCAL set",
                -fell
            ));
        }
        _ => {}
    }
    (stopped > SILENCE).then(|| {
        format!(
            "kept playing its own sound at {stopped:.1} dBFS with STOP_LOCAL set, where it \
             stops"
        )
    })
}

impl VoiceUnit {
    /// Sets the indicator to another state and asks the operator whether
    /// the DUT shows it: what it showed.
    fn indicator_shown(
        &mut self,
        harness: &mut dyn Harness,
        original: State,
    ) -> Result<String, Stop> {
        let shown = if original.indicator == THINKING {
            SPEAKING
        } else {
            THINKING
        };
        let set = State {
            indicator: shown,
            ..original
        };
        self.success(harness, VoiceCommand::SET_VOICE_STATE, &set.encode())?;
        let answer = self.ask_operator(harness, OperatorTask::ConfirmIndicator { state: shown });
        self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
        if !answer? {
            return Err(self.fail(format!(
                "the operator says the DUT's indicator does not show the state {}, which \
                 SET_VOICE_STATE set",
                indicator_name(shown)
            )));
        }
        Ok(format!(
            "showed the indicator state {}",
            indicator_name(shown)
        ))
    }

    /// Has the operator start the DUT's own sound, and waits until its
    /// status says it plays.
    fn start_local_sound(&mut self, harness: &mut dyn Harness, pics: &Pics) -> Result<(), Stop> {
        if let Some(how) = &pics.voice.local_sound {
            self.evidence.push(note(
                harness.now(),
                format!("its own sound, per the PICS: {how}"),
            ));
        }
        self.ask_operator(harness, OperatorTask::PlayLocalSound)?;
        let deadline = harness.now() + OPERATOR_WAIT;
        loop {
            let status = self.status(harness)?;
            if status.state_flags & state::LOCAL_PLAYING != 0 {
                self.evidence
                    .push(note(harness.now(), "GET_VOICE_STATUS shows LOCAL_PLAYING"));
                return Ok(());
            }
            if harness.now() >= deadline {
                return Err(self.inconclusive(format!(
                    "the DUT did not report LOCAL_PLAYING within {} s of the operator being asked \
                     to play its own sound",
                    OPERATOR_WAIT / SECOND
                )));
            }
            pass_time(harness, 250 * MILLISECOND)?;
        }
    }

    /// Ducks and then stops the DUT's own sound, and judges each with the
    /// audio input or by asking the operator: what it did.
    fn duck_and_stop(
        &mut self,
        harness: &mut dyn Harness,
        original: State,
        duck: Option<f64>,
    ) -> Result<String, Stop> {
        let recorded = harness.audio_inputs() > 0;
        let full = if recorded {
            Some(record_level(harness)?)
        } else {
            None
        };
        let base = original.state_flags & !(state::DUCK_LOCAL | state::STOP_LOCAL);
        let ducking = State {
            state_flags: base | state::DUCK_LOCAL,
            ..original
        };
        let (time, _) = self.success(harness, VoiceCommand::SET_VOICE_STATE, &ducking.encode())?;
        self.evidence.push(note(time, "DUCK_LOCAL set"));
        let ducked = match full {
            Some(_) => Some(record_level(harness)?),
            None => {
                let quieter =
                    self.ask_operator(harness, OperatorTask::ConfirmLocalSound { stopped: false })?;
                if !quieter {
                    self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
                    return Err(self.fail(
                        "the operator says the DUT's own sound is not quieter with DUCK_LOCAL \
                         set"
                        .to_owned(),
                    ));
                }
                None
            }
        };
        let stopping = State {
            state_flags: base | state::STOP_LOCAL,
            ..original
        };
        let (time, _) = self.success(harness, VoiceCommand::SET_VOICE_STATE, &stopping.encode())?;
        self.evidence.push(note(time, "STOP_LOCAL set"));
        let stopped = if recorded {
            Some(record_level(harness)?)
        } else {
            None
        };
        let stopped_answer = if recorded {
            None
        } else {
            Some(self.ask_operator(harness, OperatorTask::ConfirmLocalSound { stopped: true })?)
        };
        self.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
        if let (Some(full), Some(ducked), Some(stopped)) = (full, ducked, stopped) {
            self.evidence.push(note(
                harness.now(),
                format!(
                    "its own sound: {full:.1} dBFS, {ducked:.1} dBFS with DUCK_LOCAL, {stopped:.1} \
                     dBFS with STOP_LOCAL"
                ),
            ));
            if let Some(problem) = local_levels_problem(full, ducked, stopped, duck) {
                return Err(self.fail(format!("the DUT {problem}")));
            }
            return Ok(format!(
                "lowered its own sound by {:.1} dB with DUCK_LOCAL and stopped it with \
                 STOP_LOCAL, as recorded",
                full - ducked
            ));
        }
        if stopped_answer == Some(false) {
            return Err(self.fail(
                "the operator says the DUT's own sound has not stopped with STOP_LOCAL set"
                    .to_owned(),
            ));
        }
        Ok(
            "lowered its own sound with DUCK_LOCAL and stopped it with STOP_LOCAL, as the \
            operator says"
                .to_owned(),
        )
    }
}

fn local_sound_and_indicator(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        let local = capabilities.has(capability::LOCAL_PLAYBACK);
        let indicator = capabilities.has(capability::INDICATOR);
        if !local && !indicator {
            return Err(unit.not_applicable(
                "the DUT sets neither LOCAL_PLAYBACK nor INDICATOR, so VA-21 asks nothing of it",
            ));
        }
        let original = unit.settable_state(harness)?;
        let mut done = Vec::new();
        if indicator {
            done.push(unit.indicator_shown(harness, original)?);
        }
        if local {
            let duck = ducking_level(&mut unit, harness, &capabilities)?;
            unit.start_local_sound(harness, pics)?;
            done.push(unit.duck_and_stop(harness, original, duck)?);
        }
        Ok(Outcome::pass(done.join("; "), unit.evidence))
    })())
}

fn state_response(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let original = unit.settable_state(harness)?;
        let asked = State {
            state_flags: (original.state_flags & (state::GATE_CAPTURE | state::GATE_PLAYBACK))
                | state::DUCK_LOCAL
                | state::STOP_LOCAL,
            indicator: if original.indicator == THINKING {
                SPEAKING
            } else {
                THINKING
            },
        };
        let (time, data) = unit.success(harness, VoiceCommand::SET_VOICE_STATE, &asked.encode())?;
        unit.evidence.push(note(
            time,
            format!(
                "SET_VOICE_STATE for state_flags {:#04x} and indicator {} answered",
                asked.state_flags, asked.indicator
            ),
        ));
        let answered = State::decode(&data);
        let after = unit.settable_state(harness)?;
        unit.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
        let Ok(answered) = answered else {
            return Err(unit
                .fail("the DUT's SET_VOICE_STATE response is shorter than its fields".to_owned()));
        };
        if answered != asked {
            return Err(unit.fail(format!(
                "the DUT answered SET_VOICE_STATE for state_flags {:#04x} and indicator {} with \
                 state_flags {:#04x} and indicator {}, where §4.5 returns the state that results",
                asked.state_flags, asked.indicator, answered.state_flags, answered.indicator
            )));
        }
        if after != asked {
            return Err(unit.fail(format!(
                "the DUT reported state_flags {:#04x} and indicator {} in GET_VOICE_STATUS after \
                 SET_VOICE_STATE set {:#04x} and {}",
                after.state_flags, after.indicator, asked.state_flags, asked.indicator
            )));
        }
        Ok(Outcome::pass(
            format!(
                "answered SET_VOICE_STATE with the state it set, DUCK_LOCAL, STOP_LOCAL and \
                 indicator {}, and reported it in GET_VOICE_STATUS",
                asked.indicator
            ),
            unit.evidence,
        ))
    })())
}

/// How soon after SET_VOICE_STATE was sent a closed capture gate must
/// show in the frames that reach the tester: the 5 ms §4.5 recommends,
/// and 1 ms for the frame's way.
const GATE_ACTS: Nanos = 6 * MILLISECOND;

/// How long after SET_VOICE_STATE VA-23.1 judges the capture frames.
/// Sound in a closed gate after that is VA-11.1's to judge.
const GATE_JUDGED: Nanos = 20 * MILLISECOND;

/// Why the capture frames that came at the times and with the samples
/// of `frames`, in `channels`, break §4.5's recommendation for a gate
/// closed by a command sent at `sent`, if they do: every frame that
/// came between [`GATE_ACTS`] and [`GATE_JUDGED`] after it is silent,
/// and no frame turns silent partway.
pub fn gate_timing_problem(
    frames: &[(Nanos, Vec<u32>)],
    channels: usize,
    sent: Nanos,
) -> Option<String> {
    let channels = channels.max(1);
    let judged = frames
        .iter()
        .filter(|(time, _)| *time >= sent && *time < sent + GATE_JUDGED);
    for (time, samples) in judged {
        let sample_frames: Vec<&[u32]> = samples.chunks(channels).collect();
        let silent = |frame: &&[u32]| frame.iter().all(|sample| *sample == 0);
        if *time >= sent + GATE_ACTS && !sample_frames.iter().all(silent) {
            return Some(format!(
                "still sent sound in a capture frame {:.1} ms after SET_VOICE_STATE closed its \
                 gate, where §4.5 recommends acting within 5 ms",
                milliseconds(time - sent)
            ));
        }
        let starts_loud = sample_frames.first().is_some_and(|first| !silent(first));
        let ends_silent = sample_frames.last().is_some_and(silent);
        if starts_loud && ends_silent {
            return Some(format!(
                "closed its gate partway through the capture frame that came {:.1} ms after \
                 SET_VOICE_STATE, where §4.5 recommends a block boundary",
                milliseconds(time - sent)
            ));
        }
    }
    None
}

fn gate_timing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const BEFORE: Nanos = 300 * MILLISECOND;
    const WATCH: Nanos = 100 * MILLISECOND;
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let original = unit.settable_state(harness)?;
        let mut capture = unit.listen_to_capture(harness, pics, None)?;
        let until = harness.now() + BEFORE;
        let before = capture
            .peer
            .collect_stream(harness, until, capture.stream_id)?;
        if !before.iter().any(|frame| carries_sound(&frame.avtpdu)) {
            unit.stop_capture(harness, capture)?;
            return Err(unit.inconclusive(
                "the capture stream carried only silence before the gate closed, so the gate \
                 could not be seen",
            ));
        }
        let gate = State {
            state_flags: original.state_flags | state::GATE_CAPTURE,
            ..original
        };
        let exchange =
            unit.command(harness, VoiceCommand::SET_VOICE_STATE, None, &gate.encode())?;
        let sent = exchange.sent;
        unit.evidence
            .push(note(sent, "SET_VOICE_STATE sent to close the capture gate"));
        let until = harness.now() + WATCH;
        let after = capture
            .peer
            .collect_stream(harness, until, capture.stream_id)?;
        unit.success(harness, VoiceCommand::SET_VOICE_STATE, &original.encode())?;
        unit.stop_capture(harness, capture)?;
        if exchange
            .last()
            .is_none_or(|answer| answer.status() != AemStatus::SUCCESS.0)
        {
            return Err(unit.inconclusive("the DUT did not answer SET_VOICE_STATE with SUCCESS"));
        }
        let mut channels = 0;
        let frames: Vec<(Nanos, Vec<u32>)> = after
            .iter()
            .filter_map(|frame| {
                let (header, samples) = aaf_samples(&frame.avtpdu)?;
                channels = usize::from(header.channels);
                Some((frame.time, samples))
            })
            .collect();
        let late = frames
            .iter()
            .filter(|(time, _)| *time >= sent + GATE_ACTS && *time < sent + GATE_JUDGED)
            .count();
        if late == 0 {
            return Err(unit.inconclusive(format!(
                "no AAF frame in 32-bit integers came between 6 and {} ms after the gate closed",
                GATE_JUDGED / MILLISECOND
            )));
        }
        if let Some(problem) = gate_timing_problem(&frames, channels, sent) {
            return Ok(Outcome::new(
                Verdict::Warn,
                format!("the DUT {problem}"),
                unit.evidence,
            ));
        }
        Ok(Outcome::pass(
            format!(
                "silenced the capture stream within 5 ms of SET_VOICE_STATE, at a frame \
                 boundary: the {late} frames up to {} ms after it were silent",
                GATE_JUDGED / MILLISECOND
            ),
            unit.evidence,
        ))
    })())
}

/// The CONTROL descriptors VA-26.1 reads: those the capabilities name,
/// and the playout delay and mute controls the PICS names.
fn named_controls(capabilities: &Capabilities, pics: &Pics) -> Vec<u16> {
    let mut indices: Vec<u16> = capabilities
        .controls
        .settings()
        .into_iter()
        .map(|(_, index, _)| index)
        .filter(|index| *index != NO_CONTROL)
        .collect();
    for index in [pics.voice.playout_delay_control, pics.voice.mute_control]
        .into_iter()
        .flatten()
    {
        if !indices.contains(&index) {
            indices.push(index);
        }
    }
    indices
}

/// How often VA-26.1 tries to read a control after the restart, a
/// second apart, while the DUT's entity starts.
const READ_TRIES: usize = 10;

fn settings_kept(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut unit = VoiceUnit::find(harness, pics)?;
        let (_, capabilities) = unit.capabilities(harness)?;
        let indices = named_controls(&capabilities, pics);
        if indices.is_empty() {
            return Err(unit.inconclusive(
                "neither the DUT's capabilities nor its PICS name a CONTROL descriptor",
            ));
        }
        let mut writable = None;
        for index in &indices {
            let bytes = read_control(&mut unit, harness, *index)?;
            let control = ControlDescriptor::decode(&bytes).map_err(|error| {
                unit.fail(format!(
                    "the DUT's CONTROL {index} descriptor does not decode: {error:?}"
                ))
            })?;
            if control.object_name.trim().is_empty() {
                return Err(unit.fail(format!(
                    "the DUT gives CONTROL {index} no name in its descriptor, where §5 names \
                     each control"
                )));
            }
            unit.evidence.push(note(
                harness.now(),
                format!("CONTROL {index} is named \"{}\"", control.object_name),
            ));
            if writable.is_none()
                && !control.read_only
                && let (Some(scalar), Some(value), Some(old)) = (
                    control.value_type.scalar(),
                    other_value(&control),
                    control.linear().next().map(|value| value.current),
                )
            {
                writable = Some((*index, scalar, value, old));
            }
        }
        let Some((index, scalar, value, old)) = writable else {
            return Err(unit.inconclusive(
                "every control the DUT names is read-only, so no setting can be kept",
            ));
        };
        match set_control(&mut unit, harness, index, scalar, value)? {
            Some((status, _, sent)) if status == AemStatus::SUCCESS.0 => {
                unit.evidence.push(note(
                    sent,
                    format!("CONTROL {index} set to {}", value.to_f64()),
                ));
            }
            _ => {
                return Err(unit.inconclusive(format!(
                    "the DUT would not set CONTROL {index}, so no setting could be kept"
                )));
            }
        }
        if let Err(reason) = unit.restart(harness, pics)? {
            set_control(&mut unit, harness, index, scalar, old)?;
            return Err(unit.inconclusive(reason));
        }
        let mut kept = None;
        let entity = unit.entity;
        for _ in 0..READ_TRIES {
            let read = unit.commander.aem(
                harness,
                0,
                &entity,
                AemCommandType::READ_DESCRIPTOR,
                &control_target(index),
                ANSWER_WAIT,
            )?;
            if let Some(answer) = read.last()
                && answer.status() == AemStatus::SUCCESS.0
                && let Some(bytes) = answer.payload.get(4..)
                && let Ok(control) = ControlDescriptor::decode(bytes)
            {
                kept = control.linear().next().map(|value| value.current.to_f64());
                break;
            }
            pass_time(harness, SECOND)?;
        }
        set_control(&mut unit, harness, index, scalar, old)?;
        let Some(kept) = kept else {
            return Err(unit.inconclusive(format!(
                "the DUT did not answer READ_DESCRIPTOR for CONTROL {index} after its restart"
            )));
        };
        if kept != value.to_f64() {
            return Err(unit.fail(format!(
                "the DUT read {kept} in CONTROL {index} after its restart, where it was set to {} \
                 before and §5 keeps settings across restarts",
                value.to_f64()
            )));
        }
        Ok(Outcome::pass(
            format!(
                "named all {} controls, and kept CONTROL {index} at {kept} across a restart",
                indices.len()
            ),
            unit.evidence,
        ))
    })())
}

/// READ_DESCRIPTOR's payload for CONTROL `index`.
fn control_target(index: u16) -> Vec<u8> {
    let mut payload = vec![0; 8];
    payload[4..6].copy_from_slice(&DescriptorType::CONTROL.0.to_be_bytes());
    payload[6..8].copy_from_slice(&index.to_be_bytes());
    payload
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::voice::{Answer, ChannelEntry};

    use super::*;

    fn layout(kinds: &[u8]) -> Capabilities {
        Capabilities {
            channel_count: kinds.len() as u8,
            channels: kinds
                .iter()
                .map(|kind| ChannelEntry {
                    kind: *kind,
                    ..ChannelEntry::default()
                })
                .collect(),
            ..Capabilities::default()
        }
    }

    #[test]
    fn a_layout_needs_the_voice_on_channel_1_alone() {
        assert!(layout_problems(&layout(&[1, 2, 2, 4])).is_empty());
        assert_eq!(layout_problems(&layout(&[2, 1])).len(), 2);
        assert_eq!(layout_problems(&layout(&[1, 5])).len(), 1);
        assert_eq!(layout_problems(&layout(&[])).len(), 1);
    }

    #[test]
    fn the_played_copy_must_match_its_flag() {
        let mut capabilities = layout(&[1, 4]);
        capabilities.flags = capability::PLAYED_COPY;
        capabilities.played_copy_offset = PLAYED_COPY_NOT_FIXED;
        assert!(played_copy_problems(&capabilities).is_empty());
        capabilities.channels[1].kind = channel_kind::MICROPHONE;
        assert_eq!(played_copy_problems(&capabilities).len(), 1);
        let mut without = layout(&[1, 2]);
        assert!(played_copy_problems(&without).is_empty());
        without.played_copy_offset = 3;
        assert_eq!(played_copy_problems(&without).len(), 1);
    }

    #[test]
    fn a_changed_delay_is_found() {
        assert_eq!(delay_change(&[(0, 5, 6), (10, 5, 6)]), None);
        assert!(delay_change(&[(0, 5, 6), (10, 5, 6), (20, 5, 7)]).is_some());
        assert_eq!(delay_change(&[]), None);
    }

    fn aaf(channels: u64, bit_depth: u64, samples_per_frame: u64) -> StreamFormat {
        StreamFormat(
            0x0205_0200_0000_0000 | bit_depth << 32 | channels << 22 | samples_per_frame << 12,
        )
    }

    #[test]
    fn aux_needs_32_bit_formats_beside_24_bit_ones() {
        let both = [
            aaf(2, 24, 12),
            aaf(2, 32, 12),
            aaf(8, 24, 12),
            aaf(8, 32, 12),
        ];
        assert_eq!(aux_format_problem(&both), None);
        assert!(aux_format_problem(&both[..3]).is_some());
        assert!(aux_format_problem(&[]).is_some());
    }

    #[test]
    fn unused_low_bits_are_found() {
        assert_eq!(unused_bits_problem(&[0x1234_5600, 0xffff_ff00], 2), None);
        assert!(unused_bits_problem(&[0x1234_5600, 0xffff_ff01], 2).is_some());
    }

    #[test]
    fn the_voice_activity_byte_stays_on_channel_1() {
        let flags = capability::AUX;
        assert_eq!(voice_activity_problem(&[0x1234_5601, 0], 2, flags), None);
        assert!(voice_activity_problem(&[0x1234_5601, 0x01], 2, flags).is_some());
        assert_eq!(voice_activity_problem(&[0x1234_5605, 0], 2, flags), None);
        assert_eq!(voice_activity_problem(&[0x1234_5605, 1], 2, 0), None);
    }

    #[test]
    fn the_voice_activity_byte_sets_only_allowed_bits() {
        let flags = capability::AUX;
        assert_eq!(byte_in_silence_problem(&[0x1234_5601, 0], 2, flags).0, None);
        assert!(
            byte_in_silence_problem(&[0x1234_5605, 0], 2, flags)
                .0
                .is_some()
        );
        let all = flags | capability::DOUBLE_TALK | capability::SPEECH_PROBABILITY;
        assert_eq!(byte_in_silence_problem(&[0x1234_56ff, 0], 2, all).0, None);
    }

    #[test]
    fn the_voice_activity_byte_is_zero_in_silence() {
        let flags = capability::AUX | capability::SPEECH_PROBABILITY;
        let loud = 0x0100_0000_u32;
        let speech: Vec<u32> = std::iter::repeat_n(loud | 0x05, 1_000).collect();
        let quiet_with = |byte: u32| -> Vec<u32> {
            let mut samples = speech.clone();
            samples.extend(std::iter::repeat_n(0x0000_0100 | byte, QUIET_FRAMES + 100));
            samples
        };
        let (problem, judged) = byte_in_silence_problem(&quiet_with(0), 1, flags);
        assert_eq!((problem, judged), (None, 100));
        assert!(
            byte_in_silence_problem(&quiet_with(0x04), 1, flags)
                .0
                .is_some()
        );
        let (problem, judged) = byte_in_silence_problem(&speech, 1, flags);
        assert_eq!((problem, judged), (None, 0));
        let hangover: Vec<u32> = std::iter::repeat_n(0x04, QUIET_FRAMES).collect();
        assert_eq!(byte_in_silence_problem(&hangover, 1, flags), (None, 0));
    }

    #[test]
    fn reserved_fields_stay_zero() {
        let capabilities = |flags: u16| {
            let mut data = vec![0; 20];
            data[2..4].copy_from_slice(&flags.to_be_bytes());
            data
        };
        let get = VoiceCommand::GET_VOICE_CAPABILITIES;
        assert_eq!(reserved_problem(get, &capabilities(capability::AUX)), None);
        assert!(reserved_problem(get, &capabilities(capability::MIX)).is_some());
        assert!(reserved_problem(get, &capabilities(0x8000)).is_some());
        let mut status = vec![0; 12];
        assert_eq!(
            reserved_problem(VoiceCommand::GET_VOICE_STATUS, &status),
            None
        );
        status[7] = 1;
        assert!(reserved_problem(VoiceCommand::GET_VOICE_STATUS, &status).is_some());
        let set = VoiceCommand::SET_VOICE_STATE;
        assert_eq!(reserved_problem(set, &[0x0f, 3, 0, 0]), None);
        assert!(reserved_problem(set, &[0x10, 3, 0, 0]).is_some());
        assert!(reserved_problem(set, &[0x0f, 3, 0, 1]).is_some());
        let mut event = vec![0; 20];
        assert_eq!(reserved_problem(VoiceCommand::VOICE_EVENT, &event), None);
        event[19] = 1;
        assert!(reserved_problem(VoiceCommand::VOICE_EVENT, &event).is_some());
    }

    #[test]
    fn ducking_follows_the_ducking_level() {
        assert_eq!(local_levels_problem(-20.0, -32.0, -90.0, Some(-12.0)), None);
        assert!(local_levels_problem(-20.0, -20.0, -90.0, Some(-12.0)).is_some());
        assert!(local_levels_problem(-20.0, -40.0, -90.0, Some(-12.0)).is_some());
        assert_eq!(local_levels_problem(-20.0, -26.0, -90.0, None), None);
        assert!(local_levels_problem(-20.0, -21.0, -90.0, None).is_some());
        assert_eq!(local_levels_problem(-20.0, -20.5, -90.0, Some(0.0)), None);
        assert!(local_levels_problem(-20.0, -32.0, -30.0, Some(-12.0)).is_some());
    }

    #[test]
    fn a_closed_gate_shows_within_5_ms_at_a_frame_boundary() {
        let ms = MILLISECOND;
        let loud = vec![5, 5, 5, 5];
        let silent = vec![0, 0, 0, 0];
        let prompt = vec![
            (ms, loud.clone()),
            (3 * ms, silent.clone()),
            (7 * ms, silent.clone()),
        ];
        assert_eq!(gate_timing_problem(&prompt, 2, 0), None);
        let slow = vec![(ms, loud.clone()), (7 * ms, loud.clone())];
        assert!(gate_timing_problem(&slow, 2, 0).is_some());
        let partway = vec![(2 * ms, vec![5, 5, 0, 0])];
        assert!(gate_timing_problem(&partway, 2, 0).is_some());
        let before = vec![(0, loud.clone()), (8 * ms, silent)];
        assert_eq!(gate_timing_problem(&before, 2, ms), None);
        let reopened = vec![(ms, loud.clone()), (25 * ms, loud)];
        assert_eq!(gate_timing_problem(&reopened, 2, 0), None);
    }

    #[test]
    fn a_pause_in_the_stream_is_found() {
        let ms = MILLISECOND;
        let steady: Vec<Nanos> = (1..=100).map(|i| i * ms).collect();
        assert_eq!(stream_pause(&steady, 0, 100 * ms, 10 * ms), None);
        let stopped: Vec<Nanos> = (1..=40).map(|i| i * ms).collect();
        assert_eq!(
            stream_pause(&stopped, 0, 100 * ms, 10 * ms),
            Some((40 * ms, 60 * ms))
        );
        assert_eq!(stream_pause(&[], 0, 100 * ms, 10 * ms), Some((0, 100 * ms)));
    }

    #[test]
    fn a_closed_gate_sends_zeros() {
        assert_eq!(gated_problem(&[0, 0, 0, 0], 2), None);
        assert!(gated_problem(&[0, 0, 0, 0x100], 2).is_some());
    }

    #[test]
    fn polls_a_second_apart_are_allowed() {
        assert_eq!(shortest_gap(&[0, SECOND, 3 * SECOND]), Some(SECOND));
        assert_eq!(shortest_gap(&[0]), None);
    }

    #[test]
    fn answers_after_240_ms_are_slow() {
        let answer = |time: Nanos, status: AemStatus| Answer {
            time,
            header: atdecc::AecpHeader {
                status: status.0,
                ..atdecc::AecpHeader::default()
            },
            payload: Vec::new(),
        };
        let quick = Exchange {
            sent: 0,
            answers: vec![answer(200 * MILLISECOND, AemStatus::SUCCESS)],
        };
        assert_eq!(slow_answer("it", &quick), None);
        let extended = Exchange {
            sent: 0,
            answers: vec![
                answer(120 * MILLISECOND, AemStatus::IN_PROGRESS),
                answer(240 * MILLISECOND, AemStatus::IN_PROGRESS),
                answer(400 * MILLISECOND, AemStatus::SUCCESS),
            ],
        };
        assert_eq!(slow_answer("it", &extended), None);
        let slow = Exchange {
            sent: 0,
            answers: vec![answer(300 * MILLISECOND, AemStatus::SUCCESS)],
        };
        assert!(slow_answer("it", &slow).is_some());
        let none = Exchange {
            sent: 0,
            answers: Vec::new(),
        };
        assert!(slow_answer("it", &none).is_some());
    }
}
