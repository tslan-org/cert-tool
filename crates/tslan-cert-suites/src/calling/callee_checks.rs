//! The newer tests of the DUT as a call entity and callee (AV Calling
//! Profile, §2 to §4.8): the tester calls the DUT, as in the tests of its
//! parent module.

use super::*;

use tslan_cert_engine::Verdict;
use tslan_cert_engine::calling::{NOT_SUPPORTED, aaf_48k};
use tslan_cert_engine::media_video::{check_video, h264_stream_format};
use tslan_cert_engine::voice_streams::aaf_samples;

use crate::video::{IDR_CAPTURE, check_idr};

/// How long a callee that a person answers is watched for an answer of
/// its own.
const PERSON_WATCH: Nanos = 5 * SECOND;

/// Sound the DUT cannot take: eight channels.
const EIGHT_CHANNELS: StreamFormat = aaf_48k(8, 24, 12);

/// Ends a call the DUT may have answered: with CALL_HANG_UP if it sent
/// CALL_ACCEPT, and CALL_CANCEL if not.
fn end_either(caller: &mut Caller, harness: &mut dyn Harness, rung: &Rung) -> Result<(), Stop> {
    let message = if caller
        .peer
        .commands(CallMessageType::ACCEPT, rung.call_id)
        .is_empty()
    {
        CallMessageType::CANCEL
    } else {
        CallMessageType::HANG_UP
    };
    caller.end(harness, rung, message)
}

/// Runs until the copies of `first`, a command the tester leaves
/// unanswered, have all gone out and the DUT has had time to give up,
/// then watches for [`QUIET_WATCH`]: the DUT's later commands in the call,
/// other than those that end it.
fn after_unanswered(
    caller: &mut Caller,
    harness: &mut dyn Harness,
    first: &CallFrame,
) -> Result<Vec<CallFrame>, Stop> {
    caller.run(harness, first.time + 3 * RETRY_AFTER + LATE_GRACE)?;
    let last = caller
        .peer
        .commands(first.message, first.call_id)
        .iter()
        .map(|frame| frame.time)
        .max()
        .unwrap_or(first.time);
    let start = last + RETRY_AFTER + LATE_GRACE;
    caller.run(harness, start + QUIET_WATCH)?;
    Ok(commands_since(&caller.peer.log, first.call_id, start)
        .into_iter()
        .filter(|frame| !ends_call(frame.message))
        .collect())
}

/// Polls the stream neighbor until `until`: when the DUT first declared
/// a Listener for `stream_id`, if it did.
fn listener_before(
    caller: &mut Caller,
    harness: &mut dyn Harness,
    stream_id: u64,
    until: Nanos,
) -> Result<Option<Nanos>, Stop> {
    loop {
        if caller.side()?.peer.registered_listener(stream_id).is_some() {
            return Ok(Some(harness.now()));
        }
        if harness.now() >= until {
            return Ok(None);
        }
        let step = (harness.now() + 20 * MILLISECOND).min(until);
        caller.run(harness, step)?;
    }
}

/// What is wrong with a CALL_PROBE answer's flags in protocol version 3,
/// if anything: PICTURES, AUTO_ANSWER and CLASS_A as the PICS says, and
/// no bit the profile does not define.
fn probe_flags_problem(flags: u8, pics: &Pics) -> Option<String> {
    let undefined = flags & !probe_flags::VERSION_3;
    if undefined != 0 {
        return Some(format!(
            "set flags bits {undefined:#04x} that the profile does not define"
        ));
    }
    let calling = &pics.calling;
    let claimed = [
        (probe_flags::PICTURES, "PICTURES", calling.pictures),
        (probe_flags::AUTO_ANSWER, "AUTO_ANSWER", calling.auto_answer),
        (probe_flags::CLASS_A, "CLASS_A", calling.class_a),
    ];
    for (flag, name, applies) in claimed {
        let set = flags & flag != 0;
        if set != applies {
            return Some(if set {
                format!("set {name}, though its PICS says it does not apply")
            } else {
                format!("left {name} clear, though its PICS says it applies")
            });
        }
    }
    None
}

pub(super) fn call_pictures_idr(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x0401)?;
        let Some(picture_stream) = outputs.picture_stream else {
            caller.stop_streams(harness, &outputs)?;
            return Err(caller.inconclusive("the DUT's CALL_ACCEPT states no picture output"));
        };
        caller.peer.policy.streams.streams.video = Some(CallStream {
            output: 1,
            format: h264_stream_format(),
        });
        caller.peer.policy.streams.stream_classes = Some(0);
        let rung = caller.call(harness, 0x0402, 0)?;
        let (accept, stated) = caller.accept(harness, &rung)?;
        let h264 = stated
            .and_then(|side| side.streams.video)
            .is_some_and(|stream| matches!(stream.format.kind(), FormatKind::Cvf(Cvf::H264)));
        if !h264 {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            caller.stop_streams(harness, &outputs)?;
            return Err(caller.inconclusive(
                "the DUT did not state H.264 pictures for a caller that sends them",
            ));
        }
        caller.run_for(harness, IDR_CAPTURE + 200 * MILLISECOND)?;
        let ended = harness.now();
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        caller.stop_streams(harness, &outputs)?;
        let side = caller.side()?;
        let frames: Vec<(Nanos, Vec<u8>)> = side
            .frames
            .iter()
            .filter(|frame| {
                avtp_stream_id(&frame.avtpdu) == Some(picture_stream)
                    && frame.time >= accept.time
                    && frame.time <= ended
                    && carries_picture(&frame.avtpdu)
            })
            .map(|frame| (frame.time, frame.avtpdu.clone()))
            .collect();
        let pdus: Vec<(Nanos, &[u8])> = frames
            .iter()
            .map(|(time, avtpdu)| (*time, avtpdu.as_slice()))
            .collect();
        let finding = check_idr(&check_video(&pdus));
        let now = harness.now();
        for text in finding.notes {
            caller.evidence.push(note(now, text));
        }
        match finding.verdict {
            Verdict::Pass => caller.pass(finding.summary),
            Verdict::Fail => Err(caller.fail(finding.summary)),
            _ => Err(caller.inconclusive(finding.summary)),
        }
    })())
}

pub(super) fn channels_alike(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x3201)?;
        let call = caller.watched_call(harness, 0x3202)?;
        caller.stop_streams(harness, &outputs)?;
        let Some(sound_stream) = outputs.sound_stream else {
            return Err(caller.inconclusive("the DUT's CALL_ACCEPT states no sound output"));
        };
        let mut heard = 0;
        let mut differing = None;
        for frame in &caller.side()?.frames {
            let in_call = frame.time >= call.answered && frame.time <= call.ended;
            if !in_call || avtp_stream_id(&frame.avtpdu) != Some(sound_stream) {
                continue;
            }
            let Some((header, samples)) = aaf_samples(&frame.avtpdu) else {
                continue;
            };
            if samples.iter().all(|sample| *sample == 0) {
                continue;
            }
            heard += 1;
            let channels = usize::from(header.channels.max(1));
            let differs = samples
                .chunks(channels)
                .any(|group| group.iter().any(|sample| *sample != group[0]));
            if differs {
                differing = Some((frame.time, header.channels));
                break;
            }
        }
        if let Some((time, channels)) = differing {
            caller.evidence.push(note(
                time,
                format!("a frame of {channels} channels that differ"),
            ));
            return Err(caller.fail(
                "sent different samples on the channels of its call sound, where §2.2 has one \
                 microphone's signal on both",
            ));
        }
        if heard == 0 {
            return Err(caller.inconclusive(
                "the DUT's call sound was silent in the call, so its channels show nothing",
            ));
        }
        caller.pass(format!(
            "sent the same samples on every channel in {heard} frames of the call"
        ))
    })())
}

pub(super) fn response_fields(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let own = pics.calling.protocol_version;
        for version in [1, 255, TESTER_VERSION] {
            let Some(response) = caller.probe(harness, version, &[])? else {
                return Err(caller.inconclusive(format!(
                    "the DUT did not answer CALL_PROBE in version {version}"
                )));
            };
            caller.evidence.push(note(
                response.time,
                format!("CALL_PROBE in version {version}: {}", response.describe()),
            ));
            if let Some(problem) = common_problem(&response, CallMessageType::PROBE, 0, own) {
                return Err(caller.fail(format!("the DUT {problem}")));
            }
        }
        let mut what = "CALL_PROBE in versions 1, 255 and 3";
        if callees(pics).is_none() {
            let ring_id = call_id(harness.now(), 0x3401);
            let command = caller.ring_command(ring_id, 0);
            let Some(response) = caller.peer.request(harness, &command)? else {
                return Err(caller.inconclusive("the DUT did not answer CALL_RING"));
            };
            caller
                .evidence
                .push(note(response.time, response.describe()));
            if response.status() == CallStatus::SUCCESS.0 {
                let deadline = harness.now() + UNREACHABLE;
                let ringing =
                    caller.wait_for(harness, deadline, CallMessageType::RINGING, ring_id)?;
                if let Some(ringing) = ringing {
                    let rung = Rung {
                        call_id: ring_id,
                        ringing,
                    };
                    caller.end(harness, &rung, CallMessageType::CANCEL)?;
                }
            }
            if let Some(problem) = common_problem(&response, CallMessageType::RING, ring_id, own) {
                return Err(caller.fail(format!("the DUT {problem}")));
            }
            what = "CALL_PROBE in versions 1, 255 and 3, and CALL_RING";
        }
        caller.pass(format!(
            "answered {what} with the command's message_type and call_id, in its own version \
             {own}"
        ))
    })())
}

pub(super) fn bad_commands(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let entity = caller.entity;
        let mut checks = vec![
            (
                "a message_type it does not know".to_owned(),
                Command::to_entity(&entity, CallMessageType(0x0040), 0),
                CallStatus::NOT_IMPLEMENTED.0,
            ),
            (
                "CALL_PROBE in version 0".to_owned(),
                Command::to_entity(&entity, CallMessageType::PROBE, 0).with_version(0),
                CallStatus::BAD_ARGUMENTS.0,
            ),
        ];
        if callees(pics).is_none() {
            let mut long = vec![65];
            long.extend([b'a'; 65]);
            long.push(0);
            let names = [
                ("a name shorter than its length octet", vec![10, b'a', b'b']),
                ("a name of 65 octets", long),
                ("a name that is not UTF-8", vec![2, 0xff, 0xfe, 0]),
                (
                    "a name with a control character",
                    ring_data("tslan\tcert", Some(0)),
                ),
            ];
            for (index, (what, data)) in names.into_iter().enumerate() {
                let ring_id = call_id(harness.now(), 0x3501 + index as u64);
                checks.push((
                    format!("CALL_RING with {what}"),
                    Command::to_entity(&entity, CallMessageType::RING, ring_id).with_data(data),
                    CallStatus::BAD_ARGUMENTS.0,
                ));
            }
        }
        let mut rang = false;
        for (what, command, expected) in &checks {
            if command.message == CallMessageType::RING {
                if rang {
                    caller.run_for(harness, RING_GAP_PER_CONTROLLER + 100 * MILLISECOND)?;
                }
                rang = true;
            }
            let Some(response) = caller.peer.request(harness, command)? else {
                return Err(caller.fail(format!("the DUT did not answer {what}")));
            };
            caller.evidence.push(note(
                response.time,
                format!("{what}: {}", response.describe()),
            ));
            let status = response.status();
            if command.message == CallMessageType::RING && status == CallStatus::SUCCESS.0 {
                let cancel = Command::to_entity(&entity, CallMessageType::CANCEL, command.call_id);
                caller.peer.request(harness, &cancel)?;
            }
            if status != *expected {
                return Err(caller.fail(format!(
                    "answered {what} with {}, where §3.2 gives {}",
                    status_name(status),
                    status_name(*expected)
                )));
            }
            if !response.data.is_empty() {
                return Err(caller.fail(format!(
                    "answered {what} with {} and {} octets after the common fields, where §3.2 \
                     sends only the common fields",
                    status_name(status),
                    response.data.len()
                )));
            }
        }
        caller.pass(format!(
            "refused {} malformed or unknown commands with the status §3.2 gives, and only the \
             common fields",
            checks.len()
        ))
    })())
}

pub(super) fn probe_name(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let Some(response) = caller.probe(harness, TESTER_VERSION, &[])? else {
            return Err(caller.inconclusive("the DUT did not answer CALL_PROBE"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(caller.inconclusive(format!(
                "the DUT answered CALL_PROBE with {}",
                status_name(response.status())
            )));
        }
        let name = response.data.get(1..).unwrap_or(&[]);
        if let Some(problem) = name_problem(name) {
            return Err(caller.fail(format!("the DUT {problem} in its CALL_PROBE answer")));
        }
        let text = read_name(name).map_or("", |(text, _)| text);
        caller.pass(format!("answered CALL_PROBE with the name {text:?}"))
    })())
}

pub(super) fn controller_refuses(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x3701, 0)?;
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        let controller = rung.ringing.header.controller_entity_id;
        if controller == caller.entity.id {
            return Err(caller.inconclusive(
                "the DUT's call application used its call entity's ID, so it has no controller \
                 of its own to address",
            ));
        }
        let probe = Command {
            target: controller,
            destination: rung.ringing.source,
            controller: None,
            message: CallMessageType::PROBE,
            version: TESTER_VERSION,
            call_id: 0,
            data: Vec::new(),
            tries: TRIES,
        };
        let ring_id = call_id(harness.now(), 0x3702);
        let ring = Command {
            message: CallMessageType::RING,
            call_id: ring_id,
            data: ring_data(CALLER_NAME, Some(0)),
            ..probe.clone()
        };
        for command in [probe, ring] {
            let what = message_name(command.message);
            let Some(response) = caller.peer.request(harness, &command)? else {
                return Err(caller.fail(format!(
                    "did not answer {what} sent to its controller {:016x}",
                    controller.0
                )));
            };
            caller
                .evidence
                .push(note(response.time, response.describe()));
            let status = response.status();
            if command.message == CallMessageType::RING && status == CallStatus::SUCCESS.0 {
                let cancel = Command {
                    message: CallMessageType::CANCEL,
                    data: Vec::new(),
                    ..command.clone()
                };
                caller.peer.request(harness, &cancel)?;
            }
            if status != CallStatus::NOT_IMPLEMENTED.0 {
                return Err(caller.fail(format!(
                    "answered {what} sent to its controller {:016x} with {}, where §3.3 gives \
                     NOT_IMPLEMENTED",
                    controller.0,
                    status_name(status)
                )));
            }
        }
        caller.pass("answered CALL_PROBE and CALL_RING sent to its controller with NOT_IMPLEMENTED")
    })())
}

pub(super) fn unanswered_commands(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        caller.peer.policy.answer = false;
        let first_id = call_id(harness.now(), 0x4021);
        caller.ring(harness, first_id, 0)?;
        let deadline = harness.now() + UNREACHABLE;
        let Some(ringing) =
            caller.wait_for(harness, deadline, CallMessageType::RINGING, first_id)?
        else {
            return Err(
                caller.inconclusive("the DUT took the ring but sent no CALL_RINGING within 20 s")
            );
        };
        caller.evidence.push(note(ringing.time, ringing.describe()));
        let later = after_unanswered(&mut caller, harness, &ringing)?;
        caller.peer.policy.answer = true;
        if let Some(frame) = later.first() {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail(format!(
                "sent {} after its CALL_RINGING went unanswered three times, where §4.1 ends \
                 the call",
                message_name(frame.message)
            )));
        }
        caller.peer.policy.ignore = vec![CallMessageType::ACCEPT];
        let rung = caller.call(harness, 0x4022, 0)?;
        let (accept, _) = caller.accept(harness, &rung)?;
        let later = after_unanswered(&mut caller, harness, &accept)?;
        caller.peer.policy.ignore.clear();
        if let Some(frame) = later.first() {
            caller.evidence.push(note(frame.time, frame.describe()));
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.fail(format!(
                "sent {} after its CALL_ACCEPT went unanswered three times, where §4.1 ends \
                 the call",
                message_name(frame.message)
            )));
        }
        caller.pass(
            "ended the call when its CALL_RINGING, and when its CALL_ACCEPT, went unanswered \
             three times",
        )
    })())
}

pub(super) fn callee_reserved_bits(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x4101, 0)?;
        let (_, stated) = caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(side) = stated else {
            return Err(caller.inconclusive("the DUT's CALL_ACCEPT states no streams"));
        };
        if side.accept_flags.is_none() && side.stream_classes.is_none() {
            return Err(caller.inconclusive(
                "the DUT's CALL_ACCEPT carries neither stream_classes nor accept_flags",
            ));
        }
        if let Some(flags) = side.accept_flags
            && flags & !accept_flags::AUTO_ANSWERED != 0
        {
            return Err(caller.fail(format!(
                "set accept_flags bits {:#04x} that the profile does not define",
                flags & !accept_flags::AUTO_ANSWERED
            )));
        }
        let defined = stream_classes::PICTURE_CLASS_A | stream_classes::SOUND_CLASS_A;
        if let Some(classes) = side.stream_classes
            && classes & !defined != 0
        {
            return Err(caller.fail(format!(
                "set stream_classes bits {:#04x} that the profile does not define",
                classes & !defined
            )));
        }
        caller.pass("left the undefined bits of stream_classes and accept_flags zero")
    })())
}

pub(super) fn accept_after_streams(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        caller.peer.policy.delay = vec![(CallMessageType::RINGING, HELD_RESPONSE)];
        let rung = caller.call(harness, 0x4301, 0)?;
        let (accept, _) = caller.accept(harness, &rung)?;
        let held_until = rung.ringing.time + HELD_RESPONSE;
        caller.run(harness, held_until + 10 * MILLISECOND)?;
        let answered = caller
            .peer
            .sent
            .iter()
            .filter(|(time, call)| *call == rung.call_id && *time >= held_until)
            .map(|(time, _)| *time)
            .min();
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(answered) = answered else {
            return Err(
                caller.inconclusive("the tester's late response to CALL_RINGING did not go out")
            );
        };
        if accept.time < answered {
            return Err(caller.fail(format!(
                "sent CALL_ACCEPT {:.0} ms before the caller's response to CALL_RINGING, where \
                 §4.5 waits for the caller's streams",
                milliseconds(answered - accept.time)
            )));
        }
        caller.pass(format!(
            "sent CALL_ACCEPT {:.0} ms after the caller's response to CALL_RINGING, held back \
             300 ms",
            milliseconds(accept.time - answered)
        ))
    })())
}

pub(super) fn callee_class_bits(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let class_a = caller
            .probe(harness, TESTER_VERSION, &[])?
            .filter(|response| response.status() == CallStatus::SUCCESS.0)
            .and_then(|response| response.data.first().copied())
            .is_some_and(|flags| flags & probe_flags::CLASS_A != 0);
        let mut calls = vec![(SOUND_CLASS_B, 0, 0x4401)];
        if class_a {
            calls.push((SOUND_CLASS_A, stream_classes::SOUND_CLASS_A, 0x4402));
        }
        let mut classes_seen = Vec::new();
        for (format, bits, salt) in calls {
            if let Some(sound) = caller.peer.policy.streams.streams.audio.as_mut() {
                sound.format = format;
            }
            caller.peer.policy.streams.stream_classes = Some(bits);
            let rung = caller.call(harness, salt, 0)?;
            let (_, stated) = caller.accept(harness, &rung)?;
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            let Some(side) = stated else {
                return Err(caller.inconclusive("the DUT's CALL_ACCEPT states no streams"));
            };
            let Some(stated_classes) = side.stream_classes else {
                return Err(caller.fail("stated its streams with no stream_classes in CALL_ACCEPT"));
            };
            let in_class_a = sound_in_class_a(&side);
            let class = if in_class_a { "A" } else { "B" };
            if (stated_classes & stream_classes::SOUND_CLASS_A != 0) != in_class_a {
                return Err(caller.fail(format!(
                    "set the sound bit of stream_classes {} in CALL_ACCEPT, where the samples \
                     per frame of its sound format put it in Class {class}",
                    if in_class_a { "off" } else { "on" }
                )));
            }
            classes_seen.push(class);
        }
        caller.pass(format!(
            "stated its sound's class in agreement with its samples per frame, in Class {}",
            classes_seen.join(" and ")
        ))
    })())
}

pub(super) fn binds_after_accept(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, stream_id) = Caller::with_streams(harness, pics)?;
        if let Some(sound) = caller.peer.policy.streams.streams.audio.as_mut() {
            sound.format = EIGHT_CHANNELS;
        }
        caller.peer.policy.delay = vec![(CallMessageType::ACCEPT, HELD_RESPONSE)];
        let rung = caller.call(harness, 0x4601, 0)?;
        let (accept, stated) = caller.accept(harness, &rung)?;
        let stated_sound = stated.and_then(|side| side.streams.audio);
        if stated_sound.is_none_or(|stream| stream.format == EIGHT_CHANNELS) {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.inconclusive(
                "the DUT stated the caller's own sound format, so its binding has no answer to \
                 wait for",
            ));
        }
        let answered = accept.time + HELD_RESPONSE;
        if let Some(early) = listener_before(&mut caller, harness, stream_id, answered)?
            && early < answered
        {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.fail(format!(
                "declared a Listener for the caller's sound {:.0} ms before the caller answered \
                 its CALL_ACCEPT, where §4.6 binds after that SUCCESS",
                milliseconds(answered - early)
            )));
        }
        let bound = caller.wait_for_listener(harness, stream_id, true)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        if bound.is_none() {
            return Err(caller.inconclusive(format!(
                "the DUT did not declare Listener Ready for the caller's sound within {} s of \
                 the caller's answer",
                BINDING_WAIT / SECOND
            )));
        }
        caller.pass(
            "bound its sound input only after the caller answered the CALL_ACCEPT that stated \
             another format",
        )
    })())
}

pub(super) fn probe_flags_match(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let Some(response) = caller.probe(harness, TESTER_VERSION, &[])? else {
            return Err(caller.inconclusive("the DUT did not answer CALL_PROBE"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        let Some(&flags) = response
            .data
            .first()
            .filter(|_| response.status() == CallStatus::SUCCESS.0)
        else {
            return Err(caller.inconclusive("the DUT's CALL_PROBE answer carries no flags"));
        };
        if let Some(problem) = probe_flags_problem(flags, pics) {
            return Err(caller.fail(format!("the DUT {problem}")));
        }
        caller.pass(format!(
            "answered CALL_PROBE with flags {flags:#04x}, as its PICS says"
        ))
    })())
}

pub(super) fn rings_after_refused_preview(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rounds = [
            (None, "went unanswered", 0x5101),
            (Some(NOT_SUPPORTED), "was refused", 0x5102),
        ];
        for (status, how, salt) in rounds {
            match status {
                None => caller.peer.policy.ignore = vec![PREVIEW],
                Some(status) => {
                    caller.peer.policy.ignore.clear();
                    caller.peer.policy.preview = status;
                }
            }
            let rung = caller.call(harness, salt, ring_flags::PREVIEW_OK)?;
            let deadline = harness.now() + 3 * SECOND;
            let Some(preview) = caller.wait_for(harness, deadline, PREVIEW, rung.call_id)? else {
                caller.end(harness, &rung, CallMessageType::CANCEL)?;
                return Err(caller.inconclusive(
                    "the DUT asked for no preview of a call that permitted one, though its PICS \
                     says it does",
                ));
            };
            caller.evidence.push(note(preview.time, preview.describe()));
            caller.run(harness, preview.time + 3 * RETRY_AFTER + LATE_GRACE)?;
            let last = caller
                .peer
                .commands(PREVIEW, rung.call_id)
                .iter()
                .map(|frame| frame.time)
                .max()
                .unwrap_or(preview.time);
            let outstanding_until = if status.is_some() {
                preview.time
            } else {
                last + RETRY_AFTER
            };
            caller.run(harness, outstanding_until + PERSON_WATCH)?;
            let later = commands_since(&caller.peer.log, rung.call_id, preview.time);
            end_either(&mut caller, harness, &rung)?;
            if let Some(accept) = later.iter().find(|frame| {
                frame.message == CallMessageType::ACCEPT && frame.time < outstanding_until
            }) {
                caller.evidence.push(note(accept.time, accept.describe()));
                return Err(caller.fail(
                    "sent CALL_ACCEPT while its CALL_PREVIEW was unanswered, where §4.8 waits",
                ));
            }
            if let Some(ended) = later.iter().find(|frame| ends_call(frame.message)) {
                caller.evidence.push(note(ended.time, ended.describe()));
                return Err(caller.fail(format!(
                    "ended the call with {} when its CALL_PREVIEW {how}, where §4.8 rings on \
                     without a preview",
                    message_name(ended.message)
                )));
            }
            let rings_on = later.iter().any(|frame| {
                frame.message == CallMessageType::ALIVE && frame.time > outstanding_until
            });
            if !rings_on {
                return Err(caller.fail(format!(
                    "sent no CALL_ALIVE in the {} s after its CALL_PREVIEW {how}, so it did not \
                     ring on",
                    PERSON_WATCH / SECOND
                )));
            }
        }
        caller.pass(
            "rang on without a preview when CALL_PREVIEW went unanswered and when it was \
             refused, and sent no CALL_ACCEPT while it was outstanding",
        )
    })())
}

pub(super) fn unknown_preview(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x5201, 0)?;
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        let unknown = call_id(harness.now(), 0x5202);
        let command = Command {
            call_id: unknown,
            ..rung.command(PREVIEW)
        };
        let sent = harness.now();
        let Some(response) = caller.peer.request(harness, &command)? else {
            return Err(caller.fail("did not answer CALL_PREVIEW for a call it does not have"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        if response.status() != NOT_SUPPORTED {
            return Err(caller.fail(format!(
                "answered CALL_PREVIEW for a call it does not have with {}, where §4.8 gives \
                 NOT_SUPPORTED",
                status_name(response.status())
            )));
        }
        let cancel =
            caller.wait_for(harness, sent + 2 * SECOND, CallMessageType::CANCEL, unknown)?;
        if cancel.is_none() {
            return Err(caller.fail(
                "sent no CALL_CANCEL within 2 s of answering CALL_PREVIEW for a call it does not \
                 have",
            ));
        }
        caller.pass(
            "answered CALL_PREVIEW for a call it does not have with NOT_SUPPORTED, then sent \
             CALL_CANCEL",
        )
    })())
}

pub(super) fn binds_after_preview(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, stream_id) = Caller::with_streams(harness, pics)?;
        caller.peer.policy.delay = vec![(PREVIEW, HELD_RESPONSE)];
        let rung = caller.call(harness, 0x5301, ring_flags::PREVIEW_OK)?;
        let deadline = harness.now() + 3 * SECOND;
        let Some(preview) = caller.wait_for(harness, deadline, PREVIEW, rung.call_id)? else {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            return Err(caller.inconclusive(
                "the DUT asked for no preview of a call that permitted one, though its PICS says \
                 it does",
            ));
        };
        caller.evidence.push(note(preview.time, preview.describe()));
        let answered = preview.time + HELD_RESPONSE;
        if let Some(early) = listener_before(&mut caller, harness, stream_id, answered)?
            && early < answered
        {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            return Err(caller.fail(format!(
                "declared a Listener for the caller's sound {:.0} ms before the caller answered \
                 its CALL_PREVIEW, where §4.8 binds after that SUCCESS",
                milliseconds(answered - early)
            )));
        }
        let bound = caller.wait_for_listener(harness, stream_id, true)?;
        end_either(&mut caller, harness, &rung)?;
        if bound.is_none() {
            return Err(caller.inconclusive(format!(
                "the DUT did not declare Listener Ready for the caller's sound within {} s of \
                 the preview",
                BINDING_WAIT / SECOND
            )));
        }
        caller.peer.policy.delay.clear();
        if let Some(sound) = caller.peer.policy.streams.streams.audio.as_mut() {
            sound.format = EIGHT_CHANNELS;
        }
        let second = caller.call(harness, 0x5302, ring_flags::PREVIEW_OK)?;
        let deadline = second.ringing.time + 4 * SECOND;
        let asked = caller.wait_for(harness, deadline, PREVIEW, second.call_id)?;
        end_either(&mut caller, harness, &second)?;
        if let Some(asked) = asked {
            caller.evidence.push(note(asked.time, asked.describe()));
            return Err(caller.fail(
                "asked to preview a call whose eight-channel sound its inputs do not take, \
                 where §4.8 asks only for formats they accept",
            ));
        }
        caller.pass(
            "bound its input only after the caller's SUCCESS to CALL_PREVIEW, and asked no \
             preview of sound it cannot take",
        )
    })())
}

pub(super) fn person_answers(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x5501, 0)?;
        let target = rung.ringing.header.controller_entity_id;
        caller
            .peer
            .keep_alive(harness, rung.call_id, target, rung.ringing.source);
        caller.run(harness, rung.ringing.time + PERSON_WATCH)?;
        caller.peer.stop_keep_alive();
        let alone = caller
            .peer
            .commands(CallMessageType::ACCEPT, rung.call_id)
            .first()
            .map(|frame| frame.time);
        if let Some(time) = alone {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.fail(format!(
                "answered the call alone {:.0} ms after CALL_RINGING, though a person answers \
                 tslan-cert's calls, as its PICS says",
                milliseconds(time - rung.ringing.time)
            )));
        }
        caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        caller.pass(format!(
            "rang without answering for {} s, then sent CALL_ACCEPT once the operator answered",
            PERSON_WATCH / SECOND
        ))
    })())
}

pub(super) fn busy_or_ringing(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x5601, 0)?;
        caller.accept(harness, &rung)?;
        let target = rung.ringing.header.controller_entity_id;
        caller
            .peer
            .keep_alive(harness, rung.call_id, target, rung.ringing.source);
        caller.run_for(harness, RING_GAP_PER_CONTROLLER + 100 * MILLISECOND)?;
        let second_id = call_id(harness.now(), 0x5602);
        let command = caller
            .ring_command(second_id, 0)
            .from_controller(SECOND_CALLER);
        let Some(response) = caller.peer.request(harness, &command)? else {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.inconclusive("the DUT did not answer the second call's CALL_RING"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        let status = response.status();
        let verdict = if status == CallStatus::NO_RESOURCES.0 {
            Ok("refused a second call during a call with NO_RESOURCES".to_owned())
        } else if status == CallStatus::SUCCESS.0 {
            let deadline = harness.now() + QUIET_WATCH;
            let answer = |frame: &CallFrame| {
                frame.is_command()
                    && frame.call_id == second_id
                    && matches!(
                        frame.message,
                        CallMessageType::RINGING | CallMessageType::BUSY
                    )
            };
            let found = match caller.peer.log.iter().find(|frame| answer(frame)) {
                Some(frame) => Some(frame.clone()),
                None => {
                    let mut found = None;
                    caller
                        .peer
                        .run_until(harness, deadline, &mut |event| match event {
                            CallEvent::Command(frame) if answer(frame) => {
                                found = Some(frame.clone());
                                Control::Stop
                            }
                            _ => Control::Continue,
                        })?;
                    found
                }
            };
            match found {
                Some(frame) => {
                    caller.evidence.push(note(frame.time, frame.describe()));
                    Ok(format!(
                        "took a second call during a call and sent {} for it",
                        message_name(frame.message)
                    ))
                }
                None => Err(
                    "took a second call's CALL_RING during a call and sent neither CALL_RINGING \
                     nor CALL_BUSY within 3 s, where §3.7 has CALL_BUSY when it refuses for \
                     being in a call"
                        .to_owned(),
                ),
            }
        } else {
            Err(format!(
                "answered a second call's CALL_RING during a call with {}, where §3.7 has it \
                 ring or send CALL_BUSY",
                status_name(status)
            ))
        };
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        if status == CallStatus::SUCCESS.0 {
            let message = if caller
                .peer
                .commands(CallMessageType::ACCEPT, second_id)
                .is_empty()
            {
                CallMessageType::CANCEL
            } else {
                CallMessageType::HANG_UP
            };
            let end_second = Command {
                call_id: second_id,
                controller: Some(SECOND_CALLER),
                ..rung.command(message)
            };
            caller.peer.request(harness, &end_second)?;
        }
        match verdict {
            Ok(summary) => caller.pass(summary),
            Err(summary) => Err(caller.fail(summary)),
        }
    })())
}

pub(super) fn declined(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x5603, 0)?;
        if !harness.ask_operator(OperatorTask::DeclineCall) {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            return Err(caller.inconclusive(
                "the test needs the operator to decline a call on the DUT, and there is no \
                 operator",
            ));
        }
        let asked = harness.now();
        caller
            .evidence
            .push(note(asked, "asks the operator to decline the call"));
        caller.run(harness, asked + ACT_WAIT)?;
        let Some(ended) = ending_since(&caller.peer.log, rung.call_id, asked) else {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            return Err(caller.fail(format!(
                "sent nothing within {} s of the operator declining the call, where §3.7 has \
                 CALL_DECLINE",
                ACT_WAIT / SECOND
            )));
        };
        caller.evidence.push(note(ended.time, ended.describe()));
        if ended.message != CallMessageType::DECLINE {
            return Err(caller.fail(format!(
                "refused the call with {}, where §3.7 has CALL_DECLINE",
                message_name(ended.message)
            )));
        }
        caller.pass("sent CALL_DECLINE when the operator declined the call")
    })())
}

pub(super) fn callee_hangs_up(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x5801, 0)?;
        caller.accept(harness, &rung)?;
        if !harness.ask_operator(OperatorTask::EndCall) {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.inconclusive(
                "the test needs the operator to hang up a call on the DUT, and there is no \
                 operator",
            ));
        }
        let asked = harness.now();
        caller
            .evidence
            .push(note(asked, "asks the operator to hang up the call"));
        caller.run(harness, asked + ACT_WAIT)?;
        let Some(ended) = ending_since(&caller.peer.log, rung.call_id, asked) else {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.fail(format!(
                "sent nothing within {} s of the operator hanging up, where §3.7 has \
                 CALL_HANG_UP",
                ACT_WAIT / SECOND
            )));
        };
        caller.evidence.push(note(ended.time, ended.describe()));
        if ended.message != CallMessageType::HANG_UP {
            return Err(caller.fail(format!(
                "ended the answered call with {}, where §3.7 has CALL_HANG_UP",
                message_name(ended.message)
            )));
        }
        caller.pass("sent CALL_HANG_UP when the operator hung up the call")
    })())
}
