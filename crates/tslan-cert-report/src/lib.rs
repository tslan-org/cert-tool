//! The results of a run, and the files a run writes.
//!
//! - [`RunReport`]: `results.json`, and the lines printed as tests
//!   finish.
//! - [`html`]: `report.html`, one self-contained page.
//! - [`junit`]: `junit.xml`, for CI.
//! - [`bundle`]: the folder a run writes, with its captures, `pics.toml`
//!   and `manifest.json`, which a certification submits.
//! - [`verify`]: the checks `tslan-cert verify` makes of a bundle.
//! - [`air`]: the AVB Wireless checks on a capture of the air, which a
//!   bundle can carry.
//! - [`coverage`]: what the tool knows: its profiles, its tests, and how
//!   each requirement is covered.
//!
//! Times in a result are seconds from the start of its test, so a report
//! reads the same whatever clock the tester ran on.

use serde::{Deserialize, Serialize};
use tslan_cert_engine::record::{Capture, RecordingHarness, cut_stream_payloads, write_pcapng};
use tslan_cert_engine::{Harness, Nanos, Outcome, Pics, SECOND, Verdict, plural};
use tslan_cert_suites::TestCase;

pub mod air;
pub mod bundle;
pub mod coverage;
pub mod escape;
pub mod evidence;
pub mod html;
pub mod junit;
pub mod verify;

pub use coverage::Knowledge;

/// The version of the format of `results.json` and `manifest.json`.
pub const FORMAT: u32 = 1;

/// How many stream frames of a test its capture keeps whole; the rest
/// keep only their first [`STREAM_OCTETS`], so a bundle of tests that
/// take streams stays small enough to submit.
pub const STREAM_FRAMES_WHOLE: usize = 100;

/// How many octets of a stream frame a capture keeps past the first
/// [`STREAM_FRAMES_WHOLE`]: the Ethernet header, the AVTP stream header
/// and the start of the payload.
pub const STREAM_OCTETS: usize = 64;

/// The tool's name, as results and manifests give it.
pub const TOOL: &str = "tslan-cert";

/// This tool's version.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// One piece of evidence, timed from the start of its test.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceLine {
    pub seconds: f64,
    pub note: String,
}

/// One test's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestResult {
    pub test: String,
    pub requirement: String,
    pub requirement_text: String,
    pub reference: String,
    pub title: String,
    pub verdict: String,
    pub summary: String,
    pub evidence: Vec<EvidenceLine>,
    /// How long it ran, on the tester's clock.
    #[serde(default)]
    pub seconds: f64,
    /// When it started, in nanoseconds on the tester's clock, the clock
    /// its capture is timed by.
    #[serde(default)]
    pub started_ns: Option<i64>,
    /// Its capture, as a path in the bundle, such as
    /// `captures/CORE-04.1.pcapng`; none for a test that did not run.
    #[serde(default)]
    pub capture: Option<String>,
}

impl TestResult {
    /// A result from a test's outcome. `requirement_text` and `reference`
    /// come from the catalog.
    pub fn new(
        test: &str,
        requirement: &str,
        requirement_text: &str,
        reference: &str,
        title: &str,
        started: Nanos,
        outcome: &Outcome,
    ) -> Self {
        let mut evidence: Vec<EvidenceLine> = outcome
            .evidence
            .iter()
            .map(|evidence| EvidenceLine {
                seconds: (evidence.time - started) as f64 / SECOND as f64,
                note: evidence.note.clone(),
            })
            .collect();
        evidence.sort_by(|first, second| first.seconds.total_cmp(&second.seconds));
        Self {
            test: test.to_owned(),
            requirement: requirement.to_owned(),
            requirement_text: requirement_text.to_owned(),
            reference: reference.to_owned(),
            title: title.to_owned(),
            verdict: outcome.verdict.label().to_owned(),
            summary: outcome.summary.clone(),
            evidence,
            seconds: 0.0,
            started_ns: i64::try_from(started).ok(),
            capture: None,
        }
    }

    /// Its verdict, if it is one of the six.
    pub fn verdict(&self) -> Option<Verdict> {
        verdict_from_label(&self.verdict)
    }

    /// The line printed when the test finishes.
    pub fn line(&self) -> String {
        format!(
            "{:<10} {:<13} {:<42} {}",
            self.test, self.verdict, self.title, self.summary
        )
    }

    /// What is printed under the line of a test that did not pass: the
    /// requirement, then the evidence.
    pub fn details(&self) -> String {
        // A profile that lists its requirements without sections, as AVB
        // Lite does, leaves the reference empty.
        let reference = if self.reference.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.reference)
        };
        let mut details = format!(
            "           {}{reference}: {}\n",
            self.requirement, self.requirement_text
        );
        for evidence in &self.evidence {
            details.push_str(&format!(
                "           {:>9.3} s  {}\n",
                evidence.seconds, evidence.note
            ));
        }
        details
    }
}

/// Every verdict, in the order totals list them.
pub const VERDICTS: [Verdict; 6] = [
    Verdict::Pass,
    Verdict::Fail,
    Verdict::Warn,
    Verdict::Inconclusive,
    Verdict::NotApplicable,
    Verdict::Declared,
];

/// The verdict a label such as `NOT APPLICABLE` names.
pub fn verdict_from_label(label: &str) -> Option<Verdict> {
    VERDICTS
        .into_iter()
        .find(|verdict| verdict.label() == label)
}

/// A requirement of a claimed profile that has no test, and how it is
/// covered instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UntestedResult {
    pub requirement: String,
    pub requirement_text: String,
    pub reference: String,
    /// `DECLARED` or `NOT TESTABLE`.
    pub verdict: String,
    pub reason: String,
}

/// What the DUT reported of itself, through its ATDECC entity. Each item
/// is `None` when it did not report it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DutIdentity {
    /// Its entity ID, such as `0x001b92fffe0a4c21`.
    pub entity_id: Option<String>,
    /// The entity name from its ENTITY descriptor.
    pub entity_name: Option<String>,
    /// The firmware version from its ENTITY descriptor.
    pub firmware: Option<String>,
}

/// How a run timed its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimeStamps {
    /// On simulated time, against the built-in simulated device.
    #[default]
    Simulated,
    /// By a port's PTP hardware clock.
    Hardware,
    /// By the system clock: fine for trying the tool, not for certifying.
    Software,
}

impl TimeStamps {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Simulated => "simulated",
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }
}

/// A whole run: `results.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    /// The version of this format, [`FORMAT`]; results from before it
    /// had none, and read as 0.
    #[serde(default)]
    pub format: u32,
    pub tool: String,
    pub tool_version: String,
    /// When the run started, in UTC, such as `2026-12-09T10:00:00Z`.
    #[serde(default)]
    pub created: String,
    /// Whether it was a certification run (`run --certify`).
    #[serde(default)]
    pub certify: bool,
    /// What was tested, such as "simulated DUT (fault: late-response)".
    pub dut: String,
    /// What the DUT reported of itself.
    #[serde(default)]
    pub dut_identity: DutIdentity,
    #[serde(default)]
    pub time_stamps: TimeStamps,
    /// Where the profiles the run checked against came from.
    pub profiles_source: String,
    pub results: Vec<TestResult>,
    /// The requirements of the claimed profiles covered without a test.
    #[serde(default)]
    pub untested: Vec<UntestedResult>,
}

impl RunReport {
    /// An empty report, by this tool, started now.
    pub fn new(dut: impl Into<String>, time_stamps: TimeStamps, certify: bool) -> Self {
        Self {
            format: FORMAT,
            tool: TOOL.to_owned(),
            tool_version: TOOL_VERSION.to_owned(),
            created: utc_timestamp(std::time::SystemTime::now()),
            certify,
            dut: dut.into(),
            dut_identity: DutIdentity::default(),
            time_stamps,
            profiles_source: tslan_cert_catalog::SOURCE.trim().to_owned(),
            results: Vec::new(),
            untested: Vec::new(),
        }
    }

    /// How many results have `verdict`.
    pub fn count(&self, verdict: Verdict) -> usize {
        self.results
            .iter()
            .filter(|result| result.verdict == verdict.label())
            .count()
    }

    /// The closing line of a run.
    pub fn totals(&self) -> String {
        let mut parts = Vec::new();
        for verdict in VERDICTS {
            let count = self.count(verdict);
            if count > 0 {
                parts.push(format!("{count} {}", verdict.label()));
            }
        }
        format!(
            "{}: {}",
            plural(self.results.len(), "test", "tests"),
            parts.join(", ")
        )
    }

    /// What stops these results from certifying: a FAIL, or an
    /// INCONCLUSIVE in a requirement that is not a recommendation. Empty
    /// when nothing does.
    pub fn blocking(&self, knowledge: &Knowledge) -> Vec<String> {
        let mut blocking = Vec::new();
        for result in &self.results {
            match result.verdict() {
                Some(Verdict::Fail) => blocking.push(format!("{} is FAIL", result.test)),
                Some(Verdict::Inconclusive) => {
                    let text = knowledge
                        .requirement(&result.requirement)
                        .map_or(result.requirement_text.as_str(), |(_, requirement)| {
                            requirement.text.as_str()
                        });
                    if !is_recommendation(text) {
                        blocking.push(format!(
                            "{} is INCONCLUSIVE, and {} is not a recommendation",
                            result.test, result.requirement
                        ));
                    }
                }
                Some(_) => {}
                None => blocking.push(format!(
                    "{} has no verdict tslan-cert knows: {}",
                    result.test, result.verdict
                )),
            }
        }
        blocking
    }

    /// Lists the untested requirements of the profiles `pics` claims.
    pub fn add_untested(&mut self, pics: &Pics, knowledge: &Knowledge) {
        for profile in &knowledge.profiles {
            if !pics.claims(&profile.key) {
                continue;
            }
            for requirement in &profile.requirements {
                if !knowledge.tests_of(&requirement.id).is_empty() {
                    continue;
                }
                let Some(how) = knowledge.untested_of(&requirement.id) else {
                    continue;
                };
                let (verdict, reason) = match how {
                    tslan_cert_suites::Untested::Declared(reason) => ("DECLARED", reason),
                    tslan_cert_suites::Untested::NotTestable(reason) => ("NOT TESTABLE", reason),
                };
                self.untested.push(UntestedResult {
                    requirement: requirement.id.clone(),
                    requirement_text: requirement.text.clone(),
                    reference: requirement.reference.clone(),
                    verdict: verdict.to_owned(),
                    reason: reason.to_owned(),
                });
            }
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| format!("{{\"error\": \"{error}\"}}"))
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

/// Whether a requirement is a recommendation, a "should", whose test may
/// end INCONCLUSIVE without blocking certification: the profiles mark
/// one by ending it with "(recommended)". Anything else is a "shall".
pub fn is_recommendation(text: &str) -> bool {
    text.trim()
        .trim_end_matches('.')
        .trim_end()
        .ends_with("(recommended)")
}

/// A time in UTC, to the second, as `2026-12-09T10:00:00Z`.
pub fn utc_timestamp(time: std::time::SystemTime) -> String {
    let seconds = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// The date `days` after 1970-01-01, in the proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// The path of a test's capture in a bundle, such as
/// `captures/CORE-04.1.pcapng`.
pub fn capture_path(test: &str) -> String {
    let name: String = test
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || "._-".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    format!("{}/{name}.pcapng", bundle::CAPTURES)
}

/// A test's result and its capture, as pcapng.
pub struct RecordedRun {
    pub result: TestResult,
    /// None when the test did not run, being NOT APPLICABLE.
    pub capture: Option<Vec<u8>>,
}

/// Runs one test with every frame it sends and receives recorded.
/// `ports` names the tester's ports in the capture.
pub fn run_recorded(
    case: &TestCase,
    harness: &mut dyn Harness,
    pics: &Pics,
    knowledge: &Knowledge,
    ports: &[String],
) -> RecordedRun {
    let mut recorder = RecordingHarness::new(harness);
    let test_run = tslan_cert_suites::run(case, &mut recorder, pics);
    let ended = recorder.now();
    let mut frames = recorder.into_frames();
    cut_stream_payloads(&mut frames, STREAM_FRAMES_WHOLE, STREAM_OCTETS);
    let requirement = knowledge
        .requirement(case.requirement)
        .map(|(_, requirement)| requirement);
    let mut result = TestResult::new(
        case.id,
        case.requirement,
        requirement.map_or("", |requirement| requirement.text.as_str()),
        requirement.map_or("", |requirement| requirement.reference.as_str()),
        case.title,
        test_run.started,
        &test_run.outcome,
    );
    result.seconds = (ended - test_run.started) as f64 / SECOND as f64;
    if test_run.outcome.verdict == Verdict::NotApplicable {
        return RecordedRun {
            result,
            capture: None,
        };
    }
    result.capture = Some(capture_path(case.id));
    let capture = Capture {
        application: format!("{TOOL} {TOOL_VERSION}"),
        comment: format!("{}: {}", case.id, case.title),
        ports: ports.to_vec(),
        frames,
    };
    RecordedRun {
        result,
        capture: Some(write_pcapng(&capture)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn writes_utc_times() {
        let at = |seconds| utc_timestamp(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(at(1_796_810_400), "2026-12-09T10:00:00Z");
    }

    #[test]
    fn tells_a_recommendation() {
        assert!(is_recommendation(
            "Probes a talker whose stream it does not see advertised (recommended)"
        ));
        assert!(is_recommendation("Transmits at UP 5 (recommended)."));
        assert!(!is_recommendation(
            "Uses a LeaveTime of 5 s (recommended), or the LeaveTime of IEEE 802.1Q"
        ));
        assert!(!is_recommendation("Sends `Pdelay_Resp` within 15 ms"));
    }

    #[test]
    fn reads_results_from_before_the_format() {
        let old = r#"{
            "tool": "tslan-cert", "tool_version": "0.1.0", "dut": "simulated DUT, no fault",
            "profiles_source": "tslan-org/profiles 4fff09e6466b",
            "results": [{
                "test": "CORE-04.1", "requirement": "CORE-04",
                "requirement_text": "Sends `Pdelay_Resp` within 15 ms", "reference": "§2.2",
                "title": "Pdelay_Resp within 15 ms", "verdict": "PASS",
                "summary": "answered 10 Pdelay_Req", "evidence": []
            }]
        }"#;
        let report = RunReport::from_json(old).unwrap();
        assert_eq!(report.format, 0);
        assert_eq!(report.results[0].capture, None);
        assert_eq!(report.count(Verdict::Pass), 1);
    }

    #[test]
    fn names_captures_safely() {
        assert_eq!(capture_path("CORE-04.1"), "captures/CORE-04.1.pcapng");
        assert_eq!(capture_path("../x/y"), "captures/.._x_y.pcapng");
    }
}
