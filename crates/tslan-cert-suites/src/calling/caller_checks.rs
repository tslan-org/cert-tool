//! The tests of the DUT as a caller (AV Calling Profile, §3.3 to §4.8):
//! the tester plays a call entity named tslan-cert, the operator places
//! calls on the DUT to it, and the tester answers each as the test needs.

use super::*;

use tslan_cert_engine::calling::{CALLEE_ENTITY, EntityPolicy, NOT_SUPPORTED, TESTER_NAME, reason};
use tslan_cert_engine::calling_streams::add_call_streams_in;

/// How long the tester waits for the DUT to probe its call entity.
const PROBE_WAIT: Nanos = 3 * SECOND;

/// How long it waits for the DUT's CALL_RING once the operator is asked
/// to place a call.
const PLACE_WAIT: Nanos = 30 * SECOND;

/// How long it waits for CALL_CANCEL once the operator is asked to
/// abandon a ringing call: well inside the 30 s after which the DUT
/// cancels it on its own.
const ABANDON_WAIT: Nanos = 20 * SECOND;

/// `message` for the DUT's call `ring`, to its call application's
/// controller, from the tester's.
fn to_caller(ring: &CallFrame, message: CallMessageType) -> Command {
    let data = match message {
        CallMessageType::DECLINE | CallMessageType::HANG_UP => vec![reason::NONE],
        _ => Vec::new(),
    };
    Command {
        target: ring.header.controller_entity_id,
        destination: ring.source,
        controller: None,
        message,
        version: TESTER_VERSION,
        call_id: ring.call_id,
        data,
        tries: TRIES,
    }
}

/// The tester's side of a caller test: its call entity on port 0, which
/// the DUT calls.
pub(super) struct Callee {
    pub(super) peer: CallPeer,
    pub(super) evidence: Vec<Evidence>,
}

impl Callee {
    /// A callee with the tester's usual flags, once the DUT has probed it.
    fn find(harness: &mut dyn Harness) -> Result<Self, Stop> {
        Self::with_flags(harness, EntityPolicy::callee().flags)
    }

    /// The same, answering CALL_PROBE with `flags`.
    fn with_flags(harness: &mut dyn Harness, flags: u8) -> Result<Self, Stop> {
        let entity = find_entity(harness)?;
        let policy = EntityPolicy {
            flags,
            ..EntityPolicy::callee()
        };
        let mut callee = Self {
            peer: CallPeer::callee(0, policy),
            evidence: vec![note(harness.now(), format!("call entity: {entity}"))],
        };
        callee.wait_for_probe(harness)?;
        Ok(callee)
    }

    fn fail(&self, summary: impl Into<String>) -> Stop {
        Stop::Outcome(Outcome::fail(summary, self.evidence.clone()))
    }

    fn inconclusive(&self, summary: impl Into<String>) -> Stop {
        Stop::Outcome(Outcome::inconclusive(summary, self.evidence.clone()))
    }

    fn pass(&self, summary: impl Into<String>) -> Result<Outcome, Stop> {
        Ok(Outcome::pass(summary, self.evidence.clone()))
    }

    /// Runs the peer until `deadline`.
    fn run(&mut self, harness: &mut dyn Harness, deadline: Nanos) -> Result<(), Stop> {
        self.peer
            .run_until(harness, deadline, &mut |_| Control::Continue)?;
        Ok(())
    }

    /// Advertises the tester's call entity and runs until the DUT probes
    /// it, or for [`PROBE_WAIT`]. A DUT that probed it before may not
    /// probe it again, so this only notes what it saw.
    fn wait_for_probe(&mut self, harness: &mut dyn Harness) -> Result<(), Stop> {
        let deadline = harness.now() + PROBE_WAIT;
        let probe = |frame: &CallFrame| {
            frame.is_command()
                && frame.message == CallMessageType::PROBE
                && frame.header.target_entity_id == CALLEE_ENTITY
        };
        let probed = self.wait_until(harness, deadline, &probe)?;
        let text = match &probed {
            Some(_) => "the DUT probed the tester's call entity".to_owned(),
            None => format!(
                "the DUT did not probe the tester's call entity within {} s",
                PROBE_WAIT / SECOND
            ),
        };
        let time = probed.map_or(harness.now(), |frame| frame.time);
        self.evidence.push(note(time, text));
        Ok(())
    }

    /// Runs until the DUT sends a call message that `wanted` picks, or
    /// `deadline`: the first one, logged before or now.
    fn wait_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        wanted: &dyn Fn(&CallFrame) -> bool,
    ) -> Result<Option<CallFrame>, Stop> {
        if let Some(frame) = self.peer.log.iter().find(|frame| wanted(frame)) {
            return Ok(Some(frame.clone()));
        }
        let mut found = None;
        self.peer
            .run_until(harness, deadline, &mut |event| match event {
                CallEvent::Command(frame) if wanted(frame) => {
                    found = Some(frame.clone());
                    Control::Stop
                }
                _ => Control::Continue,
            })?;
        Ok(found)
    }

    /// Runs until the DUT's command `message` for `call_id`, sent at or
    /// after `after`, or `deadline`.
    fn wait_for(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        message: CallMessageType,
        call_id: u64,
        after: Nanos,
    ) -> Result<Option<CallFrame>, Stop> {
        let wanted = |frame: &CallFrame| frame.is(message, call_id) && frame.time >= after;
        self.wait_until(harness, deadline, &wanted)
    }

    /// Asks the operator to do `task`, which `what` says: when it asked.
    fn ask(
        &mut self,
        harness: &mut dyn Harness,
        task: OperatorTask,
        what: &str,
    ) -> Result<Nanos, Stop> {
        if !harness.ask_operator(task) {
            return Err(self.inconclusive(format!(
                "the test needs the operator to {what}, and there is no operator"
            )));
        }
        let asked = harness.now();
        self.evidence
            .push(note(asked, format!("asks the operator to {what}")));
        Ok(asked)
    }

    /// Has the operator place a call on the DUT to tslan-cert, with
    /// pictures or sound alone, permitting a preview or not: its
    /// CALL_RING.
    fn place(
        &mut self,
        harness: &mut dyn Harness,
        pictures: bool,
        preview: bool,
    ) -> Result<CallFrame, Stop> {
        let what = format!(
            "place a call to {TESTER_NAME} {}, {} a preview",
            if pictures {
                "with pictures"
            } else {
                "with sound alone"
            },
            if preview {
                "permitting"
            } else {
                "not permitting"
            }
        );
        let asked = self.ask(
            harness,
            OperatorTask::PlaceCall { pictures, preview },
            &what,
        )?;
        let is_ring = |frame: &CallFrame| {
            frame.is_command()
                && frame.message == CallMessageType::RING
                && frame.header.target_entity_id == CALLEE_ENTITY
                && frame.time >= asked
        };
        let Some(ring) = self.wait_until(harness, asked + PLACE_WAIT, &is_ring)? else {
            return Err(self.inconclusive(format!(
                "the DUT placed no call to {TESTER_NAME} within {} s of asking the operator",
                PLACE_WAIT / SECOND
            )));
        };
        self.evidence.push(note(ring.time, ring.describe()));
        Ok(ring)
    }

    /// Sends `message` in the call and waits for its response, which it
    /// notes.
    fn request(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
        command: &Command,
    ) -> Result<CallFrame, Stop> {
        let Some(response) = self.peer.request(harness, command)? else {
            return Err(self.inconclusive(format!(
                "the DUT did not answer {} in its call {:016x}",
                message_name(command.message),
                ring.call_id
            )));
        };
        self.evidence.push(note(response.time, response.describe()));
        Ok(response)
    }

    /// Sends CALL_RINGING in the call: the streams the DUT states in its
    /// response.
    fn ringing(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
    ) -> Result<Option<SideStreams>, Stop> {
        let response = self.request(harness, ring, &to_caller(ring, CallMessageType::RINGING))?;
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(self.inconclusive(format!(
                "the DUT answered CALL_RINGING with {}",
                status_name(response.status())
            )));
        }
        Ok(SideStreams::decode(&response.data))
    }

    /// Sends CALL_PREVIEW in the call: the status the DUT answers with.
    fn preview(&mut self, harness: &mut dyn Harness, ring: &CallFrame) -> Result<u8, Stop> {
        let response = self.request(harness, ring, &to_caller(ring, PREVIEW))?;
        Ok(response.status())
    }

    /// The streams the tester states in CALL_ACCEPT: its own, with its
    /// sound in `format`.
    fn stated(&self, format: StreamFormat) -> SideStreams {
        let mut streams = self.peer.policy.streams;
        if let Some(sound) = streams.streams.audio.as_mut() {
            sound.format = format;
        }
        streams.streams.video = None;
        streams.stream_classes = Some(if format.is_class_b() {
            0
        } else {
            stream_classes::SOUND_CLASS_A
        });
        streams.accept_flags = Some(0);
        streams
    }

    /// Answers the call with CALL_ACCEPT stating its sound in `format`.
    fn accept(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
        format: StreamFormat,
    ) -> Result<(), Stop> {
        self.accept_with(harness, ring, &self.stated(format))
    }

    /// Answers the call with CALL_ACCEPT stating `streams`.
    fn accept_with(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
        streams: &SideStreams,
    ) -> Result<(), Stop> {
        let command = to_caller(ring, CallMessageType::ACCEPT).with_data(streams.encode());
        let response = self.request(harness, ring, &command)?;
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(self.inconclusive(format!(
                "the DUT answered CALL_ACCEPT with {}",
                status_name(response.status())
            )));
        }
        Ok(())
    }

    /// Ends the call with `message`, as a callee does.
    fn end(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
        message: CallMessageType,
    ) -> Result<(), Stop> {
        self.peer.fall_silent();
        self.peer.request(harness, &to_caller(ring, message))?;
        Ok(())
    }

    /// Sends a CALL_RINGING once, late, and watches for [`QUIET_WATCH`]:
    /// whether the DUT sent CALL_ALIVE in the call after it, which shows
    /// that it still had the call.
    fn alive_after_late_ringing(
        &mut self,
        harness: &mut dyn Harness,
        ring: &CallFrame,
    ) -> Result<bool, Stop> {
        let sent = harness.now();
        self.evidence
            .push(note(sent, "the tester sends a late CALL_RINGING"));
        self.peer.send(
            harness,
            &to_caller(ring, CallMessageType::RINGING).with_tries(1),
        )?;
        self.run(harness, sent + QUIET_WATCH)?;
        let alive = commands_since(&self.peer.log, ring.call_id, sent)
            .into_iter()
            .find(|frame| frame.message == CallMessageType::ALIVE);
        if let Some(alive) = &alive {
            self.evidence.push(note(alive.time, alive.describe()));
        }
        Ok(alive.is_some())
    }

    /// The current format of the DUT's STREAM_OUTPUT `output`.
    fn output_format(
        &self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        output: u16,
    ) -> Result<StreamFormat, Stop> {
        match atdecc.stream_format(harness, 0, DescriptorType::STREAM_OUTPUT, output) {
            Ok(format) => Ok(format),
            Err(AtdeccError::Harness(error)) => Err(Stop::Harness(error)),
            Err(error) => Err(self.inconclusive(format!(
                "could not read the format of the DUT's output {output}: {error}"
            ))),
        }
    }

    /// Runs until the DUT's Listener declaration for `stream_id` is
    /// Ready, or for [`BINDING_WAIT`]: when.
    fn wait_for_listener(
        &mut self,
        harness: &mut dyn Harness,
        stream_id: u64,
    ) -> Result<Option<Nanos>, Stop> {
        let deadline = harness.now() + BINDING_WAIT;
        loop {
            let ready = self
                .peer
                .streams
                .as_ref()
                .and_then(|side| side.peer.registered_listener(stream_id))
                == Some(ListenerState::Ready);
            if ready {
                return Ok(Some(harness.now()));
            }
            if harness.now() >= deadline {
                return Ok(None);
            }
            let step = (harness.now() + 20 * MILLISECOND).min(deadline);
            self.run(harness, step)?;
        }
    }
}

/// A controller for GET_STREAM_FORMAT, with the DUT found before any
/// call.
fn controller(harness: &mut dyn Harness, callee: &Callee) -> Result<Atdecc, Stop> {
    let mut atdecc = Atdecc::new(harness);
    match atdecc.entity(harness, 0) {
        Ok(_) => Ok(atdecc),
        Err(AtdeccError::Harness(error)) => Err(Stop::Harness(error)),
        Err(error) => Err(callee.inconclusive(format!("could not find the DUT's entity: {error}"))),
    }
}

/// The DUT's sound in the streams it stated, if it chose Class A.
fn class_a_sound(streams: Option<SideStreams>) -> Option<CallStream> {
    streams
        .filter(sound_in_class_a)
        .and_then(|side| side.streams.audio)
}

pub(super) fn caller_timers(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        callee.run(harness, ring.time + UNREACHABLE + 2 * SECOND)?;
        if callee.alive_after_late_ringing(harness, &ring)? {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.fail(
                "kept its call 22 s after CALL_RING with no CALL_RINGING, where §4.1 ends it at \
                 20 s: a late CALL_RINGING drew CALL_ALIVE",
            ));
        }
        let ring = callee.place(harness, false, false)?;
        let rang = harness.now();
        callee.ringing(harness, &ring)?;
        callee.peer.keep_alive(
            harness,
            ring.call_id,
            ring.header.controller_entity_id,
            ring.source,
        );
        let deadline = rang + UNANSWERED + 2 * SECOND;
        let cancel = callee.wait_for(
            harness,
            deadline,
            CallMessageType::CANCEL,
            ring.call_id,
            rang,
        )?;
        callee.peer.fall_silent();
        let Some(cancel) = cancel else {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.fail(
                "sent no CALL_CANCEL within 32 s of CALL_RINGING in a call no one answered, \
                 where §4.1 cancels it at 30 s",
            ));
        };
        callee.evidence.push(note(cancel.time, cancel.describe()));
        let after = cancel.time - rang;
        if after < UNANSWERED - 2 * SECOND {
            return Err(callee.fail(format!(
                "sent CALL_CANCEL {:.1} s after CALL_RINGING, where §4.1 waits 30 s",
                milliseconds(after) / 1000.0
            )));
        }
        callee.pass(format!(
            "dropped a call with no CALL_RINGING by 22 s, and cancelled an unanswered one \
             {:.1} s after CALL_RINGING",
            milliseconds(after) / 1000.0
        ))
    })())
}

pub(super) fn preview_answers(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let mut rounds = vec![false];
        if pics.calling.permits_preview {
            rounds.insert(0, true);
        }
        let mut answers = Vec::new();
        for permit in rounds {
            let ring = callee.place(harness, false, permit)?;
            let preview_ok =
                ring_flags_of(&ring).is_some_and(|flags| flags & ring_flags::PREVIEW_OK != 0);
            callee.ringing(harness, &ring)?;
            let status = callee.preview(harness, &ring)?;
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            let allowed =
                status == NOT_SUPPORTED || (preview_ok && status == CallStatus::SUCCESS.0);
            let flag = if preview_ok { "set" } else { "clear" };
            if !allowed {
                return Err(callee.fail(format!(
                    "answered CALL_PREVIEW with {} in a call whose CALL_RING had PREVIEW_OK \
                     {flag}, where §4.8 gives {}",
                    status_name(status),
                    if preview_ok {
                        "SUCCESS or NOT_SUPPORTED"
                    } else {
                        "NOT_SUPPORTED"
                    }
                )));
            }
            answers.push(format!("{} with PREVIEW_OK {flag}", status_name(status)));
        }
        callee.pass(format!("answered CALL_PREVIEW {}", answers.join(", and ")))
    })())
}

pub(super) fn ring_name(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        if let Some(problem) = name_problem(&ring.data) {
            return Err(callee.fail(format!("the DUT {problem} in CALL_RING")));
        }
        let name = read_name(&ring.data).map_or("", |(name, _)| name);
        callee.pass(format!("called as {name:?}, a valid name"))
    })())
}

pub(super) fn new_call_ids(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let first = callee.place(harness, false, false)?;
        callee.end(harness, &first, CallMessageType::DECLINE)?;
        let second = callee.place(harness, false, false)?;
        callee.end(harness, &second, CallMessageType::DECLINE)?;
        if first.call_id == second.call_id {
            return Err(callee.fail(format!(
                "placed two calls with the same call_id {:016x}, where §3.5 takes a new one \
                 for each call",
                first.call_id
            )));
        }
        callee.pass(format!(
            "placed two calls as {:016x} and {:016x}",
            first.call_id, second.call_id
        ))
    })())
}

pub(super) fn silent_abandon(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        let asked = callee.ask(
            harness,
            OperatorTask::EndCall,
            "end the call the DUT placed, before it rings",
        )?;
        callee.run(harness, asked + 5 * SECOND)?;
        let after_ask = commands_since(&callee.peer.log, ring.call_id, asked);
        if let Some(frame) = after_ask.iter().find(|frame| **frame != ring) {
            callee.evidence.push(note(frame.time, frame.describe()));
            return Err(callee.fail(format!(
                "sent {} when it abandoned the call before CALL_RINGING, where §3.3 sends \
                 nothing",
                message_name(frame.message)
            )));
        }
        if callee.alive_after_late_ringing(harness, &ring)? {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.inconclusive(
                "the DUT still had the call 5 s after the operator was asked to end it, so its \
                 silence shows nothing",
            ));
        }
        callee.pass("sent nothing for the call it abandoned before CALL_RINGING")
    })())
}

pub(super) fn ring_refusals(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let refusals = [
            (
                Some(CallStatus::NO_RESOURCES.0),
                "refused with NO_RESOURCES",
            ),
            (None, "unanswered three times"),
        ];
        for (status, how) in refusals {
            if let Some(entity) = callee.peer.entity.as_mut() {
                entity.ring = status;
            }
            let ring = callee.place(harness, false, false)?;
            callee.run(harness, ring.time + 3 * RETRY_AFTER + SECOND)?;
            if callee.alive_after_late_ringing(harness, &ring)? {
                callee.end(harness, &ring, CallMessageType::DECLINE)?;
                return Err(callee.fail(format!(
                    "went on with a call whose CALL_RING was {how}, where §4.1 ends it: a later \
                     CALL_RINGING drew CALL_ALIVE"
                )));
            }
        }
        callee.pass(
            "ended its call when CALL_RING was refused with NO_RESOURCES, and when it went \
             unanswered three times",
        )
    })())
}

pub(super) fn caller_reserved_bits(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        let flags = ring_flags_of(&ring);
        let streams = callee.ringing(harness, &ring)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        let classes = streams.and_then(|side| side.stream_classes);
        if flags.is_none() && classes.is_none() {
            return Err(callee.inconclusive(
                "the DUT sent neither ring_flags in CALL_RING nor stream_classes with its \
                 streams",
            ));
        }
        let defined_flags = ring_flags::AUDIO_ONLY | ring_flags::PREVIEW_OK;
        if let Some(flags) = flags
            && flags & !defined_flags != 0
        {
            return Err(callee.fail(format!(
                "set ring_flags bits {:#04x} that the profile does not define",
                flags & !defined_flags
            )));
        }
        let defined_classes = stream_classes::PICTURE_CLASS_A | stream_classes::SOUND_CLASS_A;
        if let Some(classes) = classes
            && classes & !defined_classes != 0
        {
            return Err(callee.fail(format!(
                "set stream_classes bits {:#04x} that the profile does not define",
                classes & !defined_classes
            )));
        }
        callee.pass("left the undefined bits of ring_flags and stream_classes zero")
    })())
}

pub(super) fn audio_only_flag(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        match ring_flags_of(&ring) {
            None => Err(callee.fail(
                "sent CALL_RING with no ring_flags, which protocol version 3 has after the name",
            )),
            Some(flags) if flags & ring_flags::AUDIO_ONLY == 0 => {
                Err(callee.fail("left AUDIO_ONLY clear in CALL_RING for a call with sound alone"))
            }
            Some(_) => callee.pass("set AUDIO_ONLY in CALL_RING for a call with sound alone"),
        }
    })())
}

pub(super) fn caller_class_bits(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        let streams = callee.ringing(harness, &ring)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        let Some(side) = streams else {
            return Err(
                callee.inconclusive("the DUT stated no streams in its response to CALL_RINGING")
            );
        };
        let Some(classes) = side.stream_classes else {
            return Err(callee.fail(
                "stated its streams with no stream_classes in its response to CALL_RINGING",
            ));
        };
        let class_a = sound_in_class_a(&side);
        let bit = classes & stream_classes::SOUND_CLASS_A != 0;
        let class = if class_a { "A" } else { "B" };
        if bit != class_a {
            return Err(callee.fail(format!(
                "set the sound bit of stream_classes {}, where the samples per frame of its \
                 sound format put it in Class {class}",
                if bit { "on" } else { "off" }
            )));
        }
        callee.pass(format!(
            "stated its sound in Class {class}, as its samples per frame say"
        ))
    })())
}

pub(super) fn caller_class_choice(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        let streams = callee.ringing(harness, &ring)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        let Some(side) = streams else {
            return Err(
                callee.inconclusive("the DUT stated no streams in its response to CALL_RINGING")
            );
        };
        if sound_in_class_a(&side) {
            return Err(callee.fail(
                "chose Class A for its sound, though the tester's CALL_PROBE answer left \
                 CLASS_A clear",
            ));
        }
        let picture_a = side
            .stream_classes
            .is_some_and(|classes| classes & stream_classes::PICTURE_CLASS_A != 0);
        if picture_a {
            return Err(callee.fail(
                "chose Class A for its pictures, though the tester's CALL_PROBE answer left \
                 CLASS_A clear",
            ));
        }
        callee.pass("chose Class B for a callee whose CALL_PROBE answer left CLASS_A clear")
    })())
}

pub(super) fn caller_follows_accept(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let flags = EntityPolicy::callee().flags | probe_flags::CLASS_A;
        let mut callee = Callee::with_flags(harness, flags)?;
        let mut atdecc = controller(harness, &callee)?;
        let ring = callee.place(harness, false, false)?;
        let streams = callee.ringing(harness, &ring)?;
        let Some(sound) = class_a_sound(streams) else {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.inconclusive(
                "the DUT chose Class B for its sound, so the tester has no other class to state",
            ));
        };
        callee.accept(harness, &ring, SOUND_CLASS_B)?;
        let format = callee.output_format(harness, &mut atdecc, sound.output)?;
        callee.end(harness, &ring, CallMessageType::HANG_UP)?;
        if format != SOUND_CLASS_B {
            return Err(callee.fail(format!(
                "kept its output {} at {:016x} after it answered a CALL_ACCEPT stating \
                 {:016x}, where §4.6 changes the output first",
                sound.output, format.0, SOUND_CLASS_B.0
            )));
        }
        callee.pass(
            "changed its Class A sound output to the Class B format CALL_ACCEPT stated before \
             it answered",
        )
    })())
}

pub(super) fn preview_ok_flag(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, true)?;
        callee.end(harness, &ring, CallMessageType::DECLINE)?;
        match ring_flags_of(&ring) {
            None => Err(callee.fail(
                "sent CALL_RING with no ring_flags, which protocol version 3 has after the name",
            )),
            Some(flags) if flags & ring_flags::PREVIEW_OK == 0 => Err(callee
                .fail("left PREVIEW_OK clear in CALL_RING for a call whose preview it permits")),
            Some(_) => {
                callee.pass("set PREVIEW_OK in CALL_RING for a call it permits a preview of")
            }
        }
    })())
}

pub(super) fn caller_preview_repeats(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, pics.calling.permits_preview)?;
        callee.ringing(harness, &ring)?;
        let first = callee.preview(harness, &ring)?;
        let second = callee.preview(harness, &ring)?;
        if second != first {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.fail(format!(
                "answered a repeated CALL_PREVIEW with {}, after {} the first time, where §4.8 \
                 answers as before",
                status_name(second),
                status_name(first)
            )));
        }
        callee.accept(harness, &ring, SOUND_CLASS_B)?;
        let answered = callee.preview(harness, &ring)?;
        callee.end(harness, &ring, CallMessageType::HANG_UP)?;
        if answered != CallStatus::SUCCESS.0 {
            return Err(callee.fail(format!(
                "answered CALL_PREVIEW with {} once the call was answered, where §4.8 gives \
                 SUCCESS",
                status_name(answered)
            )));
        }
        let sent = harness.now();
        let unknown = callee.preview(harness, &ring)?;
        if unknown != NOT_SUPPORTED {
            return Err(callee.fail(format!(
                "answered CALL_PREVIEW for a call it had ended with {}, where §4.8 gives \
                 NOT_SUPPORTED",
                status_name(unknown)
            )));
        }
        let cancel = callee.wait_for(
            harness,
            sent + 2 * SECOND,
            CallMessageType::CANCEL,
            ring.call_id,
            sent,
        )?;
        if cancel.is_none() {
            return Err(callee.fail(
                "sent no CALL_CANCEL within 2 s of answering CALL_PREVIEW for a call it does \
                 not have",
            ));
        }
        callee.pass(format!(
            "answered CALL_PREVIEW twice with {}, with SUCCESS in the answered call, and with \
             NOT_SUPPORTED and CALL_CANCEL once it had ended",
            status_name(first)
        ))
    })())
}

pub(super) fn previewed_caller_keeps_formats(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let flags = EntityPolicy::callee().flags | probe_flags::CLASS_A;
        let mut callee = Callee::with_flags(harness, flags)?;
        let stream_id = add_call_streams_in(&mut callee.peer, harness, pics, 0, SOUND_CLASS_B);
        let mut atdecc = controller(harness, &callee)?;
        let ring = callee.place(harness, true, true)?;
        let streams = callee.ringing(harness, &ring)?;
        let Some(sound) = class_a_sound(streams) else {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.inconclusive(
                "the DUT chose Class B for its sound, so the tester has no other class to state",
            ));
        };
        let status = callee.preview(harness, &ring)?;
        if status != CallStatus::SUCCESS.0 {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.inconclusive(format!(
                "the DUT answered CALL_PREVIEW with {}, so the call was not previewed",
                status_name(status)
            )));
        }
        let before = callee.output_format(harness, &mut atdecc, sound.output)?;
        callee.accept(harness, &ring, SOUND_CLASS_B)?;
        let after = callee.output_format(harness, &mut atdecc, sound.output)?;
        if after != before {
            callee.end(harness, &ring, CallMessageType::HANG_UP)?;
            return Err(callee.fail(format!(
                "changed its output {} from {:016x} to {:016x} when the previewed call was \
                 answered, where §4.8 keeps it",
                sound.output, before.0, after.0
            )));
        }
        let bound = callee.wait_for_listener(harness, stream_id)?;
        callee.end(harness, &ring, CallMessageType::HANG_UP)?;
        if bound.is_none() {
            return Err(callee.fail(format!(
                "did not declare Listener Ready for the stream the callee stated within {} s of \
                 the answer",
                BINDING_WAIT / SECOND
            )));
        }
        callee.pass(
            "kept its sound output's format and class when the previewed call was answered, and \
             bound its input to the callee's stream",
        )
    })())
}

pub(super) fn caller_reads_latency(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let pictures = pics.calling.pictures;
        let described =
            stream_checks::describe_media(&mut callee.peer, harness, pics, pictures, 0x0603);
        let ring = callee.place(harness, pictures, false)?;
        callee.ringing(harness, &ring)?;
        let streams = SideStreams {
            accept_flags: Some(0),
            ..callee.peer.policy.streams
        };
        callee.accept_with(harness, &ring, &streams)?;
        let judged = stream_checks::judge_played(&mut callee, harness, &described)?;
        callee.end(harness, &ring, CallMessageType::HANG_UP)?;
        if let Some(side) = callee.peer.streams.as_mut() {
            side.peer.finish(harness)?;
        }
        match judged.map_err(|reason| callee.inconclusive(reason))? {
            (true, summary) => callee.pass(summary),
            (false, problem) => Err(callee.fail(problem)),
        }
    })())
}

pub(super) fn cancel_after_ringing(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        callee.ringing(harness, &ring)?;
        let asked = callee.ask(
            harness,
            OperatorTask::EndCall,
            "end the call the DUT placed, while it rings",
        )?;
        let call_id = ring.call_id;
        let ending = |frame: &CallFrame| {
            frame.is_command()
                && frame.call_id == call_id
                && frame.time >= asked
                && ends_call(frame.message)
        };
        let ended = callee.wait_until(harness, asked + ABANDON_WAIT, &ending)?;
        callee.peer.fall_silent();
        let Some(ended) = ended else {
            callee.end(harness, &ring, CallMessageType::DECLINE)?;
            return Err(callee.fail(format!(
                "sent no CALL_CANCEL within {} s of the operator abandoning the ringing call",
                ABANDON_WAIT / SECOND
            )));
        };
        callee.evidence.push(note(ended.time, ended.describe()));
        if ended.message != CallMessageType::CANCEL {
            return Err(callee.fail(format!(
                "ended the ringing call with {}, where §3.7 has CALL_CANCEL",
                message_name(ended.message)
            )));
        }
        callee.pass("sent CALL_CANCEL when the operator abandoned the ringing call")
    })())
}

pub(super) fn caller_hangs_up(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut callee = Callee::find(harness)?;
        let ring = callee.place(harness, false, false)?;
        callee.ringing(harness, &ring)?;
        callee.accept(harness, &ring, SOUND_CLASS_B)?;
        let asked = callee.ask(
            harness,
            OperatorTask::EndCall,
            "hang up the call the DUT placed",
        )?;
        let call_id = ring.call_id;
        let ending = |frame: &CallFrame| {
            frame.is_command()
                && frame.call_id == call_id
                && frame.time >= asked
                && ends_call(frame.message)
        };
        let ended = callee.wait_until(harness, asked + ACT_WAIT, &ending)?;
        callee.peer.fall_silent();
        let Some(ended) = ended else {
            callee.end(harness, &ring, CallMessageType::HANG_UP)?;
            return Err(callee.fail(format!(
                "sent nothing within {} s of the operator hanging up, where §3.7 has \
                 CALL_HANG_UP",
                ACT_WAIT / SECOND
            )));
        };
        callee.evidence.push(note(ended.time, ended.describe()));
        if ended.message != CallMessageType::HANG_UP {
            return Err(callee.fail(format!(
                "ended the answered call with {}, where §3.7 has CALL_HANG_UP",
                message_name(ended.message)
            )));
        }
        callee.pass("sent CALL_HANG_UP when the operator hung up the call it placed")
    })())
}
