//! AV Calling Profile 1.0: the call protocol (§3) and the procedure of a
//! call (§4), as the DUT's call entity and call application answer a
//! caller, and as the DUT places calls.
//!
//! Most tests are the caller. They probe and ring the DUT's call entity,
//! answer the DUT's application as a caller would, or refuse it, or fall
//! silent, and judge what the DUT sends. The stream tests run a stream
//! neighbor beside the caller on the same port: it advertises the sound
//! the caller states, listens to the outputs the DUT states, and sees
//! the DUT's Listener declarations.
//!
//! A DUT that answers tslan-cert's calls without a person answers them
//! alone. For one that does not, the tests that need an answered call ask
//! the operator to answer it ([`OPERATOR_TESTS`]), and wait as long as a
//! call may ring.
//!
//! The tests of the DUT as a caller (`caller_checks`) are the callee: a
//! call entity named tslan-cert in ADP, which answers the DUT's probe
//! and ring, and a call application of its own that rings, previews,
//! answers and ends the call. The operator places, ends and declines
//! the calls on the DUT ([`ACTION_TESTS`]).

mod callee_checks;
mod caller_checks;
mod stream_checks;

use atdecc::acmp::AcmpMessageType;
use atdecc::call::{CallMessageType, CallStatus, CallStream, CallStreams};
use atdecc::stream_format::{Cvf, FormatKind};
use atdecc::{AemStatus, DescriptorType, EntityCapabilities, EntityId, StreamFormat};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError, Entity};
use tslan_cert_engine::calling::StreamSide;
use tslan_cert_engine::calling::{
    ALIVE_EVERY, CALLER, CallEvent, CallFrame, CallPeer, Command, MJPEG_720P, PREVIEW, RETRY_AFTER,
    RING_GAP_PER_CONTROLLER, SECOND_CALLER, SILENCE, SOUND_CLASS_A, SOUND_CLASS_B, SideStreams,
    TESTER_ENTITY, TESTER_VERSION, TRIES, UNANSWERED, UNREACHABLE, accept_flags, advertise_entity,
    call_id, discover, message_name, probe_flags, read_name, ring_data, ring_flags, status_name,
    stream_classes,
};
use tslan_cert_engine::calling_streams::{add_call_streams, carries_picture};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::pics::SrClass;
use tslan_cert_engine::srp::{
    AafHeader, ListenerState, StreamFrame, TalkerDeclaration, avtp_stream_id, class_domain,
};
use tslan_cert_engine::voice_streams::{carries_sound, listen_to_output, stop_listening};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, OperatorTask, Outcome, SECOND,
    milliseconds,
};

use crate::voice::{Stop, find_entity, finish, note};
use crate::{Observes, Pics, Role, TestCase, Untested, UntestedRequirement};

/// The AV Calling requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "CALL-08",
        how: Untested::NotTestable(
            "a person mutes the DUT's microphone and turns off its camera, at the DUT; \
             tslan-cert cannot",
        ),
    },
    UntestedRequirement {
        requirement: "CALL-30",
        how: Untested::NotTestable(
            "the indication shows to a person at the DUT, and an operator could not tell that \
             it showed before the DUT answered CALL_PREVIEW",
        ),
    },
    UntestedRequirement {
        requirement: "CALL-33",
        how: Untested::Declared(
            "that the other side's camera is off shows on the DUT's display, not on the wire",
        ),
    },
    UntestedRequirement {
        requirement: "CALL-47",
        how: Untested::Declared(
            "the list of people to call shows on the DUT's screen, not on the wire",
        ),
    },
    UntestedRequirement {
        requirement: "CALL-49",
        how: Untested::Declared(
            "the tester cannot give the DUT a name that is not valid; CALL-36.1 checks the name \
             it sends",
        ),
    },
];

pub static TESTS: [TestCase; 62] = [
    TestCase {
        id: "CALL-01.1",
        requirement: "CALL-01",
        title: "Call streams exist",
        purpose: "Makes a call the DUT answers and reads the outputs it states in CALL_ACCEPT; \
            checks that its STREAM_OUTPUT descriptors exist, the sound one offering AAF and \
            the picture one CVF, that a STREAM_INPUT takes 2-channel AAF at 48 kHz, and, for \
            a DUT that sends or shows pictures, that a STREAM_INPUT takes MJPEG.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: callees,
        ports: 1,
        run: call_streams_exist,
    },
    TestCase {
        id: "CALL-02.1",
        requirement: "CALL-02",
        title: "Call streams in Class B",
        purpose: "Learns the DUT's call outputs from a call, listens to them, makes a call \
            whose caller states Class B, and checks that the DUT advertises each call output \
            with Class B's priority while the call lasts.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: call_stream_callees,
        ports: 1,
        run: call_streams_class_b,
    },
    TestCase {
        id: "CALL-03.1",
        requirement: "CALL-03",
        title: "Call sound is 2-channel AAF at 48 kHz",
        purpose: "Learns the DUT's call sound output from a call, listens to it, makes a \
            second call, and checks that every frame of call sound in it is AAF at 48 kHz in \
            2 channels. The Basic Audio Profile's own tests check the rest of that profile; \
            the maximum transit time needs the DUT's presentation times on the tester's \
            gPTP time, which this test does not take.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: call_stream_callees,
        ports: 1,
        run: call_sound_format,
    },
    TestCase {
        id: "CALL-06.1",
        requirement: "CALL-06",
        title: "Callee reads path_latency first",
        purpose: "Calls the DUT from an entity whose model gives the path_latency of its sound \
            and pictures, under an entity_model_id the DUT has not seen; starts the streams 1 s \
            after the DUT binds to them, and checks that it read the AUDIO_CLUSTERs and the \
            VIDEO_CLUSTER before the presentation time of each stream's first frame. When the \
            DUT presents them is not checked: that shows only at its speaker and display.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: call_stream_callees,
        ports: 1,
        run: stream_checks::callee_reads_latency,
    },
    TestCase {
        id: "CALL-06.2",
        requirement: "CALL-06",
        title: "Caller reads path_latency first",
        purpose: "Has the operator place a call to the tester, answers it from an entity whose \
            model gives the path_latency of its sound and pictures, under an entity_model_id \
            the DUT has not seen, and checks what the DUT read of it as CALL-06.1 does.",
        observes: Observes::Wire,
        duration_seconds: 9,
        applies: stream_callers,
        ports: 1,
        run: caller_checks::caller_reads_latency,
    },
    TestCase {
        id: "CALL-09.1",
        requirement: "CALL-09",
        title: "Every call protocol version from 1",
        purpose: "Sends CALL_PROBE in protocol version 1, in version 255 and in the tester's \
            version, the last two with fields the DUT cannot know, and checks that each is \
            answered SUCCESS.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: call_entities,
        ports: 1,
        run: versions,
    },
    TestCase {
        id: "CALL-10.1",
        requirement: "CALL-10",
        title: "Commands sent again after 0.5 s",
        purpose: "Rings the DUT and leaves its CALL_RINGING unanswered, and checks that the DUT \
            sends it three times in all, about 0.5 s apart, and no more.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: callees,
        ports: 1,
        run: retries,
    },
    TestCase {
        id: "CALL-11.1",
        requirement: "CALL-11",
        title: "Streams stated in CALL_ACCEPT",
        purpose: "Rings the DUT and, once it answers, checks that its CALL_ACCEPT states its \
            streams: an entity, and its sound output.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: version_3_callees,
        ports: 1,
        run: accept_streams,
    },
    TestCase {
        id: "CALL-12.1",
        requirement: "CALL-12",
        title: "Later commands to the caller",
        purpose: "Rings the DUT from a controller whose entity ID no MAC address gives, and \
            checks that every later command of the DUT's in the call is addressed to that \
            controller, at the MAC address the ring came from.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: callees,
        ports: 1,
        run: addressing,
    },
    TestCase {
        id: "CALL-13.1",
        requirement: "CALL-13",
        title: "CALL_ALIVE every 2 s, 10 s silence",
        purpose: "Rings the DUT and keeps the call alive for 7 s, checking that the DUT sends \
            CALL_ALIVE every 2 s; then falls silent and checks that the DUT has left the call \
            12 s after it last heard from the tester.",
        observes: Observes::Wire,
        duration_seconds: 25,
        applies: callees,
        ports: 1,
        run: keep_alive_and_silence,
    },
    TestCase {
        id: "CALL-40.1",
        requirement: "CALL-40",
        title: "A refused call ends",
        purpose: "Rings the DUT three times: refuses its CALL_RINGING in the first call, its \
            CALL_ALIVE in the second and, once it answers, its CALL_ACCEPT in the third; checks \
            that the DUT sends nothing more in a call after the refusal.",
        observes: Observes::Wire,
        duration_seconds: 22,
        applies: callees,
        ports: 1,
        run: refusals,
    },
    TestCase {
        id: "CALL-15.1",
        requirement: "CALL-15",
        title: "Call outputs silent outside a call",
        purpose: "Learns the DUT's call outputs from a call and listens to them before ringing \
            again: checks that they carry sound and pictures only between the DUT's \
            CALL_ACCEPT and 25 ms after the tester's CALL_HANG_UP. Inconclusive when the call \
            sound is silent in the call too.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: call_stream_callees,
        ports: 1,
        run: silent_outside_calls,
    },
    TestCase {
        id: "CALL-16.1",
        requirement: "CALL-16",
        title: "Unknown calls cancelled",
        purpose: "Sends the DUT's call application CALL_ALIVE, CALL_RINGING and CALL_ACCEPT for \
            calls it does not have, and checks that it answers each SUCCESS and then sends \
            CALL_CANCEL for that call.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: callees,
        ports: 1,
        run: unknown_calls,
    },
    TestCase {
        id: "CALL-17.1",
        requirement: "CALL-17",
        title: "Binds only its own inputs in a call",
        purpose: "Advertises the sound stream the caller states and makes a call the DUT \
            answers: checks that the DUT declares Listener Ready for that stream, sends no \
            CONNECT_RX to bind another entity's input, and withdraws its Listener declaration \
            within 3 s of the call's end.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: call_stream_callees,
        ports: 1,
        run: binds_own_inputs,
    },
    TestCase {
        id: "CALL-18.1",
        requirement: "CALL-18",
        title: "No pictures in a sound-only call",
        purpose: "Rings the DUT with AUDIO_ONLY, and checks that its CALL_ACCEPT states no \
            picture output.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: version_3_picture_callees,
        ports: 1,
        run: sound_alone,
    },
    TestCase {
        id: "CALL-19.1",
        requirement: "CALL-19",
        title: "AUTO_ANSWERED set",
        purpose: "Rings the DUT, which answers tslan-cert's calls without a person, and checks \
            that its CALL_ACCEPT sets AUTO_ANSWERED.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: auto_answering,
        ports: 1,
        run: auto_answered,
    },
    TestCase {
        id: "CALL-20.1",
        requirement: "CALL-20",
        title: "Caller's format and class used",
        purpose: "Rings the DUT once with sound in Class B and, if it sets CLASS_A, once in \
            Class A, and checks that its CALL_ACCEPT states its own outputs in the caller's \
            format and class, or falls back to the shared Class B format. The class of sound \
            comes from its samples per frame, and pictures match in MJPEG of the same size or \
            in H.264.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: version_3_callees,
        ports: 1,
        run: matching_formats,
    },
    TestCase {
        id: "CALL-21.1",
        requirement: "CALL-21",
        title: "Probes only vendor unique entities",
        purpose: "Advertises two entities of the tester's for 12 s, one that sets \
            VENDOR_UNIQUE_SUPPORTED and one that does not, and checks that the DUT sends \
            CALL_PROBE to neither but the first. It is inconclusive if the DUT probes neither, \
            and does not judge when the DUT probes again, which depends on whether it shows its \
            list of people to call.",
        observes: Observes::Wire,
        duration_seconds: 13,
        applies: callees,
        ports: 1,
        run: probes_vendor_unique_only,
    },
    TestCase {
        id: "CALL-22.1",
        requirement: "CALL-22",
        title: "VENDOR_UNIQUE_SUPPORTED in ADP",
        purpose: "Sends ENTITY_DISCOVER and checks that the DUT's ENTITY_AVAILABLE sets the \
            VENDOR_UNIQUE_SUPPORTED entity capability.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: call_entities,
        ports: 1,
        run: vendor_unique_capability,
    },
    TestCase {
        id: "CALL-23.1",
        requirement: "CALL-23",
        title: "CALL_PROBE answered with flags, name",
        purpose: "Sends CALL_PROBE and checks that the DUT answers SUCCESS with its flags, \
            TAKES_CALLS set if it is a call endpoint, and a name field. CALL-36.1 judges the \
            name and CALL-48.1 the other flags.",
        observes: Observes::Wire,
        duration_seconds: 1,
        applies: call_entities,
        ports: 1,
        run: probe,
    },
    TestCase {
        id: "CALL-24.1",
        requirement: "CALL-24",
        title: "CALL_RING answered, the call rings",
        purpose: "Sends CALL_RING once, and checks that the DUT answers SUCCESS within 0.5 s, \
            before a caller would send it again, and that its call application then sends \
            CALL_RINGING within 20 s.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: callees,
        ports: 1,
        run: ring_answered,
    },
    TestCase {
        id: "CALL-25.1",
        requirement: "CALL-25",
        title: "A repeated ring does not ring again",
        purpose: "Rings the DUT, then sends the same CALL_RING 1 s later, and checks that the \
            DUT answers it SUCCESS and does not send CALL_RINGING again.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: callees,
        ports: 1,
        run: repeated_ring,
    },
    TestCase {
        id: "CALL-26.1",
        requirement: "CALL-26",
        title: "Limits on new rings",
        purpose: "Rings the DUT six times in 2.6 s from two controllers, and checks that it \
            takes a new ring only 2 s after the same controller's last and 1 s after any, and \
            answers NO_RESOURCES otherwise.",
        observes: Observes::Wire,
        duration_seconds: 9,
        applies: call_entities,
        ports: 1,
        run: ring_limits,
    },
    TestCase {
        id: "CALL-27.1",
        requirement: "CALL-27",
        title: "PREVIEW in CALL_PROBE response",
        purpose: "Sends CALL_PROBE and checks that the DUT, whose PICS says it supports call \
            preview, sets PREVIEW in its answer.",
        observes: Observes::Wire,
        duration_seconds: 1,
        applies: preview_entities,
        ports: 1,
        run: preview_flag,
    },
    TestCase {
        id: "CALL-28.1",
        requirement: "CALL-28",
        title: "CALL_PREVIEW only when permitted",
        purpose: "Rings the DUT with PREVIEW_OK and checks that any CALL_PREVIEW comes after it \
            has the caller's streams and before CALL_ACCEPT; then rings it without PREVIEW_OK \
            and checks that it sends no CALL_PREVIEW.",
        observes: Observes::Wire,
        duration_seconds: 14,
        applies: preview_callees,
        ports: 1,
        run: preview_permission,
    },
    TestCase {
        id: "CALL-31.1",
        requirement: "CALL-31",
        title: "Callee silent during a preview",
        purpose: "Learns the DUT's call outputs from a call and listens to them, rings with \
            PREVIEW_OK, and checks that the DUT sends no sound or pictures for 1 s of the \
            preview it asks for; then checks that its call sound carries sound in an \
            answered call, so that the silence means something. Whether it keeps its inputs \
            when it answers needs a person to answer.",
        observes: Observes::WireAndManagement,
        duration_seconds: 14,
        applies: previewing_stream_callees,
        ports: 1,
        run: silent_during_preview,
    },
    TestCase {
        id: "CALL-04.1",
        requirement: "CALL-04",
        title: "Call pictures with an IDR each second",
        purpose: "Rings the DUT stating H.264 pictures, learns its call outputs and listens to \
            them, then makes a second call and, if the DUT states H.264 pictures in it, \
            captures 2.2 s of them and checks, as BV-08.1 does, that parameter sets come \
            before every IDR picture and an IDR picture comes at least once a second.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: h264_picture_callees,
        ports: 1,
        run: callee_checks::call_pictures_idr,
    },
    TestCase {
        id: "CALL-14.2",
        requirement: "CALL-14",
        title: "Caller's 20 s and 30 s timers",
        purpose: "Has the operator place two calls to the tester. It sends no CALL_RINGING in \
            the first, and a late one after 22 s, and checks that the DUT sends no CALL_ALIVE \
            after it. It rings in the second and keeps it alive, and checks that the DUT sends \
            CALL_CANCEL 28 s to 32 s after CALL_RINGING.",
        observes: Observes::Wire,
        duration_seconds: 62,
        applies: callers,
        ports: 1,
        run: caller_checks::caller_timers,
    },
    TestCase {
        id: "CALL-29.1",
        requirement: "CALL-29",
        title: "CALL_PREVIEW answered as permitted",
        purpose: "Has the operator place a call that allows a preview, if the DUT permits \
            previews, and one that does not; sends CALL_PREVIEW in each and checks that the \
            DUT answers SUCCESS where its ring set PREVIEW_OK and NOT_SUPPORTED where not.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: preview_callers,
        ports: 1,
        run: caller_checks::preview_answers,
    },
    TestCase {
        id: "CALL-32.1",
        requirement: "CALL-32",
        title: "Same samples on both sound channels",
        purpose: "Learns the DUT's call outputs from a call and listens to them, makes a second \
            call, and checks that every frame of call sound in it carries the same samples on \
            each channel. Inconclusive when the call sound is silent.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: one_microphone_callees,
        ports: 1,
        run: callee_checks::channels_alike,
    },
    TestCase {
        id: "CALL-34.1",
        requirement: "CALL-34",
        title: "Responses repeat the command",
        purpose: "Sends CALL_PROBE in versions 1, 255 and 3, and CALL_RING, and checks that each \
            response repeats the command's message_type and call_id and carries the protocol \
            version the DUT's PICS states.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: call_entities,
        ports: 1,
        run: callee_checks::response_fields,
    },
    TestCase {
        id: "CALL-35.1",
        requirement: "CALL-35",
        title: "Unknown and bad messages refused",
        purpose: "Sends a message_type the profile does not define, CALL_PROBE in version 0, \
            and CALL_RING with a short name, a name of 65 octets, one that is not UTF-8 and one \
            with a control character; checks that the first is answered NOT_IMPLEMENTED and the \
            others BAD_ARGUMENTS, each with the common fields alone.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: call_entities,
        ports: 1,
        run: callee_checks::bad_commands,
    },
    TestCase {
        id: "CALL-36.1",
        requirement: "CALL-36",
        title: "Valid name in CALL_PROBE response",
        purpose: "Sends CALL_PROBE and checks that the name in the DUT's answer is at most 64 \
            octets of UTF-8 with no control characters, as long as its length octet says.",
        observes: Observes::Wire,
        duration_seconds: 1,
        applies: call_entities,
        ports: 1,
        run: callee_checks::probe_name,
    },
    TestCase {
        id: "CALL-36.2",
        requirement: "CALL-36",
        title: "Valid name in CALL_RING",
        purpose: "Has the operator place a call to the tester, and checks that the name in the \
            DUT's CALL_RING is at most 64 octets of UTF-8 with no control characters.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: callers,
        ports: 1,
        run: caller_checks::ring_name,
    },
    TestCase {
        id: "CALL-37.1",
        requirement: "CALL-37",
        title: "Controller refuses probe and ring",
        purpose: "Learns the DUT's call application controller from the CALL_RINGING of a \
            call, then sends CALL_PROBE and CALL_RING to that controller, and checks that the \
            DUT answers both NOT_IMPLEMENTED. Inconclusive when the controller is the call \
            entity.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: separate_controller_callees,
        ports: 1,
        run: callee_checks::controller_refuses,
    },
    TestCase {
        id: "CALL-38.1",
        requirement: "CALL-38",
        title: "A new call_id for each call",
        purpose: "Has the operator place two calls to the tester, declining each, and checks \
            that their CALL_RINGs carry two different call_ids, neither of them 0.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: callers,
        ports: 1,
        run: caller_checks::new_call_ids,
    },
    TestCase {
        id: "CALL-39.1",
        requirement: "CALL-39",
        title: "Silent abandon before CALL_RINGING",
        purpose: "Has the operator place a call to the tester, sends no CALL_RINGING, has the \
            operator end the call, and checks that the DUT sends nothing more in it for 5 s.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: callers,
        ports: 1,
        run: caller_checks::silent_abandon,
    },
    TestCase {
        id: "CALL-40.2",
        requirement: "CALL-40",
        title: "An unanswered call ends",
        purpose: "Rings the DUT twice: leaves every command of the first call unanswered, and \
            the CALL_ACCEPT of the second, once the DUT answers; checks that the DUT sends \
            nothing more in a call but CALL_CANCEL or CALL_HANG_UP once its third copy has gone \
            unanswered.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: callees,
        ports: 1,
        run: callee_checks::unanswered_commands,
    },
    TestCase {
        id: "CALL-40.3",
        requirement: "CALL-40",
        title: "Caller ends a refused CALL_RING",
        purpose: "Has the operator place two calls to the tester: refuses the first CALL_RING \
            with NO_RESOURCES and leaves the second unanswered; then sends a late CALL_RINGING \
            in each, and checks that the DUT sends no CALL_ALIVE after it.",
        observes: Observes::Wire,
        duration_seconds: 14,
        applies: callers,
        ports: 1,
        run: caller_checks::ring_refusals,
    },
    TestCase {
        id: "CALL-41.1",
        requirement: "CALL-41",
        title: "Undefined accept and class bits zero",
        purpose: "Makes a call the DUT answers, and checks that its CALL_ACCEPT sets no bit of \
            accept_flags or stream_classes that the profile does not define.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: version_3_callees,
        ports: 1,
        run: callee_checks::callee_reserved_bits,
    },
    TestCase {
        id: "CALL-41.2",
        requirement: "CALL-41",
        title: "Undefined ring and class bits zero",
        purpose: "Has the operator place a call to the tester, and checks that the DUT's \
            CALL_RING and its response to CALL_RINGING set no bit of ring_flags or \
            stream_classes that the profile does not define.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: version_3_callers,
        ports: 1,
        run: caller_checks::caller_reserved_bits,
    },
    TestCase {
        id: "CALL-42.1",
        requirement: "CALL-42",
        title: "AUDIO_ONLY in a sound-only ring",
        purpose: "Has the operator place a call with sound only to the tester, and checks that \
            the DUT's CALL_RING sets AUDIO_ONLY.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: version_3_callers,
        ports: 1,
        run: caller_checks::audio_only_flag,
    },
    TestCase {
        id: "CALL-43.1",
        requirement: "CALL-43",
        title: "Answers alone after the caller's streams",
        purpose: "Rings the DUT, which answers tslan-cert's calls without a person, holds back \
            its response to CALL_RINGING for 300 ms, and checks that the DUT sent CALL_RINGING \
            first and sends CALL_ACCEPT only after that response.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: auto_answering,
        ports: 1,
        run: callee_checks::accept_after_streams,
    },
    TestCase {
        id: "CALL-44.1",
        requirement: "CALL-44",
        title: "Callee's class bits agree",
        purpose: "Rings the DUT with sound in Class B and, if it sets CLASS_A, in Class A, and \
            checks that each CALL_ACCEPT has stream_classes, its sound bit set where its sound \
            format has the samples per frame of Class A and clear where of Class B.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: version_3_callees,
        ports: 1,
        run: callee_checks::callee_class_bits,
    },
    TestCase {
        id: "CALL-44.2",
        requirement: "CALL-44",
        title: "Caller's class bits agree",
        purpose: "Has the operator place a call to the tester, and checks that the DUT's \
            response to CALL_RINGING has stream_classes, its sound bit in agreement with the \
            samples per frame of the sound format it states.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: version_3_callers,
        ports: 1,
        run: caller_checks::caller_class_bits,
    },
    TestCase {
        id: "CALL-45.1",
        requirement: "CALL-45",
        title: "Class A only when the callee offers it",
        purpose: "Answers the DUT's CALL_PROBE with CLASS_A clear, has the operator place a call \
            to the tester, and checks that the DUT's response to CALL_RINGING states its sound \
            with the samples per frame of Class B and its pictures in Class B.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: version_3_callers,
        ports: 1,
        run: caller_checks::caller_class_choice,
    },
    TestCase {
        id: "CALL-46.1",
        requirement: "CALL-46",
        title: "Callee binds after the caller's SUCCESS",
        purpose: "Rings the DUT stating 8-channel sound it cannot take, holds back the response \
            to its CALL_ACCEPT for 300 ms, and checks that the DUT, which states another \
            format, declares no Listener for the caller's sound stream before that response, \
            and declares Listener Ready after it.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: version_3_stream_callees,
        ports: 1,
        run: callee_checks::binds_after_accept,
    },
    TestCase {
        id: "CALL-46.2",
        requirement: "CALL-46",
        title: "Caller's output follows CALL_ACCEPT",
        purpose: "Answers the DUT's CALL_PROBE with CLASS_A set, has the operator place a call \
            to the tester and, if the DUT states Class A sound, answers it stating Class B; \
            reads the DUT's sound output with GET_STREAM_FORMAT as soon as it answers \
            CALL_ACCEPT, and checks that it is in that Class B format.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: class_a_callers,
        ports: 1,
        run: caller_checks::caller_follows_accept,
    },
    TestCase {
        id: "CALL-48.1",
        requirement: "CALL-48",
        title: "CALL_PROBE flags as the PICS says",
        purpose: "Sends CALL_PROBE and checks that the DUT's PICTURES, AUTO_ANSWER and CLASS_A \
            flags are as its PICS states, and that it sets no flag the profile does not define.",
        observes: Observes::Wire,
        duration_seconds: 1,
        applies: version_3_entities,
        ports: 1,
        run: callee_checks::probe_flags_match,
    },
    TestCase {
        id: "CALL-50.1",
        requirement: "CALL-50",
        title: "PREVIEW_OK when a preview is allowed",
        purpose: "Has the operator place a call to the tester that allows a preview, and checks \
            that the DUT's CALL_RING sets PREVIEW_OK.",
        observes: Observes::Wire,
        duration_seconds: 3,
        applies: permitting_callers,
        ports: 1,
        run: caller_checks::preview_ok_flag,
    },
    TestCase {
        id: "CALL-51.1",
        requirement: "CALL-51",
        title: "Rings on when a preview is refused",
        purpose: "Rings the DUT twice with PREVIEW_OK: leaves its CALL_PREVIEW unanswered in \
            the first and refuses it with NOT_SUPPORTED in the second, and checks that the DUT \
            sends no CALL_ACCEPT while CALL_PREVIEW waits, and goes on with CALL_ALIVE and no \
            CALL_CANCEL, CALL_DECLINE or CALL_HANG_UP for 5 s after.",
        observes: Observes::Wire,
        duration_seconds: 16,
        applies: previewing_callees,
        ports: 1,
        run: callee_checks::rings_after_refused_preview,
    },
    TestCase {
        id: "CALL-52.1",
        requirement: "CALL-52",
        title: "Unknown CALL_PREVIEW cancelled",
        purpose: "Learns the DUT's call application controller from a call, sends it \
            CALL_PREVIEW for a call it does not have, and checks that it answers NOT_SUPPORTED \
            and then sends CALL_CANCEL for that call.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: preview_callers,
        ports: 1,
        run: callee_checks::unknown_preview,
    },
    TestCase {
        id: "CALL-52.2",
        requirement: "CALL-52",
        title: "Caller's CALL_PREVIEW answers",
        purpose: "Has the operator place a call that allows a preview to the tester; sends \
            CALL_PREVIEW twice and checks the answers agree, answers the call and checks a \
            third is answered SUCCESS, ends the call and checks a fourth is answered \
            NOT_SUPPORTED and followed by CALL_CANCEL.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: preview_callers,
        ports: 1,
        run: caller_checks::caller_preview_repeats,
    },
    TestCase {
        id: "CALL-53.1",
        requirement: "CALL-53",
        title: "Preview binds after the caller's SUCCESS",
        purpose: "Rings the DUT with PREVIEW_OK and holds back its response to the DUT's \
            CALL_PREVIEW for 300 ms: checks that the DUT declares no Listener for the caller's \
            sound stream before it, and Listener Ready after. Then states 8-channel sound the \
            DUT cannot take, and checks that the DUT asks for no preview within 4 s.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: previewing_stream_callees,
        ports: 1,
        run: callee_checks::binds_after_preview,
    },
    TestCase {
        id: "CALL-54.1",
        requirement: "CALL-54",
        title: "Previewed caller keeps its formats",
        purpose: "Answers the DUT's CALL_PROBE with CLASS_A set, has the operator place a call \
            with pictures that allows a preview, previews it and, if the DUT states Class A sound, answers \
            stating Class B: checks with GET_STREAM_FORMAT that the DUT's sound output keeps \
            its format, and that the DUT declares Listener Ready for the tester's sound \
            stream. Whether it removes the indication needs a person at the DUT.",
        observes: Observes::WireAndManagement,
        duration_seconds: 8,
        applies: permitting_stream_callers,
        ports: 1,
        run: caller_checks::previewed_caller_keeps_formats,
    },
    TestCase {
        id: "CALL-55.1",
        requirement: "CALL-55",
        title: "Answers when the person answers",
        purpose: "Rings the DUT, which a person answers, and checks that it sends CALL_RINGING \
            and no CALL_ACCEPT for 5 s; then asks the operator to answer, and checks that the \
            DUT sends CALL_ACCEPT.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: person_callees,
        ports: 1,
        run: callee_checks::person_answers,
    },
    TestCase {
        id: "CALL-56.1",
        requirement: "CALL-56",
        title: "Busy or ringing during a call",
        purpose: "Makes a call the DUT answers, then rings it from a second caller, and checks \
            that the DUT refuses the ring with NO_RESOURCES, or takes it and sends CALL_BUSY or \
            CALL_RINGING within 3 s.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: callees,
        ports: 1,
        run: callee_checks::busy_or_ringing,
    },
    TestCase {
        id: "CALL-56.2",
        requirement: "CALL-56",
        title: "CALL_DECLINE when declined",
        purpose: "Rings the DUT, which a person answers, asks the operator to decline the call, \
            and checks that the DUT sends CALL_DECLINE.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: person_callees,
        ports: 1,
        run: callee_checks::declined,
    },
    TestCase {
        id: "CALL-57.1",
        requirement: "CALL-57",
        title: "CALL_CANCEL after CALL_RINGING",
        purpose: "Has the operator place a call to the tester, sends CALL_RINGING, has the \
            operator end the call before it is answered, and checks that the DUT sends \
            CALL_CANCEL.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: callers,
        ports: 1,
        run: caller_checks::cancel_after_ringing,
    },
    TestCase {
        id: "CALL-58.1",
        requirement: "CALL-58",
        title: "Callee sends CALL_HANG_UP",
        purpose: "Makes a call the DUT answers, has the operator end it on the DUT, and checks \
            that the DUT sends CALL_HANG_UP.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: callees,
        ports: 1,
        run: callee_checks::callee_hangs_up,
    },
    TestCase {
        id: "CALL-58.2",
        requirement: "CALL-58",
        title: "Caller sends CALL_HANG_UP",
        purpose: "Has the operator place a call to the tester, answers it, has the operator end \
            it on the DUT, and checks that the DUT sends CALL_HANG_UP.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: callers,
        ports: 1,
        run: caller_checks::caller_hangs_up,
    },
    TestCase {
        id: "CALL-59.1",
        requirement: "CALL-59",
        title: "Calls in Class A",
        purpose: "Checks that the DUT sets CLASS_A in its CALL_PROBE response, calls it twice \
            with sound and pictures in Class A, and checks that CALL_ACCEPT states both in \
            Class A with no fallback, that the DUT advertises its call outputs with Class A's \
            priority, and that it declares Listener Ready for the tester's Class A streams.",
        observes: Observes::WireAndManagement,
        duration_seconds: 12,
        applies: class_a_callees,
        ports: 1,
        run: stream_checks::class_a_call,
    },
];

/// A test for call entities.
pub fn call_entities(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::CallEntity)).then_some("the DUT is not a call entity")
}

/// A test for call endpoints that take calls through their call entity.
pub fn callees(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::CallEndpoint) {
        return Some("the DUT is not a call endpoint");
    }
    call_entities(pics)
}

/// A test for callees of protocol version 3.
pub fn version_3_callees(pics: &Pics) -> Option<&'static str> {
    callees(pics).or_else(|| {
        (pics.calling.protocol_version < 3)
            .then_some("the DUT speaks call protocol version 2, without the proposals of version 3")
    })
}

/// A test for callees that answer tslan-cert's calls without a person.
pub fn auto_answering(pics: &Pics) -> Option<&'static str> {
    version_3_callees(pics).or_else(|| {
        (!pics.calling.answers_alone())
            .then_some("the DUT does not answer tslan-cert's calls without a person")
    })
}

/// A test for callees whose calls from tslan-cert a person answers.
pub fn person_callees(pics: &Pics) -> Option<&'static str> {
    callees(pics).or_else(|| {
        pics.calling
            .answers_alone()
            .then_some("the DUT answers tslan-cert's calls without a person")
    })
}

/// A test for callees of protocol version 3 that send or show pictures.
pub fn version_3_picture_callees(pics: &Pics) -> Option<&'static str> {
    version_3_callees(pics)
        .or_else(|| (!pics.calling.pictures).then_some("the DUT takes calls with sound alone"))
}

/// A test for callees whose streams the tester can have them send.
pub fn call_stream_callees(pics: &Pics) -> Option<&'static str> {
    callees(pics).or_else(|| {
        pics.streams.statically_provisioned.then_some(
            "the DUT's streams are statically provisioned, so the tester cannot listen to its \
             call outputs",
        )
    })
}

/// The same, for those that ask to preview tslan-cert's calls.
pub fn previewing_stream_callees(pics: &Pics) -> Option<&'static str> {
    call_stream_callees(pics)
        .or_else(|| preview_callees(pics))
        .or_else(|| {
            (!pics.calling.previews_tester)
                .then_some("the DUT does not ask to preview tslan-cert's calls")
        })
}

/// A test for call entities that support call preview.
pub fn preview_entities(pics: &Pics) -> Option<&'static str> {
    call_entities(pics).or_else(|| {
        (pics.calling.protocol_version < 3 || !pics.calling.preview)
            .then_some("the DUT does not support call preview")
    })
}

/// A test for callees that support call preview.
pub fn preview_callees(pics: &Pics) -> Option<&'static str> {
    version_3_callees(pics)
        .or_else(|| (!pics.calling.preview).then_some("the DUT does not support call preview"))
}

/// The same, for those that ask to preview tslan-cert's calls.
pub fn previewing_callees(pics: &Pics) -> Option<&'static str> {
    preview_callees(pics).or_else(|| {
        (!pics.calling.previews_tester)
            .then_some("the DUT does not ask to preview tslan-cert's calls")
    })
}

/// A test for call entities of protocol version 3.
pub fn version_3_entities(pics: &Pics) -> Option<&'static str> {
    call_entities(pics).or_else(|| {
        (pics.calling.protocol_version < 3)
            .then_some("the DUT speaks call protocol version 2, without the proposals of version 3")
    })
}

/// A test for callees whose stream the tester can listen to, with one
/// microphone.
pub fn one_microphone_callees(pics: &Pics) -> Option<&'static str> {
    call_stream_callees(pics).or_else(|| {
        (!pics.calling.one_microphone).then_some("the DUT does not send sound from one microphone")
    })
}

/// A test for callees whose streams the tester can listen to, that send
/// pictures in H.264.
pub fn h264_picture_callees(pics: &Pics) -> Option<&'static str> {
    call_stream_callees(pics)
        .or_else(|| (!pics.calling.pictures).then_some("the DUT takes calls with sound alone"))
        .or_else(|| (!pics.video.h264).then_some("the DUT does not send pictures in H.264"))
}

/// A test for callees of protocol version 3 whose streams the tester can
/// see.
pub fn version_3_stream_callees(pics: &Pics) -> Option<&'static str> {
    call_stream_callees(pics).or_else(|| version_3_callees(pics))
}

/// A test for callees of protocol version 3 that claim Class A for their
/// call streams, and whose streams the tester can have them send.
pub fn class_a_callees(pics: &Pics) -> Option<&'static str> {
    version_3_stream_callees(pics).or_else(|| {
        (!pics.calling.class_a).then_some("the DUT does not support Class A for its call streams")
    })
}

/// A test for callees whose call application has a controller of its
/// own.
pub fn separate_controller_callees(pics: &Pics) -> Option<&'static str> {
    callees(pics).or_else(|| {
        (!pics.calling.separate_controller).then_some(
            "the DUT's call application uses its call entity's ID, so it has no controller of \
             its own to address",
        )
    })
}

/// A test for call endpoints that place calls.
pub fn callers(pics: &Pics) -> Option<&'static str> {
    callees(pics).or_else(|| {
        (!pics.calling.places_calls).then_some("the DUT takes calls but does not place them")
    })
}

/// A test for callers whose inputs the tester can see bound.
pub fn stream_callers(pics: &Pics) -> Option<&'static str> {
    callers(pics).or_else(|| call_stream_callees(pics))
}

/// A test for callers of protocol version 3.
pub fn version_3_callers(pics: &Pics) -> Option<&'static str> {
    callers(pics).or_else(|| version_3_callees(pics))
}

/// A test for callers that support call preview.
pub fn preview_callers(pics: &Pics) -> Option<&'static str> {
    callers(pics).or_else(|| preview_callees(pics))
}

/// A test for callers that permit a preview of their calls.
pub fn permitting_callers(pics: &Pics) -> Option<&'static str> {
    preview_callers(pics).or_else(|| {
        (!pics.calling.permits_preview).then_some("the DUT permits no preview of its calls")
    })
}

/// A test for callers of protocol version 3 that may choose Class A, so
/// that a callee can state another class.
pub fn class_a_callers(pics: &Pics) -> Option<&'static str> {
    version_3_callers(pics).or_else(|| {
        (!pics.calling.class_a).then_some(
            "the DUT sends no call stream in Class A, so a callee cannot state another class",
        )
    })
}

/// A test for callers that permit a preview, may choose Class A, and
/// whose inputs the tester can see bound.
pub fn permitting_stream_callers(pics: &Pics) -> Option<&'static str> {
    permitting_callers(pics)
        .or_else(|| class_a_callers(pics))
        .or_else(|| call_stream_callees(pics))
}

/// The name tslan-cert's calls carry.
const CALLER_NAME: &str = "tslan-cert";

/// How long a callee that answers without a person has to answer.
const ACCEPT_WAIT: Nanos = 10 * SECOND;

/// The tests that need an answered call, for which the operator answers
/// on a DUT that does not answer tslan-cert's calls alone.
pub const OPERATOR_TESTS: &[&str] = &[
    "CALL-01.1",
    "CALL-02.1",
    "CALL-03.1",
    "CALL-04.1",
    "CALL-06.1",
    "CALL-11.1",
    "CALL-15.1",
    "CALL-17.1",
    "CALL-18.1",
    "CALL-20.1",
    "CALL-31.1",
    "CALL-32.1",
    "CALL-40.1",
    "CALL-40.2",
    "CALL-41.1",
    "CALL-44.1",
    "CALL-46.1",
    "CALL-56.1",
    "CALL-59.1",
];

/// The tests of a DUT that a person answers, which ask the operator to
/// answer; they do not apply to one that answers alone.
pub const PERSON_TESTS: &[&str] = &["CALL-55.1"];

/// The tests that have the operator place, end or decline calls on the
/// DUT, whether a person answers it or not.
pub const ACTION_TESTS: &[&str] = &[
    "CALL-06.2",
    "CALL-14.2",
    "CALL-29.1",
    "CALL-36.2",
    "CALL-38.1",
    "CALL-39.1",
    "CALL-40.3",
    "CALL-41.2",
    "CALL-42.1",
    "CALL-44.2",
    "CALL-45.1",
    "CALL-46.2",
    "CALL-50.1",
    "CALL-52.2",
    "CALL-54.1",
    "CALL-56.2",
    "CALL-57.1",
    "CALL-58.1",
    "CALL-58.2",
];

/// Whether `test` needs the operator to answer its calls on the DUT.
pub fn needs_operator(test: &str, pics: &Pics) -> bool {
    !pics.calling.answers_alone()
        && (OPERATOR_TESTS.contains(&test) || PERSON_TESTS.contains(&test))
}

/// Whether `test` needs the operator to place, end or decline calls on
/// the DUT.
pub fn needs_action(test: &str) -> bool {
    ACTION_TESTS.contains(&test)
}

/// A call the DUT took, and its first CALL_RINGING.
struct Rung {
    call_id: u64,
    ringing: CallFrame,
}

impl Rung {
    /// `message` for the call, to the DUT's call application.
    fn command(&self, message: CallMessageType) -> Command {
        Command {
            target: self.ringing.header.controller_entity_id,
            destination: self.ringing.source,
            controller: None,
            message,
            version: TESTER_VERSION,
            call_id: self.call_id,
            data: Vec::new(),
            tries: TRIES,
        }
    }
}

/// The tester's side of a call test: a caller on port 0.
struct Caller {
    entity: Entity,
    peer: CallPeer,
    evidence: Vec<Evidence>,
    /// A person answers the DUT's calls, so the operator is asked to.
    person_answers: bool,
}

impl Caller {
    fn find(harness: &mut dyn Harness, pics: &Pics) -> Result<Self, Stop> {
        let entity = find_entity(harness)?;
        Ok(Self {
            entity,
            peer: CallPeer::new(0, CALLER),
            evidence: vec![note(harness.now(), format!("call entity: {entity}"))],
            person_answers: !pics.calling.answers_alone(),
        })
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

    /// Sends CALL_PROBE in `version`, with `extra` after the common
    /// fields.
    fn probe(
        &mut self,
        harness: &mut dyn Harness,
        version: u16,
        extra: &[u8],
    ) -> Result<Option<CallFrame>, Stop> {
        let command = Command::to_entity(&self.entity, CallMessageType::PROBE, 0)
            .with_version(version)
            .with_data(extra.to_vec());
        Ok(self.peer.request(harness, &command)?)
    }

    /// CALL_RING for `call_id` with `flags`.
    fn ring_command(&self, call_id: u64, flags: u8) -> Command {
        Command::to_entity(&self.entity, CallMessageType::RING, call_id)
            .with_data(ring_data(CALLER_NAME, Some(flags)))
    }

    /// Rings the DUT, waiting out its limits on ringing once.
    fn ring(&mut self, harness: &mut dyn Harness, call_id: u64, flags: u8) -> Result<(), Stop> {
        let command = self.ring_command(call_id, flags);
        for attempt in 0..2 {
            let Some(response) = self.peer.request(harness, &command)? else {
                return Err(
                    self.inconclusive("the DUT did not answer CALL_RING, so no call could be made")
                );
            };
            if response.status() == CallStatus::NO_RESOURCES.0 && attempt == 0 {
                let deadline = harness.now() + RING_GAP_PER_CONTROLLER + 100 * MILLISECOND;
                self.run(harness, deadline)?;
                continue;
            }
            if response.status() != CallStatus::SUCCESS.0 {
                return Err(self.inconclusive(format!(
                    "the DUT answered CALL_RING with {}, so no call could be made",
                    status_name(response.status())
                )));
            }
            self.evidence.push(note(
                response.time,
                format!("CALL_RING for call {call_id:016x} answered SUCCESS"),
            ));
            return Ok(());
        }
        Err(self.inconclusive("the DUT answered CALL_RING with NO_RESOURCES twice, 2 s apart"))
    }

    /// Runs until the DUT sends `message` for the call, or `deadline`.
    fn wait_for(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        message: CallMessageType,
        call_id: u64,
    ) -> Result<Option<CallFrame>, Stop> {
        if let Some(frame) = self.peer.commands(message, call_id).first() {
            return Ok(Some((*frame).clone()));
        }
        let mut found = None;
        self.peer
            .run_until(harness, deadline, &mut |event| match event {
                CallEvent::Command(frame) if frame.is(message, call_id) => {
                    found = Some(frame.clone());
                    Control::Stop
                }
                _ => Control::Continue,
            })?;
        Ok(found)
    }

    /// Rings the DUT with `flags` and waits for its CALL_RINGING.
    fn call(&mut self, harness: &mut dyn Harness, salt: u64, flags: u8) -> Result<Rung, Stop> {
        let call_id = call_id(harness.now(), salt);
        self.ring(harness, call_id, flags)?;
        let deadline = harness.now() + UNREACHABLE;
        let Some(ringing) = self.wait_for(harness, deadline, CallMessageType::RINGING, call_id)?
        else {
            return Err(
                self.inconclusive("the DUT took the ring but sent no CALL_RINGING within 20 s")
            );
        };
        self.evidence.push(note(ringing.time, ringing.describe()));
        Ok(Rung { call_id, ringing })
    }

    /// The DUT's CALL_ACCEPT for the call, and the streams it states. A
    /// DUT that answers alone has [`ACCEPT_WAIT`]; for one that does not,
    /// the operator is asked to answer, and the caller keeps the call
    /// alive while it may ring.
    fn accept(
        &mut self,
        harness: &mut dyn Harness,
        rung: &Rung,
    ) -> Result<(CallFrame, Option<SideStreams>), Stop> {
        let wait = if self.person_answers {
            if !harness.ask_operator(OperatorTask::AnswerCall) {
                return Err(self.inconclusive(
                    "a person answers the DUT's calls, as its PICS says, and there is no \
                     operator to answer this one",
                ));
            }
            self.evidence
                .push(note(harness.now(), "asks the operator to answer the call"));
            let target = rung.ringing.header.controller_entity_id;
            self.peer
                .keep_alive(harness, rung.call_id, target, rung.ringing.source);
            UNANSWERED
        } else {
            ACCEPT_WAIT
        };
        let deadline = harness.now() + wait;
        let accept = self.wait_for(harness, deadline, CallMessageType::ACCEPT, rung.call_id);
        self.peer.stop_keep_alive();
        let Some(accept) = accept? else {
            return Err(self.inconclusive(if self.person_answers {
                format!(
                    "the call was not answered within {} s of asking the operator",
                    wait / SECOND
                )
            } else {
                format!(
                    "the DUT did not answer the call within {} s, though its PICS says it \
                     answers tslan-cert's calls without a person",
                    wait / SECOND
                )
            }));
        };
        self.evidence.push(note(accept.time, accept.describe()));
        let streams = SideStreams::decode(&accept.data);
        Ok((accept, streams))
    }

    /// Ends a call with CALL_CANCEL or CALL_HANG_UP, as a caller does.
    fn end(
        &mut self,
        harness: &mut dyn Harness,
        rung: &Rung,
        message: CallMessageType,
    ) -> Result<(), Stop> {
        self.peer.fall_silent();
        self.peer.policy.answer = true;
        self.peer.request(harness, &rung.command(message))?;
        Ok(())
    }
}

/// What is wrong with the common fields of a response, if anything: they
/// repeat the command's `message_type` and `call_id`, and carry the
/// DUT's own protocol version, `version`.
pub fn common_problem(
    response: &CallFrame,
    message: CallMessageType,
    call_id: u64,
    version: u16,
) -> Option<String> {
    if response.message != message {
        return Some(format!(
            "answered {} with the message type of {}",
            message_name(message),
            message_name(response.message)
        ));
    }
    if response.call_id != call_id {
        return Some(format!(
            "answered {} for call {call_id:016x} as call {:016x}",
            message_name(message),
            response.call_id
        ));
    }
    if response.version != version {
        return Some(format!(
            "answered {} in protocol version {}, where its own is {version}",
            message_name(message),
            response.version
        ));
    }
    None
}

fn versions(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let unknown = [0xa5; 6];
        let checks: [(u16, &[u8], &str); 3] = [
            (1, &[], "version 1"),
            (
                0x00ff,
                &unknown,
                "version 255, with 6 octets it cannot know",
            ),
            (
                TESTER_VERSION,
                &unknown,
                "version 3, with 6 octets after its fields",
            ),
        ];
        for (version, extra, what) in checks {
            let Some(response) = caller.probe(harness, version, extra)? else {
                return Err(caller.fail(format!("the DUT did not answer CALL_PROBE in {what}")));
            };
            caller.evidence.push(note(
                response.time,
                format!("CALL_PROBE in {what}: {}", response.describe()),
            ));
            if response.status() != CallStatus::SUCCESS.0 {
                return Err(caller.fail(format!(
                    "the DUT answered CALL_PROBE in {what} with {}, where §3.2 has it accept \
                     any version from 1",
                    status_name(response.status())
                )));
            }
        }
        caller.pass("took versions 1, 3 and 255 and their unknown fields")
    })())
}

/// The times of the copies of one command, and why they break §3.2, if
/// they do: three in all, each 0.4 s to 1 s after the last.
pub fn retry_problem(times: &[Nanos]) -> Option<String> {
    const SOONEST: Nanos = 400 * MILLISECOND;
    const LATEST: Nanos = SECOND;
    if times.len() != TRIES as usize {
        return Some(format!(
            "sent the unanswered command {} times, where §3.2 has it sent three times in all",
            times.len()
        ));
    }
    times.windows(2).find_map(|pair| {
        let gap = pair[1] - pair[0];
        (!(SOONEST..=LATEST).contains(&gap)).then(|| {
            format!(
                "sent the unanswered command again after {:.0} ms, where §3.2 gives 0.5 s",
                milliseconds(gap)
            )
        })
    })
}

fn retries(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 4 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        caller.peer.policy.answer = false;
        let rung = caller.call(harness, 0x0010, 0)?;
        let deadline = rung.ringing.time + WATCH;
        caller.run(harness, deadline)?;
        let times: Vec<Nanos> = caller
            .peer
            .commands(CallMessageType::RINGING, rung.call_id)
            .iter()
            .map(|frame| frame.time)
            .collect();
        for time in &times {
            caller
                .evidence
                .push(note(*time, "CALL_RINGING, unanswered"));
        }
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        if let Some(problem) = retry_problem(&times) {
            return Err(caller.fail(format!("the DUT {problem}")));
        }
        caller.pass(format!(
            "sent the unanswered CALL_RINGING three times, {:.0} and {:.0} ms apart",
            milliseconds(times[1] - times[0]),
            milliseconds(times[2] - times[1])
        ))
    })())
}

/// What is wrong with the streams a CALL_ACCEPT states, if anything.
pub fn accept_streams_problem(streams: Option<&SideStreams>) -> Option<String> {
    let Some(side) = streams else {
        return Some("sent CALL_ACCEPT without its streams".to_owned());
    };
    if side.streams.entity.0 == 0 {
        return Some("stated its streams in CALL_ACCEPT under entity ID 0".to_owned());
    }
    if side.streams.audio.is_none() {
        return Some("stated no sound output in CALL_ACCEPT".to_owned());
    }
    None
}

fn accept_streams(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x0011, 0)?;
        let (_, streams) = caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        if let Some(problem) = accept_streams_problem(streams.as_ref()) {
            return Err(caller.fail(format!("the DUT {problem}")));
        }
        let Some(side) = streams else {
            return Err(caller.fail("the DUT sent CALL_ACCEPT without its streams"));
        };
        let sound = side.streams.audio.map_or(0, |stream| stream.output);
        caller.pass(format!(
            "stated entity {:016x}, sound output {sound}{}",
            side.streams.entity.0,
            side.streams
                .video
                .map(|stream| format!(", picture output {}", stream.output))
                .unwrap_or_default()
        ))
    })())
}

fn addressing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 3 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x0012, 0)?;
        let deadline = rung.ringing.time + WATCH;
        caller.run(harness, deadline)?;
        let tester = harness.mac(0);
        let commands: Vec<CallFrame> = caller
            .peer
            .log
            .iter()
            .filter(|frame| frame.is_command() && frame.call_id == rung.call_id)
            .cloned()
            .collect();
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        for command in &commands {
            if command.header.target_entity_id != CALLER {
                caller.evidence.push(note(command.time, command.describe()));
                return Err(caller.fail(format!(
                    "the DUT addressed {} to entity {:016x}, not to the caller's controller \
                     {:016x}",
                    message_name(command.message),
                    command.header.target_entity_id.0,
                    CALLER.0
                )));
            }
            if command.destination != tester {
                caller.evidence.push(note(command.time, command.describe()));
                return Err(caller.fail(format!(
                    "the DUT sent {} to {}, not to {tester}, where the ring came from",
                    message_name(command.message),
                    command.destination
                )));
            }
        }
        caller.pass(format!(
            "addressed all {} of its commands in the call to the caller's controller",
            commands.len()
        ))
    })())
}

/// The times of the distinct commands among copies sent again: the
/// first of each sequence ID.
fn distinct(frames: &[&CallFrame]) -> Vec<Nanos> {
    let mut seen = Vec::new();
    let mut times = Vec::new();
    for frame in frames {
        if !seen.contains(&frame.header.sequence_id) {
            seen.push(frame.header.sequence_id);
            times.push(frame.time);
        }
    }
    times
}

/// Why CALL_ALIVE times break §3.7, if they do: the first within 2.5 s
/// of CALL_RINGING, and each 1.5 s to 2.5 s after the last.
pub fn alive_problem(ringing: Nanos, alives: &[Nanos]) -> Option<String> {
    const SOONEST: Nanos = 1_500 * MILLISECOND;
    const LATEST: Nanos = 2_500 * MILLISECOND;
    let Some(first) = alives.first() else {
        return Some("sent no CALL_ALIVE while the call rang".to_owned());
    };
    if *first - ringing > LATEST {
        return Some(format!(
            "sent its first CALL_ALIVE {:.0} ms after CALL_RINGING, where §3.7 gives 2 s",
            milliseconds(*first - ringing)
        ));
    }
    alives.windows(2).find_map(|pair| {
        let gap = pair[1] - pair[0];
        (!(SOONEST..=LATEST).contains(&gap)).then(|| {
            format!(
                "sent CALL_ALIVE {:.0} ms after the last, where §3.7 gives 2 s",
                milliseconds(gap)
            )
        })
    })
}

fn keep_alive_and_silence(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const ALIVE_WATCH: Nanos = 7 * SECOND;
    const GRACE: Nanos = 2 * SECOND;
    const AFTER: Nanos = 4 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x0013, 0)?;
        let (target, destination) = (
            rung.ringing.header.controller_entity_id,
            rung.ringing.source,
        );
        caller
            .peer
            .keep_alive(harness, rung.call_id, target, destination);
        caller.run(harness, rung.ringing.time + ALIVE_WATCH)?;
        let alives = distinct(&caller.peer.commands(CallMessageType::ALIVE, rung.call_id));
        if let Some(problem) = alive_problem(rung.ringing.time, &alives) {
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            return Err(caller.fail(format!("the DUT {problem}")));
        }
        caller.evidence.push(note(
            harness.now(),
            format!(
                "{} CALL_ALIVE, 2 s apart, while the call went on",
                alives.len()
            ),
        ));
        caller.peer.fall_silent();
        caller.peer.policy.answer = false;
        let Some(silent_from) = caller.peer.last_sent(rung.call_id) else {
            return Err(caller.inconclusive("the tester sent nothing in the call"));
        };
        caller
            .evidence
            .push(note(silent_from, "the tester falls silent"));
        let ended_by = silent_from + SILENCE + GRACE;
        caller.run(harness, ended_by + AFTER)?;
        let late: Option<CallFrame> = caller
            .peer
            .log
            .iter()
            .find(|frame| frame.call_id == rung.call_id && frame.time > ended_by)
            .cloned();
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        if let Some(frame) = late {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail(format!(
                "the DUT sent {} {:.1} s after it last heard from the tester, where §4.1 ends \
                 the call after 10 s of silence",
                message_name(frame.message),
                (frame.time - silent_from) as f64 / SECOND as f64
            )));
        }
        caller.pass(format!(
            "sent CALL_ALIVE every {:.1} s or so, and left the call within 12 s of silence",
            ALIVE_EVERY as f64 / SECOND as f64
        ))
    })())
}

/// The first of the DUT's commands in a call sent more than `grace`
/// after `refused`, if any.
fn after_refusal(caller: &Caller, call_id: u64, refused: Nanos) -> Option<CallFrame> {
    const GRACE: Nanos = 500 * MILLISECOND;
    caller
        .peer
        .log
        .iter()
        .find(|frame| {
            frame.is_command()
                && frame.call_id == call_id
                && frame.time > refused + GRACE
                && frame.message != CallMessageType::CANCEL
                && frame.message != CallMessageType::HANG_UP
        })
        .cloned()
}

fn refusals(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 4 * SECOND;
    let refusal = CallStatus::NOT_IMPLEMENTED.0;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        // The first call: CALL_RINGING refused.
        caller.peer.policy.ringing = refusal;
        let first = caller.call(harness, 0x0014, 0)?;
        caller.evidence.push(note(
            first.ringing.time,
            format!("CALL_RINGING refused with {}", status_name(refusal)),
        ));
        caller.run(harness, first.ringing.time + WATCH)?;
        let late = after_refusal(&caller, first.call_id, first.ringing.time);
        caller.end(harness, &first, CallMessageType::CANCEL)?;
        if let Some(frame) = late {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail(format!(
                "the DUT sent {} after its CALL_RINGING was refused, where §4.1 has it end the \
                 call",
                message_name(frame.message)
            )));
        }
        // The second call: CALL_ALIVE refused.
        caller.peer.policy.ringing = CallStatus::SUCCESS.0;
        caller.peer.policy.alive = refusal;
        let second = caller.call(harness, 0x0015, 0)?;
        let deadline = second.ringing.time + 2 * ALIVE_EVERY;
        let Some(alive) =
            caller.wait_for(harness, deadline, CallMessageType::ALIVE, second.call_id)?
        else {
            caller.end(harness, &second, CallMessageType::CANCEL)?;
            return Err(caller.inconclusive(
                "the DUT sent no CALL_ALIVE in the second call, so none could be refused",
            ));
        };
        caller.evidence.push(note(
            alive.time,
            format!("CALL_ALIVE refused with {}", status_name(refusal)),
        ));
        caller.run(harness, alive.time + WATCH)?;
        let late = after_refusal(&caller, second.call_id, alive.time);
        caller.end(harness, &second, CallMessageType::HANG_UP)?;
        if let Some(frame) = late {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail(format!(
                "the DUT sent {} after its CALL_ALIVE was refused, where §4.1 has it treat the \
                 call as lost",
                message_name(frame.message)
            )));
        }
        // The third call: CALL_ACCEPT refused.
        caller.peer.policy.alive = CallStatus::SUCCESS.0;
        caller.peer.policy.accept = refusal;
        let third = caller.call(harness, 0x0017, 0)?;
        let (accept, _) = caller.accept(harness, &third)?;
        caller.evidence.push(note(
            accept.time,
            format!("CALL_ACCEPT refused with {}", status_name(refusal)),
        ));
        caller.run(harness, accept.time + WATCH)?;
        let late = after_refusal(&caller, third.call_id, accept.time);
        caller.end(harness, &third, CallMessageType::HANG_UP)?;
        if let Some(frame) = late {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail(format!(
                "the DUT sent {} after its CALL_ACCEPT was refused, where §4.1 has it treat the \
                 call as lost",
                message_name(frame.message)
            )));
        }
        caller.pass(
            "ended the call when its CALL_RINGING, its CALL_ALIVE or its CALL_ACCEPT was refused",
        )
    })())
}

fn unknown_calls(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const CANCEL_WAIT: Nanos = 2 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        // A call first, to learn the call application's controller.
        let rung = caller.call(harness, 0x0016, 0)?;
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        let streams = caller.peer.policy.streams.encode();
        let messages = [
            (CallMessageType::ALIVE, Vec::new()),
            (CallMessageType::RINGING, Vec::new()),
            (CallMessageType::ACCEPT, streams),
        ];
        for (salt, (message, data)) in (0x0160..).zip(messages) {
            let unknown = call_id(harness.now(), salt);
            let command = Command {
                call_id: unknown,
                data,
                ..rung.command(message)
            };
            let name = message_name(message);
            let Some(response) = caller.peer.request(harness, &command)? else {
                return Err(caller.fail(format!(
                    "the DUT did not answer {name} for a call it does not have"
                )));
            };
            caller.evidence.push(note(
                response.time,
                format!(
                    "{name} for unknown call {unknown:016x}: {}",
                    response.describe()
                ),
            ));
            if response.status() != CallStatus::SUCCESS.0 {
                return Err(caller.fail(format!(
                    "the DUT answered {name} for a call it does not have with {}, where §3.7 \
                     gives SUCCESS",
                    status_name(response.status())
                )));
            }
            let deadline = harness.now() + CANCEL_WAIT;
            let Some(cancel) =
                caller.wait_for(harness, deadline, CallMessageType::CANCEL, unknown)?
            else {
                return Err(caller.fail(format!(
                    "the DUT sent no CALL_CANCEL within {} s of {name} for a call it does not \
                     have",
                    CANCEL_WAIT / SECOND
                )));
            };
            caller.evidence.push(note(cancel.time, cancel.describe()));
        }
        caller.pass("answered CALL_ALIVE, CALL_RINGING and CALL_ACCEPT for unknown calls SUCCESS, then cancelled them")
    })())
}

fn sound_alone(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        caller.peer.policy.streams.streams.video = None;
        let rung = caller.call(harness, 0x0018, ring_flags::AUDIO_ONLY)?;
        let (_, streams) = caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(side) = streams else {
            return Err(caller.inconclusive("the DUT's CALL_ACCEPT carries no streams to check"));
        };
        if let Some(picture) = side.streams.video {
            return Err(caller.fail(format!(
                "the DUT stated picture output {} in a call with sound alone",
                picture.output
            )));
        }
        caller.pass("stated no picture output in a call rung with AUDIO_ONLY")
    })())
}

fn auto_answered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x0019, 0)?;
        let (_, streams) = caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(flags) = streams.and_then(|side| side.accept_flags) else {
            return Err(caller.fail(
                "the DUT answered without a person, but its CALL_ACCEPT has no accept_flags",
            ));
        };
        if flags & accept_flags::AUTO_ANSWERED == 0 {
            return Err(caller.fail(
                "the DUT answered without a person, but left AUTO_ANSWERED clear in CALL_ACCEPT",
            ));
        }
        caller.pass("set AUTO_ANSWERED in the CALL_ACCEPT it sent without a person")
    })())
}

/// The sizes of an MJPEG picture format, if it is one.
fn mjpeg_size(stream: CallStream) -> Option<(u16, u16)> {
    match stream.format.kind() {
        FormatKind::Cvf(Cvf::Mjpeg(picture)) => Some((picture.width, picture.height)),
        _ => None,
    }
}

/// Whether a side's sound is in Class A, from the samples per frame of
/// its format (§4.6).
pub fn sound_in_class_a(side: &SideStreams) -> bool {
    side.streams.audio.is_some_and(|stream| {
        matches!(stream.format.kind(), FormatKind::Aaf(_)) && !stream.format.is_class_b()
    })
}

/// Whether two picture formats are the same: MJPEG of the same size, or
/// H.264.
fn same_pictures(theirs: CallStream, ours: CallStream) -> bool {
    match (theirs.format.kind(), ours.format.kind()) {
        (FormatKind::Cvf(Cvf::H264), FormatKind::Cvf(Cvf::H264)) => true,
        _ => mjpeg_size(theirs).is_some() && mjpeg_size(theirs) == mjpeg_size(ours),
    }
}

/// What is wrong with the callee's streams, given the caller's, if
/// anything (§4.6). `class_a` is whether the callee set CLASS_A. The
/// class of each side's sound comes from its samples per frame.
pub fn matching_problem(
    caller: &SideStreams,
    callee: &SideStreams,
    class_a: bool,
) -> Option<String> {
    let callee_classes = callee.stream_classes.unwrap_or(0);
    let callee_sound_a = sound_in_class_a(callee);
    let caller_sound_a = sound_in_class_a(caller);
    if callee_sound_a && !class_a {
        return Some("stated its sound in Class A without setting CLASS_A".to_owned());
    }
    if let (Some(theirs), Some(ours)) = (callee.streams.audio, caller.streams.audio) {
        let same = theirs.format == ours.format;
        let fallback = theirs.format == SOUND_CLASS_B;
        if !same && !fallback {
            return Some(format!(
                "stated its sound as {:016x}{}, neither the caller's {:016x}{} nor the shared \
                 Class B format",
                theirs.format.0,
                if callee_sound_a { " in Class A" } else { "" },
                ours.format.0,
                if caller_sound_a { " in Class A" } else { "" },
            ));
        }
        if !caller_sound_a && callee_sound_a {
            return Some("stated its sound in Class A, where the caller chose Class B".to_owned());
        }
    }
    if let (Some(theirs), Some(ours)) = (callee.streams.video, caller.streams.video) {
        let caller_classes = caller.stream_classes.unwrap_or(0);
        let picture_a = |classes: u8| classes & stream_classes::PICTURE_CLASS_A != 0;
        let same =
            same_pictures(theirs, ours) && picture_a(callee_classes) == picture_a(caller_classes);
        let fallback = mjpeg_size(theirs)
            == mjpeg_size(CallStream {
                output: 0,
                format: MJPEG_720P,
            })
            && !picture_a(callee_classes);
        if !same && !fallback {
            return Some(format!(
                "stated its pictures as {:016x}, neither the caller's format and class nor MJPEG \
                 at 720p in Class B",
                theirs.format.0
            ));
        }
    }
    None
}

fn matching_formats(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let class_a = match caller.probe(harness, TESTER_VERSION, &[])? {
            Some(response) if response.status() == CallStatus::SUCCESS.0 => response
                .data
                .first()
                .is_some_and(|flags| flags & probe_flags::CLASS_A != 0),
            _ => false,
        };
        let picture = pics.calling.pictures.then_some(CallStream {
            output: 1,
            format: MJPEG_720P,
        });
        let mut choices = vec![(SOUND_CLASS_B, 0, "Class B")];
        if class_a {
            choices.push((SOUND_CLASS_A, stream_classes::SOUND_CLASS_A, "Class A"));
        }
        for (salt, (sound, classes, name)) in (0x0200..).zip(choices) {
            let ours = SideStreams {
                streams: CallStreams {
                    entity: TESTER_ENTITY,
                    video: picture,
                    audio: Some(CallStream {
                        output: 0,
                        format: sound,
                    }),
                },
                stream_classes: Some(classes),
                accept_flags: None,
            };
            caller.peer.policy.streams = ours;
            let rung = caller.call(harness, salt, 0)?;
            let (_, streams) = caller.accept(harness, &rung)?;
            caller.end(harness, &rung, CallMessageType::HANG_UP)?;
            let Some(theirs) = streams else {
                return Err(
                    caller.inconclusive("the DUT's CALL_ACCEPT carries no streams to check")
                );
            };
            if let Some(problem) = matching_problem(&ours, &theirs, class_a) {
                return Err(caller.fail(format!(
                    "in a call whose caller chose {name}, the DUT {problem}"
                )));
            }
            caller.evidence.push(note(
                harness.now(),
                format!("the caller chose {name}; the DUT's streams match"),
            ));
        }
        caller.pass(if class_a {
            "used the caller's format and class in Class B and in Class A"
        } else {
            "used the caller's format and class in Class B"
        })
    })())
}

/// The entity of the tester's that CALL-21.1 advertises with
/// VENDOR_UNIQUE_SUPPORTED.
pub const PROBED_ENTITY: EntityId = EntityId(0x0274_736c_ca11_00a1);

/// The entity of the tester's that CALL-21.1 advertises without it.
pub const UNPROBED_ENTITY: EntityId = EntityId(0x0274_736c_ca11_00b0);

fn probes_vendor_unique_only(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 12 * SECOND;
    const ADVERTISE_EVERY: Nanos = 2 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let end = harness.now() + WATCH;
        let mut index = 0;
        while harness.now() < end {
            for (entity, capabilities) in [
                (
                    PROBED_ENTITY,
                    EntityCapabilities::AEM_SUPPORTED | EntityCapabilities::VENDOR_UNIQUE_SUPPORTED,
                ),
                (UNPROBED_ENTITY, EntityCapabilities::AEM_SUPPORTED),
            ] {
                advertise_entity(harness, 0, entity, capabilities, index)?;
            }
            index += 1;
            let next = (harness.now() + ADVERTISE_EVERY).min(end);
            caller.run(harness, next)?;
        }
        let probes: Vec<CallFrame> = caller
            .peer
            .log
            .iter()
            .filter(|frame| frame.is_command() && frame.message == CallMessageType::PROBE)
            .cloned()
            .collect();
        for probe in &probes {
            caller.evidence.push(note(probe.time, probe.describe()));
        }
        if probes
            .iter()
            .any(|probe| probe.header.target_entity_id == UNPROBED_ENTITY)
        {
            return Err(caller.fail(
                "the DUT sent CALL_PROBE to an entity that leaves VENDOR_UNIQUE_SUPPORTED clear",
            ));
        }
        if !probes
            .iter()
            .any(|probe| probe.header.target_entity_id == PROBED_ENTITY)
        {
            return Err(caller.inconclusive(
                "the DUT probed neither of the tester's entities, so whom it probes could not be \
                 seen",
            ));
        }
        caller.pass("probed the entity that sets VENDOR_UNIQUE_SUPPORTED, and not the other")
    })())
}

fn vendor_unique_capability(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const WAIT: Nanos = 2 * SECOND;
    finish((|| {
        let caller = Caller::find(harness, pics)?;
        let advertisements = discover(harness, 0, WAIT)?;
        let Some(advertisement) = advertisements
            .iter()
            .find(|advertisement| advertisement.entity_id == caller.entity.id)
        else {
            return Err(caller.inconclusive(format!(
                "the DUT's entity sent no ENTITY_AVAILABLE within {} s of ENTITY_DISCOVER",
                WAIT / SECOND
            )));
        };
        let mut evidence = caller.evidence.clone();
        evidence.push(note(
            advertisement.time,
            format!(
                "ENTITY_AVAILABLE, entity_capabilities {:#010x}",
                advertisement.capabilities.bits()
            ),
        ));
        if !advertisement
            .capabilities
            .contains(EntityCapabilities::VENDOR_UNIQUE_SUPPORTED)
        {
            return Ok(Outcome::fail(
                "the DUT's ADP advertisement leaves VENDOR_UNIQUE_SUPPORTED clear",
                evidence,
            ));
        }
        Ok(Outcome::pass(
            "sets VENDOR_UNIQUE_SUPPORTED in its ADP advertisement",
            evidence,
        ))
    })())
}

/// What is wrong with a CALL_PROBE answer's fields, if anything: its
/// flags, TAKES_CALLS set when the DUT takes calls, and a name field as
/// long as its length octet says. CALL-36.1 judges the name.
pub fn probe_problem(data: &[u8], takes_calls: bool) -> Option<String> {
    let Some((&flags, rest)) = data.split_first() else {
        return Some("answered CALL_PROBE with no flags".to_owned());
    };
    if takes_calls && flags & probe_flags::TAKES_CALLS == 0 {
        return Some("left TAKES_CALLS clear in CALL_PROBE, though it takes calls".to_owned());
    }
    let Some((&length, name)) = rest.split_first() else {
        return Some("answered CALL_PROBE with no name after its flags".to_owned());
    };
    if name.len() < usize::from(length) {
        return Some(format!(
            "answered CALL_PROBE with a name of {} octets, where its length octet says {length}",
            name.len()
        ));
    }
    None
}

/// The most octets a name may have (§3.2).
const NAME_MOST: usize = 64;

/// What is wrong with the name at the start of `data`, if anything
/// (§3.2): one octet of length, then that many octets of UTF-8, at most
/// 64, with no control characters.
pub fn name_problem(data: &[u8]) -> Option<String> {
    let Some((&length, rest)) = data.split_first() else {
        return Some("sent no name".to_owned());
    };
    let length = usize::from(length);
    if length > NAME_MOST {
        return Some(format!("sent a name of {length} octets, over {NAME_MOST}"));
    }
    let Some(octets) = rest.get(..length) else {
        return Some(format!(
            "sent a name of {} octets, where its length octet says {length}",
            rest.len()
        ));
    };
    let Ok(name) = core::str::from_utf8(octets) else {
        return Some("sent a name that is not UTF-8".to_owned());
    };
    if let Some(control) = name.chars().find(|character| character.is_control()) {
        return Some(format!(
            "sent the name {name:?}, with the control character U+{:04X}",
            u32::from(control)
        ));
    }
    None
}

fn probe(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let Some(response) = caller.probe(harness, TESTER_VERSION, &[])? else {
            return Err(caller.fail("the DUT did not answer CALL_PROBE"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(caller.fail(format!(
                "the DUT answered CALL_PROBE with {}",
                status_name(response.status())
            )));
        }
        let takes_calls = pics.has_role(Role::CallEndpoint);
        if let Some(problem) = probe_problem(&response.data, takes_calls) {
            return Err(caller.fail(format!("the DUT {problem}")));
        }
        let flags = response.data.first().copied().unwrap_or(0);
        let length = response.data.get(1).copied().unwrap_or(0);
        caller.pass(format!("flags {flags:#04x}, a name of {length} octets"))
    })())
}

fn ring_answered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const ANSWER_WITHIN: Nanos = RETRY_AFTER;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let mut call = call_id(harness.now(), 0x0024);
        let mut answered = None;
        for attempt in 0..2 {
            let command = caller.ring_command(call, 0).with_tries(1);
            let sequence_id = caller.peer.send(harness, &command)?;
            let sent = caller
                .peer
                .sent
                .last()
                .map_or(harness.now(), |(time, _)| *time);
            let mut response = None;
            caller
                .peer
                .run_until(harness, sent + 2 * SECOND, &mut |event| match event {
                    CallEvent::Response(frame) if frame.header.sequence_id == sequence_id => {
                        response = Some(frame.clone());
                        Control::Stop
                    }
                    _ => Control::Continue,
                })?;
            let Some(response) = response else {
                return Err(caller.fail("the DUT did not answer CALL_RING within 2 s"));
            };
            caller
                .evidence
                .push(note(response.time, response.describe()));
            if response.status() == CallStatus::NO_RESOURCES.0 && attempt == 0 {
                let deadline = harness.now() + RING_GAP_PER_CONTROLLER + 100 * MILLISECOND;
                caller.run(harness, deadline)?;
                call = call_id(harness.now(), 0x0240);
                continue;
            }
            answered = Some((sent, response));
            break;
        }
        let Some((sent, response)) = answered else {
            return Err(caller.inconclusive("the DUT answered CALL_RING with NO_RESOURCES twice"));
        };
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(caller.fail(format!(
                "the DUT answered CALL_RING with {}",
                status_name(response.status())
            )));
        }
        let took = response.time - sent;
        if took > ANSWER_WITHIN {
            return Err(caller.fail(format!(
                "the DUT took {:.0} ms to answer CALL_RING, after a caller would send it again \
                 at 0.5 s",
                milliseconds(took)
            )));
        }
        let deadline = sent + UNREACHABLE;
        let Some(ringing) = caller.wait_for(harness, deadline, CallMessageType::RINGING, call)?
        else {
            return Err(caller.fail(
                "the DUT took the ring, but its call application sent no CALL_RINGING within 20 s",
            ));
        };
        caller.evidence.push(note(ringing.time, ringing.describe()));
        let rung = Rung {
            call_id: call,
            ringing,
        };
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        caller.pass(format!(
            "answered CALL_RING in {:.2} ms, and rang {:.0} ms after it",
            milliseconds(took),
            milliseconds(rung.ringing.time - sent)
        ))
    })())
}

fn repeated_ring(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const AGAIN_AFTER: Nanos = SECOND;
    const WATCH: Nanos = 3 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let rung = caller.call(harness, 0x0025, 0)?;
        caller.run(harness, rung.ringing.time + AGAIN_AFTER)?;
        let again_at = harness.now();
        let again = caller.ring_command(rung.call_id, 0);
        let Some(response) = caller.peer.request(harness, &again)? else {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            return Err(caller.fail("the DUT did not answer the repeated CALL_RING"));
        };
        caller.evidence.push(note(
            response.time,
            format!("the same CALL_RING again: {}", response.describe()),
        ));
        caller.run(harness, again_at + WATCH)?;
        let rang_again: Option<CallFrame> = caller
            .peer
            .commands(CallMessageType::RINGING, rung.call_id)
            .into_iter()
            .find(|frame| frame.time > again_at)
            .cloned();
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        if response.status() != CallStatus::SUCCESS.0 {
            return Err(caller.fail(format!(
                "the DUT answered a repeated CALL_RING with {}, where §4.3 gives SUCCESS",
                status_name(response.status())
            )));
        }
        if let Some(frame) = rang_again {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller.fail("the DUT rang again for a repeated CALL_RING"));
        }
        caller.pass("answered the repeated CALL_RING SUCCESS and did not ring again")
    })())
}

/// One ring of CALL-26.1: when it is sent, from whom, and the answer due.
struct LimitedRing {
    at: Nanos,
    second_controller: bool,
    expected: CallStatus,
    why: &'static str,
}

/// The rings of CALL-26.1, from the start of the test.
fn limited_rings() -> [LimitedRing; 6] {
    [
        LimitedRing {
            at: 0,
            second_controller: false,
            expected: CallStatus::SUCCESS,
            why: "the first ring",
        },
        LimitedRing {
            at: 300 * MILLISECOND,
            second_controller: false,
            expected: CallStatus::NO_RESOURCES,
            why: "0.3 s after the same controller's ring",
        },
        LimitedRing {
            at: 500 * MILLISECOND,
            second_controller: true,
            expected: CallStatus::NO_RESOURCES,
            why: "0.5 s after any ring",
        },
        LimitedRing {
            at: 1_200 * MILLISECOND,
            second_controller: true,
            expected: CallStatus::SUCCESS,
            why: "1.2 s after the last ring taken, the controller's first taken",
        },
        LimitedRing {
            at: 2_300 * MILLISECOND,
            second_controller: true,
            expected: CallStatus::NO_RESOURCES,
            why: "1.1 s after the same controller's ring",
        },
        LimitedRing {
            at: 2_600 * MILLISECOND,
            second_controller: false,
            expected: CallStatus::SUCCESS,
            why: "2.6 s after the same controller's last ring taken, 1.4 s after any",
        },
    ]
}

fn ring_limits(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const SETTLE: Nanos = 2_500 * MILLISECOND;
    const ANSWER_WAIT: Nanos = 2 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let settled = harness.now() + SETTLE;
        caller.run(harness, settled)?;
        let start = harness.now();
        let rings = limited_rings();
        let mut sent = Vec::new();
        for (salt, ring) in (0x0260..).zip(&rings) {
            caller.run(harness, start + ring.at)?;
            let controller = if ring.second_controller {
                SECOND_CALLER
            } else {
                CALLER
            };
            let call = call_id(start, salt);
            let command = caller
                .ring_command(call, 0)
                .with_tries(1)
                .from_controller(controller);
            let sequence_id = caller.peer.send(harness, &command)?;
            sent.push((sequence_id, controller, call));
        }
        let answered_by = harness.now() + ANSWER_WAIT;
        caller.run(harness, answered_by)?;
        let mut taken = Vec::new();
        let mut problem = None;
        for (ring, (sequence_id, controller, call)) in rings.iter().zip(&sent) {
            let response = caller.peer.log.iter().find(|frame| {
                !frame.is_command()
                    && frame.header.sequence_id == *sequence_id
                    && frame.header.controller_entity_id == *controller
            });
            let status = response.map(CallFrame::status);
            let text = status.map_or("no answer".to_owned(), status_name);
            caller.evidence.push(note(
                start + ring.at,
                format!("CALL_RING from {:016x}, {}: {text}", controller.0, ring.why),
            ));
            if status == Some(CallStatus::SUCCESS.0) {
                taken.push((*controller, *call));
            }
            if problem.is_none() && status != Some(ring.expected.0) {
                problem = Some(format!(
                    "the DUT answered a CALL_RING {} with {text}, where §4.3 gives {}",
                    ring.why,
                    status_name(ring.expected.0)
                ));
            }
        }
        for (controller, call) in taken {
            let ringing = caller
                .peer
                .commands(CallMessageType::RINGING, call)
                .first()
                .map(|frame| (frame.header.controller_entity_id, frame.source));
            let (target, destination) = ringing.unwrap_or((caller.entity.id, caller.entity.mac));
            let cancel = Command {
                target,
                destination,
                controller: Some(controller),
                message: CallMessageType::CANCEL,
                version: TESTER_VERSION,
                call_id: call,
                data: Vec::new(),
                tries: TRIES,
            };
            caller.peer.request(harness, &cancel)?;
        }
        if let Some(problem) = problem {
            return Err(caller.fail(problem));
        }
        caller.pass(
            "took new rings only within the limits of §4.3, and answered NO_RESOURCES beyond them",
        )
    })())
}

fn preview_flag(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let Some(response) = caller.probe(harness, TESTER_VERSION, &[])? else {
            return Err(caller.inconclusive("the DUT did not answer CALL_PROBE"));
        };
        caller
            .evidence
            .push(note(response.time, response.describe()));
        let Some(flags) = response
            .data
            .first()
            .filter(|_| response.status() == CallStatus::SUCCESS.0)
        else {
            return Err(caller.inconclusive(format!(
                "the DUT answered CALL_PROBE with {} and no flags",
                status_name(response.status())
            )));
        };
        if flags & probe_flags::PREVIEW == 0 {
            return Err(caller.fail(
                "the DUT left PREVIEW clear in its CALL_PROBE answer, though its PICS says it \
                 supports call preview",
            ));
        }
        caller.pass(format!("sets PREVIEW, flags {flags:#04x}"))
    })())
}

fn preview_permission(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const WATCH: Nanos = 4 * SECOND;
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        // A call that permits a preview: one may come, in its place.
        let permitted = caller.call(harness, 0x0028, ring_flags::PREVIEW_OK)?;
        caller.run(harness, permitted.ringing.time + WATCH)?;
        let preview = caller
            .peer
            .commands(PREVIEW, permitted.call_id)
            .first()
            .map(|frame| (*frame).clone());
        let accept_time = caller
            .peer
            .commands(CallMessageType::ACCEPT, permitted.call_id)
            .first()
            .map(|frame| frame.time);
        caller.end(harness, &permitted, CallMessageType::CANCEL)?;
        match &preview {
            Some(frame) => {
                caller.evidence.push(note(frame.time, frame.describe()));
                if frame.time <= permitted.ringing.time {
                    return Err(caller.fail(
                        "the DUT sent CALL_PREVIEW before the caller had answered CALL_RINGING",
                    ));
                }
                if accept_time.is_some_and(|accepted| accepted < frame.time) {
                    return Err(caller.fail("the DUT sent CALL_PREVIEW after CALL_ACCEPT"));
                }
            }
            None => caller.evidence.push(note(
                harness.now(),
                "no CALL_PREVIEW in the call that permitted one",
            )),
        }
        // A call that does not.
        let forbidden = caller.call(harness, 0x0029, 0)?;
        caller.run(harness, forbidden.ringing.time + WATCH)?;
        let unpermitted = caller
            .peer
            .commands(PREVIEW, forbidden.call_id)
            .first()
            .map(|frame| (*frame).clone());
        caller.end(harness, &forbidden, CallMessageType::CANCEL)?;
        if let Some(frame) = unpermitted {
            caller.evidence.push(note(frame.time, frame.describe()));
            return Err(caller
                .fail("the DUT sent CALL_PREVIEW in a call whose ring did not set PREVIEW_OK"));
        }
        if preview.is_none() && pics.calling.previews_tester {
            return Err(caller.inconclusive(
                "the DUT asked for no preview of a call that permitted one, though its PICS says \
                 it previews tslan-cert's calls, so when it asks could not be seen",
            ));
        }
        caller.pass(if preview.is_some() {
            "asked for a preview in order when permitted, and not otherwise"
        } else {
            "asked for no preview without permission"
        })
    })())
}

/// How long after a call ends its sound or pictures may still arrive:
/// samples a side captured just before the end are in flight for up to a
/// maximum transit time, 12 ms in Class B, and the tester allows as much
/// again (§4.2: "stops sending at once").
pub const STOP_GRACE: Nanos = 25 * MILLISECOND;

// ---------------------------------------------------------------------
// The streams of a call (§2, §4.2, §4.8)

/// How long the stream tests watch each part of a call.
const WATCH: Nanos = SECOND;

/// How long the DUT has to bind or unbind its input once a call starts
/// or ends: a leave time of MRP, with room.
const BINDING_WAIT: Nanos = 3 * SECOND;

/// The DUT's call outputs, as it stated them in a call, and their streams
/// once the tester listens to them.
struct CallOutputs {
    /// When the tester ended the call it learned them from.
    learned_end: Nanos,
    sound: Option<CallStream>,
    picture: Option<CallStream>,
    sound_stream: Option<u64>,
    picture_stream: Option<u64>,
}

/// An answered call the tester watched: when the DUT sent CALL_ACCEPT,
/// when the tester ended it, and the DUT's Talker Advertises in it.
struct WatchedCall {
    answered: Nanos,
    ended: Nanos,
    talkers: Vec<TalkerDeclaration>,
}

/// Whether `format` is call sound's: 2-channel AAF at 48 kHz.
fn is_call_sound(format: &StreamFormat) -> bool {
    matches!(format.kind(), FormatKind::Aaf(aaf)
        if aaf.channels == 2 && format.sample_rate() == Some(48_000))
}

/// Whether `format` is AAF.
fn is_aaf(format: &StreamFormat) -> bool {
    matches!(format.kind(), FormatKind::Aaf(_))
}

/// Whether `format` is CVF.
fn is_cvf(format: &StreamFormat) -> bool {
    matches!(format.kind(), FormatKind::Cvf(_))
}

/// Whether `format` is MJPEG.
fn is_mjpeg(format: &StreamFormat) -> bool {
    matches!(format.kind(), FormatKind::Cvf(Cvf::Mjpeg(_)))
}

/// What is wrong with a frame of call sound, if anything (§2.2): it must
/// be AAF at 48 kHz in 2 channels.
pub fn call_sound_problem(avtpdu: &[u8]) -> Option<String> {
    const NSR_48K: u8 = 0x05;
    let Some(header) = AafHeader::decode(avtpdu) else {
        return Some(format!(
            "sent its call sound in AVTP subtype {:#04x}, not AAF",
            avtpdu.first().copied().unwrap_or(0)
        ));
    };
    if header.nsr != NSR_48K {
        return Some(format!(
            "sent its call sound with nsr {:#04x}, not 48 kHz",
            header.nsr
        ));
    }
    if header.channels != 2 {
        return Some(format!(
            "sent its call sound in {} channels, not 2",
            header.channels
        ));
    }
    None
}

impl Caller {
    /// A caller with a stream neighbor beside it on its port: the stream
    /// ID of the sound it states.
    fn with_streams(harness: &mut dyn Harness, pics: &Pics) -> Result<(Self, u64), Stop> {
        let mut caller = Self::find(harness, pics)?;
        let stream_id = add_call_streams(&mut caller.peer, harness, pics);
        Ok((caller, stream_id))
    }

    /// The stream neighbor beside the caller.
    fn side(&mut self) -> Result<&mut StreamSide, Stop> {
        let evidence = &self.evidence;
        self.peer.streams.as_mut().ok_or_else(|| {
            Stop::Outcome(Outcome::inconclusive(
                "the tester runs no stream neighbor beside its caller",
                evidence.clone(),
            ))
        })
    }

    /// Runs the peer for `length`.
    fn run_for(&mut self, harness: &mut dyn Harness, length: Nanos) -> Result<(), Stop> {
        let deadline = harness.now() + length;
        self.run(harness, deadline)
    }

    /// Makes a call the DUT answers, and ends it: the outputs it stated.
    fn stated_outputs(
        &mut self,
        harness: &mut dyn Harness,
        salt: u64,
    ) -> Result<CallOutputs, Stop> {
        let rung = self.call(harness, salt, 0)?;
        let (_, streams) = self.accept(harness, &rung)?;
        let learned_end = harness.now();
        self.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(side) = streams else {
            return Err(self.inconclusive("the DUT's CALL_ACCEPT states no streams"));
        };
        if side.streams.audio.is_none() {
            return Err(self.inconclusive("the DUT's CALL_ACCEPT states no sound output"));
        }
        Ok(CallOutputs {
            learned_end,
            sound: side.streams.audio,
            picture: side.streams.video,
            sound_stream: None,
            picture_stream: None,
        })
    }

    /// Listens to the DUT's output `output` and keeps its frames as the
    /// caller runs: its stream ID.
    fn listen(&mut self, harness: &mut dyn Harness, output: u16) -> Result<u64, Stop> {
        let dut = self.entity.id;
        let side = self.side()?;
        let answer = listen_to_output(&mut side.peer, harness, dut, output)?;
        match answer {
            Ok(declaration) => {
                side.watched.push(declaration.stream_id);
                self.evidence.push(note(
                    harness.now(),
                    format!(
                        "listening to output {output}, stream {:016x}",
                        declaration.stream_id
                    ),
                ));
                Ok(declaration.stream_id)
            }
            Err(reason) => Err(self.inconclusive(reason)),
        }
    }

    /// Learns the DUT's call outputs from a call, and listens to them.
    fn learn_and_listen(
        &mut self,
        harness: &mut dyn Harness,
        salt: u64,
    ) -> Result<CallOutputs, Stop> {
        let mut outputs = self.stated_outputs(harness, salt)?;
        if let Some(sound) = outputs.sound {
            outputs.sound_stream = Some(self.listen(harness, sound.output)?);
        }
        if let Some(picture) = outputs.picture {
            outputs.picture_stream = Some(self.listen(harness, picture.output)?);
        }
        Ok(outputs)
    }

    /// Makes a call the DUT answers, watches it for [`WATCH`], ends it
    /// with CALL_HANG_UP, and watches [`WATCH`] / 2 more.
    fn watched_call(&mut self, harness: &mut dyn Harness, salt: u64) -> Result<WatchedCall, Stop> {
        let rung = self.call(harness, salt, 0)?;
        let (accept, _) = self.accept(harness, &rung)?;
        self.run_for(harness, WATCH)?;
        let talkers = self.side()?.peer.registered_talkers();
        let ended = harness.now();
        self.evidence
            .push(note(ended, "the tester sends CALL_HANG_UP"));
        self.end(harness, &rung, CallMessageType::HANG_UP)?;
        self.run_for(harness, WATCH / 2)?;
        Ok(WatchedCall {
            answered: accept.time,
            ended,
            talkers,
        })
    }

    /// The frames of `stream_id` so far, each its time and whether it
    /// carries sound or pictures.
    fn carried(&mut self, stream_id: u64, picture: bool) -> Result<Vec<(Nanos, bool)>, Stop> {
        let side = self.side()?;
        Ok(side
            .frames
            .iter()
            .filter(|frame| avtp_stream_id(&frame.avtpdu) == Some(stream_id))
            .map(|frame| {
                let carries = if picture {
                    carries_picture(&frame.avtpdu)
                } else {
                    carries_sound(&frame.avtpdu)
                };
                (frame.time, carries)
            })
            .collect())
    }

    /// Stops listening to the DUT's call outputs, and withdraws what the
    /// stream neighbor declares.
    fn stop_streams(
        &mut self,
        harness: &mut dyn Harness,
        outputs: &CallOutputs,
    ) -> Result<(), Stop> {
        let dut = self.entity.id;
        let side = self.side()?;
        let listened = [
            outputs.sound.zip(outputs.sound_stream),
            outputs.picture.zip(outputs.picture_stream),
        ];
        for (stream, stream_id) in listened.into_iter().flatten() {
            stop_listening(&mut side.peer, harness, dut, stream.output, stream_id)?;
        }
        side.peer.finish(harness)?;
        Ok(())
    }

    /// Runs the peer until the DUT's Listener declaration for `stream_id`
    /// is Ready, or is not, as `ready` asks, or for [`BINDING_WAIT`]: when.
    fn wait_for_listener(
        &mut self,
        harness: &mut dyn Harness,
        stream_id: u64,
        ready: bool,
    ) -> Result<Option<Nanos>, Stop> {
        let deadline = harness.now() + BINDING_WAIT;
        loop {
            let registered = self.side()?.peer.registered_listener(stream_id);
            if (registered == Some(ListenerState::Ready)) == ready {
                return Ok(Some(harness.now()));
            }
            if harness.now() >= deadline {
                return Ok(None);
            }
            let step = (harness.now() + 20 * MILLISECOND).min(deadline);
            self.run(harness, step)?;
        }
    }

    /// The formats of the DUT's STREAM_INPUT or STREAM_OUTPUT `index`, or
    /// `None` if it has no such descriptor.
    fn stream_formats(
        &self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Result<Option<Vec<StreamFormat>>, Stop> {
        let read = atdecc.with_stream_descriptor(harness, 0, descriptor_type, index, |read| {
            read.formats().collect::<Vec<_>>()
        });
        match read {
            Ok(formats) => Ok(Some(formats)),
            Err(AtdeccError::Refused { status, .. })
                if status == AemStatus::NO_SUCH_DESCRIPTOR.0 =>
            {
                Ok(None)
            }
            Err(AtdeccError::Harness(error)) => Err(Stop::Harness(error)),
            Err(error) => Err(self.inconclusive(format!(
                "could not read descriptor {index} of type {:#06x}: {error}",
                descriptor_type.0
            ))),
        }
    }
}

impl Caller {
    /// The formats of each of the DUT's STREAM_INPUTs, up to 32 of them.
    fn input_formats(
        &mut self,
        harness: &mut dyn Harness,
        atdecc: &mut Atdecc,
    ) -> Result<Vec<Vec<StreamFormat>>, Stop> {
        const MOST_INPUTS: u16 = 32;
        let mut inputs = Vec::new();
        for index in 0..MOST_INPUTS {
            match self.stream_formats(harness, atdecc, DescriptorType::STREAM_INPUT, index)? {
                Some(formats) => inputs.push(formats),
                None => break,
            }
        }
        self.evidence.push(note(
            harness.now(),
            format!("{} STREAM_INPUTs read", inputs.len()),
        ));
        Ok(inputs)
    }
}

fn call_streams_exist(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let outputs = caller.stated_outputs(harness, 0x0101)?;
        let mut atdecc = Atdecc::new(harness);
        let stated = [
            (
                "sound",
                outputs.sound,
                "AAF",
                is_aaf as fn(&StreamFormat) -> bool,
            ),
            ("picture", outputs.picture, "CVF", is_cvf),
        ];
        for (kind, stream, family, offers) in stated {
            let Some(stream) = stream else {
                continue;
            };
            let output = stream.output;
            let Some(formats) = caller.stream_formats(
                harness,
                &mut atdecc,
                DescriptorType::STREAM_OUTPUT,
                output,
            )?
            else {
                return Err(caller.fail(format!(
                    "stated {kind} output {output} in CALL_ACCEPT, but has no STREAM_OUTPUT \
                     {output}"
                )));
            };
            if !formats.iter().any(offers) {
                return Err(caller.fail(format!(
                    "its call {kind} STREAM_OUTPUT {output} offers no {family} format"
                )));
            }
        }
        let inputs = caller.input_formats(harness, &mut atdecc)?;
        if !inputs
            .iter()
            .any(|formats| formats.iter().any(is_call_sound))
        {
            return Err(caller.fail(
                "has no STREAM_INPUT that takes 2-channel AAF at 48 kHz for the sound of a call",
            ));
        }
        if pics.calling.pictures && !inputs.iter().any(|formats| formats.iter().any(is_mjpeg)) {
            return Err(caller.fail(
                "sends or shows pictures, but has no STREAM_INPUT that takes MJPEG for the \
                 pictures of a call",
            ));
        }
        caller.pass(format!(
            "has the call outputs it states, and STREAM_INPUTs for the sound{} of a call",
            if pics.calling.pictures {
                " and pictures"
            } else {
                ""
            }
        ))
    })())
}

fn call_streams_class_b(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x0201)?;
        let call = caller.watched_call(harness, 0x0202)?;
        caller.stop_streams(harness, &outputs)?;
        let class_b = class_domain(SrClass::B).priority;
        let listened = [
            ("sound", outputs.sound, outputs.sound_stream),
            ("picture", outputs.picture, outputs.picture_stream),
        ];
        let mut checked = 0;
        for (kind, stream, stream_id) in listened {
            let (Some(stream), Some(stream_id)) = (stream, stream_id) else {
                continue;
            };
            let Some(talker) = call
                .talkers
                .iter()
                .find(|talker| talker.stream_id == stream_id)
            else {
                return Err(caller.fail(format!(
                    "did not advertise its call {kind} output {} while the call lasted",
                    stream.output
                )));
            };
            if talker.priority != class_b {
                return Err(caller.fail(format!(
                    "advertised its call {kind} output {} with priority {} in a call whose \
                     caller stated Class B, not Class B's {class_b}",
                    stream.output, talker.priority
                )));
            }
            checked += 1;
        }
        caller.pass(format!(
            "advertised its {checked} call outputs in Class B in a call whose caller stated \
             Class B"
        ))
    })())
}

fn call_sound_format(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x0301)?;
        let call = caller.watched_call(harness, 0x0302)?;
        caller.stop_streams(harness, &outputs)?;
        let Some(stream_id) = outputs.sound_stream else {
            return Err(caller.inconclusive("the DUT stated no sound output to listen to"));
        };
        let side = caller.side()?;
        let frames: Vec<StreamFrame> = side
            .frames
            .iter()
            .filter(|frame| {
                avtp_stream_id(&frame.avtpdu) == Some(stream_id)
                    && frame.time >= call.answered
                    && frame.time <= call.ended
            })
            .cloned()
            .collect();
        if frames.is_empty() {
            return Err(
                caller.inconclusive("the DUT sent no frame of call sound while the call lasted")
            );
        }
        for frame in &frames {
            if let Some(problem) = call_sound_problem(&frame.avtpdu) {
                caller.evidence.push(note(
                    frame.time,
                    "the first frame of call sound that breaks §2.2",
                ));
                return Err(caller.fail(format!("the DUT {problem}")));
            }
        }
        caller.pass(format!(
            "sent {} frames of call sound, all AAF at 48 kHz in 2 channels",
            frames.len()
        ))
    })())
}

fn silent_outside_calls(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x1501)?;
        caller.run_for(harness, WATCH)?;
        let call = caller.watched_call(harness, 0x1502)?;
        caller.stop_streams(harness, &outputs)?;
        let window = [(call.answered, call.ended)];
        let listened = [
            ("sound", outputs.sound_stream, false),
            ("pictures", outputs.picture_stream, true),
        ];
        for (kind, stream_id, picture) in listened {
            let Some(stream_id) = stream_id else {
                continue;
            };
            let frames = caller.carried(stream_id, picture)?;
            let in_call = frames
                .iter()
                .any(|(time, carries)| *carries && *time >= call.answered && *time <= call.ended);
            if !picture && !in_call {
                return Err(caller.inconclusive(
                    "the DUT's call sound was silent in the call too, so its silence outside \
                     the call shows nothing",
                ));
            }
            if let Some(time) = sent_outside(&frames, &window, STOP_GRACE) {
                let when = if time < call.answered && time >= outputs.learned_end {
                    format!(
                        "{:.0} ms after an earlier call ended",
                        milliseconds(time - outputs.learned_end)
                    )
                } else if time < call.answered {
                    format!(
                        "{:.0} ms before its CALL_ACCEPT",
                        milliseconds(call.answered - time)
                    )
                } else {
                    format!(
                        "{:.0} ms after the call ended",
                        milliseconds(time - call.ended)
                    )
                };
                caller
                    .evidence
                    .push(note(time, format!("{kind} outside the call")));
                return Err(caller.fail(format!(
                    "sent {kind} on its call output {when}, where §4.2 allows them only in an \
                     answered call"
                )));
            }
        }
        caller.pass(
            "sent sound and pictures on its call outputs only while the call was answered, and \
             stopped within 25 ms of its end",
        )
    })())
}

fn binds_own_inputs(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, tester_stream) = Caller::with_streams(harness, pics)?;
        let rung = caller.call(harness, 0x1701, 0)?;
        caller.accept(harness, &rung)?;
        let bound = caller.wait_for_listener(harness, tester_stream, true)?;
        let ended = harness.now();
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let unbound = match bound {
            Some(_) => caller.wait_for_listener(harness, tester_stream, false)?,
            None => None,
        };
        let dut = caller.entity.id;
        let side = caller.side()?;
        let foreign = side
            .acmp
            .iter()
            .find(|(_, pdu)| {
                pdu.message_type == AcmpMessageType::CONNECT_RX_COMMAND
                    && pdu.listener_entity_id != dut
            })
            .map(|(time, pdu)| (*time, pdu.listener_entity_id, pdu.listener_unique_id));
        side.peer.finish(harness)?;
        if let Some((time, entity, input)) = foreign {
            caller.evidence.push(note(time, "CONNECT_RX from the DUT"));
            return Err(caller.fail(format!(
                "sent CONNECT_RX to bind input {input} of entity {entity}, where each side of a \
                 call binds only its own inputs (§4.2)"
            )));
        }
        let Some(bound) = bound else {
            return Err(caller.fail(format!(
                "declared no Listener Ready for the sound stream the caller stated within {} s \
                 of answering: it bound no input to it",
                BINDING_WAIT / SECOND
            )));
        };
        caller
            .evidence
            .push(note(bound, "Listener Ready for the caller's sound stream"));
        let Some(unbound) = unbound else {
            return Err(caller.fail(format!(
                "kept its Listener Ready for the caller's sound stream for {} s after the call \
                 ended, where §4.2 unbinds its inputs",
                BINDING_WAIT / SECOND
            )));
        };
        caller.evidence.push(note(
            unbound,
            format!(
                "Listener declaration gone, {:.0} ms after CALL_HANG_UP",
                milliseconds(unbound - ended)
            ),
        ));
        caller.pass(
            "bound its own input to the caller's sound stream, no input of the caller's, and \
             unbound it when the call ended",
        )
    })())
}

fn silent_during_preview(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (mut caller, _) = Caller::with_streams(harness, pics)?;
        let outputs = caller.learn_and_listen(harness, 0x3101)?;
        let rung = caller.call(harness, 0x3102, ring_flags::PREVIEW_OK)?;
        let deadline = harness.now() + ACCEPT_WAIT;
        let Some(preview) = caller.wait_for(harness, deadline, PREVIEW, rung.call_id)? else {
            caller.end(harness, &rung, CallMessageType::CANCEL)?;
            caller.stop_streams(harness, &outputs)?;
            return Err(caller.inconclusive(format!(
                "the DUT asked for no preview within {} s of a ring that permitted one",
                ACCEPT_WAIT / SECOND
            )));
        };
        caller.evidence.push(note(preview.time, preview.describe()));
        caller.run_for(harness, WATCH)?;
        let preview_end = harness.now();
        caller.end(harness, &rung, CallMessageType::CANCEL)?;
        let call = caller.watched_call(harness, 0x3103)?;
        caller.stop_streams(harness, &outputs)?;
        let listened = [
            ("sound", outputs.sound_stream, false),
            ("pictures", outputs.picture_stream, true),
        ];
        for (kind, stream_id, picture) in listened {
            let Some(stream_id) = stream_id else {
                continue;
            };
            let frames = caller.carried(stream_id, picture)?;
            let in_call = frames
                .iter()
                .any(|(time, carries)| *carries && *time >= call.answered && *time <= call.ended);
            if !picture && !in_call {
                return Err(caller.inconclusive(
                    "the DUT's call sound was silent in an answered call too, so its silence \
                     in the preview shows nothing",
                ));
            }
            let during = frames
                .iter()
                .find(|(time, carries)| *carries && *time > preview.time && *time <= preview_end);
            if let Some((time, _)) = during {
                caller
                    .evidence
                    .push(note(*time, format!("{kind} during the preview")));
                return Err(caller.fail(format!(
                    "sent {kind} on its call output {:.0} ms into the preview it asked for, where \
                     §4.8 has the callee send nothing until it answers",
                    milliseconds(time - preview.time)
                )));
            }
        }
        caller.pass(format!(
            "sent no sound or pictures for {:.0} ms of the preview it asked for, and sound once the \
             call was answered",
            milliseconds(preview_end - preview.time)
        ))
    })())
}

/// The first frame, of `frames` (each its time and whether it carries
/// sound or pictures), that carries something outside every one of
/// `windows` (each a start and an end), allowing `grace` after each end:
/// what §4.2 forbids.
pub fn sent_outside(
    frames: &[(Nanos, bool)],
    windows: &[(Nanos, Nanos)],
    grace: Nanos,
) -> Option<Nanos> {
    frames
        .iter()
        .filter(|(_, carries)| *carries)
        .map(|(time, _)| *time)
        .find(|time| {
            !windows
                .iter()
                .any(|(start, end)| *time >= *start && *time <= *end + grace)
        })
}

/// When a registration that held at `from` went away before `until`, if
/// it did, from its changes in order (each a time and whether it holds
/// after it): the callee keeps the inputs it bound for a preview when it
/// answers (§4.8).
pub fn dropped_between(changes: &[(Nanos, bool)], from: Nanos, until: Nanos) -> Option<Nanos> {
    changes
        .iter()
        .find(|(time, holds)| *time > from && *time <= until && !*holds)
        .map(|(time, _)| *time)
}

/// How long the tester holds a response back, in the tests of what the
/// DUT does before it comes.
const HELD_RESPONSE: Nanos = 300 * MILLISECOND;

/// A margin for a command that crosses the end of a call on the wire.
const LATE_GRACE: Nanos = 250 * MILLISECOND;

/// How long the tester watches for commands that should not come.
const QUIET_WATCH: Nanos = 3 * SECOND;

/// How long it waits for the DUT to act once the operator is asked to
/// end or decline a call.
const ACT_WAIT: Nanos = 10 * SECOND;

/// Whether `message` ends a call.
fn ends_call(message: CallMessageType) -> bool {
    matches!(
        message,
        CallMessageType::CANCEL
            | CallMessageType::HANG_UP
            | CallMessageType::DECLINE
            | CallMessageType::BUSY
    )
}

/// The DUT's commands in `log` for the call `call_id`, sent at or after
/// `after`.
fn commands_since(log: &[CallFrame], call_id: u64, after: Nanos) -> Vec<CallFrame> {
    log.iter()
        .filter(|frame| frame.is_command() && frame.call_id == call_id && frame.time >= after)
        .cloned()
        .collect()
}

/// The first of the DUT's commands in `log` that ends the call
/// `call_id`, sent at or after `after`.
fn ending_since(log: &[CallFrame], call_id: u64, after: Nanos) -> Option<CallFrame> {
    commands_since(log, call_id, after)
        .into_iter()
        .find(|frame| ends_call(frame.message))
}

/// The `ring_flags` of a CALL_RING, if it carries them after its name.
fn ring_flags_of(ring: &CallFrame) -> Option<u8> {
    let (&length, rest) = ring.data.split_first()?;
    rest.get(usize::from(length)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_counts_only_outside_the_calls() {
        let ms = MILLISECOND;
        let windows = [(1_000 * ms, 2_000 * ms)];
        let inside = [(1_500 * ms, true), (2_010 * ms, true), (3_000 * ms, false)];
        assert_eq!(sent_outside(&inside, &windows, STOP_GRACE), None);
        let late = [(1_500 * ms, true), (2_100 * ms, true)];
        assert_eq!(sent_outside(&late, &windows, STOP_GRACE), Some(2_100 * ms));
        let early = [(900 * ms, true)];
        assert_eq!(sent_outside(&early, &windows, STOP_GRACE), Some(900 * ms));
        assert_eq!(sent_outside(&early, &[], STOP_GRACE), Some(900 * ms));
    }

    #[test]
    fn a_binding_dropped_in_the_window_is_found() {
        let changes = [(10, true), (50, false), (60, true)];
        assert_eq!(dropped_between(&changes, 20, 70), Some(50));
        assert_eq!(dropped_between(&changes, 55, 70), None);
        assert_eq!(dropped_between(&changes, 0, 40), None);
    }

    #[test]
    fn three_copies_half_a_second_apart_are_right() {
        let ms = MILLISECOND;
        assert_eq!(retry_problem(&[0, 500 * ms, 1_000 * ms]), None);
        assert!(retry_problem(&[0]).is_some());
        assert!(retry_problem(&[0, 500 * ms, 1_000 * ms, 1_500 * ms]).is_some());
        assert!(retry_problem(&[0, 100 * ms, 600 * ms]).is_some());
    }

    #[test]
    fn alive_every_2_s_is_right() {
        let s = SECOND;
        assert_eq!(alive_problem(0, &[2 * s, 4 * s, 6 * s]), None);
        assert!(alive_problem(0, &[3 * s, 6 * s]).is_some());
        assert!(alive_problem(0, &[]).is_some());
        assert!(alive_problem(0, &[2 * s, 5 * s]).is_some());
    }

    fn side(sound: StreamFormat, classes: u8, picture: bool) -> SideStreams {
        SideStreams {
            streams: CallStreams {
                entity: TESTER_ENTITY,
                video: picture.then_some(CallStream {
                    output: 1,
                    format: MJPEG_720P,
                }),
                audio: Some(CallStream {
                    output: 0,
                    format: sound,
                }),
            },
            stream_classes: Some(classes),
            accept_flags: None,
        }
    }

    use atdecc::StreamFormat;

    #[test]
    fn the_callee_follows_the_caller_or_falls_back() {
        let a = stream_classes::SOUND_CLASS_A;
        let class_b = side(SOUND_CLASS_B, 0, true);
        let class_a = side(SOUND_CLASS_A, a, true);
        assert_eq!(matching_problem(&class_b, &class_b, true), None);
        assert_eq!(matching_problem(&class_a, &class_a, true), None);
        assert_eq!(matching_problem(&class_a, &class_b, false), None);
        assert!(matching_problem(&class_b, &class_a, true).is_some());
        assert!(matching_problem(&class_a, &class_a, false).is_some());
    }

    #[test]
    fn a_probe_answer_needs_its_flags_and_a_name() {
        let mut data = vec![probe_flags::VERSION_2, 3];
        data.extend_from_slice(b"Bob");
        assert_eq!(probe_problem(&data, true), None);
        assert!(probe_problem(&data[..1], true).is_some());
        assert!(probe_problem(&data[..3], true).is_some());
        assert!(probe_problem(&[probe_flags::APP_OPEN, 0], true).is_some());
        assert_eq!(probe_problem(&[probe_flags::APP_OPEN, 0], false), None);
        assert!(probe_problem(&[], true).is_some());
    }

    #[test]
    fn a_name_is_short_utf_8_with_no_control_characters() {
        assert_eq!(name_problem(&[3, b'B', b'o', b'b']), None);
        assert_eq!(name_problem(&[0]), None);
        assert!(name_problem(&[]).is_some());
        assert!(name_problem(&[4, b'B', b'o', b'b']).is_some());
        assert!(name_problem(&[2, 0xff, 0xfe]).is_some());
        assert!(name_problem(&[3, b'a', b'\t', b'b']).is_some());
        let mut long = vec![65];
        long.extend([b'a'; 65]);
        assert!(name_problem(&long).is_some());
    }

    #[test]
    fn the_class_of_sound_comes_from_its_samples_per_frame() {
        assert!(sound_in_class_a(&side(SOUND_CLASS_A, 0, false)));
        assert!(!sound_in_class_a(&side(
            SOUND_CLASS_B,
            stream_classes::SOUND_CLASS_A,
            false
        )));
    }

    #[test]
    fn accept_streams_need_an_entity_and_sound() {
        let good = side(SOUND_CLASS_B, 0, false);
        assert_eq!(accept_streams_problem(Some(&good)), None);
        let mut no_entity = good;
        no_entity.streams.entity = atdecc::EntityId(0);
        assert!(accept_streams_problem(Some(&no_entity)).is_some());
        assert!(accept_streams_problem(None).is_some());
    }

    #[test]
    fn the_ring_limits_sequence_keeps_its_margins() {
        let rings = limited_rings();
        assert!(rings.windows(2).all(|pair| pair[0].at < pair[1].at));
        assert_eq!(
            rings
                .iter()
                .filter(|ring| ring.expected == CallStatus::SUCCESS)
                .count(),
            3
        );
    }
}
