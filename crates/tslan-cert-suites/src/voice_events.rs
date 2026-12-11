//! Voice Assistant Profile 1.0: voice events (§4.6), from both sides.
//!
//! The endpoint tests cause events with the mute control the PICS names,
//! or by asking the operator, and judge them against the PTP time the
//! endpoint follows: its own, when it leads domain 0, or the tester's,
//! which leads when the endpoint does not. The assistant test sends
//! events from the tester's own endpoint.

use atdecc::AemCommandType;
use atdecc::AemStatus;
use atdecc::EntityId;
use atdecc::control::ControlDescriptor;
use gptp::message::Body;
use tslan_cert_engine::domain1::{TimeEvent, TimePeer};
use tslan_cert_engine::gptp_grandmaster::{Domain0Grandmaster, is_domain0_time};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::voice::{Controller, Event, VoiceCommand, event_type, unsolicited_voice};
use tslan_cert_engine::voice_endpoint::{CommandKind, EndpointPeer};
use tslan_cert_engine::{
    Harness, HarnessError, MILLISECOND, Nanos, OperatorTask, Outcome, SECOND, Verdict, milliseconds,
};

use crate::Pics;
use crate::voice::{
    OBSERVER, OPERATOR_WAIT, Stop, VoiceUnit, finish, note, read_control, served_endpoint,
    set_control,
};

/// The PTP time the DUT follows, as the tester tracks it: the time at
/// one tester instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowedTime {
    pub local: Nanos,
    pub time: Nanos,
}

impl FollowedTime {
    /// The PTP time at tester instant `local`.
    pub fn at(&self, local: Nanos) -> Nanos {
        self.time + (local - self.local)
    }
}

/// Follows the DUT's own domain 0 Sync and Follow_Up, while it leads
/// domain 0. The link delay, a microsecond or less, is left out.
#[derive(Debug, Default)]
struct SyncTracker {
    sync: Option<(u16, Nanos)>,
    followed: Option<FollowedTime>,
}

impl SyncTracker {
    fn take(&mut self, event: &TimeEvent) {
        let TimeEvent::Message { message, time } = event else {
            return;
        };
        if !is_domain0_time(message) {
            return;
        }
        match message.body {
            Body::Sync { .. } => self.sync = Some((message.header.sequence_id, *time)),
            Body::FollowUp { precise_origin } => {
                if let Some((sequence, arrival)) = self.sync
                    && sequence == message.header.sequence_id
                {
                    self.followed = Some(FollowedTime {
                        local: arrival,
                        time: precise_origin.nanos()
                            + gptp::link::correction_nanos(message.header.correction),
                    });
                }
            }
            _ => {}
        }
    }
}

/// How long the tester waits for the DUT to lead domain 0 before it leads
/// itself, and how long it then leads before it causes events.
const DUT_LEADS_WAIT: Nanos = 8 * SECOND;
const TESTER_LEADS: Nanos = 3 * SECOND;

/// gPTP on port 0, and the PTP time the DUT follows.
struct Timescale {
    peer: TimePeer,
    tracker: SyncTracker,
}

impl Timescale {
    /// Runs domain 0 until the tester knows the PTP time the DUT follows:
    /// the DUT's, when it sends Sync as the grandmaster, or else the
    /// tester's, as the grandmaster it then becomes.
    fn learn(harness: &mut dyn Harness, unit: &mut VoiceUnit) -> Result<Self, HarnessError> {
        let mut timescale = Self {
            peer: TimePeer::new(harness, 0),
            tracker: SyncTracker::default(),
        };
        let deadline = harness.now() + DUT_LEADS_WAIT;
        let tracker = &mut timescale.tracker;
        timescale.peer.run_until(harness, deadline, &mut |event| {
            tracker.take(event);
            if tracker.followed.is_some() {
                Control::Stop
            } else {
                Control::Continue
            }
        })?;
        if timescale.tracker.followed.is_some() {
            unit.evidence.push(note(
                harness.now(),
                "the DUT leads domain 0: event times are judged on its time",
            ));
            return Ok(timescale);
        }
        let port = timescale.peer.port();
        timescale.peer.domain0 = Some(Domain0Grandmaster::new(harness, port));
        let deadline = harness.now() + TESTER_LEADS;
        timescale
            .peer
            .run_until(harness, deadline, &mut |_| Control::Continue)?;
        unit.evidence.push(note(
            harness.now(),
            format!(
                "the DUT sent no domain 0 Sync in {} s, so the tester leads domain 0: event times \
                 are judged on its time",
                DUT_LEADS_WAIT / SECOND
            ),
        ));
        Ok(timescale)
    }

    /// The PTP time the DUT follows at tester instant `local`.
    fn at(&self, local: Nanos) -> Nanos {
        match (&self.peer.domain0, self.tracker.followed) {
            (Some(domain0), _) => domain0.time(local),
            (None, Some(followed)) => followed.at(local),
            (None, None) => local,
        }
    }

    /// Runs domain 0 until `until`, or until `enough` distinct events
    /// came, keeping each event the DUT sends the observer and when it
    /// came.
    fn watch(
        &mut self,
        harness: &mut dyn Harness,
        until: Nanos,
        enough: usize,
        arrivals: &mut Vec<(Nanos, Event)>,
    ) -> Result<(), HarnessError> {
        let tracker = &mut self.tracker;
        self.peer.run_until(harness, until, &mut |event| {
            tracker.take(event);
            if let TimeEvent::Other { received, .. } = event
                && let Some((controller, command, data)) = unsolicited_voice(received)
                && controller == OBSERVER
                && command == VoiceCommand::VOICE_EVENT
                && let Ok(voice_event) = Event::decode(&data)
            {
                arrivals.push((received.time, voice_event));
            }
            let mut sequences: Vec<u16> = arrivals
                .iter()
                .map(|(_, voice_event)| voice_event.event_sequence)
                .collect();
            sequences.sort_unstable();
            sequences.dedup();
            if sequences.len() >= enough {
                Control::Stop
            } else {
                Control::Continue
            }
        })?;
        Ok(())
    }
}

/// One copy of an event the DUT sent the observer: when it came, the
/// PTP time the DUT follows then, and the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenEvent {
    pub arrival: Nanos,
    pub time: Nanos,
    pub event: Event,
}

/// What the event tests saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRun {
    /// `last_event_sequence` before the tester caused events.
    pub before: u16,
    /// The PTP time when the tester began to cause them.
    pub caused_from: Nanos,
    /// How many events it caused.
    pub caused: usize,
    /// Each copy of each event that came, in order.
    pub seen: Vec<SeenEvent>,
    /// What VOICE_EVENT returned afterwards.
    pub latest: Event,
    /// `last_event_sequence` afterwards.
    pub last_sequence: u16,
}

/// The first copy of each event, in the order they came.
pub fn distinct(seen: &[SeenEvent]) -> Vec<SeenEvent> {
    let mut first: Vec<SeenEvent> = Vec::new();
    for copy in seen {
        if !first
            .iter()
            .any(|kept| kept.event.event_sequence == copy.event.event_sequence)
        {
            first.push(*copy);
        }
    }
    first
}

/// How far `event_time` may be outside the span from the cause to the
/// event's arrival, for the tester's own timing.
const TIME_SLACK: Nanos = 2 * MILLISECOND;

/// The same event, whatever its number.
fn same_event(one: &Event, other: &Event) -> bool {
    Event {
        event_sequence: 0,
        ..*one
    } == Event {
        event_sequence: 0,
        ..*other
    }
}

/// Why the events of a run break §4.6's numbering and timing, if they
/// do: each event one more than the one before, from
/// `last_event_sequence` on; a repeat with the same fields and number;
/// `event_time` on the PTP time the DUT follows; and VOICE_EVENT and
/// GET_VOICE_STATUS giving the latest event afterwards.
pub fn numbering_problem(run: &EventRun) -> Option<String> {
    let events = distinct(&run.seen);
    let mut previous = run.before;
    for seen in &events {
        let sequence = seen.event.event_sequence;
        let expected = Event::next_sequence(previous);
        if sequence != expected {
            return Some(format!(
                "numbered an event {sequence} after {previous}, where §4.6 numbers it {expected}"
            ));
        }
        previous = sequence;
    }
    for copy in &run.seen {
        for first in &events {
            let same_number = first.event.event_sequence == copy.event.event_sequence;
            if same_number && first.event != copy.event {
                return Some(format!(
                    "sent event {} again with other fields",
                    copy.event.event_sequence
                ));
            }
            if !same_number && same_event(&first.event, &copy.event) {
                return Some(format!(
                    "sent event {} again as event {}, where §4.6 repeats an event only with its \
                     event_sequence",
                    first.event.event_sequence, copy.event.event_sequence
                ));
            }
        }
    }
    for seen in &events {
        let event_time = Nanos::from(seen.event.event_time);
        if event_time < run.caused_from - TIME_SLACK || event_time > seen.time + TIME_SLACK {
            return Some(format!(
                "stamped event {} {:.3} s from the PTP time it follows when the tester caused it, \
                 where §4.6 stamps events on that time",
                seen.event.event_sequence,
                (event_time - run.caused_from) as f64 / SECOND as f64
            ));
        }
    }
    let last = events.last()?;
    if run.latest != last.event {
        return Some(format!(
            "answered VOICE_EVENT with event {} after sending event {}, where it returns the \
             latest event",
            run.latest.event_sequence, last.event.event_sequence
        ));
    }
    (run.last_sequence != last.event.event_sequence).then(|| {
        format!(
            "reported last_event_sequence {} after sending event {}",
            run.last_sequence, last.event.event_sequence
        )
    })
}

/// The latest an event may come after its `event_time`: the 10 ms §4.6
/// recommends, and 1 ms for its way.
const EVENT_PROMPT: Nanos = 11 * MILLISECOND;

/// Why the events of a run break §4.6's recommendation, if they do: each
/// event comes within 10 ms of its `event_time`.
pub fn lateness_problem(run: &EventRun) -> Option<String> {
    distinct(&run.seen).iter().find_map(|seen| {
        let late = seen.time - Nanos::from(seen.event.event_time);
        (late > EVENT_PROMPT).then(|| {
            format!(
                "sent event {} {:.1} ms after its event_time, where §4.6 recommends within 10 ms",
                seen.event.event_sequence,
                milliseconds(late)
            )
        })
    })
}

/// How long the tester watches for events after each setting of the mute
/// control, and for repeats after an event the operator caused.
const MUTE_WATCH: Nanos = 500 * MILLISECOND;
const REPEAT_WATCH: Nanos = 500 * MILLISECOND;

impl VoiceUnit {
    /// Sets the mute control the PICS names to another value and back:
    /// the events that should cause, 2.
    fn toggle_mute(
        &mut self,
        harness: &mut dyn Harness,
        timescale: &mut Timescale,
        index: u16,
        arrivals: &mut Vec<(Nanos, Event)>,
    ) -> Result<usize, Stop> {
        let bytes = read_control(self, harness, index)?;
        let control = ControlDescriptor::decode(&bytes).map_err(|error| {
            self.fail(format!(
                "the DUT's mute CONTROL {index} descriptor does not decode: {error:?}"
            ))
        })?;
        let (Some(scalar), Some(value)) = (control.value_type.scalar(), control.linear().next())
        else {
            return Err(self.inconclusive(format!(
                "the mute CONTROL {index} the PICS names has no linear value to set"
            )));
        };
        let other = if value.current.to_f64() == value.minimum.to_f64() {
            value.maximum
        } else {
            value.minimum
        };
        for setting in [other, value.current] {
            match set_control(self, harness, index, scalar, setting)? {
                Some((status, _, sent)) if status == AemStatus::SUCCESS.0 => {
                    self.evidence.push(note(
                        sent,
                        format!("mute CONTROL {index} set to {}", setting.to_f64()),
                    ));
                }
                _ => {
                    return Err(self.inconclusive(format!(
                        "the DUT would not set the mute CONTROL {index} the PICS names"
                    )));
                }
            }
            let until = harness.now() + MUTE_WATCH;
            timescale.watch(harness, until, usize::MAX, arrivals)?;
        }
        Ok(2)
    }

    /// Asks the operator to cause an event: the events that should
    /// cause, 1.
    fn event_by_operator(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
        timescale: &mut Timescale,
        arrivals: &mut Vec<(Nanos, Event)>,
    ) -> Result<usize, Stop> {
        if let Some(how) = &pics.voice.event_trigger {
            self.evidence.push(note(
                harness.now(),
                format!("its voice event, per the PICS: {how}"),
            ));
        }
        let asked = harness.now();
        self.ask_operator(harness, OperatorTask::CauseVoiceEvent)?;
        timescale.watch(harness, asked + OPERATOR_WAIT, 1, arrivals)?;
        let until = harness.now() + REPEAT_WATCH;
        timescale.watch(harness, until, usize::MAX, arrivals)?;
        Ok(1)
    }
}

/// Learns the PTP time the DUT follows, registers for its notifications,
/// causes events, and reads VOICE_EVENT and GET_VOICE_STATUS after them.
/// An inconclusive stop when fewer events came than were caused.
fn observe_events(harness: &mut dyn Harness, pics: &Pics) -> Result<(VoiceUnit, EventRun), Stop> {
    let mut unit = VoiceUnit::find(harness, pics)?;
    let mut timescale = Timescale::learn(harness, &mut unit)?;
    let mut observer = Controller::new(OBSERVER, 0x7d00);
    unit.register(harness, &mut observer)?;
    let before = unit.status(harness)?.last_event_sequence;
    unit.evidence.push(note(
        harness.now(),
        format!("last_event_sequence {before} before"),
    ));
    let caused_from = timescale.at(harness.now());
    let mut arrivals = Vec::new();
    let caused = match pics.voice.mute_control {
        Some(index) => unit.toggle_mute(harness, &mut timescale, index, &mut arrivals)?,
        None => unit.event_by_operator(harness, pics, &mut timescale, &mut arrivals)?,
    };
    let (_, data) = unit.success(harness, VoiceCommand::VOICE_EVENT, &[])?;
    let latest = Event::decode(&data).map_err(|error| {
        unit.fail(format!(
            "the DUT's VOICE_EVENT response does not decode: {error}"
        ))
    })?;
    let last_sequence = unit.status(harness)?.last_event_sequence;
    unit.deregister(harness, &mut observer)?;
    let seen: Vec<SeenEvent> = arrivals
        .iter()
        .map(|(arrival, event)| SeenEvent {
            arrival: *arrival,
            time: timescale.at(*arrival),
            event: *event,
        })
        .collect();
    let run = EventRun {
        before,
        caused_from,
        caused,
        seen,
        latest,
        last_sequence,
    };
    let events = distinct(&run.seen);
    for seen in &events {
        unit.evidence.push(note(
            seen.arrival,
            format!(
                "event {}: {}, event_time {}, {:.2} ms before it came",
                seen.event.event_sequence,
                event_type::name(seen.event.event_type),
                seen.event.event_time,
                milliseconds(seen.time - Nanos::from(seen.event.event_time))
            ),
        ));
    }
    if events.len() < caused {
        return Err(unit.inconclusive(format!(
            "the DUT sent the registered controller {} events, where the tester caused {caused}",
            events.len()
        )));
    }
    Ok((unit, run))
}

/// VA-24.1.
pub fn events_numbered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (unit, run) = observe_events(harness, pics)?;
        if let Some(problem) = numbering_problem(&run) {
            return Err(unit.fail(format!("the DUT {problem}")));
        }
        let events = distinct(&run.seen);
        Ok(Outcome::pass(
            format!(
                "numbered {} events one apart after last_event_sequence {}, kept repeats \
                 unchanged, and stamped them on the PTP time it follows",
                events.len(),
                run.before
            ),
            unit.evidence,
        ))
    })())
}

/// VA-25.1.
pub fn events_prompt(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    finish((|| {
        let (unit, run) = observe_events(harness, pics)?;
        if let Some(problem) = lateness_problem(&run) {
            return Ok(Outcome::new(
                Verdict::Warn,
                format!("the DUT {problem}"),
                unit.evidence,
            ));
        }
        let latest = distinct(&run.seen)
            .iter()
            .map(|seen| seen.time - Nanos::from(seen.event.event_time))
            .max()
            .unwrap_or(0);
        Ok(Outcome::pass(
            format!(
                "sent each event within {:.2} ms of its event_time",
                milliseconds(latest)
            ),
            unit.evidence,
        ))
    })())
}

/// How long VA-27.1 waits for the assistant to register, watches it
/// before the first event, and watches it after each event.
const REGISTER_WAIT: Nanos = 10 * SECOND;
const BASELINE: Nanos = 3 * SECOND;
const REACTION_WAIT: Nanos = 2 * SECOND;

/// How long the assistant must send nothing of its reaction before the
/// repeat, and how long the tester waits for that.
const QUIET: Nanos = SECOND;
const QUIET_LIMIT: Nanos = 10 * SECOND;

/// The kinds of command `controller` sent the endpoint from `from` on.
fn kinds_since(endpoint: &EndpointPeer, controller: EntityId, from: Nanos) -> Vec<CommandKind> {
    let mut kinds = Vec::new();
    for command in &endpoint.log {
        if command.time >= from
            && command.controller() == controller
            && !kinds.contains(&command.kind)
        {
            kinds.push(command.kind);
        }
    }
    kinds
}

/// A kind of command, for messages.
fn kind_name(kind: CommandKind) -> String {
    match kind {
        CommandKind::Voice(command) => command.name().to_owned(),
        CommandKind::Aem(command_type) => format!("AEM command {:#06x}", command_type.0),
        CommandKind::Other(message_type) => format!("AECP message type {}", message_type.0),
    }
}

/// Runs the endpoint until `controller` has sent none of `reaction` for
/// [`QUIET`]: whether it went quiet within [`QUIET_LIMIT`].
fn wait_quiet(
    endpoint: &mut EndpointPeer,
    harness: &mut dyn Harness,
    controller: EntityId,
    reaction: &[CommandKind],
) -> Result<bool, HarnessError> {
    let limit = harness.now() + QUIET_LIMIT;
    loop {
        let last = endpoint
            .log
            .iter()
            .rev()
            .find(|command| command.controller() == controller && reaction.contains(&command.kind))
            .map_or(0, |command| command.time);
        let now = harness.now();
        if now >= last + QUIET {
            return Ok(true);
        }
        if now >= limit {
            return Ok(false);
        }
        endpoint.run_until(harness, (last + QUIET).min(limit), &mut |_| {
            Control::Continue
        })?;
    }
}

/// VA-27.1.
pub fn repeated_event(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let registration = CommandKind::Aem(AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION);
    finish((|| {
        let (mut endpoint, first) = served_endpoint(harness)?;
        let controller = first.controller();
        let mut evidence = vec![note(
            first.time,
            format!("first contact: {}", first.describe()),
        )];
        if !endpoint.registered.contains(&controller) {
            endpoint.run_until(harness, first.time + REGISTER_WAIT, &mut |command| {
                if command.kind == registration && command.controller() == controller {
                    Control::Stop
                } else {
                    Control::Continue
                }
            })?;
        }
        if !endpoint.registered.contains(&controller) {
            endpoint.send_events_to(controller, first.source);
            evidence.push(note(
                harness.now(),
                format!(
                    "the assistant's controller did not register within {} s; the endpoint sends \
                     it the events anyway, as VA-15.1 judges registration",
                    REGISTER_WAIT / SECOND
                ),
            ));
        }
        let baseline_from = harness.now();
        endpoint.run_until(harness, baseline_from + BASELINE, &mut |_| {
            Control::Continue
        })?;
        let usual = kinds_since(&endpoint, controller, baseline_from);
        let event = endpoint.send_event(harness, event_type::WAKE_WORD)?;
        let sent = harness.now();
        evidence.push(note(
            sent,
            format!("WAKE_WORD event {} sent", event.event_sequence),
        ));
        endpoint.run_until(harness, sent + REACTION_WAIT, &mut |_| Control::Continue)?;
        let reaction: Vec<CommandKind> = kinds_since(&endpoint, controller, sent)
            .into_iter()
            .filter(|kind| !usual.contains(kind))
            .collect();
        if reaction.is_empty() {
            endpoint.depart(harness)?;
            return Ok(Outcome::inconclusive(
                format!(
                    "the assistant sent nothing it does not send anyway in the {} s after a \
                     WAKE_WORD event, so whether it acts on a repeat cannot be seen",
                    REACTION_WAIT / SECOND
                ),
                evidence,
            ));
        }
        let names: Vec<String> = reaction.iter().copied().map(kind_name).collect();
        let names = names.join(", ");
        evidence.push(note(
            harness.now(),
            format!("the assistant reacts with {names}"),
        ));
        if !wait_quiet(&mut endpoint, harness, controller, &reaction)? {
            endpoint.depart(harness)?;
            return Ok(Outcome::inconclusive(
                format!(
                    "the assistant kept sending {names} for {} s after the event, so a repeat's \
                     effect cannot be told from it",
                    QUIET_LIMIT / SECOND
                ),
                evidence,
            ));
        }
        endpoint.repeat_event(harness)?;
        let repeated = harness.now();
        evidence.push(note(
            repeated,
            format!("event {} sent again", event.event_sequence),
        ));
        endpoint.run_until(harness, repeated + REACTION_WAIT, &mut |_| {
            Control::Continue
        })?;
        let again = endpoint
            .log
            .iter()
            .find(|command| {
                command.time >= repeated
                    && command.controller() == controller
                    && reaction.contains(&command.kind)
            })
            .copied();
        if let Some(again) = again {
            endpoint.depart(harness)?;
            evidence.push(note(again.time, again.describe()));
            return Ok(Outcome::fail(
                format!(
                    "the assistant sent {} {:.0} ms after the repeat of event {}, as it did after \
                     the event itself, where §4.6 drops a repeat",
                    kind_name(again.kind),
                    milliseconds(again.time - repeated),
                    event.event_sequence
                ),
                evidence,
            ));
        }
        let next = endpoint.send_event(harness, event_type::WAKE_WORD)?;
        let sent_next = harness.now();
        evidence.push(note(
            sent_next,
            format!("WAKE_WORD event {} sent", next.event_sequence),
        ));
        endpoint.run_until(harness, sent_next + REACTION_WAIT, &mut |_| {
            Control::Continue
        })?;
        endpoint.depart(harness)?;
        let reacted = endpoint.log.iter().any(|command| {
            command.time >= sent_next
                && command.controller() == controller
                && reaction.contains(&command.kind)
        });
        if !reacted {
            return Ok(Outcome::inconclusive(
                format!(
                    "the assistant did not react to the new event {} either, so its silence after \
                     the repeat proves nothing",
                    next.event_sequence
                ),
                evidence,
            ));
        }
        Ok(Outcome::pass(
            format!(
                "the assistant reacted to events {} and {} with {names}, and not to the repeat of \
                 event {}",
                event.event_sequence, next.event_sequence, event.event_sequence
            ),
            evidence,
        ))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(sequence: u16, event_time: u64, arrival: Nanos) -> SeenEvent {
        SeenEvent {
            arrival,
            time: arrival,
            event: Event {
                event_sequence: sequence,
                event_type: event_type::MIC_MUTED,
                event_detail: 0,
                event_time,
                event_span_ns: 0,
            },
        }
    }

    fn run(seen: Vec<SeenEvent>) -> EventRun {
        let latest = seen.last().map_or(Event::default(), |last| last.event);
        EventRun {
            before: 4,
            caused_from: 1_000_000,
            caused: 1,
            last_sequence: latest.event_sequence,
            latest,
            seen,
        }
    }

    #[test]
    fn events_are_numbered_one_apart() {
        let good = run(vec![
            seen(5, 1_000_100, 1_000_500),
            seen(5, 1_000_100, 1_020_500),
            seen(6, 2_000_000, 2_000_400),
        ]);
        assert_eq!(numbering_problem(&good), None);
        let skipped = run(vec![seen(6, 1_000_100, 1_000_500)]);
        assert!(numbering_problem(&skipped).is_some());
        let mut wrapped = run(vec![seen(1, 1_000_100, 1_000_500)]);
        wrapped.before = 0xffff;
        assert_eq!(numbering_problem(&wrapped), None);
    }

    #[test]
    fn a_repeat_keeps_its_number_and_fields() {
        let changed = run(vec![
            seen(5, 1_000_100, 1_000_500),
            seen(5, 1_000_200, 1_020_500),
        ]);
        assert!(numbering_problem(&changed).is_some());
        let renumbered = run(vec![
            seen(5, 1_000_100, 1_000_500),
            seen(6, 1_000_100, 1_020_500),
        ]);
        assert!(numbering_problem(&renumbered).is_some());
    }

    #[test]
    fn event_times_follow_the_ptp_time() {
        let local_clock = run(vec![seen(5, 38_000_000_000, 1_000_500)]);
        assert!(numbering_problem(&local_clock).is_some());
        let mut stale = run(vec![seen(5, 1_000_100, 1_000_500)]);
        stale.latest = Event::default();
        assert!(numbering_problem(&stale).is_some());
    }

    #[test]
    fn events_late_by_over_10_ms_warn() {
        let prompt = run(vec![seen(5, 1_000_000, 1_400_000)]);
        assert_eq!(lateness_problem(&prompt), None);
        let late = run(vec![seen(5, 1_000_000, 31_000_000)]);
        assert!(lateness_problem(&late).is_some());
    }

    #[test]
    fn the_followed_time_runs_with_the_tester() {
        let followed = FollowedTime {
            local: SECOND,
            time: 50 * SECOND,
        };
        assert_eq!(followed.at(3 * SECOND), 52 * SECOND);
    }
}
