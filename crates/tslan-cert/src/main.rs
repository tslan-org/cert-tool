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
        /// The test port the DUT is cabled to, such as enp5s0.
        #[arg(long, value_name = "INTERFACE", required_unless_present = "sim")]
        port: Option<String>,
        /// Runs against the built-in simulated device instead of a port.
        #[arg(long, conflicts_with = "port")]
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
    /// Plays the simulated device on a port, until stopped: a DUT for
    /// trying tslan-cert on the other end of a link, such as a virtual one.
    SimDut {
        /// The port to play it on.
        #[arg(long, value_name = "INTERFACE")]
        port: String,
        /// Makes it break one requirement (see `faults`).
        #[arg(long)]
        fault: Option<String>,
    },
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

/// When the program is stopped, by Ctrl+C or a signal to end it, brings
/// back up any link the tests took down, before it ends.
#[cfg(target_os = "linux")]
fn restore_links_when_stopped() -> Result<(), String> {
    ctrlc::set_handler(|| {
        let mut restored = Vec::new();
        for result in tslan_cert_engine::port::stop_and_restore_links() {
            match result {
                Ok(name) => restored.push(name),
                Err(error) => eprintln!("tslan-cert: {error}"),
            }
        }
        if restored.is_empty() {
            eprintln!("tslan-cert: stopped");
        } else {
            eprintln!(
                "tslan-cert: stopped, and brought the link on {} back up",
                restored.join(", ")
            );
        }
        std::process::exit(130);
    })
    .map_err(|error| format!("cannot watch for Ctrl+C: {error}"))
}

/// What a run tests.
enum Target<'a> {
    /// The built-in simulated device, with a fault or none.
    Sim(Option<Fault>),
    /// The device cabled to a tester port.
    Port(&'a str),
}

/// The harness the tests of a run share: a port's, opened once. The
/// simulated device starts afresh for each test instead.
enum Shared {
    Sim(Option<Fault>),
    #[cfg(target_os = "linux")]
    Port(Box<tslan_cert_engine::port::PortHarness>),
}

impl Shared {
    /// Opens the harness, and prints what it runs against.
    fn open(target: &Target) -> Result<(Self, String), String> {
        match target {
            Target::Sim(fault) => {
                let dut = match fault {
                    None => "simulated DUT, no fault".to_owned(),
                    Some(fault) => format!(
                        "simulated DUT, fault {}: {}",
                        fault.name(),
                        fault.describe()
                    ),
                };
                say!("{dut}");
                Ok((Self::Sim(*fault), dut))
            }
            #[cfg(target_os = "linux")]
            Target::Port(interface) => {
                restore_links_when_stopped()?;
                let mut harness = tslan_cert_engine::port::PortHarness::open(&[interface])
                    .map_err(|error| format!("cannot test on {interface}: {error}"))?;
                say!("the DUT cabled to {interface}");
                say!("{}", harness.timing().describe());
                let mut atdecc = tslan_cert_engine::atdecc::Atdecc::new(&harness);
                match atdecc.entity(&mut harness, 0) {
                    Ok(entity) => say!("{entity}"),
                    Err(error) => {
                        say!("{error}: the tests that need the DUT's state will be INCONCLUSIVE")
                    }
                }
                Ok((
                    Self::Port(Box::new(harness)),
                    format!("the DUT cabled to {interface}"),
                ))
            }
            #[cfg(not(target_os = "linux"))]
            Target::Port(_) => Err("network ports need Linux for now".to_owned()),
        }
    }

    fn run(&mut self, case: &TestCase, pics: &Pics) -> tslan_cert_suites::TestRun {
        match self {
            Self::Sim(fault) => {
                let mut harness =
                    SimHarness::new(Box::new(FaultyDut::new(*fault)), SimConfig::default());
                tslan_cert_suites::run(case, &mut harness, pics)
            }
            #[cfg(target_os = "linux")]
            Self::Port(harness) => tslan_cert_suites::run(case, harness.as_mut(), pics),
        }
    }

    /// What to warn about once the tests have run.
    fn warning(&self) -> Option<String> {
        match self {
            Self::Sim(_) => None,
            #[cfg(target_os = "linux")]
            Self::Port(harness) => (harness.unstamped() > 0).then(|| {
                format!(
                    "{} the port did not stamp were timed by the system clock, so the times are suspect",
                    plural(
                        usize::try_from(harness.unstamped()).unwrap_or(usize::MAX),
                        "frame",
                        "frames"
                    )
                )
            }),
        }
    }
}

fn run(
    target: &Target,
    pics: &Pics,
    out: &std::path::Path,
    names: &[String],
) -> Result<ExitCode, String> {
    let cases = select(names)?;
    let profiles = profiles()?;
    let (mut shared, dut) = Shared::open(target)?;
    let cable_seconds: u32 = cases.iter().map(|case| case.duration_seconds).sum();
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
        let test_run = shared.run(case, pics);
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
    if let Some(warning) = shared.warning() {
        say!("warning: {warning}");
    }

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

fn fault(name: Option<&str>) -> Result<Option<Fault>, String> {
    name.map(|name| {
        Fault::from_name(name).ok_or_else(|| format!("no fault {name} (see `tslan-cert faults`)"))
    })
    .transpose()
}

#[cfg(target_os = "linux")]
fn sim_dut(interface: &str, fault_name: Option<&str>) -> Result<ExitCode, String> {
    use tslan_cert_engine::port::{PortHarness, Timing};

    let fault = fault(fault_name)?;
    let mut harness = PortHarness::open(&[interface])
        .map_err(|error| format!("cannot play the simulated DUT on {interface}: {error}"))?;
    let mut device = if harness.timing() == Timing::Software {
        FaultyDut::on_software_time(fault)
    } else {
        FaultyDut::new(fault)
    };
    say!(
        "playing the simulated DUT on {interface}, {}, until stopped",
        fault.map_or("no fault".to_owned(), |fault| format!(
            "fault {}",
            fault.name()
        ))
    );
    say!("{}", harness.timing().describe());
    harness
        .serve(&mut device, tslan_cert_engine::Nanos::MAX)
        .map_err(|error| format!("the simulated DUT stopped: {error}"))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(target_os = "linux"))]
fn sim_dut(_interface: &str, _fault: Option<&str>) -> Result<ExitCode, String> {
    Err("network ports need Linux for now".to_owned())
}

fn target<'a>(port: Option<&'a str>, sim: bool, fault: Option<&str>) -> Result<Target<'a>, String> {
    if sim {
        return Ok(Target::Sim(self::fault(fault)?));
    }
    port.map(Target::Port)
        .ok_or_else(|| "name the port the DUT is cabled to with --port, or use --sim".to_owned())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List => Ok(list()),
        Command::Coverage { profile } => coverage(profile.as_deref()),
        Command::Faults => Ok(faults()),
        Command::SimDut { port, fault } => sim_dut(&port, fault.as_deref()),
        Command::Run {
            port,
            sim,
            fault,
            avb_lite,
            out,
            tests,
        } => target(port.as_deref(), sim, fault.as_deref())
            .and_then(|target| run(&target, &Pics { avb_lite }, &out, &tests)),
    };
    result.unwrap_or_else(|message| {
        eprintln!("tslan-cert: {message}");
        ExitCode::from(2)
    })
}
