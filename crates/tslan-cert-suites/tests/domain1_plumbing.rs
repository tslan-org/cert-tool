//! The Working Clock's plumbing, end to end on the simulated DUT: the
//! tester as grandmaster with an endpoint that follows, and as neighbor of
//! an endpoint that is the grandmaster. These are also the examples of
//! the API a test uses (see `tslan_cert_engine::domain1`).

use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::domain1::{TimeEvent, TimePeer, WorkingClockEvent};
use tslan_cert_engine::peer::Control;
use tslan_cert_engine::sim::{SimConfig, SimHarness};
use tslan_cert_engine::{Harness, MICROSECOND, MILLISECOND, SECOND};
use tslan_faulty_dut::{Domain1Fault, Fault};

fn harness(grandmaster: bool, fault: Option<Fault>) -> (SimHarness, tslan_cert_engine::Pics) {
    let mut pics = tslan_cert_engine::Pics::endpoint();
    pics.working_clock = true;
    pics.gptp.working_clock_grandmaster = grandmaster;
    let device = tslan_faulty_dut::device(&pics, fault, false);
    (SimHarness::new(device, SimConfig::default()), pics)
}

#[test]
fn an_endpoint_follows_the_testers_working_clock() {
    let (mut harness, _) = harness(false, None);
    // Find the DUT's entity first: that stops the clock while it waits.
    let mut atdecc = Atdecc::new(&harness);
    atdecc.entity(&mut harness, 0).unwrap();
    // The tester is the Working Clock grandmaster on port 0, Sync at -7,
    // with domain 0's Pdelay neighbor beside it.
    let mut peer = TimePeer::working_clock_grandmaster(&harness, 0, -7);
    peer.cycle_link(&mut harness, 100 * MILLISECOND).unwrap();
    let mut syncs = 0;
    let deadline = harness.now() + SECOND;
    peer.run_until(&mut harness, deadline, &mut |event| {
        if let TimeEvent::WorkingClock(WorkingClockEvent::Sync { .. }) = event {
            syncs += 1;
        }
        Control::Continue
    })
    .unwrap();
    assert!(syncs > 100, "{syncs} Syncs in 1 s");
    // The DUT's recovered time, through the status query, against the
    // tester's own Working Clock.
    let reading = peer.status(&mut harness, &mut atdecc).unwrap();
    assert!(reading.status.locked(), "{}", reading.status.describe());
    assert!(reading.status.as_capable());
    let error = peer.time_error(&reading).unwrap();
    assert!(error.abs() < MICROSECOND, "{error} ns off");
}

#[test]
fn the_tester_takes_a_grandmasters_working_clock() {
    let (mut harness, _) = harness(true, None);
    let mut peer = TimePeer::working_clock_neighbor(&harness, 0);
    peer.cycle_link(&mut harness, 100 * MILLISECOND).unwrap();
    let mut samples = Vec::new();
    let deadline = harness.now() + SECOND;
    peer.run_until(&mut harness, deadline, &mut |event| {
        if let TimeEvent::WorkingClock(WorkingClockEvent::Sample {
            arrival,
            time,
            rate,
            ..
        }) = event
        {
            samples.push((*arrival, *time, *rate));
        }
        Control::Continue
    })
    .unwrap();
    assert!(samples.len() > 100, "{} samples in 1 s", samples.len());
    let (first, last) = (samples[0], samples[samples.len() - 1]);
    let rate = (last.1 - first.1) as f64 / (last.0 - first.0) as f64;
    // The simulated DUT's oscillator runs 12.5 ppm fast.
    assert!(((rate - 1.0) * 1e6 - 12.5).abs() < 0.01, "rate {rate}");
    // The tester's view of the DUT's time at any instant.
    let working_clock = peer.working_clock().unwrap();
    assert!(working_clock.time(harness.now()).is_some());
}

#[test]
fn an_endpoint_holds_over_then_loses_the_clock() {
    let (mut harness, _) = harness(false, None);
    let mut atdecc = Atdecc::new(&harness);
    atdecc.entity(&mut harness, 0).unwrap();
    let mut peer = TimePeer::working_clock_grandmaster(&harness, 0, -7);
    peer.cycle_link(&mut harness, 100 * MILLISECOND).unwrap();
    let deadline = harness.now() + SECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let now = harness.now();
    peer.working_clock().unwrap().faults.hold_syncs_until = Some(now + 200 * MILLISECOND);
    let deadline = now + 30 * MILLISECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let reading = peer.status(&mut harness, &mut atdecc).unwrap();
    assert!(reading.status.holdover(), "{}", reading.status.describe());
    let deadline = now + 70 * MILLISECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let reading = peer.status(&mut harness, &mut atdecc).unwrap();
    assert!(reading.status.lost(), "{}", reading.status.describe());
    let deadline = now + 400 * MILLISECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let reading = peer.status(&mut harness, &mut atdecc).unwrap();
    assert!(reading.status.locked(), "{}", reading.status.describe());
    assert_eq!(reading.status.losses, 1);
}

#[test]
fn a_fault_shows_in_the_status() {
    let fault = Some(Fault::Domain1(Domain1Fault::NoHoldoverIndication));
    let (mut harness, _) = harness(false, fault);
    let mut atdecc = Atdecc::new(&harness);
    atdecc.entity(&mut harness, 0).unwrap();
    let mut peer = TimePeer::working_clock_grandmaster(&harness, 0, -7);
    peer.cycle_link(&mut harness, 100 * MILLISECOND).unwrap();
    let deadline = harness.now() + SECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let now = harness.now();
    peer.working_clock().unwrap().faults.hold_syncs_until = Some(now + 200 * MILLISECOND);
    let deadline = now + 30 * MILLISECOND;
    peer.run_until(&mut harness, deadline, &mut |_| Control::Continue)
        .unwrap();
    let reading = peer.status(&mut harness, &mut atdecc).unwrap();
    assert!(!reading.status.holdover());
}
