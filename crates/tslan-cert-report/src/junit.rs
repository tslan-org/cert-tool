//! `junit.xml`: the run as JUnit XML, for CI.
//!
//! Each profile is a test suite and each test a test case: FAIL is a
//! failure, INCONCLUSIVE an error, NOT APPLICABLE skipped with its
//! reason, and WARN passed with a note in `system-out`. The message of a
//! failure or an error is the test's summary, and its text the
//! requirement and the evidence.

use tslan_cert_engine::Verdict;

use crate::escape::{xml_attribute, xml_text};
use crate::{Knowledge, RunReport, TestResult};

/// The suite results without a profile go in.
const OTHER: &str = "other";

/// The requirement and the evidence, as the text under a failure.
fn details(result: &TestResult) -> String {
    let mut text = result.requirement.clone();
    if !result.reference.is_empty() {
        text.push_str(&format!(" ({})", result.reference));
    }
    text.push_str(&format!(": {}\n", result.requirement_text));
    for evidence in &result.evidence {
        text.push_str(&format!("{:>9.3} s  {}\n", evidence.seconds, evidence.note));
    }
    if let Some(capture) = &result.capture {
        text.push_str(&format!("capture: {capture}\n"));
    }
    text
}

fn test_case(xml: &mut String, suite: &str, result: &TestResult) {
    xml.push_str(&format!(
        "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
        xml_attribute(&format!("{suite}.{}", result.requirement)),
        xml_attribute(&format!("{}: {}", result.test, result.title)),
        result.seconds.max(0.0)
    ));
    let (element, kind) = match result.verdict() {
        Some(Verdict::Pass) => {
            xml.push_str("/>\n");
            return;
        }
        Some(Verdict::Fail) => ("failure", "FAIL"),
        Some(Verdict::Inconclusive) => ("error", "INCONCLUSIVE"),
        Some(Verdict::NotApplicable) => {
            xml.push_str(&format!(
                ">\n      <skipped message=\"{}\"/>\n    </testcase>\n",
                xml_attribute(&format!("NOT APPLICABLE: {}", result.summary))
            ));
            return;
        }
        Some(verdict @ (Verdict::Warn | Verdict::Declared)) => {
            xml.push_str(&format!(
                ">\n      <system-out>{}</system-out>\n    </testcase>\n",
                xml_text(&format!(
                    "{}: {}\n{}",
                    verdict.label(),
                    result.summary,
                    details(result)
                ))
            ));
            return;
        }
        None => ("error", "UNKNOWN"),
    };
    xml.push_str(&format!(
        ">\n      <{element} message=\"{}\" type=\"{kind}\">{}</{element}>\n    </testcase>\n",
        xml_attribute(&result.summary),
        xml_text(&details(result))
    ));
}

/// The XML.
pub fn render(report: &RunReport, knowledge: &Knowledge) -> String {
    let mut suites: Vec<(String, Vec<&TestResult>)> = Vec::new();
    for result in &report.results {
        let suite = knowledge
            .requirement(&result.requirement)
            .map_or(OTHER, |(profile, _)| profile.key.as_str());
        match suites.iter_mut().find(|(name, _)| name == suite) {
            Some((_, results)) => results.push(result),
            None => suites.push((suite.to_owned(), vec![result])),
        }
    }
    let count = |results: &[&TestResult], verdict: Verdict| {
        results
            .iter()
            .filter(|result| result.verdict() == Some(verdict))
            .count()
    };
    let all: Vec<&TestResult> = report.results.iter().collect();
    let errors = |results: &[&TestResult]| {
        count(results, Verdict::Inconclusive)
            + results
                .iter()
                .filter(|result| result.verdict().is_none())
                .count()
    };
    let seconds = |results: &[&TestResult]| {
        results
            .iter()
            .map(|result| result.seconds.max(0.0))
            .sum::<f64>()
    };

    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(&format!(
        "<testsuites name=\"tslan-cert\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{:.3}\">\n",
        all.len(),
        count(&all, Verdict::Fail),
        errors(&all),
        count(&all, Verdict::NotApplicable),
        seconds(&all)
    ));
    for (name, results) in &suites {
        xml.push_str(&format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{:.3}\" timestamp=\"{}\">\n",
            xml_attribute(name),
            results.len(),
            count(results, Verdict::Fail),
            errors(results),
            count(results, Verdict::NotApplicable),
            seconds(results),
            xml_attribute(report.created.trim_end_matches('Z'))
        ));
        xml.push_str("    <properties>\n");
        for (property, value) in [
            ("tool", format!("{} {}", report.tool, report.tool_version)),
            ("dut", report.dut.clone()),
            ("time_stamps", report.time_stamps.describe().to_owned()),
            ("certify", report.certify.to_string()),
            ("profiles_source", report.profiles_source.clone()),
        ] {
            xml.push_str(&format!(
                "      <property name=\"{property}\" value=\"{}\"/>\n",
                xml_attribute(&value)
            ));
        }
        xml.push_str("    </properties>\n");
        for result in results {
            test_case(&mut xml, name, result);
        }
        xml.push_str("  </testsuite>\n");
    }
    xml.push_str("</testsuites>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EvidenceLine, TimeStamps};

    fn result(test: &str, verdict: &str, summary: &str) -> TestResult {
        TestResult {
            test: test.to_owned(),
            requirement: test.split('.').next().unwrap_or_default().to_owned(),
            requirement_text: "Sends `Pdelay_Resp` within 15 ms".to_owned(),
            reference: "§2.2".to_owned(),
            title: "Pdelay_Resp within 15 ms".to_owned(),
            verdict: verdict.to_owned(),
            summary: summary.to_owned(),
            evidence: vec![EvidenceLine {
                seconds: 1.5,
                note: "Pdelay_Resp 3 arrived <late> & \"slow\"".to_owned(),
            }],
            seconds: 11.25,
            started_ns: Some(0),
            capture: Some("captures/x.pcapng".to_owned()),
        }
    }

    fn render_all() -> String {
        let mut report = RunReport::new("simulated DUT", TimeStamps::Simulated, false);
        report.results = vec![
            result("CORE-04.1", "PASS", "answered 10"),
            result("CORE-01.1", "FAIL", "1600.0 ms between <two> Pdelay_Req"),
            result(
                "CORE-03.1",
                "INCONCLUSIVE",
                "the DUT's asCapable cannot be read",
            ),
            result("CORE-05.1", "NOT APPLICABLE", "the DUT is not a bridge"),
            result("CORE-06.1", "WARN", "kept going \u{1b} too long"),
            result("XX-01.1", "PASS", "outside every profile"),
        ];
        render(&report, &Knowledge::builtin().unwrap())
    }

    #[test]
    fn maps_each_verdict() {
        let xml = render_all();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites"));
        assert!(xml.contains(
            "<testsuites name=\"tslan-cert\" tests=\"6\" failures=\"1\" errors=\"1\" skipped=\"1\""
        ));
        assert!(xml.contains("<testsuite name=\"avb_core\" tests=\"5\""));
        assert!(xml.contains("<testsuite name=\"other\" tests=\"1\""));
        assert!(xml.contains("name=\"CORE-04.1: Pdelay_Resp within 15 ms\" time=\"11.250\"/>"));
        assert!(xml.contains(
            "<failure message=\"1600.0 ms between &lt;two&gt; Pdelay_Req\" type=\"FAIL\">"
        ));
        assert!(xml.contains(
            "<error message=\"the DUT&apos;s asCapable cannot be read\" type=\"INCONCLUSIVE\">"
        ));
        assert!(xml.contains("<skipped message=\"NOT APPLICABLE: the DUT is not a bridge\"/>"));
        assert!(xml.contains("<system-out>WARN: kept going \u{fffd} too long\n"));
        assert!(xml.contains("Pdelay_Resp 3 arrived &lt;late&gt; &amp; \"slow\""));
    }

    #[test]
    fn opens_and_closes_every_element() {
        let xml = render_all();
        for element in ["testsuites", "testsuite", "properties", "testcase"] {
            let opened = xml.matches(&format!("<{element} ")).count()
                + xml.matches(&format!("<{element}>")).count();
            let closed = xml.matches(&format!("</{element}>")).count()
                + if element == "testcase" {
                    xml.matches("time=\"11.250\"/>").count()
                } else {
                    0
                };
            assert_eq!(opened, closed, "{element}");
        }
    }
}
