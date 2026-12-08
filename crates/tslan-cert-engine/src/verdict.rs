//! What a test concludes, and why.

use core::fmt;

use crate::Nanos;

/// A test's verdict.
///
/// A test passes only when its pass conditions have been seen and none
/// of its fail conditions has. Where the tester could not see enough, the
/// verdict is [`Inconclusive`](Self::Inconclusive), never a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Verdict {
    /// Observed and met.
    Pass,
    /// Observed and not met: a "shall" or "must".
    Fail,
    /// Observed and not met: a "should" or a recommendation.
    Warn,
    /// Could not be observed with what this run has.
    Inconclusive,
    /// The PICS rules it out.
    NotApplicable,
    /// Taken from the PICS.
    Declared,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Warn => "WARN",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::NotApplicable => "NOT APPLICABLE",
            Self::Declared => "DECLARED",
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// One thing the tester saw, at the time it saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub time: Nanos,
    pub note: String,
}

/// A test's verdict, a one-line summary, and the evidence behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub verdict: Verdict,
    pub summary: String,
    pub evidence: Vec<Evidence>,
}

impl Outcome {
    pub fn new(verdict: Verdict, summary: impl Into<String>, evidence: Vec<Evidence>) -> Self {
        Self {
            verdict,
            summary: summary.into(),
            evidence,
        }
    }

    pub fn pass(summary: impl Into<String>, evidence: Vec<Evidence>) -> Self {
        Self::new(Verdict::Pass, summary, evidence)
    }

    pub fn fail(summary: impl Into<String>, evidence: Vec<Evidence>) -> Self {
        Self::new(Verdict::Fail, summary, evidence)
    }

    pub fn inconclusive(summary: impl Into<String>, evidence: Vec<Evidence>) -> Self {
        Self::new(Verdict::Inconclusive, summary, evidence)
    }
}
