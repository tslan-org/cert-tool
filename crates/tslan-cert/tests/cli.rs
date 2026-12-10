//! The command line, end to end: `run` against the simulated DUT writes a
//! bundle, and `verify` checks it, with the exit status and output forms
//! the bundle contract gives.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tslan_cert(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tslan-cert"))
        .args(arguments)
        .output()
        .unwrap()
}

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("tslan-cert-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn path(directory: &Path) -> &str {
    directory.to_str().unwrap()
}

#[test]
fn run_writes_a_bundle_that_verify_checks() {
    let directory = folder("run");
    let run = tslan_cert(&["run", "--sim", "--out", path(&directory)]);
    assert_eq!(run.status.code(), Some(0), "{}", text(&run));
    for name in [
        "manifest.json",
        "results.json",
        "report.html",
        "junit.xml",
        "pics.toml",
        "captures/CORE-04.1.pcapng",
    ] {
        assert!(directory.join(name).is_file(), "{name} is missing");
    }

    // A trial run does not certify, and verify says why.
    let verify = tslan_cert(&["verify", path(&directory)]);
    assert_eq!(verify.status.code(), Some(1), "{}", text(&verify));
    assert!(text(&verify).contains("FAIL  release"), "{}", text(&verify));
    assert!(
        text(&verify).contains("it ran against the simulated device"),
        "{}",
        text(&verify)
    );

    let verify = tslan_cert(&["verify", "--allow-unreleased", "--json", path(&directory)]);
    let json: serde_json::Value = serde_json::from_slice(&verify.stdout).unwrap();
    for check in json["checks"].as_array().unwrap() {
        if check["name"] != "coverage" {
            assert_eq!(check["passed"], true, "{check}");
        }
    }
    assert!(
        json["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|requirement| requirement["id"] == "CORE-04" && requirement["verdict"] == "PASS")
    );
    let expected = if json["passed"] == true { 0 } else { 1 };
    assert_eq!(verify.status.code(), Some(expected));

    let markdown = tslan_cert(&["verify", "--markdown", path(&directory)]);
    assert!(text(&markdown).starts_with("## tslan-cert verify: failed"));
    assert!(text(&markdown).contains("| release | **FAIL** |"));
}

#[test]
fn verify_exits_2_for_what_is_not_a_bundle() {
    let directory = folder("not-a-bundle");
    let verify = tslan_cert(&["verify", path(&directory)]);
    assert_eq!(verify.status.code(), Some(2));
    assert!(text(&verify).contains("is not a folder"));
    std::fs::create_dir_all(&directory).unwrap();
    let verify = tslan_cert(&["verify", "--json", path(&directory)]);
    assert_eq!(verify.status.code(), Some(2));
    let json: serde_json::Value = serde_json::from_slice(&verify.stdout).unwrap();
    assert_eq!(json["passed"], false);
}

#[test]
fn quick_runs_only_the_short_tests() {
    let directory = folder("quick");
    let run = tslan_cert(&["run", "--sim", "--quick", "--out", path(&directory)]);
    assert_eq!(run.status.code(), Some(0), "{}", text(&run));
    let results: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(directory.join("results.json")).unwrap())
            .unwrap();
    let list = text(&tslan_cert(&["list"]));
    let ran = results["results"].as_array().unwrap();
    assert!(!ran.is_empty());
    for result in ran {
        let test = result["test"].as_str().unwrap();
        let line = list
            .lines()
            .find(|line| line.starts_with(&format!("{test} ")))
            .unwrap();
        let seconds: u32 = line
            .split_whitespace()
            .last()
            .unwrap()
            .trim_end_matches('s')
            .parse()
            .unwrap();
        assert!(seconds < 15, "{test} takes {seconds} s");
    }
}

#[test]
fn certify_refuses_what_cannot_certify() {
    for arguments in [
        &["run", "--certify", "--sim", "--pics", "pics.toml"][..],
        &[
            "run",
            "--certify",
            "--port",
            "eth9",
            "--pics",
            "pics.toml",
            "CORE-04.1",
        ],
        &[
            "run",
            "--certify",
            "--port",
            "eth9",
            "--pics",
            "pics.toml",
            "--quick",
        ],
        &["run", "--certify", "--port", "eth9"],
    ] {
        let run = tslan_cert(arguments);
        assert_eq!(run.status.code(), Some(2), "{arguments:?}");
    }
}

#[test]
fn certify_refuses_a_pics_it_cannot_check() {
    let directory = folder("certify-pics");
    std::fs::create_dir_all(&directory).unwrap();
    let cases = [
        (
            "none.toml",
            "roles = [\"talker\"]\n",
            "--certify needs a PICS that claims a profile",
        ),
        (
            "later.toml",
            "roles = [\"talker\"]\nprofiles = [{ key = \"avb_core\", version = \"9.9\" }]\n",
            "the PICS claims avb_core 9.9, and tslan-cert",
        ),
        (
            "unknown.toml",
            "roles = [\"talker\"]\nprofiles = [{ key = \"no_such_profile\", version = \"1.0\" }]\n",
            "the PICS claims no_such_profile, a profile tslan-cert",
        ),
    ];
    for (name, pics, message) in cases {
        let file = directory.join(name);
        std::fs::write(&file, pics).unwrap();
        let run = tslan_cert(&["run", "--certify", "--port", "eth9", "--pics", path(&file)]);
        assert_eq!(run.status.code(), Some(2), "{name}");
        let error = String::from_utf8_lossy(&run.stderr);
        assert!(error.contains(message), "{name}: {error}");
    }
}

#[test]
fn analyze_wireless_reads_a_capture_and_runs_every_check() {
    use tslan_cert_engine::MacAddress;
    use tslan_cert_engine::wireless_air::AIR_CHECKS;
    use tslan_cert_engine::wireless_capture::{build, write_pcap};

    let directory = folder("analyze-wireless");
    std::fs::create_dir_all(&directory).unwrap();
    let bssid = MacAddress([0x30, 0xed, 0xa0, 0x11, 0x22, 0x33]);
    let start: i128 = 1_700_000_000_000_000_000;
    let interval: i128 = 102_400_000;
    let frames: Vec<(i128, Vec<u8>)> = (0..700u16)
        .map(|sequence| {
            let at = i128::from(sequence) * interval;
            let tsf = u64::try_from(at / 1000).unwrap();
            let beacon = build::beacon(bssid, tsf, sequence, &[0, 4, b't', b'e', b's', b't']);
            (start + at, build::on_air(&beacon))
        })
        .collect();
    let capture = directory.join("air.pcap");
    std::fs::write(&capture, write_pcap(&frames)).unwrap();
    let pics = directory.join("pics.toml");
    std::fs::write(
        &pics,
        "profiles = [{ key = \"avb_wireless\", version = \"1.1-draft\" }]\n\
         roles = [\"access-point\"]\n\n[wireless]\nmode = \"mode-b\"\n",
    )
    .unwrap();
    let out = directory.join("air.json");
    let analyze = tslan_cert(&[
        "analyze-wireless",
        path(&capture),
        "--pics",
        path(&pics),
        "--out",
        path(&out),
    ]);
    let printed = text(&analyze);
    assert!(
        matches!(analyze.status.code(), Some(0 | 1)),
        "{printed}{}",
        String::from_utf8_lossy(&analyze.stderr)
    );
    assert!(printed.contains("700 frames"), "{printed}");
    assert!(
        printed.contains(&format!("{} checks:", AIR_CHECKS.len())),
        "{printed}"
    );
    let results: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(results.as_array().unwrap().len(), AIR_CHECKS.len());
    let _ = std::fs::remove_dir_all(&directory);
}
