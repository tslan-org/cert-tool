//! The tslan-cert tests, one module per tsLAN profile.
//!
//! A test's ID is its requirement's with a number, such as `CORE-04.1`,
//! and is never reused. Each test is written to one template: what it is
//! for, the requirement it checks, how it sees the result, and code that
//! runs against any [`Harness`], a network port or the simulation.

pub use tslan_cert_engine::pics::{Pics, Restart, Role, SrClass};
use tslan_cert_engine::{Evidence, Harness, HarnessError, Nanos, Outcome, Verdict};

pub mod avb_core;
pub mod controller_available;
pub mod entity_model;
pub mod gptp_working_clock;
pub mod lite;
pub mod robotics;
pub mod srp;
pub mod wireless;

pub mod audio;
pub mod bridge;
pub mod calling;
pub mod extended_h264;
pub mod extended_raw;
mod media_changes;
pub mod media_model;
pub mod raw_video;
pub mod tscf;
pub mod tscf_srp;
pub mod video;
pub mod video_extended;
pub mod video_formats;
pub mod video_listeners;
pub mod video_model;
pub mod voice;
pub mod voice_events;

/// Whether a test applies to the DUT a PICS describes: `None` when it
/// does, or the reason it does not, for a NOT APPLICABLE verdict.
pub type Applies = fn(&Pics) -> Option<&'static str>;

/// A test every device must pass, whatever it claims.
pub fn any_device(_pics: &Pics) -> Option<&'static str> {
    None
}

/// A test for talkers and listeners.
pub fn endpoints(pics: &Pics) -> Option<&'static str> {
    (!pics.is_endpoint()).then_some("the DUT is neither a talker nor a listener")
}

/// A test for talkers.
pub fn talkers(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::Talker)).then_some("the DUT is not a talker")
}

/// A test for listeners.
pub fn listeners(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::Listener)).then_some("the DUT is not a listener")
}

/// A test for bridges.
pub fn bridges(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::Bridge)).then_some("the DUT is not a bridge")
}

/// A test for devices that run the Working Clock, gPTP domain 1.
pub fn working_clock(pics: &Pics) -> Option<&'static str> {
    (!pics.working_clock).then_some("the DUT does not run the Working Clock")
}

/// How a test sees its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observes {
    /// From the frames the DUT sends alone.
    Wire,
    /// From the frames, and the DUT's own state read through GET_AVB_INFO
    /// or a test agent; without those the test is inconclusive.
    WireAndManagement,
    /// From the frames, and what the DUT's audio outputs play.
    WireAndOutputs,
}

impl Observes {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Wire => "the wire",
            Self::WireAndManagement => "the wire and the DUT's state",
            Self::WireAndOutputs => "the wire and the DUT's audio outputs",
        }
    }
}

/// What a test needs of the operator at the DUT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OperatorNeed {
    /// To answer each call from tslan-cert.
    AnswerCalls,
    /// To disconnect the drive of a zonal endpoint's joint, and connect it
    /// again.
    ConnectDrive,
    /// To say where tslan-cert's tones play from the DUT's audio outputs.
    ListenToOutputs,
    /// To place, end and decline calls on the DUT.
    PlaceCalls,
    /// To restart the DUT, which the PICS says only the operator can do.
    RestartDut,
    /// To set the DUT's AVB Lite media VLAN.
    SetMediaVlan,
    /// To cause voice events, make the DUT play its own sounds, and say
    /// what it plays and shows.
    VoiceActions,
    /// To say whether the DUT's display shows tslan-cert's test pattern.
    WatchPictures,
}

/// The tests that restart the DUT: with ATDECC REBOOT, or by asking the
/// operator to when the PICS says `restart = "operator"`.
pub const RESTART_TESTS: &[&str] = &[
    "CORE-17.1",
    "CORE-22.1",
    "CORE-47.1",
    "CORE-51.1",
    "LITE-14.1",
    "BA-19.1",
    "VA-11.1",
    "VA-26.1",
];

/// One test.
pub struct TestCase {
    /// Its ID, such as `CORE-04.1`.
    pub id: &'static str,
    /// The requirement it checks, such as `CORE-04`.
    pub requirement: &'static str,
    pub title: &'static str,
    /// What it does, in a sentence or two.
    pub purpose: &'static str,
    pub observes: Observes,
    /// About how long it runs on a cable.
    pub duration_seconds: u32,
    /// Whether it applies to the DUT, from its PICS.
    pub applies: Applies,
    /// How many tester ports it needs, cabled to as many DUT ports.
    pub ports: usize,
    pub run: fn(&mut dyn Harness, &Pics) -> Result<Outcome, HarnessError>,
}

/// How a requirement that has no test is covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Untested {
    /// Only the vendor can say: the PICS states it, and a run reports it
    /// DECLARED.
    Declared(&'static str),
    /// The tool cannot check it, for the reason given.
    NotTestable(&'static str),
}

impl Untested {
    /// How `coverage` shows it.
    pub fn describe(self) -> String {
        match self {
            Self::Declared(reason) => format!("DECLARED: {reason}"),
            Self::NotTestable(reason) => format!("NOT TESTABLE: {reason}"),
        }
    }
}

/// A requirement covered without a test, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UntestedRequirement {
    /// Its ID, such as `CORE-22`.
    pub requirement: &'static str,
    pub how: Untested,
}

/// A requirement that is another profile's whole set of requirements.
#[derive(Debug, Clone, Copy)]
pub struct IncludedProfile {
    /// Its ID, such as `EV-01`.
    pub requirement: &'static str,
    /// The other profile's key, such as `video_basic`.
    pub profile: &'static str,
    /// Whether the requirement applies to the DUT.
    pub when: Applies,
}

/// A test's outcome, with the time it started.
pub struct TestRun {
    pub started: Nanos,
    pub outcome: Outcome,
}

/// Runs one test. A test the PICS rules out is NOT APPLICABLE, and one
/// that needs more ports than the tester has is inconclusive. A harness
/// error ends it as inconclusive, with the reason: the tester failed, not
/// the DUT. A CONTROLLER_AVAILABLE the DUT asks of the tester's controllers
/// is answered and noted in the evidence, and the test does not see it.
pub fn run(case: &TestCase, harness: &mut dyn Harness, pics: &Pics) -> TestRun {
    let started = harness.now();
    if let Some(reason) = (case.applies)(pics) {
        return TestRun {
            started,
            outcome: Outcome::new(Verdict::NotApplicable, reason, Vec::new()),
        };
    }
    if harness.port_count() < case.ports {
        return TestRun {
            started,
            outcome: Outcome::inconclusive(
                format!(
                    "the test needs {} test ports, and this run has {}",
                    case.ports,
                    harness.port_count()
                ),
                Vec::new(),
            ),
        };
    }
    let mut harness = controller_available::AnsweringHarness::new(harness);
    let mut outcome = (case.run)(&mut harness, pics).unwrap_or_else(|error| {
        Outcome::inconclusive(
            format!("the run stopped: {error}"),
            vec![Evidence {
                time: harness.now(),
                note: error.to_string(),
            }],
        )
    });
    outcome.evidence.extend(harness.evidence());
    TestRun { started, outcome }
}

/// The requirement prefixes, in the order the catalog lists the profiles.
const PROFILE_ORDER: [&str; 11] = [
    "CORE", "BA", "EA", "BV", "EV", "LITE", "WL", "VA", "CALL", "ROBO", "TSCF",
];

/// Where a test goes in `all`: by profile, then requirement, then test,
/// so CORE-09.2 comes before CORE-10.1 whichever module holds it.
fn order(test_id: &str) -> (usize, u32, u32) {
    let (prefix, numbers) = test_id.split_once('-').unwrap_or((test_id, ""));
    let profile = PROFILE_ORDER
        .iter()
        .position(|known| *known == prefix)
        .unwrap_or(PROFILE_ORDER.len());
    let (requirement, test) = numbers.split_once('.').unwrap_or((numbers, "0"));
    (
        profile,
        requirement.parse().unwrap_or(u32::MAX),
        test.parse().unwrap_or(u32::MAX),
    )
}

/// Every test, in profile and requirement order. A profile's module adds
/// its `TESTS` here.
pub fn all() -> Vec<&'static TestCase> {
    let mut all: Vec<&'static TestCase> = Vec::new();
    all.extend(avb_core::TESTS.iter());
    all.extend(robotics::TESTS.iter());
    all.extend(tscf::TESTS.iter());
    all.extend(tscf_srp::TESTS.iter());
    all.extend(avb_core::DOMAIN0_TESTS.iter());
    all.extend(gptp_working_clock::TESTS.iter());
    all.extend(srp::TESTS.iter());
    all.extend(entity_model::TESTS.iter());
    all.extend(wireless::TESTS.iter());
    all.extend(audio::TESTS.iter());
    all.extend(video::TESTS.iter());
    all.extend(media_model::TESTS.iter());
    all.extend(video_formats::TESTS.iter());
    all.extend(raw_video::TESTS.iter());
    all.extend(video_listeners::TESTS.iter());
    all.extend(extended_raw::TESTS.iter());
    all.extend(extended_h264::TESTS.iter());
    all.extend(voice::TESTS.iter());
    all.extend(calling::TESTS.iter());
    all.extend(bridge::TESTS.iter());
    all.extend(lite::TESTS.iter());
    all.sort_by_key(|case| order(case.id));
    all
}

/// What a test needs of the operator, if anything, with `audio_inputs` outputs recorded.
pub fn operator_need(case: &TestCase, pics: &Pics, audio_inputs: u16) -> Option<OperatorNeed> {
    if calling::needs_operator(case.id, pics) {
        Some(OperatorNeed::AnswerCalls)
    } else if audio::needs_operator(case.id, audio_inputs) {
        Some(OperatorNeed::ListenToOutputs)
    } else if video_listeners::OPERATOR_TESTS.contains(&case.id) {
        Some(OperatorNeed::WatchPictures)
    } else if voice::needs_operator(case.id, pics) {
        Some(OperatorNeed::VoiceActions)
    } else if pics.restart == Restart::Operator && RESTART_TESTS.contains(&case.id) {
        Some(OperatorNeed::RestartDut)
    } else if wireless::needs_operator(case.id, pics) {
        wireless::RESTART_NEED
    } else if calling::needs_action(case.id) {
        Some(OperatorNeed::PlaceCalls)
    } else if lite::OPERATOR_TESTS.contains(&case.id) {
        Some(OperatorNeed::SetMediaVlan)
    } else if robotics::needs_operator(case.id, pics) {
        Some(OperatorNeed::ConnectDrive)
    } else {
        None
    }
}

/// Every requirement covered without a test. A profile's module adds its
/// `UNTESTED` here.
pub fn untested() -> Vec<&'static UntestedRequirement> {
    let mut untested: Vec<&'static UntestedRequirement> = Vec::new();
    untested.extend(avb_core::UNTESTED.iter());
    untested.extend(robotics::UNTESTED.iter());
    untested.extend(tscf::UNTESTED.iter());
    untested.extend(gptp_working_clock::UNTESTED.iter());
    untested.extend(srp::UNTESTED.iter());
    untested.extend(wireless::UNTESTED.iter());
    untested.extend(audio::UNTESTED.iter());
    untested.extend(video::UNTESTED.iter());
    untested.extend(video_extended::UNTESTED.iter());
    untested.extend(voice::UNTESTED.iter());
    untested.extend(calling::UNTESTED.iter());
    untested.extend(bridge::UNTESTED.iter());
    untested.extend(lite::UNTESTED.iter());
    untested
}

/// How the requirement with this ID is covered without a test, if it is.
pub fn untested_requirement(id: &str) -> Option<Untested> {
    untested()
        .into_iter()
        .find(|entry| entry.requirement == id)
        .map(|entry| entry.how)
}

/// Every requirement that is another profile's whole set. A profile's
/// module adds its `INCLUDED` here.
pub fn included() -> Vec<&'static IncludedProfile> {
    video_extended::INCLUDED.iter().collect()
}

/// The test with this ID.
pub fn find(id: &str) -> Option<&'static TestCase> {
    all()
        .into_iter()
        .find(|case| case.id.eq_ignore_ascii_case(id))
}
