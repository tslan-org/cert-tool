//! Runs tests on several test ports at once, or plays the simulated DUT
//! on several ports: for trying the bridge tests on veth pairs while
//! `tslan-cert run` takes one port.
//!
//! ```text
//! bridge_ports run --ports tester0,tester1,tester2,tester3 [--pics FILE] [TEST...]
//! bridge_ports sim-dut --ports dut0,dut1,dut2,dut3 [--pics FILE] [--fault NAME]
//! ```
//!
//! Test port `i` in `run` is cabled to DUT port `i`. TEST is the start
//! of the IDs of the tests to run: a test ID (ROBO-05.1), a requirement
//! ID (ROBO-05) or a profile's prefix (ROBO); with none, every test runs.
//! `scripts/try-bridge-on-veth.sh` sets up the links and runs both.

use std::path::PathBuf;
use std::process::ExitCode;

/// What the command line asks for.
struct Options {
    command: String,
    ports: Vec<String>,
    pics: Option<PathBuf>,
    fault: Option<String>,
    tests: Vec<String>,
}

const USAGE: &str = "usage: bridge_ports run --ports A,B,... [--pics FILE] [TEST...]\n       \
    bridge_ports sim-dut --ports A,B,... [--pics FILE] [--fault NAME]";

fn parse() -> Result<Options, String> {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().ok_or(USAGE)?;
    if command != "run" && command != "sim-dut" {
        return Err(USAGE.to_owned());
    }
    let mut options = Options {
        command,
        ports: Vec::new(),
        pics: None,
        fault: None,
        tests: Vec::new(),
    };
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--ports" => {
                options.ports = value()?.split(',').map(str::to_owned).collect();
            }
            "--pics" => options.pics = Some(PathBuf::from(value()?)),
            "--fault" => options.fault = Some(value()?),
            _ if argument.starts_with("--") => return Err(USAGE.to_owned()),
            _ => options.tests.push(argument),
        }
    }
    if options.ports.is_empty() {
        return Err("name the ports with --ports".to_owned());
    }
    Ok(options)
}

fn main() -> ExitCode {
    match parse().and_then(run) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("bridge_ports: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(target_os = "linux")]
fn run(options: Options) -> Result<ExitCode, String> {
    use tslan_cert_engine::port::{PortHarness, Timing};
    use tslan_cert_engine::{Nanos, Pics, SECOND, Verdict};
    use tslan_faulty_dut::Fault;

    let fault = match options.fault.as_deref() {
        None => None,
        Some(name) => Some(Fault::from_name(name).ok_or(format!("there is no fault {name}"))?),
    };
    let pics = match &options.pics {
        Some(path) => Pics::load(path).map_err(|error| format!("{}: {error}", path.display()))?,
        None => fault.map_or_else(Pics::endpoint, Fault::pics),
    };
    let names: Vec<&str> = options.ports.iter().map(String::as_str).collect();
    let mut harness = PortHarness::open(&names)
        .map_err(|error| format!("cannot open {}: {error}", names.join(",")))?;
    println!("{}", harness.timing().describe());

    if options.command == "sim-dut" {
        let software_time = harness.timing() == Timing::Software;
        let mut device = tslan_faulty_dut::device(&pics, fault, software_time);
        println!(
            "playing the simulated DUT on {}, {}, until stopped",
            names.join(", "),
            fault.map_or("no fault".to_owned(), |fault| format!(
                "fault {}",
                fault.name()
            ))
        );
        harness
            .serve(device.as_mut(), Nanos::MAX)
            .map_err(|error| format!("the simulated DUT stopped: {error}"))?;
        return Ok(ExitCode::SUCCESS);
    }

    let cases: Vec<_> = tslan_cert_suites::all()
        .into_iter()
        .filter(|case| {
            options.tests.is_empty()
                || options.tests.iter().any(|wanted| {
                    case.id
                        .to_ascii_uppercase()
                        .starts_with(&wanted.to_ascii_uppercase())
                })
        })
        .collect();
    let mut failed = false;
    // Verdict's order is the totals' order: PASS, FAIL, WARN, and so on.
    let mut counts: std::collections::BTreeMap<Verdict, usize> = Default::default();
    for case in cases {
        let test_run = tslan_cert_suites::run(case, &mut harness, &pics);
        let outcome = &test_run.outcome;
        println!(
            "{:<10} {:<13} {:<42} {}",
            case.id, outcome.verdict, case.title, outcome.summary
        );
        *counts.entry(outcome.verdict).or_default() += 1;
        // As `tslan-cert run`: only a FAIL fails the run, and an
        // INCONCLUSIVE shows its evidence too.
        failed |= outcome.verdict == Verdict::Fail;
        if matches!(outcome.verdict, Verdict::Fail | Verdict::Inconclusive) {
            for evidence in &outcome.evidence {
                let seconds = (evidence.time - test_run.started) as f64 / SECOND as f64;
                println!("    at {seconds:.3} s: {}", evidence.note);
            }
        }
    }
    let totals: Vec<String> = counts
        .iter()
        .map(|(verdict, count)| format!("{count} {verdict}"))
        .collect();
    println!("\n{}", totals.join(", "));
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(not(target_os = "linux"))]
fn run(_options: Options) -> Result<ExitCode, String> {
    Err("network ports need Linux for now".to_owned())
}
