//! AVB Core Profile 0.9: stream reservation, CORE-07 to CORE-25 (§3, §4).
//!
//! The tester is the DUT's neighbor: a bridge port's MSRP and MVRP
//! ([`SrpPeer`]), with a gPTP neighbor so that the DUT stays asCapable,
//! and an ATDECC controller and talker where a test needs one. Tests of
//! "a device that takes part in stream reservation" run on talkers and
//! listeners for now; bridges come later.

use std::collections::BTreeSet;

use atdecc::acmp::{AcmpMessageType, AcmpStatus, Acmpdu};
use atdecc::{DescriptorType, EntityId};
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::pics::{Advertise, StreamPortPics};
use tslan_cert_engine::restart::{self, Restarting};
use tslan_cert_engine::srp::{
    AafHeader, AafLayout, Application, Domain, Event, ListenerState, Mrpdu, SrpEvent, SrpPeer,
    StreamFrame, TalkerDeclaration, TesterStream, aaf_builder, aaf_format, attribute,
    avtp_stream_id, class_domain, class_interval, class_intervals, leave_all_pdu, mrpdu_of, mvrp,
};
use tslan_cert_engine::voice;
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, Verdict, milliseconds,
};

use crate::{Observes, Pics, Role, SrClass, TestCase, UntestedRequirement};

/// The stream reservation requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[];

/// The stream reservation tests.
pub static TESTS: [TestCase; 24] = [
    TestCase {
        id: "CORE-07.1",
        requirement: "CORE-07",
        title: "MRP periodic, LeaveAll and join timers",
        purpose: "After a link cycle, with the tester declaring nothing and sending no LeaveAll, \
            checks that the DUT's MSRP periodic transmissions come every 900 to 1500 ms and its \
            LeaveAll every 9.5 to 15.5 s; then sends LeaveAll three times and checks that the \
            DUT declares again within 240 ms each time.",
        observes: Observes::Wire,
        duration_seconds: 45,
        applies: srp_devices,
        ports: 1,
        run: mrp_timers,
    },
    TestCase {
        id: "CORE-08.1",
        requirement: "CORE-08",
        title: "EndMark before padding",
        purpose: "Collects the DUT's MSRP and MVRP MRPDUs for 3 s, or until one is short enough \
            to need padding, up to 16 s, and checks that each one with octets after its last \
            message ends its messages with an EndMark of 0x0000.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: srp_devices,
        ports: 1,
        run: end_mark,
    },
    TestCase {
        id: "CORE-09.1",
        requirement: "CORE-09",
        title: "Declarations split into MRPDUs",
        purpose: "For a talker whose Talker Advertise declarations do not fit in one MRPDU, \
            checks for 3 s that no MRPDU is longer than 1500 octets and that every stream output \
            is advertised.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: crowded_talkers,
        ports: 1,
        run: split_mrpdus,
    },
    TestCase {
        id: "CORE-10.1",
        requirement: "CORE-10",
        title: "LeaveTime and immediate Leave",
        purpose: "Withdraws a Talker Advertise the DUT listens to, or a Listener Ready the DUT \
            streams to, and checks that the DUT reacts within 1.25 s; then withdraws the Domain \
            of a stream the DUT sends and declares it again 190 ms later, and checks that the \
            stream does not stop.",
        observes: Observes::Wire,
        duration_seconds: 20,
        applies: stream_devices,
        ports: 1,
        run: leave_time,
    },
    TestCase {
        id: "CORE-11.1",
        requirement: "CORE-11",
        title: "Discards after an invalid field",
        purpose: "Sends an MRPDU whose Listener vector list has a ThreePackedEvent of 255, \
            followed by a Listener Ready for the DUT's stream, and checks that the DUT does not \
            start the stream; then declares Listener Ready properly to show that it would.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: stream_talkers,
        ports: 1,
        run: invalid_field,
    },
    TestCase {
        id: "CORE-12.1",
        requirement: "CORE-12",
        title: "Domain declared without gPTP",
        purpose: "Cycles the link and answers none of the DUT's Pdelay_Req, so that it cannot be \
            asCapable, and checks that it declares an MSRP Domain within 4 s all the same.",
        observes: Observes::Wire,
        duration_seconds: 6,
        applies: srp_devices,
        ports: 1,
        run: domain_without_gptp,
    },
    TestCase {
        id: "CORE-13.1",
        requirement: "CORE-13",
        title: "Domain defaults, then adopted",
        purpose: "With no Domain from the tester, checks that the DUT declares the Domain of each \
            SR class it supports with the default priority and VLAN 2; then declares a Domain on \
            VLAN 7 and checks that the DUT takes it up.",
        observes: Observes::Wire,
        duration_seconds: 15,
        applies: domain_endpoints,
        ports: 1,
        run: domain_defaults,
    },
    TestCase {
        id: "CORE-14.1",
        requirement: "CORE-14",
        title: "tu set on a grandmaster change",
        purpose: "Plays domain 0's grandmaster and has the DUT stream its first stream output to \
            the tester. Once its frames have had tu clear for 1 s, hands grandmastership to \
            another clock, as a bridge relaying a new grandmaster's Announce would: the DUT \
            must set tu in a frame of the stream within 100 ms of that Announce. tu is read as \
            AAF, CVF and RVF carry it.",
        observes: Observes::Wire,
        duration_seconds: 20,
        applies: media_clock_talkers,
        ports: 1,
        run: tu_on_change,
    },
    TestCase {
        id: "CORE-15.1",
        requirement: "CORE-15",
        title: "MVRP join before streaming",
        purpose: "Cycles the link, has the DUT stream to the tester, and checks that the DUT \
            declared the stream's VLAN through MVRP before the stream's first frame.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: stream_talkers,
        ports: 1,
        run: vlan_before_stream,
    },
    TestCase {
        id: "CORE-16.1",
        requirement: "CORE-16",
        title: "TSpec matches the stream",
        purpose: "Has the DUT stream to the tester for 300 ms and checks that its MaxFrameSize \
            is the stream's largest AVTPDU, that its MaxIntervalFrames covers the frames it \
            sends, and that no span of 1, 2, 4 or 8 class measurement intervals holds more \
            frames than it declares, give or take one. On software time stamps, which bunch \
            frames up, too many frames in a span is inconclusive.",
        observes: Observes::Wire,
        duration_seconds: 8,
        applies: stream_talkers,
        ports: 1,
        run: tspec,
    },
    TestCase {
        id: "CORE-17.1",
        requirement: "CORE-17",
        title: "Stream IDs kept across a restart",
        purpose: "Notes the stream IDs the DUT advertises, restarts it with ATDECC REBOOT or \
            asks the operator to, and checks that it advertises the same stream IDs when it \
            comes back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 85,
        applies: restart_talkers,
        ports: 1,
        run: stream_ids_after_restart,
    },
    TestCase {
        id: "CORE-18.1",
        requirement: "CORE-18",
        title: "Every stream output advertised",
        purpose: "Checks that the DUT advertises every stream output its PICS lists and keeps \
            them advertised; for a talker that advertises when probed, probes each output first \
            and checks that the advertisements last 10 s.",
        observes: Observes::Wire,
        duration_seconds: 15,
        applies: stream_talkers,
        ports: 1,
        run: all_advertised,
    },
    TestCase {
        id: "CORE-19.1",
        requirement: "CORE-19",
        title: "Streams on Listener Ready alone",
        purpose: "Declares Listener Ready, then Listener Ready Failed, for a stream the DUT \
            advertises, with no ACMP command, and checks that the DUT starts streaming on each \
            and stops within 8 s of the Listener's Leave.",
        observes: Observes::Wire,
        duration_seconds: 25,
        applies: stream_talkers,
        ports: 1,
        run: streams_on_listener,
    },
    TestCase {
        id: "CORE-20.1",
        requirement: "CORE-20",
        title: "CONNECT_TX answers stream fields",
        purpose: "Sends CONNECT_TX for the DUT's first stream output while it is not streaming, \
            and checks that the answer gives the stream ID, destination and VLAN that the DUT \
            advertises for it.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: stream_talkers,
        ports: 1,
        run: connect_tx_fields,
    },
    TestCase {
        id: "CORE-21.1",
        requirement: "CORE-21",
        title: "MVRP join for a bound stream",
        purpose: "Binds the DUT's first stream input to a tester stream on VLAN 7 and checks \
            that the DUT declares VLAN 7 through MVRP once it takes the stream.",
        observes: Observes::Wire,
        duration_seconds: 16,
        applies: stream_listeners,
        ports: 1,
        run: listener_vlan,
    },
    TestCase {
        id: "CORE-22.1",
        requirement: "CORE-22",
        title: "Bindings kept across a restart",
        purpose: "Binds the DUT's first stream input to a tester stream (a voice endpoint's \
            playback input, as GET_VOICE_CAPABILITIES gives it), restarts the DUT with ATDECC \
            REBOOT or asks the operator to, and checks that it declares Listener Ready for the \
            stream again with no new binding.",
        observes: Observes::WireAndManagement,
        duration_seconds: 100,
        applies: restart_listeners,
        ports: 1,
        run: bindings_after_restart,
    },
    TestCase {
        id: "CORE-36.1",
        requirement: "CORE-36",
        title: "Stream goes on without a grandmaster",
        purpose: "Plays domain 0's grandmaster and has the DUT stream its first stream output to \
            the tester, then stops its Announce and Sync, so the DUT loses the grandmaster. For \
            6 s the stream must go on with no sequence_num missing and no gap between frames \
            20 ms over its widest in the second before: its media clock held, no samples lost. A listener's media clock, \
            the other half of the requirement, shows only at its outputs and is not checked.",
        observes: Observes::Wire,
        duration_seconds: 22,
        applies: media_clock_talkers,
        ports: 1,
        run: stream_through_loss,
    },
    TestCase {
        id: "CORE-37.1",
        requirement: "CORE-37",
        title: "tu held 250 ms after a change",
        purpose: "Hands domain 0's grandmastership to another clock as CORE-14.1 does, and \
            checks that every frame of the DUT's stream has tu set for 250 ms from the first \
            that sets it.",
        observes: Observes::Wire,
        duration_seconds: 20,
        applies: media_clock_talkers,
        ports: 1,
        run: tu_held,
    },
    TestCase {
        id: "CORE-40.1",
        requirement: "CORE-40",
        title: "Asking Failed on a Talker Failed",
        purpose: "Declares a tester stream as Talker Failed and binds the DUT's first stream \
            input to it, answering its probe: the DUT must declare Listener Asking Failed \
            within 2 s of the binding. Then declares the stream's Talker Advertise in its \
            place: the DUT must turn to Listener Ready within 5 s.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: stream_listeners,
        ports: 1,
        run: asking_failed,
    },
    TestCase {
        id: "CORE-41.1",
        requirement: "CORE-41",
        title: "New stream ID from a probe answer",
        purpose: "Binds the DUT's first stream input to a tester stream and waits for Listener \
            Ready. Then withdraws the stream and advertises it under a new stream ID, and binds \
            the input again with CONNECT_RX, answering the DUT's probe with the new ID: the DUT \
            must store it and declare Listener Ready for the new stream within 5 s.",
        observes: Observes::Wire,
        duration_seconds: 15,
        applies: stream_listeners,
        ports: 1,
        run: new_stream_id,
    },
    TestCase {
        id: "CORE-23.1",
        requirement: "CORE-23",
        title: "Listener Ready on a late advertise",
        purpose: "Binds the DUT's first stream input to a tester stream that is not advertised \
            yet, advertises it 3 s later, and checks that the DUT declares Listener Ready with no \
            further command.",
        observes: Observes::Wire,
        duration_seconds: 15,
        applies: stream_listeners,
        ports: 1,
        run: late_advertise,
    },
    TestCase {
        id: "CORE-24.1",
        requirement: "CORE-24",
        title: "Wrong-format AVTPDUs discarded",
        purpose: "Sends the DUT's first stream input AAF in its own format, then in another \
            sample rate, and checks with GET_COUNTERS that the DUT counts each frame of the \
            other format as unsupported.",
        observes: Observes::WireAndManagement,
        duration_seconds: 16,
        applies: stream_listeners,
        ports: 1,
        run: wrong_format,
    },
    TestCase {
        id: "CORE-25.1",
        requirement: "CORE-25",
        title: "Probes an unadvertised talker",
        purpose: "Binds the DUT's first stream input to a tester stream that is never \
            advertised, and checks that the DUT sends CONNECT_TX to the tester every 3 to 5 s.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: stream_listeners,
        ports: 1,
        run: probes,
    },
    TestCase {
        id: "CORE-44.1",
        requirement: "CORE-44",
        title: "LeaveTime of 5 s, with immediate Leave",
        purpose: "Withdraws a Talker Advertise the DUT listens to, or a Listener Ready the DUT \
            streams to, with a Leave, and checks that the DUT reacts within 600 ms. Declares it \
            again, then stops declaring it with no Leave and sends a LeaveAll: the DUT must \
            keep it for 4.5 to 7.5 s. AVB Core §3.1 recommends both, so a miss warns.",
        observes: Observes::Wire,
        duration_seconds: 25,
        applies: stream_devices,
        ports: 1,
        run: long_leave_time,
    },
];

// ---------------------------------------------------------------------
// Which devices the tests apply to

/// A talker or listener that runs MRP: one whose streams are not all
/// statically provisioned.
fn srp_devices(pics: &Pics) -> Option<&'static str> {
    if !pics.is_endpoint() {
        return Some("the DUT is neither a talker nor a listener");
    }
    pics.streams
        .statically_provisioned
        .then_some("the DUT's streams are statically provisioned, so it need not run MRP")
}

/// A talker or listener that runs MRP and supports an SR class.
fn domain_endpoints(pics: &Pics) -> Option<&'static str> {
    srp_devices(pics).or_else(|| {
        pics.sr_classes
            .is_empty()
            .then_some("the PICS lists no SR class")
    })
}

/// A talker that runs MRP, with a stream output.
pub(crate) fn stream_talkers(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Talker) {
        return Some("the DUT is not a talker");
    }
    srp_devices(pics).or_else(|| {
        pics.streams
            .outputs
            .is_empty()
            .then_some("the PICS lists no stream output")
    })
}

/// A listener that runs MRP, with a stream input.
pub(crate) fn stream_listeners(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Listener) {
        return Some("the DUT is not a listener");
    }
    srp_devices(pics).or_else(|| {
        pics.streams
            .inputs
            .is_empty()
            .then_some("the PICS lists no stream input")
    })
}

/// A talker with a stream output, or a listener with a stream input.
fn stream_devices(pics: &Pics) -> Option<&'static str> {
    match (stream_talkers(pics), stream_listeners(pics)) {
        (Some(_), Some(_)) => Some(
            "the PICS lists no stream output of a talker or stream input of a listener, whose \
             streams would show a Leave taking effect",
        ),
        _ => None,
    }
}

/// Why a test that restarts the DUT does not apply, if it does not.
fn restartable(pics: &Pics) -> Option<&'static str> {
    restart::restartable(pics.restart)
}

fn restart_talkers(pics: &Pics) -> Option<&'static str> {
    stream_talkers(pics).or_else(|| restartable(pics))
}

fn restart_listeners(pics: &Pics) -> Option<&'static str> {
    stream_listeners(pics).or_else(|| restartable(pics))
}

/// The octets one Talker Advertise takes in an MRPDU: a vector header, its
/// first value and its events.
const ADVERTISE_OCTETS: usize = 28;

/// A talker whose Talker Advertise declarations take more than one MRPDU.
fn crowded_talkers(pics: &Pics) -> Option<&'static str> {
    stream_talkers(pics).or_else(|| {
        (pics.streams.outputs.len() * ADVERTISE_OCTETS + 32 <= 1500).then_some(
            "the DUT's Talker Advertise declarations fit in one MRPDU, so it need not split them",
        )
    })
}

/// AVTP stream subtypes whose `tu` the tests of §2.3 read, as bit 0 of
/// the fourth octet: AAF, CVF and RVF.
const TU_SUBTYPES: [u8; 3] = [0x02, 0x03, 0x07];

/// A talker that runs MRP, whose first stream output carries `tu` where
/// these tests read it.
fn media_clock_talkers(pics: &Pics) -> Option<&'static str> {
    stream_talkers(pics).or_else(|| {
        let subtype = pics
            .streams
            .outputs
            .first()
            .and_then(|port| port.stream_format(&pics.audio))
            .map(|format| (format.0 >> 56) as u8 & 0x7f);
        (!subtype.is_some_and(|subtype| TU_SUBTYPES.contains(&subtype))).then_some(
            "the DUT's first stream output is not AAF, CVF or RVF, whose tu these tests read",
        )
    })
}

// ---------------------------------------------------------------------
// Shared steps

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// A stream ID as it is written: 16 hex digits.
fn id(stream_id: u64) -> String {
    format!("{stream_id:016x}")
}

/// The SR classes the DUT supports, or Class A when the PICS lists none.
fn classes(pics: &Pics) -> Vec<SrClass> {
    if pics.sr_classes.is_empty() {
        vec![SrClass::A]
    } else {
        pics.sr_classes.iter().copied().collect()
    }
}

/// A neighbor that declares the Domain of each class the DUT supports.
pub(crate) fn neighbor(harness: &mut dyn Harness, pics: &Pics) -> SrpPeer {
    let mut peer = SrpPeer::new(harness, 0);
    let now = harness.now();
    for class in classes(pics) {
        peer.declare_domain(now, class_domain(class));
    }
    peer
}

/// The DUT's entity ID, as ADP finds it.
pub(crate) fn dut_entity(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
) -> Result<EntityId, Outcome> {
    atdecc
        .entity(harness, 0)
        .map(|entity| entity.id)
        .map_err(|error| {
            Outcome::inconclusive(
                format!("the DUT's ATDECC entity cannot be found: {error}"),
                Vec::new(),
            )
        })
}

/// The Talker Advertise declarations the tester registers from the DUT.
fn advertised(peer: &SrpPeer) -> Vec<TalkerDeclaration> {
    peer.registered_talkers()
        .into_iter()
        .filter(|talker| talker.failure.is_none())
        .collect()
}

/// Waits until the DUT advertises at least `count` streams, or
/// `deadline`, and gives those it advertises.
fn wait_advertised(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    deadline: Nanos,
    count: usize,
) -> Result<Vec<TalkerDeclaration>, HarnessError> {
    peer.wait_for(harness, deadline, &mut |peer| {
        advertised(peer).len() >= count
    })?;
    Ok(advertised(peer))
}

/// The SR class of a stream the DUT advertises, from its priority.
fn class_of(pics: &Pics, declaration: &TalkerDeclaration) -> SrClass {
    classes(pics)
        .into_iter()
        .find(|class| class_domain(*class).priority == declaration.priority)
        .unwrap_or(SrClass::A)
}

/// Probes stream output 0 with CONNECT_TX, which also starts a talker
/// that waits for one, waits for the DUT's Talker Advertise, and declares
/// Listener Ready for the stream: the one CONNECT_TX named, or the first
/// advertised. `None` if the DUT advertises nothing in 10 s.
fn connect_first_output(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
) -> Result<Option<TalkerDeclaration>, HarnessError> {
    let answer = peer.connect_dut_talker(harness, dut, 0)?;
    let named = answer
        .filter(|answer| answer.status == AcmpStatus::SUCCESS)
        .map(|answer| answer.stream_id.0)
        .filter(|stream_id| *stream_id != 0);
    let deadline = harness.now() + 10 * SECOND;
    let talkers = wait_advertised(peer, harness, deadline, 1)?;
    let chosen = talkers
        .iter()
        .find(|talker| Some(talker.stream_id) == named)
        .or_else(|| talkers.first())
        .copied();
    if let Some(talker) = chosen {
        peer.declare_listener(harness.now(), talker.stream_id, ListenerState::Ready);
    }
    Ok(chosen)
}

/// What the DUT's talker gives a test that has it stream: the stream, and
/// its first frame's arrival.
pub(crate) struct DutStream {
    declaration: TalkerDeclaration,
    first_frame: Nanos,
}

/// Has the DUT stream its first stream output to the tester, or gives the
/// outcome that says why it cannot.
pub(crate) fn start_dut_stream(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<DutStream, Outcome>, HarnessError> {
    let Some(declaration) = connect_first_output(peer, harness, dut)? else {
        return Ok(Err(Outcome::inconclusive(
            "the DUT advertised no stream in 10 s, so it cannot be made to stream",
            std::mem::take(evidence),
        )));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "Listener Ready for stream {}, on VLAN {}",
            id(declaration.stream_id),
            declaration.vlan_id
        ),
    ));
    let deadline = harness.now() + 5 * SECOND;
    let Some(first_frame) = peer.wait_for_stream(harness, deadline, declaration.stream_id)? else {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "the DUT did not stream {} within 5 s of Listener Ready and CONNECT_TX",
                id(declaration.stream_id)
            ),
            std::mem::take(evidence),
        )));
    };
    evidence.push(note(first_frame, "the stream's first frame"));
    Ok(Ok(DutStream {
        declaration,
        first_frame,
    }))
}

/// A tester stream for the DUT's stream input `input`: in its format and
/// class, on `vlan`.
pub(crate) fn tester_stream(
    peer: &SrpPeer,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    input: u16,
    vlan: u16,
) -> TesterStream {
    let port = pics
        .streams
        .inputs
        .get(usize::from(input))
        .cloned()
        .unwrap_or_else(StreamPortPics::default);
    let class = port.sr_class();
    // The format the input is set to now, as GET_STREAM_FORMAT gives it,
    // else the PICS's.
    let format = atdecc
        .stream_format(harness, 0, DescriptorType::STREAM_INPUT, input)
        .ok()
        .or_else(|| port.stream_format(&pics.audio))
        .unwrap_or_else(|| aaf_format(48_000, 2, class_intervals(class)));
    let domain = Domain {
        vlan_id: vlan,
        ..class_domain(class)
    };
    TesterStream::aaf(peer.mac(), 0, domain, format)
}

/// Binds the DUT's stream input 0 to the tester's stream output 0, or
/// gives the outcome that says why it cannot.
pub(crate) fn bind_first_input(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<(), Outcome>, HarnessError> {
    bind_input(peer, harness, dut, 0, evidence)
}

/// Binds the DUT's stream input `input` to the tester's stream output 0,
/// or gives the outcome that says why it cannot.
pub(crate) fn bind_input(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    input: u16,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<(), Outcome>, HarnessError> {
    let answer = peer.bind_dut_listener(harness, dut, input, 0)?;
    match answer {
        Some(answer) if answer.status == AcmpStatus::SUCCESS => {
            evidence.push(note(
                harness.now(),
                format!(
                    "bound the DUT's stream input {input} to the tester's stream with CONNECT_RX"
                ),
            ));
            Ok(Ok(()))
        }
        Some(answer) => Ok(Err(Outcome::inconclusive(
            format!("the DUT refused CONNECT_RX with status {}", answer.status.0),
            std::mem::take(evidence),
        ))),
        None => Ok(Err(Outcome::inconclusive(
            "the DUT did not answer CONNECT_RX",
            std::mem::take(evidence),
        ))),
    }
}

/// Waits up to 10 s for the DUT's Listener Ready, or Ready Failed, for
/// `stream_id`, or gives the outcome that says it did not come.
pub(crate) fn wait_listener_ready(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    stream_id: u64,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<(), Outcome>, HarnessError> {
    let deadline = harness.now() + 10 * SECOND;
    let ready = [ListenerState::Ready, ListenerState::ReadyFailed];
    match peer.wait_for_listener(harness, deadline, stream_id, &ready)? {
        Some(_) => {
            evidence.push(note(harness.now(), "the DUT declares Listener Ready"));
            Ok(Ok(()))
        }
        None => Ok(Err(Outcome::inconclusive(
            format!(
                "the DUT declared no Listener Ready for the tester's stream {} in 10 s, so it is \
                 not taking it",
                id(stream_id)
            ),
            std::mem::take(evidence),
        ))),
    }
}

/// Undoes a binding and the tester's declarations, tidily for a real DUT.
pub(crate) fn tidy_listener(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
) -> Result<(), HarnessError> {
    tidy_input(peer, harness, dut, 0)
}

/// Undoes the binding of stream input `input` and the tester's
/// declarations.
pub(crate) fn tidy_input(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    input: u16,
) -> Result<(), HarnessError> {
    peer.unbind_dut_listener(harness, dut, input)?;
    peer.finish(harness)
}

/// The stream input a test binds: a voice endpoint's playback input, as
/// GET_VOICE_CAPABILITIES gives it, and input 0 on any other device or
/// when the answer gives none.
pub(crate) fn input_to_bind(atdecc: &mut Atdecc, harness: &mut dyn Harness, pics: &Pics) -> u16 {
    if !pics.has_role(Role::VoiceEndpoint) {
        return 0;
    }
    let Ok(entity) = atdecc.entity(harness, 0) else {
        return 0;
    };
    let mut controller = voice::Controller::new(crate::voice::COMMANDER, 0x7d00);
    let exchange = controller.voice(
        harness,
        0,
        &entity,
        voice::VoiceCommand::GET_VOICE_CAPABILITIES,
        pics.voice.capture_output,
        &[],
        SECOND,
    );
    exchange
        .ok()
        .and_then(|exchange| exchange.last().cloned())
        .filter(|answer| answer.status() == 0)
        .and_then(|answer| {
            answer
                .payload
                .get(4..)
                .and_then(|data| voice::Capabilities::decode(data).ok())
        })
        .map_or(0, |capabilities| capabilities.stream_input_index)
}

/// Undoes a CONNECT_TX and the tester's declarations.
pub(crate) fn tidy_talker(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
) -> Result<(), HarnessError> {
    peer.disconnect_dut_talker(harness, dut, 0)?;
    peer.finish(harness)
}

/// The DUT's MRPDUs of `application` that arrived from `from` on.
fn records_since(peer: &SrpPeer, application: Application, from: Nanos) -> Vec<&Mrpdu> {
    peer.records
        .iter()
        .filter(|record| record.application == application && record.time >= from)
        .collect()
}

/// The stream IDs of the Talker Advertise values in `records` whose event
/// `wanted` accepts.
fn advertised_ids(records: &[&Mrpdu], wanted: impl Fn(Event) -> bool) -> BTreeSet<u64> {
    records
        .iter()
        .flat_map(|record| record.decoded.values.iter())
        .filter(|value| value.attribute_type == attribute::TALKER_ADVERTISE && wanted(value.event))
        .filter_map(|value| value.value.get(..8))
        .filter_map(|octets| octets.try_into().ok().map(u64::from_be_bytes))
        .collect()
}

/// When the tester's own Leave of the attribute that starts with `key`
/// left, from `from` on.
fn tester_leave(peer: &SrpPeer, attribute_type: u8, key: &[u8], from: Nanos) -> Option<Nanos> {
    peer.sent
        .iter()
        .find(|pdu| pdu.time >= from && pdu.leaves(attribute_type, key))
        .map(|pdu| pdu.time)
}

/// Runs the peer until its own Leave of the attribute that starts with
/// `key` has left, or `deadline`: when it left.
fn run_until_tester_leave(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    attribute_type: u8,
    key: &[u8],
    deadline: Nanos,
) -> Result<Option<Nanos>, HarnessError> {
    let from = harness.now();
    while harness.now() < deadline {
        if let Some(time) = tester_leave(peer, attribute_type, key, from) {
            return Ok(Some(time));
        }
        let step = (harness.now() + 10 * MILLISECOND).min(deadline);
        peer.run_until(harness, step, &mut |_| Control::Continue)?;
    }
    Ok(tester_leave(peer, attribute_type, key, from))
}

// ---------------------------------------------------------------------
// CORE-07.1

/// MSRP transmissions: MRPDUs less than this apart count as one.
const SAME_TRANSMISSION: Nanos = 50 * MILLISECOND;

/// The start of each transmission among `records`: those with a LeaveAll
/// when `leave_all` holds, else those without.
fn transmissions(records: &[&Mrpdu], leave_all: bool) -> Vec<Nanos> {
    let mut starts: Vec<Nanos> = Vec::new();
    for record in records
        .iter()
        .filter(|record| record.leave_all() == leave_all)
    {
        if starts
            .last()
            .is_none_or(|last| record.time - last >= SAME_TRANSMISSION)
        {
            starts.push(record.time);
        }
    }
    starts
}

fn mrp_timers(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const PERIODIC_MIN: Nanos = 900 * MILLISECOND;
    const PERIODIC_MAX: Nanos = 1500 * MILLISECOND;
    const JOIN_MAX: Nanos = 240 * MILLISECOND;
    const LEAVE_ALL_MIN: Nanos = 9500 * MILLISECOND;
    const LEAVE_ALL_MAX: Nanos = 15_500 * MILLISECOND;

    let mut peer = SrpPeer::new(harness, 0).without_leave_all();
    peer.cycle_link(harness, SECOND)?;
    let up = harness.now();
    let mut evidence = vec![note(
        up,
        "link up; the tester declares nothing and sends no LeaveAll",
    )];

    // The periodic timer, from 1 s after the link came up, once the first
    // declarations are out.
    peer.run_for(harness, 6500 * MILLISECOND)?;
    let records = records_since(&peer, Application::Msrp, up + SECOND);
    let starts = transmissions(&records, false);
    let mut intervals: Vec<Nanos> = starts.windows(2).map(|pair| pair[1] - pair[0]).collect();
    if intervals.len() < 2 {
        return Ok(Outcome::fail(
            format!(
                "sent {} MSRP transmissions in the 5.5 s from 1 s after the link came up: its \
                 periodic timer runs slower than every 1.5 s",
                starts.len()
            ),
            evidence,
        ));
    }
    // A declaration that changes sends between periodic transmissions, so
    // the median interval is the timer's.
    intervals.sort_unstable();
    let mean = intervals[intervals.len() / 2];
    evidence.push(note(
        harness.now(),
        format!(
            "{} intervals between transmissions, the median {:.0} ms",
            intervals.len(),
            milliseconds(mean)
        ),
    ));
    if !(PERIODIC_MIN..=PERIODIC_MAX).contains(&mean) {
        return Ok(Outcome::fail(
            format!(
                "its MSRP periodic transmissions came every {:.0} ms (the median), outside 900 \
                 to 1500 ms",
                milliseconds(mean)
            ),
            evidence,
        ));
    }

    // The LeaveAll timer: with no LeaveAll from the tester, the DUT's own.
    peer.run_until(harness, up + 33 * SECOND, &mut |_| Control::Continue)?;
    let leave_alls = transmissions(&records_since(&peer, Application::Msrp, up), true);
    let Some(first) = leave_alls.first() else {
        return Ok(Outcome::fail(
            "sent no MSRP LeaveAll in the 33 s after the link came up",
            evidence,
        ));
    };
    if *first - up > LEAVE_ALL_MAX + JOIN_MAX {
        return Ok(Outcome::fail(
            format!(
                "sent its first MSRP LeaveAll {:.1} s after the link came up, past 15.5 s",
                milliseconds(*first - up) / 1000.0
            ),
            evidence,
        ));
    }
    let gaps: Vec<Nanos> = leave_alls
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    if gaps.is_empty() {
        return Ok(Outcome::fail(
            format!(
                "sent one MSRP LeaveAll in 33 s, {:.1} s after the link came up, and none in the \
                 15.5 s after it",
                milliseconds(*first - up) / 1000.0
            ),
            evidence,
        ));
    }
    for gap in &gaps {
        if !(LEAVE_ALL_MIN..=LEAVE_ALL_MAX).contains(gap) {
            return Ok(Outcome::fail(
                format!(
                    "sent MSRP LeaveAll {:.1} s apart, outside 9.5 to 15.5 s",
                    milliseconds(*gap) / 1000.0
                ),
                evidence,
            ));
        }
    }
    evidence.push(note(
        harness.now(),
        format!(
            "LeaveAll {} s apart",
            gaps.iter()
                .map(|gap| format!("{:.1}", milliseconds(*gap) / 1000.0))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ));

    // JoinTime: the DUT declares again within 240 ms of a LeaveAll, sent
    // 50 ms after one of its transmissions, clear of its next periodic one.
    let mut worst: Nanos = 0;
    for _ in 0..3 {
        let deadline = harness.now() + 3 * SECOND;
        let mut seen = false;
        peer.run_until(harness, deadline, &mut |event| {
            if matches!(event, SrpEvent::Mrpdu(record) if record.application == Application::Msrp) {
                seen = true;
                return Control::Stop;
            }
            Control::Continue
        })?;
        if !seen {
            return Ok(Outcome::fail(
                "sent no MSRP MRPDU for 3 s while declaring",
                evidence,
            ));
        }
        peer.run_for(harness, 50 * MILLISECOND)?;
        let sent = peer.send_raw(harness, Application::Msrp, leave_all_pdu(Application::Msrp))?;
        peer.run_for(harness, SECOND)?;
        let answer = records_since(&peer, Application::Msrp, sent)
            .into_iter()
            .find(|record| {
                record
                    .decoded
                    .values
                    .iter()
                    .any(|value| value.event.declares())
            })
            .map(|record| record.time);
        let Some(answer) = answer else {
            evidence.push(note(sent, "LeaveAll from the tester"));
            return Ok(Outcome::fail(
                "declared nothing in the 1 s after a LeaveAll",
                evidence,
            ));
        };
        let delay = answer - sent;
        worst = worst.max(delay);
        if delay > JOIN_MAX {
            evidence.push(note(sent, "LeaveAll from the tester"));
            evidence.push(note(answer, "the DUT declares again"));
            return Ok(Outcome::fail(
                format!(
                    "declared again {:.0} ms after a LeaveAll, past the JoinTime limit of 240 ms",
                    milliseconds(delay)
                ),
                evidence,
            ));
        }
        peer.run_for(harness, SECOND)?;
    }
    Ok(Outcome::pass(
        format!(
            "periodic transmissions every {:.0} ms, LeaveAll every {:.1} to {:.1} s, \
             and declarations again within {:.0} ms of a LeaveAll",
            milliseconds(mean),
            milliseconds(gaps.iter().copied().min().unwrap_or(0)) / 1000.0,
            milliseconds(gaps.iter().copied().max().unwrap_or(0)) / 1000.0,
            milliseconds(worst)
        ),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-08.1

fn end_mark(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut peer = neighbor(harness, pics);
    let start = harness.now();
    peer.run_for(harness, 3 * SECOND)?;
    // A DUT whose MRPDUs are all long sends a short one at its LeaveAll,
    // within 15.5 s.
    let padded_seen = peer
        .records
        .iter()
        .any(|record| record.time >= start && record.layout.trailing > 0);
    if !padded_seen {
        peer.run_until(harness, start + 16 * SECOND, &mut |event| match event {
            SrpEvent::Mrpdu(record) if record.layout.trailing > 0 => Control::Stop,
            _ => Control::Continue,
        })?;
    }
    let mut evidence = Vec::new();
    let mut padded = 0;
    for record in peer.records.iter().filter(|record| record.time >= start) {
        if record.layout.trailing == 0 {
            continue;
        }
        padded += 1;
        if !record.layout.end_mark {
            let after = &record.payload[record.layout.messages_end..];
            let shown: Vec<String> = after
                .iter()
                .take(4)
                .map(|octet| format!("{octet:02x}"))
                .collect();
            evidence.push(note(
                record.time,
                format!(
                    "{} MRPDU: after its last message at octet {}, {} octets starting {}",
                    record.application.name(),
                    record.layout.messages_end,
                    record.layout.trailing,
                    shown.join(" ")
                ),
            ));
            return Ok(Outcome::fail(
                format!(
                    "sent an {} MRPDU with octets after its messages and no EndMark of 0x0000 \
                     before them",
                    record.application.name()
                ),
                evidence,
            ));
        }
    }
    if padded == 0 {
        return Ok(Outcome::inconclusive(
            "none of the DUT's MRPDUs had octets after its messages, so its EndMark was never \
             needed",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("{padded} MRPDUs with padding each had an EndMark of 0x0000 before it"),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-09.1

fn split_mrpdus(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const LONGEST: usize = 1500;
    let mut peer = neighbor(harness, pics);
    let start = harness.now();
    if pics.streams.advertise == Advertise::WhenProbed {
        let mut atdecc = Atdecc::new(harness);
        let dut = match dut_entity(&mut atdecc, harness) {
            Ok(dut) => dut,
            Err(outcome) => return Ok(outcome),
        };
        for output in 0..pics.streams.outputs.len() {
            peer.connect_dut_talker(harness, dut, u16::try_from(output).unwrap_or(u16::MAX))?;
        }
    }
    peer.run_until(harness, start + 3 * SECOND, &mut |_| Control::Continue)?;
    let records = records_since(&peer, Application::Msrp, start);
    let mut evidence = Vec::new();
    if let Some(long) = records.iter().find(|record| record.payload.len() > LONGEST) {
        evidence.push(note(
            long.time,
            format!("an MSRP MRPDU of {} octets", long.payload.len()),
        ));
        return Ok(Outcome::fail(
            format!(
                "sent an MSRP MRPDU of {} octets, over the 1500 octets a frame holds",
                long.payload.len()
            ),
            evidence,
        ));
    }
    let streams = advertised_ids(&records, Event::declares);
    let wanted = pics.streams.outputs.len();
    evidence.push(note(
        harness.now(),
        format!(
            "{} MSRP MRPDUs, the longest {} octets, advertising {} streams",
            records.len(),
            records
                .iter()
                .map(|record| record.payload.len())
                .max()
                .unwrap_or(0),
            streams.len()
        ),
    ));
    if streams.len() < wanted {
        return Ok(Outcome::fail(
            format!(
                "advertised {} of its {wanted} stream outputs in 3 s: the declarations that did \
                 not fit went unsent",
                streams.len()
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("advertised all {wanted} stream outputs in MRPDUs of at most 1500 octets"),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-10.1

/// The longest a Leave may take to show: the LeaveTime of IEEE 802.1Q, at
/// most 1 s, and a JoinTime for the DUT to send what follows.
const LEAVE_LIMIT: Nanos = 1250 * MILLISECOND;

fn leave_time(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = Vec::new();
    let mut seen = Vec::new();
    let mut leave_shown = false;
    if stream_listeners(pics).is_none() {
        match listener_leave(&mut atdecc, harness, pics, dut, &mut evidence)? {
            LeaveSeen::Within(delay) => {
                leave_shown = true;
                seen.push(format!(
                    "withdrew its Listener {:.0} ms after the talker's Leave",
                    milliseconds(delay)
                ));
            }
            LeaveSeen::Late(outcome) => return Ok(outcome),
            LeaveSeen::Unseen => {}
        }
    }
    if stream_talkers(pics).is_none() {
        let mut peer = neighbor(harness, pics);
        let stream = match start_dut_stream(&mut peer, harness, dut, &mut evidence)? {
            Ok(stream) => stream,
            Err(outcome) => return Ok(outcome),
        };
        if let Some(outcome) = domain_rejoin(&mut peer, harness, pics, &stream, &mut evidence)? {
            return Ok(outcome);
        }
        seen.push("kept streaming through a Domain withdrawn and declared again".to_owned());
        if !leave_shown {
            match talker_leave(&mut peer, harness, &stream, &mut evidence)? {
                LeaveSeen::Within(delay) => {
                    leave_shown = true;
                    seen.push(format!(
                        "stopped streaming {:.0} ms after the Listener's Leave",
                        milliseconds(delay)
                    ));
                }
                LeaveSeen::Late(outcome) => return Ok(outcome),
                LeaveSeen::Unseen => {}
            }
        }
        tidy_talker(&mut peer, harness, dut)?;
    }
    if !leave_shown {
        return Ok(Outcome::inconclusive(
            "neither the DUT's Listener nor its stream showed when it took a withdrawn \
             declaration off",
            evidence,
        ));
    }
    Ok(Outcome::pass(seen.join("; "), evidence))
}

/// What a withdrawal showed of the DUT's LeaveTime.
enum LeaveSeen {
    /// It took the attribute off this long after the tester's Leave.
    Within(Nanos),
    /// Too late: the outcome says so.
    Late(Outcome),
    /// Nothing showed it.
    Unseen,
}

/// The DUT's listener: the tester withdraws the Talker Advertise it
/// listens to, and times the DUT's Leave of its Listener.
fn listener_leave(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    dut: EntityId,
    evidence: &mut Vec<Evidence>,
) -> Result<LeaveSeen, HarnessError> {
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let stream_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, true);
    if bind_first_input(&mut peer, harness, dut, evidence)?.is_err()
        || wait_listener_ready(&mut peer, harness, stream_id, evidence)?.is_err()
    {
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(LeaveSeen::Unseen);
    }
    peer.withdraw_talker(harness.now(), stream_id);
    let key = stream_id.to_be_bytes();
    let deadline = harness.now() + SECOND;
    let Some(left) = run_until_tester_leave(
        &mut peer,
        harness,
        attribute::TALKER_ADVERTISE,
        &key,
        deadline,
    )?
    else {
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(LeaveSeen::Unseen);
    };
    evidence.push(note(left, "the tester's Leave of its Talker Advertise"));
    peer.run_until(harness, left + 8 * SECOND, &mut |event| match event {
        SrpEvent::Mrpdu(record) if record.leaves(attribute::LISTENER, &key) => Control::Stop,
        _ => Control::Continue,
    })?;
    let answer = peer
        .records
        .iter()
        .find(|record| record.time >= left && record.leaves(attribute::LISTENER, &key))
        .map(|record| record.time);
    tidy_listener(&mut peer, harness, dut)?;
    let Some(answer) = answer else {
        evidence.push(note(
            left + 8 * SECOND,
            "the DUT still declares its Listener 8 s after the talker's Leave",
        ));
        return Ok(LeaveSeen::Unseen);
    };
    evidence.push(note(answer, "the DUT's Leave of its Listener"));
    let delay = answer - left;
    if delay > LEAVE_LIMIT {
        return Ok(LeaveSeen::Late(Outcome::fail(
            format!(
                "withdrew its Listener {:.2} s after the talker's Leave: it neither took the \
                 Talker Advertise off at once nor kept it the LeaveTime of IEEE 802.1Q, 1 s at \
                 most",
                milliseconds(delay) / 1000.0
            ),
            std::mem::take(evidence),
        )));
    }
    Ok(LeaveSeen::Within(delay))
}

/// The DUT's talker: the tester withdraws its Listener Ready, and times
/// the stream's end.
fn talker_leave(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    stream: &DutStream,
    evidence: &mut Vec<Evidence>,
) -> Result<LeaveSeen, HarnessError> {
    let stream_id = stream.declaration.stream_id;
    let key = stream_id.to_be_bytes();
    peer.withdraw_listener(harness.now(), stream_id);
    let deadline = harness.now() + SECOND;
    let Some(left) = run_until_tester_leave(peer, harness, attribute::LISTENER, &key, deadline)?
    else {
        return Ok(LeaveSeen::Unseen);
    };
    evidence.push(note(left, "the tester's Leave of its Listener"));
    let (last, quiet) =
        peer.wait_for_stream_end(harness, left + 8 * SECOND, stream_id, 300 * MILLISECOND)?;
    let stopped = last.unwrap_or(left);
    let delay = (stopped - left).max(0);
    if !quiet || delay > LEAVE_LIMIT {
        evidence.push(note(stopped, "the stream's last frame"));
        return Ok(LeaveSeen::Late(Outcome::fail(
            format!(
                "streamed on {:.2} s after the Listener's Leave: it neither took the Listener off \
                 at once nor kept it the LeaveTime of IEEE 802.1Q, 1 s at most",
                milliseconds(delay) / 1000.0
            ),
            std::mem::take(evidence),
        )));
    }
    Ok(LeaveSeen::Within(delay))
}

/// The longest pause in a stream that does not count as a stop: far
/// above software time stamps' scatter, far below the 190 ms a Domain is
/// withdrawn for.
const STREAM_GAP: Nanos = 50 * MILLISECOND;

/// Withdraws the Domain of the DUT's stream and declares it again 190 ms
/// later: the stream must not stop. The outcome if it does.
fn domain_rejoin(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    stream: &DutStream,
    evidence: &mut Vec<Evidence>,
) -> Result<Option<Outcome>, HarnessError> {
    let stream_id = stream.declaration.stream_id;
    let domain = class_domain(class_of(pics, &stream.declaration));
    peer.run_for(harness, 100 * MILLISECOND)?;
    let leave = mrpdu_of(
        Application::Msrp,
        attribute::DOMAIN,
        vec![(domain.value(), Event::Lv, None)],
    );
    let join = mrpdu_of(
        Application::Msrp,
        attribute::DOMAIN,
        vec![(domain.value(), Event::JoinIn, None)],
    );
    let left = peer.send_raw(harness, Application::Msrp, leave)?;
    evidence.push(note(left, "Leave of the stream's Domain"));
    let mut frames = Vec::new();
    let mut failed = None;
    let mut watch = |event: &SrpEvent| {
        match event {
            SrpEvent::Stream { received, inner }
                if avtp_stream_id(inner.payload) == Some(stream_id) =>
            {
                frames.push(received.time);
            }
            SrpEvent::Mrpdu(record)
                if record.declares(attribute::TALKER_FAILED, &stream_id.to_be_bytes()) =>
            {
                failed.get_or_insert(record.time);
            }
            _ => {}
        }
        Control::Continue
    };
    peer.run_until(harness, left + 190 * MILLISECOND, &mut watch)?;
    let joined = peer.send_raw(harness, Application::Msrp, join)?;
    evidence.push(note(joined, "the Domain declared again"));
    peer.run_until(harness, left + SECOND, &mut watch)?;
    if let Some(time) = failed {
        evidence.push(note(time, "the DUT declares Talker Failed"));
        return Ok(Some(Outcome::fail(
            "declared its stream Talker Failed when the Domain was withdrawn for 190 ms: it \
             took the Domain off at once",
            std::mem::take(evidence),
        )));
    }
    let mut times = vec![left];
    times.extend(frames);
    times.push(harness.now());
    let longest = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .max()
        .unwrap_or(0);
    if longest > STREAM_GAP {
        return Ok(Some(Outcome::fail(
            format!(
                "its stream stopped for {:.1} ms when the Domain was withdrawn for 190 ms: it \
                 took the Domain off at once",
                milliseconds(longest)
            ),
            std::mem::take(evidence),
        )));
    }
    Ok(None)
}

// ---------------------------------------------------------------------
// CORE-44.1

/// The latest an immediate Leave shows: before the shortest LeaveTime of
/// IEEE 802.1Q-2022 Table 10-7 has passed.
const IMMEDIATE_LEAVE: Nanos = 600 * MILLISECOND;

/// The LeaveTime AVB Core §3.1 recommends.
const SHORTEST_LEAVE: Nanos = 4500 * MILLISECOND;
const LONGEST_LEAVE: Nanos = 7500 * MILLISECOND;

/// What a Leave or a LeaveAll takes to show on the wire beside the
/// LeaveTime: JoinTime at each end.
const LEAVE_SLACK: Nanos = 250 * MILLISECOND;

/// The attribute of a stream that the tester declares to the DUT, whose
/// end the DUT shows by what it then does.
#[derive(Clone, Copy)]
enum Declared {
    /// The tester's Talker Advertise: the DUT withdraws its Listener.
    Talker(u64),
    /// The tester's Listener Ready: the DUT stops the stream.
    Listener(u64),
}

impl Declared {
    fn stream_id(self) -> u64 {
        match self {
            Self::Talker(stream_id) | Self::Listener(stream_id) => stream_id,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Talker(_) => "Talker Advertise",
            Self::Listener(_) => "Listener Ready",
        }
    }

    /// Runs the peer until the DUT shows that it took the attribute off,
    /// or `limit`: when it did, from `from` on.
    fn taken_off(
        self,
        peer: &mut SrpPeer,
        harness: &mut dyn Harness,
        from: Nanos,
        limit: Nanos,
    ) -> Result<Option<Nanos>, HarnessError> {
        let stream_id = self.stream_id();
        match self {
            Self::Talker(_) => {
                let key = stream_id.to_be_bytes();
                let mut left = None;
                peer.run_until(harness, limit, &mut |event| match event {
                    SrpEvent::Mrpdu(record)
                        if record.time >= from && record.leaves(attribute::LISTENER, &key) =>
                    {
                        left = Some(record.time);
                        Control::Stop
                    }
                    _ => Control::Continue,
                })?;
                Ok(left)
            }
            Self::Listener(_) => {
                let (last, quiet) =
                    peer.wait_for_stream_end(harness, limit, stream_id, 300 * MILLISECOND)?;
                Ok(quiet.then_some(last.unwrap_or(from).max(from)))
            }
        }
    }
}

fn long_leave_time(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut evidence = Vec::new();
    let mut peer = neighbor(harness, pics);
    if stream_listeners(pics).is_none() {
        let vlan = class_domain(SrClass::A).vlan_id;
        let stream = tester_stream(&peer, &mut atdecc, harness, pics, 0, vlan);
        let stream_id = stream.stream_id();
        peer.add_stream(harness.now(), stream, true);
        let outcome = match bind_first_input(&mut peer, harness, dut, &mut evidence)? {
            Ok(()) => both_leaves(&mut peer, harness, Declared::Talker(stream_id), evidence)?,
            Err(outcome) => outcome,
        };
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(outcome);
    }
    let outcome = match start_dut_stream(&mut peer, harness, dut, &mut evidence)? {
        Ok(stream) => {
            let declared = Declared::Listener(stream.declaration.stream_id);
            both_leaves(&mut peer, harness, declared, evidence)?
        }
        Err(outcome) => outcome,
    };
    tidy_talker(&mut peer, harness, dut)?;
    Ok(outcome)
}

/// Withdraws the attribute with a Leave, and then with none, and judges
/// how long the DUT keeps it each time.
fn both_leaves(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    declared: Declared,
    mut evidence: Vec<Evidence>,
) -> Result<Outcome, HarnessError> {
    let stream_id = declared.stream_id();
    let name = declared.name();
    if let Declared::Talker(_) = declared
        && let Err(outcome) = wait_listener_ready(peer, harness, stream_id, &mut evidence)?
    {
        return Ok(outcome);
    }
    let attribute_type = match declared {
        Declared::Talker(_) => {
            peer.withdraw_talker(harness.now(), stream_id);
            attribute::TALKER_ADVERTISE
        }
        Declared::Listener(_) => {
            peer.withdraw_listener(harness.now(), stream_id);
            attribute::LISTENER
        }
    };
    let key = stream_id.to_be_bytes();
    let deadline = harness.now() + SECOND;
    let Some(left) = run_until_tester_leave(peer, harness, attribute_type, &key, deadline)? else {
        return Ok(Outcome::inconclusive(
            format!("tslan-cert's Leave of its {name} did not go out"),
            evidence,
        ));
    };
    evidence.push(note(left, format!("the tester's Leave of its {name}")));
    let off = declared.taken_off(peer, harness, left, left + 8 * SECOND)?;
    let immediate = off.is_some_and(|off| off - left < IMMEDIATE_LEAVE);
    evidence.push(match off {
        Some(off) => note(
            off,
            format!(
                "the DUT took it off {:.0} ms after the Leave",
                milliseconds(off - left)
            ),
        ),
        None => note(harness.now(), "the DUT kept it for 8 s after the Leave"),
    });
    if !immediate {
        return Ok(Outcome::new(
            Verdict::Warn,
            format!(
                "did not take a withdrawn {name} off within {} ms of its Leave, as the immediate \
                 Leave that AVB Core recommends would",
                IMMEDIATE_LEAVE / MILLISECOND
            ),
            evidence,
        ));
    }

    // The tester's own registration of the DUT's Listener ends first.
    peer.run_for(harness, 1500 * MILLISECOND)?;
    let now = harness.now();
    let again = match declared {
        Declared::Talker(_) => {
            peer.advertise_stream(now, stream_id);
            wait_listener_ready(peer, harness, stream_id, &mut evidence)?
        }
        Declared::Listener(_) => {
            peer.declare_listener(now, stream_id, ListenerState::Ready);
            match peer.wait_for_stream(harness, now + 5 * SECOND, stream_id)? {
                Some(_) => Ok(()),
                None => Err(Outcome::inconclusive(
                    "the DUT did not stream again within 5 s of Listener Ready",
                    evidence.clone(),
                )),
            }
        }
    };
    if let Err(outcome) = again {
        return Ok(outcome);
    }
    peer.run_for(harness, SECOND)?;
    match declared {
        Declared::Talker(_) => peer.drop_talker(harness.now(), stream_id),
        Declared::Listener(_) => peer.drop_listener(harness.now(), stream_id),
    }
    let asked = peer.send_leave_all(harness, Application::Msrp)?;
    evidence.push(note(
        asked,
        format!("a LeaveAll, after which the tester does not declare its {name} again"),
    ));
    let limit = asked + LONGEST_LEAVE + SECOND;
    let off = declared.taken_off(peer, harness, asked, limit)?;
    let kept = off.map(|off| off - asked);
    evidence.push(match off {
        Some(off) => note(
            off,
            format!(
                "the DUT took it off {:.2} s after the LeaveAll",
                milliseconds(off - asked) / 1000.0
            ),
        ),
        None => note(limit, "the DUT has not taken it off"),
    });
    evidence.push(note(
        harness.now(),
        "unchecked: bridges, whose LeaveTime AVB Core §1.3 leaves open",
    ));
    let recommended = SHORTEST_LEAVE - LEAVE_SLACK..=LONGEST_LEAVE + LEAVE_SLACK;
    Ok(match kept {
        Some(kept) if recommended.contains(&kept) => Outcome::pass(
            format!(
                "took a withdrawn {name} off at once, and kept one that was not declared again \
                 for {:.1} s",
                milliseconds(kept) / 1000.0
            ),
            evidence,
        ),
        kept => Outcome::new(
            Verdict::Warn,
            format!(
                "kept a {name} that was not declared again after a LeaveAll for {}, not the 4.5 \
                 to 7.5 s that AVB Core recommends",
                kept.map_or_else(
                    || "over 8 s".to_owned(),
                    |kept| format!("{:.2} s", milliseconds(kept) / 1000.0)
                )
            ),
            evidence,
        ),
    })
}

// ---------------------------------------------------------------------
// CORE-11.1

/// An MRPDU whose one Listener message has a vector with a
/// ThreePackedEvent of 255, then a vector that declares Listener Ready
/// for `stream_id`.
fn invalid_then_ready(stream_id: u64) -> Vec<u8> {
    let ready = ListenerState::Ready.number() << 6;
    let mut list = Vec::new();
    for (vector_id, events) in [(stream_id ^ 0x5a5a, 0xff), (stream_id, 36)] {
        list.extend_from_slice(&1u16.to_be_bytes());
        list.extend_from_slice(&u64::to_be_bytes(vector_id));
        list.push(events);
        list.push(ready);
    }
    list.extend_from_slice(&[0, 0]);
    let mut pdu = vec![0, attribute::LISTENER, 8];
    pdu.extend_from_slice(&u16::try_from(list.len()).unwrap_or(0).to_be_bytes());
    pdu.extend_from_slice(&list);
    pdu.extend_from_slice(&[0, 0]);
    pdu
}

fn invalid_field(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let answer = peer.connect_dut_talker(harness, dut, 0)?;
    let named = answer
        .filter(|answer| answer.status == AcmpStatus::SUCCESS)
        .map(|answer| answer.stream_id.0);
    let deadline = harness.now() + 10 * SECOND;
    let talkers = wait_advertised(&mut peer, harness, deadline, 1)?;
    let Some(talker) = talkers
        .iter()
        .find(|talker| Some(talker.stream_id) == named)
        .or_else(|| talkers.first())
        .copied()
    else {
        return Ok(Outcome::inconclusive(
            "the DUT advertised no stream in 10 s",
            Vec::new(),
        ));
    };
    let stream_id = talker.stream_id;
    // A talker that streams before any Listener Ready shows nothing here.
    let deadline = harness.now() + 500 * MILLISECOND;
    if let Some(early) = peer.wait_for_stream(harness, deadline, stream_id)? {
        tidy_talker(&mut peer, harness, dut)?;
        return Ok(Outcome::inconclusive(
            "the DUT streamed with no Listener Ready declared, so whether it took in one after \
             an invalid field cannot be seen",
            vec![note(
                early,
                "the stream's first frame, before any Listener Ready",
            )],
        ));
    }
    let sent = peer.send_raw(harness, Application::Msrp, invalid_then_ready(stream_id))?;
    let mut evidence = vec![note(
        sent,
        format!(
            "an MRPDU with a ThreePackedEvent of 255, then Listener Ready for {}",
            id(stream_id)
        ),
    )];
    let watched = peer.wait_for_stream(harness, sent + 1500 * MILLISECOND, stream_id)?;
    if let Some(first) = watched {
        evidence.push(note(first, "the stream's first frame"));
        tidy_talker(&mut peer, harness, dut)?;
        return Ok(Outcome::fail(
            "took in the Listener Ready that followed an invalid ThreePackedEvent, and started \
             its stream",
            evidence,
        ));
    }
    peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
    let deadline = harness.now() + 5 * SECOND;
    let confirmed = peer.wait_for_stream(harness, deadline, stream_id)?;
    tidy_talker(&mut peer, harness, dut)?;
    let Some(confirmed) = confirmed else {
        return Ok(Outcome::inconclusive(
            "the DUT did not stream on a valid Listener Ready either, so ignoring the invalid \
             MRPDU shows nothing",
            evidence,
        ));
    };
    evidence.push(note(confirmed, "streams on a valid Listener Ready"));
    Ok(Outcome::pass(
        "ignored a Listener Ready after an invalid field, and streamed on a valid one",
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-12.1

fn domain_without_gptp(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut peer = SrpPeer::new(harness, 0).without_gptp();
    peer.cycle_link(harness, SECOND)?;
    let up = harness.now();
    let evidence = vec![note(up, "link up; the tester answers no Pdelay_Req")];
    peer.run_for(harness, 4 * SECOND)?;
    let domains: BTreeSet<u8> = records_since(&peer, Application::Msrp, up)
        .iter()
        .flat_map(|record| record.decoded.values.iter())
        .filter(|value| value.attribute_type == attribute::DOMAIN && value.event.declares())
        .filter_map(|value| value.value.first().copied())
        .collect();
    if domains.is_empty() {
        return Ok(Outcome::fail(
            "declared no MSRP Domain in the 4 s after the link came up, while gPTP had no \
             neighbor",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "declared the Domain of SR class IDs {:?} with no gPTP neighbor",
            domains
        ),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-13.1

fn domain_defaults(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut peer = SrpPeer::new(harness, 0);
    peer.cycle_link(harness, SECOND)?;
    let wanted: Vec<Domain> = pics
        .sr_classes
        .iter()
        .map(|class| class_domain(*class))
        .collect();
    let deadline = harness.now() + 10 * SECOND;
    peer.wait_for(harness, deadline, &mut |peer| {
        let declared = peer.registered_domains();
        wanted.iter().all(|domain| declared.contains(domain))
    })?;
    let declared = peer.registered_domains();
    let mut evidence = vec![note(
        harness.now(),
        format!("the DUT declares {declared:?}"),
    )];
    for domain in &wanted {
        if !declared.contains(domain) {
            let found = declared
                .iter()
                .find(|other| other.class_id == domain.class_id);
            let what = match found {
                Some(other) => format!(
                    "declared SR class ID {} with priority {} and VLAN {}, not the defaults {} \
                     and {}",
                    other.class_id, other.priority, other.vlan_id, domain.priority, domain.vlan_id
                ),
                None => format!(
                    "declared no Domain for SR class ID {} in 10 s",
                    domain.class_id
                ),
            };
            return Ok(Outcome::fail(what, evidence));
        }
    }
    let Some(first) = pics.sr_classes.iter().next().copied() else {
        return Ok(Outcome::inconclusive(
            "the PICS lists no SR class",
            evidence,
        ));
    };
    let offered = Domain {
        vlan_id: 7,
        ..class_domain(first)
    };
    peer.declare_domain(harness.now(), offered);
    evidence.push(note(
        harness.now(),
        format!(
            "the tester declares SR class ID {} on VLAN 7",
            offered.class_id
        ),
    ));
    let deadline = harness.now() + 3 * SECOND;
    let adopted = |peer: &SrpPeer| {
        peer.registered_domains().contains(&offered)
            || advertised(peer)
                .iter()
                .any(|talker| talker.priority == offered.priority && talker.vlan_id == 7)
    };
    let took = peer.wait_for(harness, deadline, &mut |peer| adopted(peer))?;
    peer.finish(harness)?;
    if !took {
        return Ok(Outcome::fail(
            format!(
                "kept its own values for SR class ID {} when the tester declared VLAN 7: neither \
                 its Domain nor its streams took VLAN 7 up in 3 s",
                offered.class_id
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "declared each class's default Domain, and took up VLAN 7 when the tester declared it",
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-15.1

fn vlan_before_stream(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    peer.cycle_link(harness, SECOND)?;
    let up = harness.now();
    let mut evidence = vec![note(up, "link up")];
    let stream = match start_dut_stream(&mut peer, harness, dut, &mut evidence)? {
        Ok(stream) => stream,
        Err(outcome) => return Ok(outcome),
    };
    let first = peer.collect_stream(
        harness,
        stream.first_frame + MILLISECOND,
        stream.declaration.stream_id,
    )?;
    let vlan = first
        .first()
        .and_then(|frame: &StreamFrame| frame.tag)
        .map_or(stream.declaration.vlan_id, |tag| tag.vlan);
    tidy_talker(&mut peer, harness, dut)?;
    let joined = peer
        .records
        .iter()
        .filter(|record| {
            record.application == Application::Mvrp
                && record.time >= up
                && record.time <= stream.first_frame
        })
        .find(|record| record.declares(mvrp::VID, &vlan.to_be_bytes()))
        .map(|record| record.time);
    let Some(joined) = joined else {
        return Ok(Outcome::fail(
            format!(
                "sent its stream's first frame on VLAN {vlan} without having declared VLAN \
                 {vlan} through MVRP since the link came up"
            ),
            evidence,
        ));
    };
    evidence.push(note(joined, format!("MVRP declares VLAN {vlan}")));
    Ok(Outcome::pass(
        format!(
            "declared VLAN {vlan} through MVRP {:.0} ms before the stream's first frame",
            milliseconds(stream.first_frame - joined)
        ),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-16.1

/// The AVTPDU's own length: for AAF, its header and stream data, without
/// the padding a short frame takes.
fn avtpdu_length(avtpdu: &[u8]) -> usize {
    match AafHeader::decode(avtpdu) {
        Some(header) => (24 + usize::from(header.data_length)).min(avtpdu.len()),
        None => avtpdu.len(),
    }
}

fn tspec(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let mut evidence = Vec::new();
    let stream = match start_dut_stream(&mut peer, harness, dut, &mut evidence)? {
        Ok(stream) => stream,
        Err(outcome) => return Ok(outcome),
    };
    let declaration = stream.declaration;
    let deadline = harness.now() + 300 * MILLISECOND;
    let frames = peer.collect_stream(harness, deadline, declaration.stream_id)?;
    tidy_talker(&mut peer, harness, dut)?;
    if frames.len() < 10 {
        return Ok(Outcome::inconclusive(
            format!("only {} frames of the stream came in 300 ms", frames.len()),
            evidence,
        ));
    }
    let lengths: Vec<usize> = frames
        .iter()
        .map(|frame| avtpdu_length(&frame.avtpdu))
        .collect();
    let longest = lengths.iter().copied().max().unwrap_or(0);
    let declared = usize::from(declaration.max_frame_size);
    evidence.push(note(
        harness.now(),
        format!(
            "MaxFrameSize {declared}, MaxIntervalFrames {}; {} frames, the longest AVTPDU {longest} octets",
            declaration.max_interval_frames,
            frames.len()
        ),
    ));
    if longest > declared {
        return Ok(Outcome::fail(
            format!("sent AVTPDUs of {longest} octets on a MaxFrameSize of {declared}"),
            evidence,
        ));
    }
    if lengths.iter().all(|length| *length == longest) && longest != declared {
        return Ok(Outcome::fail(
            format!(
                "declared a MaxFrameSize of {declared} for a stream whose AVTPDUs are all \
                 {longest} octets"
            ),
            evidence,
        ));
    }
    let class = class_of(pics, &declaration);
    let span = frames.last().map_or(0, |last| last.time) - frames[0].time;
    let per_second = (frames.len() - 1) as f64 * SECOND as f64 / span.max(1) as f64;
    let needed = (per_second / f64::from(class_intervals(class)) - 0.02)
        .ceil()
        .max(1.0);
    let declared_frames = f64::from(declaration.max_interval_frames);
    if declared_frames < needed {
        return Ok(Outcome::fail(
            format!(
                "declared {declared_frames} frames per class measurement interval and sent \
                 {per_second:.0} frames a second, {needed} per interval"
            ),
            evidence,
        ));
    }
    let interval = class_interval(class);
    let times: Vec<Nanos> = frames.iter().map(|frame| frame.time).collect();
    let Some(burst) = worst_burst(&times, interval, declaration.max_interval_frames) else {
        return Ok(Outcome::pass(
            format!(
                "frames of {longest} octets on a MaxFrameSize of {declared}, {per_second:.0} \
                 frames a second on {} per interval, shaped",
                declaration.max_interval_frames
            ),
            evidence,
        ));
    };
    evidence.push(note(
        burst.time,
        format!(
            "{} frames in {} intervals; {:.1} % of the frames start a span with too many",
            burst.frames,
            burst.intervals,
            burst.share * 100.0
        ),
    ));
    let what = format!(
        "sent {} frames within {} class measurement intervals, more than the {} it declares, \
         and one",
        burst.frames,
        burst.intervals,
        burst.allowed - 1
    );
    if !harness.precise_time_stamps() {
        return Ok(Outcome::inconclusive(
            format!(
                "{what}, as seen on software time stamps, which bunch frames up; run it again on \
                 hardware time stamps to see the stream's shaping"
            ),
            evidence,
        ));
    }
    Ok(Outcome::fail(
        format!(
            "{what}; {:.0} % of its frames start such a span",
            burst.share * 100.0
        ),
        evidence,
    ))
}

/// The worst span of 1, 2, 4 or 8 class measurement intervals.
struct Burst {
    /// When it starts.
    time: Nanos,
    /// The frames in it.
    frames: usize,
    /// The intervals it spans.
    intervals: Nanos,
    /// The most it may hold: MaxIntervalFrames for each interval, and one.
    allowed: usize,
    /// The share of all frames that start a span with too many, for the
    /// span length where it is largest.
    share: f64,
}

/// The span with the most frames over what the TSpec allows among frames
/// that arrived at `times`, if any has too many.
fn worst_burst(times: &[Nanos], interval: Nanos, max_interval_frames: u16) -> Option<Burst> {
    let mut worst: Option<Burst> = None;
    for intervals in [1, 2, 4, 8] {
        let window = interval * intervals;
        let allowed =
            usize::from(max_interval_frames) * usize::try_from(intervals).unwrap_or(1) + 1;
        let mut over = 0;
        let mut first: Option<(Nanos, usize)> = None;
        for (start, time) in times.iter().enumerate() {
            let inside = times[start..]
                .iter()
                .take_while(|other| **other < time + window)
                .count();
            if inside > allowed {
                over += 1;
                if first.is_none_or(|(_, most)| inside > most) {
                    first = Some((*time, inside));
                }
            }
        }
        let share = over as f64 / times.len().max(1) as f64;
        if let Some((time, frames)) = first
            && worst.as_ref().is_none_or(|burst| share > burst.share)
        {
            worst = Some(Burst {
                time,
                frames,
                intervals,
                allowed,
                share,
            });
        }
    }
    worst
}

// ---------------------------------------------------------------------
// CORE-17.1

/// Probes every stream output when the talker advertises only once
/// probed.
fn probe_outputs(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    dut: EntityId,
) -> Result<(), HarnessError> {
    if pics.streams.advertise == Advertise::WhenProbed {
        for output in 0..pics.streams.outputs.len() {
            peer.connect_dut_talker(harness, dut, u16::try_from(output).unwrap_or(u16::MAX))?;
        }
    }
    Ok(())
}

/// Restarts the DUT as the PICS says, with REBOOT or by the operator:
/// the restart, or the outcome when it would not.
fn reboot(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Result<Restarting, Outcome> {
    match restart::restart_dut(atdecc, harness, 0, pics.restart) {
        Ok(restarting) => {
            evidence.push(note(restarting.asked, restarting.how));
            Ok(restarting)
        }
        Err(error) => Err(Outcome::inconclusive(
            error.to_string(),
            std::mem::take(evidence),
        )),
    }
}

/// Silence that shows the DUT restarting: no MRPDU for longer than twice
/// the longest periodic interval.
const RESTART_SILENCE: Nanos = 3 * SECOND;

/// When the DUT came back from a restart asked for at `restarted`: its
/// first MRPDU after a silence of [`RESTART_SILENCE`].
fn back_from_restart(peer: &SrpPeer, restarted: Nanos) -> Option<Nanos> {
    let mut previous = peer
        .records
        .iter()
        .rev()
        .find(|record| record.time < restarted)
        .map_or(restarted, |record| record.time);
    for record in peer
        .records
        .iter()
        .filter(|record| record.time >= restarted)
    {
        if record.time - previous >= RESTART_SILENCE {
            return Some(record.time);
        }
        previous = record.time;
    }
    None
}

/// Runs until the DUT is back from `restarting`, or its time to come back
/// has passed: when it came back.
fn wait_back(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    restarting: Restarting,
) -> Result<Option<Nanos>, HarnessError> {
    let restarted = restarting.asked;
    peer.wait_for(harness, restarting.back_by, &mut |peer| {
        back_from_restart(peer, restarted).is_some()
    })?;
    Ok(back_from_restart(peer, restarted))
}

fn stream_ids_after_restart(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let wanted = pics.streams.outputs.len();
    let mut peer = neighbor(harness, pics);
    probe_outputs(&mut peer, harness, pics, dut)?;
    let deadline = harness.now() + 10 * SECOND;
    let before: BTreeSet<u64> = wait_advertised(&mut peer, harness, deadline, wanted)?
        .iter()
        .map(|talker| talker.stream_id)
        .collect();
    if before.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT advertised no stream before the restart",
            Vec::new(),
        ));
    }
    let mut evidence = vec![note(
        harness.now(),
        format!("streams before: {}", ids(&before)),
    )];
    let restarting = match reboot(&mut atdecc, harness, pics, &mut evidence) {
        Ok(restarting) => restarting,
        Err(outcome) => return Ok(outcome),
    };
    let Some(back) = wait_back(&mut peer, harness, restarting)? else {
        peer.finish(harness)?;
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT's MRP never went quiet for 3 s in the {}, so it seems not to have \
                 restarted",
                restarting.limit()
            ),
            evidence,
        ));
    };
    evidence.push(note(back, "the DUT's first MRPDU after the restart"));
    if pics.streams.advertise == Advertise::WhenProbed {
        peer.run_for(harness, SECOND)?;
        probe_outputs(&mut peer, harness, pics, dut)?;
    }
    let deadline = harness.now() + 10 * SECOND;
    let mut after = BTreeSet::new();
    peer.wait_for(harness, deadline, &mut |peer| {
        after = advertised_ids(
            &records_since(peer, Application::Msrp, back),
            Event::declares,
        );
        after.len() >= before.len()
    })?;
    if pics.streams.advertise == Advertise::WhenProbed {
        for output in 0..wanted {
            let output = u16::try_from(output).unwrap_or(u16::MAX);
            peer.disconnect_dut_talker(harness, dut, output)?;
        }
    }
    peer.finish(harness)?;
    evidence.push(note(
        harness.now(),
        format!("streams after: {}", ids(&after)),
    ));
    if after != before {
        return Ok(Outcome::fail(
            format!(
                "advertised streams {} after the restart, not {}",
                ids(&after),
                ids(&before)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "advertised the same {} stream IDs after the restart",
            before.len()
        ),
        evidence,
    ))
}

fn ids(set: &BTreeSet<u64>) -> String {
    set.iter()
        .map(|stream_id| id(*stream_id))
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------------
// CORE-18.1

fn all_advertised(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let wanted = pics.streams.outputs.len();
    let mut peer = neighbor(harness, pics);
    let probed = pics.streams.advertise == Advertise::WhenProbed;
    let mut dut = None;
    if probed {
        let mut atdecc = Atdecc::new(harness);
        let entity = match dut_entity(&mut atdecc, harness) {
            Ok(entity) => entity,
            Err(outcome) => return Ok(outcome),
        };
        probe_outputs(&mut peer, harness, pics, entity)?;
        dut = Some(entity);
    }
    let deadline = harness.now() + 10 * SECOND;
    let found = wait_advertised(&mut peer, harness, deadline, wanted)?;
    let mut evidence = vec![note(
        harness.now(),
        format!("{} of {wanted} stream outputs advertised", found.len()),
    )];
    if found.len() < wanted {
        return Ok(Outcome::fail(
            format!(
                "advertised {} of the {wanted} stream outputs in its PICS within 10 s{}",
                found.len(),
                if probed { " of probing them" } else { "" }
            ),
            evidence,
        ));
    }
    let hold = if probed { 10 * SECOND } else { 3 * SECOND };
    peer.run_for(harness, hold)?;
    let still = advertised(&peer).len();
    if let Some(entity) = dut {
        for output in 0..wanted {
            peer.disconnect_dut_talker(harness, entity, u16::try_from(output).unwrap_or(u16::MAX))?;
        }
    }
    peer.finish(harness)?;
    evidence.push(note(harness.now(), format!("{still} still advertised")));
    if still < wanted {
        return Ok(Outcome::fail(
            format!(
                "withdrew {} of its stream advertisements within {} s{}",
                wanted - still,
                hold / SECOND,
                if probed {
                    " of the probe, where it must keep them 15 s"
                } else {
                    ""
                }
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("advertised all {wanted} stream outputs and kept them advertised"),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-19.1

fn streams_on_listener(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let probed = pics.streams.advertise == Advertise::WhenProbed;
    let mut peer = neighbor(harness, pics);
    let mut evidence = Vec::new();
    if probed {
        let mut atdecc = Atdecc::new(harness);
        let entity = match dut_entity(&mut atdecc, harness) {
            Ok(entity) => entity,
            Err(outcome) => return Ok(outcome),
        };
        // The probe makes it advertise; disconnecting at once leaves it no
        // connection to stream for but the Listener's.
        peer.connect_dut_talker(harness, entity, 0)?;
        peer.disconnect_dut_talker(harness, entity, 0)?;
        evidence.push(note(
            harness.now(),
            "probed stream output 0 with CONNECT_TX and DISCONNECT_TX, as it advertises when \
             probed",
        ));
    }
    let deadline = harness.now() + 10 * SECOND;
    let Some(talker) = wait_advertised(&mut peer, harness, deadline, 1)?
        .first()
        .copied()
    else {
        return Ok(Outcome::inconclusive(
            "the DUT advertised no stream in 10 s",
            evidence,
        ));
    };
    let stream_id = talker.stream_id;
    let key = stream_id.to_be_bytes();
    let mut stops = Vec::new();
    for state in [ListenerState::Ready, ListenerState::ReadyFailed] {
        let name = match state {
            ListenerState::Ready => "Listener Ready",
            _ => "Listener Ready Failed",
        };
        peer.declare_listener(harness.now(), stream_id, state);
        evidence.push(note(harness.now(), format!("{name} for {}", id(stream_id))));
        let deadline = harness.now() + 5 * SECOND;
        let Some(first) = peer.wait_for_stream(harness, deadline, stream_id)? else {
            peer.finish(harness)?;
            return Ok(Outcome::fail(
                format!("did not start streaming within 5 s of a {name}, with no ACMP command"),
                evidence,
            ));
        };
        evidence.push(note(first, "the stream's first frame"));
        peer.run_for(harness, 200 * MILLISECOND)?;
        peer.withdraw_listener(harness.now(), stream_id);
        let deadline = harness.now() + SECOND;
        let Some(left) =
            run_until_tester_leave(&mut peer, harness, attribute::LISTENER, &key, deadline)?
        else {
            return Ok(Outcome::inconclusive(
                "the tester's Leave of its Listener did not go out",
                evidence,
            ));
        };
        let (last, quiet) =
            peer.wait_for_stream_end(harness, left + 8 * SECOND, stream_id, 300 * MILLISECOND)?;
        if !quiet {
            peer.finish(harness)?;
            return Ok(Outcome::fail(
                format!("kept streaming 8 s after the {name} was withdrawn, with none left"),
                evidence,
            ));
        }
        let stopped = last.unwrap_or(left);
        evidence.push(note(stopped, "the stream's last frame"));
        stops.push((stopped - left).max(0));
    }
    peer.finish(harness)?;
    Ok(Outcome::pass(
        format!(
            "started on Listener Ready and on Listener Ready Failed, and stopped {} after each \
             Leave",
            stops
                .iter()
                .map(|stop| format!("{:.0} ms", milliseconds(*stop)))
                .collect::<Vec<_>>()
                .join(" and ")
        ),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-20.1

fn connect_tx_fields(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let answer = peer.connect_dut_talker(harness, dut, 0)?;
    let Some(answer) = answer else {
        peer.finish(harness)?;
        return Ok(Outcome::fail(
            "did not answer CONNECT_TX within 2 s",
            Vec::new(),
        ));
    };
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "CONNECT_TX answered: status {}, stream {}, destination {}, VLAN {}",
            answer.status.0,
            id(answer.stream_id.0),
            tslan_cert_engine::MacAddress(answer.stream_dest_mac.0),
            answer.stream_vlan_id
        ),
    )];
    if answer.status != AcmpStatus::SUCCESS {
        peer.finish(harness)?;
        return Ok(Outcome::fail(
            format!(
                "answered CONNECT_TX for stream output 0 with status {}",
                answer.status.0
            ),
            evidence,
        ));
    }
    let deadline = harness.now() + 10 * SECOND;
    let wanted = pics.streams.outputs.len();
    let talkers = wait_advertised(&mut peer, harness, deadline, wanted)?;
    peer.disconnect_dut_talker(harness, dut, 0)?;
    peer.finish(harness)?;
    let Some(talker) = talkers
        .iter()
        .find(|talker| talker.stream_id == answer.stream_id.0)
    else {
        return Ok(Outcome::fail(
            format!(
                "answered CONNECT_TX with stream ID {}, which it does not advertise; it \
                 advertises {}",
                id(answer.stream_id.0),
                talkers
                    .iter()
                    .map(|talker| id(talker.stream_id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            evidence,
        ));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "it advertises the stream to {} on VLAN {}",
            tslan_cert_engine::MacAddress(talker.destination.0),
            talker.vlan_id
        ),
    ));
    if talker.destination.0 != answer.stream_dest_mac.0 || talker.vlan_id != answer.stream_vlan_id {
        return Ok(Outcome::fail(
            "answered CONNECT_TX with a destination or VLAN other than those it advertises",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "answered CONNECT_TX with the stream ID, destination and VLAN it advertises",
        evidence,
    ))
}

// ---------------------------------------------------------------------
// CORE-21.1 to CORE-25.1: the listener

fn listener_vlan(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const VLAN: u16 = 7;
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(&peer, &mut atdecc, harness, pics, 0, VLAN);
    let stream_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, true);
    let mut evidence = vec![note(
        harness.now(),
        format!("the tester advertises {} on VLAN {VLAN}", id(stream_id)),
    )];
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    if let Err(outcome) = wait_listener_ready(&mut peer, harness, stream_id, &mut evidence)? {
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(outcome);
    }
    let deadline = harness.now() + 3 * SECOND;
    let joined = peer.wait_for(harness, deadline, &mut |peer| {
        peer.registered_vlans().contains(&VLAN)
    })?;
    tidy_listener(&mut peer, harness, dut)?;
    if !joined {
        return Ok(Outcome::fail(
            format!("took the stream on VLAN {VLAN} without declaring VLAN {VLAN} through MVRP"),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("declared VLAN {VLAN} through MVRP for the stream bound to it"),
        evidence,
    ))
}

fn bindings_after_restart(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let input = input_to_bind(&mut atdecc, harness, pics);
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        input,
        class_domain(SrClass::A).vlan_id,
    );
    let stream_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, true);
    let mut evidence = Vec::new();
    if let Err(outcome) = bind_input(&mut peer, harness, dut, input, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    if let Err(outcome) = wait_listener_ready(&mut peer, harness, stream_id, &mut evidence)? {
        tidy_input(&mut peer, harness, dut, input)?;
        return Ok(outcome);
    }
    let restarting = match reboot(&mut atdecc, harness, pics, &mut evidence) {
        Ok(restarting) => restarting,
        Err(outcome) => return Ok(outcome),
    };
    let Some(back) = wait_back(&mut peer, harness, restarting)? else {
        tidy_input(&mut peer, harness, dut, input)?;
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT's MRP never went quiet for 3 s in the {}, so it seems not to have \
                 restarted",
                restarting.limit()
            ),
            evidence,
        ));
    };
    evidence.push(note(back, "the DUT's first MRPDU after the restart"));
    let key = stream_id.to_be_bytes();
    let deadline = back + 30 * SECOND;
    let declared = peer.wait_for(harness, deadline, &mut |peer| {
        peer.records
            .iter()
            .any(|record| record.time >= back && record.declares(attribute::LISTENER, &key))
    })?;
    tidy_input(&mut peer, harness, dut, input)?;
    if !declared {
        return Ok(Outcome::fail(
            format!(
                "declared no Listener for {} in the 30 s after it came back from the restart: it \
                 lost its binding",
                id(stream_id)
            ),
            evidence,
        ));
    }
    evidence.push(note(harness.now(), "Listener Ready declared anew"));
    Ok(Outcome::pass(
        "declared Listener Ready for its bound stream again after the restart, with no new \
         binding",
        evidence,
    ))
}

fn late_advertise(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let stream_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, false);
    let mut evidence = Vec::new();
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    peer.run_for(harness, 3 * SECOND)?;
    peer.advertise_stream(harness.now(), stream_id);
    evidence.push(note(
        harness.now(),
        format!("the tester advertises {}", id(stream_id)),
    ));
    let deadline = harness.now() + 5 * SECOND;
    let ready = [ListenerState::Ready, ListenerState::ReadyFailed];
    let declared = peer.wait_for_listener(harness, deadline, stream_id, &ready)?;
    tidy_listener(&mut peer, harness, dut)?;
    if declared.is_none() {
        return Ok(Outcome::fail(
            "declared no Listener Ready within 5 s of the bound stream's Talker Advertise, \
             which came 3 s after the binding",
            evidence,
        ));
    }
    evidence.push(note(harness.now(), "the DUT declares Listener Ready"));
    Ok(Outcome::pass(
        "declared Listener Ready on the Talker Advertise of a stream bound before it came",
        evidence,
    ))
}

/// The DUT's STREAM_INPUT 0 counters: frames received and frames of an
/// unsupported format, when it reports both.
fn input_counters(atdecc: &mut Atdecc, harness: &mut dyn Harness) -> Option<(u32, u32)> {
    let counters = atdecc
        .counters(harness, 0, DescriptorType::STREAM_INPUT, 0)
        .ok()?;
    let input = counters.stream_input()?;
    Some((input.frames_rx?, input.unsupported_format?))
}

fn wrong_format(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let stream_id = stream.stream_id();
    let Some(layout) = AafLayout::of(stream.format) else {
        return Ok(Outcome::inconclusive(
            "the DUT's stream input 0 does not take AAF, the only format the tester sends",
            Vec::new(),
        ));
    };
    peer.add_stream(harness.now(), stream, true);
    let mut evidence = Vec::new();
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    if let Err(outcome) = wait_listener_ready(&mut peer, harness, stream_id, &mut evidence)? {
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(outcome);
    }
    let initial = input_counters(&mut atdecc, harness);
    peer.set_sending(harness.now(), stream_id, true);
    peer.run_for(harness, 150 * MILLISECOND)?;
    let before = input_counters(&mut atdecc, harness);
    let other_rate = if layout.sample_rate == 96_000 {
        48_000
    } else {
        96_000
    };
    let samples = u32::from(layout.samples_per_frame) * other_rate / layout.sample_rate.max(1);
    let wrong = AafLayout {
        nsr: tslan_cert_engine::srp::nsr_code(other_rate).unwrap_or(7),
        sample_rate: other_rate,
        samples_per_frame: u16::try_from(samples.max(1)).unwrap_or(1),
        ..layout
    };
    let sent_before = peer.stream_mut(stream_id).map_or(0, |stream| stream.sent);
    if let Some(tester) = peer.stream_mut(stream_id) {
        tester.builder = aaf_builder(wrong);
    }
    peer.run_for(harness, 150 * MILLISECOND)?;
    peer.set_sending(harness.now(), stream_id, false);
    let sent_wrong = peer.stream_mut(stream_id).map_or(0, |stream| stream.sent) - sent_before;
    peer.run_for(harness, 20 * MILLISECOND)?;
    let after = input_counters(&mut atdecc, harness);
    tidy_listener(&mut peer, harness, dut)?;
    let (Some((frames_before, unsupported_before)), Some((frames_after, unsupported_after))) =
        (before, after)
    else {
        return Ok(Outcome::inconclusive(
            "the DUT does not report its stream input's FRAMES_RX and UNSUPPORTED_FORMAT \
             counters through GET_COUNTERS, so its discards cannot be seen",
            evidence,
        ));
    };
    if let Some((frames_initial, _)) = initial
        && frames_before == frames_initial
    {
        evidence.push(note(
            harness.now(),
            format!("FRAMES_RX stayed at {frames_initial} through 150 ms of its own format"),
        ));
        return Ok(Outcome::inconclusive(
            "the DUT's FRAMES_RX counted none of the frames sent in its own format, so its \
             counters do not show what it receives",
            evidence,
        ));
    }
    let counted = u64::from(unsupported_after.wrapping_sub(unsupported_before));
    evidence.push(note(
        harness.now(),
        format!(
            "{sent_wrong} AVTPDUs at {other_rate} Hz sent; FRAMES_RX {frames_before} to \
             {frames_after}, UNSUPPORTED_FORMAT {unsupported_before} to {unsupported_after}"
        ),
    ));
    if sent_wrong == 0 {
        return Ok(Outcome::inconclusive(
            "the tester sent no AVTPDU of the other format",
            evidence,
        ));
    }
    if counted * 10 < sent_wrong * 9 {
        return Ok(Outcome::fail(
            format!(
                "counted {counted} of {sent_wrong} AVTPDUs at {other_rate} Hz as unsupported, on \
                 an input configured for {} Hz",
                layout.sample_rate
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("counted {counted} of {sent_wrong} AVTPDUs of another format as unsupported"),
        evidence,
    ))
}

fn probes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const SHORTEST: Nanos = 3 * SECOND;
    const LONGEST: Nanos = 5 * SECOND;
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    peer.add_stream(harness.now(), stream, false);
    let tester = peer.entity();
    let mut evidence = Vec::new();
    let mut probes = Vec::new();
    let bound = harness.now();
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    let mut take = |pdu: &Acmpdu, time: Nanos| {
        if pdu.message_type == AcmpMessageType::CONNECT_TX_COMMAND
            && pdu.talker_entity_id == tester
            && pdu.listener_entity_id == dut
        {
            probes.push(time);
        }
    };
    let deadline = bound + 9500 * MILLISECOND;
    peer.run_until(harness, deadline, &mut |event| {
        if let SrpEvent::Acmp { pdu, time } = event {
            take(pdu, *time);
        }
        Control::Continue
    })?;
    tidy_listener(&mut peer, harness, dut)?;
    let probes: Vec<Nanos> = probes.into_iter().filter(|time| *time >= bound).collect();
    evidence.push(note(
        harness.now(),
        format!("{} CONNECT_TX from the DUT in 9.5 s", probes.len()),
    ));
    let intervals: Vec<Nanos> = probes.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let regular = intervals.len() >= 2
        && intervals
            .iter()
            .all(|interval| (SHORTEST..=LONGEST).contains(interval));
    if regular {
        return Ok(Outcome::pass(
            format!(
                "probed the unadvertised talker {} times in 9.5 s, every {} s",
                probes.len(),
                intervals
                    .iter()
                    .map(|interval| format!("{:.1}", milliseconds(*interval) / 1000.0))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            evidence,
        ));
    }
    let summary = format!(
        "sent {} CONNECT_TX in the 9.5 s after the binding to a talker that did not advertise, \
         not one every 3 to 5 s",
        probes.len()
    );
    if pics.streams.probes {
        Ok(Outcome::fail(
            format!("{summary}, though its PICS says it probes"),
            evidence,
        ))
    } else {
        Ok(Outcome::new(Verdict::Warn, summary, evidence))
    }
}

// ---------------------------------------------------------------------
// The grandmaster and the media clock (§2.3)

/// A clock that becomes domain 0's grandmaster in CORE-14.1 and CORE-37.1,
/// as a bridge would relay it.
const NEW_GRANDMASTER: gptp::ClockIdentity = gptp::ClockIdentity(0x0200_5eff_fe77_0014);

/// How long the tester leads domain 0 before a test changes it, so a DUT
/// that led before has followed it and cleared `tu` again.
const GRANDMASTER_SETTLE: Nanos = 8 * SECOND;

/// The time in which `tu` must stay clear before a change.
const TU_CLEAR_BEFORE: Nanos = SECOND;

/// Whether a frame of the DUT's stream has `tu` set.
fn tu_set(frame: &StreamFrame) -> bool {
    frame.avtpdu.get(3).is_some_and(|octet| octet & 0x01 != 0)
}

/// What a test of §2.3 has once the DUT streams under the tester's
/// grandmaster: the peer, the DUT's entity, and its stream.
struct UnderGrandmaster {
    peer: SrpPeer,
    dut: EntityId,
    stream: DutStream,
    /// The longest time between two of its frames in the second before.
    widest_gap: Nanos,
}

/// Plays domain 0's grandmaster, has the DUT stream its first stream
/// output, and waits until the stream has had `tu` clear for 1 s: what
/// the test goes on with, or the outcome that says why it cannot.
fn stream_under_grandmaster(
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<UnderGrandmaster, Outcome>, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(Err(outcome)),
    };
    let start = harness.now();
    let mut peer = neighbor(harness, pics).with_domain0_grandmaster(harness);
    evidence.push(note(start, "tslan-cert leads domain 0"));
    let stream = match start_dut_stream(&mut peer, harness, dut, evidence)? {
        Ok(stream) => stream,
        Err(outcome) => {
            peer.finish(harness)?;
            return Ok(Err(outcome));
        }
    };
    let settled = (start + GRANDMASTER_SETTLE).max(harness.now());
    peer.run_until(harness, settled, &mut |_| Control::Continue)?;
    let stream_id = stream.declaration.stream_id;
    let clear_until = harness.now() + TU_CLEAR_BEFORE;
    let frames = peer.collect_stream(harness, clear_until, stream_id)?;
    if frames.is_empty() {
        tidy_talker(&mut peer, harness, dut)?;
        return Ok(Err(Outcome::inconclusive(
            format!(
                "the DUT's stream {} stopped before the grandmaster changed",
                id(stream_id)
            ),
            std::mem::take(evidence),
        )));
    }
    if let Some(frame) = frames.iter().find(|frame| tu_set(frame)) {
        evidence.push(note(frame.time, "a frame with tu set"));
        tidy_talker(&mut peer, harness, dut)?;
        return Ok(Err(Outcome::inconclusive(
            "the DUT's stream still had tu set with no change of grandmaster in sight, so a \
             change cannot be told from it",
            std::mem::take(evidence),
        )));
    }
    evidence.push(note(
        harness.now(),
        format!("{} frames with tu clear in 1 s", frames.len()),
    ));
    let widest_gap = frames
        .windows(2)
        .map(|pair| pair[1].time - pair[0].time)
        .max()
        .unwrap_or(0);
    Ok(Ok(UnderGrandmaster {
        peer,
        dut,
        stream,
        widest_gap,
    }))
}

/// Hands domain 0's grandmastership to [`NEW_GRANDMASTER`] and collects
/// the DUT's stream for 1 s: when the change went, and the frames.
fn change_and_collect(
    under: &mut UnderGrandmaster,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<(Nanos, Vec<StreamFrame>), HarnessError> {
    let changed = harness.now();
    if let Some(domain0) = under.peer.domain0() {
        domain0.change_grandmaster(changed, NEW_GRANDMASTER, 0);
    }
    evidence.push(note(
        changed,
        format!("Announce of a new grandmaster, {NEW_GRANDMASTER}"),
    ));
    let stream_id = under.stream.declaration.stream_id;
    let frames = under
        .peer
        .collect_stream(harness, changed + SECOND, stream_id)?;
    Ok((changed, frames))
}

fn tu_on_change(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const PROMPT: Nanos = 100 * MILLISECOND;
    let mut evidence = Vec::new();
    let mut under = match stream_under_grandmaster(harness, pics, &mut evidence)? {
        Ok(under) => under,
        Err(outcome) => return Ok(outcome),
    };
    let (changed, frames) = change_and_collect(&mut under, harness, &mut evidence)?;
    tidy_talker(&mut under.peer, harness, under.dut)?;
    let Some(first) = frames.iter().find(|frame| tu_set(frame)) else {
        return Ok(Outcome::fail(
            format!(
                "set tu in none of {} frames in the 1 s after the grandmaster changed",
                frames.len()
            ),
            evidence,
        ));
    };
    let after = first.time - changed;
    evidence.push(note(first.time, "the first frame with tu set"));
    if after > PROMPT {
        return Ok(Outcome::fail(
            format!(
                "set tu {:.1} ms after the grandmaster changed, later than 100 ms",
                milliseconds(after)
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "set tu {:.1} ms after the grandmaster changed",
            milliseconds(after)
        ),
        evidence,
    ))
}

fn tu_held(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const HOLD: Nanos = 250 * MILLISECOND;
    // For the DUT's clock and its frames' spacing.
    const TOLERANCE: Nanos = 2 * MILLISECOND;
    let mut evidence = Vec::new();
    let mut under = match stream_under_grandmaster(harness, pics, &mut evidence)? {
        Ok(under) => under,
        Err(outcome) => return Ok(outcome),
    };
    let (_, frames) = change_and_collect(&mut under, harness, &mut evidence)?;
    tidy_talker(&mut under.peer, harness, under.dut)?;
    let Some(first) = frames.iter().position(tu_set) else {
        return Ok(Outcome::inconclusive(
            "the DUT set tu in no frame in the 1 s after the grandmaster changed, so how long \
             it holds it cannot be told (see CORE-14.1)",
            evidence,
        ));
    };
    let set_at = frames[first].time;
    evidence.push(note(set_at, "the first frame with tu set"));
    let cleared = frames[first..]
        .iter()
        .find(|frame| frame.time < set_at + HOLD - TOLERANCE && !tu_set(frame));
    if let Some(cleared) = cleared {
        evidence.push(note(cleared.time, "a frame with tu clear"));
        return Ok(Outcome::new(
            Verdict::Warn,
            format!(
                "cleared tu {:.1} ms after it first set it, before 250 ms",
                milliseconds(cleared.time - set_at)
            ),
            evidence,
        ));
    }
    let held = frames[first..]
        .iter()
        .take_while(|frame| tu_set(frame))
        .last()
        .map_or(0, |frame| frame.time - set_at);
    if frames.last().is_none_or(|frame| frame.time < set_at + HOLD) {
        return Ok(Outcome::inconclusive(
            "the DUT's stream ended within 250 ms of tu being set",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "kept tu set {:.1} ms from the first frame that set it",
            milliseconds(held)
        ),
        evidence,
    ))
}

fn stream_through_loss(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 6 * SECOND;
    // Beyond the stream's own widest spacing before the loss.
    const SLACK: Nanos = 20 * MILLISECOND;
    let mut evidence = Vec::new();
    let mut under = match stream_under_grandmaster(harness, pics, &mut evidence)? {
        Ok(under) => under,
        Err(outcome) => return Ok(outcome),
    };
    let longest_gap = under.widest_gap + SLACK;
    let lost = harness.now();
    if let Some(domain0) = under.peer.domain0() {
        domain0.announcing = false;
        domain0.syncing = false;
    }
    evidence.push(note(lost, "tslan-cert stops its Announce and Sync"));
    let stream_id = under.stream.declaration.stream_id;
    let frames = under
        .peer
        .collect_stream(harness, lost + OBSERVE, stream_id)?;
    tidy_talker(&mut under.peer, harness, under.dut)?;
    let Some(last) = frames.last() else {
        return Ok(Outcome::new(
            Verdict::Warn,
            "the stream stopped as the grandmaster went",
            evidence,
        ));
    };
    for pair in frames.windows(2) {
        let [previous, frame] = [&pair[0], &pair[1]];
        let expected = previous
            .avtpdu
            .get(2)
            .map(|sequence| sequence.wrapping_add(1));
        if frame.avtpdu.get(2).copied() != expected {
            evidence.push(note(
                frame.time,
                format!(
                    "sequence_num {} after {}",
                    frame.avtpdu.get(2).copied().unwrap_or(0),
                    previous.avtpdu.get(2).copied().unwrap_or(0)
                ),
            ));
            return Ok(Outcome::new(
                Verdict::Warn,
                format!(
                    "lost frames {:.0} ms after the grandmaster went: a sequence_num is missing",
                    milliseconds(frame.time - lost)
                ),
                evidence,
            ));
        }
        if frame.time - previous.time > longest_gap {
            evidence.push(note(
                frame.time,
                format!(
                    "{:.1} ms since the frame before",
                    milliseconds(frame.time - previous.time)
                ),
            ));
            return Ok(Outcome::new(
                Verdict::Warn,
                format!(
                    "the stream paused {:.1} ms, {:.0} ms after the grandmaster went",
                    milliseconds(frame.time - previous.time),
                    milliseconds(previous.time - lost)
                ),
                evidence,
            ));
        }
    }
    if lost + OBSERVE - last.time > longest_gap {
        evidence.push(note(last.time, "the stream's last frame"));
        return Ok(Outcome::new(
            Verdict::Warn,
            format!(
                "the stream stopped {:.1} s after the grandmaster went",
                milliseconds(last.time - lost) / 1000.0
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "streamed {} frames in the 6 s after the grandmaster went, with no sequence_num \
             missing and no gap over {:.1} ms",
            frames.len(),
            milliseconds(longest_gap)
        ),
        evidence,
    ))
}

// ---------------------------------------------------------------------
// The listener's stream ID and its Talker Failed (§4.3, §4.4)

fn asking_failed(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const ASKING_WAIT: Nanos = 2 * SECOND;
    const READY_WAIT: Nanos = 5 * SECOND;
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let stream_id = stream.stream_id();
    let failed = TalkerDeclaration {
        failure: Some(avb_mrp::msrp::TalkerFailure {
            bridge_id: 0x8000_0200_5eff_0001,
            code: 1,
        }),
        ..stream.declaration
    };
    peer.add_stream(harness.now(), stream, false);
    peer.advertise(harness.now(), &failed);
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "Talker Failed for {}, failure code 1 (insufficient bandwidth)",
            id(stream_id)
        ),
    )];
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    let bound = harness.now();
    let asking = [ListenerState::AskingFailed];
    let declared = peer.wait_for_listener(harness, bound + ASKING_WAIT, stream_id, &asking)?;
    if declared.is_none() {
        let state = peer
            .registered_listener(stream_id)
            .map_or("no Listener".to_owned(), |state| format!("{state:?}"));
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(Outcome::fail(
            format!(
                "declared {state} for {}, not Listener Asking Failed, within 2 s of a binding \
                 to a stream whose talker declares Talker Failed",
                id(stream_id)
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        "the DUT declares Listener Asking Failed",
    ));
    // An Lv ends the Talker Failed, so the tester declares the Advertise alone.
    peer.withdraw_talker(harness.now(), stream_id);
    peer.advertise_stream(harness.now(), stream_id);
    evidence.push(note(
        harness.now(),
        "Talker Advertise in place of Talker Failed",
    ));
    let ready = [ListenerState::Ready, ListenerState::ReadyFailed];
    let deadline = harness.now() + READY_WAIT;
    let declared = peer.wait_for_listener(harness, deadline, stream_id, &ready)?;
    tidy_listener(&mut peer, harness, dut)?;
    if declared.is_none() {
        return Ok(Outcome::fail(
            "declared no Listener Ready within 5 s of the Talker Advertise that followed the \
             Talker Failed",
            evidence,
        ));
    }
    evidence.push(note(harness.now(), "the DUT declares Listener Ready"));
    Ok(Outcome::pass(
        "declared Listener Asking Failed on the Talker Failed, then Listener Ready on the \
         Talker Advertise",
        evidence,
    ))
}

fn new_stream_id(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const READY_WAIT: Nanos = 5 * SECOND;
    let mut atdecc = Atdecc::new(harness);
    let dut = match dut_entity(&mut atdecc, harness) {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut peer = neighbor(harness, pics);
    let stream = tester_stream(
        &peer,
        &mut atdecc,
        harness,
        pics,
        0,
        class_domain(SrClass::A).vlan_id,
    );
    let first_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, true);
    let mut evidence = Vec::new();
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    if let Err(outcome) = wait_listener_ready(&mut peer, harness, first_id, &mut evidence)? {
        tidy_listener(&mut peer, harness, dut)?;
        return Ok(outcome);
    }
    // The same output under a new stream ID, as a talker that took one would.
    let new_id = first_id ^ 0x00f1;
    peer.withdraw_talker(harness.now(), first_id);
    if let Some(stream) = peer.stream_mut(first_id) {
        stream.declaration.stream_id = new_id;
    }
    peer.advertise_stream(harness.now(), new_id);
    evidence.push(note(
        harness.now(),
        format!(
            "the tester's stream is now {} in place of {}",
            id(new_id),
            id(first_id)
        ),
    ));
    if let Err(outcome) = bind_first_input(&mut peer, harness, dut, &mut evidence)? {
        peer.finish(harness)?;
        return Ok(outcome);
    }
    let ready = [ListenerState::Ready, ListenerState::ReadyFailed];
    let deadline = harness.now() + READY_WAIT;
    let declared = peer.wait_for_listener(harness, deadline, new_id, &ready)?;
    tidy_listener(&mut peer, harness, dut)?;
    if declared.is_none() {
        return Ok(Outcome::fail(
            format!(
                "declared no Listener Ready for {} within 5 s of a probe answer that gave it, \
                 keeping the stream ID {} it had stored",
                id(new_id),
                id(first_id)
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!("the DUT declares Listener Ready for {}", id(new_id)),
    ));
    Ok(Outcome::pass(
        format!(
            "stored the new stream ID {} from the probe answer and declared Listener Ready for it",
            id(new_id)
        ),
        evidence,
    ))
}
