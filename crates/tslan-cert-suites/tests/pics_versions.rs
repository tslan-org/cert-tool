//! Every PICS in the repository claims the profile versions the catalog
//! carries.

use std::path::Path;
use tslan_cert_suites::Pics;

fn check(pics: &Pics, name: &str) {
    let profiles = tslan_cert_catalog::builtin().unwrap();
    for claim in &pics.profiles {
        let carried = profiles
            .iter()
            .find(|profile| profile.key == claim.key)
            .map(|profile| profile.version.as_str());
        assert_eq!(
            carried,
            Some(claim.version.as_str()),
            "{name} claims {}",
            claim.key
        );
    }
}

#[test]
fn pics_files_claim_the_carried_versions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for folder in ["../../scripts/pics", "../tslan-faulty-dut/pics"] {
        let mut read = 0;
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                let name = path.display().to_string();
                check(&Pics::from_toml(&text).unwrap(), &name);
                read += 1;
            }
        }
        assert!(read > 0, "{folder} holds no PICS");
    }
}

#[test]
fn simulated_duts_claim_the_carried_versions() {
    check(&Pics::endpoint(), "Pics::endpoint");
    for pics in tslan_faulty_dut::sample_pics() {
        check(&pics, &pics.device.name);
    }
}
