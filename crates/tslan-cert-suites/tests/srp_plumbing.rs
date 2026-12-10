//! The stream plumbing the stream reservation tests stand on, against the
//! simulated DUT: its talker streams to the tester, its listener takes
//! the tester's stream, and an output started without MSRP streams.

use atdecc::DescriptorType;
use atdecc::acmp::AcmpStatus;
use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::pics::SrClass;
use tslan_cert_engine::sim::{Emission, SimConfig, SimDevice, SimHarness};
use tslan_cert_engine::srp::{
    AafHeader, AafLayout, FrameContext, ListenerState, SrpPeer, TesterStream, aaf_builder,
    class_domain,
};
use tslan_cert_engine::srp_atdecc;
use tslan_cert_engine::{Frame, Harness, MILLISECOND, MacAddress, Nanos, PortIndex, SECOND};
use tslan_faulty_dut::{FaultyDut, stream_endpoint};

fn harness() -> SimHarness {
    let pics = stream_endpoint();
    SimHarness::new(
        tslan_faulty_dut::device(&pics, None, false),
        SimConfig::default(),
    )
}

#[test]
fn a_dut_talker_streams_to_the_tester() {
    let mut harness = harness();
    let mut atdecc = Atdecc::new(&harness);
    let dut = atdecc.entity(&mut harness, 0).expect("the DUT's entity").id;
    let mut peer = SrpPeer::new(&harness, 0);
    peer.declare_domain(harness.now(), class_domain(SrClass::A));

    let answer = peer
        .connect_dut_talker(&mut harness, dut, 0)
        .expect("harness")
        .expect("an answer to CONNECT_TX");
    assert_eq!(answer.status, AcmpStatus::SUCCESS);
    let stream_id = answer.stream_id.0;
    let deadline = harness.now() + 3 * SECOND;
    let talker = peer
        .wait_for_talker(&mut harness, deadline, &mut |talker| {
            talker.stream_id == stream_id
        })
        .expect("harness")
        .expect("the DUT advertises the stream");
    assert_eq!(talker.vlan_id, 2);
    assert_eq!(talker.priority, 3);

    peer.declare_listener(harness.now(), stream_id, ListenerState::Ready);
    let deadline = harness.now() + 3 * SECOND;
    let first = peer
        .wait_for_stream(&mut harness, deadline, stream_id)
        .expect("harness");
    assert!(first.is_some(), "the DUT streams on Listener Ready");
    let deadline = harness.now() + 100 * MILLISECOND;
    let frames = peer
        .collect_stream(&mut harness, deadline, stream_id)
        .expect("harness");
    assert!(frames.len() >= 790, "{} frames in 100 ms", frames.len());
    let frame = &frames[0];
    let tag = frame.tag.expect("a VLAN tag");
    assert_eq!((tag.priority, tag.vlan), (3, 2));
    assert_eq!(frame.destination, MacAddress(talker.destination.0));
    let header = AafHeader::decode(&frame.avtpdu).expect("an AAF header");
    let layout = AafLayout::of(answer_format(&mut atdecc, &mut harness)).expect("AAF");
    assert!(header.matches(&layout));

    peer.withdraw_listener(harness.now(), stream_id);
    let deadline = harness.now() + 3 * SECOND;
    let (_, quiet) = peer
        .wait_for_stream_end(&mut harness, deadline, stream_id, 300 * MILLISECOND)
        .expect("harness");
    assert!(quiet, "the stream stops when the listener leaves");
    peer.disconnect_dut_talker(&mut harness, dut, 0)
        .expect("harness");
    peer.finish(&mut harness).expect("harness");
}

/// The format of the DUT's stream output 0, read over AEM.
fn answer_format(atdecc: &mut Atdecc, harness: &mut SimHarness) -> srp_atdecc::StreamFormat {
    srp_atdecc::stream_format(atdecc, harness, 0, DescriptorType::STREAM_OUTPUT, 0)
        .expect("GET_STREAM_FORMAT")
}

#[test]
fn a_dut_listener_takes_the_tester_stream() {
    let mut harness = harness();
    let mut atdecc = Atdecc::new(&harness);
    let dut = atdecc.entity(&mut harness, 0).expect("the DUT's entity").id;
    let format = srp_atdecc::stream_format(
        &mut atdecc,
        &mut harness,
        0,
        DescriptorType::STREAM_INPUT,
        0,
    )
    .expect("GET_STREAM_FORMAT");
    let mut peer = SrpPeer::new(&harness, 0);
    peer.declare_domain(harness.now(), class_domain(SrClass::A));
    let stream = TesterStream::aaf(peer.mac(), 0, class_domain(SrClass::A), format);
    let stream_id = stream.stream_id();
    peer.add_stream(harness.now(), stream, true);

    let answer = peer
        .bind_dut_listener(&mut harness, dut, 0, 0)
        .expect("harness")
        .expect("an answer to CONNECT_RX");
    assert_eq!(answer.status, AcmpStatus::SUCCESS);
    let deadline = harness.now() + 3 * SECOND;
    let state = peer
        .wait_for_listener(&mut harness, deadline, stream_id, &[ListenerState::Ready])
        .expect("harness");
    assert_eq!(state, Some(ListenerState::Ready));

    peer.set_sending(harness.now(), stream_id, true);
    peer.run_for(&mut harness, 100 * MILLISECOND)
        .expect("harness");
    peer.set_sending(harness.now(), stream_id, false);
    let sent = peer.stream_mut(stream_id).map_or(0, |stream| stream.sent);
    let counters = srp_atdecc::counters(
        &mut atdecc,
        &mut harness,
        0,
        DescriptorType::STREAM_INPUT,
        0,
    )
    .expect("GET_COUNTERS");
    let input = counters.stream_input().expect("STREAM_INPUT counters");
    assert_eq!(input.frames_rx.map(u64::from), Some(sent));
    assert_eq!(input.unsupported_format, Some(0));
    assert!(sent >= 790, "{sent} frames in 100 ms");

    peer.unbind_dut_listener(&mut harness, dut, 0)
        .expect("harness");
    peer.finish(&mut harness).expect("harness");
}

#[test]
fn a_payload_builder_shapes_the_tester_stream() {
    let harness = harness();
    let peer = SrpPeer::new(&harness, 0);
    let format = tslan_cert_engine::srp::aaf_format(48_000, 2, 8000);
    let layout = AafLayout::of(format).expect("AAF");
    let mut inner = aaf_builder(layout);
    let builder = Box::new(move |context: &FrameContext| {
        let mut avtpdu = inner(context);
        if let Some(last) = avtpdu.last_mut() {
            *last = 0x5a;
        }
        avtpdu
    });
    let mut stream = TesterStream::new(
        peer.mac(),
        3,
        class_domain(SrClass::A),
        format,
        u16::try_from(layout.pdu_length()).expect("a short AVTPDU"),
        layout.interval(),
        builder,
    );
    let context = FrameContext {
        stream_id: stream.stream_id(),
        sequence: 0,
        timestamp: 0,
        index: 0,
    };
    let avtpdu = (stream.builder)(&context);
    assert_eq!(avtpdu.last(), Some(&0x5a));
    assert_eq!(stream.stream_id() & 0xffff, 3);
}

/// The DUT, its output 0 started without MSRP at `start` and stopped at
/// `stop`, as a module that runs its own stream setup would.
struct Scripted {
    dut: FaultyDut,
    start: Nanos,
    stop: Nanos,
    started: bool,
    stopped: bool,
}

impl Scripted {
    fn next(&self) -> Option<Nanos> {
        if !self.started {
            Some(self.start)
        } else if !self.stopped {
            Some(self.stop)
        } else {
            None
        }
    }
}

impl SimDevice for Scripted {
    fn port_count(&self) -> usize {
        self.dut.port_count()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.dut.mac(port)
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        [self.dut.poll_timeout(), self.next()]
            .into_iter()
            .flatten()
            .min()
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if !self.started && now >= self.start {
            self.started = true;
            assert!(self.dut.start_stream_output(now, 0));
        }
        if self.started && !self.stopped && now >= self.stop {
            self.stopped = true;
            assert!(self.dut.stop_stream_output(0));
        }
        self.dut.handle_timeout(now, out);
    }

    fn handle_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        self.dut.handle_frame(now, port, frame, out);
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        self.dut.handle_transmitted(now, token, out);
    }

    fn set_link(&mut self, now: Nanos, port: PortIndex, up: bool) {
        self.dut.set_link(now, port, up);
    }
}

#[test]
fn an_output_started_without_msrp_streams() {
    let pics = stream_endpoint();
    let start = SimConfig::default().start + 500 * MILLISECOND;
    let dut = FaultyDut::for_pics(&pics, None, false);
    let stream_id = dut.stream_id(0);
    let device = Scripted {
        dut,
        start,
        stop: start + 200 * MILLISECOND,
        started: false,
        stopped: false,
    };
    let mut harness = SimHarness::new(Box::new(device), SimConfig::default());
    // No Domain and no Listener: MSRP would not start it.
    let mut peer = SrpPeer::new(&harness, 0);
    let deadline = start + SECOND;
    let first = peer
        .wait_for_stream(&mut harness, deadline, stream_id)
        .expect("harness")
        .expect("the stream starts");
    assert!(first >= start && first < start + 10 * MILLISECOND);
    let (last, quiet) = peer
        .wait_for_stream_end(&mut harness, start + SECOND, stream_id, 100 * MILLISECOND)
        .expect("harness");
    assert!(quiet);
    let last = last.expect("frames");
    assert!(last < start + 201 * MILLISECOND && last > start + 190 * MILLISECOND);
}

#[test]
fn the_sample_pics_file_is_the_simulated_stream_endpoint() {
    let text = include_str!("../../../scripts/pics/stream-endpoint.toml");
    let pics = tslan_cert_engine::pics::Pics::from_toml(text).expect("a PICS");
    assert_eq!(pics, stream_endpoint());
}
