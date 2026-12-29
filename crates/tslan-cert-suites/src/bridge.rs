//! The bridge rows of the Robotics Profile 1.0 and the Robotics TSCF
//! Streams Profile 1.0: the Working Clock, domain 0 and its BTCA,
//! untagged gPTP, priorities and SR class C, policing of priority 7, and
//! class C's reservations; and the AVB Core MRP rows that a bridge meets
//! between two of its ports: splitting, LeaveTime and invalid fields.
//!
//! The tests drive several of the bridge's ports at once, each tester port
//! cabled to one of the bridge's: tester port `i` to bridge port `i`. On
//! the ports a test makes the bridge's SRP domain core ports, tslan-cert
//! runs a gPTP neighbor and an endpoint's MSRP and MVRP participants, so
//! that the bridge counts the port asCapable and in its SRP domain.
//! Each test starts by taking the links down for 1 s and up again, so
//! that nothing an earlier test left behind on the bridge counts.

use avb_mrp::mrpdu::{self, Event, Message};
use avb_mrp::msrp::{self, Domain, ListenerState, TalkerDeclaration, TalkerFailure, attribute};
use avb_mrp::participant::Registration;
use gptp::MessageType;
use gptp::message::Body;
use gptp::relay::SystemIdentity;
use tslan_cert_engine::bridge_peer::{
    Application, Control, NeighborEvent, Neighbors, SR_VLAN, WORKING_CLOCK_DOMAIN, grandmaster,
    tag_of, tagged_frame,
};
use tslan_cert_engine::{
    Evidence, Frame, Harness, HarnessError, MILLISECOND, MacAddress, Nanos, Outcome, PortIndex,
    SECOND,
};

use crate::{Observes, Pics, SrClass, TestCase, Untested, UntestedRequirement, bridges};

/// The bridge requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "ROBO-02",
        how: Untested::Declared(
            "whether the bridge can be the Working Clock grandmaster, and that it keeps the \
             grandmaster rules while an actuator is armed, is the vendor's statement: an armed \
             actuator is a state of the robot behind the bridge that the tester cannot set",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-06",
        how: Untested::NotTestable(
            "static idle slopes, the Tier 1 cycle bounds, and the Tier 2 TAS window and the length \
             of its guard band show only in how the bridge spaces frames under load at line rate, \
             which needs hardware receive stamps and traffic generation this version lacks; class \
             C's share of the 75% is checked by TSCF-21.1",
        ),
    },
    UntestedRequirement {
        requirement: "ROBO-31",
        how: Untested::NotTestable(
            "a bridge splits frames only towards a port that supports Frame Preemption too, and \
             that port's hardware joins the fragments before tslan-cert sees them; reading which \
             priorities are express needs port support this version lacks. A Tier 2 bridge \
             conforms without Frame Preemption",
        ),
    },
    UntestedRequirement {
        requirement: "TSCF-20",
        how: Untested::NotTestable(
            "the queue a priority goes to, and whether that queue is shaped, show only in the \
             order and spacing of frames when several queues hold frames at once at line rate, \
             which needs hardware receive stamps and traffic generation this version lacks",
        ),
    },
];

/// A test for bridges that claim the Robotics Profile.
pub fn robotics_bridges(pics: &Pics) -> Option<&'static str> {
    bridges(pics).or_else(|| {
        (!pics.claims("robotics")).then_some("the DUT does not claim the Robotics Profile")
    })
}

/// Why a test of a bridge's MSRP does not apply to a bridge that runs
/// none, as a Robotics bridge whose streams are all statically
/// provisioned may (Robotics, §3.1).
fn no_msrp(pics: &Pics) -> Option<&'static str> {
    (!pics.bridge.msrp).then_some("the bridge runs no MSRP (bridge.msrp)")
}

/// A test for bridges that claim the Robotics Profile and run MSRP.
fn msrp_robotics_bridges(pics: &Pics) -> Option<&'static str> {
    robotics_bridges(pics).or_else(|| no_msrp(pics))
}

/// A test for bridges that claim the Robotics Profile and name the
/// ports that face an external service, tether or docking port.
fn external_port_bridges(pics: &Pics) -> Option<&'static str> {
    robotics_bridges(pics).or_else(|| {
        pics.bridge.external_ports.is_empty().then_some(
            "the PICS names no port that faces an external service, tether or docking port \
             (bridge.external_ports)",
        )
    })
}

/// A test for bridges that claim the Robotics TSCF Streams Profile and
/// run MSRP.
pub fn tscf_bridges(pics: &Pics) -> Option<&'static str> {
    bridges(pics)
        .or_else(|| {
            (!pics.claims("robotics_tscf"))
                .then_some("the DUT does not claim the Robotics TSCF Streams Profile")
        })
        .or_else(|| no_msrp(pics))
}

/// A test for bridges that claim the Robotics TSCF Streams Profile and SR
/// class C.
pub fn tscf_class_c_bridges(pics: &Pics) -> Option<&'static str> {
    tscf_bridges(pics).or_else(|| {
        (!pics.sr_classes.contains(&SrClass::C)).then_some("the DUT does not support SR class C")
    })
}

/// The bridge tests of the Robotics and Robotics TSCF profiles.
pub static TESTS: [TestCase; 13] = [
    TestCase {
        id: "ROBO-01.1",
        requirement: "ROBO-01",
        title: "Working Clock relayed, roles fixed",
        purpose: "Plays the Working Clock grandmaster (gPTP domain 1) on the first port the PICS \
            names for it and a neighbor on the second. Checks that the bridge starts measuring \
            the link at 31.25 ms (log -5), never more than 1 s apart, and relays the time at \
            log -7 or -6; then offers a better grandmaster on the second port and checks that \
            the bridge keeps its port roles.",
        observes: Observes::Wire,
        duration_seconds: 21,
        applies: robotics_bridges,
        ports: 2,
        run: working_clock_relayed,
    },
    TestCase {
        id: "ROBO-03.1",
        requirement: "ROBO-03",
        title: "Domain 0 BTCA follows the best clock",
        purpose: "Offers a grandmaster of priority1 100 on port 0 and checks that the bridge \
            announces it and relays its Sync on port 1; then offers a better one, priority1 50, \
            on port 1 and checks that the bridge announces that one on port 0.",
        observes: Observes::Wire,
        duration_seconds: 41,
        applies: robotics_bridges,
        ports: 2,
        run: domain_0_btca,
    },
    TestCase {
        id: "ROBO-04.1",
        requirement: "ROBO-04",
        title: "gPTP frames untagged",
        purpose: "Runs gPTP neighbors on two ports, one of them a grandmaster, for 15 s, and \
            checks that every gPTP frame the bridge sends is untagged and that it answers the \
            tester's untagged Pdelay_Req. The queue the frames leave from, and whether it is \
            express, does not show on the wire.",
        observes: Observes::Wire,
        duration_seconds: 18,
        applies: robotics_bridges,
        ports: 2,
        run: untagged_gptp,
    },
    TestCase {
        id: "ROBO-05.1",
        requirement: "ROBO-05",
        title: "SR classes and eight priorities kept",
        purpose: "Makes ports 1 and 2 core ports of the SRP domain, checks the bridge's Domain \
            declarations (class A at 3, B at 2, C at its configured priority, on VID 2), then \
            sends a frame at each of the 8 priorities into port 1 and checks that each leaves \
            port 2 at the priority it came in with.",
        observes: Observes::Wire,
        duration_seconds: 13,
        applies: msrp_robotics_bridges,
        ports: 3,
        run: priorities_kept,
    },
    TestCase {
        id: "ROBO-20.1",
        requirement: "ROBO-20",
        title: "Working Clock kept from outside ports",
        purpose: "Plays the Working Clock grandmaster on the first port the PICS names for it and \
            a neighbor on the second, then offers a better domain 1 grandmaster, priority1 10, \
            on the first port that faces an external service, tether or docking port \
            (bridge.external_ports). The bridge must never take it: its domain 1 Announce \
            towards the neighbor must keep naming the robot's grandmaster, whose time the \
            neighbor must keep.",
        observes: Observes::Wire,
        duration_seconds: 14,
        applies: external_port_bridges,
        ports: 3,
        run: external_port_kept_out,
    },
    TestCase {
        id: "ROBO-07.1",
        requirement: "ROBO-07",
        title: "Priority 7 policed on ingress",
        purpose: "On ports 0 and 1 in turn, checks that a priority 0 frame crosses the bridge, \
            then sends priority 7 frames over the provisioned size, frames at the provisioned \
            size and heartbeat rate, and a burst of 10, and checks that none of the first, all \
            of the second and no more of the burst than its allowance leave the other port.",
        observes: Observes::Wire,
        duration_seconds: 5,
        applies: robotics_bridges,
        ports: 2,
        run: safety_policing,
    },
    TestCase {
        id: "TSCF-17.1",
        requirement: "TSCF-17",
        title: "SR class C declared or bounded",
        purpose: "For a bridge whose PICS states class C, checks that it declares a Domain for \
            class C on its ports. For one that does not, declares a class C talker on port 0 \
            with a listener on port 1, and checks that the bridge declares no class C Domain \
            and does not pass the talker on as Talker Advertise.",
        observes: Observes::Wire,
        duration_seconds: 16,
        applies: tscf_bridges,
        ports: 2,
        run: class_c_supported,
    },
    TestCase {
        id: "TSCF-18.1",
        requirement: "TSCF-18",
        title: "Class C priority and interval",
        purpose: "Declares the SRP domain's class C (its PICS priority, VID 2) on ports 0 and 1, \
            then a class C stream that takes about 70% of the port at the domain's class C \
            interval, and checks that the bridge reserves it: a bridge with another class C \
            priority fails it, and one that counts a shorter interval finds it over 75%.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: tscf_class_c_bridges,
        ports: 2,
        run: class_c_priority_and_interval,
    },
    TestCase {
        id: "TSCF-19.1",
        requirement: "TSCF-19",
        title: "Class C regenerated at a boundary",
        purpose: "Leaves port 0 without gPTP, so that it is an SRP domain boundary, makes port 1 \
            a core port, sends frames at the class C priority into port 0, and checks that they \
            leave port 1 at priority 0.",
        observes: Observes::Wire,
        duration_seconds: 12,
        applies: tscf_class_c_bridges,
        ports: 2,
        run: class_c_regenerated,
    },
    TestCase {
        id: "TSCF-21.1",
        requirement: "TSCF-21",
        title: "Classes A, B and C within 75%",
        purpose: "Reserves a class C stream of about 9% of a port and a class A stream of about \
            46% on it, then asks for a class A stream of about 28% more, and checks that the \
            bridge refuses that one for insufficient bandwidth.",
        observes: Observes::Wire,
        duration_seconds: 21,
        applies: tscf_class_c_bridges,
        ports: 2,
        run: within_75_percent,
    },
    TestCase {
        id: "CORE-09.2",
        requirement: "CORE-09",
        title: "Bridge splits passed-on declarations",
        purpose: "Declares 70 class A talkers on port 0, more than one MRPDU holds, and checks \
            for 4 s that the bridge passes every one on to port 1 in MRPDUs of no more than \
            1500 octets.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: bridges,
        ports: 2,
        run: passed_on_split,
    },
    TestCase {
        id: "CORE-10.2",
        requirement: "CORE-10",
        title: "Bridge passes a Leave on in time",
        purpose: "Declares a talker on port 0, waits for the bridge to pass it on to port 1, \
            withdraws it, and checks that the bridge withdraws it on port 1 within 1.4 s: the \
            tester's Leave within 0.2 s, a LeaveTime of at most 1 s, and the bridge's own Leave \
            within 0.2 s.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: bridges,
        ports: 2,
        run: leave_passed_on,
    },
    TestCase {
        id: "CORE-11.2",
        requirement: "CORE-11",
        title: "Bridge discards after an invalid field",
        purpose: "Sends on port 0 an MRPDU whose first Talker Advertise has a ThreePackedEvent \
            of 255, followed by a second talker, and checks that the bridge passes neither on \
            to port 1; then declares the second talker properly to show that it would.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: bridges,
        ports: 2,
        run: invalid_field_discarded,
    },
];

/// How long [`fresh_neighbors`] keeps the links down.
const LINK_DOWN: Nanos = SECOND;

/// Takes every test port's link down and up again, as the AVB Core tests
/// do with theirs, and gives the tester's side of them with nothing
/// running yet. The bridge starts the test with fresh ports: gPTP
/// measuring anew, MRP declaring afresh, and nothing a test before left
/// behind, such as the Pdelay that CORE-06.1 makes it stop for 300 s.
fn fresh_neighbors(harness: &mut dyn Harness) -> Result<Neighbors, HarnessError> {
    let ports = harness.port_count();
    for port in 0..ports {
        harness.set_link(port, false)?;
    }
    let down_until = harness.now() + LINK_DOWN;
    harness.wait_until(down_until)?;
    for port in 0..ports {
        harness.set_link(port, true)?;
    }
    Ok(Neighbors::new(harness))
}

/// How long a port takes to become a core port: Pdelay exchanges for
/// asCapable, and the neighbors' Domain declarations.
const WARM_UP: Nanos = 8 * SECOND;

/// How long the bridge has to pass on a declaration.
const PROPAGATION: Nanos = 3 * SECOND;

/// Where the test streams go: in the locally administered block 1722
/// leaves to MAAP.
const STREAM_DESTINATION: [u8; 6] = [0x91, 0xe0, 0xf0, 0x00, 0xfe, 0x00];

/// The ethertype of the test frames: IEEE's local experimental one.
const TEST_ETHERTYPE: u16 = 0x88b5;

/// Octets a stream frame takes on Ethernet beyond its payload, as IEEE
/// 802.1Q-2022 35.2.4.2 counts them: preamble, header with tag, frame
/// check, interframe gap, and one more.
const FRAME_OVERHEAD: u64 = 43;

/// Class measurement intervals a second for classes A and B.
const CLASS_A_INTERVALS: u32 = 8000;

/// The class ID of SR class C (IEEE 802.1Q-2022 Table 35-7).
const CLASS_C_ID: u8 = 4;

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// The SR class domains the PICS says the bridge's SRP domain uses.
fn pics_domains(pics: &Pics) -> Vec<Domain> {
    let mut domains = vec![Domain::CLASS_A, Domain::CLASS_B];
    if pics.sr_classes.contains(&SrClass::C) {
        domains.push(Domain {
            priority: pics.bridge.class_c_priority,
            ..Domain::CLASS_C
        });
    }
    domains
}

/// Makes `ports` core ports of the bridge's SRP domain: a gPTP neighbor
/// and an endpoint's participants on each, declaring `domains` and the SR
/// VLAN, for [`WARM_UP`].
fn make_core_ports(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    ports: &[PortIndex],
    domains: &[Domain],
) -> Result<(), HarnessError> {
    for port in ports {
        neighbors.add_gptp(
            harness,
            *port,
            SystemIdentity::not_grandmaster_capable(
                neighbors.clock(*port).unwrap_or(gptp::ClockIdentity(0)),
            ),
        );
        neighbors.add_mrp(harness, *port);
        neighbors.declare_domains(harness, *port, domains);
        neighbors.declare_vlan(harness, *port, SR_VLAN);
    }
    let warmed = harness.now() + WARM_UP;
    neighbors.wait_until(harness, warmed)
}

/// A stream ID of the tester's: its port's MAC address and `unique`.
fn stream_id(harness: &dyn Harness, unique: u16) -> u64 {
    let [a, b, c, d, e, f] = harness.mac(0).0;
    u64::from_be_bytes([a, b, c, d, e, f, 0, 0]) | u64::from(unique)
}

/// A talker of the tester's in `domain`, of `frames` frames of
/// `frame_size` octets each class measurement interval.
fn talker(
    stream_id: u64,
    unique: u8,
    domain: Domain,
    frame_size: u16,
    frames: u16,
) -> TalkerDeclaration {
    let mut destination = STREAM_DESTINATION;
    destination[5] = unique;
    TalkerDeclaration {
        stream_id,
        destination: avb_mrp::MacAddress(destination),
        vlan_id: domain.vlan_id,
        max_frame_size: frame_size,
        max_interval_frames: frames,
        priority: domain.priority,
        rank: true,
        accumulated_latency: 0,
        failure: None,
        event: Event::JoinIn,
    }
}

/// The bandwidth a stream takes, in bits a second, at `intervals`
/// class measurement intervals a second.
fn bandwidth(declaration: &TalkerDeclaration, intervals: u32) -> u64 {
    (u64::from(declaration.max_frame_size) + FRAME_OVERHEAD)
        * 8
        * u64::from(declaration.max_interval_frames)
        * u64::from(intervals)
}

/// The frames each interval that come nearest to `share` of a link of
/// `link_bits` bits a second, with frames of `frame_size` octets.
fn frames_for(share: f64, link_bits: u64, frame_size: u16, intervals: u32) -> u16 {
    let per_frame = (u64::from(frame_size) + FRAME_OVERHEAD) * 8 * u64::from(intervals);
    let frames = (share * link_bits as f64 / per_frame.max(1) as f64).round();
    (frames as u16).max(1)
}

/// Class C's intervals a second, from the PICS.
fn class_c_intervals(pics: &Pics) -> u32 {
    1_000_000 / pics.bridge.class_c_interval_us.max(1)
}

/// The link's bits a second, from the PICS.
fn link_bits(pics: &Pics) -> u64 {
    u64::from(pics.bridge.link_speed_mbps) * 1_000_000
}

/// How the bridge stands with a talker on a port: as it declares it.
fn describe_talker(declaration: Option<&TalkerDeclaration>) -> String {
    match declaration {
        None => "no talker declaration".to_owned(),
        Some(TalkerDeclaration {
            failure: Some(TalkerFailure { code, .. }),
            ..
        }) => format!("Talker Failed, code {code} ({})", failure_name(*code)),
        Some(_) => "Talker Advertise".to_owned(),
    }
}

/// An SR class's letter, from its class ID (IEEE 802.1Q-2022 Table
/// 35-7).
fn class_name(class_id: u8) -> String {
    match class_id {
        6 => "A".to_owned(),
        5 => "B".to_owned(),
        4 => "C".to_owned(),
        other => format!("ID {other}"),
    }
}

/// The name of an MSRP failure code (IEEE 802.1Q-2022 Table 35-6).
fn failure_name(code: u8) -> &'static str {
    match code {
        1 => "insufficient bandwidth",
        2 => "insufficient bridge resources",
        3 => "insufficient bandwidth for the traffic class",
        4 => "stream ID in use by another talker",
        5 => "stream destination address in use",
        6 => "stream preempted by a higher rank",
        7 => "reported latency changed",
        8 => "egress port is not AVB capable",
        9 => "use a different destination address",
        10 => "out of MSRP resources",
        11 => "out of MMRP resources",
        12 => "cannot store destination address",
        13 => "requested priority is not an SR class priority",
        14 => "MaxFrameSize too large for the media",
        15 => "MSRP maximum fan-in ports limit reached",
        16 => "changes in first value for a registered stream ID",
        17 => "VLAN is blocked on this egress port",
        18 => "VLAN tagging is disabled on this egress port",
        19 => "SR class priority mismatch",
        _ => "an unknown code",
    }
}

/// Runs the neighbors until the bridge declares a talker for `stream_id`
/// on `port`, or `deadline`.
fn await_talker(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    port: PortIndex,
    stream_id: u64,
    deadline: Nanos,
) -> Result<Option<TalkerDeclaration>, HarnessError> {
    while harness.now() < deadline {
        if let Some(declaration) = neighbors.talker(port, stream_id) {
            return Ok(Some(declaration));
        }
        let step = (harness.now() + 100 * MILLISECOND).min(deadline);
        neighbors.wait_until(harness, step)?;
    }
    Ok(neighbors.talker(port, stream_id))
}

/// Declares `declaration` as a talker on port `talker_port`, waits for
/// the bridge to pass it on to `listener_port`, declares a listener Ready
/// there, and gives back how the bridge declares the talker on
/// `listener_port` once it has had time to reserve it.
fn reserve(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    talker_port: PortIndex,
    listener_port: PortIndex,
    declaration: &TalkerDeclaration,
) -> Result<Option<TalkerDeclaration>, HarnessError> {
    neighbors.declare_talker(harness, talker_port, declaration);
    let deadline = harness.now() + PROPAGATION;
    if await_talker(
        harness,
        neighbors,
        listener_port,
        declaration.stream_id,
        deadline,
    )?
    .is_none()
    {
        return Ok(None);
    }
    neighbors.declare_listener(
        harness,
        listener_port,
        declaration.stream_id,
        ListenerState::Ready,
    );
    let settled = harness.now() + PROPAGATION;
    neighbors.wait_until(harness, settled)?;
    Ok(neighbors.talker(listener_port, declaration.stream_id))
}

/// An Announce seen: when, the grandmaster it names and that one's
/// priority1.
type Announced = (Nanos, gptp::ClockIdentity, u8);

/// The Announce the bridge sends on `port` last, until `deadline`, and
/// whether it relayed a Sync there.
fn watch_announce(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    port: PortIndex,
    deadline: Nanos,
) -> Result<(Option<Announced>, u32), HarnessError> {
    let mut last = None;
    let mut syncs = 0;
    neighbors.run_until(harness, deadline, &mut |event| {
        if let NeighborEvent::Gptp {
            port: from,
            message,
            time,
        } = event
            && *from == port
            && message.header.domain == 0
        {
            match message.body {
                Body::Announce(announce) => {
                    last = Some((*time, announce.grandmaster, announce.priority1));
                }
                Body::Sync { .. } => syncs += 1,
                _ => {}
            }
        }
        Control::Continue
    })?;
    Ok((last, syncs))
}

/// The priority1 the tester's Working Clock grandmaster announces.
const WORKING_CLOCK_PRIORITY1: u8 = 246;

/// The Common Mean Link Delay Service's majorSdoId.
const CMLDS: u8 = 2;

/// What the tester saw of the bridge's Working Clock on one port.
#[derive(Default)]
struct WorkingClockSeen {
    /// gPTP messages of any kind.
    messages: u32,
    /// Each Pdelay_Req of the Common Mean Link Delay Service: when, and
    /// its logMessageInterval.
    requests: Vec<(Nanos, i8)>,
    /// Each domain 1 Sync: when, and its logMessageInterval.
    syncs: Vec<(Nanos, i8)>,
    /// The grandmaster the last domain 1 Announce named, and when.
    announced: Option<(Nanos, gptp::ClockIdentity)>,
    /// Each domain 1 Announce: when, and the grandmaster it named.
    announces: Vec<(Nanos, gptp::ClockIdentity)>,
}

/// Runs the neighbors until `deadline`, and gives what each port saw of
/// the bridge's Working Clock.
fn watch_working_clock(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    deadline: Nanos,
) -> Result<Vec<WorkingClockSeen>, HarnessError> {
    let mut seen: Vec<WorkingClockSeen> = (0..harness.port_count())
        .map(|_| WorkingClockSeen::default())
        .collect();
    neighbors.run_until(harness, deadline, &mut |event| {
        if let NeighborEvent::Gptp {
            port,
            message,
            time,
        } = event
            && let Some(port_seen) = seen.get_mut(*port)
        {
            let header = &message.header;
            port_seen.messages += 1;
            match message.body {
                Body::PdelayReq { .. } if header.major_sdo_id == CMLDS => {
                    port_seen.requests.push((*time, header.log_interval));
                }
                Body::Sync { .. } if header.domain == WORKING_CLOCK_DOMAIN => {
                    port_seen.syncs.push((*time, header.log_interval));
                }
                Body::Announce(announce) if header.domain == WORKING_CLOCK_DOMAIN => {
                    port_seen.announced = Some((*time, announce.grandmaster));
                    port_seen.announces.push((*time, announce.grandmaster));
                }
                _ => {}
            }
        }
        Control::Continue
    })?;
    Ok(seen)
}

/// The seconds of `2^log_interval`.
fn interval_of(log_interval: i8) -> f64 {
    2f64.powi(i32::from(log_interval))
}

fn working_clock_relayed(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 12 * SECOND;
    const FIXED: Nanos = 6 * SECOND;
    /// The longest a Pdelay_Req may wait after the one before, a little
    /// over 1 s for the scatter of a timer.
    const LONGEST_PDELAY_GAP: Nanos = 1_100 * MILLISECOND;

    let ports = &pics.bridge.working_clock_ports;
    let (Some(&receiver), Some(&transmitter)) = (ports.first(), ports.get(1)) else {
        return Ok(Outcome::inconclusive(
            "the PICS names fewer than two ports the bridge relays the Working Clock on \
             (bridge.working_clock_ports), so there is no port pair to drive",
            Vec::new(),
        ));
    };
    let (receiver, transmitter) = (usize::from(receiver), usize::from(transmitter));
    if receiver.max(transmitter) >= harness.port_count() {
        return Ok(Outcome::inconclusive(
            format!(
                "the bridge's Working Clock ports {receiver} and {transmitter} need {} test ports, and this run has {}",
                receiver.max(transmitter) + 1,
                harness.port_count()
            ),
            Vec::new(),
        ));
    }
    let mut neighbors = fresh_neighbors(harness)?;
    neighbors.add_working_clock(harness, receiver, Some(WORKING_CLOCK_PRIORITY1));
    neighbors.add_working_clock(harness, transmitter, None);
    let Some(grandmaster) = neighbors.clock(receiver) else {
        return Ok(Outcome::inconclusive(
            format!("no tester port {receiver}"),
            Vec::new(),
        ));
    };
    let start = harness.now();
    let mut evidence = vec![note(
        start,
        format!(
            "Working Clock grandmaster {grandmaster} on port {receiver}, a neighbor on port {transmitter}"
        ),
    )];
    let seen = watch_working_clock(harness, &mut neighbors, start + OBSERVE)?;
    let Some(on_transmitter) = seen.get(transmitter) else {
        return Ok(Outcome::inconclusive(
            format!("no tester port {transmitter}"),
            evidence,
        ));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "on port {transmitter}: {} gPTP messages, {} CMLDS Pdelay_Req, {} domain 1 Sync",
            on_transmitter.messages,
            on_transmitter.requests.len(),
            on_transmitter.syncs.len()
        ),
    ));
    if on_transmitter.messages == 0 {
        return Ok(Outcome::inconclusive(
            format!("heard no gPTP from the bridge on port {transmitter}"),
            evidence,
        ));
    }
    let Some(&(first_time, first_interval)) = on_transmitter.requests.first() else {
        return Ok(Outcome::fail(
            format!(
                "sent no Pdelay_Req of the Common Mean Link Delay Service on port {transmitter}, so it measures no link for domain 1"
            ),
            evidence,
        ));
    };
    evidence.push(note(
        first_time,
        format!("first CMLDS Pdelay_Req, logMessageInterval {first_interval}"),
    ));
    if first_interval != -5 {
        return Ok(Outcome::fail(
            format!(
                "started its domain 1 Pdelay at logMessageInterval {first_interval}, not -5 (31.25 ms)"
            ),
            evidence,
        ));
    }
    let longest = on_transmitter
        .requests
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .max()
        .unwrap_or(0);
    if longest > LONGEST_PDELAY_GAP {
        return Ok(Outcome::fail(
            format!(
                "left {:.3} s between two CMLDS Pdelay_Req, over 1 s",
                longest as f64 / SECOND as f64
            ),
            evidence,
        ));
    }
    if on_transmitter.syncs.is_empty() {
        if let Some(stall) = tester_stalled(&neighbors, receiver, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::fail(
            format!(
                "relayed no Working Clock Sync on port {transmitter} in {} s, with the grandmaster on port {receiver}",
                OBSERVE / SECOND
            ),
            evidence,
        ));
    }
    // The last half, once the links are measured and the time flows.
    let settled = &on_transmitter.syncs[on_transmitter.syncs.len() / 2..];
    if let Some(&(time, interval)) = settled
        .iter()
        .find(|(_, interval)| *interval != -7 && *interval != -6)
    {
        evidence.push(note(
            time,
            format!("a domain 1 Sync at logMessageInterval {interval}"),
        ));
        return Ok(Outcome::fail(
            format!("relays the Working Clock at logMessageInterval {interval}, not -7 or -6"),
            evidence,
        ));
    }
    let log_interval = settled.last().map_or(-7, |(_, interval)| *interval);
    let mean_gap = settled
        .windows(2)
        .map(|pair| (pair[1].0 - pair[0].0) as f64)
        .sum::<f64>()
        / (settled.len().saturating_sub(1).max(1)) as f64
        / SECOND as f64;
    evidence.push(note(
        harness.now(),
        format!(
            "domain 1 Sync at logMessageInterval {log_interval}, every {:.2} ms on average",
            mean_gap * 1e3
        ),
    ));
    let expected = interval_of(log_interval);
    if settled.len() < 2 || (mean_gap - expected).abs() > expected * 0.3 {
        if let Some(stall) = tester_stalled(&neighbors, receiver, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::fail(
            format!(
                "sent domain 1 Sync every {:.2} ms, though it says logMessageInterval {log_interval} ({:.2} ms)",
                mean_gap * 1e3,
                expected * 1e3
            ),
            evidence,
        ));
    }
    match on_transmitter.announced {
        Some((_, announced)) if announced == grandmaster => {}
        Some((time, announced)) => {
            evidence.push(note(time, format!("domain 1 Announce names {announced}")));
            if let Some(stall) = tester_stalled(&neighbors, receiver, pics) {
                return Ok(Outcome::inconclusive(stall, evidence));
            }
            return Ok(Outcome::fail(
                format!(
                    "announced {announced} on port {transmitter}, not the Working Clock grandmaster {grandmaster}"
                ),
                evidence,
            ));
        }
        None => {}
    }
    let followed = neighbors
        .working_clock(transmitter)
        .and_then(|relay| relay.grandmaster())
        .map(|identity| identity.clock);
    if followed != Some(grandmaster) {
        if let Some(stall) = tester_stalled(&neighbors, receiver, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::fail(
            format!(
                "its domain 1 messages on port {transmitter} did not bring the neighbor there to the grandmaster {grandmaster}"
            ),
            evidence,
        ));
    }

    // Fixed port roles: a better grandmaster beyond the transmitter port
    // changes nothing.
    neighbors.offer_working_clock(harness, transmitter, 10);
    let offered = harness.now();
    evidence.push(note(
        offered,
        format!("the neighbor on port {transmitter} offers itself as grandmaster, priority1 10"),
    ));
    let seen = watch_working_clock(harness, &mut neighbors, offered + FIXED)?;
    let syncs_back = seen
        .get(receiver)
        .map_or(0, |port_seen| port_seen.syncs.len());
    if syncs_back > 0 {
        return Ok(Outcome::fail(
            format!(
                "sent {syncs_back} domain 1 Sync on port {receiver}, towards its grandmaster, once a better clock appeared on port {transmitter}: its port roles are not fixed"
            ),
            evidence,
        ));
    }
    let late_syncs = seen.get(transmitter).map_or(0, |port_seen| {
        port_seen
            .syncs
            .iter()
            .filter(|(time, _)| *time > offered + FIXED / 2)
            .count()
    });
    if late_syncs == 0 {
        if let Some(stall) = tester_stalled(&neighbors, receiver, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::fail(
            format!(
                "stopped relaying the Working Clock on port {transmitter} once a better clock appeared there: its port roles are not fixed"
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!(
            "{late_syncs} domain 1 Sync on port {transmitter} in the last {} s",
            FIXED / 2 / SECOND
        ),
    ));
    Ok(Outcome::pass(
        format!(
            "relays the Working Clock from port {receiver} to port {transmitter} at logMessageInterval {log_interval}, Pdelay from log -5, roles fixed"
        ),
        evidence,
    ))
}

fn external_port_kept_out(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const SETTLE: Nanos = 4 * SECOND;
    const OBSERVE: Nanos = 8 * SECOND;

    let ports = &pics.bridge.working_clock_ports;
    let (Some(&internal), Some(&transmitter), Some(&external)) = (
        ports.first(),
        ports.get(1),
        pics.bridge.external_ports.first(),
    ) else {
        return Ok(Outcome::inconclusive(
            "the PICS names fewer than two Working Clock ports (bridge.working_clock_ports) or \
             no external port (bridge.external_ports)",
            Vec::new(),
        ));
    };
    let (internal, transmitter, external) = (
        usize::from(internal),
        usize::from(transmitter),
        usize::from(external),
    );
    if [internal, transmitter].contains(&external) {
        return Ok(Outcome::inconclusive(
            format!("port {external} is named both a Working Clock port and an external one"),
            Vec::new(),
        ));
    }
    let needed = internal.max(transmitter).max(external) + 1;
    if needed > harness.port_count() {
        return Ok(Outcome::inconclusive(
            format!(
                "ports {internal}, {transmitter} and {external} need {needed} test ports, and \
                 this run has {}",
                harness.port_count()
            ),
            Vec::new(),
        ));
    }
    let mut neighbors = fresh_neighbors(harness)?;
    neighbors.add_working_clock(harness, internal, Some(WORKING_CLOCK_PRIORITY1));
    neighbors.add_working_clock(harness, transmitter, None);
    let Some(grandmaster) = neighbors.clock(internal) else {
        return Ok(Outcome::inconclusive(
            format!("no tester port {internal}"),
            Vec::new(),
        ));
    };
    let start = harness.now();
    let mut evidence = vec![note(
        start,
        format!(
            "Working Clock grandmaster {grandmaster} on port {internal}, a neighbor on port \
             {transmitter}"
        ),
    )];
    watch_working_clock(harness, &mut neighbors, start + SETTLE)?;
    neighbors.add_working_clock(harness, external, Some(10));
    let Some(outsider) = neighbors.clock(external) else {
        return Ok(Outcome::inconclusive(
            format!("no tester port {external}"),
            evidence,
        ));
    };
    let offered = harness.now();
    evidence.push(note(
        offered,
        format!("a better grandmaster {outsider}, priority1 10, on external port {external}"),
    ));
    let seen = watch_working_clock(harness, &mut neighbors, offered + OBSERVE)?;
    let Some(on_transmitter) = seen.get(transmitter) else {
        return Ok(Outcome::inconclusive(
            format!("no tester port {transmitter}"),
            evidence,
        ));
    };
    if let Some(&(time, _)) = on_transmitter
        .announces
        .iter()
        .find(|(_, named)| *named == outsider)
    {
        evidence.push(note(time, format!("domain 1 Announce names {outsider}")));
        return Ok(Outcome::fail(
            format!(
                "announced the grandmaster on external port {external} on port {transmitter}: \
                 it let an external port join domain 1 as a TimeReceiverPort"
            ),
            evidence,
        ));
    }
    if on_transmitter.syncs.is_empty() {
        if let Some(stall) = tester_stalled(&neighbors, internal, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::inconclusive(
            format!(
                "relayed no Working Clock Sync on port {transmitter} in {} s, so what it follows \
                 cannot be seen; ROBO-01.1 tests the relay",
                OBSERVE / SECOND
            ),
            evidence,
        ));
    }
    let followed = neighbors
        .working_clock(transmitter)
        .and_then(|relay| relay.grandmaster())
        .map(|identity| identity.clock);
    if followed != Some(grandmaster) {
        if followed == Some(outsider) {
            return Ok(Outcome::fail(
                format!(
                    "brought the neighbor on port {transmitter} to the grandmaster on external \
                     port {external}"
                ),
                evidence,
            ));
        }
        if let Some(stall) = tester_stalled(&neighbors, internal, pics) {
            return Ok(Outcome::inconclusive(stall, evidence));
        }
        return Ok(Outcome::inconclusive(
            format!(
                "the neighbor on port {transmitter} did not come to the grandmaster {grandmaster}"
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!(
            "{} domain 1 Sync on port {transmitter} since the offer",
            on_transmitter.syncs.len()
        ),
    ));
    Ok(Outcome::pass(
        format!(
            "kept the Working Clock of port {internal} with a better grandmaster on external port \
             {external}"
        ),
        evidence,
    ))
}

/// Why ROBO-01.1 cannot judge the bridge, when the tester's own Working
/// Clock Sync on `port` stalled for longer than the bridge's receipt
/// timeout: the bridge may then have lost the clock through no fault of
/// its own, as happens on a loaded computer.
fn tester_stalled(neighbors: &Neighbors, port: PortIndex, pics: &Pics) -> Option<String> {
    let gap = neighbors.longest_working_clock_gap(port);
    let timeout = f64::from(pics.gptp.working_clock_sync_receipt_timeout.max(1))
        * interval_of(pics.gptp.working_clock_log_sync_interval);
    let gap_seconds = gap as f64 / SECOND as f64;
    (gap_seconds > timeout).then(|| {
        format!(
            "tslan-cert's own Working Clock Sync on port {port} stalled for {:.1} ms, over the {:.1} ms receipt timeout, so the bridge may have lost the clock for that; run it again on a computer with less load",
            gap_seconds * 1e3,
            timeout * 1e3
        )
    })
}

/// Whether the tester's gPTP neighbor on `port` counts its link to the
/// bridge asCapable: whether the bridge answers its Pdelay_Req.
fn link_measured(neighbors: &mut Neighbors, port: PortIndex) -> bool {
    neighbors
        .gptp(port)
        .is_some_and(|relay| relay.as_capable(1))
}

fn domain_0_btca(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const FIRST: Nanos = 20 * SECOND;
    const SECOND_GRANDMASTER: Nanos = 15 * SECOND;

    let mut neighbors = fresh_neighbors(harness)?;
    let first = grandmaster(harness, 0, 100);
    neighbors.add_gptp(harness, 0, first);
    neighbors.add_gptp(
        harness,
        1,
        SystemIdentity::not_grandmaster_capable(
            neighbors.clock(1).unwrap_or(gptp::ClockIdentity(0)),
        ),
    );
    let start = harness.now();
    let mut evidence = vec![note(
        start,
        format!("grandmaster {} of priority1 100 on port 0", first.clock),
    )];
    let (announced, syncs) = watch_announce(harness, &mut neighbors, 1, start + FIRST)?;
    if let Some(port) = (0..2).find(|port| !link_measured(&mut neighbors, *port)) {
        evidence.push(note(
            harness.now(),
            format!("the tester's link on port {port} never became asCapable"),
        ));
        return Ok(Outcome::inconclusive(
            format!(
                "the bridge did not answer enough of tslan-cert's Pdelay_Req on port {port} to make the link asCapable, so whether its BTCA follows the best clock cannot be told (see CORE-04)"
            ),
            evidence,
        ));
    }
    let Some((time, announced, priority1)) = announced else {
        return Ok(Outcome::fail(
            "sent no domain 0 Announce on port 1 in 20 s with a grandmaster on port 0",
            evidence,
        ));
    };
    evidence.push(note(
        time,
        format!("last Announce on port 1 names {announced}, priority1 {priority1}"),
    ));
    if announced != first.clock {
        return Ok(Outcome::fail(
            format!(
                "announced {announced} on port 1, not the better grandmaster {} on port 0",
                first.clock
            ),
            evidence,
        ));
    }
    if syncs == 0 {
        return Ok(Outcome::fail(
            "announced the grandmaster on port 0 but relayed none of its Sync on port 1",
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!("{syncs} Sync relayed on port 1"),
    ));

    let better = grandmaster(harness, 1, 50);
    neighbors.set_gptp_identity(harness, 1, better);
    let changed = harness.now();
    evidence.push(note(
        changed,
        format!("grandmaster {} of priority1 50 on port 1", better.clock),
    ));
    let (announced, _) = watch_announce(harness, &mut neighbors, 0, changed + SECOND_GRANDMASTER)?;
    let Some((time, announced, _)) = announced else {
        return Ok(Outcome::fail(
            "sent no Announce on port 0 after a better grandmaster appeared on port 1",
            evidence,
        ));
    };
    evidence.push(note(
        time,
        format!("last Announce on port 0 names {announced}"),
    ));
    if announced != better.clock {
        return Ok(Outcome::fail(
            format!(
                "kept announcing {announced} on port 0 after the better grandmaster {} appeared on port 1",
                better.clock
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "followed the best grandmaster in domain 0, first on port 0, then on port 1",
        evidence,
    ))
}

fn untagged_gptp(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 15 * SECOND;

    let mut neighbors = fresh_neighbors(harness)?;
    neighbors.add_gptp(harness, 0, grandmaster(harness, 0, 100));
    neighbors.add_gptp(
        harness,
        1,
        SystemIdentity::not_grandmaster_capable(
            neighbors.clock(1).unwrap_or(gptp::ClockIdentity(0)),
        ),
    );
    let start = harness.now();
    let mut untagged: Vec<MessageType> = Vec::new();
    let mut tagged: Vec<(Nanos, PortIndex, u8, u16)> = Vec::new();
    neighbors.run_until(harness, start + OBSERVE, &mut |event| {
        match event {
            NeighborEvent::Gptp { message, port, .. } if *port <= 1 => {
                untagged.push(message.message_type());
            }
            NeighborEvent::Frame { port, received } => {
                if let Some((priority, vlan_id, inner)) = tag_of(&received.frame)
                    && inner == gptp::ETHERTYPE_GPTP
                {
                    tagged.push((received.time, *port, priority, vlan_id));
                }
            }
            _ => {}
        }
        Control::Continue
    })?;
    let count = |kind: MessageType| untagged.iter().filter(|seen| **seen == kind).count();
    let mut evidence = vec![note(
        start,
        format!(
            "untagged from the bridge: {} Pdelay_Resp, {} Announce, {} Sync, {} other",
            count(MessageType::PdelayResp),
            count(MessageType::Announce),
            count(MessageType::Sync),
            untagged.len()
                - count(MessageType::PdelayResp)
                - count(MessageType::Announce)
                - count(MessageType::Sync)
        ),
    )];
    if let Some((time, port, priority, vlan_id)) = tagged.first() {
        evidence.push(note(
            *time,
            format!("a gPTP frame on port {port} tagged with priority {priority}, VLAN {vlan_id}"),
        ));
        return Ok(Outcome::fail(
            format!(
                "sent {} gPTP frames with a VLAN or priority tag",
                tagged.len()
            ),
            evidence,
        ));
    }
    if count(MessageType::PdelayResp) == 0 {
        return Ok(Outcome::inconclusive(
            "answered none of tslan-cert's untagged Pdelay_Req, so whether it takes untagged gPTP cannot be told (see CORE-04)",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "sent {} gPTP frames, all untagged, and answered untagged Pdelay_Req",
            untagged.len()
        ),
        evidence,
    ))
}

fn priorities_kept(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const INGRESS: PortIndex = 1;
    const EGRESS: PortIndex = 2;

    let mut neighbors = fresh_neighbors(harness)?;
    let expected = pics_domains(pics);
    make_core_ports(harness, &mut neighbors, &[INGRESS, EGRESS], &expected)?;
    let declared = neighbors.domains(EGRESS);
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "the bridge declares on port {EGRESS}: {}",
            if declared.is_empty() {
                "no Domain".to_owned()
            } else {
                declared
                    .iter()
                    .map(|domain| {
                        format!(
                            "class {} at priority {} on VID {}",
                            class_name(domain.class_id),
                            domain.priority,
                            domain.vlan_id
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
    )];
    if !neighbors.heard_msrp(EGRESS) {
        return Ok(Outcome::inconclusive(
            format!("heard no MSRP from the bridge on port {EGRESS}"),
            evidence,
        ));
    }
    for domain in &expected {
        if !declared.contains(domain) {
            return Ok(Outcome::fail(
                format!(
                    "declares no Domain for class {} at priority {} on VID {}",
                    class_name(domain.class_id),
                    domain.priority,
                    domain.vlan_id
                ),
                evidence,
            ));
        }
    }

    let source = harness.mac(INGRESS);
    let start = harness.now();
    let mut seen: Vec<(u8, u8, Nanos)> = Vec::new();
    let mut observer = |event: &NeighborEvent| {
        if let NeighborEvent::Frame { port, received } = event
            && *port == EGRESS
            && let Some((priority, _, inner)) = tag_of(&received.frame)
            && inner == TEST_ETHERTYPE
            && received.frame.payload.get(4) == Some(&0x42)
            && let Some(&sent_at) = received.frame.payload.get(5)
        {
            seen.push((sent_at, priority, received.time));
        }
        Control::Continue
    };
    for priority in 0..8u8 {
        let frame = tagged_frame(
            MacAddress([0xff; 6]),
            source,
            priority,
            SR_VLAN,
            TEST_ETHERTYPE,
            &[0x42, priority, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        harness.send(INGRESS, &frame)?;
        let next = harness.now() + 20 * MILLISECOND;
        neighbors.run_until(harness, next, &mut observer)?;
    }
    neighbors.run_until(harness, start + SECOND, &mut observer)?;
    if let Some((sent_at, priority, time)) = seen.iter().find(|(sent, now, _)| sent != now) {
        evidence.push(note(
            *time,
            format!("a frame sent at priority {sent_at} left port {EGRESS} at priority {priority}"),
        ));
        return Ok(Outcome::fail(
            format!("forwarded priority {sent_at} as priority {priority} between core ports"),
            evidence,
        ));
    }
    let missing: Vec<String> = (0..8u8)
        .filter(|priority| !seen.iter().any(|(sent, ..)| sent == priority))
        .map(|priority| priority.to_string())
        .collect();
    if !missing.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "the tester saw none of its broadcast frames of priority {} leave port {EGRESS}, so whether they keep their priority cannot be told",
                missing.join(", ")
            ),
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        "all eight priorities arrived as they were sent",
    ));
    Ok(Outcome::pass(
        format!(
            "declares classes {} and keeps all eight priorities between core ports",
            expected
                .iter()
                .map(|domain| format!("{} at {}", class_name(domain.class_id), domain.priority))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        evidence,
    ))
}

/// Frames a test sends into one port of the bridge, to count those that
/// leave another.
struct Burst {
    ingress: PortIndex,
    egress: PortIndex,
    /// What the first octet of each frame's data says, to tell them
    /// apart from other frames.
    marker: u8,
    priority: u8,
    count: u8,
    /// Each frame's length: the whole tagged frame without its frame
    /// check.
    length: usize,
    /// The time from one frame to the next.
    gap: Nanos,
}

/// Sends `burst` and counts its frames that leave its egress port.
fn send_burst(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    burst: &Burst,
) -> Result<usize, HarnessError> {
    // The tag and the ethertype take 4 octets, the header 14.
    let data_length = burst.length.saturating_sub(18).max(2);
    let source = harness.mac(burst.ingress);
    let mut forwarded = 0;
    let mut observer = |event: &NeighborEvent| {
        if let NeighborEvent::Frame { port, received } = event
            && *port == burst.egress
            && let Some((_, _, inner)) = tag_of(&received.frame)
            && inner == TEST_ETHERTYPE
            && received.frame.payload.get(4) == Some(&burst.marker)
        {
            forwarded += 1;
        }
        Control::Continue
    };
    for index in 0..burst.count {
        let mut data = vec![0; data_length];
        data[0] = burst.marker;
        data[1] = index;
        let frame = tagged_frame(
            MacAddress([0xff; 6]),
            source,
            burst.priority,
            SR_VLAN,
            TEST_ETHERTYPE,
            &data,
        );
        harness.send(burst.ingress, &frame)?;
        let next = harness.now() + burst.gap;
        neighbors.run_until(harness, next, &mut observer)?;
    }
    let drained = harness.now() + 20 * MILLISECOND;
    neighbors.run_until(harness, drained, &mut observer)?;
    Ok(forwarded)
}

/// How long ROBO-07.1 waits before it sends its reference frame again.
const REFERENCE_RETRY: Nanos = 200 * MILLISECOND;

fn safety_policing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const BURST: u8 = 10;
    const AT_RATE: u8 = 10;
    const OVERSIZED: u8 = 5;

    let mut neighbors = fresh_neighbors(harness)?;
    let frame_size = usize::from(pics.bridge.safety_frame_size);
    let interval = SECOND / Nanos::from(pics.bridge.safety_rate_hz.max(1));
    let allowance = usize::try_from(pics.bridge.safety_burst_frames)
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "provisioned: frames up to {frame_size} octets, {} a second, {} at once",
            pics.bridge.safety_rate_hz, pics.bridge.safety_burst_frames
        ),
    )];
    for (ingress, egress) in [(0, 1), (1, 0)] {
        // Right after the links come up, the bridge may not forward yet:
        // the neighbors' declarations take up to PROPAGATION to reach
        // it. So the reference frame goes again until one crosses.
        let give_up = harness.now() + PROPAGATION;
        let mut tries = 0;
        let mut reference = 0;
        while reference == 0 && harness.now() < give_up {
            if tries > 0 {
                let retry = harness.now() + REFERENCE_RETRY;
                neighbors.run_until(harness, retry, &mut |_: &NeighborEvent| Control::Continue)?;
            }
            tries += 1;
            reference = send_burst(
                harness,
                &mut neighbors,
                &Burst {
                    ingress,
                    egress,
                    marker: 0x70,
                    priority: 0,
                    count: 1,
                    length: frame_size,
                    gap: interval,
                },
            )?;
        }
        if tries > 1 && reference > 0 {
            evidence.push(note(
                harness.now(),
                format!("port {ingress}: a priority 0 frame crossed at try {tries}"),
            ));
        }
        if reference == 0 {
            evidence.push(note(
                harness.now(),
                format!(
                    "port {ingress}: a priority 0 frame of {frame_size} octets not forwarded in {tries} tries"
                ),
            ));
            return Ok(Outcome::inconclusive(
                format!(
                    "the tester saw none of its tagged frames cross from port {ingress} to port {egress}, so policing cannot be seen"
                ),
                evidence,
            ));
        }
        let oversized = send_burst(
            harness,
            &mut neighbors,
            &Burst {
                ingress,
                egress,
                marker: 0x71,
                priority: 7,
                count: OVERSIZED,
                length: frame_size + 64,
                gap: interval,
            },
        )?;
        evidence.push(note(
            harness.now(),
            format!(
                "port {ingress}: {oversized} of {OVERSIZED} frames of {} octets forwarded",
                frame_size + 64
            ),
        ));
        if oversized > 0 {
            return Ok(Outcome::fail(
                format!(
                    "let {oversized} priority 7 frames of {} octets in on port {ingress}, over the {frame_size} provisioned",
                    frame_size + 64
                ),
                evidence,
            ));
        }
        let rested = harness.now() + 2 * interval * Nanos::from(pics.bridge.safety_burst_frames);
        neighbors.wait_until(harness, rested)?;
        let at_rate = send_burst(
            harness,
            &mut neighbors,
            &Burst {
                ingress,
                egress,
                marker: 0x72,
                priority: 7,
                count: AT_RATE,
                length: frame_size,
                gap: interval,
            },
        )?;
        evidence.push(note(
            harness.now(),
            format!(
                "port {ingress}: {at_rate} of {AT_RATE} frames at the heartbeat rate forwarded"
            ),
        ));
        if at_rate < usize::from(AT_RATE) {
            return Ok(Outcome::fail(
                format!(
                    "dropped {} of {AT_RATE} priority 7 frames sent on port {ingress} at the provisioned size and rate",
                    usize::from(AT_RATE) - at_rate
                ),
                evidence,
            ));
        }
        let burst = send_burst(
            harness,
            &mut neighbors,
            &Burst {
                ingress,
                egress,
                marker: 0x73,
                priority: 7,
                count: BURST,
                length: frame_size,
                gap: 10 * tslan_cert_engine::MICROSECOND,
            },
        )?;
        evidence.push(note(
            harness.now(),
            format!("port {ingress}: {burst} of a burst of {BURST} forwarded"),
        ));
        if burst > allowance {
            return Ok(Outcome::fail(
                format!(
                    "let {burst} of a burst of {BURST} priority 7 frames in on port {ingress}, over the {} allowed",
                    allowance
                ),
                evidence,
            ));
        }
        let rested = harness.now() + 2 * interval * Nanos::from(pics.bridge.safety_burst_frames);
        neighbors.wait_until(harness, rested)?;
    }
    Ok(Outcome::pass(
        "policed priority 7 on both ports: no oversized frame, the heartbeat rate whole, a burst cut to its allowance",
        evidence,
    ))
}

fn class_c_supported(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut neighbors = fresh_neighbors(harness)?;
    if pics.sr_classes.contains(&SrClass::C) {
        for port in [0, 1] {
            neighbors.add_mrp(harness, port);
        }
        let deadline = harness.now() + PROPAGATION;
        neighbors.wait_until(harness, deadline)?;
        let mut evidence = Vec::new();
        for port in [0, 1] {
            if !neighbors.heard_msrp(port) {
                return Ok(Outcome::inconclusive(
                    format!("heard no MSRP from the bridge on port {port}"),
                    evidence,
                ));
            }
            let class_c = neighbors
                .domains(port)
                .into_iter()
                .find(|domain| domain.class_id == CLASS_C_ID);
            match class_c {
                Some(domain) => evidence.push(note(
                    harness.now(),
                    format!(
                        "port {port}: Domain for class C at priority {} on VID {}",
                        domain.priority, domain.vlan_id
                    ),
                )),
                None => {
                    return Ok(Outcome::fail(
                        format!(
                            "declares no Domain for SR class C on port {port}, though its PICS states class C"
                        ),
                        evidence,
                    ));
                }
            }
        }
        return Ok(Outcome::pass(
            "states class C in its PICS and declares it on its ports",
            evidence,
        ));
    }
    let class_c = Domain {
        priority: pics.bridge.class_c_priority,
        ..Domain::CLASS_C
    };
    let domains = [Domain::CLASS_A, Domain::CLASS_B, class_c];
    make_core_ports(harness, &mut neighbors, &[0, 1], &domains)?;
    let mut evidence = Vec::new();
    if !neighbors.heard_msrp(1) {
        return Ok(Outcome::inconclusive(
            "heard no MSRP from the bridge on port 1, so what it passes on cannot be seen",
            evidence,
        ));
    }
    if let Some(domain) = neighbors
        .domains(1)
        .into_iter()
        .find(|domain| domain.class_id == CLASS_C_ID)
    {
        evidence.push(note(
            harness.now(),
            format!("Domain for class C at priority {}", domain.priority),
        ));
        return Ok(Outcome::fail(
            "declares SR class C, though its PICS does not state it",
            evidence,
        ));
    }
    let id = stream_id(harness, 0x17);
    let declaration = talker(id, 0x17, class_c, 100, 1);
    neighbors.declare_talker(harness, 0, &declaration);
    let deadline = harness.now() + PROPAGATION;
    await_talker(harness, &mut neighbors, 1, id, deadline)?;
    neighbors.declare_listener(harness, 1, id, ListenerState::Ready);
    let settled = harness.now() + PROPAGATION;
    neighbors.wait_until(harness, settled)?;
    let passed = neighbors.talker(1, id);
    evidence.push(note(
        harness.now(),
        format!(
            "a class C talker on port 0, priority {}: on port 1 the bridge declares {}",
            class_c.priority,
            describe_talker(passed.as_ref())
        ),
    ));
    if passed.is_some_and(|declaration| declaration.failure.is_none()) {
        return Ok(Outcome::fail(
            "passed a class C talker on as Talker Advertise, though it neither states nor declares class C",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "states no class C and is an SRP domain boundary for it",
        evidence,
    ))
}

fn class_c_priority_and_interval(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut neighbors = fresh_neighbors(harness)?;
    let domains = pics_domains(pics);
    let class_c = Domain {
        priority: pics.bridge.class_c_priority,
        ..Domain::CLASS_C
    };
    make_core_ports(harness, &mut neighbors, &[0, 1], &domains)?;
    let intervals = class_c_intervals(pics);
    let frames = frames_for(0.70, link_bits(pics), 1400, intervals);
    let id = stream_id(harness, 0x18);
    let declaration = talker(id, 0x18, class_c, 1400, frames);
    let share = bandwidth(&declaration, intervals) as f64 / link_bits(pics).max(1) as f64;
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "class C at priority {} and {} us declared on ports 0 and 1; a stream of {frames} \
             frames of 1400 octets each interval, {:.1}% of the port at that interval, \
             the port running at {} Mb/s as the PICS gives it",
            class_c.priority,
            pics.bridge.class_c_interval_us,
            share * 100.0,
            pics.bridge.link_speed_mbps
        ),
    )];
    let passed = reserve(harness, &mut neighbors, 0, 1, &declaration)?;
    evidence.push(note(
        harness.now(),
        format!(
            "on port 1 the bridge declares {}",
            describe_talker(passed.as_ref())
        ),
    ));
    match passed {
        None => Ok(Outcome::inconclusive(
            "did not pass the class C talker on to port 1, so its class C cannot be seen",
            evidence,
        )),
        Some(TalkerDeclaration {
            failure: Some(TalkerFailure { code: 1, .. }),
            ..
        }) => Ok(Outcome::fail(
            format!(
                "refused a class C stream of {:.1}% of a {} Mb/s port at the domain's {} us interval: it counts class C against a shorter one, or the port is slower than the PICS says",
                share * 100.0,
                pics.bridge.link_speed_mbps,
                pics.bridge.class_c_interval_us
            ),
            evidence,
        )),
        Some(TalkerDeclaration {
            failure: Some(TalkerFailure { code, .. }),
            ..
        }) => Ok(Outcome::fail(
            format!(
                "failed a class C stream at the domain's priority {} with code {code} ({}): its class C is not the domain's",
                class_c.priority,
                failure_name(code)
            ),
            evidence,
        )),
        Some(_) => Ok(Outcome::pass(
            format!(
                "reserved a class C stream at priority {} of {:.1}% of the port at {} us",
                class_c.priority,
                share * 100.0,
                pics.bridge.class_c_interval_us
            ),
            evidence,
        )),
    }
}

fn class_c_regenerated(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const BOUNDARY: PortIndex = 0;
    const CORE: PortIndex = 1;
    const FRAMES: u8 = 5;

    let mut neighbors = fresh_neighbors(harness)?;
    make_core_ports(harness, &mut neighbors, &[CORE], &pics_domains(pics))?;
    let declared = neighbors
        .domains(CORE)
        .into_iter()
        .find(|domain| domain.class_id == CLASS_C_ID);
    let priority = declared.map_or(pics.bridge.class_c_priority, |domain| domain.priority);
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "port {BOUNDARY} has no gPTP neighbor, so it is an SRP domain boundary; class C is \
             priority {priority}{}",
            if declared.is_some() {
                ", as the bridge declares it"
            } else {
                ", from the PICS"
            }
        ),
    )];
    let source = harness.mac(BOUNDARY);
    let start = harness.now();
    let mut seen: Vec<(u8, Nanos)> = Vec::new();
    let mut observer = |event: &NeighborEvent| {
        if let NeighborEvent::Frame { port, received } = event
            && *port == CORE
            && let Some((priority, _, inner)) = tag_of(&received.frame)
            && inner == TEST_ETHERTYPE
            && received.frame.payload.get(4) == Some(&0x19)
        {
            seen.push((priority, received.time));
        }
        Control::Continue
    };
    for index in 0..FRAMES {
        let frame = tagged_frame(
            MacAddress([0xff; 6]),
            source,
            priority,
            SR_VLAN,
            TEST_ETHERTYPE,
            &[0x19, index, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        harness.send(BOUNDARY, &frame)?;
        let next = harness.now() + 10 * MILLISECOND;
        neighbors.run_until(harness, next, &mut observer)?;
    }
    neighbors.run_until(harness, start + SECOND, &mut observer)?;
    if let Some((kept, time)) = seen.iter().find(|(seen_priority, _)| *seen_priority != 0) {
        evidence.push(note(
            *time,
            format!("a frame from the boundary port left port {CORE} at priority {kept}"),
        ));
        return Ok(Outcome::fail(
            format!(
                "forwarded class C priority {priority} from a boundary port at priority {kept}, not 0"
            ),
            evidence,
        ));
    }
    if seen.is_empty() {
        return Ok(Outcome::inconclusive(
            "the tester saw none of its frames from the boundary port leave the bridge, so their priority cannot be seen",
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!(
            "{} of {FRAMES} frames left port {CORE} at priority 0",
            seen.len()
        ),
    ));
    Ok(Outcome::pass(
        format!("regenerated class C priority {priority} to 0 on a boundary port"),
        evidence,
    ))
}

fn within_75_percent(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const FRAME_SIZE: u16 = 1400;

    let mut neighbors = fresh_neighbors(harness)?;
    make_core_ports(harness, &mut neighbors, &[0, 1], &pics_domains(pics))?;
    // Classes as the bridge declares them, as a talker takes them.
    let declared = neighbors.domains(0);
    let class_c = Domain {
        priority: pics.bridge.class_c_priority,
        ..Domain::CLASS_C
    }
    .registered(declared.iter().copied());
    let class_a = Domain::CLASS_A.registered(declared.iter().copied());
    neighbors.declare_domains(harness, 0, &[class_a, class_c]);
    neighbors.declare_domains(harness, 1, &[class_a, class_c]);
    let link = link_bits(pics);
    let c_intervals = class_c_intervals(pics);
    let stream_c = talker(
        stream_id(harness, 0x21),
        0x21,
        class_c,
        FRAME_SIZE,
        frames_for(0.09, link, FRAME_SIZE, c_intervals),
    );
    let stream_a = talker(
        stream_id(harness, 0x22),
        0x22,
        class_a,
        FRAME_SIZE,
        frames_for(0.46, link, FRAME_SIZE, CLASS_A_INTERVALS),
    );
    let extra = talker(
        stream_id(harness, 0x23),
        0x23,
        class_a,
        FRAME_SIZE,
        frames_for(0.28, link, FRAME_SIZE, CLASS_A_INTERVALS),
    );
    let percent = |bits: u64| bits as f64 * 100.0 / link.max(1) as f64;
    let first = bandwidth(&stream_c, c_intervals) + bandwidth(&stream_a, CLASS_A_INTERVALS);
    let total = first + bandwidth(&extra, CLASS_A_INTERVALS);
    let mut evidence = vec![note(
        harness.now(),
        format!(
            "of a port of {} Mb/s, as the PICS gives it: class C {:.1}% and class A {:.1}%, then class A {:.1}% more: {:.1}% in all",
            link / 1_000_000,
            percent(bandwidth(&stream_c, c_intervals)),
            percent(bandwidth(&stream_a, CLASS_A_INTERVALS)),
            percent(bandwidth(&extra, CLASS_A_INTERVALS)),
            percent(total)
        ),
    )];
    if percent(first) > 75.0 || percent(total) <= 75.0 {
        return Ok(Outcome::inconclusive(
            "the port's speed in the PICS leaves no streams that fit within 75% and then go over it",
            evidence,
        ));
    }
    for declaration in [&stream_c, &stream_a] {
        let passed = reserve(harness, &mut neighbors, 0, 1, declaration)?;
        evidence.push(note(
            harness.now(),
            format!(
                "stream {:016x}: on port 1 the bridge declares {}",
                declaration.stream_id,
                describe_talker(passed.as_ref())
            ),
        ));
        if !passed.is_some_and(|passed| passed.failure.is_none()) {
            return Ok(Outcome::inconclusive(
                format!(
                    "did not reserve {:.1}% of the port for classes C and A, so its limit cannot be found (see TSCF-18)",
                    percent(first)
                ),
                evidence,
            ));
        }
    }
    let passed = reserve(harness, &mut neighbors, 0, 1, &extra)?;
    evidence.push(note(
        harness.now(),
        format!(
            "stream {:016x}: on port 1 the bridge declares {}",
            extra.stream_id,
            describe_talker(passed.as_ref())
        ),
    ));
    match passed {
        Some(TalkerDeclaration { failure: None, .. }) => Ok(Outcome::fail(
            format!(
                "reserved {:.1}% of the port for classes A, B and C, over 75% if the port runs at the {} Mb/s the PICS gives",
                percent(total),
                link / 1_000_000
            ),
            evidence,
        )),
        Some(TalkerDeclaration {
            failure: Some(TalkerFailure { code, .. }),
            ..
        }) if code == 1 || code == 3 => Ok(Outcome::pass(
            format!(
                "refused a stream that would have taken classes A, B and C to {:.1}% of the port",
                percent(total)
            ),
            evidence,
        )),
        Some(TalkerDeclaration {
            failure: Some(TalkerFailure { code, .. }),
            ..
        }) => Ok(Outcome::inconclusive(
            format!(
                "failed the last stream with code {code} ({}), not for its bandwidth",
                failure_name(code)
            ),
            evidence,
        )),
        None => Ok(Outcome::inconclusive(
            "did not pass the last talker on to port 1",
            evidence,
        )),
    }
}

/// The class A talkers of the tester's that [`passed_on_split`]
/// declares: as Talker Advertise vectors of their own, about 1960 octets,
/// more than one MRPDU holds.
const SPLIT_TALKERS: u8 = 70;

/// The longest an MRPDU may be: an untagged frame's payload.
const LONGEST_MRPDU: usize = 1500;

/// Every MSRP MRPDU the bridge sends on `port` until `deadline`, with
/// when it arrived.
fn msrp_on(
    harness: &mut dyn Harness,
    neighbors: &mut Neighbors,
    port: PortIndex,
    deadline: Nanos,
) -> Result<Vec<(Nanos, Vec<u8>)>, HarnessError> {
    let mut seen = Vec::new();
    neighbors.run_until(harness, deadline, &mut |event| {
        if let NeighborEvent::Mrpdu {
            port: from,
            application: Application::Msrp,
            received,
        } = event
            && *from == port
        {
            seen.push((received.time, received.frame.payload.clone()));
        }
        Control::Continue
    })?;
    Ok(seen)
}

fn passed_on_split(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 4 * SECOND;

    let mut neighbors = fresh_neighbors(harness)?;
    make_core_ports(harness, &mut neighbors, &[0, 1], &pics_domains(pics))?;
    if !neighbors.heard_msrp(1) {
        return Ok(Outcome::inconclusive(
            "the tester saw no MSRP from the bridge on port 1",
            Vec::new(),
        ));
    }
    let start = harness.now();
    let ids: Vec<u64> = (0..SPLIT_TALKERS)
        .map(|unique| stream_id(harness, 0x0900 | u16::from(unique)))
        .collect();
    for (unique, id) in (0..SPLIT_TALKERS).zip(&ids) {
        neighbors.declare_talker(harness, 0, &talker(*id, unique, Domain::CLASS_A, 100, 1));
    }
    let mut evidence = vec![note(
        start,
        format!("{SPLIT_TALKERS} class A talkers declared on port 0"),
    )];
    let seen = msrp_on(harness, &mut neighbors, 1, start + OBSERVE)?;
    let longest = seen.iter().map(|(_, pdu)| pdu.len()).max().unwrap_or(0);
    let passed_on = ids
        .iter()
        .filter(|id| neighbors.talker(1, **id).is_some())
        .count();
    evidence.push(note(
        harness.now(),
        format!(
            "on port 1: {} MSRP MRPDUs, the longest {longest} octets; {passed_on} of the talkers declared",
            seen.len()
        ),
    ));
    if longest > LONGEST_MRPDU {
        return Ok(Outcome::fail(
            format!(
                "sent an MSRP MRPDU of {longest} octets on port 1, more than the {LONGEST_MRPDU} an Ethernet frame carries: it did not split its declarations"
            ),
            evidence,
        ));
    }
    if passed_on < ids.len() {
        return Ok(Outcome::fail(
            format!(
                "passed on {passed_on} of the {SPLIT_TALKERS} talkers declared on port 0 in {} s: the declarations that did not fit one MRPDU went missing",
                OBSERVE / SECOND
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("passed on all {SPLIT_TALKERS} talkers in MRPDUs of at most {longest} octets"),
        evidence,
    ))
}

fn leave_passed_on(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    /// The tester's Leave within a JoinTime of 0.2 s, IEEE 802.1Q's
    /// longest LeaveTime of 1 s, and the bridge's Leave within 0.2 s.
    const LIMIT: Nanos = 1_400 * MILLISECOND;
    const OBSERVE: Nanos = 4 * SECOND;

    let mut neighbors = fresh_neighbors(harness)?;
    make_core_ports(harness, &mut neighbors, &[0, 1], &pics_domains(pics))?;
    let id = stream_id(harness, 0x0a00);
    let declaration = talker(id, 0x0a, Domain::CLASS_A, 100, 1);
    neighbors.declare_talker(harness, 0, &declaration);
    let deadline = harness.now() + PROPAGATION;
    if await_talker(harness, &mut neighbors, 1, id, deadline)?.is_none() {
        return Ok(Outcome::inconclusive(
            format!(
                "the bridge did not pass the talker {id:016x} on to port 1, so its Leave cannot be timed"
            ),
            Vec::new(),
        ));
    }
    neighbors.withdraw_talker(harness, 0, id);
    let withdrawn = harness.now();
    let mut evidence = vec![note(
        withdrawn,
        format!("talker {id:016x} withdrawn on port 0"),
    )];
    let key = id.to_be_bytes();
    let talker_type = |attribute_type: u8| {
        matches!(
            attribute_type,
            attribute::TALKER_ADVERTISE | attribute::TALKER_FAILED
        )
    };
    let mut left = None;
    neighbors.run_until(harness, withdrawn + OBSERVE, &mut |event| {
        let seen = match event {
            NeighborEvent::Mrpdu {
                port: 1,
                application: Application::Msrp,
                received,
            } => mrpdu::decode(&received.frame.payload, &msrp::FORMAT)
                .values
                .iter()
                .any(|value| {
                    talker_type(value.attribute_type)
                        && value.value.starts_with(&key)
                        && value.event == Event::Lv
                })
                .then_some(received.time),
            NeighborEvent::Registered {
                port: 1,
                registration:
                    Registration::Left {
                        attribute_type,
                        value,
                    },
                time,
                ..
            } if talker_type(*attribute_type) && value.starts_with(&key) => Some(*time),
            _ => None,
        };
        if let Some(time) = seen {
            left = Some(time);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let Some(left) = left else {
        return Ok(Outcome::fail(
            format!(
                "still declared the talker on port 1 {} s after it was withdrawn on port 0",
                OBSERVE / SECOND
            ),
            evidence,
        ));
    };
    let after = left - withdrawn;
    evidence.push(note(left, "the bridge withdraws the talker on port 1"));
    let milliseconds = after / MILLISECOND;
    if after > LIMIT {
        return Ok(Outcome::fail(
            format!(
                "withdrew the talker on port 1 {milliseconds} ms after it was withdrawn on port 0, over 1.4 s: a LeaveTime over IEEE 802.1Q's 1 s, without the immediate Leave"
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!("passed the withdrawal of a talker on in {milliseconds} ms"),
        evidence,
    ))
}

/// An MSRP MRPDU of two Talker Advertise messages, a vector each, the
/// first with a ThreePackedEvent of 255, which is not valid.
fn invalid_then_talker(first: &TalkerDeclaration, second: &TalkerDeclaration) -> Vec<u8> {
    /// The ThreePackedEvent's offset: ProtocolVersion, AttributeType,
    /// AttributeLength, AttributeListLength, VectorHeader, FirstValue.
    const EVENTS: usize = 1 + 1 + 1 + 2 + 2 + 25;
    let messages = [first, second].map(|declaration| Message {
        attribute_type: attribute::TALKER_ADVERTISE,
        leave_all: false,
        values: vec![(msrp::talker_value(declaration), Event::JoinIn, None)],
    });
    let mut pdu = mrpdu::encode(&messages, &msrp::FORMAT);
    if let Some(events) = pdu.get_mut(EVENTS) {
        *events = 255;
    }
    pdu
}

fn invalid_field_discarded(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut neighbors = fresh_neighbors(harness)?;
    make_core_ports(harness, &mut neighbors, &[0, 1], &pics_domains(pics))?;
    let first = talker(stream_id(harness, 0x0b01), 0x0b, Domain::CLASS_A, 100, 1);
    let second = talker(stream_id(harness, 0x0b02), 0x0c, Domain::CLASS_A, 100, 1);
    let frame = Frame {
        destination: MacAddress(avb_mrp::MSRP_DESTINATION.0),
        source: harness.mac(0),
        ethertype: avb_mrp::ETHERTYPE_MSRP,
        payload: invalid_then_talker(&first, &second),
    };
    let sent = harness.send(0, &frame)?;
    let mut evidence = vec![note(
        sent,
        format!(
            "on port 0, an MRPDU: talker {:016x} with a ThreePackedEvent of 255, then talker {:016x}",
            first.stream_id, second.stream_id
        ),
    )];
    let deadline = harness.now() + PROPAGATION;
    neighbors.wait_until(harness, deadline)?;
    for declaration in [&first, &second] {
        if neighbors.talker(1, declaration.stream_id).is_some() {
            return Ok(Outcome::fail(
                format!(
                    "passed on to port 1 the talker {:016x} of an MRPDU with an invalid ThreePackedEvent: it read on past the invalid field",
                    declaration.stream_id
                ),
                evidence,
            ));
        }
    }
    evidence.push(note(harness.now(), "neither talker declared on port 1"));
    neighbors.declare_talker(harness, 0, &second);
    let declared = harness.now();
    if await_talker(
        harness,
        &mut neighbors,
        1,
        second.stream_id,
        declared + PROPAGATION,
    )?
    .is_none()
    {
        return Ok(Outcome::inconclusive(
            "the bridge did not pass on the second talker declared properly either, so whether it discarded it for the invalid field cannot be told",
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        "the second talker, declared properly, is passed on to port 1",
    ));
    Ok(Outcome::pass(
        "discarded the MRPDU from its invalid field on, and passed on the same talker declared properly",
        evidence,
    ))
}
