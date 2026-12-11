//! How AVB Lite streams travel: unicast to each listener up to the
//! talker's fan-out limit and multicast beyond it, followed by the
//! listener through a change of address, and heard in the media VLAN
//! whether bound or not (LITE-15, LITE-16, LITE-18).

use ::atdecc::DescriptorType;
use tslan_cert_engine::lite::tagged_frame;
use tslan_cert_engine::srp_atdecc;

use super::modes::{ask_vlan, no_operator};
use super::*;

/// How long frames may lag a change of the declared address, or the
/// declaration lag the frames going back to unicast.
const ADDRESS_LAG: Nanos = SECOND;

/// How far a declaration may come before the frames it follows and still
/// count as after them: a couple of the talker's frame periods.
const ORDER_SLACK: Nanos = 2 * MILLISECOND;

/// The DUT's talker stream, as it first declares it to all after falling
/// back, within `wait`.
fn declared_stream(
    peer: &mut LitePeer,
    harness: &mut dyn Harness,
    dut: MacAddress,
    wait: Nanos,
) -> Result<Option<TalkerDeclaration>, HarnessError> {
    let mut stream = None;
    let deadline = harness.now() + wait;
    peer.run_until(harness, deadline, &mut |event| {
        if let LiteEvent::Cvu(seen) = event
            && seen.source == dut
            && seen.to_all()
            && let Some(talker) = seen.declarations.iter().find_map(|declaration| {
                declaration
                    .talker
                    .filter(|_| declaration.declares() && !declaration.failed())
            })
        {
            stream = Some(talker);
            return Control::Stop;
        }
        Control::Continue
    })?;
    Ok(stream)
}

/// What LITE-15.1 sees of the DUT's stream: each frame's arrival and
/// destination, and each address the DUT declares for it.
#[derive(Debug, Default)]
struct TransportWatch {
    frames: Vec<(Nanos, MacAddress)>,
    declared: Vec<(Nanos, MacAddress)>,
}

impl TransportWatch {
    fn take(&mut self, dut: MacAddress, stream: u64, event: &LiteEvent) -> Control {
        match event {
            LiteEvent::Frame(received)
                if received.frame.source == dut
                    && stream_frame(&received.frame).is_some_and(|(id, _)| id == stream) =>
            {
                self.frames
                    .push((received.time, received.frame.destination));
            }
            LiteEvent::Cvu(seen) if seen.source == dut && seen.to_all() => {
                if let Some(talker) = seen
                    .about(stream)
                    .filter(|declaration| declaration.declares())
                    .and_then(|declaration| declaration.talker)
                {
                    self.declared
                        .push((seen.time, MacAddress(talker.destination.0)));
                }
            }
            _ => {}
        }
        Control::Continue
    }

    /// The first frame after `after` to a group address, or to one that
    /// is not.
    fn first_frame(&self, after: Nanos, group: bool) -> Option<(Nanos, MacAddress)> {
        self.frames
            .iter()
            .find(|(time, destination)| *time >= after && (destination.0[0] & 1 != 0) == group)
            .copied()
    }

    /// The first declaration after `after` of a multicast address, or of
    /// the unicast one.
    fn first_declared(&self, after: Nanos, multicast: bool) -> Option<(Nanos, MacAddress)> {
        self.declared
            .iter()
            .find(|(time, destination)| *time >= after && (*destination != UNICAST) == multicast)
            .copied()
    }

    /// The listeners among `listeners` that got no frame since `after`.
    fn unserved(&self, listeners: &[MacAddress], after: Nanos) -> Vec<MacAddress> {
        listeners
            .iter()
            .filter(|listener| {
                !self
                    .frames
                    .iter()
                    .any(|(time, destination)| *time >= after && destination == *listener)
            })
            .copied()
            .collect()
    }
}

/// LITE-15.1: unicast to each listener up to the fan-out limit,
/// multicast beyond it, and back.
pub(super) fn talker_transport(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const DECLARE_WAIT: Nanos = 3 * SECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let before = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status,
        Err(error) => return unreadable(error, evidence),
    };
    let fanout = before.unicast_fanout_limit;
    let allowed = before.flags.contains(LiteFlags::ESCALATION_ALLOWED);
    if fanout == 0 || fanout == u8::MAX {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT reports a unicast fan-out limit of {fanout}, one this test cannot exceed"
            ),
            evidence,
        ));
    }
    match controller.set_escalation(&mut atdecc, harness, 0, true) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Outcome::inconclusive(
                "the DUT would not allow escalation with SET_LITE_CONFIG; LITE-05.1 checks that",
                evidence,
            ));
        }
        Err(error) => return unreadable(error, evidence),
    }
    let media_vlan = before.media_vlan_id;
    let tag = Some(VlanTag::new(MEDIA_PRIORITY, media_vlan));
    let mut peer = LitePeer::new(harness, 0);
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    evidence.push(note(
        harness.now(),
        format!("escalation allowed; link up; the DUT's unicast fan-out limit is {fanout}"),
    ));
    let Some(declared) = declared_stream(&mut peer, harness, dut, DECLARE_WAIT)? else {
        let _ = controller.set_escalation(&mut atdecc, harness, 0, allowed);
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT declared no stream in CVU SRP within {} s of falling back",
                DECLARE_WAIT / SECOND
            ),
            evidence,
        ));
    };
    let stream = declared.stream_id;
    // Unicast copies the link has room for: 75% of it (profile 6).
    let room = (u64::from(before.link_speed) * 1_000_000 * 3 / 4)
        .checked_div(declared.bandwidth(8000))
        .unwrap_or(0);
    let unicast = u8::try_from(room.min(u64::from(fanout))).unwrap_or(fanout);
    if unicast == 0 {
        let _ = controller.set_escalation(&mut atdecc, harness, 0, allowed);
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT's {} Mb/s link has no room for one unicast copy of its stream",
                before.link_speed
            ),
            evidence,
        ));
    }
    let outcome = escalate_and_back(
        &mut peer,
        harness,
        dut,
        stream,
        (unicast, fanout),
        tag,
        &mut evidence,
    )?;
    let listeners: Vec<MacAddress> = (1..=fanout.saturating_add(1)).map(emulated_mac).collect();
    for listener in &listeners {
        peer.withdraw(harness, *listener, stream)?;
    }
    if let Err(error) = controller.set_escalation(&mut atdecc, harness, 0, allowed) {
        return unreadable(error, evidence);
    }
    Ok(outcome.unwrap_or_else(|| {
        Outcome::pass(
            format!(
                "sent one unicast copy to each of {unicast} listeners, escalated to multicast \
                 past its fan-out limit of {fanout} after declaring the address, and went back \
                 to unicast before declaring it once two left"
            ),
            evidence,
        )
    }))
}

/// The steps of LITE-15.1 from the DUT's stream on: the outcome if it
/// fails, or `None`.
fn escalate_and_back(
    peer: &mut LitePeer,
    harness: &mut dyn Harness,
    dut: MacAddress,
    stream: u64,
    (unicast, fanout): (u8, u8),
    tag: Option<VlanTag>,
    evidence: &mut Vec<Evidence>,
) -> Result<Option<Outcome>, HarnessError> {
    const SETTLE: Nanos = 1500 * MILLISECOND;
    const CHANGE_WAIT: Nanos = 2 * SECOND;

    let mut watch = TransportWatch::default();
    let within: Vec<MacAddress> = (1..=unicast).map(emulated_mac).collect();
    for listener in &within {
        peer.listen(harness, *listener, stream, dut, ListenerState::Ready, tag)?;
    }
    let joined = harness.now();
    evidence.push(note(
        joined,
        format!("{unicast} emulated listeners declare Listener Ready for stream {stream:016x}"),
    ));
    peer.run_until(harness, joined + SETTLE, &mut |event| {
        watch.take(dut, stream, event)
    })?;
    let served_from = joined + SETTLE / 2;
    let unserved = watch.unserved(&within, served_from);
    if let Some(listener) = unserved.first() {
        return Ok(Some(Outcome::fail(
            format!(
                "sent no frame of its stream to listener {listener} ({} of {unicast} unserved), \
                 though they fit within its fan-out limit and its link",
                unserved.len()
            ),
            core::mem::take(evidence),
        )));
    }
    if let Some((time, destination)) = watch.first_frame(served_from, true) {
        evidence.push(note(
            time,
            format!("a frame of its stream to {destination}"),
        ));
        return Ok(Some(Outcome::fail(
            format!(
                "sent its stream to the group address {destination} with {unicast} listeners, \
                 which its fan-out limit takes unicast"
            ),
            core::mem::take(evidence),
        )));
    }

    // Listeners up to one more than the limit: the stream escalates.
    let extra = emulated_mac(fanout.saturating_add(1));
    for index in unicast + 1..=fanout.saturating_add(1) {
        peer.listen(
            harness,
            emulated_mac(index),
            stream,
            dut,
            ListenerState::Ready,
            tag,
        )?;
    }
    let escalated = harness.now();
    evidence.push(note(
        escalated,
        format!(
            "{} listeners in all declare Listener Ready, past its fan-out limit",
            fanout.saturating_add(1)
        ),
    ));
    peer.run_until(harness, escalated + CHANGE_WAIT, &mut |event| {
        watch.take(dut, stream, event)
    })?;
    let Some((declared_at, address)) = watch.first_declared(escalated, true) else {
        return Ok(Some(Outcome::fail(
            format!(
                "declared no multicast address within {} s of a listener past its fan-out limit",
                CHANGE_WAIT / SECOND
            ),
            core::mem::take(evidence),
        )));
    };
    evidence.push(note(
        declared_at,
        format!("declares the stream to {address}"),
    ));
    let Some((sent_at, destination)) = watch.first_frame(escalated, true) else {
        return Ok(Some(Outcome::fail(
            format!(
                "declared {address} but sent no frame of its stream to it within {} s",
                CHANGE_WAIT / SECOND
            ),
            core::mem::take(evidence),
        )));
    };
    evidence.push(note(sent_at, format!("first frame to {destination}")));
    if sent_at < declared_at {
        return Ok(Some(Outcome::fail(
            format!(
                "sent its stream to {destination} {:.0} ms before declaring the address; on \
                 escalation the declaration changes first",
                milliseconds(declared_at - sent_at)
            ),
            core::mem::take(evidence),
        )));
    }
    if destination != address || sent_at - declared_at > ADDRESS_LAG {
        return Ok(Some(Outcome::fail(
            format!(
                "after declaring {address}, sent its stream to {destination} {:.0} ms later",
                milliseconds(sent_at - declared_at)
            ),
            core::mem::take(evidence),
        )));
    }

    // Two listeners leave: the rest fit within the limit again.
    let leaving = [extra, emulated_mac(fanout)];
    for listener in leaving {
        peer.withdraw(harness, listener, stream)?;
    }
    let left = harness.now();
    evidence.push(note(left, "two listeners withdraw with Lv"));
    peer.run_until(harness, left + CHANGE_WAIT, &mut |event| {
        watch.take(dut, stream, event)
    })?;
    let Some((unicast_at, _)) = watch.first_frame(left, false) else {
        return Ok(Some(Outcome::fail(
            format!(
                "sent no unicast frame of its stream within {} s of its listeners falling back \
                 within its fan-out limit",
                CHANGE_WAIT / SECOND
            ),
            core::mem::take(evidence),
        )));
    };
    evidence.push(note(unicast_at, "first unicast frame again"));
    if unicast_at - left > ADDRESS_LAG {
        return Ok(Some(Outcome::fail(
            format!(
                "went back to unicast {:.1} s after its listeners fell within its fan-out \
                 limit, later than 1 s",
                seconds(unicast_at - left)
            ),
            core::mem::take(evidence),
        )));
    }
    let Some((undeclared_at, _)) = watch.first_declared(left, false) else {
        return Ok(Some(Outcome::fail(
            format!(
                "still declared a multicast address {} s after going back to unicast",
                CHANGE_WAIT / SECOND
            ),
            core::mem::take(evidence),
        )));
    };
    evidence.push(note(undeclared_at, "declares the unicast address again"));
    if undeclared_at + ORDER_SLACK < unicast_at || undeclared_at - unicast_at > ADDRESS_LAG {
        return Ok(Some(Outcome::fail(
            format!(
                "declared the unicast address {:.0} ms {} its frames went back to unicast; on \
                 the way back the frames change first, the declaration within 1 s",
                milliseconds((undeclared_at - unicast_at).abs()),
                if undeclared_at < unicast_at {
                    "before"
                } else {
                    "after"
                }
            ),
            core::mem::take(evidence),
        )));
    }
    Ok(None)
}

/// A frame of AAF for `stream`, from the tester to `destination`.
fn aaf_frame(
    source: MacAddress,
    destination: MacAddress,
    stream: u64,
    sequence: u8,
    tag: Option<VlanTag>,
) -> tslan_cert_engine::Frame {
    let mut pdu = vec![0; 64];
    pdu[0] = 0x02;
    // sv set, version 0, tv set.
    pdu[1] = 0x81;
    pdu[2] = sequence;
    pdu[4..12].copy_from_slice(&stream.to_be_bytes());
    tagged_frame(
        destination,
        source,
        tag,
        tslan_cert_engine::atdecc::ETHERTYPE,
        &pdu,
    )
}

/// Frames the DUT's stream input 0 has received, when it reports them.
fn frames_received(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Option<u32> {
    let counters =
        srp_atdecc::counters(atdecc, harness, 0, DescriptorType::STREAM_INPUT, 0).ok()?;
    counters.stream_input()?.frames_rx
}

/// Sends `count` frames of `stream` to `destination`, 10 ms apart, while
/// the peer runs: how many went.
fn send_frames(
    peer: &mut LitePeer,
    harness: &mut dyn Harness,
    destination: MacAddress,
    stream: u64,
    count: u8,
    tag: Option<VlanTag>,
    observer: &mut dyn FnMut(&LiteEvent) -> Control,
) -> Result<u32, HarnessError> {
    const SPACING: Nanos = 10 * MILLISECOND;
    let source = harness.mac(0);
    for sequence in 0..count {
        harness.send(0, &aaf_frame(source, destination, stream, sequence, tag))?;
        let next = harness.now() + SPACING;
        peer.run_until(harness, next, observer)?;
    }
    Ok(u32::from(count))
}

/// LITE-16.1: a listener takes its stream unicast and multicast, and
/// follows the talker from one to the other.
pub(super) fn listener_transport(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const READY_WAIT: Nanos = 3 * SECOND;
    const FRAMES: u8 = 50;
    /// Frames that may go missing of each 50, for the DUT's scheduling.
    const MOST_MISSED: u32 = 5;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    let media_vlan = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status.media_vlan_id,
        Err(error) => return unreadable(error, evidence),
    };
    let tag = Some(VlanTag::new(MEDIA_PRIORITY, media_vlan));
    let up = fall_back(harness)?;
    evidence.push(note(up, "the beacon sent, the link up"));
    let mut peer = LitePeer::new(harness, 0);
    let mut watch = ListenerWatch::new(dut, peer.mac());
    let unicast = tester_stream(72, 1, media_vlan);
    let stream = peer.advertise(harness, 0, unicast, tag)?;
    let answer = peer.bind(harness, dut.id, 0, Some(0), &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "CONNECT_RX for its stream input 0", &evidence) {
        return Ok(outcome);
    }
    peer.advertise(harness, 0, unicast, tag)?;
    let bound = harness.now();
    evidence.push(note(
        bound,
        format!("stream input 0 bound to tslan-cert's stream {stream:016x}, declared unicast"),
    ));
    peer.run_until(harness, bound + READY_WAIT, &mut |event| watch.take(event))?;
    match watch.state_after(stream, bound) {
        Some((_, ListenerState::Ready)) => {}
        _ => {
            return Ok(Outcome::inconclusive(
                format!(
                    "the DUT declared no Listener Ready within {} s of being bound; LITE-04.2 \
                     checks its declarations",
                    READY_WAIT / SECOND
                ),
                evidence,
            ));
        }
    }
    let Some(start) = frames_received(&mut atdecc, harness) else {
        return Ok(Outcome::inconclusive(
            "the DUT reports no frames_rx counter for its STREAM_INPUT 0, which shows the frames \
             it takes",
            evidence,
        ));
    };
    let sent = send_frames(
        &mut peer,
        harness,
        dut.mac,
        stream,
        FRAMES,
        tag,
        &mut |event| watch.take(event),
    )?;
    let unicast_count = frames_received(&mut atdecc, harness)
        .unwrap_or(start)
        .wrapping_sub(start);
    evidence.push(note(
        harness.now(),
        format!("{sent} frames to its own address; frames_rx went up by {unicast_count}"),
    ));
    if unicast_count + MOST_MISSED < sent {
        return Ok(Outcome::fail(
            format!("took {unicast_count} of {sent} frames of its stream sent to its own address"),
            evidence,
        ));
    }

    // The talker escalates: the declaration first, then the frames.
    let [a, b, c, _, e, f] = harness.mac(0).0;
    let group = MacAddress([0x91, 0xe0, 0xf0, a ^ b ^ c, e, f]);
    let multicast = TalkerDeclaration {
        destination: ::atdecc::MacAddress(group.0),
        ..unicast
    };
    peer.advertise(harness, 0, multicast, tag)?;
    let moved = harness.now();
    evidence.push(note(
        moved,
        format!("tslan-cert declares its stream to {group}"),
    ));
    peer.run_until(harness, moved + ADDRESS_LAG, &mut |event| watch.take(event))?;
    let before = frames_received(&mut atdecc, harness).unwrap_or(start);
    let sent = send_frames(
        &mut peer,
        harness,
        group,
        stream,
        FRAMES,
        tag,
        &mut |event| watch.take(event),
    )?;
    let group_count = frames_received(&mut atdecc, harness)
        .unwrap_or(before)
        .wrapping_sub(before);
    evidence.push(note(
        harness.now(),
        format!("{sent} frames to {group}; frames_rx went up by {group_count}"),
    ));
    let torn = watch.withdrew(stream, moved);
    let _ = peer.bind(harness, dut.id, 0, None, &mut |_| Control::Continue)?;
    peer.stop_advertising(harness, 0)?;
    if let Some(time) = torn {
        evidence.push(note(time, "Listener withdrawn with Lv"));
        return Ok(Outcome::fail(
            format!(
                "withdrew its Listener declaration {:.1} s after the talker declared a multicast \
                 address, tearing the stream down rather than following it",
                seconds(time - moved)
            ),
            evidence,
        ));
    }
    if group_count + MOST_MISSED < sent {
        return Ok(Outcome::fail(
            format!(
                "took {group_count} of {sent} frames of its stream sent to the multicast address \
                 its talker declared"
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "took {unicast_count} of {sent} frames at its own address and {group_count} of \
             {sent} at {group} after the talker declared it, keeping its Listener declaration"
        ),
        evidence,
    ))
}

/// Binds the DUT's stream input 0 to a stream tslan-cert advertised
/// before, sending no declaration after: when, and whether the DUT
/// declared Listener Ready within `wait`, or the outcome when the bind
/// failed.
fn bind_heard(
    peer: &mut LitePeer,
    harness: &mut dyn Harness,
    dut: Entity,
    stream: u64,
    wait: Nanos,
    evidence: &[Evidence],
) -> Result<Result<(Nanos, Option<ListenerState>), Outcome>, HarnessError> {
    let mut watch = ListenerWatch::new(dut, peer.mac());
    let bound = harness.now();
    let answer = peer.bind(harness, dut.id, 0, Some(0), &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "CONNECT_RX for its stream input 0", evidence) {
        return Ok(Err(outcome));
    }
    peer.run_until(harness, bound + wait, &mut |event| watch.take(event))?;
    let state = watch.state_after(stream, bound).map(|(_, state)| state);
    let _ = peer.bind(harness, dut.id, 0, None, &mut |_| Control::Continue)?;
    Ok(Ok((bound, state)))
}

/// LITE-18.1: an unbound listener hears a talker in its media VLAN, and
/// with media VLAN 0, which the operator sets, takes untagged CVU SRP and
/// untagged frames.
pub(super) fn media_vlan_reception(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const READY_WAIT: Nanos = 3 * SECOND;
    const FRAMES: u8 = 50;
    const MOST_MISSED: u32 = 5;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    let media_vlan = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status.media_vlan_id,
        Err(error) => return unreadable(error, evidence),
    };
    if let Some(outcome) = unbound_steps(harness, dut, media_vlan, READY_WAIT, &mut evidence)? {
        return Ok(outcome);
    }
    if !ask_vlan(harness, 0, &mut evidence) {
        return Ok(no_operator(0, evidence));
    }
    let outcome = untagged_steps(
        harness,
        &mut atdecc,
        dut,
        READY_WAIT,
        FRAMES,
        MOST_MISSED,
        &mut evidence,
    )?;
    if !ask_vlan(harness, media_vlan, &mut evidence) {
        return Ok(no_operator(media_vlan, evidence));
    }
    Ok(outcome.unwrap_or_else(|| {
        Outcome::pass(
            format!(
                "declared Listener Ready for a stream it heard advertised in VLAN {media_vlan} \
                 while unbound, and with media VLAN 0 for one advertised untagged, whose \
                 untagged frames it took"
            ),
            evidence,
        )
    }))
}

/// LITE-18.1 in the DUT's own media VLAN: the outcome if the listener,
/// unbound, did not hear the talker, or `None`.
fn unbound_steps(
    harness: &mut dyn Harness,
    dut: Entity,
    media_vlan: u16,
    ready_wait: Nanos,
    evidence: &mut Vec<Evidence>,
) -> Result<Option<Outcome>, HarnessError> {
    const BEFORE_BIND: Nanos = 1500 * MILLISECOND;

    let tag = Some(VlanTag::new(MEDIA_PRIORITY, media_vlan));
    let up = fall_back(harness)?;
    evidence.push(note(up, "the beacon sent, the link up"));
    let mut peer = LitePeer::new(harness, 0);
    let stream = peer.advertise(harness, 0, tester_stream(72, 1, media_vlan), tag)?;
    let advertised = harness.now();
    evidence.push(note(
        advertised,
        format!(
            "tslan-cert advertises stream {stream:016x} in VLAN {media_vlan}, the DUT's stream \
             input unbound"
        ),
    ));
    peer.run_until(harness, advertised + BEFORE_BIND, &mut |_| {
        Control::Continue
    })?;
    let (bound, state) = match bind_heard(&mut peer, harness, dut, stream, ready_wait, evidence)? {
        Ok(heard) => heard,
        Err(outcome) => return Ok(Some(outcome)),
    };
    peer.stop_advertising(harness, 0)?;
    evidence.push(note(
        bound,
        "stream input 0 bound, with no declaration sent after",
    ));
    if state != Some(ListenerState::Ready) {
        return Ok(Some(Outcome::fail(
            format!(
                "declared {} within {} s of being bound to a stream advertised in its media \
                 VLAN while it was unbound: it did not hear the advertisement",
                state.map_or("nothing", describe_listener),
                ready_wait / SECOND
            ),
            core::mem::take(evidence),
        )));
    }
    Ok(None)
}

/// LITE-18.1 between the operator's two changes: the outcome if it
/// fails, or `None`.
fn untagged_steps(
    harness: &mut dyn Harness,
    atdecc: &mut Atdecc,
    dut: Entity,
    ready_wait: Nanos,
    frames: u8,
    most_missed: u32,
    evidence: &mut Vec<Evidence>,
) -> Result<Option<Outcome>, HarnessError> {
    let up = fall_back(harness)?;
    evidence.push(note(up, "the beacon sent, the link up"));
    let mut peer = LitePeer::new(harness, 0);
    let stream = peer.advertise(harness, 0, tester_stream(72, 1, 0), None)?;
    let mut watch = ListenerWatch::new(dut, peer.mac());
    let answer = peer.bind(harness, dut.id, 0, Some(0), &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "CONNECT_RX for its stream input 0", evidence) {
        return Ok(Some(outcome));
    }
    peer.advertise(harness, 0, tester_stream(72, 1, 0), None)?;
    let bound = harness.now();
    evidence.push(note(
        bound,
        format!("stream input 0 bound to stream {stream:016x}, advertised untagged"),
    ));
    peer.run_until(harness, bound + ready_wait, &mut |event| watch.take(event))?;
    let state = watch.state_after(stream, bound).map(|(_, state)| state);
    if state != Some(ListenerState::Ready) {
        let _ = peer.bind(harness, dut.id, 0, None, &mut |_| Control::Continue)?;
        peer.stop_advertising(harness, 0)?;
        return Ok(Some(Outcome::fail(
            format!(
                "declared {} within {} s of being bound to a stream advertised untagged, with \
                 media VLAN 0",
                state.map_or("nothing", describe_listener),
                ready_wait / SECOND
            ),
            core::mem::take(evidence),
        )));
    }
    let start = frames_received(atdecc, harness);
    let sent = send_frames(
        &mut peer,
        harness,
        dut.mac,
        stream,
        frames,
        None,
        &mut |event| watch.take(event),
    )?;
    let end = frames_received(atdecc, harness);
    let _ = peer.bind(harness, dut.id, 0, None, &mut |_| Control::Continue)?;
    peer.stop_advertising(harness, 0)?;
    if let (Some(start), Some(end)) = (start, end) {
        let taken = end.wrapping_sub(start);
        evidence.push(note(
            harness.now(),
            format!("{sent} untagged frames; frames_rx went up by {taken}"),
        ));
        if taken + most_missed < sent {
            return Ok(Some(Outcome::fail(
                format!("took {taken} of {sent} untagged frames of its stream with media VLAN 0"),
                core::mem::take(evidence),
            )));
        }
    } else {
        evidence.push(note(
            harness.now(),
            "the DUT reports no frames_rx counter; its untagged frames are not counted",
        ));
    }
    Ok(None)
}
