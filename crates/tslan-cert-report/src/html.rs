//! `report.html`: the whole run on one self-contained page, with no
//! external assets, that reads on screen and on paper.
//!
//! Every verdict shows as a word as well as a color, so the page reads
//! printed in black and white. Under each test that did not pass come its
//! requirement and evidence; then each profile's coverage, the DUT, the
//! PICS, and the tool and profiles the run used.

use tslan_cert_engine::{Pics, Verdict};

use crate::coverage::Covered;
use crate::escape::html as escape;
use crate::{Knowledge, RunReport, TestResult, VERDICTS};

const STYLE: &str = r#"
:root { --pass: #1a7f37; --fail: #c62828; --warn: #9a6700; --inconclusive: #8250df;
  --muted: #59636e; --declared: #0969da; --line: #d1d9e0; }
* { box-sizing: border-box; -webkit-print-color-adjust: exact; print-color-adjust: exact; }
body { font: 14px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; color: #1f2328;
  max-width: 72rem; margin: 2rem auto; padding: 0 1.5rem; }
h1 { font-size: 1.6rem; margin: 0 0 .25rem; }
h2 { font-size: 1.25rem; margin: 2rem 0 .5rem; border-bottom: 1px solid var(--line); padding-bottom: .25rem; }
h3 { font-size: 1.05rem; margin: 1.5rem 0 .25rem; }
p.lead { margin: 0 0 1rem; color: var(--muted); }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; vertical-align: top; padding: .3rem .5rem; border-bottom: 1px solid var(--line); }
th { font-weight: 600; }
table.facts th { width: 12rem; }
code, pre, .id { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: .92em; }
.id { white-space: nowrap; }
pre { background: #f6f8fa; border: 1px solid var(--line); padding: .75rem; overflow-x: auto; white-space: pre-wrap; }
.verdict { display: inline-block; min-width: 8.5rem; padding: 0 .4rem; border: 1px solid currentColor;
  border-radius: 3px; font-weight: 700; font-size: .85em; white-space: nowrap; text-align: center; }
.v-pass { color: var(--pass); }
.v-fail { color: var(--fail); }
.v-warn { color: var(--warn); }
.v-inconclusive { color: var(--inconclusive); }
.v-not-applicable, .v-not-testable, .v-no-test, .v-no-result { color: var(--muted); }
.v-declared { color: var(--declared); }
.v-fail.verdict { background: #ffebe9; }
.v-pass.verdict { background: #dafbe1; }
.v-warn.verdict { background: #fff8c5; }
.v-inconclusive.verdict { background: #fbefff; }
tr.details td { border-bottom: 1px solid var(--line); padding-top: 0; }
tr.has-details td { border-bottom: none; }
.requirement { margin: .1rem 0 .3rem; }
table.evidence { width: auto; margin: 0 0 .3rem; }
table.evidence td { border: none; padding: .05rem .5rem .05rem 0; }
table.evidence td.time { text-align: right; white-space: nowrap; font-variant-numeric: tabular-nums; }
.note { color: var(--muted); }
.totals span { margin-right: 1rem; }
nav ul { list-style: none; padding: 0; margin: 0; display: flex; flex-wrap: wrap; gap: .25rem 1.25rem; }
footer { margin-top: 2.5rem; color: var(--muted); font-size: .9em; border-top: 1px solid var(--line); padding-top: .5rem; }
@media (max-width: 40rem) {
  body { margin: 1rem auto; padding: 0 .75rem; }
  .verdict { min-width: 0; }
  table.facts th { width: auto; }
}
@media print {
  body { margin: 0; max-width: none; font-size: 10pt; }
  nav { display: none; }
  a { color: inherit; text-decoration: none; }
  tr, .requirement, table.evidence { break-inside: avoid; }
  h2, h3 { break-after: avoid; }
  pre { white-space: pre-wrap; }
}
"#;

/// A requirement's text, escaped, with its `code` spans set as code, as
/// the profiles write them in Markdown.
fn prose(text: &str) -> String {
    let parts: Vec<&str> = text.split('`').collect();
    if parts.len().is_multiple_of(2) {
        // An unmatched backtick: shown as written.
        return escape(text);
    }
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            if index % 2 == 1 {
                format!("<code>{}</code>", escape(part))
            } else {
                escape(part)
            }
        })
        .collect()
}

/// The class a verdict's label is shown with, such as `v-not-applicable`.
fn verdict_class(label: &str) -> String {
    format!("v-{}", label.to_ascii_lowercase().replace(' ', "-"))
}

/// A verdict as a word in a colored box.
fn verdict_badge(label: &str) -> String {
    format!(
        "<span class=\"verdict {}\">{}</span>",
        verdict_class(label),
        escape(label)
    )
}

fn or_not_reported(value: Option<&str>) -> String {
    match value {
        Some(value) if !value.is_empty() => format!("<code>{}</code>", escape(value)),
        _ => "<span class=\"note\">not reported</span>".to_owned(),
    }
}

fn or_none(value: &str) -> String {
    if value.is_empty() {
        "<span class=\"note\">not given</span>".to_owned()
    } else {
        escape(value)
    }
}

fn header(page: &mut String, report: &RunReport, knowledge: &Knowledge) {
    page.push_str(&format!(
        "<header>\n<h1>tslan-cert report</h1>\n<p class=\"lead\">{}</p>\n",
        escape(&report.dut)
    ));
    page.push_str("<p class=\"totals\">");
    for verdict in VERDICTS {
        let count = report.count(verdict);
        if count > 0 {
            page.push_str(&format!(
                "<span>{} {}</span>",
                count,
                verdict_badge(verdict.label())
            ));
        }
    }
    page.push_str("</p>\n<table class=\"facts\">\n");
    let run = if report.certify {
        "certification run (<code>run --certify</code>)"
    } else {
        "trial run, not for certification"
    };
    let blocking = report.blocking(knowledge);
    let outcome = if blocking.is_empty() {
        "no FAIL, and no INCONCLUSIVE in a requirement that is not a recommendation".to_owned()
    } else {
        format!(
            "{}: {}",
            if blocking.len() == 1 {
                "1 result blocks certification".to_owned()
            } else {
                format!("{} results block certification", blocking.len())
            },
            escape(&blocking.join("; "))
        )
    };
    let facts = [
        ("Results", escape(&report.totals())),
        ("Certification", outcome),
        ("Run", run.to_owned()),
        ("Time stamps", escape(report.time_stamps.describe())),
        ("Started", or_none(&report.created)),
        (
            "Tool",
            format!("{} {}", escape(&report.tool), escape(&report.tool_version)),
        ),
        ("Profiles from", escape(&report.profiles_source)),
    ];
    for (name, value) in facts {
        page.push_str(&format!("<tr><th>{name}</th><td>{value}</td></tr>\n"));
    }
    page.push_str("</table>\n</header>\n");
    page.push_str(
        "<nav><ul><li><a href=\"#results\">Results</a></li><li><a href=\"#coverage\">Coverage</a></li>\
         <li><a href=\"#dut\">DUT</a></li><li><a href=\"#pics\">PICS</a></li></ul></nav>\n",
    );
}

/// The rows of one result: its line, then, when it did not pass, its
/// requirement and evidence.
fn result_rows(page: &mut String, result: &TestResult) {
    let shows_details = !matches!(
        result.verdict(),
        Some(Verdict::Pass | Verdict::NotApplicable)
    );
    page.push_str(&format!(
        "<tr id=\"test-{id}\"{class}><td class=\"id\">{id}</td><td>{badge}</td><td>{title}</td><td>{summary}</td></tr>\n",
        id = escape(&result.test),
        class = if shows_details { " class=\"has-details\"" } else { "" },
        badge = verdict_badge(&result.verdict),
        title = escape(&result.title),
        summary = escape(&result.summary),
    ));
    if !shows_details {
        return;
    }
    page.push_str("<tr class=\"details\"><td></td><td colspan=\"3\">\n");
    let reference = if result.reference.is_empty() {
        String::new()
    } else {
        format!(" ({})", escape(&result.reference))
    };
    page.push_str(&format!(
        "<p class=\"requirement\"><span class=\"id\">{}</span>{}: {}</p>\n",
        escape(&result.requirement),
        reference,
        prose(&result.requirement_text)
    ));
    if result.evidence.is_empty() {
        page.push_str("<p class=\"note\">No evidence recorded.</p>\n");
    } else {
        page.push_str("<table class=\"evidence\">\n");
        for evidence in &result.evidence {
            page.push_str(&format!(
                "<tr><td class=\"time\">{:.3} s</td><td>{}</td></tr>\n",
                evidence.seconds,
                escape(&evidence.note)
            ));
        }
        page.push_str("</table>\n");
    }
    if let Some(capture) = &result.capture {
        page.push_str(&format!(
            "<p class=\"note\">Capture: <a href=\"{0}\">{0}</a>; evidence times are seconds from the start of the test.</p>\n",
            escape(capture)
        ));
    }
    page.push_str("</td></tr>\n");
}

fn results(page: &mut String, report: &RunReport) {
    page.push_str("<section id=\"results\">\n<h2>Results</h2>\n");
    if report.results.is_empty() {
        page.push_str("<p>No tests ran.</p>\n</section>\n");
        return;
    }
    page.push_str(
        "<table class=\"results\">\n<thead><tr><th>Test</th><th>Verdict</th><th>Title</th><th>Summary</th></tr></thead>\n<tbody>\n",
    );
    for result in &report.results {
        result_rows(page, result);
    }
    page.push_str("</tbody>\n</table>\n</section>\n");
}

/// Each profile the PICS claims, then any other a test of which ran, with
/// how each of its requirements is covered and what this run found.
fn coverage(page: &mut String, report: &RunReport, pics: &Pics, knowledge: &Knowledge) {
    page.push_str("<section id=\"coverage\">\n<h2>Coverage</h2>\n");
    let ran = |key: &str| {
        report.results.iter().any(|result| {
            result.verdict() != Some(Verdict::NotApplicable)
                && knowledge
                    .requirement(&result.requirement)
                    .is_some_and(|(profile, _)| profile.key == key)
        })
    };
    let shown: Vec<_> = knowledge
        .profiles
        .iter()
        .filter(|profile| pics.claims(&profile.key))
        .chain(
            knowledge
                .profiles
                .iter()
                .filter(|profile| !pics.claims(&profile.key) && ran(&profile.key)),
        )
        .collect();
    if shown.is_empty() {
        page.push_str("<p>The PICS claims no profile, and no test of one ran.</p>\n");
    }
    for profile in shown {
        let coverage = knowledge.coverage(profile);
        let claim = pics.profiles.iter().find(|claim| claim.key == profile.key);
        let claimed = match claim {
            Some(claim) if claim.version == profile.version => "claimed by the PICS".to_owned(),
            Some(claim) => format!(
                "the PICS claims version {}, which this tool does not carry",
                escape(&claim.version)
            ),
            None => "not claimed by the PICS".to_owned(),
        };
        page.push_str(&format!(
            "<h3>{} {} <span class=\"note\">({}, <code>{}</code>)</span></h3>\n<p>{}</p>\n",
            escape(&profile.name),
            escape(&profile.version),
            claimed,
            escape(&profile.key),
            escape(&coverage.summary())
        ));
        page.push_str(
            "<table class=\"coverage\">\n<thead><tr><th>Requirement</th><th>Verdict</th><th>Text</th><th>Covered by</th></tr></thead>\n<tbody>\n",
        );
        for (requirement, covered) in &coverage.rows {
            let verdict = knowledge.requirement_verdict(&requirement.id, &report.results, pics);
            let by = match covered {
                Covered::Tests(tests) => tests
                    .iter()
                    .map(|test| {
                        let label = report
                            .results
                            .iter()
                            .find(|result| result.test == *test)
                            .map_or("not run", |result| result.verdict.as_str());
                        format!(
                            "<a class=\"id\" href=\"#test-{0}\">{0}</a> {1}",
                            escape(test),
                            escape(label)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("<br>"),
                Covered::Declared(reason) | Covered::NotTestable(reason) => escape(reason),
                Covered::Profile(key) => {
                    format!("every requirement of <code>{}</code>", escape(key))
                }
                Covered::Captures(checks)
                    if checks.iter().any(|check| {
                        report.results.iter().any(|result| result.test == *check)
                    }) =>
                {
                    checks
                        .iter()
                        .map(|check| {
                            let label = report
                                .results
                                .iter()
                                .find(|result| result.test == *check)
                                .map_or("not run", |result| result.verdict.as_str());
                            format!(
                                "<a class=\"id\" href=\"#test-{0}\">{0}</a> {1} <span class=\"note\">on the capture of the air</span>",
                                escape(check),
                                escape(label)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("<br>")
                }
                Covered::Captures(checks) => format!(
                    "{} <span class=\"note\">on a capture of the air, with tslan-cert analyze-wireless</span>",
                    escape(&checks.join(", "))
                ),
                Covered::NotYet => {
                    "<span class=\"note\">no test yet in this version</span>".to_owned()
                }
            };
            page.push_str(&format!(
                "<tr><td class=\"id\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                escape(&requirement.id),
                verdict_badge(&verdict),
                prose(&requirement.described()),
                by
            ));
        }
        page.push_str("</tbody>\n</table>\n");
    }
    page.push_str("</section>\n");
}

fn dut(page: &mut String, report: &RunReport, pics: &Pics) {
    page.push_str("<section id=\"dut\">\n<h2>DUT</h2>\n<table class=\"facts\">\n");
    let identity = &report.dut_identity;
    let rows = [
        ("Tested", escape(&report.dut)),
        ("Entity ID", or_not_reported(identity.entity_id.as_deref())),
        (
            "Entity name",
            or_not_reported(identity.entity_name.as_deref()),
        ),
        ("Firmware", or_not_reported(identity.firmware.as_deref())),
        ("Name in the PICS", or_none(&pics.device.name)),
        ("Firmware in the PICS", or_none(&pics.device.firmware)),
        (
            "Roles in the PICS",
            or_none(
                &pics
                    .roles
                    .iter()
                    .map(|role| role.name())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ),
    ];
    for (name, value) in rows {
        page.push_str(&format!("<tr><th>{name}</th><td>{value}</td></tr>\n"));
    }
    page.push_str(
        "</table>\n<p class=\"note\">Entity ID, name and firmware are what the DUT reported through ATDECC.</p>\n</section>\n",
    );
}

/// The page.
pub fn render(report: &RunReport, pics: &Pics, pics_text: &str, knowledge: &Knowledge) -> String {
    let mut page = String::with_capacity(16 * 1024);
    page.push_str(&format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"generator\" content=\"{} {}\">\n<title>tslan-cert report: {}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n",
        escape(&report.tool),
        escape(&report.tool_version),
        escape(&report.dut)
    ));
    header(&mut page, report, knowledge);
    results(&mut page, report);
    coverage(&mut page, report, pics, knowledge);
    dut(&mut page, report, pics);
    page.push_str(&format!(
        "<section id=\"pics\">\n<h2>PICS</h2>\n<p class=\"note\">As the run used it; the bundle holds it as <code>pics.toml</code>.</p>\n<pre>{}</pre>\n</section>\n",
        escape(pics_text)
    ));
    page.push_str(&format!(
        "<footer>{} {}, profiles from {}. Started {}.</footer>\n</body>\n</html>\n",
        escape(&report.tool),
        escape(&report.tool_version),
        escape(&report.profiles_source),
        or_none(&report.created)
    ));
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EvidenceLine, TimeStamps};

    fn report_with(result: TestResult) -> RunReport {
        let mut report = RunReport::new("simulated DUT <fault>", TimeStamps::Simulated, false);
        report.results.push(result);
        report
    }

    fn failing() -> TestResult {
        TestResult {
            test: "CORE-03.1".to_owned(),
            requirement: "CORE-03".to_owned(),
            requirement_text: "Sets `asCapable` to TRUE after 2 to 5 exchanges".to_owned(),
            reference: "§2.2".to_owned(),
            title: "asCapable after 2 to 5 exchanges".to_owned(),
            verdict: "FAIL".to_owned(),
            summary: "asCapable TRUE after 1 exchange, fewer than 2".to_owned(),
            evidence: vec![EvidenceLine {
                seconds: 2.005,
                note: "after exchange 1: <script>alert('asCapable')</script>".to_owned(),
            }],
            seconds: 10.0,
            started_ns: Some(1_000_000_000_000),
            capture: Some("captures/CORE-03.1.pcapng".to_owned()),
        }
    }

    #[test]
    fn shows_a_failure_with_its_evidence_escaped() {
        let knowledge = Knowledge::builtin().unwrap();
        let mut pics = Pics::endpoint();
        pics.device.name = "mic \"one\" & <two>".to_owned();
        let pics_text = pics.to_toml().unwrap();
        let page = render(&report_with(failing()), &pics, &pics_text, &knowledge);

        assert!(page.starts_with("<!DOCTYPE html>"));
        assert!(page.contains("<span class=\"verdict v-fail\">FAIL</span>"));
        assert!(page.contains("2.005 s"));
        assert!(page.contains("&lt;script&gt;alert(&#39;asCapable&#39;)&lt;/script&gt;"));
        assert!(!page.contains("<script>"));
        assert!(page.contains("simulated DUT &lt;fault&gt;"));
        assert!(page.contains("mic &quot;one&quot; &amp; &lt;two&gt;"));
        assert!(page.contains("1 result blocks certification"));
        assert!(page.contains("captures/CORE-03.1.pcapng"));
    }

    #[test]
    fn sets_code_spans_as_code() {
        assert_eq!(
            prose("Sends `Pdelay_Resp` <soon>"),
            "Sends <code>Pdelay_Resp</code> &lt;soon&gt;"
        );
        assert_eq!(prose("a ` b"), "a ` b");
        assert_eq!(prose("`<x>`"), "<code>&lt;x&gt;</code>");
    }

    #[test]
    fn needs_nothing_from_outside() {
        let knowledge = Knowledge::builtin().unwrap();
        let pics = Pics::endpoint();
        let page = render(&report_with(failing()), &pics, "", &knowledge);
        for external in [
            "<script", "<link", "<img", "src=", "@import", "url(", "http://", "https://",
        ] {
            assert!(!page.contains(external), "the page has {external}");
        }
    }

    #[test]
    fn shows_coverage_with_the_rows_that_have_no_test() {
        let knowledge = Knowledge::builtin().unwrap();
        let pics = Pics::endpoint();
        let page = render(&report_with(failing()), &pics, "", &knowledge);
        let core = knowledge.profile("avb_core").unwrap();
        assert!(page.contains(&format!("{} {}", escape(&core.name), escape(&core.version))));
        for requirement in &core.requirements {
            assert!(
                page.contains(&format!("<td class=\"id\">{}</td>", requirement.id)),
                "{} is missing from the coverage",
                requirement.id
            );
        }
        for entry in &knowledge.untested {
            let Some((profile, _)) = knowledge.requirement(entry.requirement) else {
                continue;
            };
            if pics.claims(&profile.key) {
                let label = knowledge
                    .covered(entry.requirement)
                    .label()
                    .unwrap_or_default();
                assert!(page.contains(&verdict_badge(label)));
            }
        }
    }
}
