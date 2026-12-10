//! The order `all` lists the tests in, which is the order a run takes
//! them and `tslan-cert list` shows them.

fn position(ids: &[&str], wanted: &str) -> usize {
    ids.iter()
        .position(|id| *id == wanted)
        .unwrap_or_else(|| panic!("no test {wanted}"))
}

#[test]
fn lists_tests_by_profile_then_requirement() {
    let ids: Vec<&str> = tslan_cert_suites::all()
        .iter()
        .map(|case| case.id)
        .collect();

    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "a test ID is listed twice");

    assert_eq!(ids.first(), Some(&"CORE-01.1"));
    // CORE-02.1 and CORE-09.2 live in other modules than their neighbors.
    assert!(position(&ids, "CORE-01.1") < position(&ids, "CORE-02.1"));
    assert!(position(&ids, "CORE-02.1") < position(&ids, "CORE-03.1"));
    assert!(position(&ids, "CORE-09.2") < position(&ids, "CORE-10.1"));

    let last_core = ids.iter().rposition(|id| id.starts_with("CORE-"));
    let first_other = ids.iter().position(|id| !id.starts_with("CORE-"));
    assert!(
        last_core < first_other,
        "an AVB Core test comes after another profile's"
    );
    assert!(
        position(&ids, "ROBO-01.1") < position(&ids, "TSCF-01.1"),
        "Robotics comes before Robotics TSCF Streams"
    );
}
