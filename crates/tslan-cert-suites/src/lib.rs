//! The tslan-cert tests, one module per tsLAN profile.
//!
//! A test's ID is its requirement's with a number, such as `CORE-04.1`,
//! and is never reused. Each test is written to one template: what it is
//! for, the requirement it checks, how it sees the result, and code that
//! runs against any [`Harness`], a network port or the simulation.

use tslan_cert_engine::{Evidence, Harness, HarnessError, Nanos, Outcome};

pub mod avb_core;

/// What the DUT is and does, as far as the tests need to know: its
/// protocol implementation conformance statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pics {
    /// The DUT implements the AVB Lite Profile, so it may fall back to AVB
    /// Lite where AVB Core lets it.
    pub avb_lite: bool,
}

/// How a test sees its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observes {
    /// From the frames the DUT sends alone.
    Wire,
    /// From the frames, and the DUT's own state read through GET_AVB_INFO
    /// or a test agent; without those the test is inconclusive.
    WireAndManagement,
}

impl Observes {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Wire => "the wire",
            Self::WireAndManagement => "the wire and the DUT's state",
        }
    }
}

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
    pub run: fn(&mut dyn Harness, &Pics) -> Result<Outcome, HarnessError>,
}

/// A test's outcome, with the time it started.
pub struct TestRun {
    pub started: Nanos,
    pub outcome: Outcome,
}

/// Runs one test. A harness error ends it as inconclusive, with the
/// reason: the tester failed, not the DUT.
pub fn run(case: &TestCase, harness: &mut dyn Harness, pics: &Pics) -> TestRun {
    let started = harness.now();
    let outcome = (case.run)(harness, pics).unwrap_or_else(|error| {
        Outcome::inconclusive(
            format!("the run stopped: {error}"),
            vec![Evidence {
                time: harness.now(),
                note: error.to_string(),
            }],
        )
    });
    TestRun { started, outcome }
}

/// Every test, in the order a full run takes them.
pub fn all() -> Vec<&'static TestCase> {
    avb_core::TESTS.iter().collect()
}

/// The test with this ID.
pub fn find(id: &str) -> Option<&'static TestCase> {
    all()
        .into_iter()
        .find(|case| case.id.eq_ignore_ascii_case(id))
}
