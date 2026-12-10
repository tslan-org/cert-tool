//! The values a result rests on, computed again from its capture.
//!
//! A test says how by an entry here: a function that reads the frames of
//! its capture as the test read them, and gives back the verdict and the
//! numbers its summary must hold. `verify` runs it on each result of that
//! test, so a result that its own capture does not bear out fails the
//! check. A test with no entry here has only its capture checked.

use tslan_cert_engine::record::{Capture, Direction, RecordedFrame};
use tslan_cert_engine::{MILLISECOND, Nanos, SECOND, Verdict, milliseconds};

use crate::TestResult;

/// What a capture says a result should be: its verdict, and numbers its
/// summary must hold, as the test writes them.
#[derive(Debug, Clone, PartialEq)]
pub struct Recomputed {
    pub verdict: Verdict,
    pub values: Vec<String>,
}

/// Computes a result's values again from its capture, or says why it
/// cannot.
pub type Recompute = fn(&Capture, &TestResult) -> Result<Recomputed, String>;

/// How to compute a test's values again, if the test says how.
pub fn recompute(test: &str) -> Option<Recompute> {
    match test {
        "CORE-01.1" => Some(pdelay_intervals),
        "CORE-04.1" => Some(pdelay_turnaround),
        _ => None,
    }
}

/// Checks a result against what its capture says: the same verdict, and
/// each value in its summary. Gives back a note of what was checked, or
/// what does not agree.
pub fn check(
    recompute: Recompute,
    capture: &Capture,
    result: &TestResult,
) -> Result<String, String> {
    let recomputed = recompute(capture, result)?;
    if result.verdict != recomputed.verdict.label() {
        return Err(format!(
            "{} is {} in results.json, and its capture makes it {}",
            result.test,
            result.verdict,
            recomputed.verdict.label()
        ));
    }
    let words = tokens(&result.summary);
    for value in &recomputed.values {
        if !words.contains(&value.as_str()) {
            return Err(format!(
                "{}: its capture gives {value}, which its summary \"{}\" does not hold",
                result.test, result.summary
            ));
        }
    }
    Ok(format!(
        "{} {} with {} from its capture",
        result.test,
        recomputed.verdict.label(),
        recomputed.values.join(", ")
    ))
}

/// The words and numbers of a summary.
fn tokens(summary: &str) -> Vec<&str> {
    summary
        .split(|character: char| {
            !(character.is_alphanumeric() || character == '.' || character == '-')
        })
        .map(|token| token.trim_end_matches('.'))
        .filter(|token| !token.is_empty())
        .collect()
}

const ETHERTYPE_GPTP: u16 = 0x88f7;
const PDELAY_REQ: u8 = 0x2;
const PDELAY_RESP: u8 = 0x3;

/// A gPTP message in a frame: its type, sequence ID, source port
/// identity and logMessageInterval.
struct GptpHeader<'a> {
    message_type: u8,
    sequence: u16,
    source: &'a [u8],
    log_interval: i8,
    payload: &'a [u8],
}

fn gptp(recorded: &RecordedFrame) -> Option<GptpHeader<'_>> {
    let payload = &recorded.frame.payload;
    if recorded.frame.ethertype != ETHERTYPE_GPTP || payload.len() < 34 {
        return None;
    }
    Some(GptpHeader {
        message_type: payload[0] & 0x0f,
        sequence: u16::from_be_bytes([payload[30], payload[31]]),
        source: &payload[20..30],
        log_interval: i8::from_be_bytes([payload[33]]),
        payload,
    })
}

/// The time an evidence line names, on the tester's clock.
fn evidence_time(result: &TestResult, note: &str) -> Result<Nanos, String> {
    let started = result
        .started_ns
        .ok_or_else(|| format!("{} gives no start time", result.test))?;
    let line = result
        .evidence
        .iter()
        .find(|line| line.note == note)
        .ok_or_else(|| format!("{} has no \"{note}\" evidence", result.test))?;
    Ok(Nanos::from(started) + (line.seconds * SECOND as f64).round() as Nanos)
}

/// CORE-01.1: the DUT's Pdelay_Req intervals in the 30 s after the link
/// came up.
fn pdelay_intervals(capture: &Capture, result: &TestResult) -> Result<Recomputed, String> {
    const OBSERVE: Nanos = 30 * SECOND;
    const MINIMUM: Nanos = 900 * MILLISECOND;
    const MAXIMUM: Nanos = 1500 * MILLISECOND;

    let start = evidence_time(result, "link up")?;
    let requests: Vec<(Nanos, i8)> = capture
        .frames
        .iter()
        .filter(|recorded| recorded.direction == Direction::Received)
        .filter(|recorded| recorded.time >= start && recorded.time <= start + OBSERVE)
        .filter_map(|recorded| {
            gptp(recorded)
                .filter(|header| header.message_type == PDELAY_REQ)
                .map(|header| (recorded.time, header.log_interval))
        })
        .collect();
    if requests.len() < 2 {
        return Ok(Recomputed {
            verdict: Verdict::Fail,
            values: vec![requests.len().to_string()],
        });
    }
    if let Some((_, log)) = requests.iter().find(|(_, log)| *log > 0) {
        return Ok(Recomputed {
            verdict: Verdict::Fail,
            values: vec![log.to_string()],
        });
    }
    let mut at_default = Vec::new();
    for pair in requests.windows(2) {
        let [(previous, previous_log), (time, log)] = [pair[0], pair[1]];
        let interval = time - previous;
        let shown = format!("{:.1}", milliseconds(interval));
        if interval > MAXIMUM {
            return Ok(Recomputed {
                verdict: Verdict::Fail,
                values: vec![shown],
            });
        }
        if previous_log == 0 && log == 0 {
            if interval < MINIMUM {
                return Ok(Recomputed {
                    verdict: Verdict::Fail,
                    values: vec![shown],
                });
            }
            at_default.push(interval);
        }
    }
    let (Some(shortest), Some(longest)) = (at_default.iter().min(), at_default.iter().max()) else {
        return Ok(Recomputed {
            verdict: Verdict::Pass,
            values: vec![requests.len().to_string()],
        });
    };
    Ok(Recomputed {
        verdict: Verdict::Pass,
        values: vec![
            at_default.len().to_string(),
            format!("{:.1}", milliseconds(*shortest)),
            format!("{:.1}", milliseconds(*longest)),
        ],
    })
}

/// CORE-04.1: how long the DUT took to answer the tester's first 10
/// Pdelay_Req, from the request leaving to its Pdelay_Resp arriving.
fn pdelay_turnaround(capture: &Capture, _result: &TestResult) -> Result<Recomputed, String> {
    const REQUESTS: usize = 10;
    const LIMIT: Nanos = 15 * MILLISECOND;

    let sent: Vec<(&[u8], u16, Nanos)> = capture
        .frames
        .iter()
        .filter(|recorded| recorded.direction == Direction::Sent)
        .filter_map(|recorded| {
            gptp(recorded)
                .filter(|header| header.message_type == PDELAY_REQ)
                .map(|header| (header.source, header.sequence, recorded.time))
        })
        .take(REQUESTS)
        .collect();
    let responses: Vec<(&[u8], u16, Nanos)> = capture
        .frames
        .iter()
        .filter(|recorded| recorded.direction == Direction::Received)
        .filter_map(|recorded| {
            let header = gptp(recorded).filter(|header| header.message_type == PDELAY_RESP)?;
            let requesting = header.payload.get(44..54)?;
            Some((requesting, header.sequence, recorded.time))
        })
        .collect();
    if sent.is_empty() {
        return Ok(Recomputed {
            verdict: Verdict::Inconclusive,
            values: Vec::new(),
        });
    }
    let mut unanswered = 0;
    let mut longest: Option<Nanos> = None;
    for (identity, sequence, sent_at) in &sent {
        let Some((_, _, arrived)) = responses
            .iter()
            .find(|(requesting, answered, _)| requesting == identity && answered == sequence)
        else {
            unanswered += 1;
            continue;
        };
        let turnaround = arrived - sent_at;
        longest = Some(longest.map_or(turnaround, |longest| longest.max(turnaround)));
    }
    if unanswered > 0 {
        return Ok(Recomputed {
            verdict: Verdict::Fail,
            values: vec![unanswered.to_string(), sent.len().to_string()],
        });
    }
    let Some(longest) = longest else {
        return Ok(Recomputed {
            verdict: Verdict::Inconclusive,
            values: Vec::new(),
        });
    };
    let shown = format!("{:.3}", milliseconds(longest));
    if longest > LIMIT {
        return Ok(Recomputed {
            verdict: Verdict::Fail,
            values: vec![shown],
        });
    }
    Ok(Recomputed {
        verdict: Verdict::Pass,
        values: vec![sent.len().to_string(), shown],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tslan_cert_engine::{Frame, MacAddress};

    fn pdelay(message_type: u8, sequence: u16, source: u8, requesting: u8) -> Frame {
        let mut payload = vec![0u8; 54];
        payload[0] = 0x10 | message_type;
        payload[20..30].fill(source);
        payload[30..32].copy_from_slice(&sequence.to_be_bytes());
        payload[44..54].fill(requesting);
        Frame {
            destination: MacAddress([0x01, 0x80, 0xc2, 0, 0, 0x0e]),
            source: MacAddress([2, 0, 0, 0, 0, source]),
            ethertype: ETHERTYPE_GPTP,
            payload,
        }
    }

    fn exchange(capture: &mut Capture, sequence: u16, sent_at: Nanos, turnaround: Nanos) {
        capture.frames.push(RecordedFrame {
            time: sent_at,
            port: 0,
            direction: Direction::Sent,
            frame: pdelay(PDELAY_REQ, sequence, 1, 0),
            cut_from: None,
        });
        capture.frames.push(RecordedFrame {
            time: sent_at + turnaround,
            port: 0,
            direction: Direction::Received,
            frame: pdelay(PDELAY_RESP, sequence, 9, 1),
            cut_from: None,
        });
    }

    fn result(verdict: &str, summary: &str) -> TestResult {
        TestResult {
            test: "CORE-04.1".to_owned(),
            requirement: "CORE-04".to_owned(),
            requirement_text: String::new(),
            reference: String::new(),
            title: String::new(),
            verdict: verdict.to_owned(),
            summary: summary.to_owned(),
            evidence: Vec::new(),
            seconds: 11.0,
            started_ns: Some(0),
            capture: None,
        }
    }

    fn turnaround_capture() -> Capture {
        let mut capture = Capture::default();
        for sequence in 0..10u16 {
            let turnaround = if sequence == 4 { 201_000 } else { 150_000 };
            exchange(
                &mut capture,
                sequence,
                Nanos::from(sequence) * SECOND,
                turnaround,
            );
        }
        capture
    }

    #[test]
    fn agrees_with_a_true_result() {
        let check = check(
            pdelay_turnaround,
            &turnaround_capture(),
            &result("PASS", "answered 10 Pdelay_Req, the slowest in 0.201 ms"),
        );
        assert!(check.is_ok(), "{check:?}");
    }

    #[test]
    fn finds_a_changed_value_or_verdict() {
        let capture = turnaround_capture();
        let changed = check(
            pdelay_turnaround,
            &capture,
            &result("PASS", "answered 10 Pdelay_Req, the slowest in 0.150 ms"),
        );
        assert!(changed.unwrap_err().contains("0.201"));
        let flipped = check(
            pdelay_turnaround,
            &capture,
            &result(
                "FAIL",
                "a Pdelay_Resp 0.201 ms after its request, over 15 ms",
            ),
        );
        assert!(flipped.unwrap_err().contains("its capture makes it PASS"));
    }

    #[test]
    fn counts_unanswered_requests() {
        let mut capture = turnaround_capture();
        capture.frames.retain(|recorded| {
            gptp(recorded).is_some_and(|header| header.sequence != 7)
                || recorded.direction == Direction::Sent
        });
        let check = check(
            pdelay_turnaround,
            &capture,
            &result("FAIL", "1 of 10 Pdelay_Req unanswered"),
        );
        assert!(check.is_ok(), "{check:?}");
    }

    #[test]
    fn reads_summaries_as_words() {
        assert_eq!(
            tokens("29 intervals at 1 s, 1000.0 to 1000.0 ms."),
            vec![
                "29",
                "intervals",
                "at",
                "1",
                "s",
                "1000.0",
                "to",
                "1000.0",
                "ms"
            ]
        );
        assert_eq!(
            tokens("link delay -40 ns"),
            vec!["link", "delay", "-40", "ns"]
        );
    }
}
