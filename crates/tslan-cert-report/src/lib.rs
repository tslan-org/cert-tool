//! The results of a run: `results.json`, and the lines printed as tests
//! finish.
//!
//! Times in a result are seconds from the start of its test, so a report
//! reads the same whatever clock the tester ran on.

use serde::Serialize;
use tslan_cert_engine::{Nanos, Outcome, SECOND, Verdict, plural};

/// One piece of evidence, timed from the start of its test.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvidenceLine {
    pub seconds: f64,
    pub note: String,
}

/// One test's result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestResult {
    pub test: String,
    pub requirement: String,
    pub requirement_text: String,
    pub reference: String,
    pub title: String,
    pub verdict: String,
    pub summary: String,
    pub evidence: Vec<EvidenceLine>,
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
        }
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
        let mut details = format!(
            "           {} ({}): {}\n",
            self.requirement, self.reference, self.requirement_text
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

/// A whole run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunReport {
    pub tool: String,
    pub tool_version: String,
    /// What was tested, such as "simulated DUT (fault: late-response)".
    pub dut: String,
    /// Where the profiles the run checked against came from.
    pub profiles_source: String,
    pub results: Vec<TestResult>,
}

impl RunReport {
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
        for verdict in [
            Verdict::Pass,
            Verdict::Fail,
            Verdict::Warn,
            Verdict::Inconclusive,
            Verdict::NotApplicable,
            Verdict::Declared,
        ] {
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

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| format!("{{\"error\": \"{error}\"}}"))
    }
}
