//! AVB Lite Profile 1.0: endpoints on switches that know nothing of AVB.
//!
//! The tester plays the other AVB Lite endpoints on the DUT's link: one
//! that has fallen back and sends the beacon (profile 2.3), which makes
//! the DUT fall back too, and listeners from addresses of their own;
//! and the AVB Lite PTP grandmasters the DUT follows, tagged and
//! untagged, or the follower that measures the DUT's time once the DUT is
//! the grandmaster.

use ::atdecc::acmp::{AcmpStatus, Acmpdu};
use avb_mrp::Event as MrpEvent;
use gptp::message::Body;
use gptp::{ClockIdentity, MessageType};
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError, Entity};
use tslan_cert_engine::lite::LiteAnswerStatus;
use tslan_cert_engine::lite::{
    CvuSeen, FIRST_BEACON_WAIT, Ignorable, LEAVE_ALL_TIME, LISTENER, ListenerState, LiteController,
    LiteEvent, LiteFlags, LitePeer, LiteStatus, MEDIA_PRIORITY, MEDIA_VLAN, TalkerDeclaration,
    UNICAST, VlanTag, describe_listener, emulated_mac, has_endpoint_tlv, stream_frame,
};
use tslan_cert_engine::lite_ptp::{LiteGrandmaster, LitePtpPeer, PtpEvent, ptp_tag};
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MICROSECOND, MILLISECOND, MacAddress, Nanos, Outcome, SECOND,
    milliseconds, plural,
};

use crate::{Observes, Pics, Role, TestCase, Untested, UntestedRequirement};

mod modes;
mod transport;

pub use modes::OPERATOR_TESTS;

/// A test for endpoints that claim AVB Lite and are talkers.
pub fn lite_talkers(pics: &Pics) -> Option<&'static str> {
    if !pics.avb_lite {
        Some("the DUT does not claim AVB Lite")
    } else if !pics.has_role(Role::Talker) {
        Some("the DUT is not a talker")
    } else {
        None
    }
}

/// A test for listeners that claim AVB Lite, with a stream input to bind.
pub fn lite_listeners(pics: &Pics) -> Option<&'static str> {
    if !pics.avb_lite {
        Some("the DUT does not claim AVB Lite")
    } else if !pics.has_role(Role::Listener) {
        Some("the DUT is not a listener")
    } else if pics.streams.inputs.is_empty() {
        Some("the PICS lists no stream input to bind")
    } else {
        None
    }
}

/// A test for endpoints that claim AVB Lite.
pub fn lite_endpoints(pics: &Pics) -> Option<&'static str> {
    if !pics.avb_lite {
        Some("the DUT does not claim AVB Lite")
    } else if !pics.is_endpoint() {
        Some("the DUT is neither a talker nor a listener")
    } else {
        None
    }
}

/// A test for endpoints that claim AVB Lite and can be its PTP
/// grandmaster.
pub fn lite_grandmasters(pics: &Pics) -> Option<&'static str> {
    lite_endpoints(pics)
        .or_else(|| (!pics.lite.grandmaster_capable).then_some("the DUT cannot be grandmaster"))
}

/// A test for endpoints that claim AVB Lite and can be restarted during
/// the run.
pub fn lite_restartable(pics: &Pics) -> Option<&'static str> {
    lite_endpoints(pics).or_else(|| tslan_cert_engine::restart::restartable(pics.restart))
}

/// The AVB Lite requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "LITE-06",
        how: Untested::NotTestable(
            "EEE and PAUSE are advertised in autonegotiation, which shows only in the tester \
             NIC's link partner registers (as ethtool reads them), and the harness does not read \
             those yet; a PAUSE frame on the wire would show that the DUT sends one, not that it \
             neither advertises nor acts on PAUSE",
        ),
    },
    UntestedRequirement {
        requirement: "LITE-08",
        how: Untested::NotTestable(
            "presentation-time accuracy is measured at the DUT's media output against the \
             grandmaster's time, with an audio or video probe, which tslan-cert does not have",
        ),
    },
];

pub static TESTS: [TestCase; 17] = [
    TestCase {
        id: "LITE-01.1",
        requirement: "LITE-01",
        title: "AVB Lite PTP, tagged, untagged, corrected",
        purpose: "Makes the DUT fall back to AVB Lite, then plays an AVB Lite PTP grandmaster that \
        sends priority-tagged PTP, and another, better one that sends it untagged and announces \
        a link speed unlike the DUT's. Checks that the DUT follows each, as GET_LITE_STATUS \
        reports and its Delay_Req show, no faster than one Delay_Req a second, and, once the \
        second goes silent and the DUT is the grandmaster, that the DUT's time is off \
        tslan-cert's by the correction the link speeds call for, that it sends Sync every \
        125 ms on average, and that it answers tslan-cert's unicast Delay_Req unicast with a \
        logMessageInterval of 0. The correction needs precise time stamps.",
        observes: Observes::WireAndManagement,
        duration_seconds: 30,
        applies: lite_endpoints,
        ports: 1,
        run: follows_lite_ptp,
    },
    TestCase {
        id: "LITE-02.1",
        requirement: "LITE-02",
        title: "VLAN and priority of CVU SRP, media and PTP",
        purpose: "Makes the DUT fall back to AVB Lite, follow a grandmaster and then become the \
        grandmaster, and checks that every CVU SRP message it sends is tagged in its media VLAN \
        with priority 5, and, if its platform can tag PTP, that every PTP message it sends is \
        priority-tagged with VLAN 0 and priority 7. Then, for a talker, declares Listener Ready \
        for its stream from tslan-cert's own address, and checks the stream's frames for 1 s \
        as it checks CVU SRP.",
        observes: Observes::Wire,
        duration_seconds: 17,
        applies: lite_endpoints,
        ports: 1,
        run: marks,
    },
    TestCase {
        id: "LITE-03.1",
        requirement: "LITE-03",
        title: "Pacing of the stream it sends",
        purpose: "Makes the DUT fall back to AVB Lite with the beacon, waits for the stream it \
        declares in CVU SRP, and declares Listener Ready for it from tslan-cert's own address. \
        For 2 s from the first frame of the copy that comes, no MaxIntervalFrames + 1 frames of \
        it may arrive within 125 µs: the class measurement interval of Class A, and too many \
        for Class B's 250 µs as well, since AVB Lite marks both classes alike. Needs precise \
        time stamps. How copies to several listeners interleave is not checked, as a port sends \
        only from its own address.",
        observes: Observes::Wire,
        duration_seconds: 10,
        applies: lite_talkers,
        ports: 1,
        run: pacing,
    },
    TestCase {
        id: "LITE-04.1",
        requirement: "LITE-04",
        title: "CVU SRP talker and its refusals",
        purpose: "Makes the DUT fall back to AVB Lite with the beacon, reads its unicast fan-out \
        with GET_LITE_STATUS, and declares one listener more than it, the last from tslan-cert's \
        own address, after two it must ignore (one sent as a VENDOR_UNIQUE_RESPONSE, one under \
        another protocol_id), which must leave its committed egress at 0. Checks the format of \
        every CVU SRP message, that each declaration goes \
        twice JoinTime apart and is refreshed every 10 to 15 s, that the last listener alone is \
        refused with a Talker Failed sent to it, within 75% of the DUT's link, and that the \
        refusal is withdrawn once two listeners leave.",
        observes: Observes::WireAndManagement,
        duration_seconds: 40,
        applies: lite_talkers,
        ports: 1,
        run: talker_cvu_srp,
    },
    TestCase {
        id: "LITE-04.2",
        requirement: "LITE-04",
        title: "CVU SRP listener and its admission",
        purpose: "Makes the DUT fall back to AVB Lite with the beacon, advertises a stream of \
        tslan-cert's in CVU SRP and binds the DUT's first stream input to it with CONNECT_RX, \
        answering the DUT's probe. Checks the format of every CVU SRP message, that the DUT \
        declares Listener Ready to tslan-cert alone, twice JoinTime apart and refreshed within \
        15 s; then binds the input to a second stream of about 9.9 Gb/s, which no link of \
        the DUT's has room for: the DUT must withdraw the first with Lv and declare Asking \
        Failed for the second; and last, unbound with DISCONNECT_RX, withdraw that too.",
        observes: Observes::Wire,
        duration_seconds: 28,
        applies: lite_listeners,
        ports: 1,
        run: listener_cvu_srp,
    },
    TestCase {
        id: "LITE-05.1",
        requirement: "LITE-05",
        title: "GET_LITE_STATUS and SET_LITE_CONFIG",
        purpose: "Reads GET_LITE_STATUS as the link comes up and again after the beacon makes the \
        DUT fall back, which it must report with reason 1; checks NO_SUCH_DESCRIPTOR for an \
        interface it lacks and BAD_ARGUMENTS for a reserved bit; and toggles escalation with \
        SET_LITE_CONFIG, checking the answer and GET_LITE_STATUS after it, then sets it back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 5,
        applies: lite_endpoints,
        ports: 1,
        run: status_and_config,
    },
    TestCase {
        id: "LITE-07.1",
        requirement: "LITE-07",
        title: "Grandmaster Link TLV in Announce",
        purpose: "Makes the DUT fall back to AVB Lite with no other grandmaster to hear, so that \
        it becomes the grandmaster, and checks that each Announce it sends carries the \
        Grandmaster Link TLV with its own link speed.",
        observes: Observes::Wire,
        duration_seconds: 13,
        applies: lite_grandmasters,
        ports: 1,
        run: grandmaster_link,
    },
    TestCase {
        id: "LITE-09.1",
        requirement: "LITE-09",
        title: "Endpoint TLV in every Pdelay message",
        purpose: "Plays a gPTP neighbor for 4 s and checks that each Pdelay_Req, Pdelay_Resp and \
        Pdelay_Resp_Follow_Up the DUT sends carries the Endpoint Declaration TLV with type \
        0x8000. Then sends one beacon whose TLV has the older type, 0x0003, which the DUT must \
        recognize: GET_LITE_STATUS must report AVB Lite active for reason 1 within 1.5 s. Where \
        it does not report AVB Lite, the DUT's Pdelay_Req over the next 4 s must come no faster \
        than beacons, 2 at most, against gPTP's one a second.",
        observes: Observes::WireAndManagement,
        duration_seconds: 9,
        applies: lite_endpoints,
        ports: 1,
        run: modes::endpoint_tlv,
    },
    TestCase {
        id: "LITE-10.1",
        requirement: "LITE-10",
        title: "When it falls back, and how long",
        purpose: "Leaves the DUT's Pdelay_Req unanswered and reads GET_LITE_STATUS after each: it \
        must not fall back before 9 have gone unanswered, and must fall back by the 14th. Then \
        plays a gPTP neighbor for 8 s: the DUT must stay in AVB Lite, and declare no MSRP \
        Talker or Listener from the fallback on (Domains and withdrawals may go). The link then \
        goes down and up with the neighbor on it: 3 s later the DUT must be in standard AVB, \
        and a beacon 12 s after link-up must still make it fall back, for reason 1. Where \
        GET_LITE_STATUS does not report AVB Lite, the wire shows the fallback: a 2 s gap in its \
        Pdelay_Req, no answer to the neighbor, and no more than 2 Pdelay_Req in 4 s.",
        observes: Observes::WireAndManagement,
        duration_seconds: 40,
        applies: lite_endpoints,
        ports: 1,
        run: modes::fallback_conditions,
    },
    TestCase {
        id: "LITE-11.1",
        requirement: "LITE-11",
        title: "Stays in AVB beside a gPTP neighbor",
        purpose: "Plays a gPTP neighbor that answers every Pdelay_Req and asks for its own, \
        without the Endpoint Declaration TLV, for 55 s from link-up, then reads GET_LITE_STATUS. \
        A DUT in standard AVB passes, as does one in AVB Lite for reason 4, configured; one that \
        fell back for another reason gets WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 58,
        applies: lite_endpoints,
        ports: 1,
        run: modes::stays_standard,
    },
    TestCase {
        id: "LITE-12.1",
        requirement: "LITE-12",
        title: "Beacon after the fallback",
        purpose: "Leaves the DUT's first Pdelay_Req unanswered, then sends the beacon. For 10.5 s \
        unanswered, and 10.5 s more with each answered as a gPTP neighbor would, the DUT's \
        beacons must go to 01:80:C2:00:00:0E every 3 s, give or take 0.5 s, with the Endpoint \
        Declaration TLV, their sequenceId going on by one from its last gPTP Pdelay_Req.",
        observes: Observes::WireAndManagement,
        duration_seconds: 28,
        applies: lite_endpoints,
        ports: 1,
        run: modes::beacons,
    },
    TestCase {
        id: "LITE-13.1",
        requirement: "LITE-13",
        title: "Unsolicited GET_LITE_STATUS",
        purpose: "Registers tslan-cert's controller with REGISTER_UNSOLICITED_NOTIFICATION, then \
        checks that it is sent GET_LITE_STATUS unsolicited within 2 s of the DUT falling back, \
        and within 2 s of a second controller changing escalation with SET_LITE_CONFIG. Then \
        plays the grandmaster the DUT follows and steps its time 200 µs: an unsolicited status \
        must report the offset beyond 50 µs within 3 s, and another the offset back within \
        50 µs within 10 s.",
        observes: Observes::WireAndManagement,
        duration_seconds: 28,
        applies: lite_endpoints,
        ports: 1,
        run: modes::unsolicited,
    },
    TestCase {
        id: "LITE-14.1",
        requirement: "LITE-14",
        title: "Configuration kept across a restart",
        purpose: "Allows escalation with SET_LITE_CONFIG, restarts the DUT as its PICS says, with \
        REBOOT or by asking the operator, and once its Pdelay_Req come back after a pause, \
        checks that GET_LITE_STATUS still allows escalation. Sets escalation back as it was.",
        observes: Observes::WireAndManagement,
        duration_seconds: 70,
        applies: lite_restartable,
        ports: 1,
        run: modes::config_kept,
    },
    TestCase {
        id: "LITE-15.1",
        requirement: "LITE-15",
        title: "Unicast copies and escalation",
        purpose: "Allows escalation, makes the DUT fall back, and declares as many listeners as \
        its unicast fan-out limit, each from an address of its own: each must get frames of the \
        stream at its own address. One listener more must make the DUT declare a multicast \
        address and then, within 1 s and not before, send the stream there. Once two leave, it \
        must send unicast again within 1 s, and then, within 1 s, declare the unicast address.",
        observes: Observes::WireAndManagement,
        duration_seconds: 14,
        applies: lite_talkers,
        ports: 1,
        run: transport::talker_transport,
    },
    TestCase {
        id: "LITE-16.1",
        requirement: "LITE-16",
        title: "Listener follows unicast and multicast",
        purpose: "Makes the DUT fall back, binds its stream input 0 to a stream tslan-cert \
        declares unicast, and sends 50 frames of it to the DUT's address; then declares a \
        multicast address for it and, a second later, sends 50 more there. STREAM_INPUT 0's \
        frames_rx must count each lot, and the DUT must keep its Listener declaration through \
        the change.",
        observes: Observes::WireAndManagement,
        duration_seconds: 12,
        applies: lite_listeners,
        ports: 1,
        run: transport::listener_transport,
    },
    TestCase {
        id: "LITE-17.1",
        requirement: "LITE-17",
        title: "Media VLAN set to 0 and 2",
        purpose: "Asks the operator to set the DUT's media VLAN to 0, then to 2. After each, \
        GET_LITE_STATUS must report it, and, after the beacon makes the DUT fall back, its CVU \
        SRP must be tagged to match: untagged or priority-tagged for 0.",
        observes: Observes::WireAndManagement,
        duration_seconds: 12,
        applies: lite_endpoints,
        ports: 1,
        run: modes::media_vlan,
    },
    TestCase {
        id: "LITE-18.1",
        requirement: "LITE-18",
        title: "Listener hears its media VLAN",
        purpose: "Makes the DUT fall back and advertises a stream in its media VLAN while its \
        stream input is unbound, then 1.5 s later binds the input with nothing declared after: \
        the DUT must declare Listener Ready within 3 s, having heard the advertisement. Then asks \
        the operator to set the media VLAN to 0, advertises a stream untagged and binds the input \
        to it: the DUT must declare Listener Ready within 3 s and take 50 untagged frames of the \
        stream, as frames_rx counts where it reports it. Last, asks the operator to set the media \
        VLAN back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 19,
        applies: lite_listeners,
        ports: 1,
        run: transport::media_vlan_reception,
    },
];

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

fn seconds(time: Nanos) -> f64 {
    milliseconds(time) / 1000.0
}

/// The outcome when the DUT's state cannot be read: inconclusive, or the
/// harness's own error.
fn unreadable(error: AtdeccError, evidence: Vec<Evidence>) -> Result<Outcome, HarnessError> {
    match error {
        AtdeccError::Harness(error) => Err(error),
        error => Ok(Outcome::inconclusive(
            format!("the DUT's AVB Lite state could not be read: {error}"),
            evidence,
        )),
    }
}

/// Sends of one declaration that belong together: the first, and the
/// same again JoinTime later.
const BURST: Nanos = 400 * MILLISECOND;

/// How far a send JoinTime later may be from 200 ms.
const JOIN_EARLIEST: Nanos = 150 * MILLISECOND;
const JOIN_LATEST: Nanos = 300 * MILLISECOND;

/// How far a refresh may be from the 10 to 15 s the profile allows, for
/// the DUT's scheduling and the tester's.
const REFRESH_SLACK: Nanos = 250 * MILLISECOND;

/// Groups send times into bursts: those within 400 ms of a burst's first.
fn bursts(times: &[Nanos]) -> Vec<Vec<Nanos>> {
    let mut bursts: Vec<Vec<Nanos>> = Vec::new();
    for &time in times {
        match bursts.last_mut() {
            Some(burst) if time - burst[0] <= BURST => burst.push(time),
            _ => bursts.push(vec![time]),
        }
    }
    bursts
}

/// What is wrong with a burst of sends of one declaration, if anything:
/// it must hold a second send JoinTime after the first. A burst too close
/// to `end` to have its second send yet is let be.
fn burst_problem(burst: &[Nanos], end: Nanos, what: &str) -> Option<(Nanos, String)> {
    let first = burst[0];
    let Some(&second) = burst.get(1) else {
        return (end - first > BURST).then(|| {
            (
                first,
                format!(
                    "sent {what} once, at {:.3} s, and not again JoinTime (200 ms) later",
                    seconds(first)
                ),
            )
        });
    };
    let gap = second - first;
    (!(JOIN_EARLIEST..=JOIN_LATEST).contains(&gap)).then(|| {
        (
            second,
            format!(
                "sent {what} again {:.0} ms after the first send, not JoinTime (200 ms) later",
                milliseconds(gap)
            ),
        )
    })
}

/// Checks a declaration's sends from first to `end`: each burst has its
/// second send JoinTime after its first, and refreshes come every 10 to
/// 15 s. The first refresh may come sooner, as the refresh timer runs
/// apart from when the declaration was first made. The problem and its
/// time, or a summary.
fn check_timing(times: &[Nanos], end: Nanos, what: &str) -> Result<String, (Nanos, String)> {
    let bursts = bursts(times);
    for burst in &bursts {
        if let Some(problem) = burst_problem(burst, end, what) {
            return Err(problem);
        }
    }
    let starts: Vec<Nanos> = bursts.iter().map(|burst| burst[0]).collect();
    let longest = LEAVE_ALL_TIME * 3 / 2 + REFRESH_SLACK;
    for (index, pair) in starts.windows(2).enumerate() {
        let gap = pair[1] - pair[0];
        let shortest = if index == 0 {
            0
        } else {
            LEAVE_ALL_TIME - REFRESH_SLACK
        };
        if !(shortest..=longest).contains(&gap) {
            return Err((
                pair[1],
                format!(
                    "refreshed {what} {:.2} s after the sends before, not 10 to 15 s",
                    seconds(gap)
                ),
            ));
        }
    }
    if let Some(&last) = starts.last()
        && end - last > longest
    {
        return Err((
            end,
            format!(
                "sent {what} last at {:.2} s and did not refresh it in the {:.2} s since",
                seconds(last),
                seconds(end - last)
            ),
        ));
    }
    let refreshes = match starts.len() {
        0 | 1 => String::new(),
        2 => ", refreshed within 15 s".to_owned(),
        count => format!(
            ", and {} between refreshes, each 10 to 15 s",
            plural(count - 2, "interval", "intervals")
        ),
    };
    Ok(format!(
        "{} of {what}, each twice JoinTime apart{refreshes}",
        plural(starts.len(), "burst", "bursts"),
    ))
}

/// LITE-03.1: the copy of its stream the DUT sends tslan-cert keeps to
/// MaxIntervalFrames in each class measurement interval.
fn pacing(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    /// Class A's class measurement interval, the shorter of the two.
    const CLASS_INTERVAL: Nanos = 125 * MICROSECOND;
    /// What a hardware time stamp may be off by.
    const STAMP_SLACK: Nanos = 2 * MICROSECOND;
    const DECLARE_WAIT: Nanos = 4 * SECOND;
    const MEDIA_WAIT: Nanos = 2 * SECOND;
    const OBSERVE: Nanos = 2 * SECOND;

    let mut evidence = Vec::new();
    if !harness.precise_time_stamps() {
        return Ok(Outcome::inconclusive(
            "the port's time stamps are not precise enough to see a stream's pacing within a \
             125 µs class measurement interval",
            evidence,
        ));
    }
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    // A reported 0 is media VLAN 0: priority tags alone.
    let media_vlan = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => Some(status.media_vlan_id),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(_) => None,
    }
    .unwrap_or(MEDIA_VLAN);
    let tester = harness.mac(0);
    let mut peer = LitePeer::new(harness, 0);
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(
        up,
        "link up; tslan-cert sends the beacon with the DUT's first frame, then every 3 s",
    ));
    let mut declared: Option<TalkerDeclaration> = None;
    peer.run_until(harness, up + DECLARE_WAIT, &mut |event| {
        if let LiteEvent::Cvu(seen) = event
            && seen.source == dut.mac
            && seen.to_all()
            && let Some(talker) = seen.declarations.iter().find_map(|declaration| {
                declaration
                    .talker
                    .filter(|_| declaration.declares() && !declaration.failed())
            })
        {
            declared = Some(talker);
            return Control::Stop;
        }
        Control::Continue
    })?;
    let Some(declaration) = declared else {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT declared no stream in CVU SRP within {} s of the link coming up",
                DECLARE_WAIT / SECOND
            ),
            evidence,
        ));
    };
    let stream = declaration.stream_id;
    let tag = Some(VlanTag::new(MEDIA_PRIORITY, media_vlan));
    let listened = peer.listen(harness, tester, stream, dut.mac, ListenerState::Ready, tag)?;
    evidence.push(note(
        listened,
        format!("tslan-cert declares Listener Ready for stream {stream:016x}"),
    ));
    let mut frames: Vec<Nanos> = Vec::new();
    let mut refused = None;
    peer.run_until(harness, listened + MEDIA_WAIT + OBSERVE, &mut |event| {
        match event {
            LiteEvent::Frame(received)
                if received.frame.source == dut.mac
                    && received.frame.destination == tester
                    && stream_frame(&received.frame).is_some_and(|(id, _)| id == stream) =>
            {
                if frames
                    .first()
                    .is_none_or(|first| received.time - first <= OBSERVE)
                {
                    frames.push(received.time);
                }
            }
            LiteEvent::Cvu(seen) if seen.source == dut.mac && seen.destination == tester => {
                if let Some(declaration) = seen.about(stream)
                    && declaration.failed()
                    && declaration.declares()
                {
                    refused = declaration.talker.and_then(|talker| talker.failure);
                }
            }
            _ => {}
        }
        Control::Continue
    })?;
    peer.withdraw(harness, tester, stream)?;
    if let Some(failure) = refused {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT refused tslan-cert's listener with code {}, so no copy of its stream \
                 came to check",
                failure.code
            ),
            evidence,
        ));
    }
    let (Some(&first), Some(&last)) = (frames.first(), frames.last()) else {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent no frame of its stream to tslan-cert within {} s of its Listener \
                 Ready",
                (MEDIA_WAIT + OBSERVE) / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(first, "the stream's first frame to tslan-cert"));
    let most = usize::from(declaration.max_interval_frames.max(1));
    if let Some(window) = frames
        .windows(most + 1)
        .find(|window| window[most] - window[0] < CLASS_INTERVAL - STAMP_SLACK)
    {
        let span = window[most] - window[0];
        evidence.push(note(
            window[0],
            format!("{} frames in {:.1} µs", most + 1, micros(span)),
        ));
        return Ok(Outcome::fail(
            format!(
                "sent {} frames of its stream to tslan-cert within {:.1} µs, more than its \
                 MaxIntervalFrames of {most} in a 125 µs class measurement interval",
                most + 1,
                micros(span)
            ),
            evidence,
        ));
    }
    let closest = frames
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .min()
        .unwrap_or(0);
    Ok(Outcome::pass(
        format!(
            "{} of its stream to tslan-cert in {:.1} s, never more than {most} in 125 µs; the \
             closest two {:.1} µs apart",
            plural(frames.len(), "frame", "frames"),
            seconds(last - first),
            micros(closest)
        ),
        evidence,
    ))
}

fn micros(time: Nanos) -> f64 {
    milliseconds(time) * 1000.0
}

/// What LITE-04.2 sees of the DUT's CVU SRP as a listener, message by
/// message, and the first thing wrong with it.
struct ListenerWatch {
    dut: Entity,
    tester: MacAddress,
    last_sequence: Option<u16>,
    messages: usize,
    /// The DUT's Listener declarations: when, for which stream, the event,
    /// and the state.
    declarations: Vec<(Nanos, u64, MrpEvent, Option<ListenerState>)>,
    failure: Option<(Nanos, String)>,
}

impl ListenerWatch {
    fn new(dut: Entity, tester: MacAddress) -> Self {
        Self {
            dut,
            tester,
            last_sequence: None,
            messages: 0,
            declarations: Vec::new(),
            failure: None,
        }
    }

    fn fail(&mut self, time: Nanos, problem: String) {
        if self.failure.is_none() {
            self.failure = Some((time, problem));
        }
    }

    fn take(&mut self, event: &LiteEvent) -> Control {
        if let LiteEvent::Cvu(seen) = event
            && seen.source == self.dut.mac
        {
            self.take_cvu(seen);
        }
        Control::Continue
    }

    fn take_cvu(&mut self, seen: &CvuSeen) {
        self.messages += 1;
        let time = seen.time;
        if let Some(problem) = seen.format_problem() {
            self.fail(
                time,
                format!("a CVU SRP message {problem}: {}", seen.describe()),
            );
            return;
        }
        if seen.sender != self.dut.id {
            self.fail(
                time,
                format!(
                    "a CVU SRP message names entity {:016x} as its sender, not the DUT's {:016x}",
                    seen.sender.0, self.dut.id.0
                ),
            );
        }
        if let Some(last) = self.last_sequence {
            let step = seen.sequence.wrapping_sub(last);
            if step == 0 || step >= 0x8000 {
                self.fail(
                    time,
                    format!(
                        "sequence_id went from {last} to {}; it is one more in each CVU SRP \
                         message than in the one before",
                        seen.sequence
                    ),
                );
            }
        }
        self.last_sequence = Some(seen.sequence);
        if !seen.from_listener() {
            return;
        }
        if seen.destination != self.tester {
            let whom = if seen.to_all() {
                "to every endpoint".to_owned()
            } else {
                format!("to {}", seen.destination)
            };
            self.fail(
                time,
                format!(
                    "sent its Listener declaration {whom}, not to its talker, tslan-cert, alone: \
                     {}",
                    seen.describe()
                ),
            );
        }
        for declaration in &seen.declarations {
            self.declarations.push((
                time,
                declaration.stream_id,
                declaration.event,
                declaration.listener,
            ));
        }
    }

    /// When the DUT declared for `stream_id`, withdrawals left out.
    fn declared(&self, stream_id: u64) -> Vec<Nanos> {
        self.declarations
            .iter()
            .filter(|(_, stream, event, _)| *stream == stream_id && *event != MrpEvent::Lv)
            .map(|(time, ..)| *time)
            .collect()
    }

    /// The state the DUT first declared for `stream_id` after `after`.
    fn state_after(&self, stream_id: u64, after: Nanos) -> Option<(Nanos, ListenerState)> {
        self.declarations
            .iter()
            .filter(|(time, stream, event, _)| {
                *time >= after && *stream == stream_id && *event != MrpEvent::Lv
            })
            .find_map(|(time, _, _, state)| state.map(|state| (*time, state)))
    }

    /// When the DUT withdrew `stream_id` after `after`, if it did.
    fn withdrew(&self, stream_id: u64, after: Nanos) -> Option<Nanos> {
        self.declarations
            .iter()
            .find(|(time, stream, event, _)| {
                *time >= after && *stream == stream_id && *event == MrpEvent::Lv
            })
            .map(|(time, ..)| *time)
    }
}

/// A stream of tslan-cert's as an AVB Lite talker declares it: `frames`
/// frames of `frame_size` octets each 125 µs, in the media VLAN at AVB
/// Lite's priority, sent unicast.
fn tester_stream(frame_size: u16, frames: u16, vlan: u16) -> TalkerDeclaration {
    TalkerDeclaration {
        stream_id: 0,
        destination: ::atdecc::MacAddress(UNICAST.0),
        vlan_id: vlan,
        max_frame_size: frame_size,
        max_interval_frames: frames,
        priority: MEDIA_PRIORITY,
        rank: true,
        accumulated_latency: 125_000,
        failure: None,
        event: MrpEvent::New,
    }
}

/// The outcome when the DUT did not take a CONNECT_RX or DISCONNECT_RX,
/// or `None` when it did.
fn not_bound(answer: Option<Acmpdu>, what: &str, evidence: &[Evidence]) -> Option<Outcome> {
    match answer {
        None => Some(Outcome::inconclusive(
            format!("the DUT did not answer {what}"),
            evidence.to_vec(),
        )),
        Some(answer) if answer.status != AcmpStatus::SUCCESS => Some(Outcome::inconclusive(
            format!("the DUT answered {what} with status {}", answer.status.0),
            evidence.to_vec(),
        )),
        Some(_) => None,
    }
}

/// LITE-04.2: the DUT's CVU SRP as a listener, and its admission of a
/// stream against its own link.
fn listener_cvu_srp(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const DECLARE_WAIT: Nanos = 3 * SECOND;
    const LEAVE_WAIT: Nanos = 2 * SECOND;
    /// Long enough to see the declaration refreshed: 15 s and JoinTime.
    const REFRESH_WATCH: Nanos = 15_500 * MILLISECOND;
    const SETTLE: Nanos = 500 * MILLISECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    // A reported 0 is media VLAN 0: priority tags alone.
    let media_vlan = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => Some(status.media_vlan_id),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            evidence.push(note(
                harness.now(),
                format!("GET_LITE_STATUS: {error}; the media VLAN is taken to be 2"),
            ));
            None
        }
    }
    .unwrap_or(MEDIA_VLAN);
    let tag = Some(VlanTag::new(MEDIA_PRIORITY, media_vlan));
    let mut peer = LitePeer::new(harness, 0);
    let mut watch = ListenerWatch::new(dut, peer.mac());
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    evidence.push(note(
        up,
        "link up; tslan-cert sends the beacon with the DUT's first frame, then every 3 s",
    ));
    peer.run_until(harness, up + FIRST_BEACON_WAIT + SETTLE, &mut |event| {
        watch.take(event)
    })?;

    // A stream any link has room for, and the input bound to it.
    let small = tester_stream(72, 1, media_vlan);
    let stream = peer.advertise(harness, 0, small, tag)?;
    evidence.push(note(
        harness.now(),
        format!(
            "tslan-cert advertises stream {stream:016x}, {} kb/s, and binds the DUT's stream \
             input 0 to it",
            small.bandwidth(8000) / 1000
        ),
    ));
    // What the DUT sends from the command on counts: it may come before
    // its answer.
    let bound = harness.now();
    let answer = peer.bind(harness, dut.id, 0, Some(0), &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "CONNECT_RX for its stream input 0", &evidence) {
        return Ok(outcome);
    }
    // Declared again now the input is bound, for a DUT that hears the
    // media VLAN only then (LITE-18.1 judges that).
    peer.advertise(harness, 0, small, tag)?;
    peer.run_until(harness, bound + DECLARE_WAIT, &mut |event| {
        watch.take(event)
    })?;
    if let Some((time, problem)) = watch.failure.take() {
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    let Some((first, state)) = watch.state_after(stream, bound) else {
        if let Some(outcome) = not_in_lite(&mut controller, &mut atdecc, harness, &evidence)? {
            return Ok(outcome);
        }
        return Ok(Outcome::fail(
            format!(
                "declared no Listener in CVU SRP within {} s of being bound to a stream \
                 tslan-cert advertises",
                DECLARE_WAIT / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(
        first,
        format!("declared Listener {}", describe_listener(state)),
    ));
    if state != ListenerState::Ready {
        return Ok(Outcome::fail(
            format!(
                "declared Listener {} for a stream of {} kb/s, which its link has room for",
                describe_listener(state),
                small.bandwidth(8000) / 1000
            ),
            evidence,
        ));
    }
    peer.run_until(harness, first + REFRESH_WATCH, &mut |event| {
        watch.take(event)
    })?;
    if let Some((time, problem)) = watch.failure.take() {
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    let timing = match check_timing(
        &watch.declared(stream),
        harness.now(),
        "its Listener declaration",
    ) {
        Ok(summary) => summary,
        Err((time, problem)) => {
            evidence.push(note(time, problem.clone()));
            return Ok(Outcome::fail(problem, evidence));
        }
    };

    // The input moves to a stream no link of the DUT's has room for.
    let big = tester_stream(1500, 100, media_vlan);
    let too_big = peer.advertise(harness, 1, big, tag)?;
    evidence.push(note(
        harness.now(),
        format!(
            "tslan-cert advertises stream {too_big:016x}, {} Mb/s, and binds input 0 to it",
            big.bandwidth(8000) / 1_000_000
        ),
    ));
    let moved = harness.now();
    let answer = peer.bind(harness, dut.id, 0, Some(1), &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "CONNECT_RX to a second stream", &evidence) {
        return Ok(outcome);
    }
    peer.run_until(harness, moved + DECLARE_WAIT, &mut |event| {
        watch.take(event)
    })?;
    if let Some((time, problem)) = watch.failure.take() {
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    if watch.withdrew(stream, moved).is_none() {
        return Ok(Outcome::fail(
            format!(
                "did not withdraw its Listener declaration for stream {stream:016x} with Lv \
                 within {} s of its stream input being bound to another",
                DECLARE_WAIT / SECOND
            ),
            evidence,
        ));
    }
    match watch.state_after(too_big, moved) {
        None => {
            return Ok(Outcome::fail(
                format!(
                    "declared no Listener for a stream its link has no room for within {} s; \
                     it declares Asking Failed",
                    DECLARE_WAIT / SECOND
                ),
                evidence,
            ));
        }
        Some((time, ListenerState::AskingFailed)) => {
            evidence.push(note(time, "declared Listener Asking Failed"));
        }
        Some((time, state)) => {
            evidence.push(note(
                time,
                format!("declared Listener {}", describe_listener(state)),
            ));
            return Ok(Outcome::fail(
                format!(
                    "declared Listener {} for a stream of {} Mb/s, beyond 75% of its link, \
                     where it declares Asking Failed",
                    describe_listener(state),
                    big.bandwidth(8000) / 1_000_000
                ),
                evidence,
            ));
        }
    }

    // Unbound, it withdraws.
    let unbound = harness.now();
    let answer = peer.bind(harness, dut.id, 0, None, &mut |event| watch.take(event))?;
    if let Some(outcome) = not_bound(answer, "DISCONNECT_RX for its stream input 0", &evidence) {
        return Ok(outcome);
    }
    peer.run_until(harness, unbound + LEAVE_WAIT, &mut |event| {
        watch.take(event)
    })?;
    peer.stop_advertising(harness, 0)?;
    peer.stop_advertising(harness, 1)?;
    if let Some((time, problem)) = watch.failure.take() {
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    if watch.withdrew(too_big, unbound).is_none() {
        return Ok(Outcome::fail(
            format!(
                "did not withdraw its Listener declaration with Lv within {} s of \
                 DISCONNECT_RX",
                LEAVE_WAIT / SECOND
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(
        format!(
            "{} CVU SRP messages well formed; Listener Ready to tslan-cert alone, {timing}; \
             Asking Failed for a stream beyond its link; each withdrawn with Lv",
            watch.messages
        ),
        evidence,
    ))
}

/// A Talker Failed from the DUT to one listener.
#[derive(Debug, Clone, Copy)]
struct Refusal {
    time: Nanos,
    declares: bool,
    code: u8,
}

/// What LITE-04.1 sees of the DUT's CVU SRP, message by message, and the
/// first thing wrong with it.
struct TalkerWatch {
    dut: Entity,
    tester: MacAddress,
    /// The media VLAN the DUT reports, when it does.
    media_vlan: Option<u16>,
    /// The stream the DUT declares, the first it declares.
    stream: Option<u64>,
    last_sequence: Option<u16>,
    /// Forward jumps of sequence_id, as messages to the emulated
    /// listeners' own addresses do on a port that does not take them in.
    sequence_jumps: usize,
    messages: usize,
    /// Sends of the stream's Talker Advertise, to every endpoint.
    advertised: Vec<Nanos>,
    /// Talker Failed sent to the tester's own address.
    refusals: Vec<Refusal>,
    /// Talker Failed sent to the emulated listeners' addresses, as the
    /// simulation and a promiscuous port see.
    other_refusals: Vec<(Nanos, MacAddress, u8)>,
    /// The tag of the DUT's first CVU SRP message.
    tag: Option<Option<VlanTag>>,
    failure: Option<(Nanos, String)>,
    evidence: Vec<Evidence>,
}

impl TalkerWatch {
    fn new(dut: Entity, tester: MacAddress, status: Option<&LiteStatus>) -> Self {
        Self {
            dut,
            tester,
            media_vlan: status.map(|status| status.media_vlan_id),
            stream: None,
            last_sequence: None,
            sequence_jumps: 0,
            messages: 0,
            advertised: Vec::new(),
            refusals: Vec::new(),
            other_refusals: Vec::new(),
            tag: None,
            failure: None,
            evidence: Vec::new(),
        }
    }

    fn fail(&mut self, time: Nanos, problem: String) {
        if self.failure.is_none() {
            self.failure = Some((time, problem));
        }
    }

    fn take(&mut self, event: &LiteEvent) -> Control {
        if let LiteEvent::Cvu(seen) = event
            && seen.source == self.dut.mac
        {
            self.take_cvu(seen);
        }
        Control::Continue
    }

    fn take_cvu(&mut self, seen: &CvuSeen) {
        self.messages += 1;
        let time = seen.time;
        if let Some(problem) = seen.format_problem() {
            self.fail(
                time,
                format!("a CVU SRP message {problem}: {}", seen.describe()),
            );
            return;
        }
        if seen.sender != self.dut.id {
            self.fail(
                time,
                format!(
                    "a CVU SRP message names entity {:016x} as its sender, not the DUT's {:016x}",
                    seen.sender.0, self.dut.id.0
                ),
            );
        }
        if let Some(last) = self.last_sequence {
            let step = seen.sequence.wrapping_sub(last);
            if step == 0 || step >= 0x8000 {
                self.fail(
                    time,
                    format!(
                        "sequence_id went from {last} to {}; it is one more in each CVU SRP \
                         message than in the one before",
                        seen.sequence
                    ),
                );
            } else if step > 1 {
                self.sequence_jumps += 1;
            }
        }
        self.last_sequence = Some(seen.sequence);
        if self.tag.is_none() {
            self.tag = Some(seen.tag);
        }
        if seen.message_kind == Some(LISTENER) {
            return;
        }
        for declaration in &seen.declarations {
            let Some(talker) = declaration.talker else {
                continue;
            };
            match (declaration.failed(), seen.to_all()) {
                (false, true) => {
                    if !declaration.declares() {
                        self.evidence
                            .push(note(time, format!("withdrew: {}", seen.describe())));
                        continue;
                    }
                    let stream = *self.stream.get_or_insert(declaration.stream_id);
                    if declaration.stream_id != stream {
                        continue;
                    }
                    if self.advertised.is_empty() {
                        self.evidence
                            .push(note(time, format!("first {}", seen.describe())));
                    }
                    self.advertised.push(time);
                    if talker.destination.0 != UNICAST.0 {
                        self.fail(
                            time,
                            format!(
                                "declared destination_address {} for its stream, which goes \
                                 unicast: the address is 00:00:00:00:00:00 until the stream \
                                 escalates, and escalation is not allowed",
                                MacAddress(talker.destination.0)
                            ),
                        );
                    }
                    if talker.priority != MEDIA_PRIORITY {
                        self.fail(
                            time,
                            format!(
                                "declared priority {} for its stream, not 5",
                                talker.priority
                            ),
                        );
                    }
                    if let Some(vlan) = self.media_vlan
                        && talker.vlan_id != vlan
                    {
                        self.fail(
                            time,
                            format!(
                                "declared VLAN {} for its stream, not its media VLAN {vlan}",
                                talker.vlan_id
                            ),
                        );
                    }
                }
                (false, false) => self.fail(
                    time,
                    format!(
                        "sent a Talker Advertise to {}: a talker sends to one endpoint only to \
                         refuse it",
                        seen.destination
                    ),
                ),
                (true, true) => {
                    if declaration.declares() {
                        self.fail(
                            time,
                            format!(
                                "sent a Talker Failed to every endpoint, where only the refused \
                                 listener is told: {}",
                                seen.describe()
                            ),
                        );
                    }
                }
                (true, false) => {
                    let failure = talker.failure.unwrap_or(msrp_failure_none());
                    let [a, b, c, d, e, f] = self.dut.mac.0;
                    let bridge = u64::from_be_bytes([0, 0, a, b, c, d, e, f]);
                    if declaration.declares() && failure.bridge_id != bridge {
                        self.fail(
                            time,
                            format!(
                                "refused a listener with Bridge ID {:016x}, not its own address \
                                 after a priority of 0, {bridge:016x}",
                                failure.bridge_id
                            ),
                        );
                    }
                    if seen.destination == self.tester {
                        self.refusals.push(Refusal {
                            time,
                            declares: declaration.declares(),
                            code: failure.code,
                        });
                        self.evidence.push(note(time, seen.describe()));
                    } else if declaration.declares() {
                        self.other_refusals
                            .push((time, seen.destination, failure.code));
                    }
                }
            }
        }
    }

    /// The first refusal to the tester's listener from `since`, and the
    /// send of it that follows JoinTime later, if any.
    fn refused_since(&self, since: Nanos) -> Option<(Refusal, Option<Refusal>)> {
        let mut declared = self
            .refusals
            .iter()
            .filter(|refusal| refusal.declares && refusal.time >= since);
        let first = *declared.next()?;
        let second = declared
            .find(|refusal| refusal.time - first.time <= BURST)
            .copied();
        Some((first, second))
    }

    /// The first withdrawal of the refusal to the tester's listener from
    /// `since`.
    fn withdrawn_since(&self, since: Nanos) -> Option<Refusal> {
        self.refusals
            .iter()
            .find(|refusal| !refusal.declares && refusal.time >= since)
            .copied()
    }
}

fn msrp_failure_none() -> tslan_cert_engine::lite::TalkerFailure {
    tslan_cert_engine::lite::TalkerFailure {
        bridge_id: 0,
        code: 0,
    }
}

/// LITE-04.1: the DUT's CVU SRP as a talker, and the refusal of a
/// listener beyond what it can serve.
fn talker_cvu_srp(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const FIRST_LOOK: Nanos = 4 * SECOND;
    const LISTENER_SPACING: Nanos = 300 * MILLISECOND;
    const ANSWER_WAIT: Nanos = 2 * SECOND;
    const TIMING_WATCH: Nanos = 33 * SECOND;
    /// How many listeners the tester emulates at most before its own.
    const MOST_LISTENERS: usize = 32;
    /// How long the DUT is given to take in a declaration it must ignore.
    const IGNORE_WAIT: Nanos = 500 * MILLISECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    let status = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => Some(status),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            evidence.push(note(
                harness.now(),
                format!("GET_LITE_STATUS: {error}; the DUT's fan-out is not known"),
            ));
            None
        }
    };
    if let Some(status) = &status
        && status.flags.contains(LiteFlags::ESCALATION_ALLOWED)
    {
        match controller.set_escalation(&mut atdecc, harness, 0, false) {
            Ok(false) => evidence.push(note(
                harness.now(),
                "escalation was allowed; SET_LITE_CONFIG forbade it for this test",
            )),
            Ok(true) => {
                return Ok(Outcome::inconclusive(
                    "escalation is allowed and SET_LITE_CONFIG did not forbid it, so the DUT \
                     may serve every listener by multicast",
                    evidence,
                ));
            }
            Err(error) => return unreadable(error, evidence),
        }
    }
    let tester = harness.mac(0);
    let mut peer = LitePeer::new(harness, 0);
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    let start = harness.now();
    evidence.push(note(
        start,
        "link up; tslan-cert sends the beacon with the DUT's first frame, then every 3 s",
    ));
    let mut watch = TalkerWatch::new(entity, tester, status.as_ref());

    // A first look: the DUT falls back and declares its stream.
    peer.run_until(harness, start + FIRST_LOOK, &mut |event| watch.take(event))?;
    if let Some((time, problem)) = watch.failure.take() {
        evidence.append(&mut watch.evidence);
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    let Some(stream) = watch.stream else {
        evidence.append(&mut watch.evidence);
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT declared no stream in CVU SRP within {} s of the link coming up, so \
                 there is nothing to listen to (did it fall back to AVB Lite, and has it a stream \
                 to send?)",
                FIRST_LOOK / SECOND
            ),
            evidence,
        ));
    };

    let tag = watch.tag.flatten().or_else(|| {
        let vlan = watch.media_vlan.unwrap_or(MEDIA_VLAN);
        Some(VlanTag::new(MEDIA_PRIORITY, vlan))
    });

    // Two listeners the DUT must ignore: one declared in a
    // VENDOR_UNIQUE_RESPONSE, one under another protocol_id. A DUT that
    // takes either serves it, and commits egress to it.
    for (index, kind) in [
        (0xf0, Ignorable::Response),
        (0xf1, Ignorable::OtherProtocol),
    ] {
        peer.listen_ignorable(harness, emulated_mac(index), stream, entity.mac, tag, kind)?;
    }
    let ignored = harness.now();
    peer.run_until(harness, ignored + IGNORE_WAIT, &mut |event| {
        watch.take(event)
    })?;
    if status.is_some() {
        match controller.status(&mut atdecc, harness, 0) {
            Ok(status) => {
                if let Some(egress) = status.egress().filter(|egress| *egress > 0) {
                    evidence.append(&mut watch.evidence);
                    return Ok(Outcome::fail(
                        format!(
                            "took a Listener declaration it must ignore, sent as a \
                             VENDOR_UNIQUE_RESPONSE or under another protocol_id: it commits \
                             {egress} kb/s of egress with no other listener"
                        ),
                        evidence,
                    ));
                }
            }
            Err(error) => return unreadable(error, evidence),
        }
    }

    // Listeners, one more than the DUT's fan-out, the last from the
    // tester's own address.
    let fanout = status
        .as_ref()
        .map(|status| usize::from(status.unicast_fanout_limit))
        .filter(|fanout| *fanout > 0);
    let emulated = fanout.unwrap_or(MOST_LISTENERS).min(MOST_LISTENERS);
    for index in 1..=emulated {
        let mac = emulated_mac(index as u8);
        let sent = peer.listen(harness, mac, stream, entity.mac, ListenerState::Ready, tag)?;
        peer.run_until(harness, sent + LISTENER_SPACING, &mut |event| {
            watch.take(event)
        })?;
    }
    let asked = peer.listen(
        harness,
        tester,
        stream,
        entity.mac,
        ListenerState::Ready,
        tag,
    )?;
    evidence.push(note(
        asked,
        format!(
            "{} declared Ready for stream {stream:016x}, then tslan-cert's own",
            plural(emulated, "emulated listener", "emulated listeners")
        ),
    ));
    peer.run_until(harness, asked + ANSWER_WAIT, &mut |event| watch.take(event))?;
    let loaded = match &status {
        Some(_) => match controller.status(&mut atdecc, harness, 0) {
            Ok(status) => Some(status),
            Err(error) => return unreadable(error, evidence),
        },
        None => None,
    };

    // Two served listeners leave, which makes room for tslan-cert's.
    let leaving = emulated.min(2);
    for index in 1..=leaving {
        peer.withdraw(harness, emulated_mac(index as u8), stream)?;
    }
    let left = harness.now();
    peer.run_until(harness, left + ANSWER_WAIT, &mut |event| watch.take(event))?;
    // The rest of the time, for the refreshes.
    let end = (start + TIMING_WATCH).max(harness.now());
    peer.run_until(harness, end, &mut |event| watch.take(event))?;
    evidence.append(&mut watch.evidence);

    if let Some((time, problem)) = watch.failure.take() {
        evidence.push(note(time, problem.clone()));
        return Ok(Outcome::fail(problem, evidence));
    }
    let timing = match check_timing(&watch.advertised, end, "its stream's Talker Advertise") {
        Ok(timing) => timing,
        Err((time, problem)) => {
            evidence.push(note(time, problem.clone()));
            return Ok(Outcome::fail(problem, evidence));
        }
    };
    let Some((refusal, repeat)) = watch.refused_since(asked) else {
        for (time, listener, code) in &watch.other_refusals {
            evidence.push(note(
                *time,
                format!("Talker Failed (code {code}) to emulated listener {listener}"),
            ));
        }
        let Some(fanout) = fanout.filter(|fanout| *fanout <= MOST_LISTENERS) else {
            return Ok(Outcome::inconclusive(
                format!(
                    "no Talker Failed came to tslan-cert's listener after {emulated} others, and \
                     the DUT's fan-out is not known to be within that"
                ),
                evidence,
            ));
        };
        return Ok(Outcome::fail(
            format!(
                "no Talker Failed came to the listener beyond the DUT's fan-out of {fanout} \
                 within {} s",
                ANSWER_WAIT / SECOND
            ),
            evidence,
        ));
    };
    if !matches!(refusal.code, 1 | 2) {
        return Ok(Outcome::fail(
            format!(
                "refused the listener beyond its fan-out with failure code {}, not 1 \
                 (bandwidth) or 2 (fan-out)",
                refusal.code
            ),
            evidence,
        ));
    }
    let Some(repeat) = repeat else {
        return Ok(Outcome::fail(
            "sent its Talker Failed to the refused listener once, not again JoinTime later",
            evidence,
        ));
    };
    if !(JOIN_EARLIEST..=JOIN_LATEST).contains(&(repeat.time - refusal.time)) {
        return Ok(Outcome::fail(
            format!(
                "sent its Talker Failed again {:.0} ms after the first, not JoinTime (200 ms) \
                 later",
                milliseconds(repeat.time - refusal.time)
            ),
            evidence,
        ));
    }
    if let Some(loaded) = &loaded
        && let Some(egress) = loaded.egress()
        && loaded.link_speed > 0
    {
        let budget = u64::from(loaded.link_speed) * 1000 * 3 / 4;
        evidence.push(note(
            refusal.time,
            format!(
                "GET_LITE_STATUS: committed egress {} kb/s of a {} Mb/s link",
                egress, loaded.link_speed
            ),
        ));
        if u64::from(egress) > budget {
            return Ok(Outcome::fail(
                format!(
                    "committed {egress} kb/s of egress, above 75% of its {} Mb/s link",
                    loaded.link_speed
                ),
                evidence,
            ));
        }
    }
    let Some(withdrawn) = watch.withdrawn_since(left) else {
        return Ok(Outcome::fail(
            format!(
                "kept refusing the listener after {} served ones left: no Lv withdrew its Talker \
                 Failed within {} s",
                leaving,
                ANSWER_WAIT / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(withdrawn.time, "the refusal withdrawn with Lv"));
    let jumps = if watch.sequence_jumps > 0 {
        format!(
            "; sequence_id skipped {}, for messages to other addresses",
            plural(watch.sequence_jumps, "time", "times")
        )
    } else {
        String::new()
    };
    Ok(Outcome::pass(
        format!(
            "{} well formed; {timing}; refused the listener beyond its fan-out with code {}, \
             twice, alone, and withdrew it {:.0} ms after two listeners left{jumps}",
            plural(watch.messages, "CVU SRP message", "CVU SRP messages"),
            refusal.code,
            milliseconds(withdrawn.time - left)
        ),
        evidence,
    ))
}

/// A second clock answering the DUT's `Pdelay_Req`, as CORE-06.1 has.
const SECOND_RESPONDER: ClockIdentity = ClockIdentity(0x0200_5eff_fe99_0001);

/// CORE-06.1 for a DUT that claims AVB Lite, which falls back to it once
/// several clocks answer (profile 2.2, condition 3), and from then on
/// sends only the beacon (2.3): a `Pdelay_Req` carrying the Endpoint
/// Declaration TLV, every 3 s. The rule is CORE-06.1's; the beacons after
/// the request the DUT had to stop at are not counted against it.
pub fn several_responders(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 20 * SECOND;
    const LEAST_SPAN: Nanos = 3 * SECOND;
    /// The least time between beacons, for the DUT's scheduling.
    const BEACON_SPACING: Nanos = 2500 * MILLISECOND;

    let mut peer = GptpPeer::new(harness, 0);
    peer.faults.extra_responders = vec![SECOND_RESPONDER];
    peer.cycle_link(harness, 2 * SECOND)?;
    let start = harness.now();
    let mut requests: Vec<(Nanos, i8, bool)> = Vec::new();
    peer.run_until(harness, start + OBSERVE, &mut |event| {
        if let PeerEvent::Message { message, time } = event
            && message.message_type() == MessageType::PdelayReq
            && matches!(message.body, Body::PdelayReq { .. })
        {
            requests.push((
                *time,
                message.header.log_interval,
                has_endpoint_tlv(message.tlvs),
            ));
        }
        Control::Continue
    })?;
    let mut evidence = vec![note(
        start,
        format!("link up; every Pdelay_Req answered by tslan-cert and {SECOND_RESPONDER}"),
    )];
    if requests.len() < 3 {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent {} Pdelay_Req in 20 s, fewer than the rule needs (see CORE-01)",
                requests.len()
            ),
            evidence,
        ));
    }
    let first = requests[0].0;
    let stop_after = requests
        .iter()
        .enumerate()
        .skip(2)
        .find(|(_, (time, log, _))| *log >= 0 || time - first >= LEAST_SPAN)
        .map(|(index, _)| index);
    let Some(stop_after) = stop_after else {
        let span = requests[requests.len() - 1].0 - first;
        return Ok(Outcome::fail(
            format!(
                "stopped after {} Pdelay_Req over {:.1} s at an interval under 1 s, before the \
                 3 s the rule allows",
                requests.len(),
                seconds(span)
            ),
            evidence,
        ));
    };
    evidence.push(note(
        requests[stop_after].0,
        format!(
            "Pdelay_Req {} of {}, after which only beacons may follow",
            stop_after + 1,
            requests.len()
        ),
    ));
    let after = &requests[stop_after + 1..];
    let beacons_only = after.iter().all(|(_, _, tlv)| *tlv)
        && after
            .windows(2)
            .all(|pair| pair[1].0 - pair[0].0 >= BEACON_SPACING);
    if beacons_only {
        return Ok(Outcome::pass(
            format!(
                "stopped after Pdelay_Req {}, and sent {} in the {:.1} s that followed",
                stop_after + 1,
                plural(after.len(), "beacon", "beacons"),
                seconds(start + OBSERVE - requests[stop_after].0)
            ),
            evidence,
        ));
    }
    let (first_after, _, _) = after[0];
    evidence.push(note(
        first_after,
        format!("{} more Pdelay_Req, the first here", after.len()),
    ));
    Ok(Outcome::fail(
        format!(
            "sent {} more Pdelay_Req after the one it had to stop at, not all of them beacons \
             3 s apart",
            after.len()
        ),
        evidence,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_takes_good_sends() {
        let times = [
            0,
            200 * MILLISECOND,
            12 * SECOND,
            12 * SECOND + 200 * MILLISECOND,
            24 * SECOND,
            24 * SECOND + 200 * MILLISECOND,
        ];
        assert!(check_timing(&times, 30 * SECOND, "it").is_ok());
    }

    #[test]
    fn timing_finds_a_single_send_and_a_late_refresh() {
        let once = [0, 12 * SECOND, 12 * SECOND + 200 * MILLISECOND];
        assert!(check_timing(&once, 20 * SECOND, "it").is_err());
        let late = [0, 200 * MILLISECOND];
        assert!(check_timing(&late, 20 * SECOND, "it").is_err());
        let early = [
            0,
            200 * MILLISECOND,
            SECOND,
            SECOND + 200 * MILLISECOND,
            5 * SECOND,
            5 * SECOND + 200 * MILLISECOND,
        ];
        assert!(check_timing(&early, 6 * SECOND, "it").is_err());
    }
}

/// Makes the DUT fall back to AVB Lite: the link goes down and up, and
/// the beacon comes with the DUT's first frame on the new link, or a
/// second after the link came up. When the beacon went.
fn fall_back(harness: &mut dyn Harness) -> Result<Nanos, HarnessError> {
    const SETTLE: Nanos = 500 * MILLISECOND;
    let mut peer = LitePeer::new(harness, 0);
    peer.start_beacons(harness);
    peer.cycle_link(harness, 2 * SECOND)?;
    let up = harness.now();
    peer.run_until(harness, up + FIRST_BEACON_WAIT, &mut |_| Control::Stop)?;
    let beacon = harness.now();
    peer.run_until(harness, beacon + SETTLE, &mut |_| Control::Continue)?;
    Ok(beacon)
}

/// A clock identity of the tester's, for the grandmasters it plays.
fn tester_clock(harness: &dyn Harness, number: u8) -> ClockIdentity {
    let [a, b, c, _, e, f] = harness.mac(0).0;
    ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, number, e, f]))
}

/// What the DUT's PTP did during one stretch of a test.
#[derive(Debug, Default)]
struct PtpWatch {
    /// The DUT's Delay_Req: when, and whether unicast.
    requests: Vec<(Nanos, bool)>,
    answered: usize,
    offsets: Vec<Nanos>,
    /// The DUT's Announce: when, and the payload.
    announces: Vec<(Nanos, Vec<u8>)>,
    /// The DUT's PTP frames: when, what, and their tag.
    frames: Vec<(Nanos, MessageType, Option<VlanTag>)>,
    /// The DUT's Sync, when they came.
    syncs: Vec<Nanos>,
    /// The DUT's Delay_Resp: when, whether unicast, and their
    /// logMessageInterval.
    responses: Vec<(Nanos, bool, i8)>,
}

impl PtpWatch {
    fn take(&mut self, dut: MacAddress, event: &PtpEvent) -> Control {
        match event {
            PtpEvent::Ptp(seen) if seen.received.frame.source == dut => {
                let message_type = seen.message.message_type();
                self.frames
                    .push((seen.received.time, message_type, seen.tag));
                match seen.message.body {
                    Body::DelayReq { .. } => self.requests.push((
                        seen.received.time,
                        seen.received.frame.destination.0[0] & 1 == 0,
                    )),
                    Body::Announce(_) => self
                        .announces
                        .push((seen.received.time, seen.payload.to_vec())),
                    Body::Sync { .. } => self.syncs.push(seen.received.time),
                    Body::DelayResp { .. } => self.responses.push((
                        seen.received.time,
                        seen.received.frame.destination.0[0] & 1 == 0,
                        seen.message.header.log_interval,
                    )),
                    _ => {}
                }
            }
            PtpEvent::Answered { .. } => self.answered += 1,
            PtpEvent::Offset { offset, .. } => self.offsets.push(*offset),
            _ => {}
        }
        Control::Continue
    }
}

/// The grandmaster GET_LITE_STATUS reports, or the outcome when it cannot
/// be read.
fn followed(
    controller: &mut LiteController,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<LiteStatus, Outcome>, HarnessError> {
    match controller.status(atdecc, harness, 0) {
        Ok(status) => {
            evidence.push(note(
                harness.now(),
                format!(
                    "GET_LITE_STATUS: grandmaster {}, offset {}",
                    ClockIdentity(status.grandmaster.0),
                    status
                        .offset()
                        .map_or_else(|| "not valid".to_owned(), |offset| format!("{offset} ns"))
                ),
            ));
            Ok(Ok(status))
        }
        Err(error) => unreadable(error, core::mem::take(evidence)).map(Err),
    }
}

/// An INCONCLUSIVE outcome where the DUT, asked with GET_LITE_STATUS,
/// does not report AVB Lite active: what it failed to do may come from
/// not having fallen back at all, which LITE-05.1 checks it reports.
fn not_in_lite(
    controller: &mut LiteController,
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    evidence: &[Evidence],
) -> Result<Option<Outcome>, HarnessError> {
    let reason = match controller.status(atdecc, harness, 0) {
        Ok(status) if status.flags.contains(LiteFlags::ACTIVE) => return Ok(None),
        Ok(_) => "the DUT does not report AVB Lite active in GET_LITE_STATUS".to_owned(),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => format!("GET_LITE_STATUS: {error}"),
    };
    Ok(Some(Outcome::inconclusive(
        format!(
            "{reason}, so it may never have fallen back to AVB Lite after the beacon; LITE-05.1 \
             checks what it reports"
        ),
        evidence.to_vec(),
    )))
}

/// LITE-01.1: the DUT follows AVB Lite PTP tagged and untagged, and
/// corrects for the grandmaster's link speed.
fn follows_lite_ptp(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const PHASE: Nanos = 8 * SECOND;
    const MEASURE: Nanos = 10 * SECOND;
    /// The least average time between Delay_Req, for the DUT's
    /// scheduling: the profile's 1 s on average.
    const LEAST_AVERAGE: Nanos = 950 * MILLISECOND;
    /// priority1 of the tester's grandmasters: better than any default.
    const PRIORITY_FIRST: u8 = 200;
    const PRIORITY_SECOND: u8 = 199;
    /// The average Sync interval of a grandmaster: 125 ms, within 10%.
    const SYNC_EARLIEST: Nanos = 112_500_000;
    const SYNC_LATEST: Nanos = 137_500_000;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let link_speed = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => (status.link_speed > 0).then_some(status.link_speed),
        Err(error) => return unreadable(error, evidence),
    };
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let up = fall_back(harness)?;
    evidence.push(note(up, "the beacon sent, the link up"));

    // A grandmaster that tags its PTP, announcing the DUT's own link speed.
    let first = tester_clock(harness, 0xa1);
    let mut ptp = LitePtpPeer::new(harness, 0);
    ptp.tag = Some(ptp_tag());
    let mut grandmaster = LiteGrandmaster::new(first, PRIORITY_FIRST, link_speed);
    let start = harness.now();
    grandmaster.start(start);
    ptp.grandmaster = Some(grandmaster);
    let mut tagged = PtpWatch::default();
    ptp.run_until(harness, start + PHASE, &mut |event| tagged.take(dut, event))?;
    evidence.push(note(
        harness.now(),
        format!(
            "grandmaster {first}, priority-tagged: {} from the DUT, {} answered",
            plural(tagged.requests.len(), "Delay_Req", "Delay_Req"),
            tagged.answered
        ),
    ));
    let status = match followed(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if tagged.requests.is_empty() && !status.flags.contains(LiteFlags::ACTIVE) {
        return Ok(Outcome::inconclusive(
            "the DUT sent no Delay_Req and does not report AVB Lite active in GET_LITE_STATUS, \
             so it may never have fallen back to AVB Lite after the beacon; LITE-05.1 checks \
             what it reports",
            evidence,
        ));
    }
    if status.grandmaster.0 != first.0 || tagged.requests.len() < 2 {
        return Ok(Outcome::fail(
            format!(
                "did not follow a grandmaster that sends priority-tagged PTP: it reports \
                 grandmaster {} and sent {}",
                ClockIdentity(status.grandmaster.0),
                plural(tagged.requests.len(), "Delay_Req", "Delay_Req")
            ),
            evidence,
        ));
    }

    // A better grandmaster that sends PTP untagged, announcing a link
    // speed unlike the DUT's.
    let second = tester_clock(harness, 0xb1);
    let announced = match link_speed {
        Some(speed) if speed >= 1000 => 100,
        _ => 1000,
    };
    ptp.tag = None;
    let mut grandmaster = LiteGrandmaster::new(second, PRIORITY_SECOND, Some(announced));
    let switched = harness.now();
    grandmaster.start(switched);
    ptp.grandmaster = Some(grandmaster);
    let mut untagged = PtpWatch::default();
    ptp.run_until(harness, switched + PHASE, &mut |event| {
        untagged.take(dut, event)
    })?;
    evidence.push(note(
        harness.now(),
        format!(
            "grandmaster {second}, untagged, announcing {announced} Mb/s: {} from the DUT, {} \
             answered",
            plural(untagged.requests.len(), "Delay_Req", "Delay_Req"),
            untagged.answered
        ),
    ));
    let status = match followed(&mut controller, &mut atdecc, harness, &mut evidence)? {
        Ok(status) => status,
        Err(outcome) => return Ok(outcome),
    };
    if status.grandmaster.0 != second.0 || untagged.requests.len() < 2 {
        return Ok(Outcome::fail(
            format!(
                "did not follow a better grandmaster that sends PTP untagged: it reports \
                 grandmaster {} and sent {}",
                ClockIdentity(status.grandmaster.0),
                plural(untagged.requests.len(), "Delay_Req", "Delay_Req")
            ),
            evidence,
        ));
    }
    let requests: Vec<Nanos> = tagged
        .requests
        .iter()
        .chain(&untagged.requests)
        .map(|(time, _)| *time)
        .collect();
    for stretch in [&tagged.requests, &untagged.requests] {
        if let (Some(first_request), Some(last_request)) = (stretch.first(), stretch.last()) {
            let average = (last_request.0 - first_request.0) / (stretch.len() as Nanos - 1).max(1);
            if stretch.len() > 2 && average < LEAST_AVERAGE {
                return Ok(Outcome::fail(
                    format!(
                        "sent Delay_Req every {:.0} ms on average, faster than the 1 s the \
                         grandmaster's logMessageInterval of 0 allows",
                        milliseconds(average)
                    ),
                    evidence,
                ));
            }
        }
    }
    let unicast = tagged
        .requests
        .iter()
        .chain(&untagged.requests)
        .filter(|(_, unicast)| *unicast)
        .count();

    // The second grandmaster goes silent; the DUT keeps its time and
    // becomes the grandmaster, and tslan-cert measures it.
    let followed_summary = format!(
        "followed a priority-tagged grandmaster and an untagged one ({} Delay_Req, {unicast} \
         unicast)",
        requests.len()
    );
    let Some(local) = link_speed else {
        return Ok(Outcome::inconclusive(
            format!(
                "{followed_summary}; the DUT reports no link speed, so the correction cannot be \
                 worked out"
            ),
            evidence,
        ));
    };
    if !pics.lite.grandmaster_capable {
        return Ok(Outcome::inconclusive(
            format!(
                "{followed_summary}; the link-speed correction shows only in the time of a \
                 grandmaster-capable DUT, which this one is not"
            ),
            evidence,
        ));
    }
    let expected = Nanos::from(gptp::lite::link_asymmetry(announced, local));
    ptp.grandmaster = None;
    let silent = harness.now();
    ptp.measure(silent);
    let mut measured = PtpWatch::default();
    ptp.run_until(harness, silent + MEASURE, &mut |event| {
        measured.take(dut, event)
    })?;
    let mut offsets = measured.offsets.clone();
    offsets.sort_unstable();
    let Some(&offset) = offsets.get(offsets.len() / 2) else {
        return Ok(Outcome::inconclusive(
            format!(
                "{followed_summary}; once the grandmaster went silent the DUT did not become the \
                 grandmaster within {} s, so its time could not be measured",
                MEASURE / SECOND
            ),
            evidence,
        ));
    };
    evidence.push(note(
        harness.now(),
        format!(
            "the DUT as grandmaster: its time {offset} ns off tslan-cert's, the median of {}; \
             {announced} Mb/s against its {local} Mb/s calls for {expected} ns",
            plural(offsets.len(), "measurement", "measurements")
        ),
    ));
    // The DUT as grandmaster: Sync every 125 ms on average, and each
    // Delay_Resp, to tslan-cert's unicast Delay_Req, unicast with a
    // logMessageInterval of 0.
    if let (Some(first_sync), Some(last_sync)) = (measured.syncs.first(), measured.syncs.last())
        && measured.syncs.len() > 8
    {
        let average = (last_sync - first_sync) / (measured.syncs.len() as Nanos - 1);
        if !(SYNC_EARLIEST..=SYNC_LATEST).contains(&average) {
            return Ok(Outcome::fail(
                format!(
                    "sent Sync every {:.1} ms on average as grandmaster, not every 125 ms",
                    milliseconds(average)
                ),
                evidence,
            ));
        }
    }
    if let Some((time, unicast, log_interval)) = measured
        .responses
        .iter()
        .find(|(_, unicast, log_interval)| !*unicast || *log_interval != 0)
    {
        evidence.push(note(
            *time,
            "a Delay_Resp to tslan-cert's unicast Delay_Req",
        ));
        return Ok(Outcome::fail(
            if *unicast {
                format!(
                    "answered a Delay_Req as grandmaster with logMessageInterval {log_interval}, \
                     not 0"
                )
            } else {
                "answered a unicast Delay_Req as grandmaster with a multicast Delay_Resp, not a \
                 unicast one"
                    .to_owned()
            },
            evidence,
        ));
    }
    if !harness.precise_time_stamps() {
        return Ok(Outcome::inconclusive(
            format!(
                "{followed_summary}, no faster than one a second; as grandmaster, {} and {}, \
                 every Delay_Resp unicast; the {expected} ns correction cannot be told apart \
                 on time stamps that are not precise (its time settled {offset} ns off)",
                plural(measured.syncs.len(), "Sync", "Sync"),
                plural(measured.responses.len(), "Delay_Resp", "Delay_Resp")
            ),
            evidence,
        ));
    }
    let slack = expected.abs() / 2;
    if (offset - expected).abs() <= slack {
        return Ok(Outcome::pass(
            format!(
                "{followed_summary}, no faster than one a second; corrected for the \
                 grandmaster's link speed: {offset} ns, {expected} ns expected"
            ),
            evidence,
        ));
    }
    if offset.abs() <= slack {
        return Ok(Outcome::fail(
            format!(
                "applied no correction for a grandmaster announcing {announced} Mb/s: its time \
                 settled {offset} ns off, where {expected} ns was expected"
            ),
            evidence,
        ));
    }
    Ok(Outcome::fail(
        format!(
            "settled {offset} ns off the grandmaster's time, where the correction for \
             {announced} Mb/s against {local} Mb/s gives {expected} ns"
        ),
        evidence,
    ))
}

/// LITE-07.1: the DUT, as grandmaster, announces its link speed.
fn grandmaster_link(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const OBSERVE: Nanos = 10 * SECOND;
    const LEAST_ANNOUNCES: usize = 3;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let link_speed = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => (status.link_speed > 0).then_some(status.link_speed),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            evidence.push(note(
                harness.now(),
                format!("GET_LITE_STATUS: {error}; the TLV's speed is not compared"),
            ));
            None
        }
    };
    let up = fall_back(harness)?;
    evidence.push(note(
        up,
        "the beacon sent, the link up, and no grandmaster plays",
    ));
    let mut ptp = LitePtpPeer::new(harness, 0);
    let mut watch = PtpWatch::default();
    ptp.run_until(harness, up + OBSERVE, &mut |event| watch.take(dut, event))?;
    if watch.announces.len() < LEAST_ANNOUNCES {
        return Ok(Outcome::inconclusive(
            format!(
                "the DUT sent {} in {} s with no other grandmaster, so it did not become the \
                 grandmaster",
                plural(watch.announces.len(), "Announce", "Announces"),
                OBSERVE / SECOND
            ),
            evidence,
        ));
    }
    for (time, payload) in &watch.announces {
        let Some((grandmaster, speed)) = gptp::lite::grandmaster_link(payload) else {
            evidence.push(note(*time, "an Announce with no Grandmaster Link TLV"));
            return Ok(Outcome::fail(
                "sent an Announce as grandmaster with no Grandmaster Link TLV",
                evidence,
            ));
        };
        let named = gptp::Message::decode(payload)
            .ok()
            .and_then(|message| match message.body {
                Body::Announce(announce) => Some(announce.grandmaster),
                _ => None,
            });
        if named != Some(grandmaster) || speed == 0 {
            return Ok(Outcome::fail(
                format!(
                    "sent a Grandmaster Link TLV for {grandmaster} at {speed} Mb/s in an \
                     Announce for another grandmaster or with no speed"
                ),
                evidence,
            ));
        }
        if let Some(link_speed) = link_speed
            && speed != link_speed
        {
            return Ok(Outcome::fail(
                format!(
                    "announced a link speed of {speed} Mb/s, where GET_LITE_STATUS reports \
                     {link_speed} Mb/s"
                ),
                evidence,
            ));
        }
    }
    let speed = watch
        .announces
        .first()
        .and_then(|(_, payload)| gptp::lite::grandmaster_link(payload))
        .map_or(0, |(_, speed)| speed);
    Ok(Outcome::pass(
        format!(
            "{} as grandmaster, each with the Grandmaster Link TLV for {speed} Mb/s",
            plural(watch.announces.len(), "Announce", "Announces")
        ),
        evidence,
    ))
}

/// A PTP message type's name as IEEE 1588 writes it.
fn message_name(message_type: MessageType) -> &'static str {
    match message_type {
        MessageType::Sync => "Sync",
        MessageType::DelayReq => "Delay_Req",
        MessageType::FollowUp => "Follow_Up",
        MessageType::DelayResp => "Delay_Resp",
        MessageType::Announce => "Announce",
        MessageType::PdelayReq => "Pdelay_Req",
        MessageType::PdelayResp => "Pdelay_Resp",
        MessageType::PdelayRespFollowUp => "Pdelay_Resp_Follow_Up",
        MessageType::Signaling => "Signaling",
    }
}

/// LITE-02.1: the DUT's CVU SRP and PTP carry the tags of profile 7.
fn marks(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    const FOLLOW: Nanos = 6 * SECOND;
    const LEAD: Nanos = 8 * SECOND;
    const MEDIA_WATCH: Nanos = SECOND;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let dut = match atdecc.entity(harness, 0) {
        Ok(entity) => entity.mac,
        Err(error) => return unreadable(error, evidence),
    };
    let reported_vlan = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => Some(status.media_vlan_id),
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            evidence.push(note(
                harness.now(),
                format!("GET_LITE_STATUS: {error}; the media VLAN is taken from the declarations"),
            ));
            None
        }
    };
    let up = fall_back(harness)?;
    evidence.push(note(up, "the beacon sent, the link up"));
    let mut ptp = LitePtpPeer::new(harness, 0);
    ptp.tag = Some(ptp_tag());
    let mut grandmaster = LiteGrandmaster::new(tester_clock(harness, 0xa1), 200, None);
    let start = harness.now();
    grandmaster.start(start);
    ptp.grandmaster = Some(grandmaster);
    let mut watch = PtpWatch::default();
    let mut cvu: Vec<CvuSeen> = Vec::new();
    let mut observe = |event: &PtpEvent| {
        if let PtpEvent::Other(received) = event
            && received.frame.source == dut
            && let Some(seen) = CvuSeen::read(received)
        {
            cvu.push(seen);
        }
        watch.take(dut, event)
    };
    ptp.run_until(harness, start + FOLLOW, &mut observe)?;
    ptp.grandmaster = None;
    let silent = harness.now();
    ptp.run_until(harness, silent + LEAD, &mut observe)?;

    // The media VLAN: as reported, or as the DUT's talker declares it.
    let declared_vlan = cvu.iter().find_map(|seen| {
        seen.declarations
            .iter()
            .find_map(|declaration| declaration.talker.map(|talker| talker.vlan_id))
    });
    let media_vlan = reported_vlan.or(declared_vlan);
    for seen in &cvu {
        if !in_media_vlan(media_vlan, seen.tag) {
            evidence.push(note(seen.time, seen.describe()));
            return Ok(Outcome::fail(
                format!(
                    "sent a CVU SRP message {}, not tagged in its media VLAN {} with priority 5",
                    tslan_cert_engine::lite::describe_tag(seen.tag),
                    media_vlan.unwrap_or(MEDIA_VLAN)
                ),
                evidence,
            ));
        }
    }
    let mut checked = Vec::new();
    if !cvu.is_empty() {
        checked.push(format!(
            "{} in VLAN {} at priority 5",
            plural(cvu.len(), "CVU SRP message", "CVU SRP messages"),
            media_vlan.unwrap_or(MEDIA_VLAN)
        ));
    }

    // Its stream's frames, to a listener at tslan-cert's own address.
    let stream = cvu.iter().filter(|seen| seen.to_all()).find_map(|seen| {
        seen.declarations.iter().find_map(|declaration| {
            declaration
                .talker
                .filter(|_| declaration.declares() && !declaration.failed())
                .map(|talker| talker.stream_id)
        })
    });
    let mut media: Vec<(Nanos, Option<VlanTag>)> = Vec::new();
    if let Some(stream) = stream {
        let tester = harness.mac(0);
        let tag = Some(VlanTag::new(
            MEDIA_PRIORITY,
            media_vlan.unwrap_or(MEDIA_VLAN),
        ));
        let mut peer = LitePeer::new(harness, 0);
        let listened = peer.listen(harness, tester, stream, dut, ListenerState::Ready, tag)?;
        peer.run_until(harness, listened + MEDIA_WATCH, &mut |event| {
            if let LiteEvent::Frame(received) = event
                && received.frame.source == dut
                && let Some((id, tag)) = stream_frame(&received.frame)
                && id == stream
            {
                media.push((received.time, tag));
            }
            Control::Continue
        })?;
        peer.withdraw(harness, tester, stream)?;
    }
    if let Some((time, tag)) = media
        .iter()
        .find(|(_, tag)| !in_media_vlan(media_vlan, *tag))
    {
        let tag = tslan_cert_engine::lite::describe_tag(*tag);
        evidence.push(note(*time, format!("a frame of its stream, {tag}")));
        return Ok(Outcome::fail(
            format!(
                "sent a frame of its stream {tag}, not tagged in its media VLAN {} with priority \
                 5",
                media_vlan.unwrap_or(MEDIA_VLAN)
            ),
            evidence,
        ));
    }
    if !media.is_empty() {
        checked.push(format!(
            "{} of its stream likewise",
            plural(media.len(), "frame", "frames")
        ));
    }
    if pics.lite.tags_ptp {
        let wrong = watch
            .frames
            .iter()
            .find(|(_, _, tag)| *tag != Some(ptp_tag()));
        if let Some((time, message_type, tag)) = wrong {
            evidence.push(note(
                *time,
                format!(
                    "{}, {}",
                    message_name(*message_type),
                    tslan_cert_engine::lite::describe_tag(*tag)
                ),
            ));
            return Ok(Outcome::fail(
                format!(
                    "sent a {} {}, where its platform tags PTP with VLAN 0 and priority 7",
                    message_name(*message_type),
                    tslan_cert_engine::lite::describe_tag(*tag)
                ),
                evidence,
            ));
        }
        if !watch.frames.is_empty() {
            checked.push(format!(
                "{} priority-tagged at 7",
                plural(watch.frames.len(), "PTP message", "PTP messages")
            ));
        }
    }
    if checked.is_empty() {
        return Ok(Outcome::inconclusive(
            "the DUT sent no CVU SRP, and no PTP that its PICS says it tags",
            evidence,
        ));
    }
    if pics.has_role(Role::Talker) && cvu.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "{}; the DUT, a talker, declared no stream in CVU SRP to check",
                checked.join(", ")
            ),
            evidence,
        ));
    }
    if pics.lite.tags_ptp && watch.frames.is_empty() {
        return Ok(Outcome::inconclusive(
            format!("{}; the DUT sent no PTP to check", checked.join(", ")),
            evidence,
        ));
    }
    if stream.is_some() && media.is_empty() {
        return Ok(Outcome::inconclusive(
            format!(
                "{}; the DUT sent no frame of its stream to tslan-cert's listener to check",
                checked.join(", ")
            ),
            evidence,
        ));
    }
    Ok(Outcome::pass(checked.join(", "), evidence))
}

/// Whether a CVU SRP message or a stream's frame is tagged as profile 7
/// asks: in the media VLAN at priority 5, or with no tag at all where the
/// media VLAN is 0.
fn in_media_vlan(media_vlan: Option<u16>, tag: Option<VlanTag>) -> bool {
    match (media_vlan, tag) {
        // VLAN 0: frames carry only a priority, or no tag at all.
        (Some(0), None) => true,
        (Some(vlan), Some(tag)) => tag.vlan_id == vlan && tag.priority == MEDIA_PRIORITY,
        (None, Some(tag)) => tag.vlan_id == MEDIA_VLAN && tag.priority == MEDIA_PRIORITY,
        (_, None) => false,
    }
}

/// A status's name for messages, or its number.
fn status_name(status: LiteAnswerStatus) -> String {
    status
        .name()
        .map_or_else(|| format!("status {}", status.0), str::to_owned)
}

/// LITE-05.1: the AVB Lite status query and its configuration.
fn status_and_config(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    const SETTLE: Nanos = 1500 * MILLISECOND;
    /// An AVB_INTERFACE index no endpoint has.
    const NO_INTERFACE: u16 = 0xffff;

    let mut evidence = Vec::new();
    let mut atdecc = Atdecc::new(harness);
    let mut controller = LiteController::new();
    let entity = match atdecc.entity(harness, 0) {
        Ok(entity) => entity,
        Err(error) => return unreadable(error, evidence),
    };
    let mut peer = LitePeer::new(harness, 0);
    peer.cycle_link(harness, 2 * SECOND)?;
    let before = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status,
        Err(error) => return unreadable(error, evidence),
    };
    evidence.push(note(
        harness.now(),
        format!(
            "link up, no beacon: flags {:#04x}, fallback_reason {}, ptp_profile {}",
            before.flags.0, before.fallback_reason.0, before.ptp_profile.0
        ),
    ));
    if !before.flags.contains(LiteFlags::CAPABLE) {
        return Ok(Outcome::fail(
            "GET_LITE_STATUS does not set CAPABLE, from a DUT that claims AVB Lite",
            evidence,
        ));
    }
    if !before.flags.contains(LiteFlags::ACTIVE) && before.fallback_reason.0 != 0 {
        return Ok(Outcome::fail(
            format!(
                "reports fallback_reason {} while not in AVB Lite",
                before.fallback_reason.0
            ),
            evidence,
        ));
    }
    peer.start_beacons(harness);
    let beaconed = harness.now();
    peer.run_until(harness, beaconed + SETTLE, &mut |_| Control::Continue)?;
    let after = match controller.status(&mut atdecc, harness, 0) {
        Ok(status) => status,
        Err(error) => return unreadable(error, evidence),
    };
    evidence.push(note(
        harness.now(),
        format!(
            "after the beacon: flags {:#04x}, fallback_reason {}, ptp_profile {}",
            after.flags.0, after.fallback_reason.0, after.ptp_profile.0
        ),
    ));
    if !after.flags.contains(LiteFlags::ACTIVE)
        || after.fallback_reason.0 != 1
        || after.ptp_profile.0 != 1
    {
        return Ok(Outcome::fail(
            format!(
                "after the beacon reports flags {:#04x}, fallback_reason {} and ptp_profile {}, \
                 not ACTIVE, 1 (the Endpoint Declaration TLV) and 1 (AVB Lite PTP)",
                after.flags.0, after.fallback_reason.0, after.ptp_profile.0
            ),
            evidence,
        ));
    }
    let missing = match controller.query(&mut atdecc, harness, 0, NO_INTERFACE) {
        Ok(answer) => answer,
        Err(error) => return unreadable(error, evidence),
    };
    if missing.status != LiteAnswerStatus::NO_SUCH_DESCRIPTOR {
        return Ok(Outcome::fail(
            format!(
                "answered GET_LITE_STATUS for AVB_INTERFACE {NO_INTERFACE} with {}, not \
                 NO_SUCH_DESCRIPTOR",
                status_name(missing.status)
            ),
            evidence,
        ));
    }
    let reserved =
        match controller.configure(&mut atdecc, harness, 0, entity.interface, 0x80, [0; 3]) {
            Ok(answer) => answer,
            Err(error) => return unreadable(error, evidence),
        };
    if reserved.status != LiteAnswerStatus::BAD_ARGUMENTS {
        return Ok(Outcome::fail(
            format!(
                "answered SET_LITE_CONFIG with a reserved config_flags bit set with {}, not \
                 BAD_ARGUMENTS",
                status_name(reserved.status)
            ),
            evidence,
        ));
    }
    let allowed = after.flags.contains(LiteFlags::ESCALATION_ALLOWED);
    for wanted in [!allowed, allowed] {
        let answered = match controller.set_escalation(&mut atdecc, harness, 0, wanted) {
            Ok(answered) => answered,
            Err(error) => return unreadable(error, evidence),
        };
        let reported = match controller.status(&mut atdecc, harness, 0) {
            Ok(status) => status.flags.contains(LiteFlags::ESCALATION_ALLOWED),
            Err(error) => return unreadable(error, evidence),
        };
        evidence.push(note(
            harness.now(),
            format!(
                "SET_LITE_CONFIG escalation {}: answered {answered}, GET_LITE_STATUS {reported}",
                if wanted { "allowed" } else { "forbidden" }
            ),
        ));
        if answered != wanted || reported != wanted {
            return Ok(Outcome::fail(
                format!(
                    "SET_LITE_CONFIG to {} escalation: its answer shows {}, and GET_LITE_STATUS \
                     {}",
                    if wanted { "allow" } else { "forbid" },
                    if answered { "allowed" } else { "forbidden" },
                    if reported { "allowed" } else { "forbidden" }
                ),
                evidence,
            ));
        }
    }
    Ok(Outcome::pass(
        "reports AVB Lite and why after the beacon, refuses an unknown interface and a reserved \
         bit, and takes escalation on and off with SET_LITE_CONFIG",
        evidence,
    ))
}
