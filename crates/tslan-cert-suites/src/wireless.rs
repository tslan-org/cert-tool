//! AVB Wireless Profile 1.1: what an access point or a station shows from
//! the tester's wired port, through its ATDECC entity (§5): the status
//! query, CLASS_A_ALLOWED and the frame budget (§4), asCapable of a Mode B
//! port (§2.4) and the FTM grant of a Mode A one (§2.3).
//!
//! What happens on the air is checked from a monitor-mode capture, by the
//! engine's `wireless_air` checks, not by the tests here.

use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::pics::WirelessMode;
use tslan_cert_engine::wireless::{
    AemStatus, AsCapableReason, DEFINED_FLAGS, StatusReply, TimeMode, WirelessConfigFlags,
    WirelessFlags, WirelessQuery, WirelessStatus, avb_info_of, deregister_unsolicited,
    register_unsolicited, status_name, wait_unsolicited,
};
use tslan_cert_engine::wireless_air::AIR_CHECKS;
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, Nanos, Outcome, SECOND, Verdict, milliseconds,
};

use crate::{Observes, Pics, Role, TestCase, Untested, UntestedRequirement};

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
            "needs listener stations declaring Ready on the air beyond the access point's budget, \
             and MSRP on its wired port to see AskingFailed; this version has neither stations \
             to drive nor an MSRP participant",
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
];

/// The AVB Wireless tests run from the wired port.
pub static TESTS: [TestCase; 5] = [
    TestCase {
        id: "WL-34.1",
        requirement: "WL-34",
        title: "Status query answered, sent on change",
        purpose: "Asks each AVB_INTERFACE for GET_WIRELESS_STATUS until the wireless one answers \
            SUCCESS, and checks the answer: its interface, the role in its flags, no undefined \
            flag, the fields that only a station or only an access point has, its station list, \
            and NO_SUCH_DESCRIPTOR for an interface the entity does not have. On an access point \
            that can carry Class A, it then registers for unsolicited notifications, changes \
            CLASS_A_ALLOWED and changes it back, and checks that an unsolicited response with \
            the new flags comes within 1 s of each change.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: wireless_entities,
        ports: 1,
        run: status_answered,
    },
    TestCase {
        id: "WL-31.1",
        requirement: "WL-31",
        title: "Class A allowed only when capable",
        purpose: "Checks that CLASS_A_ALLOWED is clear at the start, then sets it with \
            SET_WIRELESS_CONFIG: an access point whose frame budget shows at least 12000 frames \
            a second takes it, reports it and clears it again; one below refuses it with \
            BAD_ARGUMENTS.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: access_points_with_entity,
        ports: 1,
        run: class_a_allowed,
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

/// A test for stations in Mode B.
fn mode_b_stations(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Station) {
        return Some("the DUT is not an AVB Wireless station");
    }
    (pics.wireless.mode != WirelessMode::ModeB).then_some("the station does not use Mode B")
}

/// A test for stations in Mode A over FTM.
fn ftm_stations(pics: &Pics) -> Option<&'static str> {
    if !pics.has_role(Role::Station) {
        return Some("the DUT is not an AVB Wireless station");
    }
    (pics.wireless.mode != WirelessMode::ModeAFtm)
        .then_some("the station does not use Mode A over FTM")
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

/// The DUT's entity and its wireless interface, with GET_WIRELESS_STATUS
/// of that interface, as a test starts.
struct Located {
    interface: u16,
    status: WirelessStatus,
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
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => {
            return end_on(
                error,
                evidence.clone(),
                inconclusive,
                "the DUT's entity cannot be found",
            )
            .map(Err);
        }
    };
    evidence.push(note(
        harness.now(),
        format!("reads the DUT's state from {entity}"),
    ));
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
    Ok(Ok(Located { interface, status }))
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
        flags.0 & !DEFINED_FLAGS == 0,
        format!("sets undefined flags (0x{:02x})", flags.0 & !DEFINED_FLAGS),
    );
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

fn status_answered(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => {
            return end_on(
                error,
                evidence,
                inconclusive,
                "the DUT's entity cannot be found",
            );
        }
    };
    evidence.push(note(
        harness.now(),
        format!("reads the DUT's state from {entity}"),
    ));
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
    let access_point = pics.has_role(Role::AccessPoint);
    let mut problems = status_problems(&status, &reply, access_point);
    if status.interface != interface {
        problems.push(format!(
            "the answer for AVB_INTERFACE {interface} names AVB_INTERFACE {}",
            status.interface
        ));
    }
    match query.status(&mut atdecc, harness, 0, u16::MAX) {
        Ok(unknown) if unknown.status == AemStatus::NO_SUCH_DESCRIPTOR => {}
        Ok(unknown) => problems.push(format!(
            "answers {} for AVB_INTERFACE {}, which it does not have, not NO_SUCH_DESCRIPTOR",
            status_name(unknown.status),
            u16::MAX
        )),
        Err(error) => {
            return end_on(
                error,
                evidence,
                fail,
                "GET_WIRELESS_STATUS of an interface it does not have",
            );
        }
    }
    if let Some(first) = problems.first().cloned() {
        for problem in &problems {
            evidence.push(note(harness.now(), problem.clone()));
        }
        return Ok(Outcome::fail(first, evidence));
    }
    let answered = format!(
        "answered for AVB_INTERFACE {interface} ({}), and NO_SUCH_DESCRIPTOR past its interfaces",
        describe(&status)
    );
    if class_a_access_points(pics).is_some() {
        evidence.push(note(
            harness.now(),
            "unsolicited responses not checked: tslan-cert can change the status only of an access point that can carry Class A",
        ));
        return Ok(Outcome::pass(answered, evidence));
    }
    let located = Located { interface, status };
    match unsolicited_part(&mut atdecc, &mut query, harness, &located, &mut evidence)? {
        Ok(unsolicited) => Ok(Outcome::pass(
            format!("{answered}; {unsolicited}"),
            evidence,
        )),
        Err(outcome) => Ok(outcome),
    }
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
/// time waiting for the unsolicited response that must follow: the pass
/// summary's words, or the outcome when it does not hold.
fn unsolicited_part(
    atdecc: &mut Atdecc,
    query: &mut WirelessQuery,
    harness: &mut dyn Harness,
    located: &Located,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<String, Outcome>, HarnessError> {
    if let Err(error) = register_unsolicited(atdecc, harness, 0) {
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
        "registered for unsolicited notifications",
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
                    "the access point refused CLASS_A_ALLOWED {state} with {}, so tslan-cert cannot change its status (see WL-31.1)",
                    status_name(reply.status)
                ),
                evidence.clone(),
            )));
        }
        evidence.push(note(changed_at, format!("CLASS_A_ALLOWED made {state}")));
        let deadline = asked_at + UNSOLICITED_WAIT;
        let unsolicited = match wait_unsolicited(atdecc, harness, 0, deadline) {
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
    if let Err(error) = deregister_unsolicited(atdecc, harness, 0) {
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

fn class_a_allowed(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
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
    let budget = located.status.frame_budget;
    let capable = budget >= CLASS_A_BUDGET;
    evidence.push(note(
        harness.now(),
        format!(
            "CLASS_A_ALLOWED clear; frame budget {budget} frames a second, so it delivers {} 12000",
            if capable { "at least" } else { "under" }
        ),
    ));
    let reply = match query.set_config(
        &mut atdecc,
        harness,
        0,
        located.interface,
        WirelessConfigFlags::CLASS_A_ALLOWED,
    ) {
        Ok(reply) => reply,
        Err(error) => return end_on(error, evidence, fail, "SET_WIRELESS_CONFIG"),
    };
    evidence.push(note(
        harness.now(),
        format!(
            "SET_WIRELESS_CONFIG CLASS_A_ALLOWED: {}",
            status_name(reply.status)
        ),
    ));
    if matches!(
        reply.status,
        AemStatus::ENTITY_ACQUIRED | AemStatus::ENTITY_LOCKED
    ) {
        return Ok(Outcome::inconclusive(
            format!(
                "another controller holds the entity ({})",
                status_name(reply.status)
            ),
            evidence,
        ));
    }
    if !capable {
        if reply.status == AemStatus::SUCCESS {
            let restored = query.set_config(
                &mut atdecc,
                harness,
                0,
                located.interface,
                WirelessConfigFlags::empty(),
            );
            if let Err(AtdeccError::Harness(error)) = restored {
                return Err(error);
            }
            return Ok(Outcome::fail(
                format!(
                    "took CLASS_A_ALLOWED with a frame budget of {budget}, so delivering under 12000 frames a second"
                ),
                evidence,
            ));
        }
        if reply.status != AemStatus::BAD_ARGUMENTS {
            return Ok(Outcome::fail(
                format!(
                    "answered CLASS_A_ALLOWED with {}, not BAD_ARGUMENTS, with a frame budget of {budget}",
                    status_name(reply.status)
                ),
                evidence,
            ));
        }
        return Ok(Outcome::pass(
            format!(
                "CLASS_A_ALLOWED clear at the start, and refused with BAD_ARGUMENTS on a frame budget of {budget}"
            ),
            evidence,
        ));
    }
    if reply.status != AemStatus::SUCCESS {
        return Ok(Outcome::fail(
            format!(
                "refused CLASS_A_ALLOWED with {}, though its frame budget of {budget} means it delivers at least 12000 frames a second",
                status_name(reply.status)
            ),
            evidence,
        ));
    }
    for allowed in [true, false] {
        if !allowed {
            match query.set_config(
                &mut atdecc,
                harness,
                0,
                located.interface,
                WirelessConfigFlags::empty(),
            ) {
                Ok(cleared) if cleared.status == AemStatus::SUCCESS => {}
                Ok(cleared) => {
                    return Ok(Outcome::fail(
                        format!(
                            "refused to clear CLASS_A_ALLOWED with {}",
                            status_name(cleared.status)
                        ),
                        evidence,
                    ));
                }
                Err(error) => return end_on(error, evidence, fail, "SET_WIRELESS_CONFIG"),
            }
        }
        let status = match status_now(&mut atdecc, &mut query, harness, located.interface) {
            Ok(Some(status)) => status,
            Ok(None) => {
                return Ok(Outcome::inconclusive(
                    "GET_WIRELESS_STATUS has no status after the change",
                    evidence,
                ));
            }
            Err(error) => return end_on(error, evidence, inconclusive, "GET_WIRELESS_STATUS"),
        };
        let state = if allowed { "set" } else { "clear" };
        evidence.push(note(
            harness.now(),
            format!("after making it {state}: flags 0x{:02x}", status.flags.0),
        ));
        if !shows_class_a(&status, allowed) {
            return Ok(Outcome::fail(
                format!("CLASS_A_ALLOWED made {state}, but GET_WIRELESS_STATUS does not show it"),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        format!(
            "CLASS_A_ALLOWED clear at the start, taken on a frame budget of {budget}, reported, and cleared again"
        ),
        evidence,
    ))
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

fn mode_b_not_as_capable(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let mut atdecc = Atdecc::new(harness);
    let mut query = WirelessQuery::new();
    let mut evidence = Vec::new();
    let interface = match pics.wireless.interface {
        Some(interface) => {
            let entity = match atdecc.entity(harness, 0) {
                Ok(entity) => entity,
                Err(error) => {
                    return end_on(
                        error,
                        evidence,
                        inconclusive,
                        "the DUT's entity cannot be found",
                    );
                }
            };
            evidence.push(note(
                harness.now(),
                format!("reads the DUT's state from {entity}"),
            ));
            match query.status(&mut atdecc, harness, 0, interface) {
                Ok(StatusReply {
                    wireless: Some(status),
                    ..
                }) if status.time_mode != TimeMode::MODE_B => {
                    return Ok(Outcome::inconclusive(
                        format!("the station reports {}, not Mode B", mode_name(status.time_mode)),
                        evidence,
                    ));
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
            interface
        }
        None => {
            let located = match locate(&mut atdecc, &mut query, harness, pics, &mut evidence)? {
                Ok(located) => located,
                Err(outcome) => return Ok(outcome),
            };
            if located.status.time_mode != TimeMode::MODE_B {
                return Ok(Outcome::inconclusive(
                    format!(
                        "the station reports {}, not Mode B",
                        mode_name(located.status.time_mode)
                    ),
                    evidence,
                ));
            }
            located.interface
        }
    };
    for read in 0..READS {
        if read > 0 {
            harness.wait_until(harness.now() + POLL_INTERVAL)?;
        }
        let info = match avb_info_of(&mut atdecc, harness, 0, interface) {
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
    let info = match avb_info_of(&mut atdecc, harness, 0, located.interface) {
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
        _ if status.as_capable_reason != AsCapableReason::BURST_FRAMES => Ok(Outcome::new(
            Verdict::Warn,
            format!(
                "interim bursts of {frames} frames with asCapable FALSE, but as_capable_reason {}, not 1 (burst frames)",
                status.as_capable_reason.0
            ),
            evidence,
        )),
        _ => Ok(Outcome::pass(
            format!(
                "interim bursts of {frames} frames reported, with asCapable FALSE for that reason"
            ),
            evidence,
        )),
    }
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
}
