//! Robotics TSCF Streams Profile 1.0, §5: the SR classes, Domains and
//! reservations of a sensor talker's and a motion controller's streams.
//!
//! The tester acts as the DUT's neighbor, a bridge port, with the
//! tester's MSRP. It learns each stream output's stream ID with
//! CONNECT_TX and reads the class of its Talker Advertise from its
//! priority, which is the priority of the class's Domain.
//!
//! A sensor talker's PICS puts a stream output that feeds a control loop
//! in Class C, and its other outputs in Class B or Class A. Every stream
//! output of a motion controller carries setpoint, control or event
//! messages, and so belongs in Class C.

use atdecc::EntityId;
use atdecc::acmp::AcmpStatus;
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::pics::{Role, SrClass};
use tslan_cert_engine::srp::{
    Domain, ListenerState, SrpPeer, StreamFrame, TalkerDeclaration, class_domain, class_interval,
};
use tslan_cert_engine::{Evidence, Harness, HarnessError, Nanos, Outcome, SECOND};

use crate::robotics::duration_text;
use crate::{Observes, Pics, TestCase};

/// The tests of the Robotics TSCF Streams Profile's SR classes.
pub static TESTS: [TestCase; 5] = [
    TestCase {
        id: "TSCF-04.1",
        requirement: "TSCF-04",
        title: "Sensor stream classes and TSpec",
        purpose: "Acts as the DUT's neighbor with MSRP. With Classes A and B declared, each \
            sensor stream must be advertised in its class: Class A for one that feeds a control \
            loop, and the class the PICS gives for the others. Once Class C is declared, a \
            stream that feeds a control loop must move to Class C. With a Listener Ready, the \
            TSpec must cover what it sends: MaxFrameSize at least its largest AVTPDU, and \
            MaxIntervalFrames the AVTPDUs it sends each class measurement interval. Once only \
            Listener Asking Failed comes back, the Class C stream must move to Class A.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: reserved_sensor_talkers,
        ports: 1,
        run: sensor_classes,
    },
    TestCase {
        id: "TSCF-05.1",
        requirement: "TSCF-05",
        title: "Class C Domain of a sensor talker",
        purpose: "Acts as the DUT's neighbor with MSRP and declares Class C on priority 5 and \
            VLAN 3, not the defaults. The sensor stream that feeds a control loop must be \
            advertised and tagged with priority 5 and VLAN 3, and its MaxIntervalFrames must \
            count its AVTPDUs in the 500 µs Class C interval.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: class_c_sensor_talkers,
        ports: 1,
        run: class_c_domain,
    },
    TestCase {
        id: "TSCF-10.1",
        requirement: "TSCF-10",
        title: "Control stream classes",
        purpose: "Acts as the DUT's neighbor with MSRP. With Classes A and B declared, each \
            control stream must be advertised in Class A. Once Class C is declared, it must \
            move to Class C, and once only Listener Asking Failed comes back, to Class A.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: reserved_controllers,
        ports: 1,
        run: control_classes,
    },
    TestCase {
        id: "TSCF-11.1",
        requirement: "TSCF-11",
        title: "Class C Domain of a motion controller",
        purpose: "Acts as the DUT's neighbor with MSRP and declares Class C on priority 5 and \
            VLAN 3, not the defaults. Each control stream must be advertised and tagged with \
            priority 5 and VLAN 3, and its MaxIntervalFrames must count its AVTPDUs in the \
            500 µs Class C interval.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: reserved_controllers,
        ports: 1,
        run: class_c_domain,
    },
    TestCase {
        id: "TSCF-33.1",
        requirement: "TSCF-33",
        title: "Control stream TSpec",
        purpose: "Acts as the DUT's neighbor with MSRP and declares Classes A, B and C. Each \
            control stream must be advertised in Class C, and with a Listener Ready its TSpec \
            must cover what it sends: MaxFrameSize at least its largest AVTPDU, and \
            MaxIntervalFrames the AVTPDUs it sends each 500 µs Class C interval.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: reserved_controllers,
        ports: 1,
        run: controller_tspec,
    },
];

/// How long the DUT has to declare or change a Talker Advertise.
const DECLARE_WAIT: Nanos = 3 * SECOND;

/// How long the DUT has to start a stream once a listener is ready.
const STREAM_WAIT: Nanos = 2 * SECOND;

/// How long the tester captures a stream.
const CAPTURE: Nanos = SECOND;

/// How long the tester holds the link down first, so that the DUT starts
/// from a fresh neighbor.
const LINK_DOWN: Nanos = SECOND;

/// How long the tester waits after the link comes up before it sends
/// CONNECT_TX.
const LINK_SETTLE: Nanos = SECOND;

/// The Class C Domain the tester declares to see the DUT take it: not
/// the default priority 6 and VLAN 2.
const MOVED_CLASS_C: Domain = Domain {
    class_id: 4,
    priority: 5,
    vlan_id: 3,
};

/// Why a test of a TSCF talker's reserved streams does not apply, if it
/// does not.
fn reserved_talkers(pics: &Pics, role: Role, not_role: &'static str) -> Option<&'static str> {
    if !pics.claims("robotics_tscf") {
        return Some("the DUT does not claim the Robotics TSCF Streams Profile");
    }
    if !pics.has_role(role) {
        return Some(not_role);
    }
    if pics.streams.statically_provisioned {
        return Some("the DUT's streams are statically provisioned, so it need not run MRP");
    }
    pics.streams
        .outputs
        .is_empty()
        .then_some("the PICS lists no stream output")
}

fn reserved_sensor_talkers(pics: &Pics) -> Option<&'static str> {
    reserved_talkers(pics, Role::SensorTalker, "the DUT is not a sensor talker")
}

fn class_c_sensor_talkers(pics: &Pics) -> Option<&'static str> {
    reserved_sensor_talkers(pics).or_else(|| {
        (!pics
            .streams
            .outputs
            .iter()
            .any(|output| output.sr_class() == SrClass::C))
        .then_some("the PICS lists no sensor stream that feeds a control loop, in Class C")
    })
}

fn reserved_controllers(pics: &Pics) -> Option<&'static str> {
    reserved_talkers(
        pics,
        Role::MotionController,
        "the DUT is not a motion controller",
    )
}

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// One of the DUT's stream outputs, as the test follows it.
struct Output {
    /// Its STREAM_OUTPUT index.
    index: u16,
    /// Its stream ID, from CONNECT_TX.
    stream_id: u64,
    /// The class it belongs in once its port declares every class.
    class: SrClass,
}

impl Output {
    fn describe(&self) -> String {
        format!("STREAM_OUTPUT {} ({:016x})", self.index, self.stream_id)
    }
}

/// The class each of the DUT's outputs belongs in, from its PICS: Class C
/// for every output of a motion controller, and the PICS's class for a
/// sensor talker's.
fn wanted_classes(pics: &Pics) -> Vec<SrClass> {
    let controller = pics.has_role(Role::MotionController);
    pics.streams
        .outputs
        .iter()
        .map(|output| {
            if controller {
                SrClass::C
            } else {
                output.sr_class()
            }
        })
        .collect()
}

/// The tester's MSRP neighbor and what it learned of the DUT.
struct Session {
    peer: SrpPeer,
    dut: EntityId,
    outputs: Vec<Output>,
    /// The Domain of each class, as the tester declares them.
    domains: Vec<(SrClass, Domain)>,
    evidence: Vec<Evidence>,
}

impl Session {
    /// The Domain the tester gives `class`.
    fn domain(&self, class: SrClass) -> Domain {
        self.domains
            .iter()
            .find(|(declared, _)| *declared == class)
            .map_or(class_domain(class), |(_, domain)| *domain)
    }

    /// The class whose Domain has `priority`, of those declared.
    fn class_of_priority(&self, priority: u8) -> Option<SrClass> {
        self.domains
            .iter()
            .find(|(_, domain)| domain.priority == priority)
            .map(|(class, _)| *class)
    }

    /// A Talker Advertise in words: its priority, VLAN and class.
    fn describe(&self, talker: &TalkerDeclaration) -> String {
        let class = self
            .class_of_priority(talker.priority)
            .map_or("no declared class".to_owned(), |class| {
                format!("Class {class:?}")
            });
        format!(
            "priority {} and VLAN {} ({class})",
            talker.priority, talker.vlan_id
        )
    }
}

/// Declares `domains`, cycles the link, and learns the stream ID of each
/// output in `classes` with CONNECT_TX.
fn open(
    harness: &mut dyn Harness,
    classes: &[SrClass],
    domains: Vec<(SrClass, Domain)>,
) -> Result<Result<Session, Outcome>, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.id,
        Err(error) => {
            return Ok(Err(Outcome::inconclusive(
                format!("no ATDECC entity to connect its stream outputs: {error}"),
                Vec::new(),
            )));
        }
    };
    let mut peer = SrpPeer::new(harness, 0);
    let now = harness.now();
    for (_, domain) in &domains {
        peer.declare_domain(now, *domain);
        if domain.vlan_id != 2 {
            peer.declare_vlan(now, domain.vlan_id);
        }
    }
    peer.cycle_link(harness, LINK_DOWN)?;
    // A port may drop what it sends just after its link comes up, as a
    // veth does until the kernel has its queue ready.
    peer.run_for(harness, LINK_SETTLE)?;
    let mut evidence = Vec::new();
    let mut named = Vec::new();
    for position in 0..classes.len() {
        let index = u16::try_from(position).unwrap_or(u16::MAX);
        let answer = peer
            .connect_dut_talker(harness, dut, index)?
            .filter(|answer| answer.status == AcmpStatus::SUCCESS)
            .map(|answer| answer.stream_id.0)
            .filter(|stream_id| *stream_id != 0);
        named.push(answer);
    }
    let stream_ids = match stream_ids(harness, &mut peer, &named, &mut evidence)? {
        Ok(stream_ids) => stream_ids,
        Err(outcome) => return Ok(Err(outcome)),
    };
    let outputs = stream_ids
        .into_iter()
        .zip(classes)
        .enumerate()
        .map(|(position, (stream_id, class))| Output {
            index: u16::try_from(position).unwrap_or(u16::MAX),
            stream_id,
            class: *class,
        })
        .collect();
    Ok(Ok(Session {
        peer,
        dut,
        outputs,
        domains,
        evidence,
    }))
}

/// The stream ID of each output: the one its CONNECT_TX answer in
/// `named` gives, or else the next of the DUT's advertised streams in
/// stream ID order that no answer named.
fn stream_ids(
    harness: &mut dyn Harness,
    peer: &mut SrpPeer,
    named: &[Option<u64>],
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<u64>, Outcome>, HarnessError> {
    if named.iter().all(Option::is_some) {
        for (index, stream_id) in named.iter().flatten().enumerate() {
            evidence.push(note(
                harness.now(),
                format!("STREAM_OUTPUT {index} sends stream {stream_id:016x}"),
            ));
        }
        return Ok(Ok(named.iter().flatten().copied().collect()));
    }
    let deadline = harness.now() + DECLARE_WAIT;
    let wanted = named.len();
    peer.wait_for(harness, deadline, &mut |peer| {
        peer.registered_talkers().len() >= wanted
    })?;
    let mut spare: Vec<u64> = peer
        .registered_talkers()
        .iter()
        .map(|talker| talker.stream_id)
        .filter(|stream_id| !named.contains(&Some(*stream_id)))
        .collect();
    spare.sort_unstable();
    spare.reverse();
    let mut stream_ids = Vec::new();
    for (index, answer) in named.iter().enumerate() {
        let (stream_id, how) = match answer {
            Some(stream_id) => (*stream_id, "its CONNECT_TX answer"),
            None => match spare.pop() {
                Some(stream_id) => (
                    stream_id,
                    "no CONNECT_TX answer, so the DUT's advertisements in stream ID order",
                ),
                None => {
                    return Ok(Err(Outcome::inconclusive(
                        format!(
                            "STREAM_OUTPUT {index} gave no CONNECT_TX answer, and the DUT \
                             advertises fewer streams than the PICS lists outputs"
                        ),
                        evidence.clone(),
                    )));
                }
            },
        };
        evidence.push(note(
            harness.now(),
            format!("STREAM_OUTPUT {index} sends stream {stream_id:016x}, from {how}"),
        ));
        stream_ids.push(stream_id);
    }
    Ok(Ok(stream_ids))
}

/// Withdraws what the tester declared and disconnects the outputs, so a
/// real DUT is left clean.
fn close(harness: &mut dyn Harness, session: &mut Session) -> Result<(), HarnessError> {
    for output in &session.outputs {
        session
            .peer
            .disconnect_dut_talker(harness, session.dut, output.index)?;
    }
    session.peer.finish(harness)
}

/// Waits for the DUT to advertise `output` in `class`: `Ok` with the
/// advertisement, or the outcome if it does not.
fn expect_class(
    harness: &mut dyn Harness,
    session: &mut Session,
    output: usize,
    class: SrClass,
    situation: &str,
) -> Result<Result<TalkerDeclaration, Outcome>, HarnessError> {
    let domain = session.domain(class);
    let stream_id = session.outputs[output].stream_id;
    let deadline = harness.now() + DECLARE_WAIT;
    let found = session
        .peer
        .wait_for_talker(harness, deadline, &mut |talker| {
            talker.stream_id == stream_id
                && talker.priority == domain.priority
                && talker.vlan_id == domain.vlan_id
        })?;
    if let Some(talker) = found {
        session.evidence.push(note(
            harness.now(),
            format!(
                "{} advertised on {} {situation}",
                session.outputs[output].describe(),
                session.describe(&talker)
            ),
        ));
        return Ok(Ok(talker));
    }
    let evidence = session.evidence.clone();
    let name = session.outputs[output].describe();
    Ok(Err(match session.peer.registered_talker(stream_id) {
        Some(talker) => Outcome::fail(
            format!(
                "{name} is advertised on {} {situation}, not on Class {class:?}'s priority {} \
                 and VLAN {}",
                session.describe(&talker),
                domain.priority,
                domain.vlan_id
            ),
            evidence,
        ),
        None => Outcome::inconclusive(
            format!(
                "the DUT declared no Talker Advertise for {name} {situation}; the AVB Core tests \
                 check that it advertises"
            ),
            evidence,
        ),
    }))
}

/// Declares a Listener Ready for `output` and captures its stream:
/// `Ok` with its frames, or the outcome if none come.
fn capture(
    harness: &mut dyn Harness,
    session: &mut Session,
    output: usize,
) -> Result<Result<Vec<StreamFrame>, Outcome>, HarnessError> {
    let stream_id = session.outputs[output].stream_id;
    session
        .peer
        .declare_listener(harness.now(), stream_id, ListenerState::Ready);
    let deadline = harness.now() + STREAM_WAIT;
    let first = session.peer.wait_for_stream(harness, deadline, stream_id)?;
    let frames = if first.is_some() {
        let until = harness.now() + CAPTURE;
        session.peer.collect_stream(harness, until, stream_id)?
    } else {
        Vec::new()
    };
    session.peer.withdraw_listener(harness.now(), stream_id);
    if frames.len() < 2 {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "{} sent too little to judge within {} of a Listener Ready",
                session.outputs[output].describe(),
                duration_text(STREAM_WAIT + CAPTURE)
            ),
            session.evidence.clone(),
        )));
    }
    Ok(Ok(frames))
}

/// The time between a stream's frames: the mean gap over the capture.
/// Unlike each gap, the mean holds on software time stamps, which bunch
/// frames up.
fn frame_period(frames: &[StreamFrame]) -> Nanos {
    let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
        return 1;
    };
    let gaps = Nanos::try_from(frames.len().saturating_sub(1))
        .unwrap_or(1)
        .max(1);
    ((last.time - first.time) / gaps).max(1)
}

/// The AVTPDUs a stream sends each `interval`, at least 1 (§5.3), from
/// its frame period; a ratio within 2% of a whole number counts as that
/// number.
fn frames_per_interval(period: Nanos, interval: Nanos) -> u32 {
    let ratio = interval as f64 / period as f64;
    let whole = ratio.round();
    let count = if (ratio - whole).abs() <= whole * 0.02 {
        whole
    } else {
        ratio.ceil()
    };
    (count as u32).max(1)
}

/// Checks a Talker Advertise's MaxIntervalFrames against the AVTPDUs its
/// stream sends in its class's interval: a note, or the failure.
fn check_interval_frames(
    name: &str,
    talker: &TalkerDeclaration,
    class: SrClass,
    frames: &[StreamFrame],
) -> Result<String, String> {
    let interval = class_interval(class);
    let period = frame_period(frames);
    let wanted = frames_per_interval(period, interval);
    let declared = u32::from(talker.max_interval_frames);
    let pace = format!(
        "one AVTPDU each {} makes {wanted} each {} Class {class:?} interval",
        duration_text(period),
        duration_text(interval)
    );
    if declared < wanted {
        return Err(format!(
            "{name} declares MaxIntervalFrames {declared}, but {pace}"
        ));
    }
    if declared > wanted {
        return Ok(format!(
            "{name} declares MaxIntervalFrames {declared}, more than it sends: {pace}, as an \
             event stream may"
        ));
    }
    Ok(format!(
        "{name} declares MaxIntervalFrames {declared}: {pace}"
    ))
}

/// Checks a Talker Advertise's MaxFrameSize against the largest AVTPDU of
/// its stream: a note, or the failure.
fn check_frame_size(
    name: &str,
    talker: &TalkerDeclaration,
    frames: &[StreamFrame],
) -> Result<String, String> {
    let largest = frames
        .iter()
        .map(|frame| frame.avtpdu.len())
        .max()
        .unwrap_or(0);
    let declared = usize::from(talker.max_frame_size);
    if declared < largest {
        return Err(format!(
            "{name} declares MaxFrameSize {declared}, but sends AVTPDUs of {largest} octets"
        ));
    }
    Ok(format!(
        "{name} declares MaxFrameSize {declared}, its largest AVTPDU {largest} octets"
    ))
}

/// The tester's Domains of Classes A and B, as their defaults.
fn classes_a_and_b() -> Vec<(SrClass, Domain)> {
    vec![
        (SrClass::A, class_domain(SrClass::A)),
        (SrClass::B, class_domain(SrClass::B)),
    ]
}

/// TSCF-04.1: classes without and with Class C, the TSpec, and the fall
/// back to Class A.
fn sensor_classes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    stream_classes(harness, pics, true)
}

/// TSCF-10.1: classes without and with Class C, and the fall back to
/// Class A.
fn control_classes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    stream_classes(harness, pics, false)
}

/// Brings the DUT's outputs through a port without Class C, with it, and
/// with a failed Class C reservation; with `tspec`, checks each stream's
/// TSpec too.
fn stream_classes(
    harness: &mut dyn Harness,
    pics: &Pics,
    tspec: bool,
) -> Result<Outcome, HarnessError> {
    let classes = wanted_classes(pics);
    let mut session = match open(harness, &classes, classes_a_and_b())? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let result = run_stream_classes(harness, &mut session, tspec)?;
    close(harness, &mut session)?;
    Ok(match result {
        Ok(summary) => Outcome::pass(summary, session.evidence),
        Err(outcome) => outcome,
    })
}

/// The steps of [`stream_classes`]: the summary, or the outcome of the
/// first step that does not pass.
fn run_stream_classes(
    harness: &mut dyn Harness,
    session: &mut Session,
    tspec: bool,
) -> Result<Result<String, Outcome>, HarnessError> {
    for output in 0..session.outputs.len() {
        let wanted = match session.outputs[output].class {
            SrClass::C => SrClass::A,
            class => class,
        };
        if let Err(outcome) = expect_class(
            harness,
            session,
            output,
            wanted,
            "while its port declares no Class C",
        )? {
            return Ok(Err(outcome));
        }
    }
    let class_c = class_domain(SrClass::C);
    session.peer.declare_domain(harness.now(), class_c);
    session.domains.push((SrClass::C, class_c));
    session
        .evidence
        .push(note(harness.now(), "Class C declared"));
    let mut advertised = Vec::new();
    for output in 0..session.outputs.len() {
        let class = session.outputs[output].class;
        match expect_class(
            harness,
            session,
            output,
            class,
            "once its port declares Class C",
        )? {
            Ok(talker) => advertised.push(talker),
            Err(outcome) => return Ok(Err(outcome)),
        }
    }
    if tspec {
        for (output, talker) in advertised.iter().enumerate() {
            let frames = match capture(harness, session, output)? {
                Ok(frames) => frames,
                Err(outcome) => return Ok(Err(outcome)),
            };
            let name = session.outputs[output].describe();
            let class = session.outputs[output].class;
            for check in [
                check_frame_size(&name, talker, &frames),
                check_interval_frames(&name, talker, class, &frames),
            ] {
                match check {
                    Ok(text) => session.evidence.push(note(harness.now(), text)),
                    Err(text) => {
                        return Ok(Err(Outcome::fail(text, session.evidence.clone())));
                    }
                }
            }
        }
    }
    for output in 0..session.outputs.len() {
        if session.outputs[output].class != SrClass::C {
            continue;
        }
        let stream_id = session.outputs[output].stream_id;
        session
            .peer
            .declare_listener(harness.now(), stream_id, ListenerState::AskingFailed);
        let result = expect_class(
            harness,
            session,
            output,
            SrClass::A,
            "after only Listener Asking Failed came back for its Class C stream",
        )?;
        session.peer.withdraw_listener(harness.now(), stream_id);
        if let Err(outcome) = result {
            return Ok(Err(outcome));
        }
    }
    let checked = if tspec {
        "with a TSpec that covers its stream, "
    } else {
        ""
    };
    Ok(Ok(format!(
        "each stream advertised in Class A without Class C, in its own class with it, {checked}\
         and moved to Class A when its Class C reservation failed"
    )))
}

/// TSCF-05.1 and TSCF-11.1: Class C on a moved Domain, and the Class C
/// interval.
fn class_c_domain(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let classes = wanted_classes(pics);
    let mut domains = classes_a_and_b();
    domains.push((SrClass::C, MOVED_CLASS_C));
    let mut session = match open(harness, &classes, domains)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let result = run_class_c_domain(harness, &mut session)?;
    close(harness, &mut session)?;
    Ok(match result {
        Ok(summary) => Outcome::pass(summary, session.evidence),
        Err(outcome) => outcome,
    })
}

/// The steps of [`class_c_domain`]: the summary, or the outcome of the
/// first step that does not pass.
fn run_class_c_domain(
    harness: &mut dyn Harness,
    session: &mut Session,
) -> Result<Result<String, Outcome>, HarnessError> {
    let mut checked = 0;
    for output in 0..session.outputs.len() {
        if session.outputs[output].class != SrClass::C {
            continue;
        }
        let talker = match expect_class(
            harness,
            session,
            output,
            SrClass::C,
            "while its port declares Class C on priority 5 and VLAN 3",
        )? {
            Ok(talker) => talker,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let frames = match capture(harness, session, output)? {
            Ok(frames) => frames,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let name = session.outputs[output].describe();
        if let Some(frame) = frames.iter().find(|frame| {
            frame.tag.is_none_or(|tag| {
                tag.priority != MOVED_CLASS_C.priority || tag.vlan != MOVED_CLASS_C.vlan_id
            })
        }) {
            let tag = frame.tag.map_or("untagged".to_owned(), |tag| {
                format!("tagged priority {} and VLAN {}", tag.priority, tag.vlan)
            });
            return Ok(Err(Outcome::fail(
                format!(
                    "{name}'s frames go out {tag}, not on the Class C Domain's priority 5 and \
                     VLAN 3"
                ),
                session.evidence.clone(),
            )));
        }
        session.evidence.push(note(
            harness.now(),
            format!(
                "{} frames of {name} tagged priority 5 and VLAN 3",
                frames.len()
            ),
        ));
        match check_interval_frames(&name, &talker, SrClass::C, &frames) {
            Ok(text) => session.evidence.push(note(harness.now(), text)),
            Err(text) => return Ok(Err(Outcome::fail(text, session.evidence.clone()))),
        }
        checked += 1;
    }
    Ok(Ok(format!(
        "{checked} Class C stream(s) advertised and tagged on the declared priority 5 and VLAN \
         3, MaxIntervalFrames counted in the {} Class C interval",
        duration_text(class_interval(SrClass::C))
    )))
}

/// TSCF-33.1: each control stream's TSpec in Class C.
fn controller_tspec(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let classes = wanted_classes(pics);
    let mut domains = classes_a_and_b();
    domains.push((SrClass::C, class_domain(SrClass::C)));
    let mut session = match open(harness, &classes, domains)? {
        Ok(session) => session,
        Err(outcome) => return Ok(outcome),
    };
    let result = run_controller_tspec(harness, &mut session)?;
    close(harness, &mut session)?;
    Ok(match result {
        Ok(summary) => Outcome::pass(summary, session.evidence),
        Err(outcome) => outcome,
    })
}

/// The steps of [`controller_tspec`]: the summary, or the outcome of the
/// first step that does not pass.
fn run_controller_tspec(
    harness: &mut dyn Harness,
    session: &mut Session,
) -> Result<Result<String, Outcome>, HarnessError> {
    for output in 0..session.outputs.len() {
        let talker = match expect_class(
            harness,
            session,
            output,
            SrClass::C,
            "while its port declares Class C",
        )? {
            Ok(talker) => talker,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let frames = match capture(harness, session, output)? {
            Ok(frames) => frames,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let name = session.outputs[output].describe();
        for check in [
            check_frame_size(&name, &talker, &frames),
            check_interval_frames(&name, &talker, SrClass::C, &frames),
        ] {
            match check {
                Ok(text) => session.evidence.push(note(harness.now(), text)),
                Err(text) => return Ok(Err(Outcome::fail(text, session.evidence.clone()))),
            }
        }
    }
    Ok(Ok(format!(
        "{} control stream(s) in Class C, each TSpec covering its largest AVTPDU and its \
         AVTPDUs in the {} Class C interval",
        session.outputs.len(),
        duration_text(class_interval(SrClass::C))
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tslan_cert_engine::{MICROSECOND, MILLISECOND};

    #[test]
    fn frames_per_interval_rounds_near_whole_ratios() {
        assert_eq!(frames_per_interval(250 * MICROSECOND, 500 * MICROSECOND), 2);
        assert_eq!(frames_per_interval(251 * MICROSECOND, 500 * MICROSECOND), 2);
        assert_eq!(frames_per_interval(4 * MILLISECOND, 500 * MICROSECOND), 1);
        assert_eq!(frames_per_interval(300 * MICROSECOND, 500 * MICROSECOND), 2);
        assert_eq!(frames_per_interval(100 * MICROSECOND, 500 * MICROSECOND), 5);
    }
}
