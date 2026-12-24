//! The DUT as a caller (AV Calling Profile, §3.3 to §4.8): it learns who
//! takes calls from its probes, places the calls the operator asks for to
//! the entity named tslan-cert, keeps the caller's timers, answers the
//! callee's commands, and changes its outputs as §4.6 and §4.8 say.

use super::*;

use tslan_cert_engine::calling::{TESTER_NAME, UNANSWERED, UNREACHABLE, call_id, ring_data};

/// A call entity that answered its CALL_PROBE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Known {
    entity: EntityId,
    mac: MacAddress,
    flags: u8,
    name: String,
}

/// Where a call it placed stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallerPhase {
    /// CALL_RING is sent, and no CALL_RINGING has come.
    Ringing,
    /// The callee rings.
    Rung,
    /// Answered.
    InCall,
}

/// A call the DUT placed.
#[derive(Debug, Clone)]
pub(super) struct PlacedCall {
    pub(super) id: u64,
    /// The callee's call entity, and its MAC address.
    callee: EntityId,
    callee_mac: MacAddress,
    /// The callee's controller and its MAC address, once known.
    controller: Option<(EntityId, MacAddress)>,
    phase: CallerPhase,
    /// When it sent CALL_RING, and when CALL_RINGING came.
    started: Nanos,
    rung_at: Option<Nanos>,
    /// The last time it heard from the callee in this call.
    last_heard: Nanos,
    next_alive: Option<Nanos>,
    /// Its ring set PREVIEW_OK.
    preview_ok: bool,
    /// It answered the callee's CALL_PREVIEW SUCCESS, and the call is not
    /// answered yet.
    previewing: bool,
    /// The call was previewed.
    previewed: bool,
    /// Its own streams, as it states them.
    own: SideStreams,
    /// The callee's streams, from its CALL_ACCEPT.
    callee_streams: Option<SideStreams>,
}

impl CallSide {
    /// Keeps what an entity answered its CALL_PROBE with.
    pub(super) fn learn(&mut self, entity: EntityId, mac: MacAddress, data: &[u8]) {
        let Some((&flags, rest)) = data.split_first() else {
            return;
        };
        let name = read_name(rest).map_or(String::new(), |(name, _)| name.to_owned());
        self.known.retain(|known| known.entity != entity);
        self.known.push(Known {
            entity,
            mac,
            flags,
            name,
        });
    }

    /// The callee the operator calls: the entity named tslan-cert that
    /// takes calls, or else the last one that takes calls.
    fn callee(&self) -> Option<Known> {
        let takes_calls = |known: &&Known| known.flags & probe_flags::TAKES_CALLS != 0;
        let mut takers = self.known.iter().rev().filter(takes_calls);
        let named = takers.clone().find(|known| known.name == TESTER_NAME);
        named.or_else(|| takers.next()).cloned()
    }

    /// When the timers of its placed calls next fall due.
    pub(super) fn caller_timeout(&self) -> Option<Nanos> {
        let keeps_timers = self.fault != Some(CallFault::IgnoresCallTimers);
        let silence_ends = self.fault != Some(CallFault::NoSilenceEnd);
        self.placed
            .iter()
            .flat_map(|call| {
                let unreachable = (keeps_timers && call.phase == CallerPhase::Ringing)
                    .then_some(call.started + UNREACHABLE);
                let unanswered = call
                    .rung_at
                    .filter(|_| keeps_timers && call.phase == CallerPhase::Rung)
                    .map(|rung| rung + UNANSWERED);
                let silence = (silence_ends && call.phase != CallerPhase::Ringing)
                    .then_some(call.last_heard + SILENCE);
                [unreachable, unanswered, silence, call.next_alive]
            })
            .flatten()
            .min()
    }

    /// Whether a call it placed is answered.
    pub(super) fn placed_answered(&self) -> bool {
        self.placed
            .iter()
            .any(|call| call.phase == CallerPhase::InCall)
    }

    /// Whether it sends in a preview it permitted (§4.8).
    pub(super) fn placed_previewing(&self) -> bool {
        self.placed
            .iter()
            .any(|call| call.previewing && call.phase != CallerPhase::InCall)
    }

    /// The callee's streams of the answered call it placed, which its
    /// inputs bind to.
    pub(super) fn placed_bound(&self) -> Option<SideStreams> {
        self.placed
            .iter()
            .rev()
            .filter(|call| call.phase == CallerPhase::InCall)
            .find_map(|call| call.callee_streams)
    }

    /// The format and class each call output should have now: those it
    /// stated in the call it answered or placed, or its own outside a
    /// call. With the faults that keep its call sound in one format as a
    /// callee, its sound keeps that format in the calls it answers.
    pub(super) fn output_streams(&self) -> Vec<(u16, StreamFormat, SrClass)> {
        let fixed_sound = matches!(
            self.fault,
            Some(
                CallFault::CallSoundInClassA
                    | CallFault::EightChannelCallSound
                    | CallFault::IgnoresCallerClass
            )
        );
        let incoming = self
            .calls
            .iter()
            .rev()
            .find(|call| matches!(call.phase, Phase::Accepting | Phase::InCall))
            .filter(|call| call.stated.is_some());
        let placed = self.placed.last().map(|call| call.own);
        let Some(side) = incoming.and_then(|call| call.stated).or(placed) else {
            return self.home.clone();
        };
        let caller = incoming.and_then(|call| call.caller_streams);
        self.home
            .iter()
            .map(|(output, home, home_class)| {
                let sound = *output == SOUND_OUTPUT;
                let stated = if sound {
                    side.streams.audio
                } else {
                    side.streams.video
                };
                let Some(stated) = stated else {
                    return (*output, *home, *home_class);
                };
                let class_a = if sound {
                    !stated.format.is_class_b()
                } else {
                    side.stream_classes
                        .is_some_and(|classes| classes & stream_classes::PICTURE_CLASS_A != 0)
                };
                let class = if class_a { SrClass::A } else { SrClass::B };
                if !(sound && fixed_sound && incoming.is_some()) {
                    return (*output, stated.format, class);
                }
                let asked_class_a = caller
                    .and_then(|side| side.streams.audio)
                    .is_some_and(|stream| !stream.format.is_class_b());
                let class = if asked_class_a {
                    SrClass::A
                } else {
                    *home_class
                };
                (*output, *home, class)
            })
            .collect()
    }
}

impl FaultyDut {
    /// Sends a command of its own as a caller, to be sent again after
    /// 0.5 s without a response.
    #[allow(clippy::too_many_arguments, reason = "a command's parts")]
    fn send_caller_command(
        &mut self,
        now: Nanos,
        call_id: u64,
        target: EntityId,
        destination: MacAddress,
        message: CallMessageType,
        data: &[u8],
        out: &mut Vec<Emission>,
    ) {
        let controller = self.call_controller();
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        side.sequence = side.sequence.wrapping_add(1);
        let header = AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_COMMAND,
            status: 0,
            target_entity_id: target,
            controller_entity_id: controller,
            sequence_id: side.sequence,
        };
        let bytes = encode(&header, message, side.version(), call_id, data);
        side.outgoing.push(Outgoing {
            call_id,
            message,
            sequence_id: side.sequence,
            destination,
            bytes: bytes.clone(),
            tries: 1,
            next_try: now + RETRY_AFTER,
        });
        self.emit(destination, ETHERTYPE, bytes, TURNAROUND, None, out);
    }

    /// Ends a call it placed, and drops its commands still waiting for a
    /// response, except those that end it.
    fn end_placed(&mut self, call_id: u64) {
        if let Some(side) = self.calling.as_mut() {
            side.placed.retain(|call| call.id != call_id);
            side.outgoing
                .retain(|outgoing| outgoing.call_id != call_id || ends_a_call(outgoing.message));
        }
    }

    /// Places a call to the callee the operator chose, with pictures or
    /// with sound alone, permitting a preview or not.
    pub(super) fn place_call(
        &mut self,
        now: Nanos,
        pictures: bool,
        preview: bool,
        out: &mut Vec<Emission>,
    ) {
        let entity = self.entity_id();
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let Some(callee) = side.callee() else {
            return;
        };
        let fault = side.fault;
        side.placed_count += 1;
        let id = if fault == Some(CallFault::ReusesCallId) {
            0x5eed_ca11_0000_0001
        } else {
            call_id(now, side.placed_count)
        };
        let version_3 = side.version() >= 3;
        let with_pictures = pictures
            && side.pics.pictures
            && (!version_3 || callee.flags & probe_flags::PICTURES != 0);
        let preview_ok = preview && side.pics.permits_preview && side.pics.preview;
        let mut flags = 0;
        if !with_pictures && fault != Some(CallFault::NoAudioOnlyFlag) {
            flags |= ring_flags::AUDIO_ONLY;
        }
        let forgets_preview_ok = fault == Some(CallFault::NoPreviewOkFlag) && !with_pictures;
        if preview_ok && !forgets_preview_ok {
            flags |= ring_flags::PREVIEW_OK;
        }
        let class_a = version_3
            && side.pics.class_a
            && (callee.flags & probe_flags::CLASS_A != 0
                || fault == Some(CallFault::CallerClassAUnasked));
        let mut classes = 0;
        if class_a {
            classes |= stream_classes::SOUND_CLASS_A;
        }
        if fault == Some(CallFault::SoundClassBitWrong) {
            classes ^= stream_classes::SOUND_CLASS_A;
        }
        if fault == Some(CallFault::ReservedStreamClassBits) {
            flags |= UNDEFINED_BIT;
            classes |= UNDEFINED_BIT;
        }
        let picture = side
            .home
            .iter()
            .find(|(output, _, _)| *output == PICTURE_OUTPUT)
            .map(|(_, format, _)| CallStream {
                output: PICTURE_OUTPUT,
                format: *format,
            })
            .filter(|_| with_pictures);
        let own = SideStreams {
            streams: CallStreams {
                entity,
                video: picture,
                audio: Some(CallStream {
                    output: SOUND_OUTPUT,
                    format: if class_a {
                        SOUND_CLASS_A
                    } else {
                        SOUND_CLASS_B
                    },
                }),
            },
            stream_classes: version_3.then_some(classes),
            accept_flags: None,
        };
        let data = ring_data(&side.name, version_3.then_some(flags));
        side.placed.push(PlacedCall {
            id,
            callee: callee.entity,
            callee_mac: callee.mac,
            controller: None,
            phase: CallerPhase::Ringing,
            started: now,
            rung_at: None,
            last_heard: now,
            next_alive: None,
            preview_ok: flags & ring_flags::PREVIEW_OK != 0,
            previewing: false,
            previewed: false,
            own,
            callee_streams: None,
        });
        self.send_caller_command(
            now,
            id,
            callee.entity,
            callee.mac,
            CallMessageType::RING,
            &data,
            out,
        );
    }

    /// The operator ends the call it placed last: in silence before
    /// CALL_RINGING (§3.3), with CALL_CANCEL while it rings, and with
    /// CALL_HANG_UP once answered. Whether it had one to end.
    pub(super) fn abandon_placed_call(&mut self, now: Nanos, out: &mut Vec<Emission>) -> bool {
        let reason = self.reason_octet();
        let Some(side) = self.calling.as_ref() else {
            return false;
        };
        let fault = side.fault;
        let Some(call) = side.placed.last().cloned() else {
            return false;
        };
        self.end_placed(call.id);
        let (message, data) = match call.phase {
            CallerPhase::Ringing if fault == Some(CallFault::CancelsBeforeRinging) => {
                (CallMessageType::CANCEL, Vec::new())
            }
            CallerPhase::Rung if fault != Some(CallFault::AbandonsWithoutCancel) => {
                (CallMessageType::CANCEL, Vec::new())
            }
            CallerPhase::InCall if fault != Some(CallFault::HangsUpSilently) => {
                (CallMessageType::HANG_UP, reason)
            }
            _ => return true,
        };
        let (target, destination) = call.controller.unwrap_or((call.callee, call.callee_mac));
        self.send_caller_command(now, call.id, target, destination, message, &data, out);
        true
    }

    /// Answers a command of the callee's in a call it placed.
    #[allow(clippy::too_many_arguments, reason = "a command's parts")]
    pub(super) fn take_caller_command(
        &mut self,
        now: Nanos,
        frame: &Frame,
        command: &AecpHeader,
        message: CallMessageType,
        call_id: u64,
        data: &[u8],
        out: &mut Vec<Emission>,
    ) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let fault = side.fault;
        let version_3 = side.version() >= 3;
        let alive_every = if fault == Some(CallFault::SlowAlive) {
            3 * SECOND
        } else {
            ALIVE_EVERY
        };
        let Some(call) = side.placed.iter_mut().find(|call| call.id == call_id) else {
            return;
        };
        call.last_heard = now;
        let from = (command.controller_entity_id, frame.source);
        let mut ended = false;
        let (status, reply) = match message {
            CallMessageType::RINGING => {
                call.controller = Some(from);
                if call.phase == CallerPhase::Ringing {
                    call.phase = CallerPhase::Rung;
                    call.rung_at = Some(now);
                    call.next_alive = Some(now + alive_every);
                }
                (CallStatus::SUCCESS, call.own.encode())
            }
            CallMessageType::ACCEPT => {
                call.controller.get_or_insert(from);
                let callee = SideStreams::decode(data);
                let follows = if call.previewed {
                    fault == Some(CallFault::ChangesOutputAfterPreview)
                } else {
                    fault != Some(CallFault::SkipsFormatHandshake)
                };
                let stated_sound = callee.and_then(|side| side.streams.audio);
                if let (Some(theirs), Some(ours)) = (stated_sound, call.own.streams.audio.as_mut())
                    && follows
                    && sound_suits(theirs.format)
                {
                    ours.format = theirs.format;
                }
                call.callee_streams = callee;
                call.phase = CallerPhase::InCall;
                call.previewing = false;
                call.rung_at.get_or_insert(now);
                call.next_alive.get_or_insert(now + alive_every);
                (CallStatus::SUCCESS, Vec::new())
            }
            PREVIEW if !version_3 => (CallStatus::NOT_IMPLEMENTED, Vec::new()),
            PREVIEW if call.phase == CallerPhase::InCall => (CallStatus::SUCCESS, Vec::new()),
            PREVIEW if call.preview_ok || fault == Some(CallFault::AllowsUnpermittedPreview) => {
                call.previewing = true;
                call.previewed = true;
                (CallStatus::SUCCESS, Vec::new())
            }
            PREVIEW => (
                CallStatus(tslan_cert_engine::calling::NOT_SUPPORTED),
                Vec::new(),
            ),
            CallMessageType::ALIVE => (CallStatus::SUCCESS, Vec::new()),
            CallMessageType::CANCEL
            | CallMessageType::HANG_UP
            | CallMessageType::DECLINE
            | CallMessageType::BUSY => {
                ended = true;
                (CallStatus::SUCCESS, Vec::new())
            }
            _ => (CallStatus::NOT_IMPLEMENTED, Vec::new()),
        };
        self.emit_call_response(
            frame.source,
            command,
            status.0,
            message,
            call_id,
            &reply,
            TURNAROUND,
            out,
        );
        if ended {
            self.end_placed(call_id);
        }
    }

    /// The callee's response to a command of its own as a caller: a
    /// refused CALL_RING or CALL_ALIVE ends the call (§4.1).
    pub(super) fn take_caller_response(&mut self, now: Nanos, outgoing: &Outgoing, success: bool) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let goes_on = side.fault == Some(CallFault::IgnoresRefusal);
        if let Some(call) = side
            .placed
            .iter_mut()
            .find(|call| call.id == outgoing.call_id)
        {
            call.last_heard = now;
        }
        let refusal_ends = matches!(
            outgoing.message,
            CallMessageType::RING | CallMessageType::ALIVE
        );
        if !success && refusal_ends && !goes_on {
            self.end_placed(outgoing.call_id);
        }
    }

    /// Runs the timers of the calls it placed (§4.1): unreachable after
    /// 20 s without CALL_RINGING, in silence; unanswered 30 s after it,
    /// with CALL_CANCEL; silence after 10 s; and CALL_ALIVE every 2 s.
    pub(super) fn run_caller_timers(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        let Some(side) = self.calling.as_mut() else {
            return;
        };
        let fault = side.fault;
        let keeps_timers = fault != Some(CallFault::IgnoresCallTimers);
        let silence_ends = fault != Some(CallFault::NoSilenceEnd);
        let alive_every = if fault == Some(CallFault::SlowAlive) {
            3 * SECOND
        } else {
            ALIVE_EVERY
        };
        let mut ended = Vec::new();
        let mut to_send = Vec::new();
        for call in &mut side.placed {
            let target = call.controller.unwrap_or((call.callee, call.callee_mac));
            if keeps_timers
                && call.phase == CallerPhase::Ringing
                && now - call.started >= UNREACHABLE
            {
                ended.push(call.id);
                continue;
            }
            if keeps_timers
                && call.phase == CallerPhase::Rung
                && call.rung_at.is_some_and(|rung| now - rung >= UNANSWERED)
            {
                ended.push(call.id);
                to_send.push((call.id, target, CallMessageType::CANCEL));
                continue;
            }
            if silence_ends
                && call.phase != CallerPhase::Ringing
                && now - call.last_heard >= SILENCE
            {
                ended.push(call.id);
                continue;
            }
            if let Some(next) = call.next_alive
                && next <= now
            {
                call.next_alive = Some(now + alive_every);
                to_send.push((call.id, target, CallMessageType::ALIVE));
            }
        }
        for call_id in &ended {
            self.end_placed(*call_id);
        }
        for (call_id, (target, destination), message) in to_send {
            let live = self
                .calling
                .as_ref()
                .is_some_and(|side| side.placed.iter().any(|call| call.id == call_id));
            if live || message == CallMessageType::CANCEL {
                self.send_caller_command(now, call_id, target, destination, message, &[], out);
            }
        }
    }
}
