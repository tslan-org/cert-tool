//! `tslan-cert doctor`: checks that the tester's ports are ready for a
//! run, and says what to fix when they are not.
//!
//! It reads the system and changes nothing: the interface, its link, its
//! PTP hardware clock, the privileges tslan-cert runs with, the `ip`
//! program it takes links down and up with, and other programs that would
//! answer the DUT's gPTP on the same port.

use std::path::{Path, PathBuf};

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    /// Fine for trying tslan-cert, not for certifying, or worth a look.
    Warn,
    /// A run would fail or mislead: fix it first.
    Fail,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "FIX",
        }
    }
}

/// One check's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub status: Status,
    /// What was checked, such as "link".
    pub check: String,
    pub detail: String,
}

fn finding(status: Status, check: impl Into<String>, detail: impl Into<String>) -> Finding {
    Finding {
        status,
        check: check.into(),
        detail: detail.into(),
    }
}

/// Where the checks read the system: the real one, or a made-up one in
/// tests.
#[derive(Debug, Clone)]
pub struct System {
    /// Where sysfs is, normally `/sys`.
    pub sys: PathBuf,
    /// Where procfs is, normally `/proc`.
    pub proc: PathBuf,
    /// Where device files are, normally `/dev`.
    pub dev: PathBuf,
    /// The directories searched for programs, normally `$PATH`.
    pub path: Vec<PathBuf>,
}

impl System {
    /// The system tslan-cert runs on.
    pub fn real() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            proc: PathBuf::from("/proc"),
            dev: PathBuf::from("/dev"),
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
        }
    }

    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path)
            .ok()
            .map(|text| text.trim().to_owned())
    }

    fn net(&self, port: &str) -> PathBuf {
        self.sys.join("class/net").join(port)
    }

    /// The PTP hardware clock of a port, by the `ptpN` its device lists.
    fn hardware_clock(&self, port: &str) -> Option<u32> {
        let entries = std::fs::read_dir(self.net(port).join("device/ptp")).ok()?;
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("ptp")?
                    .parse()
                    .ok()
            })
            .min()
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        self.path
            .iter()
            .map(|directory| directory.join(name))
            .find(|candidate| candidate.is_file())
    }
}

/// Programs that run gPTP or MRP, or steer a port's clock, on a port.
const GPTP_PROGRAMS: &[&str] = &[
    "ptp4l",
    "phc2sys",
    "mrpd",
    "gptpd",
    "avb-endpointd",
    "avb-bridged",
    "timemaster",
    "daemon_cl",
];

/// Checks the ports named, and the system they are on.
pub fn check(system: &System, ports: &[String]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut clocks = Vec::new();
    for port in ports {
        clocks.push(check_port(system, port, &mut findings));
    }
    if ports.len() > 1 {
        let first = clocks.first().copied().flatten();
        if !clocks.iter().all(|clock| *clock == first) {
            findings.push(finding(
                Status::Fail,
                "clocks",
                "the ports are on different PTP hardware clocks; tslan-cert needs ports of one \
                 network card, or all without hardware clocks",
            ));
        }
    }
    check_privileges(system, &mut findings);
    check_ip(system, &mut findings);
    check_other_programs(system, ports, &mut findings);
    findings
}

/// Checks one port, and gives back its PTP hardware clock.
fn check_port(system: &System, port: &str, findings: &mut Vec<Finding>) -> Option<u32> {
    let check = |what: &str| format!("{port} {what}");
    let net = system.net(port);
    if !net.exists() {
        findings.push(finding(
            Status::Fail,
            check("interface"),
            format!("there is no interface named {port}; `ip link` lists them"),
        ));
        return None;
    }
    match system.read(&net.join("type")).as_deref() {
        Some("1") if net.join("wireless").exists() => findings.push(finding(
            Status::Fail,
            check("interface"),
            "a Wi-Fi interface: tslan-cert tests over an Ethernet cable",
        )),
        Some("1") => findings.push(finding(
            Status::Ok,
            check("interface"),
            format!(
                "Ethernet, MAC address {}",
                system.read(&net.join("address")).unwrap_or_default()
            ),
        )),
        other => findings.push(finding(
            Status::Fail,
            check("interface"),
            format!(
                "not an Ethernet interface (type {})",
                other.unwrap_or("unknown")
            ),
        )),
    }
    let operstate = system.read(&net.join("operstate")).unwrap_or_default();
    match system.read(&net.join("carrier")).as_deref() {
        Some("1") => {
            let speed = system
                .read(&net.join("speed"))
                .and_then(|speed| speed.parse::<i64>().ok())
                .filter(|speed| *speed > 0);
            let duplex = system.read(&net.join("duplex")).unwrap_or_default();
            let described = match speed {
                Some(speed) => format!("up, {speed} Mb/s, {duplex} duplex"),
                None => "up".to_owned(),
            };
            let status = if duplex == "half" {
                Status::Fail
            } else if speed.is_some_and(|speed| speed < 100) {
                Status::Warn
            } else {
                Status::Ok
            };
            let detail = match status {
                Status::Fail => format!("{described}: AVB needs full duplex"),
                Status::Warn => format!("{described}: AVB needs 100 Mb/s or faster"),
                Status::Ok => described,
            };
            findings.push(finding(status, check("link"), detail));
        }
        Some(_) => findings.push(finding(
            Status::Fail,
            check("link"),
            "no link: check the cable, and that the DUT is on",
        )),
        None => findings.push(finding(
            Status::Fail,
            check("link"),
            format!("the interface is {operstate}: `ip link set {port} up`"),
        )),
    }
    if let Some(mtu) = system
        .read(&net.join("mtu"))
        .and_then(|mtu| mtu.parse::<u32>().ok())
        && mtu < 1500
    {
        findings.push(finding(
            Status::Fail,
            check("MTU"),
            format!("{mtu}: AVB frames need 1500"),
        ));
    }
    if net.join("brport").exists() || net.join("master").exists() {
        findings.push(finding(
            Status::Warn,
            check("bridge"),
            "it belongs to a bridge or bond, which passes the DUT's frames to other ports; a \
             tester port should stand alone",
        ));
    }
    if let Some(eee) = energy_efficient_ethernet(system, port) {
        findings.push(eee);
    }
    let clock = system.hardware_clock(port);
    match clock {
        Some(clock) if system.dev.join(format!("ptp{clock}")).exists() => {
            findings.push(finding(
                Status::Ok,
                check("clock"),
                format!("PTP hardware clock /dev/ptp{clock}: hardware time stamps"),
            ));
        }
        Some(clock) => findings.push(finding(
            Status::Fail,
            check("clock"),
            format!("its PTP hardware clock is ptp{clock}, but there is no /dev/ptp{clock}"),
        )),
        None => findings.push(finding(
            Status::Warn,
            check("clock"),
            "no PTP hardware clock: software time stamps, fine for trying tslan-cert, not for \
             certifying",
        )),
    }
    clock
}

/// Whether Energy Efficient Ethernet is on, which adds a varying delay to
/// gPTP frames, by `ethtool --show-eee`. Nothing when ethtool is missing
/// or cannot say.
fn energy_efficient_ethernet(system: &System, port: &str) -> Option<Finding> {
    let ethtool = system.program("ethtool")?;
    let output = std::process::Command::new(ethtool)
        .args(["--show-eee", port])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let status = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("EEE status:"))?
        .trim()
        .to_owned();
    Some(if status.starts_with("enabled") {
        finding(
            Status::Warn,
            format!("{port} EEE"),
            format!(
                "Energy Efficient Ethernet is {status}, which delays gPTP frames by varying \
                 amounts: `sudo ethtool --set-eee {port} eee off`"
            ),
        )
    } else {
        finding(
            Status::Ok,
            format!("{port} EEE"),
            format!("Energy Efficient Ethernet is {status}"),
        )
    })
}

/// The capabilities tslan-cert runs with, from `CapEff` in
/// /proc/self/status.
fn effective_capabilities(system: &System) -> Option<u64> {
    let status = system.read(&system.proc.join("self/status"))?;
    let line = status.lines().find(|line| line.starts_with("CapEff:"))?;
    u64::from_str_radix(line.trim_start_matches("CapEff:").trim(), 16).ok()
}

const CAP_NET_ADMIN: u64 = 1 << 12;
const CAP_NET_RAW: u64 = 1 << 13;

fn check_privileges(system: &System, findings: &mut Vec<Finding>) {
    let capabilities = effective_capabilities(system).unwrap_or(0);
    let missing: Vec<&str> = [
        (CAP_NET_RAW, "CAP_NET_RAW"),
        (CAP_NET_ADMIN, "CAP_NET_ADMIN"),
    ]
    .into_iter()
    .filter(|(bit, _)| capabilities & bit == 0)
    .map(|(_, name)| name)
    .collect();
    if missing.is_empty() {
        findings.push(finding(
            Status::Ok,
            "privileges",
            "it can open raw sockets and turn on time stamping",
        ));
    } else {
        findings.push(finding(
            Status::Fail,
            "privileges",
            format!(
                "without {}: run tslan-cert as root (sudo), which the `ip` it runs needs too",
                missing.join(" and ")
            ),
        ));
    }
}

fn check_ip(system: &System, findings: &mut Vec<Finding>) {
    match system.program("ip") {
        Some(path) => findings.push(finding(
            Status::Ok,
            "ip",
            format!("{}, for taking links down and up", path.display()),
        )),
        None => findings.push(finding(
            Status::Fail,
            "ip",
            "no `ip` program: install iproute2, which the link tests need",
        )),
    }
}

/// Programs that run gPTP: one on a tester port answers the DUT too, and
/// may steer the clock tslan-cert runs on.
fn check_other_programs(system: &System, ports: &[String], findings: &mut Vec<Finding>) {
    let Ok(entries) = std::fs::read_dir(&system.proc) else {
        return;
    };
    let mut found = false;
    for entry in entries.filter_map(Result::ok) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(name) = system.read(&entry.path().join("comm")) else {
            continue;
        };
        if !GPTP_PROGRAMS.contains(&name.as_str()) {
            continue;
        }
        found = true;
        let command_line = std::fs::read(entry.path().join("cmdline"))
            .map(|bytes| {
                bytes
                    .split(|byte| *byte == 0)
                    .map(|part| String::from_utf8_lossy(part).into_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let on_port = ports
            .iter()
            .find(|port| command_line.iter().any(|part| part.contains(port.as_str())));
        match on_port {
            Some(port) => findings.push(finding(
                Status::Fail,
                "other programs",
                format!("{name} (pid {pid}) runs on {port}: stop it for the run"),
            )),
            None => findings.push(finding(
                Status::Warn,
                "other programs",
                format!(
                    "{name} (pid {pid}) is running; if it uses a tester port, stop it for the run"
                ),
            )),
        }
    }
    if !found {
        findings.push(finding(
            Status::Ok,
            "other programs",
            "nothing else runs gPTP here",
        ));
    }
}

/// The findings as lines for the terminal, and a last line that says
/// whether the ports are ready.
pub fn describe(findings: &[Finding]) -> Vec<String> {
    let width = findings
        .iter()
        .map(|finding| finding.check.len())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<String> = findings
        .iter()
        .map(|finding| {
            format!(
                "{:<5} {:<width$}  {}",
                finding.status.label(),
                finding.check,
                finding.detail
            )
        })
        .collect();
    let to_fix = findings
        .iter()
        .filter(|finding| finding.status == Status::Fail)
        .count();
    lines.push(String::new());
    lines.push(match to_fix {
        0 => "ready to test".to_owned(),
        1 => "1 thing to fix before testing".to_owned(),
        count => format!("{count} things to fix before testing"),
    });
    lines
}

/// `tslan-cert doctor`: checks the ports, prints what it found, and
/// fails when something needs fixing.
pub fn command(ports: &[String]) -> std::process::ExitCode {
    let findings = check(&System::real(), ports);
    for line in describe(&findings) {
        say!("{line}");
    }
    if findings
        .iter()
        .any(|finding| finding.status == Status::Fail)
    {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up system under a temporary directory.
    struct FakeSystem {
        root: PathBuf,
        system: System,
    }

    impl FakeSystem {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("tslan-cert-doctor-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let system = System {
                sys: root.join("sys"),
                proc: root.join("proc"),
                dev: root.join("dev"),
                path: vec![root.join("bin")],
            };
            for directory in [&system.sys, &system.proc, &system.dev, &root.join("bin")] {
                std::fs::create_dir_all(directory).unwrap();
            }
            Self { root, system }
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// A good port with a hardware clock, run as root with `ip`.
        fn ready(name: &str) -> Self {
            let fake = Self::new(name);
            for (file, text) in [
                ("type", "1\n"),
                ("address", "02:00:00:00:00:01\n"),
                ("operstate", "up\n"),
                ("carrier", "1\n"),
                ("speed", "1000\n"),
                ("duplex", "full\n"),
                ("mtu", "1500\n"),
            ] {
                fake.write(&format!("sys/class/net/eth1/{file}"), text);
            }
            std::fs::create_dir_all(fake.root.join("sys/class/net/eth1/device/ptp/ptp2")).unwrap();
            fake.write("dev/ptp2", "");
            fake.write(
                "proc/self/status",
                "Name:\ttslan-cert\nCapEff:\t000001ffffffffff\n",
            );
            fake.write("bin/ip", "");
            fake
        }

        fn findings(&self) -> Vec<Finding> {
            check(&self.system, &["eth1".to_owned()])
        }
    }

    impl Drop for FakeSystem {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn worst(findings: &[Finding]) -> Status {
        findings
            .iter()
            .map(|finding| finding.status)
            .max()
            .unwrap_or(Status::Ok)
    }

    #[test]
    fn a_ready_port_passes() {
        let fake = FakeSystem::ready("ready");
        let findings = fake.findings();
        assert_eq!(worst(&findings), Status::Ok, "{findings:#?}");
        assert_eq!(describe(&findings).last().unwrap(), "ready to test");
    }

    #[test]
    fn says_what_to_fix() {
        let fake = FakeSystem::ready("broken");
        fake.write("sys/class/net/eth1/carrier", "0\n");
        fake.write("proc/self/status", "CapEff:\t0000000000000000\n");
        std::fs::remove_file(fake.root.join("bin/ip")).unwrap();
        let findings = fake.findings();
        let fixes: Vec<&str> = findings
            .iter()
            .filter(|finding| finding.status == Status::Fail)
            .map(|finding| finding.check.as_str())
            .collect();
        assert_eq!(fixes, ["eth1 link", "privileges", "ip"]);
        assert_eq!(
            describe(&findings).last().unwrap(),
            "3 things to fix before testing"
        );
    }

    #[test]
    fn warns_of_software_time_stamps() {
        let fake = FakeSystem::ready("software");
        std::fs::remove_dir_all(fake.root.join("sys/class/net/eth1/device")).unwrap();
        let findings = fake.findings();
        assert_eq!(worst(&findings), Status::Warn);
    }

    #[test]
    fn finds_a_ptp_program_on_the_port() {
        let fake = FakeSystem::ready("ptp4l");
        fake.write("proc/4242/comm", "ptp4l\n");
        fake.write("proc/4242/cmdline", "ptp4l\0-i\0eth1\0");
        let findings = fake.findings();
        assert!(findings.iter().any(|finding| finding.status == Status::Fail
            && finding.detail.starts_with("ptp4l (pid 4242) runs on eth1")));
    }

    #[test]
    fn finds_no_interface() {
        let fake = FakeSystem::new("missing");
        let findings = check(&fake.system, &["eth9".to_owned()]);
        assert!(
            findings
                .iter()
                .any(|finding| finding.check == "eth9 interface" && finding.status == Status::Fail)
        );
    }
}
