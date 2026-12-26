//! tslan-cert: conformance tests for the tsLAN profiles.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{Harness, Verdict, plural};
use tslan_cert_report::bundle::Bundle;
use tslan_cert_report::coverage::Covered;
use tslan_cert_report::{DutIdentity, Knowledge, RecordedRun, RunReport, TimeStamps};
use tslan_cert_suites::{OperatorNeed, Pics, TestCase};
use tslan_faulty_dut::Fault;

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

mod analyze_wireless;
mod discover;
mod doctor;
/// `run --quick` takes the tests shorter than this on a cable.
const QUICK_SECONDS: u32 = 15;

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
    /// every test of that requirement), and writes the results, the
    /// report, the captures and the manifest into a bundle.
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
        /// The DUT's PICS, a TOML file that says what it is and does. Without
        /// it, the DUT is taken to be an AVB Core talker and listener.
        #[arg(long, value_name = "FILE")]
        pics: Option<PathBuf>,
        /// The DUT implements the AVB Lite Profile.
        #[arg(long)]
        avb_lite: bool,
        /// Only the tests that take under 15 s on a cable, for a quick try.
        #[arg(long)]
        quick: bool,
        /// A certification run: every test, on a port with hardware time
        /// stamps, with the PICS from --pics; the bundle is for submitting.
        #[arg(
            long,
            requires = "pics",
            requires = "port",
            conflicts_with_all = ["sim", "fault", "quick", "tests", "avb_lite"]
        )]
        certify: bool,
        /// The bundle's folder: results.json, report.html, junit.xml,
        /// pics.toml, manifest.json and the captures.
        #[arg(long, default_value = "tslan-cert-results")]
        out: PathBuf,
        /// The ALSA capture device, such as plughw:1,0, that records the DUT's audio outputs.
        #[arg(long, value_name = "DEVICE")]
        audio_in: Option<String>,
        /// The channels --audio-in records, up to 8 (default 2).
        #[arg(
            long,
            value_name = "N",
            requires = "audio_in",
            value_parser = clap::value_parser!(u16).range(1..=8)
        )]
        audio_in_channels: Option<u16>,
        /// Tests to run, by test ID (CORE-04.1) or requirement ID (CORE-04).
        tests: Vec<String>,
    },
    /// Runs the AVB Wireless checks on a capture of the air, taken with a
    /// monitor-mode card beside the DUT, and on a capture of an access
    /// point's wired port taken at the same time.
    AnalyzeWireless {
        /// The capture of the air, pcap or pcapng with radiotap headers.
        capture: PathBuf,
        /// The DUT's PICS: its roles, and the `[wireless]` table. Not
        /// with --bundle, which takes the bundle's own.
        #[arg(
            long,
            value_name = "FILE",
            required_unless_present = "bundle",
            conflicts_with = "bundle"
        )]
        pics: Option<PathBuf>,
        /// A capture of the access point's wired port, for the checks that
        /// compare the two sides.
        #[arg(long, value_name = "CAPTURE")]
        wired: Option<PathBuf>,
        /// Also writes the results to this file, as JSON.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Adds the results and the captures to the bundle a run wrote
        /// in this folder, with its PICS, for certification.
        #[arg(long, value_name = "FOLDER")]
        bundle: Option<PathBuf>,
    },
    /// Checks a bundle, as the certifications repository does: its
    /// manifest and hashes, the tool release, coverage of the claimed
    /// profiles, the verdicts, the evidence in its captures, and its size.
    /// Exits 0 when it passes, 1 when a check fails, 2 when it cannot be
    /// read.
    Verify {
        /// The bundle's folder.
        bundle: PathBuf,
        /// Prints the result as JSON.
        #[arg(long)]
        json: bool,
        /// Prints the result as a Markdown summary, for a CI job's summary.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Skips the check that the tool version is a release and the run a
        /// certification run, for testing.
        #[arg(long)]
        allow_unreleased: bool,
    },
    /// Lists the faults the simulated device can be given.
    Faults,
    /// Checks that the tester's ports are ready for a run: the link, the
    /// PTP hardware clock, privileges, and other programs on the port.
    Doctor {
        /// A tester port; give it again for each port of a bridge test.
        #[arg(long = "port", value_name = "INTERFACE", required = true)]
        ports: Vec<String>,
    },
    /// Watches the DUT on the cable and proposes its PICS, for you to
    /// check before a run.
    Discover {
        /// The tester port the DUT is cabled to.
        #[arg(long, value_name = "INTERFACE", conflicts_with = "sim")]
        port: Option<String>,
        /// Discover the built-in simulated device instead.
        #[arg(long)]
        sim: bool,
        /// Gives the simulated device a fault (see `faults`).
        #[arg(long, requires = "sim")]
        fault: Option<String>,
        /// How long to watch, in seconds.
        #[arg(long, default_value_t = 10)]
        seconds: u32,
        /// Where to write the proposed PICS.
        #[arg(long, default_value = "pics.toml")]
        out: PathBuf,
        /// Replace the file if it is there.
        #[arg(long)]
        force: bool,
    },
    /// Plays the simulated device on a port, until stopped: a DUT for
    /// trying tslan-cert on the other end of a link, such as a virtual one.
    SimDut {
        /// The port to play it on.
        #[arg(long, value_name = "INTERFACE")]
        port: String,
        /// The PICS of the device to play, such as a bridge's.
        #[arg(long, value_name = "FILE")]
        pics: Option<PathBuf>,
        /// Makes it break one requirement (see `faults`).
        #[arg(long)]
        fault: Option<String>,
    },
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
    let knowledge = Knowledge::builtin()?;
    if let Some(key) = only
        && knowledge.profile(key).is_none()
    {
        return Err(format!("no profile {key} (see `tslan-cert coverage`)"));
    }
    for profile in &knowledge.profiles {
        if only.is_some_and(|key| key != profile.key) {
            continue;
        }
        say!("{} {}", profile.name, profile.version);
        let coverage = knowledge.coverage(profile);
        for (requirement, covered) in &coverage.rows {
            let status = match covered {
                Covered::Tests(tests) => tests.join(", "),
                Covered::Profile(key) => format!("BY {key}"),
                Covered::Declared(reason) => format!("DECLARED: {reason}"),
                Covered::NotTestable(reason) => format!("NOT TESTABLE: {reason}"),
                Covered::Captures(checks) => format!("CAPTURE: {}", checks.join(", ")),
                Covered::NotYet => "not yet".to_owned(),
            };
            say!(
                "  {:<8} {:<12} {}",
                requirement.id,
                status,
                requirement.described()
            );
        }
        say!("  {}\n", coverage.summary());
    }
    Ok(ExitCode::SUCCESS)
}

fn faults() -> ExitCode {
    for fault in Fault::all() {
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
    Sim {
        fault: Option<Fault>,
        /// The simulated audio input's channels; 0 for none.
        audio_inputs: u16,
    },
    #[cfg(target_os = "linux")]
    Port(Box<tslan_cert_engine::port::PortHarness>),
}

/// What a run says of the DUT.
struct Dut {
    /// What was tested, such as "the DUT cabled to enp5s0".
    description: String,
    /// What it reported of itself.
    identity: DutIdentity,
}

/// What the DUT's entity reports of itself: its ID, and the name and
/// firmware version of its ENTITY descriptor, read with READ_DESCRIPTOR.
#[cfg(target_os = "linux")]
fn read_identity(
    atdecc: &mut tslan_cert_engine::atdecc::Atdecc,
    harness: &mut dyn Harness,
    entity: &tslan_cert_engine::atdecc::Entity,
) -> DutIdentity {
    use atdecc::descriptor::EntityDescriptor;
    use atdecc::{AemCommandType, DescriptorType, aem};

    let mut identity = DutIdentity {
        entity_id: Some(format!("0x{:016x}", entity.id.0)),
        ..DutIdentity::default()
    };
    let payload = atdecc.command(
        harness,
        0,
        "READ_DESCRIPTOR",
        AemCommandType::READ_DESCRIPTOR,
        &|addressing, out| {
            aem::encode_read_descriptor(addressing, 0, DescriptorType::ENTITY, 0, out)
        },
    );
    // The response holds the configuration index and a reserved field,
    // then the descriptor.
    if let Ok(payload) = payload
        && let Some(descriptor) = payload.get(4..)
        && let Ok(descriptor) = EntityDescriptor::decode(descriptor)
    {
        let reported = |text: &str| (!text.trim().is_empty()).then(|| text.trim().to_owned());
        identity.entity_name = reported(descriptor.entity_name);
        identity.firmware = reported(descriptor.firmware_version);
    }
    identity
}

impl Shared {
    /// Opens the harness and prints what it runs against.
    fn open(target: &Target, audio_in: Option<AudioIn>) -> Result<(Self, Dut), String> {
        match target {
            Target::Sim(fault) => {
                let description = match fault {
                    None => "simulated DUT, no fault".to_owned(),
                    Some(fault) => format!(
                        "simulated DUT, fault {}: {}",
                        fault.name(),
                        fault.describe()
                    ),
                };
                say!("{description}");
                let audio_inputs = audio_in.map_or(0, |audio_in| audio_in.channels);
                if audio_inputs > 0 {
                    say!("a simulated audio input on the DUT's audio outputs 1 to {audio_inputs}");
                }
                Ok((
                    Self::Sim {
                        fault: *fault,
                        audio_inputs,
                    },
                    Dut {
                        description,
                        identity: DutIdentity::default(),
                    },
                ))
            }
            #[cfg(target_os = "linux")]
            Target::Port(interface) => {
                restore_links_when_stopped()?;
                let mut harness = tslan_cert_engine::port::PortHarness::open(&[interface])
                    .map_err(|error| format!("cannot test on {interface}: {error}"))?;
                harness.set_operator(TerminalOperator { lines: None });
                say!("the DUT cabled to {interface}");
                say!("{}", harness.timing().describe());
                if let Some(audio_in) = audio_in {
                    tslan_cert_engine::audio_input::AudioInput::check()?;
                    harness.set_audio_input(tslan_cert_engine::audio_input::AudioInput::new(
                        audio_in.device,
                        audio_in.channels,
                    ));
                    say!(
                        "audio input {}, its channels 1 to {1} on the DUT's audio outputs 1 to {1}",
                        audio_in.device,
                        audio_in.channels
                    );
                }
                let mut atdecc = tslan_cert_engine::atdecc::Atdecc::new(&harness);
                let identity = match atdecc.entity(&mut harness, 0) {
                    Ok(entity) => {
                        say!("{entity}");
                        let identity = read_identity(&mut atdecc, &mut harness, &entity);
                        if let Some(firmware) = &identity.firmware {
                            say!(
                                "{}, firmware {firmware}",
                                identity.entity_name.as_deref().unwrap_or("unnamed entity")
                            );
                        }
                        identity
                    }
                    Err(error) => {
                        say!("{error}: the tests that need the DUT's state will be INCONCLUSIVE");
                        DutIdentity::default()
                    }
                };
                Ok((
                    Self::Port(Box::new(harness)),
                    Dut {
                        description: format!("the DUT cabled to {interface}"),
                        identity,
                    },
                ))
            }
            #[cfg(not(target_os = "linux"))]
            Target::Port(_) => Err("network ports need Linux for now".to_owned()),
        }
    }

    /// What the operator does for the tests with `need`.
    fn operator(&self, need: OperatorNeed) -> &'static str {
        match (self, need) {
            (Self::Sim { .. }, _) => "the simulated DUT plays the operator",
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::AnswerCalls) => {
                "stay by the DUT, and answer each call from tslan-cert when asked"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::ConnectDrive) => {
                "stay by the DUT, disconnect and connect the joint's drive when asked, and answer y once done"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::ListenToOutputs) => {
                "stay where you hear the DUT's audio outputs, and answer y or n when asked where a tone plays"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::PlaceCalls) => {
                "stay by the DUT, and place, end or decline a call on it when asked"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::RestartDut) => {
                "stay by the DUT, and power it off and on when asked"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::SetMediaVlan) => {
                "stay by the DUT, and set its media VLAN when asked"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::VoiceActions) => {
                "stay by the DUT, do what is asked of it, and answer y or n about what it plays and shows"
            }
            #[cfg(target_os = "linux")]
            (Self::Port(_), OperatorNeed::WatchPictures) => {
                "stay where you see the DUT's display, and answer y or n when asked what it shows"
            }
        }
    }

    /// The channels of the audio input on the DUT's audio outputs.
    fn audio_inputs(&self) -> u16 {
        match self {
            Self::Sim { audio_inputs, .. } => *audio_inputs,
            #[cfg(target_os = "linux")]
            Self::Port(harness) => harness.audio_inputs(),
        }
    }

    /// How the run's frames are timed.
    fn time_stamps(&self) -> TimeStamps {
        match self {
            Self::Sim { .. } => TimeStamps::Simulated,
            #[cfg(target_os = "linux")]
            Self::Port(harness) => match harness.timing() {
                tslan_cert_engine::port::Timing::Hardware { .. } => TimeStamps::Hardware,
                tslan_cert_engine::port::Timing::Software => TimeStamps::Software,
            },
        }
    }

    /// Runs one test, recording its frames.
    fn run(&mut self, case: &TestCase, pics: &Pics, knowledge: &Knowledge) -> RecordedRun {
        match self {
            Self::Sim {
                fault,
                audio_inputs,
            } => {
                let device = tslan_faulty_dut::device(pics, *fault, false);
                let mut harness = SimHarness::new(device, SimConfig::default());
                harness.set_audio_inputs(*audio_inputs);
                let ports: Vec<String> = (0..harness.port_count())
                    .map(|port| format!("simulated port {port}"))
                    .collect();
                tslan_cert_report::run_recorded(case, &mut harness, pics, knowledge, &ports)
            }
            #[cfg(target_os = "linux")]
            Self::Port(harness) => {
                let ports: Vec<String> = (0..harness.port_count())
                    .map(|port| harness.name(port).unwrap_or("port").to_owned())
                    .collect();
                tslan_cert_report::run_recorded(case, harness.as_mut(), pics, knowledge, &ports)
            }
        }
    }

    /// What to warn about once the tests have run.
    fn warning(&self) -> Option<String> {
        match self {
            Self::Sim { .. } => None,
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

/// How a run goes, beyond its target and PICS.
struct RunOptions<'a> {
    names: &'a [String],
    quick: bool,
    certify: bool,
    out: &'a Path,
    audio_in: Option<AudioIn<'a>>,
}

/// The tester's audio input on the DUT's audio outputs.
#[derive(Debug, Clone, Copy)]
struct AudioIn<'a> {
    device: &'a str,
    /// The channels it records, from the DUT's output 1 up.
    channels: u16,
}

/// Why a PICS cannot be certified against, if it cannot: it claims no
/// profile, or one this tool does not carry at the version claimed.
fn certifiable(pics: &Pics, knowledge: &Knowledge) -> Result<(), String> {
    if pics.profiles.is_empty() {
        return Err("--certify needs a PICS that claims a profile".to_owned());
    }
    for claim in &pics.profiles {
        match knowledge.profile(&claim.key) {
            None => {
                return Err(format!(
                    "the PICS claims {}, a profile tslan-cert {} does not carry (see `tslan-cert coverage`)",
                    claim.key, knowledge.tool_version
                ));
            }
            Some(profile) if profile.version != claim.version => {
                return Err(format!(
                    "the PICS claims {} {}, and tslan-cert {} carries {}",
                    claim.key, claim.version, knowledge.tool_version, profile.version
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn run(target: &Target, pics: &Pics, options: &RunOptions) -> Result<ExitCode, String> {
    let knowledge = Knowledge::builtin()?;
    if let Some(problem) = tslan_cert_suites::robotics::pics_problem(pics) {
        return Err(problem);
    }
    if options.certify {
        certifiable(pics, &knowledge)?;
    }
    for missing in knowledge.unclaimed(pics) {
        say!(
            "warning: {} is the whole of {}, which the PICS does not claim",
            missing.requirement,
            missing.profile
        );
    }
    let mut cases = select(options.names)?;
    if options.quick {
        cases.retain(|case| case.duration_seconds < QUICK_SECONDS);
        if cases.is_empty() {
            return Err(format!(
                "none of the tests chosen takes under {QUICK_SECONDS} s, which --quick needs"
            ));
        }
    }
    let (mut shared, dut) = Shared::open(target, options.audio_in)?;
    let time_stamps = shared.time_stamps();
    if options.certify && time_stamps != TimeStamps::Hardware {
        return Err(
            "--certify needs hardware time stamps, and this port has none: test on a port with a PTP hardware clock"
                .to_owned(),
        );
    }
    if options.certify
        && let Some(reported) = &dut.identity.firmware
        && !pics.device.firmware.is_empty()
        && *reported != pics.device.firmware
    {
        say!(
            "warning: the PICS says firmware {}, and the DUT reports {reported}; the bundle records the DUT's",
            pics.device.firmware
        );
    }
    // A test the PICS rules out takes no time, so only those that apply
    // count towards the estimate.
    let applying: Vec<_> = cases
        .iter()
        .filter(|case| (case.applies)(pics).is_none())
        .collect();
    let cable_seconds: u32 = applying.iter().map(|case| case.duration_seconds).sum();
    let apply = if applying.len() == cases.len() {
        String::new()
    } else {
        format!(", {} that apply to the DUT", applying.len())
    };
    say!(
        "{}{apply}, about {cable_seconds} s on a cable{}",
        plural(cases.len(), "test", "tests"),
        if options.certify {
            ", for certification"
        } else {
            ""
        }
    );
    let audio_inputs = shared.audio_inputs();
    let mut needs: std::collections::BTreeMap<OperatorNeed, Vec<&str>> =
        std::collections::BTreeMap::new();
    for case in &applying {
        if let Some(need) = tslan_cert_suites::operator_need(case, pics, audio_inputs) {
            needs.entry(need).or_default().push(case.id);
        }
    }
    for (need, tests) in &needs {
        say!(
            "warning: {} an operator at the DUT ({}), {}: {}",
            if tests.len() == 1 {
                "1 test needs"
            } else {
                "these tests need"
            },
            tests.join(", "),
            match need {
                OperatorNeed::AnswerCalls =>
                    "as the DUT does not answer tslan-cert's calls without a person",
                OperatorNeed::ConnectDrive =>
                    "as only a person can disconnect the drive of a joint",
                OperatorNeed::ListenToOutputs =>
                    "as no audio input (--audio-in) records the DUT's audio outputs",
                OperatorNeed::PlaceCalls => "as only a person places, ends and declines calls",
                OperatorNeed::RestartDut =>
                    "as the PICS says the operator restarts the DUT (restart = \"operator\")",
                OperatorNeed::SetMediaVlan => "as the media VLAN is set at the DUT",
                OperatorNeed::VoiceActions =>
                    "as voice events, the DUT's own sounds and its indicator need a person",
                OperatorNeed::WatchPictures => "as only a person sees the DUT's display",
            },
            shared.operator(*need)
        );
    }
    say!();

    let mut report = RunReport::new(dut.description, time_stamps, options.certify);
    report.dut_identity = dut.identity;
    let mut captures: Vec<(String, Vec<u8>)> = Vec::new();
    for case in cases {
        let recorded = shared.run(case, pics, &knowledge);
        let result = recorded.result;
        say!("{}", result.line());
        // A NOT APPLICABLE line already says why; the requirement under
        // it would only repeat what the PICS rules out.
        if !matches!(
            result.verdict(),
            Some(Verdict::Pass | Verdict::NotApplicable)
        ) {
            say!("{}", result.details().trim_end_matches('\n'));
        }
        if let (Some(path), Some(bytes)) = (&result.capture, recorded.capture) {
            captures.push((path.clone(), bytes));
        }
        report.results.push(result);
    }
    report.add_untested(pics, &knowledge);
    say!("\n{}", report.totals());
    if let Some(warning) = shared.warning() {
        say!("warning: {warning}");
    }

    let bundle = Bundle {
        report: &report,
        pics,
        captures: &captures,
    };
    let manifest = bundle.write(options.out, &knowledge)?;
    say!("results in {}", options.out.join("results.json").display());
    say!(
        "report in {}, with junit.xml, pics.toml, manifest.json and {}",
        options.out.join("report.html").display(),
        plural(captures.len(), "capture", "captures")
    );
    let foreign = tslan_cert_report::bundle::foreign_files(options.out, &manifest);
    if !foreign.is_empty() {
        say!(
            "warning: {} also holds {}, which the bundle does not list, so verify will refuse it: keep other files out of the bundle's folder",
            options.out.display(),
            foreign.join(", ")
        );
    }
    let blocking = report.blocking(&knowledge);
    if options.certify {
        if blocking.is_empty() {
            say!(
                "check the bundle as the certifications repository will: tslan-cert verify {}",
                options.out.display()
            );
        } else {
            say!("this run does not certify: {}", blocking.join("; "));
        }
    }
    let failed = report.count(Verdict::Fail) > 0 || (options.certify && !blocking.is_empty());
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn verify(
    bundle: &Path,
    json: bool,
    markdown: bool,
    allow_unreleased: bool,
) -> Result<ExitCode, String> {
    let knowledge = Knowledge::builtin()?;
    let options = tslan_cert_report::verify::Options { allow_unreleased };
    let verification = tslan_cert_report::verify::verify(bundle, &knowledge, &options);
    let text = if json {
        verification.to_json()
    } else if markdown {
        verification.to_markdown()
    } else {
        verification.to_text()
    };
    say!("{}", text.trim_end());
    Ok(ExitCode::from(verification.exit_code()))
}

/// The operator at the terminal, answering questions with y or n.
#[cfg(target_os = "linux")]
struct TerminalOperator {
    /// The lines typed at the terminal, once a question starts reading them.
    lines: Option<std::sync::mpsc::Receiver<String>>,
}

#[cfg(target_os = "linux")]
impl tslan_cert_engine::port::Operator for TerminalOperator {
    fn ask(&mut self, task: tslan_cert_engine::OperatorTask) -> bool {
        use std::io::IsTerminal as _;
        let bell = if std::io::stdout().is_terminal() {
            "\x07"
        } else {
            ""
        };
        if !task.is_question() {
            say!("{bell}operator: {}, now", task.instruction());
            return true;
        }
        if !std::io::stdin().is_terminal() {
            return false;
        }
        let lines = self.lines.get_or_insert_with(|| {
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in std::io::stdin().lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
            receiver
        });
        // Drop what was typed before the question.
        while lines.try_recv().is_ok() {}
        say!("{bell}operator: {} [y/n]", task.instruction());
        true
    }

    fn answer(&mut self) -> Option<bool> {
        let lines = self.lines.as_ref()?;
        while let Ok(line) = lines.try_recv() {
            match line.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => return Some(true),
                "n" | "no" => return Some(false),
                _ => say!("operator: answer y or n"),
            }
        }
        None
    }
}

fn fault(name: Option<&str>) -> Result<Option<Fault>, String> {
    name.map(|name| {
        Fault::from_name(name).ok_or_else(|| format!("no fault {name} (see `tslan-cert faults`)"))
    })
    .transpose()
}

/// The PICS of a run: the file named, or else the one the fault is tried
/// on, or else an AVB Core talker and listener.
fn pics(path: Option<&Path>, fault: Option<Fault>, avb_lite: bool) -> Result<Pics, String> {
    let mut pics = match (path, fault) {
        (Some(path), _) => Pics::load(path)
            .map_err(|error| format!("cannot read the PICS {}: {error}", path.display()))?,
        (None, Some(fault)) => fault.pics(),
        (None, None) => Pics::endpoint(),
    };
    pics.avb_lite |= avb_lite;
    Ok(pics)
}

#[cfg(target_os = "linux")]
fn sim_dut(
    interface: &str,
    pics_path: Option<&Path>,
    fault_name: Option<&str>,
) -> Result<ExitCode, String> {
    use tslan_cert_engine::port::{PortHarness, Timing};

    let fault = fault(fault_name)?;
    let pics = pics(pics_path, fault, false)?;
    let mut harness = PortHarness::open(&[interface])
        .map_err(|error| format!("cannot play the simulated DUT on {interface}: {error}"))?;
    let mut device = tslan_faulty_dut::device(&pics, fault, harness.timing() == Timing::Software);
    say!(
        "playing the simulated DUT on {interface}, {}, until stopped",
        fault.map_or("no fault".to_owned(), |fault| format!(
            "fault {}",
            fault.name()
        ))
    );
    say!("{}", harness.timing().describe());
    harness
        .serve(device.as_mut(), tslan_cert_engine::Nanos::MAX)
        .map_err(|error| format!("the simulated DUT stopped: {error}"))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(target_os = "linux"))]
fn sim_dut(
    _interface: &str,
    _pics: Option<&Path>,
    _fault: Option<&str>,
) -> Result<ExitCode, String> {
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
        Command::Doctor { ports } => Ok(doctor::command(&ports)),
        Command::Discover {
            port,
            sim,
            fault,
            seconds,
            out,
            force,
        } => target(port.as_deref(), sim, fault.as_deref()).and_then(|target| match target {
            Target::Sim(fault) => discover::command(None, fault, seconds, &out, force),
            Target::Port(interface) => {
                discover::command(Some(interface), None, seconds, &out, force)
            }
        }),
        Command::SimDut { port, pics, fault } => sim_dut(&port, pics.as_deref(), fault.as_deref()),
        Command::AnalyzeWireless {
            capture,
            pics: pics_path,
            wired,
            out,
            bundle,
        } => {
            let pics_path =
                pics_path.or_else(|| bundle.as_ref().map(|folder| folder.join("pics.toml")));
            pics(pics_path.as_deref(), None, false).and_then(|pics| {
                analyze_wireless::command(
                    &capture,
                    wired.as_deref(),
                    &pics,
                    &analyze_wireless::Destinations {
                        out: out.as_deref(),
                        bundle: bundle.as_deref(),
                    },
                )
            })
        }
        Command::Verify {
            bundle,
            json,
            markdown,
            allow_unreleased,
        } => verify(&bundle, json, markdown, allow_unreleased),
        Command::Run {
            port,
            sim,
            fault,
            pics: pics_path,
            avb_lite,
            quick,
            certify,
            out,
            audio_in,
            audio_in_channels,
            tests,
        } => target(port.as_deref(), sim, fault.as_deref()).and_then(|target| {
            let fault = match &target {
                Target::Sim(fault) => *fault,
                Target::Port(_) => None,
            };
            let pics = pics(pics_path.as_deref(), fault, avb_lite)?;
            let options = RunOptions {
                names: &tests,
                quick,
                certify,
                out: &out,
                audio_in: audio_in.as_deref().map(|device| AudioIn {
                    device,
                    channels: audio_in_channels.unwrap_or(2),
                }),
            };
            run(&target, &pics, &options)
        }),
    };
    result.unwrap_or_else(|message| {
        eprintln!("tslan-cert: {message}");
        ExitCode::from(2)
    })
}
