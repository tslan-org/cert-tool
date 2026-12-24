//! AVB Wireless Profile 1.1: what an access point or a station shows from
//! the tester's wired port, through its ATDECC entity (§5): the status
//! query and its answers (§5.1), SET_WIRELESS_CONFIG and CLASS_A_ALLOWED
//! (§5.2), the frame budget (§4), asCapable of a Mode B port (§2.4), its
//! FTM round trip (§2.4.2), the FTM grant of a Mode A one (§2.3), and the
//! class a station listener reserves its stream in (§3.6).
//!
//! What happens on the air is checked from a monitor-mode capture, by the
//! engine's `wireless_air` checks, not by the tests here.

use tslan_cert_engine::atdecc::{
    Atdecc, AtdeccError, Controllers, Entity, signed_delay, status_name,
};
use tslan_cert_engine::pics::WirelessMode;
use tslan_cert_engine::restart;
use tslan_cert_engine::wireless::{
    AemStatus, AsCapableReason, ConfigReply, DEFINED_FLAGS, MOST_INTERFACES, StatusReply, TimeMode,
    WirelessConfigFlags, WirelessFlags, WirelessQuery, WirelessStatus, bind_listener, dut_entity,
    unbind_listener, wait_unsolicited,
};
use tslan_cert_engine::wireless_air::AIR_CHECKS;
use tslan_cert_engine::{Evidence, Harness, HarnessError, Nanos, Outcome, SECOND, milliseconds};

use ::atdecc::DescriptorType;
use ::atdecc::acmp::AcmpFlags;
use ::atdecc::aem::StreamInfoFlags;

use crate::{Observes, OperatorNeed, Pics, Restart, Role, TestCase, Untested, UntestedRequirement};

/// The tests that restart the DUT, which need the operator when the PICS
/// says the operator restarts it.
pub const RESTART_TESTS: &[&str] = &["WL-54.1"];

/// What such a test needs of the operator.
pub const RESTART_NEED: Option<OperatorNeed> = Some(OperatorNeed::RestartDut);

/// The AVB Wireless requirements covered without a test here or a check
/// on a capture.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "WL-01",
        how: Untested::Declared(
            "how a station works out the grandmaster's time is internal to it; neither the air \
             nor its ATDECC entity shows whether it converts FTM t1 through the beacon's TSF \
             mapping",
        ),
    },
    UntestedRequirement {
        requirement: "WL-07",
        how: Untested::Declared(
            "a Mode B station's use of its FTM measurements is internal to its servo: the air \
             shows the FTM frames, not which measurements it takes as samples",
        ),
    },
    UntestedRequirement {
        requirement: "WL-09",
        how: Untested::Declared(
            "deduplicating beacon elements and tracking the offset's upper envelope are internal \
             to a Mode B station's servo",
        ),
    },
    UntestedRequirement {
        requirement: "WL-18",
        how: Untested::NotTestable(
            "the tester would have to send stream frames on the air, to the station's own address \
             and to the advertised address, and read the station's counters; it has no radio of \
             its own yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-24",
        how: Untested::NotTestable(
            "an ACMP test from the wired port, with the tester as controller and two listeners, \
             is not in this version: the simulated DUT keeps no ACMP talker state yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-30",
        how: Untested::NotTestable(
            "needs listener stations on the air that declare Ready beyond the access point's \
             frame budget. The tester's MSRP participant can read the declaration the access \
             point passes upstream on its wired port, but the tester has no radio to be those \
             stations, and the simulated access point runs no MSRP to prove such a test on",
        ),
    },
    UntestedRequirement {
        requirement: "WL-32",
        how: Untested::Declared(
            "the access point measures or configures its hop's latency itself; a Talker Advertise \
             shows the latency it adds, not what that latency includes",
        ),
    },
    UntestedRequirement {
        requirement: "WL-33",
        how: Untested::NotTestable(
            "read from the stream formats of the entity model, which this version does not read \
             yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-39",
        how: Untested::NotTestable(
            "needs the tester to beacon time elements that almost match, as an access point, to \
             see that the station takes none of them; the tester's radio does not act as an \
             access point yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-41",
        how: Untested::NotTestable(
            "needs control of the beacon element's gmTimeBaseIndicator and lastGmPhaseChange, \
             as an access point, to step them; the tester's radio does not act as an access \
             point yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-42",
        how: Untested::NotTestable(
            "needs the tester to take the station's lock away while media flows, as its access \
             point; the tester's radio does not act as an access point yet",
        ),
    },
    UntestedRequirement {
        requirement: "WL-43",
        how: Untested::NotTestable(
            "needs an access point that withdraws the beacon element during the run; the \
             tester's radio does not act as an access point yet",
        ),
    },
];

/// The AVB Wireless tests run from the wired port.
pub static TESTS: [TestCase; 13] = [
    TestCase {
        id: "WL-34.1",
        requirement: "WL-34",
        title: "Status query answered, sent on change",
        purpose: "Asks each AVB_INTERFACE for GET_WIRELESS_STATUS until the wireless one answers \
            SUCCESS with a status. On an access point that can carry Class A, a second \
            controller then registers for unsolicited notifications, the first changes \
            CLASS_A_ALLOWED and changes it back, and the test checks that an unsolicited \
            response with the new flags reaches the second within 1 s of each change.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: wireless_entities,
        ports: 1,
        run: status_answered,
    },
    TestCase {
        id: "WL-50.1",
        requirement: "WL-50",
        title: "Status codes for each interface",
        purpose: "Lists the entity's AVB_INTERFACEs with GET_AVB_INFO, then asks each for \
            GET_WIRELESS_STATUS: each must answer SUCCESS, naming itself, or NOT_SUPPORTED if \
            it is not wireless, and at least one SUCCESS; the first index past them, and \
            65535, must answer NO_SUCH_DESCRIPTOR.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: wireless_entities,
        ports: 1,
        run: status_codes,
    },
    TestCase {
        id: "WL-51.1",
        requirement: "WL-51",
        title: "Fields of its role, or not known",
        purpose: "Reads GET_WIRELESS_STATUS of the wireless interface and checks each field \
            against the DUT's role: the ACCESS_POINT flag, defined values of time_mode, band \
            and as_capable_reason, an access point's station fields given as unknown, a \
            station's access point fields as 0, and the station list against station_count.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: wireless_entities,
        ports: 1,
        run: role_values,
    },
    TestCase {
        id: "WL-52.1",
        requirement: "WL-52",
        title: "Unassigned bits and octets are zero",
        purpose: "Checks that GET_WIRELESS_STATUS sets no flags bit above bit 5, and, where \
            the DUT takes SET_WIRELESS_CONFIG, that its response, to a command that changes \
            nothing, sets no config_flags bit but CLASS_A_ALLOWED and leaves the reserved \
            octets 0.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: wireless_entities,
        ports: 1,
        run: unassigned_zero,
    },
    TestCase {
        id: "WL-31.1",
        requirement: "WL-31",
        title: "Class A not allowed by default",
        purpose: "Reads GET_WIRELESS_STATUS at the start of the run, and checks that \
            CLASS_A_ALLOWED is clear: Class A is off by default, and the flag does not persist \
            across restarts.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: access_points_with_entity,
        ports: 1,
        run: class_a_off_by_default,
    },
    TestCase {
        id: "WL-53.1",
        requirement: "WL-53",
        title: "SET_WIRELESS_CONFIG answers",
        purpose: "Sets CLASS_A_ALLOWED: an access point whose frame budget shows 12000 frames \
            a second answers SUCCESS with the flag set, then clears it the same way; any other \
            access point, and a station, answers BAD_ARGUMENTS. Sets a reserved bit, then a \
            reserved octet: each answers BAD_ARGUMENTS. Locks the entity as a second \
            controller and checks that the tester's command is answered ENTITY_LOCKED.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: set_config_entities,
        ports: 1,
        run: config_answers,
    },
    TestCase {
        id: "WL-54.1",
        requirement: "WL-54",
        title: "Class A allowed cleared by a restart",
        purpose: "Sets CLASS_A_ALLOWED on an access point that can carry Class A, restarts it \
            as the PICS says, waits until GET_WIRELESS_STATUS answers again after a pause, or \
            with a lower association_age, and checks that CLASS_A_ALLOWED is clear.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: restartable_class_a_access_points,
        ports: 1,
        run: class_a_cleared_by_restart,
    },
    TestCase {
        id: "WL-55.1",
        requirement: "WL-55",
        title: "SET_WIRELESS_CONFIG implemented",
        purpose: "Sends SET_WIRELESS_CONFIG that changes nothing: an access point, and a \
            station whose PICS says it implements the command, answer SUCCESS; a station that \
            does not implement it answers NOT_IMPLEMENTED.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: wireless_entities,
        ports: 1,
        run: set_config_implemented,
    },
    TestCase {
        id: "WL-29.1",
        requirement: "WL-29",
        title: "Frames committed within the budget",
        purpose: "Reads GET_WIRELESS_STATUS three times, 5 s apart, and checks that the access \
            point reports a frame budget, and that the frames a second it commits on its \
            wireless port, each listener station's copy counted, never exceed it.",
        observes: Observes::WireAndManagement,
        duration_seconds: 11,
        applies: access_points_with_entity,
        ports: 1,
        run: frames_within_budget,
    },
    TestCase {
        id: "WL-08.1",
        requirement: "WL-08",
        title: "Mode B port not asCapable",
        purpose: "Reads GET_AVB_INFO of a Mode B station's wireless AVB_INTERFACE three times, \
            5 s apart, and checks that asCapable is FALSE in each.",
        observes: Observes::WireAndManagement,
        duration_seconds: 11,
        applies: mode_b_stations,
        ports: 1,
        run: mode_b_not_as_capable,
    },
    TestCase {
        id: "WL-04.1",
        requirement: "WL-04",
        title: "FTM grant and asCapable agree",
        purpose: "Reads the FTM grant a Mode A station reports in GET_WIRELESS_STATUS and the \
            asCapable of its wireless port in GET_AVB_INFO: a grant of three or two frames per \
            burst passes; any other is an interim grant, which passes only with asCapable FALSE \
            and the grant reported.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: ftm_stations,
        ports: 1,
        run: ftm_grant_agrees,
    },
    TestCase {
        id: "WL-40.1",
        requirement: "WL-40",
        title: "FTM round trip and link delay sane",
        purpose: "Reads GET_WIRELESS_STATUS and GET_AVB_INFO of a Mode B station's wireless \
            interface three times, 5 s apart: whenever RTT_VALID is set, ftm_rtt, read as \
            signed, is above 0, and the propagation delay stays between 0 and 1 us, as a round \
            trip of at most 2 us gives.",
        observes: Observes::WireAndManagement,
        duration_seconds: 11,
        applies: ftm_link_delay_stations,
        ports: 1,
        run: round_trip_sane,
    },
    TestCase {
        id: "WL-48.1",
        requirement: "WL-48",
        title: "Listener reserves the talker's class",
        purpose: "Binds the station listener's first stream input to a stream of the tester's \
            with CONNECT_RX, and answers its CONNECT_TX as the talker with CLASS_B clear, then, \
            bound again, with CLASS_B set; each time GET_STREAM_INFO of the input must give the \
            class of the talker's answer.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: station_listeners,
        ports: 1,
        run: listener_takes_talker_class,
    },
];

/// A test for stations, and access points that run an ATDECC entity.
fn wireless_entities(pics: &Pics) -> Option<&'static str> {
    if pics.has_role(Role::Station) {
        return None;
    }
    access_points_with_entity(pics)
}

/// A test for access points that run an ATDECC entity.
fn access_points_with_entity(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::AccessPoint) {
        return Some("the DUT is not an AVB Wireless access point");
    }
    (!pics.wireless.ap_entity).then_some("the access point runs no ATDECC entity")
}

/// A test for access points with an entity that can carry Class A, on
/// which a controller can change CLASS_A_ALLOWED.
fn class_a_access_points(pics: &Pics) -> Option<&'static str> {
    access_points_with_entity(pics).or_else(|| {
        (!pics.wireless.class_a).then_some(
            "the access point cannot carry Class A, so tslan-cert cannot change its status",
        )
    })
}

/// A test for access points that can carry Class A and can be restarted
/// during the run.
fn restartable_class_a_access_points(pics: &Pics) -> Option<&'static str> {
    class_a_access_points(pics).or_else(|| restart::restartable(pics.restart))
}

/// A test for the entities that take SET_WIRELESS_CONFIG: access points,
/// and stations whose PICS says they implement it.
fn set_config_entities(pics: &Pics) -> Option<&'static str> {
    if pics.has_role(Role::Station) {
        return (!pics.wireless.set_config)
            .then_some("the station does not implement SET_WIRELESS_CONFIG (set_config)");
    }
    access_points_with_entity(pics)
}

/// A test for stations in Mode B.
fn mode_b_stations(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Station) {
        return Some("the DUT is not an AVB Wireless station");
    }
    (pics.wireless.mode != WirelessMode::ModeB).then_some("the station does not use Mode B")
}

/// A test for stations in Mode B that measure their link delay with FTM.
fn ftm_link_delay_stations(pics: &Pics) -> Option<&'static str> {
    mode_b_stations(pics).or_else(|| {
        (!pics.wireless.ftm_link_delay)
            .then_some("the station does not measure its link delay with FTM (ftm_link_delay)")
    })
}

/// A test for stations in Mode A over FTM.
fn ftm_stations(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Station) {
        return Some("the DUT is not an AVB Wireless station");
    }
    (pics.wireless.mode != WirelessMode::ModeAFtm)
        .then_some("the station does not use Mode A over FTM")
}

/// A test for stations that are listeners, with a stream input to bind.
fn station_listeners(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Station) {
        return Some("the DUT is not an AVB Wireless station");
    }
    if !pics.has_role(Role::Listener) {
        return Some("the station is not a listener");
    }
    if pics.streams.statically_provisioned {
        return Some("the station's streams are statically provisioned, so it takes no ACMP");
    }
    pics.streams
        .inputs
        .is_empty()
        .then_some("the PICS lists no stream input to bind")
}

/// How long the DUT has to send an unsolicited response after a change.
const UNSOLICITED_WAIT: Nanos = SECOND;
/// The frame budget of an access point that delivers 12000 frames a
/// second, the least that may carry Class A (§4).
const CLASS_A_BUDGET: u32 = 9_000;
/// The interval between reads of a state, the shortest the profile lets a
/// controller poll at (§5.1).
const POLL_INTERVAL: Nanos = 5 * SECOND;
const READS: usize = 3;
/// The longest one-way delay a valid FTM round trip gives: half of 2 us,
/// the longest round trip a station keeps (§2.3).
const LONGEST_LINK_DELAY: i32 = 1_000;

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// Ends a test on an ATDECC error: a harness error stops the run; any
/// other is the outcome `make` builds from its message.
fn end_on(
    error: AtdeccError,
    evidence: Vec<Evidence>,
    make: fn(String, Vec<Evidence>) -> Outcome,
    context: &str,
) -> Result<Outcome, HarnessError> {
    match error {
        AtdeccError::Harness(error) => Err(error),
        other => Ok(make(format!("{context}: {other}"), evidence)),
    }
}

fn inconclusive(summary: String, evidence: Vec<Evidence>) -> Outcome {
    Outcome::inconclusive(summary, evidence)
}

fn fail(summary: String, evidence: Vec<Evidence>) -> Outcome {
    Outcome::fail(summary, evidence)
}

/// The first problem as the summary, every problem in the evidence.
fn fail_on(problems: &[String], mut evidence: Vec<Evidence>, time: Nanos) -> Option<Outcome> {
    let first = problems.first()?.clone();
    for problem in problems {
        evidence.push(note(time, problem.clone()));
    }
    Some(Outcome::fail(first, evidence))
}

/// Finds the DUT's entity; where several answer, as when stations' ADP
/// crosses an access point, the one the PICS names in `device.entity_id`.
fn find_entity(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Entity, Outcome>, HarnessError> {
    match dut_entity(atdecc, harness, 0, &pics.device.entity_id) {
        Ok(entity) => {
            evidence.push(note(
                harness.now(),
                format!("reads the DUT's state from {entity}"),
            ));
            Ok(Ok(entity))
        }
        Err(AtdeccError::SeveralEntities(ids)) => Ok(Err(Outcome::inconclusive(
            format!(
                "{} entities answer ENTITY_DISCOVER, as when stations' ADP crosses an access \
                 point, and the PICS names none of them: give the DUT's entity ID as \
                 device.entity_id",
                ids.len()
            ),
            evidence.clone(),
        ))),
        Err(error) => end_on(
            error,
            evidence.clone(),
            inconclusive,
            "the DUT's entity cannot be found",
        )
        .map(Err),
    }
}

/// The DUT's entity and its wireless interface, with GET_WIRELESS_STATUS
/// of that interface, as a test starts.
struct Located {
    interface: u16,
    status: WirelessStatus,
    reply: StatusReply,
}

/// Finds the DUT's entity and its wireless interface. Without them the
/// test is inconclusive: [`WL-34.1`](TESTS) checks that they answer.
fn locate(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Located, Outcome>, HarnessError> {
    if let Err(outcome) = find_entity(atdecc, harness, pics, evidence)? {
        return Ok(Err(outcome));
    }
    let search = match query.find_interface(atdecc, harness, 0, pics.wireless.interface) {
        Ok(search) => search,
        Err(error) => {
            return end_on(
                error,
                evidence.clone(),
                inconclusive,
                "GET_WIRELESS_STATUS cannot be read (see WL-34.1)",
            )
            .map(Err);
        }
    };
    let Some((interface, reply)) = search.found else {
        let asked: Vec<String> = search
            .asked
            .iter()
            .map(|(interface, status)| format!("{interface}: {}", status_name(*status)))
            .collect();
        return Ok(Err(Outcome::inconclusive(
            format!(
                "no AVB_INTERFACE answered GET_WIRELESS_STATUS with SUCCESS ({}; see WL-34.1)",
                asked.join(", ")
            ),
            evidence.clone(),
        )));
    };
    let Some(status) = reply.wireless else {
        return Ok(Err(Outcome::inconclusive(
            "GET_WIRELESS_STATUS has no status",
            evidence.clone(),
        )));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "AVB_INTERFACE {interface} is wireless: {}",
            describe(&status)
        ),
    ));
    Ok(Ok(Located {
        interface,
        status,
        reply,
    }))
}

/// A status in a few words, for evidence.
fn describe(status: &WirelessStatus) -> String {
    let role = if status.access_point() {
        "access point"
    } else {
        "station"
    };
    format!(
        "{role}, {}, flags 0x{:02x}, BSSID {}",
        mode_name(status.time_mode),
        status.flags.0,
        status.bssid
    )
}

fn mode_name(mode: TimeMode) -> String {
    match mode {
        TimeMode::NONE => "no time mode".to_owned(),
        TimeMode::MODE_A_FTM => "Mode A over FTM".to_owned(),
        TimeMode::MODE_A_TM => "Mode A over TM".to_owned(),
        TimeMode::MODE_B => "Mode B".to_owned(),
        other => format!("time mode {}", other.0),
    }
}

fn status_answered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    if let Err(outcome) = find_entity(&mut atdecc, harness, pics, &mut evidence)? {
        return Ok(outcome);
    }
    let search = match query.find_interface(&mut atdecc, harness, 0, pics.wireless.interface) {
        Ok(search) => search,
        Err(error) => return end_on(error, evidence, fail, "GET_WIRELESS_STATUS"),
    };
    for (interface, status) in &search.asked {
        evidence.push(note(
            harness.now(),
            format!("AVB_INTERFACE {interface}: {}", status_name(*status)),
        ));
    }
    let Some((interface, reply)) = search.found else {
        let last = search
            .asked
            .last()
            .map_or_else(|| "nothing".to_owned(), |(_, status)| status_name(*status));
        return Ok(Outcome::fail(
            format!(
                "no AVB_INTERFACE answered GET_WIRELESS_STATUS with SUCCESS; the last answered {last}"
            ),
            evidence,
        ));
    };
    let Some(status) = reply.wireless else {
        return Ok(Outcome::fail("GET_WIRELESS_STATUS has no status", evidence));
    };
    evidence.push(note(harness.now(), describe(&status)));
    let answered = format!(
        "answered for AVB_INTERFACE {interface} ({})",
        describe(&status)
    );
    if class_a_access_points(pics).is_some() {
        evidence.push(note(
            harness.now(),
            "unsolicited responses not checked: tslan-cert can change the status only of an access point that can carry Class A",
        ));
        return Ok(Outcome::pass(answered, evidence));
    }
    let located = Located {
        interface,
        status,
        reply,
    };
    match unsolicited_part(&mut atdecc, &mut query, harness, &located, &mut evidence)? {
        Ok(unsolicited) => Ok(Outcome::pass(
            format!("{answered}; {unsolicited}"),
            evidence,
        )),
        Err(outcome) => Ok(outcome),
    }
}

/// The AVB_INTERFACEs the entity has: those from 0 that answer
/// GET_AVB_INFO, up to the first that does not.
fn interfaces(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<u16, HarnessError> {
    let mut count = 0;
    while count < MOST_INTERFACES {
        match atdecc.avb_info_of(harness, 0, count) {
            Ok(_) => count += 1,
            Err(AtdeccError::Harness(error)) => return Err(error),
            Err(error) => {
                evidence.push(note(
                    harness.now(),
                    format!("GET_AVB_INFO of AVB_INTERFACE {count}: {error}"),
                ));
                break;
            }
        }
    }
    Ok(count)
}

fn status_codes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    if let Err(outcome) = find_entity(&mut atdecc, harness, pics, &mut evidence)? {
        return Ok(outcome);
    }
    let count = interfaces(&mut atdecc, harness, &mut evidence)?;
    if count == 0 {
        return Ok(Outcome::inconclusive(
            "GET_AVB_INFO answers for no AVB_INTERFACE, so tslan-cert cannot tell which \
             interfaces the entity has",
            evidence,
        ));
    }
    evidence.push(note(
        harness.now(),
        format!("GET_AVB_INFO answers for AVB_INTERFACE 0 to {}", count - 1),
    ));
    let mut problems = Vec::new();
    let mut wireless = Vec::new();
    for interface in (0..count).chain([count, u16::MAX]) {
        let reply = match query.status(&mut atdecc, harness, 0, interface) {
            Ok(reply) => reply,
            Err(error) => {
                return end_on(
                    error,
                    evidence,
                    fail,
                    &format!("GET_WIRELESS_STATUS of AVB_INTERFACE {interface}"),
                );
            }
        };
        let name = status_name(reply.status);
        evidence.push(note(
            harness.now(),
            format!("GET_WIRELESS_STATUS of AVB_INTERFACE {interface}: {name}"),
        ));
        if interface >= count {
            if reply.status != AemStatus::NO_SUCH_DESCRIPTOR {
                problems.push(format!(
                    "answers {name} for AVB_INTERFACE {interface}, which it does not have, not \
                     NO_SUCH_DESCRIPTOR"
                ));
            }
            continue;
        }
        match (reply.status, reply.wireless) {
            (AemStatus::SUCCESS, Some(status)) if status.interface != interface => {
                problems.push(format!(
                    "the answer for AVB_INTERFACE {interface} names AVB_INTERFACE {}",
                    status.interface
                ));
            }
            (AemStatus::SUCCESS, _) => wireless.push(interface),
            (AemStatus::NOT_SUPPORTED, _) => {}
            _ => problems.push(format!(
                "answers {name} for AVB_INTERFACE {interface}, which GET_AVB_INFO reports, not \
                 SUCCESS or NOT_SUPPORTED"
            )),
        }
    }
    if wireless.is_empty() && problems.is_empty() {
        problems.push("no AVB_INTERFACE answers GET_WIRELESS_STATUS with SUCCESS".to_owned());
    }
    if let Some(outcome) = fail_on(&problems, evidence.clone(), harness.now()) {
        return Ok(outcome);
    }
    let list: Vec<String> = wireless.iter().map(u16::to_string).collect();
    Ok(Outcome::pass(
        format!(
            "SUCCESS for AVB_INTERFACE {}, NOT_SUPPORTED for its other {} of {count}, and \
             NO_SUCH_DESCRIPTOR past them",
            list.join(" and "),
            count as usize - wireless.len()
        ),
        evidence,
    ))
}

/// What GET_WIRELESS_STATUS reports that the profile rules out for a
/// device of its role (§5.1), one sentence each.
fn status_problems(
    status: &WirelessStatus,
    reply: &StatusReply,
    access_point: bool,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut require = |holds: bool, problem: String| {
        if !holds {
            problems.push(problem);
        }
    };
    let flags = status.flags;
    require(
        status.access_point() == access_point,
        format!(
            "ACCESS_POINT is {}, on {}",
            if status.access_point() {
                "set"
            } else {
                "clear"
            },
            if access_point {
                "an access point"
            } else {
                "a station"
            }
        ),
    );
    require(
        status.time_mode.0 <= 3,
        format!("time_mode {} is undefined", status.time_mode.0),
    );
    require(
        status.band.0 <= 3,
        format!("band {} is undefined", status.band.0),
    );
    require(
        status.as_capable_reason.0 <= 3,
        format!(
            "as_capable_reason {} is undefined",
            status.as_capable_reason.0
        ),
    );
    if access_point {
        for (flag, name) in [
            (WirelessFlags::RTT_VALID, "RTT_VALID"),
            (WirelessFlags::SERVO_ERROR_VALID, "SERVO_ERROR_VALID"),
        ] {
            require(
                !flags.contains(flag),
                format!("an access point sets {name}"),
            );
        }
        for (value, name) in [
            (status.ftm_success, "ftm_success"),
            (status.ftm_burst_frames, "ftm_burst_frames"),
            (status.ftm_burst_duration, "ftm_burst_duration"),
            (status.ftm_min_delta, "ftm_min_delta"),
        ] {
            require(
                value == 0xff,
                format!("an access point reports {name} {value}, not 0xFF"),
            );
        }
        require(
            status.rssi == 0x7f,
            format!(
                "an access point reports an RSSI of {} dBm, not 0x7F",
                status.rssi
            ),
        );
        require(
            status.as_capable_reason == AsCapableReason::NONE,
            format!(
                "an access point reports as_capable_reason {}",
                status.as_capable_reason.0
            ),
        );
    } else {
        require(
            !flags.contains(WirelessFlags::CLASS_A_ALLOWED),
            "a station sets CLASS_A_ALLOWED".to_owned(),
        );
        require(
            !(flags.contains(WirelessFlags::LOCKED) && flags.contains(WirelessFlags::HOLDOVER)),
            "a station is LOCKED and in HOLDOVER at once".to_owned(),
        );
        for (value, name) in [
            (status.frame_budget, "frame_budget"),
            (status.frames_committed, "frames_committed"),
            (status.downlink_readdressed, "downlink_readdressed"),
            (u32::from(status.station_count), "station_count"),
        ] {
            require(
                value == 0,
                format!("a station reports {name} {value}, not 0"),
            );
        }
        require(
            status.listeners_unserved == 0 || status.listeners_unserved == 0xff,
            format!(
                "a station reports listeners_unserved {}",
                status.listeners_unserved
            ),
        );
        if status.time_mode == TimeMode::MODE_B {
            require(
                status.as_capable_reason == AsCapableReason::NONE,
                format!(
                    "a Mode B station reports as_capable_reason {}, not 0",
                    status.as_capable_reason.0
                ),
            );
        }
    }
    require(
        reply.stations.len() == usize::from(status.station_count),
        format!(
            "station_count is {}, and the response holds {} entries",
            status.station_count,
            reply.stations.len()
        ),
    );
    problems
}

fn role_values(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let access_point = pics.has_role(Role::AccessPoint);
    let problems = status_problems(&located.status, &located.reply, access_point);
    if let Some(outcome) = fail_on(&problems, evidence.clone(), harness.now()) {
        return Ok(outcome);
    }
    let role = if access_point {
        "an access point's, with the station fields unknown"
    } else {
        "a station's, with the access point fields 0"
    };
    Ok(Outcome::pass(
        format!(
            "every field of AVB_INTERFACE {}'s status is {role}",
            located.interface
        ),
        evidence,
    ))
}

/// The SET_WIRELESS_CONFIG flags that change nothing: an access point's
/// current CLASS_A_ALLOWED, none on a station.
fn unchanged_config(status: &WirelessStatus) -> u8 {
    if status.access_point() && status.flags.contains(WirelessFlags::CLASS_A_ALLOWED) {
        WirelessConfigFlags::CLASS_A_ALLOWED.0
    } else {
        0
    }
}

/// What a SET_WIRELESS_CONFIG response sets that §5.2 leaves zero.
fn config_problems(reply: &ConfigReply) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(flags) = reply.flags
        && flags.0 & !WirelessConfigFlags::CLASS_A_ALLOWED.0 != 0
    {
        problems.push(format!(
            "its SET_WIRELESS_CONFIG response sets unassigned config_flags bits (0x{:02x})",
            flags.0 & !WirelessConfigFlags::CLASS_A_ALLOWED.0
        ));
    }
    match reply.reserved() {
        Some(reserved) if reserved.iter().any(|octet| *octet != 0) => problems.push(format!(
            "its SET_WIRELESS_CONFIG response's reserved octets are {reserved:02x?}, not 0"
        )),
        Some(_) => {}
        None => problems
            .push("its SET_WIRELESS_CONFIG response ends before the reserved octets".to_owned()),
    }
    problems
}

fn unassigned_zero(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let mut problems = Vec::new();
    let unassigned = located.status.flags.0 & !DEFINED_FLAGS;
    if unassigned != 0 {
        problems.push(format!(
            "GET_WIRELESS_STATUS sets unassigned flags bits (0x{unassigned:02x})"
        ));
    }
    let config = [unchanged_config(&located.status), 0, 0, 0];
    let reply = match query.set_config_octets(&mut atdecc, harness, 0, located.interface, config) {
        Ok(reply) => reply,
        Err(error) => return end_on(error, evidence, inconclusive, "SET_WIRELESS_CONFIG"),
    };
    evidence.push(note(
        harness.now(),
        format!(
            "SET_WIRELESS_CONFIG changing nothing: {}",
            status_name(reply.status)
        ),
    ));
    let config_checked = reply.status == AemStatus::SUCCESS;
    if config_checked {
        problems.extend(config_problems(&reply));
    }
    if let Some(outcome) = fail_on(&problems, evidence.clone(), harness.now()) {
        return Ok(outcome);
    }
    let summary = if config_checked {
        "no unassigned bit set in GET_WIRELESS_STATUS's flags or SET_WIRELESS_CONFIG's \
         config_flags, and its reserved octets 0"
    } else {
        "no unassigned bit set in GET_WIRELESS_STATUS's flags; SET_WIRELESS_CONFIG was not \
         taken, so its config_flags were not read"
    };
    Ok(Outcome::pass(summary, evidence))
}

/// The flags an unsolicited response must show after CLASS_A_ALLOWED was
/// made `allowed`, or the reason it does not.
fn shows_class_a(status: &WirelessStatus, allowed: bool) -> bool {
    status.flags.contains(WirelessFlags::CLASS_A_ALLOWED) == allowed
}

fn config_for(allowed: bool) -> WirelessConfigFlags {
    if allowed {
        WirelessConfigFlags::CLASS_A_ALLOWED
    } else {
        WirelessConfigFlags::empty()
    }
}

/// Changes CLASS_A_ALLOWED on an access point and changes it back, each
/// time waiting for the unsolicited response that must reach another
/// controller, as AVB Core §5.3 leaves out the one that made the change:
/// the pass summary's words, or the outcome when it does not hold.
fn unsolicited_part(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    located: &Located,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<String, Outcome>, HarnessError> {
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => {
            return end_on(error, evidence.clone(), inconclusive, "discovery").map(Err);
        }
    };
    let mut watchers = Controllers::new(harness, 1);
    watchers.assume_entity(0, entity);
    let watcher = &mut watchers[0];
    if let Err(error) = watcher.register_unsolicited(harness, 0) {
        return end_on(
            error,
            evidence.clone(),
            fail,
            "tslan-cert cannot register for unsolicited notifications, so the DUT sends it none",
        )
        .map(Err);
    }
    evidence.push(note(
        harness.now(),
        "a second controller registered for unsolicited notifications",
    ));
    let initially = located
        .status
        .flags
        .contains(WirelessFlags::CLASS_A_ALLOWED);
    let mut delays = Vec::new();
    for allowed in [!initially, initially] {
        let asked_at = harness.now();
        let reply =
            match query.set_config(atdecc, harness, 0, located.interface, config_for(allowed)) {
                Ok(reply) => reply,
                Err(error) => {
                    return end_on(error, evidence.clone(), inconclusive, "SET_WIRELESS_CONFIG")
                        .map(Err);
                }
            };
        let changed_at = harness.now();
        let state = if allowed { "set" } else { "clear" };
        if reply.status != AemStatus::SUCCESS {
            evidence.push(note(
                changed_at,
                format!("SET_WIRELESS_CONFIG: {}", status_name(reply.status)),
            ));
            return Ok(Err(Outcome::inconclusive(
                format!(
                    "the access point refused CLASS_A_ALLOWED {state} with {}, so tslan-cert cannot change its status (see WL-53.1)",
                    status_name(reply.status)
                ),
                evidence.clone(),
            )));
        }
        evidence.push(note(changed_at, format!("CLASS_A_ALLOWED made {state}")));
        let deadline = asked_at + UNSOLICITED_WAIT;
        let unsolicited = match wait_unsolicited(watcher, harness, 0, deadline) {
            Ok(unsolicited) => unsolicited,
            Err(error) => return end_on(error, evidence.clone(), inconclusive, "waiting").map(Err),
        };
        let Some((time, status)) = unsolicited else {
            return Ok(Err(Outcome::fail(
                format!(
                    "no unsolicited GET_WIRELESS_STATUS response within 1 s of CLASS_A_ALLOWED being made {state}"
                ),
                evidence.clone(),
            )));
        };
        evidence.push(note(
            time,
            format!("unsolicited response: flags 0x{:02x}", status.flags.0),
        ));
        if !shows_class_a(&status, allowed) {
            return Ok(Err(Outcome::fail(
                format!("the unsolicited response does not show CLASS_A_ALLOWED {state}"),
                evidence.clone(),
            )));
        }
        delays.push(time - asked_at);
    }
    if let Err(error) = watcher.deregister_unsolicited(harness, 0) {
        evidence.push(note(
            harness.now(),
            format!("could not deregister: {error}"),
        ));
    }
    let slowest = delays.iter().copied().max().unwrap_or(0);
    Ok(Ok(format!(
        "an unsolicited response for each of {} changes, the slowest {:.1} ms after its command",
        delays.len(),
        milliseconds(slowest)
    )))
}

/// Reads the status again, for the flags after a change.
fn status_now(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    interface: u16,
) -> Result<Option<WirelessStatus>, AtdeccError> {
    query
        .status(atdecc, harness, 0, interface)
        .map(|reply| reply.wireless)
}

fn class_a_off_by_default(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    if located
        .status
        .flags
        .contains(WirelessFlags::CLASS_A_ALLOWED)
    {
        return Ok(Outcome::fail(
            "CLASS_A_ALLOWED set at the start of the run, though it is clear by default and does \
             not persist across restarts (if a controller set it before the run, restart the DUT \
             and run again)",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "CLASS_A_ALLOWED clear at the start of the run, with a frame budget of {}",
            located.status.frame_budget
        ),
        evidence,
    ))
}

/// SET_WIRELESS_CONFIG of CLASS_A_ALLOWED, as `allowed` says, with the
/// answer in the evidence.
fn set_class_a(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    interface: u16,
    allowed: bool,
    evidence: &mut Vec<Evidence>,
) -> Result<ConfigReply, AtdeccError> {
    let reply = query.set_config(atdecc, harness, 0, interface, config_for(allowed))?;
    let config = reply
        .flags
        .map_or_else(|| "none".to_owned(), |flags| format!("0x{:02x}", flags.0));
    evidence.push(note(
        harness.now(),
        format!(
            "SET_WIRELESS_CONFIG CLASS_A_ALLOWED {}: {}, config_flags {config}",
            if allowed { "set" } else { "clear" },
            status_name(reply.status)
        ),
    ));
    Ok(reply)
}

/// One part of WL-53.1: the problems it found, or the outcome that ends
/// the test.
type ConfigPart = fn(
    &mut Atdecc,
    &mut WirelessQuery,
    &mut dyn Harness,
    &Located,
    &mut Vec<Evidence>,
) -> Result<Result<Vec<String>, Outcome>, HarnessError>;

/// The class A part of WL-53.1: the problems, or the outcome that ends
/// the test.
fn class_a_answers(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    located: &Located,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<String>, Outcome>, HarnessError> {
    let budget = located.status.frame_budget;
    let capable = located.status.access_point() && budget >= CLASS_A_BUDGET;
    let interface = located.interface;
    let mut problems = Vec::new();
    let reply = match set_class_a(atdecc, query, harness, interface, true, evidence) {
        Ok(reply) => reply,
        Err(error) => {
            return end_on(error, evidence.clone(), fail, "SET_WIRELESS_CONFIG").map(Err);
        }
    };
    if held(reply.status, located.status.access_point()) {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "another controller holds the entity ({})",
                status_name(reply.status)
            ),
            evidence.clone(),
        )));
    }
    let shows_set = reply
        .flags
        .is_some_and(|flags| flags.contains(WirelessConfigFlags::CLASS_A_ALLOWED));
    if !capable {
        let who = if located.status.access_point() {
            format!("an access point with a frame budget of {budget}")
        } else {
            "a station".to_owned()
        };
        if reply.status != AemStatus::BAD_ARGUMENTS {
            problems.push(format!(
                "answers CLASS_A_ALLOWED with {}, not BAD_ARGUMENTS, on {who}",
                status_name(reply.status)
            ));
        }
        if (reply.status == AemStatus::SUCCESS || shows_set)
            && let Err(AtdeccError::Harness(error)) =
                set_class_a(atdecc, query, harness, interface, false, evidence)
        {
            return Err(error);
        }
        return Ok(Ok(problems));
    }
    if reply.status != AemStatus::SUCCESS {
        problems.push(format!(
            "refuses CLASS_A_ALLOWED with {}, though its frame budget of {budget} means it \
             delivers at least 12000 frames a second",
            status_name(reply.status)
        ));
        return Ok(Ok(problems));
    }
    if !shows_set {
        problems.push(
            "its response to CLASS_A_ALLOWED set does not carry the flag, the configuration after \
             the command"
                .to_owned(),
        );
    }
    let cleared = match set_class_a(atdecc, query, harness, interface, false, evidence) {
        Ok(reply) => reply,
        Err(error) => {
            return end_on(error, evidence.clone(), fail, "SET_WIRELESS_CONFIG").map(Err);
        }
    };
    if cleared.status != AemStatus::SUCCESS {
        problems.push(format!(
            "refuses to clear CLASS_A_ALLOWED with {}",
            status_name(cleared.status)
        ));
    } else if cleared
        .flags
        .is_none_or(|flags| flags.contains(WirelessConfigFlags::CLASS_A_ALLOWED))
    {
        problems
            .push("its response to CLASS_A_ALLOWED clear does not show the flag clear".to_owned());
    }
    Ok(Ok(problems))
}

/// The reserved bit and octet of WL-53.1: each must be refused.
fn reserved_answers(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    located: &Located,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<String>, Outcome>, HarnessError> {
    let current = unchanged_config(&located.status);
    let mut problems = Vec::new();
    for (what, config) in [
        ("config_flags bit 1", [current | 0x02, 0, 0, 0]),
        ("the second reserved octet", [current, 0, 0x01, 0]),
    ] {
        let reply = match query.set_config_octets(atdecc, harness, 0, located.interface, config) {
            Ok(reply) => reply,
            Err(error) => {
                return end_on(error, evidence.clone(), fail, "SET_WIRELESS_CONFIG").map(Err);
            }
        };
        evidence.push(note(
            harness.now(),
            format!(
                "SET_WIRELESS_CONFIG with {what} set: {}",
                status_name(reply.status)
            ),
        ));
        if reply.status != AemStatus::BAD_ARGUMENTS {
            problems.push(format!(
                "answers SET_WIRELESS_CONFIG with {what} set with {}, not BAD_ARGUMENTS",
                status_name(reply.status)
            ));
        }
    }
    Ok(Ok(problems))
}

/// LOCK_ENTITY, or its UNLOCK, of the whole entity: the status of the
/// answer, if one came.
fn lock(
    controller: &mut Atdecc,
    harness: &mut dyn Harness,
    unlock: bool,
) -> Result<Option<AemStatus>, HarnessError> {
    match controller.lock_entity(harness, 0, DescriptorType::ENTITY, 0, unlock) {
        Ok(answer) => Ok(Some(answer.status)),
        Err(AtdeccError::Harness(error)) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Whether a status says that another controller holds the entity: only
/// an access point's can be acquired (AVB Core Profile §5.2).
fn held(status: AemStatus, access_point: bool) -> bool {
    status == AemStatus::ENTITY_LOCKED || (access_point && status == AemStatus::ENTITY_ACQUIRED)
}

/// The lock part of WL-53.1: the problems, or a note when the entity
/// takes no lock.
fn lock_answers(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    located: &Located,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<String>, Outcome>, HarnessError> {
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return end_on(error, evidence.clone(), inconclusive, "the entity").map(Err),
    };
    let mut second =
        Atdecc::new(harness).with_controller(::atdecc::EntityId(atdecc.controller_id().0 ^ 0x0100));
    second.assume_entity(0, entity);
    let other = second.controller_id();
    let locked = lock(&mut second, harness, false)?;
    evidence.push(note(
        harness.now(),
        format!(
            "LOCK_ENTITY from a second controller, {other}: {}",
            locked.map_or_else(|| "no answer".to_owned(), status_name)
        ),
    ));
    if locked != Some(AemStatus::SUCCESS) {
        evidence.push(note(
            harness.now(),
            "the entity takes no lock, so ENTITY_LOCKED is not checked",
        ));
        return Ok(Ok(Vec::new()));
    }
    let config = [unchanged_config(&located.status), 0, 0, 0];
    let reply = query.set_config_octets(atdecc, harness, 0, located.interface, config);
    let unlocked = lock(&mut second, harness, true)?;
    evidence.push(note(
        harness.now(),
        format!(
            "LOCK_ENTITY unlock: {}",
            unlocked.map_or_else(|| "no answer".to_owned(), status_name)
        ),
    ));
    let reply = match reply {
        Ok(reply) => reply,
        Err(error) => return end_on(error, evidence.clone(), fail, "SET_WIRELESS_CONFIG").map(Err),
    };
    evidence.push(note(
        harness.now(),
        format!(
            "SET_WIRELESS_CONFIG while locked by the second controller: {}",
            status_name(reply.status)
        ),
    ));
    if reply.status == AemStatus::ENTITY_LOCKED {
        return Ok(Ok(Vec::new()));
    }
    Ok(Ok(vec![format!(
        "answers SET_WIRELESS_CONFIG with {} while another controller has locked the entity, \
         not ENTITY_LOCKED",
        status_name(reply.status)
    )]))
}

fn config_answers(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let mut problems = Vec::new();
    let parts: [ConfigPart; 3] = [class_a_answers, reserved_answers, lock_answers];
    for part in parts {
        match part(&mut atdecc, &mut query, harness, &located, &mut evidence)? {
            Ok(found) => problems.extend(found),
            Err(outcome) => return Ok(outcome),
        }
    }
    if let Some(outcome) = fail_on(&problems, evidence.clone(), harness.now()) {
        return Ok(outcome);
    }
    let class_a = if located.status.access_point() && located.status.frame_budget >= CLASS_A_BUDGET
    {
        "CLASS_A_ALLOWED taken and cleared with the configuration after each"
    } else {
        "CLASS_A_ALLOWED refused with BAD_ARGUMENTS"
    };
    Ok(Outcome::pass(
        format!(
            "{class_a}; reserved bits refused with BAD_ARGUMENTS; and a lock held by another controller kept"
        ),
        evidence,
    ))
}

/// Waits after a restart until GET_WIRELESS_STATUS answers again after
/// going unanswered, or answers with an association_age below the age
/// `before` gives, an age read at a time, or until `back_by`: the status
/// then, if it came.
fn wait_for_restart(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    interface: u16,
    before: (Nanos, u32),
    back_by: Nanos,
) -> Result<Option<WirelessStatus>, HarnessError> {
    let (read_at, age) = before;
    let mut silent = false;
    loop {
        harness.wait_until((harness.now() + SECOND).min(back_by))?;
        match status_now(atdecc, query, harness, interface) {
            Ok(Some(status)) => {
                let continued = Nanos::from(age) + (harness.now() - read_at) / SECOND;
                if silent || Nanos::from(status.association_age) + 1 < continued {
                    return Ok(Some(status));
                }
            }
            Err(AtdeccError::Harness(error)) => return Err(error),
            _ => silent = true,
        }
        if harness.now() >= back_by {
            return Ok(None);
        }
    }
}

fn class_a_cleared_by_restart(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let interface = located.interface;
    let before = (harness.now(), located.status.association_age);
    match set_class_a(
        &mut atdecc,
        &mut query,
        harness,
        interface,
        true,
        &mut evidence,
    ) {
        Ok(reply) if reply.status == AemStatus::SUCCESS => {}
        Ok(reply) => {
            return Ok(Outcome::inconclusive(
                format!(
                    "the access point refused CLASS_A_ALLOWED with {}, so a restart cannot show \
                     it cleared (see WL-53.1)",
                    status_name(reply.status)
                ),
                evidence,
            ));
        }
        Err(error) => return end_on(error, evidence, inconclusive, "SET_WIRELESS_CONFIG"),
    }
    let restarting = match restart::restart_dut(&mut atdecc, harness, 0, pics.restart) {
        Ok(restarting) => restarting,
        Err(error) => return Ok(Outcome::inconclusive(error.to_string(), evidence)),
    };
    evidence.push(note(restarting.asked, restarting.how));
    let back = wait_for_restart(
        &mut atdecc,
        &mut query,
        harness,
        interface,
        before,
        restarting.back_by,
    )?;
    let Some(status) = back else {
        return Ok(Outcome::inconclusive(
            format!(
                "GET_WIRELESS_STATUS showed no restart, neither a pause in its answers nor a \
                 new association_age, within {}",
                restarting.limit()
            ),
            evidence,
        ));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "back after the restart: association_age {} s, flags 0x{:02x}",
            status.association_age, status.flags.0
        ),
    ));
    if status.flags.contains(WirelessFlags::CLASS_A_ALLOWED) {
        if let Err(AtdeccError::Harness(error)) = set_class_a(
            &mut atdecc,
            &mut query,
            harness,
            interface,
            false,
            &mut evidence,
        ) {
            return Err(error);
        }
        return Ok(Outcome::fail(
            "CLASS_A_ALLOWED is still set after a restart: it must not persist, so Class A is off \
             again after a restart",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        "CLASS_A_ALLOWED set before the restart, and clear after it",
        evidence,
    ))
}

fn set_config_implemented(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let config = [unchanged_config(&located.status), 0, 0, 0];
    let reply = match query.set_config_octets(&mut atdecc, harness, 0, located.interface, config) {
        Ok(reply) => reply,
        Err(error) => return end_on(error, evidence, fail, "SET_WIRELESS_CONFIG"),
    };
    let name = status_name(reply.status);
    evidence.push(note(
        harness.now(),
        format!("SET_WIRELESS_CONFIG changing nothing: {name}"),
    ));
    if held(reply.status, pics.has_role(Role::AccessPoint)) {
        return Ok(Outcome::inconclusive(
            format!("another controller holds the entity ({name})"),
            evidence,
        ));
    }
    let implements = pics.has_role(Role::AccessPoint) || pics.wireless.set_config;
    match (implements, reply.status) {
        (true, AemStatus::SUCCESS) => Ok(Outcome::pass(
            "SET_WIRELESS_CONFIG answered SUCCESS",
            evidence,
        )),
        (true, _) if pics.has_role(Role::AccessPoint) => Ok(Outcome::fail(
            format!(
                "the access point answers SET_WIRELESS_CONFIG with {name}, though it must implement it"
            ),
            evidence,
        )),
        (true, _) => Ok(Outcome::fail(
            format!(
                "answers SET_WIRELESS_CONFIG with {name}, though the PICS says it implements it (set_config)"
            ),
            evidence,
        )),
        (false, AemStatus::NOT_IMPLEMENTED) => Ok(Outcome::pass(
            "a station without SET_WIRELESS_CONFIG answers it NOT_IMPLEMENTED",
            evidence,
        )),
        (false, AemStatus::SUCCESS) => Ok(Outcome::inconclusive(
            "the station takes SET_WIRELESS_CONFIG, though its PICS says it does not implement it: set set_config",
            evidence,
        )),
        (false, _) => Ok(Outcome::fail(
            format!(
                "a station without SET_WIRELESS_CONFIG answers it with {name}, not NOT_IMPLEMENTED"
            ),
            evidence,
        )),
    }
}

fn frames_within_budget(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let mut readings = vec![(harness.now(), located.status)];
    while readings.len() < READS {
        harness.wait_until(harness.now() + POLL_INTERVAL)?;
        match status_now(&mut atdecc, &mut query, harness, located.interface) {
            Ok(Some(status)) => readings.push((harness.now(), status)),
            Ok(None) => {
                return Ok(Outcome::inconclusive(
                    "GET_WIRELESS_STATUS has no status",
                    evidence,
                ));
            }
            Err(error) => return end_on(error, evidence, inconclusive, "GET_WIRELESS_STATUS"),
        }
    }
    for (time, status) in &readings {
        evidence.push(note(
            *time,
            format!(
                "frame budget {}, frames committed {}, {} stations, {} listeners unserved",
                status.frame_budget,
                status.frames_committed,
                status.station_count,
                status.listeners_unserved
            ),
        ));
        if status.frame_budget == 0 {
            return Ok(Outcome::fail(
                "the access point reports a frame budget of 0, so it does not admit by frames",
                evidence,
            ));
        }
        if status.frames_committed > status.frame_budget {
            return Ok(Outcome::fail(
                format!(
                    "commits {} frames a second on its wireless port, over its frame budget of {}",
                    status.frames_committed, status.frame_budget
                ),
                evidence,
            ));
        }
    }
    let (_, last) = readings[readings.len() - 1];
    Ok(Outcome::pass(
        format!(
            "committed at most {} frames a second within its frame budget of {}, in {} reads",
            readings
                .iter()
                .map(|(_, status)| status.frames_committed)
                .max()
                .unwrap_or(0),
            last.frame_budget,
            readings.len()
        ),
        evidence,
    ))
}

/// A Mode B station's wireless interface: the one its PICS names, taking
/// its word for the mode if the status cannot be read, or the one found.
fn mode_b_interface(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    pics: &Pics,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<u16, Outcome>, HarnessError> {
    let Some(interface) = pics.wireless.interface else {
        let located = match locate(atdecc, query, harness, pics, evidence)? {
            Ok(located) => located,
            Err(outcome) => return Ok(Err(outcome)),
        };
        if located.status.time_mode != TimeMode::MODE_B {
            return Ok(Err(Outcome::inconclusive(
                format!(
                    "the station reports {}, not Mode B",
                    mode_name(located.status.time_mode)
                ),
                evidence.clone(),
            )));
        }
        return Ok(Ok(located.interface));
    };
    if let Err(outcome) = find_entity(atdecc, harness, pics, evidence)? {
        return Ok(Err(outcome));
    }
    match query.status(atdecc, harness, 0, interface) {
        Ok(StatusReply {
            wireless: Some(status),
            ..
        }) if status.time_mode != TimeMode::MODE_B => {
            return Ok(Err(Outcome::inconclusive(
                format!(
                    "the station reports {}, not Mode B",
                    mode_name(status.time_mode)
                ),
                evidence.clone(),
            )));
        }
        Ok(reply) => evidence.push(note(
            harness.now(),
            format!(
                "GET_WIRELESS_STATUS of AVB_INTERFACE {interface}: {}; Mode B as the PICS says",
                status_name(reply.status)
            ),
        )),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => evidence.push(note(
            harness.now(),
            format!("GET_WIRELESS_STATUS: {error}; Mode B as the PICS says"),
        )),
    }
    Ok(Ok(interface))
}

fn mode_b_not_as_capable(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let interface = match mode_b_interface(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(interface) => interface,
        Err(outcome) => return Ok(outcome),
    };
    for read in 0..READS {
        if read > 0 {
            harness.wait_until(harness.now() + POLL_INTERVAL)?;
        }
        let info = match atdecc.avb_info_of(harness, 0, interface) {
            Ok(info) => info,
            Err(error) => {
                return end_on(
                    error,
                    evidence,
                    fail,
                    "the station does not report its Mode B port in GET_AVB_INFO",
                );
            }
        };
        let as_capable = info.as_capable();
        evidence.push(note(
            harness.now(),
            format!(
                "GET_AVB_INFO of AVB_INTERFACE {interface}: asCapable {}",
                if as_capable { "TRUE" } else { "FALSE" }
            ),
        ));
        if as_capable {
            return Ok(Outcome::fail(
                format!("reports its Mode B Wi-Fi port, AVB_INTERFACE {interface}, asCapable TRUE"),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "asCapable FALSE on its Mode B Wi-Fi port, AVB_INTERFACE {interface}, in {READS} reads over {} s",
            (READS as Nanos - 1) * POLL_INTERVAL / SECOND
        ),
        evidence,
    ))
}

fn round_trip_sane(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let interface = match mode_b_interface(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(interface) => interface,
        Err(outcome) => return Ok(outcome),
    };
    let mut valid = 0;
    let mut delays = Vec::new();
    for read in 0..READS {
        if read > 0 {
            harness.wait_until(harness.now() + POLL_INTERVAL)?;
        }
        let status = match status_now(&mut atdecc, &mut query, harness, interface) {
            Ok(Some(status)) => status,
            Ok(None) => {
                return Ok(Outcome::inconclusive(
                    "GET_WIRELESS_STATUS has no status",
                    evidence,
                ));
            }
            Err(error) => return end_on(error, evidence, inconclusive, "GET_WIRELESS_STATUS"),
        };
        let info = match atdecc.avb_info_of(harness, 0, interface) {
            Ok(info) => info,
            Err(error) => {
                return end_on(
                    error,
                    evidence,
                    inconclusive,
                    "GET_AVB_INFO of the wireless port",
                );
            }
        };
        let rtt_valid = status.flags.contains(WirelessFlags::RTT_VALID);
        let delay = signed_delay(info.propagation_delay);
        evidence.push(note(
            harness.now(),
            format!(
                "RTT_VALID {}, ftm_rtt {} ns; propagation delay {delay} ns",
                if rtt_valid { "set" } else { "clear" },
                status.ftm_rtt
            ),
        ));
        if rtt_valid && status.ftm_rtt <= 0 {
            return Ok(Outcome::fail(
                format!(
                    "reports an FTM round trip of {} ns as valid: a station filters on the signed \
                     round trip being above 0",
                    status.ftm_rtt
                ),
                evidence,
            ));
        }
        if !(0..=LONGEST_LINK_DELAY).contains(&delay) {
            return Ok(Outcome::fail(
                format!(
                    "reports a propagation delay of {delay} ns on its Wi-Fi port, which no valid \
                     FTM round trip of at most 2 us gives"
                ),
                evidence,
            ));
        }
        if rtt_valid {
            valid += 1;
            delays.push(delay);
        }
    }
    if valid == 0 {
        return Ok(Outcome::inconclusive(
            "the station reports no valid FTM round trip (RTT_VALID clear in each read)",
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "a positive FTM round trip in each of {valid} reads with RTT_VALID set, and a \
             propagation delay of {} to {} ns",
            delays.iter().min().copied().unwrap_or(0),
            delays.iter().max().copied().unwrap_or(0)
        ),
        evidence,
    ))
}

/// The Burst Duration and Min Delta FTM of IEEE 802.1AS-2020 Table 12-3
/// for log -5, which the profile recommends (§2.3).
const LOG_MINUS_5_GRANT: (u8, u8) = (8, 25);

fn ftm_grant_agrees(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
        Ok(located) => located,
        Err(outcome) => return Ok(outcome),
    };
    let status = located.status;
    if status.time_mode != TimeMode::MODE_A_FTM {
        return Ok(Outcome::inconclusive(
            format!(
                "the station reports {}, not Mode A over FTM",
                mode_name(status.time_mode)
            ),
            evidence,
        ));
    }
    let info = match atdecc.avb_info_of(harness, 0, located.interface) {
        Ok(info) => info,
        Err(error) => {
            return end_on(
                error,
                evidence,
                inconclusive,
                "GET_AVB_INFO of the wireless port",
            );
        }
    };
    let as_capable = info.as_capable();
    let frames = status.ftm_burst_frames;
    let grant = (status.ftm_burst_duration, status.ftm_min_delta);
    evidence.push(note(
        harness.now(),
        format!(
            "FTM grant: {frames} frames per burst, burst duration code {}, min delta {} (100 µs units); asCapable {}, as_capable_reason {}",
            grant.0,
            grant.1,
            if as_capable { "TRUE" } else { "FALSE" },
            status.as_capable_reason.0
        ),
    ));
    match frames {
        0 => Ok(Outcome::inconclusive(
            "the station reports no FTM session",
            evidence,
        )),
        2 | 3 => {
            let sizing = if grant == LOG_MINUS_5_GRANT {
                "the log -5 sizing the profile recommends"
            } else {
                "IEEE 802.1AS-2020 §12.6's frame count"
            };
            Ok(Outcome::pass(
                format!("granted bursts of {frames} frames, {sizing}; asCapable may follow"),
                evidence,
            ))
        }
        0xff if !as_capable && status.as_capable_reason == AsCapableReason::BURST_FRAMES => {
            Ok(Outcome::fail(
                "asCapable FALSE for the size of its FTM bursts, but the grant is not reported (0xFF)",
                evidence,
            ))
        }
        0xff => Ok(Outcome::inconclusive(
            "the station does not report its FTM grant; its requests can be read from a capture (WL-04.2)",
            evidence,
        )),
        _ if as_capable => Ok(Outcome::fail(
            format!(
                "granted interim bursts of {frames} frames, and reports its port asCapable TRUE"
            ),
            evidence,
        )),
        _ => Ok(Outcome::pass(
            format!(
                "interim bursts of {frames} frames reported, with asCapable FALSE and \
                 as_capable_reason {}",
                status.as_capable_reason.0
            ),
            evidence,
        )),
    }
}

/// The ACMP sequence IDs WL-48.1 uses, apart from the AEM commands'.
const BIND_SEQUENCE: u16 = 0x4801;

/// Binds the station listener's first input to the tester's stream, the
/// talker answering with CLASS_B as `class_b` says, and reads the class
/// GET_STREAM_INFO gives the input: CLASS_B set or not, or the outcome
/// that ends the test.
fn class_reserved(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    class_b: bool,
    sequence: u16,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<bool, Outcome>, HarnessError> {
    let class = if class_b { "B" } else { "A" };
    let binding = match bind_listener(atdecc, harness, 0, 0, class_b, sequence) {
        Ok(binding) => binding,
        Err(error) => return end_on(error, evidence.clone(), inconclusive, "CONNECT_RX").map(Err),
    };
    let Some(probe) = binding.probe else {
        return Ok(Err(Outcome::inconclusive(
            "the listener sent the tester's talker no CONNECT_TX after CONNECT_RX, so the talker \
             could not answer it",
            evidence.clone(),
        )));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "the listener's CONNECT_TX: CLASS_B {}; answered SUCCESS in Class {class}",
            if probe.flags.contains(AcmpFlags::CLASS_B) {
                "set"
            } else {
                "clear"
            }
        ),
    ));
    if binding
        .response
        .is_none_or(|response| !response.status.is_success())
    {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "the listener did not answer CONNECT_RX with SUCCESS ({})",
                binding.response.map_or_else(
                    || "no answer".to_owned(),
                    |response| format!("{:?}", response.status)
                )
            ),
            evidence.clone(),
        )));
    }
    let info = match atdecc.stream_info(harness, 0, DescriptorType::STREAM_INPUT, 0) {
        Ok(info) => info,
        Err(error) => {
            return end_on(error, evidence.clone(), inconclusive, "GET_STREAM_INFO").map(Err);
        }
    };
    let reserved_b = info.flags.contains(StreamInfoFlags::CLASS_B);
    evidence.push(note(
        harness.now(),
        format!(
            "GET_STREAM_INFO of STREAM_INPUT 0: Class {}",
            if reserved_b { "B" } else { "A" }
        ),
    ));
    if let Err(AtdeccError::Harness(error)) =
        unbind_listener(atdecc, harness, 0, 0, sequence.wrapping_add(1))
    {
        return Err(error);
    }
    Ok(Ok(reserved_b))
}

fn listener_takes_talker_class(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut evidence = Vec::new();
    if let Err(outcome) = find_entity(&mut atdecc, harness, pics, &mut evidence)? {
        return Ok(outcome);
    }
    for (class_b, sequence) in [(false, BIND_SEQUENCE), (true, BIND_SEQUENCE + 2)] {
        let reserved_b =
            match class_reserved(&mut atdecc, harness, class_b, sequence, &mut evidence)? {
                Ok(reserved_b) => reserved_b,
                Err(outcome) => return Ok(outcome),
            };
        if reserved_b != class_b {
            let (answered, reserved) = if class_b { ("B", "A") } else { ("A", "B") };
            return Ok(Outcome::fail(
                format!(
                    "the talker answered CONNECT_TX in Class {answered}, and the listener \
                     reserved the stream in Class {reserved}"
                ),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        "reserved the stream in Class A, then in Class B, as the talker's CONNECT_TX response \
         said each time",
        evidence,
    ))
}

/// The capture checks of `requirement`, by ID: the checks the engine runs
/// on a monitor-mode capture (`wireless_air`), which `coverage` can show
/// beside the tests.
pub fn capture_checks(requirement: &str) -> Vec<&'static str> {
    AIR_CHECKS
        .iter()
        .filter(|check| check.requirement == requirement)
        .map(|check| check.id)
        .collect()
}

/// Whether a restart test needs the operator: when the PICS says the
/// operator restarts the DUT.
pub fn needs_operator(test: &str, pics: &Pics) -> bool {
    pics.restart == Restart::Operator && RESTART_TESTS.contains(&test)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_requirement_has_a_test_a_capture_check_or_a_reason() {
        let profiles = tslan_cert_catalog::builtin().unwrap();
        let profile = profiles
            .iter()
            .find(|profile| profile.key == "avb_wireless")
            .unwrap();
        for requirement in &profile.requirements {
            let id = requirement.id.as_str();
            let tested = TESTS.iter().any(|case| case.requirement == id);
            let captured = !capture_checks(id).is_empty();
            let untested = UNTESTED.iter().any(|entry| entry.requirement == id);
            assert!(tested || captured || untested, "{id} is not covered");
            assert!(
                !(untested && (tested || captured)),
                "{id} is checked, and has an UNTESTED entry too"
            );
        }
    }

    #[test]
    fn capture_checks_name_requirements_of_the_profile() {
        let profiles = tslan_cert_catalog::builtin().unwrap();
        let profile = profiles
            .iter()
            .find(|profile| profile.key == "avb_wireless")
            .unwrap();
        for check in AIR_CHECKS {
            assert!(
                profile.requirement(check.requirement).is_some(),
                "{} checks {}, which the profile does not have",
                check.id,
                check.requirement
            );
            assert!(check.id.starts_with(&format!("{}.", check.requirement)));
            assert!(
                TESTS.iter().all(|case| case.id != check.id),
                "{} is a test ID too",
                check.id
            );
        }
    }

    #[test]
    fn test_titles_are_short() {
        for case in &TESTS {
            assert!(case.title.len() < 42, "{}: {}", case.id, case.title);
        }
    }

    #[test]
    fn the_restart_test_needs_the_operator_only_when_the_pics_says() {
        let mut pics = Pics::default();
        assert!(!needs_operator("WL-54.1", &pics));
        pics.restart = Restart::Operator;
        assert!(needs_operator("WL-54.1", &pics));
        assert!(!needs_operator("WL-53.1", &pics));
    }

    #[test]
    fn only_an_access_point_is_held_by_acquisition() {
        assert!(held(AemStatus::ENTITY_ACQUIRED, true));
        assert!(!held(AemStatus::ENTITY_ACQUIRED, false));
        assert!(held(AemStatus::ENTITY_LOCKED, true) && held(AemStatus::ENTITY_LOCKED, false));
    }
}
