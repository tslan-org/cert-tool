//! The DUT's stream reservation: MSRP and MVRP participants on its port,
//! with one MSRP Domain for each SR class it supports, the faults of
//! AVB Core's stream reservation requirements, and the restart that
//! ATDECC's REBOOT asks for.
//!
//! What the DUT declares follows from what it registers and what its
//! talker and listener want, and is worked out again after each change
//! ([`FaultyDut::update_srp`]). The talker is in `talker.rs`, the listener
//! in `listener.rs`, and the entity model they share in `srp_aem.rs`.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use avb_mrp::mrpdu::{self, Event};
use avb_mrp::msrp::{self, Domain, ListenerState, TalkerDeclaration};
use avb_mrp::{Participant, Registration, mvrp};
use tslan_cert_engine::pics::{Advertise, Pics, Restart, Role, SrClass, StreamPortPics};
use tslan_cert_engine::sim::Emission;
use tslan_cert_engine::srp::{
    Application, ETHERTYPE_AVTP, ETHERTYPE_VLAN, MINIMUM_PAYLOAD, class_domain, inner, layout,
};
use tslan_cert_engine::{Frame, MILLISECOND, MacAddress, Nanos, SECOND};

use crate::core_faults::{self, CoreFault};
use crate::streams::{self, PayloadBuilder, StreamInput, StreamOutput};
use crate::{Fault, FaultKind, FaultyDut};

pub use avb_mrp::{ETHERTYPE_MSRP, ETHERTYPE_MVRP};

/// A stream reservation requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SrpFault {
    /// Runs its periodic timer every 2 s.
    SlowPeriodic,
    /// Takes in each MRPDU 300 ms after it arrives, so that it declares
    /// again late after a LeaveAll.
    LateJoin,
    /// Sends LeaveAll every 5 s.
    FastLeaveAll,
    /// Leaves out the EndMark, and pads its MRPDUs with `0xaa`.
    NoEndMark,
    /// Sends all its declarations in one MRPDU, however long.
    OversizedMrpdu,
    /// Keeps a withdrawn Talker or Listener 5 s, with no immediate Leave.
    LongLeaveTime,
    /// Takes a withdrawn Domain off at once.
    ImmediateDomainLeave,
    /// Reads on past an invalid field in an MRPDU.
    ProcessesAfterInvalid,
    /// Declares its Domains only while asCapable.
    DomainNeedsGptp,
    /// Declares no Domain for Class B.
    MissingClassDomain,
    /// Keeps its default priority and VLAN when its neighbor declares
    /// others.
    IgnoresNeighborDomain,
    /// Streams without declaring the stream's VLAN through MVRP.
    TalkerSkipsMvrp,
    /// Declares a MaxFrameSize 8 octets short of its frames.
    TspecTooSmall,
    /// Sends its frames in bursts of four.
    BurstyTalker,
    /// Takes new stream IDs each time it restarts.
    NewStreamIdAfterRestart,
    /// Advertises its first stream output only.
    AdvertisesFirstOutputOnly,
    /// Starts streaming only after a CONNECT_TX too.
    NeedsConnectTx,
    /// Keeps streaming once started, until its link goes down.
    StreamsOnAfterLeave,
    /// Answers CONNECT_TX with a zero stream ID, destination and VLAN
    /// while it is not streaming.
    ZeroFieldsWhenIdle,
    /// Receives a stream without declaring its VLAN through MVRP.
    ListenerSkipsMvrp,
    /// Forgets its bindings when it restarts.
    ForgetsBindings,
    /// Declares Listener Ready only for a talker that advertises within
    /// 2 s of the binding.
    ListenerWaitsForController,
    /// Takes AVTPDUs of any format.
    AcceptsAnyFormat,
    /// Asks its talker for the stream once only, when bound.
    NeverProbes,
    /// Declares Listener Ready on a Talker Failed.
    ReadyOnTalkerFailed,
    /// Keeps the stream ID it stored when a probe answer gives another.
    KeepsStoredStreamId,
}

impl SrpFault {
    /// Every stream reservation fault.
    pub const ALL: &[Self] = &[
        Self::SlowPeriodic,
        Self::LateJoin,
        Self::FastLeaveAll,
        Self::NoEndMark,
        Self::OversizedMrpdu,
        Self::LongLeaveTime,
        Self::ImmediateDomainLeave,
        Self::ProcessesAfterInvalid,
        Self::DomainNeedsGptp,
        Self::MissingClassDomain,
        Self::IgnoresNeighborDomain,
        Self::TalkerSkipsMvrp,
        Self::TspecTooSmall,
        Self::BurstyTalker,
        Self::NewStreamIdAfterRestart,
        Self::AdvertisesFirstOutputOnly,
        Self::NeedsConnectTx,
        Self::StreamsOnAfterLeave,
        Self::ZeroFieldsWhenIdle,
        Self::ListenerSkipsMvrp,
        Self::ForgetsBindings,
        Self::ListenerWaitsForController,
        Self::AcceptsAnyFormat,
        Self::NeverProbes,
        Self::ReadyOnTalkerFailed,
        Self::KeepsStoredStreamId,
    ];
}

impl FaultKind for SrpFault {
    fn name(&self) -> &'static str {
        match self {
            Self::SlowPeriodic => "slow-periodic",
            Self::LateJoin => "late-join",
            Self::FastLeaveAll => "fast-leaveall",
            Self::NoEndMark => "no-endmark",
            Self::OversizedMrpdu => "oversized-mrpdu",
            Self::LongLeaveTime => "long-leave-time",
            Self::ImmediateDomainLeave => "immediate-domain-leave",
            Self::ProcessesAfterInvalid => "processes-after-invalid",
            Self::DomainNeedsGptp => "domain-needs-gptp",
            Self::MissingClassDomain => "missing-class-domain",
            Self::IgnoresNeighborDomain => "ignores-neighbor-domain",
            Self::TalkerSkipsMvrp => "talker-skips-mvrp",
            Self::TspecTooSmall => "tspec-too-small",
            Self::BurstyTalker => "bursty-talker",
            Self::NewStreamIdAfterRestart => "new-stream-id-after-restart",
            Self::AdvertisesFirstOutputOnly => "advertises-first-output-only",
            Self::NeedsConnectTx => "needs-connect-tx",
            Self::StreamsOnAfterLeave => "streams-on-after-leave",
            Self::ZeroFieldsWhenIdle => "zero-fields-when-idle",
            Self::ListenerSkipsMvrp => "listener-skips-mvrp",
            Self::ForgetsBindings => "forgets-bindings",
            Self::ListenerWaitsForController => "listener-waits-for-controller",
            Self::AcceptsAnyFormat => "accepts-any-format",
            Self::NeverProbes => "never-probes",
            Self::ReadyOnTalkerFailed => "ready-on-talker-failed",
            Self::KeepsStoredStreamId => "keeps-stored-stream-id",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::SlowPeriodic | Self::LateJoin | Self::FastLeaveAll => "CORE-07",
            Self::NoEndMark => "CORE-08",
            Self::OversizedMrpdu => "CORE-09",
            Self::LongLeaveTime | Self::ImmediateDomainLeave => "CORE-10",
            Self::ProcessesAfterInvalid => "CORE-11",
            Self::DomainNeedsGptp => "CORE-12",
            Self::MissingClassDomain | Self::IgnoresNeighborDomain => "CORE-13",
            Self::TalkerSkipsMvrp => "CORE-15",
            Self::TspecTooSmall | Self::BurstyTalker => "CORE-16",
            Self::NewStreamIdAfterRestart => "CORE-17",
            Self::AdvertisesFirstOutputOnly => "CORE-18",
            Self::NeedsConnectTx | Self::StreamsOnAfterLeave => "CORE-19",
            Self::ZeroFieldsWhenIdle => "CORE-20",
            Self::ListenerSkipsMvrp => "CORE-21",
            Self::ForgetsBindings => "CORE-22",
            Self::ListenerWaitsForController => "CORE-23",
            Self::AcceptsAnyFormat => "CORE-24",
            Self::NeverProbes => "CORE-25",
            Self::ReadyOnTalkerFailed => "CORE-40",
            Self::KeepsStoredStreamId => "CORE-41",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::SlowPeriodic => "runs its MRP periodic timer every 2 s",
            Self::LateJoin => "declares again 300 ms late after a LeaveAll",
            Self::FastLeaveAll => "sends LeaveAll every 5 s",
            Self::NoEndMark => "leaves out the EndMark and pads its MRPDUs with 0xaa",
            Self::OversizedMrpdu => "sends all its declarations in one MRPDU, over 1500 octets",
            Self::LongLeaveTime => {
                "keeps a withdrawn Talker or Listener 5 s, with no immediate Leave"
            }
            Self::ImmediateDomainLeave => "takes a withdrawn Domain off at once",
            Self::ProcessesAfterInvalid => "reads on past an invalid field in an MRPDU",
            Self::DomainNeedsGptp => "declares its Domains only while asCapable",
            Self::MissingClassDomain => "declares no Domain for Class B",
            Self::IgnoresNeighborDomain => {
                "keeps its default VLAN when its neighbor declares another"
            }
            Self::TalkerSkipsMvrp => "streams without joining the stream's VLAN through MVRP",
            Self::TspecTooSmall => "declares a MaxFrameSize 8 octets short of its frames",
            Self::BurstyTalker => "sends its stream frames in bursts of four",
            Self::NewStreamIdAfterRestart => "takes new stream IDs each time it restarts",
            Self::AdvertisesFirstOutputOnly => "advertises its first stream output only",
            Self::NeedsConnectTx => "starts streaming only after a CONNECT_TX too",
            Self::StreamsOnAfterLeave => "keeps streaming after the last Listener leaves",
            Self::ZeroFieldsWhenIdle => "answers CONNECT_TX with zero stream fields while idle",
            Self::ListenerSkipsMvrp => "receives a stream without joining its VLAN through MVRP",
            Self::ForgetsBindings => "forgets its bindings when it restarts",
            Self::ListenerWaitsForController => {
                "declares Listener Ready only for a talker that advertises within 2 s of the binding"
            }
            Self::AcceptsAnyFormat => "takes AVTPDUs of any format",
            Self::NeverProbes => "asks its talker for the stream once only, when bound",
            Self::ReadyOnTalkerFailed => "declares Listener Ready on a Talker Failed",
            Self::KeepsStoredStreamId => {
                "keeps the stream ID it stored when a probe answer gives another"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::OversizedMrpdu => many_outputs(),
            _ => stream_endpoint(),
        }
    }

    fn also_misses(&self) -> &'static [&'static str] {
        match self {
            Self::LongLeaveTime => &["CORE-44"],
            _ => &[],
        }
    }
}

/// The stream reservation fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<SrpFault> {
    match fault {
        Some(Fault::Srp(fault)) => Some(fault),
        _ => None,
    }
}

/// An AVB Core talker and listener with two stream outputs and two stream
/// inputs in Class A, 48 kHz and 2 channels, which probes its talkers and
/// restarts on ATDECC REBOOT.
pub fn stream_endpoint() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "stream endpoint".to_owned();
    pics.restart = Restart::AtdeccReboot;
    pics.audio.sample_rates = [48_000].into();
    pics.audio.channel_counts = [2].into();
    let port = StreamPortPics {
        class: Some(SrClass::A),
        format: String::new(),
    };
    pics.streams.outputs = vec![port.clone(), port.clone()];
    pics.streams.inputs = vec![port.clone(), port];
    pics.streams.probes = true;
    pics
}

/// A talker with 60 stream outputs, whose Talker Advertise declarations
/// take more than one MRPDU.
pub fn many_outputs() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "talker with many outputs".to_owned();
    pics.roles = [Role::Talker].into();
    pics.sr_classes = [SrClass::A].into();
    pics.streams.outputs = vec![StreamPortPics::default(); 60];
    pics
}

/// A talker that advertises its one stream output from the time a
/// listener probes it.
pub fn advertises_when_probed() -> Pics {
    let mut pics = Pics::endpoint();
    pics.device.name = "talker that advertises when probed".to_owned();
    pics.roles = [Role::Talker].into();
    pics.sr_classes = [SrClass::A].into();
    pics.streams.outputs = vec![StreamPortPics::default()];
    pics.streams.advertise = Advertise::WhenProbed;
    pics
}

/// The kinds of simulated DUT the stream reservation tests run on.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![stream_endpoint(), many_outputs(), advertises_when_probed()]
}

/// The payload builders of this module: none, as AAF is the default.
pub(crate) const PAYLOADS: &[PayloadBuilder] = &[];

/// MSRP's LeaveTime, together with the immediate Leave for Talker and
/// Listener attributes (AVB Core, §3.1).
const MSRP_LEAVE_TIME: Duration = Duration::from_secs(5);

/// The LeaveTime of IEEE 802.1Q-2022 Table 10-7, which the
/// ieee-leave-time fault keeps.
const IEEE_LEAVE_TIME: Duration = Duration::from_millis(800);

/// How long the DUT is silent while it restarts.
pub(crate) const RESTART_TIME: Nanos = 3 * SECOND;

/// How long the DUT takes to send what it has to.
const MRP_TURNAROUND: Nanos = 20_000;

/// What the DUT's stream reservation keeps.
pub(crate) struct SrpState {
    msrp: Participant,
    mvrp: Participant,
    /// The time the participants count from.
    start: Nanos,
    link_up: bool,
    pub(crate) outputs: Vec<StreamOutput>,
    pub(crate) inputs: Vec<StreamInput>,
    /// The Domains its neighbor declares, by class ID.
    pub(crate) neighbor_domains: BTreeMap<u8, Domain>,
    /// The Talker attributes its neighbor declares, by stream ID.
    pub(crate) talkers: BTreeMap<u64, TalkerDeclaration>,
    /// The Listener attributes its neighbor declares, by stream ID.
    pub(crate) listeners: BTreeMap<u64, ListenerState>,
    declared_domains: BTreeMap<u8, Domain>,
    declared_talkers: BTreeMap<u64, Vec<u8>>,
    declared_listeners: BTreeMap<u64, ListenerState>,
    declared_vlans: BTreeSet<u16>,
    /// MRPDUs it takes in later, with the late-join fault.
    delayed: VecDeque<(Nanos, Application, Vec<u8>)>,
    /// When it next forces a LeaveAll, with the fast-leaveall fault.
    next_leave_all: Option<Nanos>,
    /// When the next advertisement of a talker that advertises when
    /// probed runs out.
    pub(crate) next_advertise_expiry: Option<Nanos>,
    /// When it starts to restart, after answering REBOOT.
    pub(crate) restart_at: Option<Nanos>,
    /// Until when it is restarting, silent.
    pub(crate) restarting_until: Option<Nanos>,
    /// Restarts since it was made.
    pub(crate) restarts: u16,
    pub(crate) acmp_sequence: u16,
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

fn nanos(duration: Duration) -> Nanos {
    Nanos::try_from(duration.as_nanos()).unwrap_or(Nanos::MAX)
}

/// A new pair of participants, as at start-up or when the link comes up.
fn participants(fault: Option<Fault>, seed: u64) -> (Participant, Participant) {
    let leave_time = match core_faults::fault(fault) {
        Some(CoreFault::IeeeLeaveTime) => IEEE_LEAVE_TIME,
        _ => MSRP_LEAVE_TIME,
    };
    let mut msrp = Participant::new(msrp::FORMAT, Duration::ZERO, seed)
        .with_twins(msrp::twin)
        .with_leave_time(leave_time);
    let mut mvrp = Participant::new(mvrp::FORMAT, Duration::ZERO, seed ^ 0x5a5a);
    if self::fault(fault) == Some(SrpFault::SlowPeriodic) {
        msrp = msrp.with_periodic_time(Duration::from_secs(2));
        mvrp = mvrp.with_periodic_time(Duration::from_secs(2));
    }
    (msrp, mvrp)
}

impl SrpState {
    pub(crate) fn new(pics: &Pics, fault: Option<Fault>) -> Self {
        let (msrp, mvrp) = participants(fault, 0x7e57);
        Self {
            msrp,
            mvrp,
            start: 0,
            link_up: false,
            outputs: streams::outputs(pics, fault),
            inputs: streams::inputs(pics),
            neighbor_domains: BTreeMap::new(),
            talkers: BTreeMap::new(),
            listeners: BTreeMap::new(),
            declared_domains: BTreeMap::new(),
            declared_talkers: BTreeMap::new(),
            declared_listeners: BTreeMap::new(),
            declared_vlans: BTreeSet::new(),
            delayed: VecDeque::new(),
            next_leave_all: None,
            next_advertise_expiry: None,
            restart_at: None,
            restarting_until: None,
            restarts: 0,
            acmp_sequence: 0,
        }
    }
}

impl FaultyDut {
    pub(crate) fn srp_fault(&self) -> Option<SrpFault> {
        fault(self.fault)
    }

    /// Whether it runs MRP at all: not when its streams are statically
    /// provisioned.
    fn runs_mrp(&self) -> bool {
        !self.pics.streams.statically_provisioned
    }

    fn mrp_clock(&self, now: Nanos) -> Duration {
        duration(now - self.srp.start)
    }

    /// Whether it is restarting, and so neither hears nor sends anything.
    pub(crate) fn srp_restarting(&self, now: Nanos) -> bool {
        self.srp.restarting_until.is_some_and(|until| now < until)
    }

    /// Starts MRP afresh from `now`, as when the link comes up: nothing
    /// registered or declared, and its own declarations sent anew.
    fn restart_mrp(&mut self, now: Nanos) {
        let seed = 0x7e57 + u64::from(self.srp.restarts);
        let (msrp, mvrp) = participants(self.fault, seed);
        self.srp.msrp = msrp;
        self.srp.mvrp = mvrp;
        self.srp.start = now;
        self.srp.neighbor_domains.clear();
        self.srp.talkers.clear();
        self.srp.listeners.clear();
        self.srp.declared_domains.clear();
        self.srp.declared_talkers.clear();
        self.srp.declared_listeners.clear();
        self.srp.declared_vlans.clear();
        self.srp.delayed.clear();
        self.srp.next_leave_all =
            (self.srp_fault() == Some(SrpFault::FastLeaveAll)).then_some(now + 5 * SECOND);
        for output in &mut self.srp.outputs {
            output.streaming = false;
            output.manual = false;
            output.connections = 0;
            output.advertise_until = 0;
        }
        for input in &mut self.srp.inputs {
            input.locked = false;
            input.next_probe = input.binding.map(|_| now + streams::STREAM_START_DELAY);
        }
    }

    /// The link went up or down.
    pub(crate) fn set_srp_link(&mut self, now: Nanos, up: bool) {
        self.srp.link_up = up;
        if up {
            for output in self.srp.outputs.iter_mut().filter(|output| output.manual) {
                output.streaming = true;
                output.next_frame = now + streams::STREAM_START_DELAY;
            }
            self.restart_mrp(now);
            self.update_srp(now);
        } else {
            for output in &mut self.srp.outputs {
                output.streaming = false;
            }
        }
    }

    /// Declares what it should, and withdraws what it should not, after a
    /// change in what it registers or wants.
    pub(crate) fn update_srp(&mut self, now: Nanos) {
        if !self.srp.link_up || self.srp_restarting(now) || !self.runs_mrp() {
            return;
        }
        if self.lite_active() {
            // AVB Lite reserves nothing in MSRP; its Domains may stay.
            self.update_domains(now);
            self.declare_talkers(now, BTreeMap::new());
            self.declare_listeners(now, BTreeMap::new());
            return;
        }
        self.update_domains(now);
        self.update_talkers(now);
        self.update_listeners(now);
        self.update_vlans(now);
    }

    /// The Domain it uses for `class`: its neighbor's, once declared, or
    /// the class's default.
    pub(crate) fn class_domain(&self, class: SrClass) -> Domain {
        let default = class_domain(class);
        if self.srp_fault() == Some(SrpFault::IgnoresNeighborDomain) {
            return default;
        }
        self.srp
            .neighbor_domains
            .get(&default.class_id)
            .map(|neighbor| Domain {
                class_id: default.class_id,
                ..*neighbor
            })
            .unwrap_or(default)
    }

    /// Whether its neighbor declares the Domain of `class`, so that the
    /// port is not a boundary of that class's SRP domain.
    pub(crate) fn class_reaches_neighbor(&self, class: SrClass) -> bool {
        self.srp
            .neighbor_domains
            .contains_key(&class_domain(class).class_id)
    }

    fn update_domains(&mut self, now: Nanos) {
        let fault = self.srp_fault();
        let silent = fault == Some(SrpFault::DomainNeedsGptp) && !self.as_capable();
        let mut wanted = BTreeMap::new();
        for class in self.pics.sr_classes.clone() {
            if silent || (fault == Some(SrpFault::MissingClassDomain) && class == SrClass::B) {
                continue;
            }
            let domain = self.class_domain(class);
            wanted.insert(domain.class_id, domain);
        }
        let clock = self.mrp_clock(now);
        let declared = std::mem::take(&mut self.srp.declared_domains);
        for class_id in declared.keys() {
            if !wanted.contains_key(class_id) {
                self.srp
                    .msrp
                    .withdraw(clock, msrp::attribute::DOMAIN, &[*class_id]);
            }
        }
        for (class_id, domain) in &wanted {
            if declared.get(class_id) != Some(domain) {
                self.srp
                    .msrp
                    .declare(clock, msrp::attribute::DOMAIN, domain.value(), None);
            }
        }
        self.srp.declared_domains = wanted;
    }

    /// Declares the Talker attributes in `wanted`, by stream ID, and
    /// withdraws the others it declared.
    pub(crate) fn declare_talkers(&mut self, now: Nanos, wanted: BTreeMap<u64, Vec<u8>>) {
        let clock = self.mrp_clock(now);
        let declared = std::mem::take(&mut self.srp.declared_talkers);
        for stream_id in declared.keys() {
            if !wanted.contains_key(stream_id) {
                self.srp.msrp.withdraw(
                    clock,
                    msrp::attribute::TALKER_ADVERTISE,
                    &stream_id.to_be_bytes(),
                );
            }
        }
        for (stream_id, value) in &wanted {
            if declared.get(stream_id) != Some(value) {
                self.srp.msrp.declare(
                    clock,
                    msrp::attribute::TALKER_ADVERTISE,
                    value.clone(),
                    None,
                );
            }
        }
        self.srp.declared_talkers = wanted;
    }

    /// Declares the Listener attributes in `wanted`, by stream ID, and
    /// withdraws the others it declared.
    pub(crate) fn declare_listeners(&mut self, now: Nanos, wanted: BTreeMap<u64, ListenerState>) {
        let clock = self.mrp_clock(now);
        let declared = std::mem::take(&mut self.srp.declared_listeners);
        for stream_id in declared.keys() {
            if !wanted.contains_key(stream_id) {
                self.srp
                    .msrp
                    .withdraw(clock, msrp::attribute::LISTENER, &stream_id.to_be_bytes());
            }
        }
        for (stream_id, state) in &wanted {
            if declared.get(stream_id) != Some(state) {
                self.srp.msrp.declare(
                    clock,
                    msrp::attribute::LISTENER,
                    stream_id.to_be_bytes().to_vec(),
                    Some(state.number()),
                );
            }
        }
        self.srp.declared_listeners = wanted;
    }

    /// Declares the VLANs its talker and listener stream on.
    fn update_vlans(&mut self, now: Nanos) {
        let fault = self.srp_fault();
        let mut wanted = BTreeSet::new();
        if fault != Some(SrpFault::TalkerSkipsMvrp) {
            for index in 0..self.srp.outputs.len() {
                let output = &self.srp.outputs[index];
                if self.advertises(output, now) {
                    wanted.insert(output.tag.vlan);
                }
            }
        }
        if fault != Some(SrpFault::ListenerSkipsMvrp) {
            for input in &self.srp.inputs {
                if input.binding.is_some()
                    && let Some(vlan) = input.vlan
                {
                    wanted.insert(vlan);
                }
            }
        }
        let clock = self.mrp_clock(now);
        let declared = std::mem::take(&mut self.srp.declared_vlans);
        for vlan in declared.difference(&wanted) {
            self.srp
                .mvrp
                .withdraw(clock, mvrp::VID, &mvrp::value(*vlan));
        }
        for vlan in wanted.difference(&declared) {
            self.srp
                .mvrp
                .declare(clock, mvrp::VID, mvrp::value(*vlan), None);
        }
        self.srp.declared_vlans = wanted;
    }

    /// Takes in an MRPDU, tagged or not.
    pub(crate) fn handle_mrp(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        if !self.srp.link_up || !self.runs_mrp() {
            return;
        }
        let Some(application) = Application::of_ethertype(frame.ethertype) else {
            return;
        };
        if self.srp_fault() == Some(SrpFault::LateJoin) {
            self.srp.delayed.push_back((
                now + 300 * MILLISECOND,
                application,
                frame.payload.clone(),
            ));
            return;
        }
        self.take_mrpdu(now, application, &frame.payload);
        self.update_srp(now);
        self.transmit_mrp(out);
    }

    /// Hands an MRPDU to its participant, read up to its first invalid
    /// field and no further, and notes what it registers.
    fn take_mrpdu(&mut self, now: Nanos, application: Application, payload: &[u8]) {
        let mut pdu = payload.to_vec();
        if self.srp_fault() != Some(SrpFault::ProcessesAfterInvalid) {
            let strict = layout(payload, application);
            if strict.invalid.is_some() {
                pdu.truncate(strict.messages_end);
                pdu.extend_from_slice(&[0, 0]);
            }
        }
        let clock = self.mrp_clock(now);
        match application {
            Application::Msrp => self.srp.msrp.handle_pdu(clock, &pdu),
            Application::Mvrp => self.srp.mvrp.handle_pdu(clock, &pdu),
        }
        if application == Application::Msrp {
            self.note_msrp(&mrpdu::decode(&pdu, &msrp::FORMAT));
        }
        self.take_registrations();
    }

    /// Notes what a neighbor's MSRP declares and withdraws: a withdrawn
    /// Talker or Listener goes at once, the immediate Leave of AVB Core;
    /// a withdrawn Domain only when its LeaveTime runs out.
    fn note_msrp(&mut self, decoded: &mrpdu::Decoded) {
        let fault = self.srp_fault();
        let immediate = fault != Some(SrpFault::LongLeaveTime)
            && core_faults::fault(self.fault) != Some(CoreFault::IeeeLeaveTime);
        let immediate_domain = fault == Some(SrpFault::ImmediateDomainLeave);
        for value in &decoded.values {
            if value.event.declares() {
                self.register(value.attribute_type, &value.value, value.four_packed);
                continue;
            }
            if value.event != Event::Lv {
                continue;
            }
            let leaves_now = match value.attribute_type {
                msrp::attribute::DOMAIN => immediate_domain,
                _ => immediate,
            };
            if leaves_now {
                self.deregister(value.attribute_type, &value.value);
            }
        }
    }

    fn register(&mut self, attribute_type: u8, value: &[u8], four_packed: Option<u8>) {
        match attribute_type {
            msrp::attribute::DOMAIN => {
                if let Some(domain) = Domain::decode(value) {
                    self.srp.neighbor_domains.insert(domain.class_id, domain);
                }
            }
            msrp::attribute::LISTENER => {
                if let Some(stream_id) = stream_id_of(value) {
                    let state = ListenerState::from_number(four_packed.unwrap_or(0));
                    self.srp.listeners.insert(stream_id, state);
                }
            }
            _ => {
                if let Some(talker) = msrp::decode_talker(attribute_type, value, Event::JoinIn) {
                    self.srp.talkers.insert(talker.stream_id, talker);
                }
            }
        }
    }

    fn deregister(&mut self, attribute_type: u8, value: &[u8]) {
        match attribute_type {
            msrp::attribute::DOMAIN => {
                if let Some(class_id) = value.first() {
                    self.srp.neighbor_domains.remove(class_id);
                }
            }
            msrp::attribute::LISTENER => {
                if let Some(stream_id) = stream_id_of(value) {
                    self.srp.listeners.remove(&stream_id);
                }
            }
            msrp::attribute::TALKER_ADVERTISE | msrp::attribute::TALKER_FAILED => {
                if let Some(stream_id) = stream_id_of(value)
                    && let Some(talker) = self.srp.talkers.get(&stream_id)
                {
                    let failed = talker.failure.is_some();
                    let leaving_failed = attribute_type == msrp::attribute::TALKER_FAILED;
                    if failed == leaving_failed {
                        self.srp.talkers.remove(&stream_id);
                    }
                }
            }
            _ => {}
        }
    }

    /// Takes the participants' registration changes: what a neighbor
    /// declares anew, and what has finished leaving.
    fn take_registrations(&mut self) {
        while let Some(event) = self.srp.msrp.poll_event() {
            match event {
                Registration::Joined {
                    attribute_type,
                    value,
                    four_packed,
                } => self.register(attribute_type, &value, four_packed),
                Registration::Left {
                    attribute_type,
                    value,
                } => self.deregister(attribute_type, &value),
            }
        }
        while self.srp.mvrp.poll_event().is_some() {}
    }

    /// Sends the MRPDUs its participants have ready.
    pub(crate) fn transmit_mrp(&mut self, out: &mut Vec<Emission>) {
        let mut msrp_pdus = Vec::new();
        while let Some(pdu) = self.srp.msrp.poll_transmit() {
            msrp_pdus.push(pdu);
        }
        if self.srp_fault() == Some(SrpFault::OversizedMrpdu) && msrp_pdus.len() > 1 {
            msrp_pdus = vec![merge(&msrp_pdus)];
        }
        let mut mvrp_pdus = Vec::new();
        while let Some(pdu) = self.srp.mvrp.poll_transmit() {
            mvrp_pdus.push(pdu);
        }
        for pdu in msrp_pdus {
            let payload = self.padded(pdu);
            self.emit(
                MacAddress(avb_mrp::MSRP_DESTINATION.0),
                ETHERTYPE_MSRP,
                payload,
                MRP_TURNAROUND,
                None,
                out,
            );
        }
        for pdu in mvrp_pdus {
            let payload = self.padded(pdu);
            self.emit(
                MacAddress(avb_mrp::MVRP_DESTINATION.0),
                ETHERTYPE_MVRP,
                payload,
                MRP_TURNAROUND,
                None,
                out,
            );
        }
    }

    /// An MRPDU padded to the shortest Ethernet payload: with zeros after
    /// its EndMark, or with the no-endmark fault, `0xaa` in its place.
    fn padded(&self, mut pdu: Vec<u8>) -> Vec<u8> {
        if self.srp_fault() == Some(SrpFault::NoEndMark) {
            if pdu.ends_with(&[0, 0]) {
                pdu.truncate(pdu.len() - 2);
            }
            let length = MINIMUM_PAYLOAD.max(pdu.len() + 2);
            pdu.resize(length, 0xaa);
            return pdu;
        }
        if pdu.len() < MINIMUM_PAYLOAD {
            pdu.resize(MINIMUM_PAYLOAD, 0);
        }
        pdu
    }

    /// When MRP or a restart next needs it.
    pub(crate) fn srp_poll_timeout(&self) -> Option<Nanos> {
        let mut due = self.srp.restart_at;
        if let Some(until) = self.srp.restarting_until {
            return Some(due.map_or(until, |at| at.min(until)));
        }
        if !self.srp.link_up {
            return due;
        }
        if !self.runs_mrp() {
            // Outputs started without MSRP still stream.
            return match (due, self.next_stream_frame()) {
                (Some(at), Some(frame)) => Some(at.min(frame)),
                (at, frame) => at.or(frame),
            };
        }
        let start = self.srp.start;
        let candidates = [
            Some(start + nanos(self.srp.msrp.poll_timeout())),
            Some(start + nanos(self.srp.mvrp.poll_timeout())),
            self.srp.delayed.front().map(|(at, ..)| *at),
            self.srp.next_leave_all,
            self.srp.next_advertise_expiry,
            self.next_probe(),
            self.next_stream_frame(),
        ];
        for candidate in candidates.into_iter().flatten() {
            due = Some(due.map_or(candidate, |earlier: Nanos| earlier.min(candidate)));
        }
        due
    }

    /// Runs what is due: a restart, MRP's timers, probes and stream frames.
    pub(crate) fn handle_srp_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self.srp.restart_at.is_some_and(|at| at <= now) {
            self.begin_restart(now);
        }
        if let Some(until) = self.srp.restarting_until {
            if until <= now {
                self.finish_restart(now);
            } else {
                return;
            }
        }
        if !self.srp.link_up {
            return;
        }
        if !self.runs_mrp() {
            self.send_stream_frames(now, out);
            return;
        }
        let mut changed = false;
        while self.srp.delayed.front().is_some_and(|(at, ..)| *at <= now) {
            if let Some((_, application, pdu)) = self.srp.delayed.pop_front() {
                self.take_mrpdu(now, application, &pdu);
                changed = true;
            }
        }
        if let Some(at) = self.srp.next_leave_all
            && at <= now
        {
            let clock = self.mrp_clock(now);
            self.srp.msrp.leave_all_at(clock);
            self.srp.mvrp.leave_all_at(clock);
            self.srp.next_leave_all = Some(now + 5 * SECOND);
        }
        let clock = self.mrp_clock(now);
        if self.srp.msrp.poll_timeout() <= clock {
            self.srp.msrp.handle_timeout(clock);
            changed = true;
        }
        if self.srp.mvrp.poll_timeout() <= clock {
            self.srp.mvrp.handle_timeout(clock);
            changed = true;
        }
        self.take_registrations();
        if self.srp.next_advertise_expiry.is_some_and(|at| at <= now) {
            self.srp.next_advertise_expiry = None;
            changed = true;
        }
        if changed || self.domains_wait_for_gptp() {
            self.update_srp(now);
        }
        self.send_probes(now, out);
        self.send_stream_frames(now, out);
        self.transmit_mrp(out);
    }

    /// With the domain-needs-gptp fault, whether its Domains are to follow
    /// asCapable, which may have changed.
    fn domains_wait_for_gptp(&self) -> bool {
        self.srp_fault() == Some(SrpFault::DomainNeedsGptp)
            && self.as_capable() != !self.srp.declared_domains.is_empty()
    }

    /// Whether its link is up.
    pub(crate) fn srp_link_up(&self) -> bool {
        self.srp.link_up
    }

    /// Declares a Talker Advertise in MSRP outside its own bookkeeping, as
    /// a DUT with the lite-msrp-after-fallback fault does.
    pub(crate) fn declare_msrp_talker(
        &mut self,
        now: Nanos,
        declaration: &TalkerDeclaration,
        out: &mut Vec<Emission>,
    ) {
        let clock = self.mrp_clock(now);
        self.srp.msrp.declare(
            clock,
            msrp::attribute::TALKER_ADVERTISE,
            msrp::talker_value(declaration),
            None,
        );
        self.transmit_mrp(out);
    }

    /// Answers REBOOT: in a moment, it restarts.
    pub(crate) fn schedule_restart(&mut self, now: Nanos) {
        self.srp.restart_at = Some(now + MILLISECOND);
    }

    /// Goes silent, as a device that restarts does.
    fn begin_restart(&mut self, now: Nanos) {
        self.srp.restart_at = None;
        self.srp.restarting_until = Some(now + RESTART_TIME);
        self.srp.restarts = self.srp.restarts.wrapping_add(1);
        self.entity.restart();
        for output in &mut self.srp.outputs {
            output.streaming = false;
        }
        self.set_gptp_link(now, false);
    }

    /// Comes back from a restart with what it stores: its bindings, and
    /// its stream IDs.
    fn finish_restart(&mut self, now: Nanos) {
        self.srp.restarting_until = None;
        self.restore_media_model(now);
        if self.srp_fault() == Some(SrpFault::ForgetsBindings) {
            for input in &mut self.srp.inputs {
                input.binding = None;
                input.destination = None;
                input.vlan = None;
            }
        }
        for input in &mut self.srp.inputs {
            if let Some(binding) = input.binding.as_mut() {
                binding.stream_id = 0;
                binding.bound_at = now;
            }
            input.destination = None;
            input.vlan = None;
            input.probes = 0;
        }
        self.set_gptp_link(now, self.srp.link_up);
        self.restart_lite(now);
        if self.srp.link_up {
            self.restart_mrp(now);
            self.update_srp(now);
        }
    }

    /// Takes in a frame with a VLAN tag: what it carries is handled as if
    /// untagged.
    pub(crate) fn handle_tagged(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        let Some(carried) = inner(frame) else {
            return;
        };
        let untagged = Frame {
            destination: frame.destination,
            source: frame.source,
            ethertype: carried.ethertype,
            payload: carried.payload.to_vec(),
        };
        match carried.ethertype {
            ETHERTYPE_AVTP => self.handle_avtp(now, &untagged, out),
            ETHERTYPE_MSRP | ETHERTYPE_MVRP => self.handle_mrp(now, &untagged, out),
            _ => {}
        }
    }
}

/// The stream ID a Talker or Listener value starts with.
fn stream_id_of(value: &[u8]) -> Option<u64> {
    let octets: [u8; 8] = value.get(..8)?.try_into().ok()?;
    Some(u64::from_be_bytes(octets))
}

/// Several MRPDUs' messages in one MRPDU, however long.
fn merge(pdus: &[Vec<u8>]) -> Vec<u8> {
    let mut merged = vec![mrpdu::PROTOCOL_VERSION];
    for pdu in pdus {
        let end = pdu.len().saturating_sub(2).max(1);
        merged.extend_from_slice(&pdu[1.min(end)..end]);
    }
    merged.extend_from_slice(&[0, 0]);
    merged
}

/// A tagged frame's payload: the tag, then IEEE 1722's ethertype, then
/// the AVTPDU.
pub(crate) fn tagged_avtp(priority: u8, vlan: u16, avtpdu: &[u8]) -> Vec<u8> {
    let tci = (u16::from(priority & 0x7) << 13) | (vlan & 0x0fff);
    let mut payload = Vec::with_capacity(avtpdu.len() + 4);
    payload.extend_from_slice(&tci.to_be_bytes());
    payload.extend_from_slice(&ETHERTYPE_AVTP.to_be_bytes());
    payload.extend_from_slice(avtpdu);
    payload
}

/// The ethertype a tagged frame has.
pub(crate) const VLAN_ETHERTYPE: u16 = ETHERTYPE_VLAN;
