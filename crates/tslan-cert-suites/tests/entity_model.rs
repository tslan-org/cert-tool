//! The tester reads the whole entity model of every simulated DUT that has
//! an entity.

use atdecc::DescriptorType;
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::entity_model::read_model;
use tslan_cert_engine::pics::Role;
use tslan_cert_engine::sim::{SimConfig, SimHarness};

#[test]
fn every_simulated_endpoint_has_a_whole_model() {
    let mut samples = tslan_faulty_dut::sample_pics();
    samples.push(tslan_cert_engine::Pics::endpoint());
    let mut read = 0;
    for pics in samples {
        if pics.has_role(Role::Bridge) {
            continue;
        }
        let name = format!("{} {:?}", pics.device.name, pics.roles);
        let device = tslan_faulty_dut::device(&pics, None, false);
        let mut harness = SimHarness::new(device, SimConfig::default());
        let mut atdecc = Atdecc::new(&harness);
        let model = read_model(&mut atdecc, &mut harness, 0)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(model.failed.is_empty(), "{name}: {:?}", model.failed);
        assert!(!model.cut_short, "{name}");
        assert!(model.entity().is_some(), "{name} has no ENTITY");
        let undecoded = model.media(0).undecoded;
        assert!(undecoded.is_empty(), "{name}: {undecoded:?}");
        assert!(model.count(0, DescriptorType::AVB_INTERFACE) >= 1, "{name}");
        if pics.has_role(Role::Talker) {
            assert!(model.count(0, DescriptorType::STREAM_OUTPUT) >= 1, "{name}");
        }
        read += 1;
    }
    assert!(read > 0);
}
