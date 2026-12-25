//! What the tool knows: the profiles it carries, its tests, and the
//! requirements it covers without a test. Reports show each profile's
//! coverage from it, and `verify` checks a bundle against it.

use tslan_cert_catalog::{Profile, Requirement};
use tslan_cert_engine::pics::Pics;
use tslan_cert_suites::{IncludedProfile, TestCase, Untested, UntestedRequirement};

use crate::TestResult;

/// The profiles, tests and untested requirements of one tool version.
pub struct Knowledge {
    /// The tool's version, such as `0.1.0`.
    pub tool_version: String,
    pub profiles: Vec<Profile>,
    pub tests: Vec<&'static TestCase>,
    pub untested: Vec<&'static UntestedRequirement>,
    pub included: Vec<&'static IncludedProfile>,
}

/// How a requirement is covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Covered {
    /// By these tests, by ID.
    Tests(Vec<&'static str>),
    /// By these checks, by ID, on a capture of the air that
    /// `tslan-cert analyze-wireless` reads, rather than a run.
    Captures(Vec<&'static str>),
    /// By every requirement of the profile with this key.
    Profile(&'static str),
    /// Taken from the PICS, for the reason given.
    Declared(&'static str),
    /// The tool cannot check it, for the reason given.
    NotTestable(&'static str),
    /// Not yet: no test, and no reason why not.
    NotYet,
}

impl Covered {
    /// How a report shows a requirement without tests: `CAPTURE`,
    /// `DECLARED`, `NOT TESTABLE` or `NO TEST`; `None` for one with tests
    /// or covered by another profile.
    pub fn label(&self) -> Option<&'static str> {
        match self {
            Self::Tests(_) | Self::Profile(_) => None,
            Self::Captures(_) => Some("CAPTURE"),
            Self::Declared(_) => Some("DECLARED"),
            Self::NotTestable(_) => Some("NOT TESTABLE"),
            Self::NotYet => Some("NO TEST"),
        }
    }

    /// Why it has no test, for DECLARED and NOT TESTABLE.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Declared(reason) | Self::NotTestable(reason) => Some(reason),
            Self::Tests(_) | Self::Captures(_) | Self::Profile(_) | Self::NotYet => None,
        }
    }
}

/// How each requirement of a profile is covered, and the counts.
pub struct ProfileCoverage<'a> {
    pub profile: &'a Profile,
    pub rows: Vec<(&'a Requirement, Covered)>,
    pub tested: usize,
    /// Covered by checks on a capture of the air.
    pub captured: usize,
    /// Covered by another profile's requirements.
    pub included: usize,
    pub declared: usize,
    pub not_testable: usize,
    pub not_yet: usize,
}

impl ProfileCoverage<'_> {
    /// The count line under a profile, as `coverage` prints it.
    pub fn summary(&self) -> String {
        let captured = if self.captured > 0 {
            format!(", {} by capture checks", self.captured)
        } else {
            String::new()
        };
        let included = if self.included > 0 {
            format!(", {} by another profile", self.included)
        } else {
            String::new()
        };
        format!(
            "{} of {} requirements covered: {} tested{captured}{included}, {} declared, {} not testable; {} with no test yet",
            self.tested + self.captured + self.included + self.declared + self.not_testable,
            self.rows.len(),
            self.tested,
            self.declared,
            self.not_testable,
            self.not_yet
        )
    }
}

impl Knowledge {
    /// What this build of the tool carries.
    pub fn builtin() -> Result<Self, String> {
        Ok(Self {
            tool_version: crate::TOOL_VERSION.to_owned(),
            profiles: tslan_cert_catalog::builtin()
                .map_err(|error| format!("an embedded profile does not read: {error}"))?,
            tests: tslan_cert_suites::all(),
            untested: tslan_cert_suites::untested(),
            included: tslan_cert_suites::included(),
        })
    }

    /// The profile with this key, such as `avb_core`.
    pub fn profile(&self, key: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.key == key)
    }

    /// The requirement with this ID, and its profile.
    pub fn requirement(&self, id: &str) -> Option<(&Profile, &Requirement)> {
        self.profiles.iter().find_map(|profile| {
            profile
                .requirement(id)
                .map(|requirement| (profile, requirement))
        })
    }

    /// The tests of a requirement, in run order.
    pub fn tests_of(&self, requirement: &str) -> Vec<&'static TestCase> {
        self.tests
            .iter()
            .copied()
            .filter(|case| case.requirement == requirement)
            .collect()
    }

    /// The test with this ID.
    pub fn test(&self, id: &str) -> Option<&'static TestCase> {
        self.tests.iter().copied().find(|case| case.id == id)
    }

    /// How a requirement without tests is covered, if it is.
    pub fn untested_of(&self, requirement: &str) -> Option<Untested> {
        self.untested
            .iter()
            .find(|entry| entry.requirement == requirement)
            .map(|entry| entry.how)
    }

    /// The whole profile that a requirement asks for, if it is one.
    pub fn included_by(&self, requirement: &str) -> Option<&'static IncludedProfile> {
        self.included
            .iter()
            .copied()
            .find(|entry| entry.requirement == requirement)
    }

    /// The requirements of the profiles `pics` claims that are whole
    /// profiles it does not claim.
    pub fn unclaimed(&self, pics: &Pics) -> Vec<&'static IncludedProfile> {
        self.included
            .iter()
            .copied()
            .filter(|entry| (entry.when)(pics).is_none() && !pics.claims(entry.profile))
            .filter(|entry| {
                self.requirement(entry.requirement)
                    .is_some_and(|(profile, _)| pics.claims(&profile.key))
            })
            .collect()
    }

    /// How a requirement is covered.
    pub fn covered(&self, requirement: &str) -> Covered {
        let tests = self.tests_of(requirement);
        if !tests.is_empty() {
            return Covered::Tests(tests.iter().map(|case| case.id).collect());
        }
        let captures = tslan_cert_suites::wireless::capture_checks(requirement);
        if !captures.is_empty() {
            return Covered::Captures(captures);
        }
        if let Some(entry) = self.included_by(requirement) {
            return Covered::Profile(entry.profile);
        }
        match self.untested_of(requirement) {
            Some(Untested::Declared(reason)) => Covered::Declared(reason),
            Some(Untested::NotTestable(reason)) => Covered::NotTestable(reason),
            None => Covered::NotYet,
        }
    }

    /// A requirement's verdict from its tests' results: the worst of
    /// them, a test without a result counting as `NO RESULT`, worse than
    /// all but FAIL; NOT APPLICABLE only when every test is. One checked
    /// on a capture of the air takes its checks' results the same way
    /// once the results hold any, and is `CAPTURE` before. One that is
    /// another profile takes the worst verdict of that profile's tests,
    /// and is NOT APPLICABLE when `pics` rules it out. A requirement
    /// without tests is `DECLARED`, `NOT TESTABLE` or `NO TEST`.
    pub fn requirement_verdict(
        &self,
        requirement: &str,
        results: &[TestResult],
        pics: &Pics,
    ) -> String {
        let verdicts_of = |tests: &[&str]| -> Vec<Option<String>> {
            tests
                .iter()
                .map(|test| {
                    results
                        .iter()
                        .find(|result| result.test == *test)
                        .map(|result| result.verdict.clone())
                })
                .collect()
        };
        match self.covered(requirement) {
            Covered::Tests(tests) => worst_of(&verdicts_of(&tests)).to_owned(),
            Covered::Captures(checks) => {
                let verdicts = verdicts_of(&checks);
                if verdicts.iter().any(Option::is_some) {
                    worst_of(&verdicts).to_owned()
                } else {
                    "CAPTURE".to_owned()
                }
            }
            Covered::Profile(key) => {
                let ruled_out = self
                    .included_by(requirement)
                    .is_some_and(|entry| (entry.when)(pics).is_some());
                if ruled_out {
                    return "NOT APPLICABLE".to_owned();
                }
                let tests: Vec<&str> = self
                    .profile(key)
                    .into_iter()
                    .flat_map(|profile| &profile.requirements)
                    .flat_map(|included| self.tests_of(&included.id))
                    .map(|case| case.id)
                    .collect();
                worst_of(&verdicts_of(&tests)).to_owned()
            }
            other => other.label().unwrap_or("NO TEST").to_owned(),
        }
    }

    /// How each requirement of a profile is covered.
    pub fn coverage<'a>(&self, profile: &'a Profile) -> ProfileCoverage<'a> {
        let mut coverage = ProfileCoverage {
            profile,
            rows: Vec::new(),
            tested: 0,
            captured: 0,
            included: 0,
            declared: 0,
            not_testable: 0,
            not_yet: 0,
        };
        for requirement in &profile.requirements {
            let covered = self.covered(&requirement.id);
            match covered {
                Covered::Tests(_) => coverage.tested += 1,
                Covered::Captures(_) => coverage.captured += 1,
                Covered::Profile(_) => coverage.included += 1,
                Covered::Declared(_) => coverage.declared += 1,
                Covered::NotTestable(_) => coverage.not_testable += 1,
                Covered::NotYet => coverage.not_yet += 1,
            }
            coverage.rows.push((requirement, covered));
        }
        coverage
    }
}

/// The worst of some tests' verdicts, `None` being a test without a
/// result.
fn worst_of(verdicts: &[Option<String>]) -> &'static str {
    let borrowed: Vec<Option<&str>> = verdicts.iter().map(Option::as_deref).collect();
    worst(&borrowed)
}

fn worst(verdicts: &[Option<&str>]) -> &'static str {
    const ORDER: [&str; 6] = [
        "FAIL",
        "INCONCLUSIVE",
        "WARN",
        "PASS",
        "DECLARED",
        "NOT APPLICABLE",
    ];
    if verdicts.contains(&Some("FAIL")) {
        return "FAIL";
    }
    if verdicts.contains(&None) {
        return "NO RESULT";
    }
    ORDER
        .into_iter()
        .find(|label| verdicts.contains(&Some(label)))
        .unwrap_or("NO RESULT")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_worst_verdict() {
        assert_eq!(worst(&[Some("PASS"), Some("FAIL"), None]), "FAIL");
        assert_eq!(worst(&[Some("PASS"), None]), "NO RESULT");
        assert_eq!(worst(&[Some("PASS"), Some("WARN")]), "WARN");
        assert_eq!(worst(&[Some("NOT APPLICABLE"), Some("PASS")]), "PASS");
        assert_eq!(worst(&[Some("NOT APPLICABLE")]), "NOT APPLICABLE");
        assert_eq!(worst(&[Some("SOMETHING ELSE")]), "NO RESULT");
    }

    #[test]
    fn covers_the_builtin_profiles() {
        let knowledge = Knowledge::builtin().unwrap();
        let core = knowledge.profile("avb_core").unwrap();
        let coverage = knowledge.coverage(core);
        assert_eq!(coverage.rows.len(), core.requirements.len());
        assert_eq!(
            coverage.tested + coverage.declared + coverage.not_testable + coverage.not_yet,
            core.requirements.len()
        );
        assert!(matches!(knowledge.covered("CORE-04"), Covered::Tests(_)));
        for entry in &knowledge.untested {
            assert!(
                knowledge.requirement(entry.requirement).is_some(),
                "{} is untested but in no profile",
                entry.requirement
            );
        }
        for entry in &knowledge.included {
            assert!(knowledge.requirement(entry.requirement).is_some());
            assert!(knowledge.profile(entry.profile).is_some());
        }
    }

    #[test]
    fn a_claim_without_the_basic_profile_is_noticed() {
        let knowledge = Knowledge::builtin().unwrap();
        let mut pics = Pics::endpoint();
        assert!(knowledge.unclaimed(&pics).is_empty());
        let mut claim = |key: &str| {
            pics.profiles.push(tslan_cert_engine::pics::ProfileClaim {
                key: key.to_owned(),
                version: "1.0-draft".to_owned(),
            });
            knowledge.unclaimed(&pics).len()
        };
        assert_eq!(claim("video_extended"), 1);
        assert_eq!(claim("video_basic"), 0);
    }

    #[test]
    fn a_requirement_that_is_a_profile_takes_its_worst_verdict() {
        let knowledge = Knowledge::builtin().unwrap();
        let pics = Pics::endpoint();
        let verdict =
            |id, results: &[TestResult]| knowledge.requirement_verdict(id, results, &pics);
        assert_eq!(knowledge.covered("EV-01"), Covered::Profile("video_basic"));
        assert_eq!(verdict("EV-01", &[]), "NO RESULT");
        assert_eq!(verdict("EV-02", &[]), "NOT APPLICABLE");
        let extended = knowledge.profile("video_extended").unwrap();
        assert_eq!(knowledge.coverage(extended).included, 2);
    }
}
