//! The sample PICS files of the robotics and TSCF roles in scripts/pics
//! read as PICS, and every test their comments name applies to them and
//! passes the simulated DUT they describe, as on a virtual link.

use tslan_cert_engine::Verdict;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_suites::Pics;

/// Each file, its text, and the tests its comment names.
const FILES: [(&str, &str, &[&str]); 5] = [
    (
        "robotics-actuator.toml",
        include_str!("../../../scripts/pics/robotics-actuator.toml"),
        &[
            "ROBO-13.1",
            "ROBO-14.1",
            "ROBO-15.1",
            "ROBO-16.1",
            "ROBO-17.1",
            "ROBO-18.1",
            "ROBO-24.1",
            "ROBO-25.1",
            "ROBO-29.1",
            "CORE-42.1",
        ],
    ),
    (
        "robotics-controller.toml",
        include_str!("../../../scripts/pics/robotics-controller.toml"),
        &[
            "ROBO-09.1",
            "ROBO-10.1",
            "ROBO-11.1",
            "ROBO-12.1",
            "ROBO-21.1",
            "ROBO-22.1",
            "ROBO-23.1",
        ],
    ),
    (
        "tscf-sensor-talker.toml",
        include_str!("../../../scripts/pics/tscf-sensor-talker.toml"),
        &[
            "TSCF-01.1",
            "TSCF-02.1",
            "TSCF-03.1",
            "TSCF-04.1",
            "TSCF-05.1",
            "TSCF-06.1",
            "TSCF-07.1",
            "TSCF-23.1",
            "TSCF-24.1",
            "TSCF-25.1",
            "TSCF-26.1",
        ],
    ),
    (
        "tscf-controller.toml",
        include_str!("../../../scripts/pics/tscf-controller.toml"),
        &[
            "TSCF-08.1",
            "TSCF-09.1",
            "TSCF-10.1",
            "TSCF-11.1",
            "TSCF-27.1",
            "TSCF-28.1",
            "TSCF-30.1",
            "TSCF-32.1",
            "TSCF-33.1",
            "TSCF-34.1",
            "TSCF-35.1",
        ],
    ),
    (
        "tscf-actuator.toml",
        include_str!("../../../scripts/pics/tscf-actuator.toml"),
        &["TSCF-16.1"],
    ),
];

#[test]
fn each_sample_pics_file_passes_its_tests() {
    for (name, text, tests) in FILES {
        let pics = Pics::from_toml(text).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        for id in tests {
            let case = tslan_cert_suites::all()
                .into_iter()
                .find(|case| case.id == *id)
                .unwrap_or_else(|| panic!("{name} names {id}, which is no test"));
            assert_eq!((case.applies)(&pics), None, "{id} does not apply to {name}");
            let device = tslan_faulty_dut::device(&pics, None, false);
            let mut harness = SimHarness::new(device, SimConfig::default());
            let test_run = tslan_cert_suites::run(case, &mut harness, &pics);
            assert_eq!(
                test_run.outcome.verdict,
                Verdict::Pass,
                "{id} on {name}: {}",
                test_run.outcome.summary
            );
        }
    }
}
