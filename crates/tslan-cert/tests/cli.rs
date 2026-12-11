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
fn run_warns_first_of_the_tests_that_need_an_operator() {
    let directory = folder("operator");
    std::fs::create_dir_all(&directory).unwrap();
    let pics = directory.join("person-answers.toml");
    std::fs::write(
        &pics,
        tslan_faulty_dut::person_answered_pics().to_toml().unwrap(),
    )
    .unwrap();
    let out = directory.join("bundle");
    let run = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&out),
        "CALL-11.1",
        "CALL-24.1",
        "CALL-14.1",
    ]);
    let output = text(&run);
    assert_eq!(run.status.code(), Some(0), "{output}");
    let lines: Vec<&str> = output.lines().collect();
    let plan = lines
        .iter()
        .position(|line| line.starts_with("3 tests"))
        .unwrap();
    assert_eq!(
        lines[plan + 1],
        "warning: these tests need an operator at the DUT (CALL-11.1, CALL-14.1), as the DUT \
         does not answer tslan-cert's calls without a person: the simulated DUT plays the \
         operator"
    );
    assert_eq!(lines[plan + 2], "");
    assert!(lines[plan + 3].starts_with("CALL-11.1 "), "{output}");

    let one = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&out),
        "CALL-18.1",
    ]);
    assert!(
        text(&one).contains("warning: 1 test needs an operator at the DUT (CALL-18.1)"),
        "{}",
        text(&one)
    );

    let alone = tslan_cert(&["run", "--sim", "--out", path(&out), "CALL-11.1"]);
    assert!(
        !text(&alone).contains("an operator at the DUT"),
        "{}",
        text(&alone)
    );
}

#[test]
fn run_asks_the_operator_to_listen_unless_an_audio_input_records() {
    let directory = folder("listening");
    std::fs::create_dir_all(&directory).unwrap();
    let pics = directory.join("listener.toml");
    let listener = tslan_faulty_dut::sample_pics()
        .into_iter()
        .find(|pics| pics.claims("audio_basic") && pics.audio.listener_channels == 2)
        .unwrap();
    std::fs::write(&pics, listener.to_toml().unwrap()).unwrap();
    let out = directory.join("bundle");
    let passed = |output: &str| {
        output
            .lines()
            .any(|line| line.starts_with("BA-07.2 ") && line.contains(" PASS "))
    };

    let asked = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&out),
        "BA-07.2",
    ]);
    let output = text(&asked);
    assert_eq!(asked.status.code(), Some(0), "{output}");
    assert!(
        output.contains(
            "warning: 1 test needs an operator at the DUT (BA-07.2), as no audio input \
             (--audio-in) records the DUT's audio outputs: the simulated DUT plays the operator"
        ),
        "{output}"
    );
    assert!(passed(&output), "{output}");

    let recorded = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&out),
        "--audio-in",
        "simulated",
        "BA-07.2",
    ]);
    let output = text(&recorded);
    assert_eq!(recorded.status.code(), Some(0), "{output}");
    assert!(
        output.contains("a simulated audio input on the DUT's audio outputs 1 to 2"),
        "{output}"
    );
    assert!(!output.contains("an operator at the DUT"), "{output}");
    assert!(passed(&output), "{output}");

    let too_many = tslan_cert(&[
        "run",
        "--sim",
        "--audio-in",
        "simulated",
        "--audio-in-channels",
        "9",
    ]);
    assert_eq!(too_many.status.code(), Some(2));
    let alone = tslan_cert(&["run", "--sim", "--audio-in-channels", "2"]);
    assert_eq!(alone.status.code(), Some(2));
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

#[test]
fn analyze_wireless_adds_its_checks_to_a_bundle_that_verify_recomputes() {
    use tslan_cert_engine::MacAddress;
    use tslan_cert_engine::wireless_capture::{build, write_pcap};
    use tslan_cert_report::bundle::file_hash;

    let directory = folder("analyze-wireless-bundle");
    std::fs::create_dir_all(&directory).unwrap();
    let bssid = MacAddress([0x30, 0xed, 0xa0, 0x11, 0x22, 0x34]);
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
    let bundle = directory.join("bundle");
    let run = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&bundle),
    ]);
    assert!(matches!(run.status.code(), Some(0 | 1)), "{}", text(&run));

    let check = |name: &str| -> serde_json::Value {
        let verify = tslan_cert(&["verify", "--allow-unreleased", "--json", path(&bundle)]);
        let json: serde_json::Value = serde_json::from_slice(&verify.stdout).unwrap();
        json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == name)
            .unwrap()
            .clone()
    };

    // Without the capture checks, coverage says how to add them.
    let coverage = check("coverage");
    assert_eq!(coverage["passed"], false, "{coverage}");
    assert!(
        coverage["detail"]
            .as_str()
            .unwrap()
            .contains("analyze-wireless --bundle"),
        "{coverage}"
    );

    let analyze = tslan_cert(&[
        "analyze-wireless",
        path(&capture),
        "--bundle",
        path(&bundle),
    ]);
    let printed = text(&analyze);
    assert!(
        matches!(analyze.status.code(), Some(0 | 1)),
        "{printed}{}",
        String::from_utf8_lossy(&analyze.stderr)
    );
    assert!(printed.contains("added to the bundle"), "{printed}");
    assert!(bundle.join("wireless/air.pcap").is_file());
    let results = std::fs::read_to_string(bundle.join("results.json")).unwrap();
    assert!(results.contains("\"WL-06.1\""), "{results}");

    let hashes = check("hashes");
    assert_eq!(hashes["passed"], true, "{hashes}");
    let coverage = check("coverage");
    assert!(
        !coverage["detail"]
            .as_str()
            .unwrap()
            .contains("analyze-wireless --bundle"),
        "{coverage}"
    );
    let evidence = check("evidence");
    assert_eq!(evidence["passed"], true, "{evidence}");
    assert!(
        evidence["detail"]
            .as_str()
            .unwrap()
            .contains("capture checks computed again"),
        "{evidence}"
    );

    // A result changed by hand, with its hash put right, no longer
    // matches the capture.
    let mut report: serde_json::Value = serde_json::from_str(&results).unwrap();
    let air_result = report["results"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|result| result["test"] == "WL-06.1")
        .unwrap();
    air_result["summary"] = serde_json::Value::from("changed by hand");
    let changed = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write(bundle.join("results.json"), &changed).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("manifest.json")).unwrap())
            .unwrap();
    manifest["files"]["results.json"] = serde_json::Value::from(file_hash(changed.as_bytes()));
    std::fs::write(
        bundle.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let evidence = check("evidence");
    assert_eq!(evidence["passed"], false, "{evidence}");
    assert!(
        evidence["detail"]
            .as_str()
            .unwrap()
            .contains("when computed again from the capture"),
        "{evidence}"
    );

    // A new run leaves no capture of the air behind.
    let run = tslan_cert(&[
        "run",
        "--sim",
        "--pics",
        path(&pics),
        "--out",
        path(&bundle),
    ]);
    assert!(matches!(run.status.code(), Some(0 | 1)), "{}", text(&run));
    assert!(!bundle.join("wireless/air.pcap").exists());
    let _ = std::fs::remove_dir_all(&directory);
}
