//! tslan-cert: conformance tests for the tsLAN profiles.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tslan_cert_catalog::Profile;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{Verdict, plural};
use tslan_cert_report::{RunReport, TestResult};
use tslan_cert_suites::{Pics, TestCase};
use tslan_faulty_dut::{Fault, FaultyDut};

/// Prints a line, as `println!` does, but ends the program with the
/// status a shell gives a broken pipe, rather than a panic, once whatever
/// reads the output has gone, as `head` does.
macro_rules! say {
    ($($argument:tt)*) => {{
        use std::io::Write as _;
        if writeln!(std::io::stdout(), $($argument)*).is_err() {
            std::process::exit(141);
        }
    }};
}

#[derive(Parser)]
#[command(
    name = "tslan-cert",
    version,
    about = "Conformance tests for the tsLAN profiles"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Lists every test, the requirement it checks and how it sees it.
    List,
    /// Shows which requirements of each profile have tests.
    Coverage {
        /// Only this profile, such as avb_core.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Runs tests, all of them or those named (CORE-04.1, or CORE-04 for
    /// every test of that requirement).
    Run {
        /// Runs against the built-in simulated device instead of a port.
        #[arg(long)]
        sim: bool,
        /// Makes the simulated device break one requirement (see `faults`).
        #[arg(long, requires = "sim")]
        fault: Option<String>,
        /// The DUT implements the AVB Lite Profile.
        #[arg(long)]
        avb_lite: bool,
        /// Where to write results.json.
        #[arg(long, default_value = "tslan-cert-results")]
        out: PathBuf,
        /// Tests to run, by test ID (CORE-04.1) or requirement ID (CORE-04).
        tests: Vec<String>,
    },
    /// Lists the faults the simulated device can be given.
    Faults,
}

fn profiles() -> Result<Vec<Profile>, String> {
    tslan_cert_catalog::builtin()
        .map_err(|error| format!("an embedded profile does not read: {error}"))
}

fn list() -> ExitCode {
    say!(
        "{:<10} {:<8} {:<42} {:<32} {:>6}",
        "TEST",
        "REQ",
        "TITLE",
        "SEES",
        "TIME"
    );
    for case in tslan_cert_suites::all() {
        say!(
            "{:<10} {:<8} {:<42} {:<32} {:>5}s",
            case.id,
            case.requirement,
            case.title,
            case.observes.describe(),
            case.duration_seconds
        );
    }
    ExitCode::SUCCESS
}

fn coverage(only: Option<&str>) -> Result<ExitCode, String> {
    let tests = tslan_cert_suites::all();
    for profile in profiles()? {
        if only.is_some_and(|key| key != profile.key) {
            continue;
        }
        say!("{} {}", profile.name, profile.version);
        let mut covered = 0;
        for requirement in &profile.requirements {
            let names: Vec<&str> = tests
                .iter()
                .filter(|case| case.requirement == requirement.id)
                .map(|case| case.id)
                .collect();
            if !names.is_empty() {
                covered += 1;
            }
            let status = if names.is_empty() {
                "not yet".to_owned()
            } else {
                names.join(", ")
            };
            say!(
                "  {:<8} {:<12} {}",
                requirement.id,
                status,
                requirement.text
            );
        }
        say!(
            "  {covered} of {} requirements have tests\n",
            profile.requirements.len()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn faults() -> ExitCode {
    for fault in Fault::ALL {
        say!(
            "{:<28} {:<8} {}",
            fault.name(),
            fault.requirement(),
            fault.describe()
        );
    }
    ExitCode::SUCCESS
}

/// The tests named, by test ID or requirement ID, or all of them.
fn select(names: &[String]) -> Result<Vec<&'static TestCase>, String> {
    let all = tslan_cert_suites::all();
    if names.is_empty() {
        return Ok(all);
    }
    let mut selected: Vec<&'static TestCase> = Vec::new();
    for name in names {
        let matching: Vec<_> = all
            .iter()
            .filter(|case| {
                case.id.eq_ignore_ascii_case(name) || case.requirement.eq_ignore_ascii_case(name)
            })
            .collect();
        if matching.is_empty() {
            return Err(format!(
                "no test or requirement {name} (see `tslan-cert list`)"
            ));
        }
        for case in matching {
            if !selected.iter().any(|chosen| chosen.id == case.id) {
                selected.push(case);
            }
        }
    }
    Ok(selected)
}

fn run(
    sim: bool,
    fault: Option<&str>,
    pics: &Pics,
    out: &std::path::Path,
    names: &[String],
) -> Result<ExitCode, String> {
    if !sim {
        return Err("runs on a network port are not ready yet: use --sim to run against the built-in simulated device".to_owned());
    }
    let fault = match fault {
        None => None,
        Some(name) => Some(
            Fault::from_name(name)
                .ok_or_else(|| format!("no fault {name} (see `tslan-cert faults`)"))?,
        ),
    };
    let cases = select(names)?;
    let profiles = profiles()?;
    let dut = match fault {
        None => "simulated DUT, no fault".to_owned(),
        Some(fault) => format!(
            "simulated DUT, fault {}: {}",
            fault.name(),
            fault.describe()
        ),
    };
    let cable_seconds: u32 = cases.iter().map(|case| case.duration_seconds).sum();
    say!("{dut}");
    say!(
        "{}, about {cable_seconds} s on a cable\n",
        plural(cases.len(), "test", "tests")
    );

    let mut report = RunReport {
        tool: "tslan-cert".to_owned(),
        tool_version: env!("CARGO_PKG_VERSION").to_owned(),
        dut,
        profiles_source: tslan_cert_catalog::SOURCE.trim().to_owned(),
        results: Vec::new(),
    };
    for case in cases {
        let mut harness = SimHarness::new(Box::new(FaultyDut::new(fault)), SimConfig::default());
        let test_run = tslan_cert_suites::run(case, &mut harness, pics);
        let requirement = profiles
            .iter()
            .find_map(|profile| profile.requirement(case.requirement));
        let result = TestResult::new(
            case.id,
            case.requirement,
            requirement.map_or("", |requirement| requirement.text.as_str()),
            requirement.map_or("", |requirement| requirement.reference.as_str()),
            case.title,
            test_run.started,
            &test_run.outcome,
        );
        say!("{}", result.line());
        if test_run.outcome.verdict != Verdict::Pass {
            say!("{}", result.details().trim_end_matches('\n'));
        }
        report.results.push(result);
    }
    say!("\n{}", report.totals());

    std::fs::create_dir_all(out)
        .map_err(|error| format!("cannot make {}: {error}", out.display()))?;
    let path = out.join("results.json");
    std::fs::write(&path, report.to_json())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    say!("results in {}", path.display());
    Ok(if report.count(Verdict::Fail) > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List => Ok(list()),
        Command::Coverage { profile } => coverage(profile.as_deref()),
        Command::Faults => Ok(faults()),
        Command::Run {
            sim,
            fault,
            avb_lite,
            out,
            tests,
        } => run(sim, fault.as_deref(), &Pics { avb_lite }, &out, &tests),
    };
    result.unwrap_or_else(|message| {
        eprintln!("tslan-cert: {message}");
        ExitCode::from(2)
    })
}
