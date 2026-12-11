//! A simulated AVB bridge with four ports, that meets the bridge
//! requirements or breaks one of them on request.
//!
//! It is built from the same crates a real bridge is, one module each:
//!
//! - `bridge_gptp`: a gPTP time-aware relay across its ports, the `gptp`
//!   crate's `relay`, grandmaster capable with priority1 248, so that it
//!   leads when no better grandmaster is heard.
//! - `bridge_mrp`: MSRP and MVRP on every port, the `avb-mrp` crate's
//!   `bridge`, with SR classes A and B, and class C when its PICS claims
//!   it.
//! - `bridge_forward`: forwarding between its ports: a learning bridge
//!   for ordinary frames, streams only out the ports MSRP reserved them
//!   on, SR class priorities regenerated to 0 on SRP domain boundary
//!   ports, and priority 7 policed on ingress.
//! - `bridge_atdecc`: an ATDECC entity with one AVB_INTERFACE for each
//!   port, as many AVB switches have. It answers ENTITY_DISCOVER on the
//!   port it came in on, naming that port's AVB_INTERFACE, and
//!   GET_AVB_INFO from that port's gPTP state.

use std::collections::BTreeMap;
use std::time::Duration;

use tslan_cert_engine::peer::clock_identity;
use tslan_cert_engine::pics::{Pics, ProfileClaim, Role, SrClass};
use tslan_cert_engine::sim::{Emission, SimDevice};
use tslan_cert_engine::{Frame, MacAddress, Nanos, PortIndex, SECOND};

use crate::bridge_domain1::{BridgeWorkingClock, DOMAIN1_TOKEN};
use crate::bridge_forward::Forwarding;
use crate::bridge_gptp::BridgeGptp;
use crate::bridge_mrp::BridgeMrp;
use crate::{Fault, FaultKind};

/// How many ports the simulated bridge has.
pub const BRIDGE_PORTS: usize = 4;

/// The tag in the top 16 bits of the bridge's transmit tokens.
pub(crate) const TOKEN_TAG: u64 = 3;

/// A bridge requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BridgeFault {
    /// Sends `Pdelay_Req` every 2 s on every port.
    SlowPdelay,
    /// Reports asCapable after a port's first exchange.
    EarlyAsCapable,
    /// Reports asCapable only after a port's sixth exchange.
    LateAsCapable,
    /// Answers `Pdelay_Req` 20 ms after it arrives.
    LateResponse,
    /// Reports a port not asCapable when it measures a negative delay.
    NegativeDelayIncapable,
    /// Keeps sending `Pdelay_Req` while several clocks answer each one.
    IgnoresMultipleResponders,
    /// Takes no notice of the Announce it receives on ports 1 to 3, as if
    /// its domain 0 port roles were fixed with port 0 taking time: a
    /// better grandmaster beyond them is never followed.
    NoBtca,
    /// Sends its gPTP Signaling messages with a priority tag.
    TagsGptp,
    /// Forwards frames of priority 6 at priority 5.
    RemapsPriorities,
    /// Lets priority 7 in on every port unpoliced.
    NoSafetyPolicing,
    /// Supports SR class C, as its PICS says, but declares no Domain for
    /// it.
    ClassCUndeclared,
    /// Claims no SR class C, yet passes class C talkers on as if it
    /// supported it, and declares no Domain for it.
    ClassCUnbounded,
    /// Runs SR class C at priority 5 where its SRP domain uses 6.
    ClassCPriority,
    /// Counts SR class C bandwidth against an interval of 250 us where its
    /// SRP domain uses 500 us.
    ClassCInterval,
    /// Leaves the class C priority of frames that come in on an SRP domain
    /// boundary port as it is.
    ClassCNotRegenerated,
    /// Lets classes A, B and C reserve all of a port's bandwidth.
    OverReserves,
    /// Relays no Working Clock (gPTP domain 1).
    WorkingClockNotRelayed,
    /// Runs the BTCA in domain 1 instead of fixed port roles.
    WorkingClockBtca,
    /// Sends domain 1 Sync every 125 ms (log -3).
    WorkingClockSlowSync,
    /// Starts its domain 1 Pdelay at 1 s (log 0) rather than 31.25 ms.
    WorkingClockSlowStart,
    /// Sends the MSRP declarations it has for a port at once in one
    /// MRPDU, however long.
    OversizedMrpdu,
    /// Keeps a registration 3 s after its declarant withdraws it, a
    /// LeaveTime beyond IEEE 802.1Q's 1 s, without the immediate Leave.
    LongLeaveTime,
    /// Reads on past an invalid field in an MRPDU.
    ReadsPastInvalid,
    /// Takes the Working Clock from a port that faces outside the robot
    /// (`bridge.external_ports`) once a domain 1 Announce comes in on it.
    ExternalPortTimeReceiver,
}

impl BridgeFault {
    /// Every bridge fault, in the order a run of all of them takes them.
    pub const ALL: &[Self] = &[
        Self::SlowPdelay,
        Self::EarlyAsCapable,
        Self::LateAsCapable,
        Self::LateResponse,
        Self::NegativeDelayIncapable,
        Self::IgnoresMultipleResponders,
        Self::NoBtca,
        Self::TagsGptp,
        Self::RemapsPriorities,
        Self::NoSafetyPolicing,
        Self::ClassCUndeclared,
        Self::ClassCUnbounded,
        Self::ClassCPriority,
        Self::ClassCInterval,
        Self::ClassCNotRegenerated,
        Self::OverReserves,
        Self::WorkingClockNotRelayed,
        Self::WorkingClockBtca,
        Self::WorkingClockSlowSync,
        Self::WorkingClockSlowStart,
        Self::OversizedMrpdu,
        Self::LongLeaveTime,
        Self::ReadsPastInvalid,
        Self::ExternalPortTimeReceiver,
    ];
}

impl FaultKind for BridgeFault {
    fn name(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "bridge-slow-pdelay",
            Self::EarlyAsCapable => "bridge-early-ascapable",
            Self::LateAsCapable => "bridge-late-ascapable",
            Self::LateResponse => "bridge-late-response",
            Self::NegativeDelayIncapable => "bridge-negative-delay-incapable",
            Self::IgnoresMultipleResponders => "bridge-ignores-multiple-responders",
            Self::NoBtca => "bridge-no-btca",
            Self::TagsGptp => "bridge-tags-gptp",
            Self::RemapsPriorities => "bridge-remaps-priorities",
            Self::NoSafetyPolicing => "bridge-no-safety-policing",
            Self::ClassCUndeclared => "bridge-class-c-undeclared",
            Self::ClassCUnbounded => "bridge-class-c-unbounded",
            Self::ClassCPriority => "bridge-class-c-priority",
            Self::ClassCInterval => "bridge-class-c-interval",
            Self::ClassCNotRegenerated => "bridge-class-c-not-regenerated",
            Self::OverReserves => "bridge-over-reserves",
            Self::WorkingClockNotRelayed => "bridge-working-clock-not-relayed",
            Self::WorkingClockBtca => "bridge-working-clock-btca",
            Self::WorkingClockSlowSync => "bridge-working-clock-slow-sync",
            Self::WorkingClockSlowStart => "bridge-working-clock-slow-start",
            Self::OversizedMrpdu => "bridge-oversized-mrpdu",
            Self::LongLeaveTime => "bridge-long-leave-time",
            Self::ReadsPastInvalid => "bridge-reads-past-invalid",
            Self::ExternalPortTimeReceiver => "bridge-external-port-time-receiver",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "CORE-01",
            Self::EarlyAsCapable | Self::LateAsCapable => "CORE-03",
            Self::LateResponse => "CORE-04",
            Self::NegativeDelayIncapable => "CORE-05",
            Self::IgnoresMultipleResponders => "CORE-06",
            Self::NoBtca => "ROBO-03",
            Self::TagsGptp => "ROBO-04",
            Self::RemapsPriorities => "ROBO-05",
            Self::NoSafetyPolicing => "ROBO-07",
            Self::ClassCUndeclared | Self::ClassCUnbounded => "TSCF-17",
            Self::ClassCPriority | Self::ClassCInterval => "TSCF-18",
            Self::ClassCNotRegenerated => "TSCF-19",
            Self::OverReserves => "TSCF-21",
            Self::WorkingClockNotRelayed
            | Self::WorkingClockBtca
            | Self::WorkingClockSlowSync
            | Self::WorkingClockSlowStart => "ROBO-01",
            Self::OversizedMrpdu => "CORE-09",
            Self::LongLeaveTime => "CORE-10",
            Self::ReadsPastInvalid => "CORE-11",
            Self::ExternalPortTimeReceiver => "ROBO-20",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::SlowPdelay => "a bridge that sends Pdelay_Req every 2 s",
            Self::EarlyAsCapable => "a bridge that reports asCapable after one exchange",
            Self::LateAsCapable => "a bridge that reports asCapable only after six exchanges",
            Self::LateResponse => "a bridge that answers Pdelay_Req after 20 ms",
            Self::NegativeDelayIncapable => {
                "a bridge that drops asCapable when the link delay it measures is negative"
            }
            Self::IgnoresMultipleResponders => {
                "a bridge that keeps sending Pdelay_Req while several clocks answer"
            }
            Self::NoBtca => {
                "a bridge that ignores Announce on ports 1 to 3, as if its roles were fixed"
            }
            Self::TagsGptp => "a bridge that sends gPTP Signaling with a priority tag",
            Self::RemapsPriorities => "a bridge that forwards priority 6 as priority 5",
            Self::NoSafetyPolicing => "a bridge that does not police priority 7",
            Self::ClassCUndeclared => {
                "a bridge that supports class C but declares no Domain for it"
            }
            Self::ClassCUnbounded => {
                "a bridge without class C that passes class C talkers on as if it had it"
            }
            Self::ClassCPriority => "a bridge that runs class C at priority 5",
            Self::ClassCInterval => "a bridge that counts class C against a 250 us interval",
            Self::ClassCNotRegenerated => {
                "a bridge that keeps the class C priority of frames from a boundary port"
            }
            Self::OverReserves => "a bridge that lets classes A, B and C reserve all of a port",
            Self::WorkingClockNotRelayed => "a bridge that relays no Working Clock",
            Self::WorkingClockBtca => {
                "a bridge that runs the BTCA in domain 1 instead of fixed port roles"
            }
            Self::WorkingClockSlowSync => "a bridge that sends domain 1 Sync every 125 ms",
            Self::WorkingClockSlowStart => {
                "a bridge that starts its domain 1 Pdelay at 1 s, not 31.25 ms"
            }
            Self::OversizedMrpdu => {
                "a bridge that sends a port's MSRP declarations in one MRPDU, however long"
            }
            Self::LongLeaveTime => "a bridge that keeps a withdrawn registration for 3 s",
            Self::ReadsPastInvalid => "a bridge that reads on past an invalid field in an MRPDU",
            Self::ExternalPortTimeReceiver => {
                "a bridge that takes the Working Clock from a port facing outside the robot"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::NoBtca
            | Self::TagsGptp
            | Self::RemapsPriorities
            | Self::NoSafetyPolicing
            | Self::WorkingClockNotRelayed
            | Self::WorkingClockBtca
            | Self::WorkingClockSlowSync
            | Self::WorkingClockSlowStart => robotics_pics(),
            Self::ClassCUndeclared
            | Self::ClassCPriority
            | Self::ClassCInterval
            | Self::ClassCNotRegenerated
            | Self::OverReserves => tscf_pics(),
            Self::ClassCUnbounded => tscf_pics_without_class_c(),
            Self::ExternalPortTimeReceiver => robotics_external_pics(),
            _ => bridge_pics(),
        }
    }
}

/// The shortest Ethernet payload, in octets: a shorter frame is padded
/// to it.
const MINIMUM_PAYLOAD: usize = 46;

/// The bridge fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<BridgeFault> {
    match fault {
        Some(Fault::Bridge(fault)) => Some(fault),
        _ => None,
    }
}

fn claim(key: &str, version: &str) -> ProfileClaim {
    ProfileClaim {
        key: key.to_owned(),
        version: version.to_owned(),
    }
}

/// An AVB Core bridge with SR classes A and B.
pub fn bridge_pics() -> Pics {
    let mut pics = Pics {
        profiles: vec![claim("avb_core", "0.9-draft")],
        roles: [Role::Bridge].into(),
        sr_classes: [SrClass::A, SrClass::B].into(),
        ..Pics::default()
    };
    pics.device.name = "simulated AVB bridge".to_owned();
    pics
}

/// The ports the robotics samples relay the Working Clock on: it comes
/// in on port 1 and goes out on 2 and 3. Port 0 has none, as an uplink
/// might not.
const WORKING_CLOCK_PORTS: [u8; 3] = [1, 2, 3];

/// The port the robotics samples that name one face outside the robot
/// on: port 0, the uplink.
const EXTERNAL_PORTS: [u8; 1] = [0];

/// A bridge of the Robotics and Robotics TSCF profiles, with SR classes
/// A, B and C, relaying the Working Clock, its port 0 facing outside the
/// robot.
pub fn robotics_tscf_pics() -> Pics {
    let mut pics = bridge_pics();
    pics.profiles.push(claim("robotics", "1.0-draft"));
    pics.profiles.push(claim("robotics_tscf", "1.0-draft"));
    pics.sr_classes.insert(SrClass::C);
    pics.bridge.working_clock_ports = WORKING_CLOCK_PORTS.to_vec();
    pics.bridge.external_ports = EXTERNAL_PORTS.to_vec();
    pics.robotics.tier = 1;
    pics
}

/// A bridge of the Robotics profile alone, with SR classes A, B and C,
/// relaying the Working Clock: what its faults are tried on, so that the
/// Robotics TSCF tests stay out.
fn robotics_pics() -> Pics {
    let mut pics = bridge_pics();
    pics.profiles.push(claim("robotics", "1.0-draft"));
    pics.sr_classes.insert(SrClass::C);
    pics.bridge.working_clock_ports = WORKING_CLOCK_PORTS.to_vec();
    pics.robotics.tier = 1;
    pics
}

/// A bridge of the Robotics profile alone, its port 0 facing outside the
/// robot: what the fault on such ports is tried on.
fn robotics_external_pics() -> Pics {
    let mut pics = robotics_pics();
    pics.bridge.external_ports = EXTERNAL_PORTS.to_vec();
    pics
}

/// A bridge of the Robotics TSCF profile alone, with SR classes A, B and
/// C: what its faults are tried on, so that the Robotics tests stay out.
fn tscf_pics() -> Pics {
    let mut pics = bridge_pics();
    pics.profiles.push(claim("robotics_tscf", "1.0-draft"));
    pics.sr_classes.insert(SrClass::C);
    pics
}

/// A bridge of the Robotics TSCF profile that does not support SR class
/// C, so it is an SRP domain boundary for it.
pub fn tscf_pics_without_class_c() -> Pics {
    let mut pics = bridge_pics();
    pics.profiles.push(claim("robotics_tscf", "1.0-draft"));
    pics
}

/// The kinds of simulated bridge the tests run on.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![
        bridge_pics(),
        robotics_tscf_pics(),
        tscf_pics_without_class_c(),
    ]
}

/// A simulated time as the protocol crates' timers take it.
pub(crate) fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

/// The simulated bridge.
pub struct FaultyBridge {
    pub(crate) pics: Pics,
    pub(crate) fault: Option<BridgeFault>,
    /// The bridge's own address; port `i` has it with `i + 1` added to
    /// its last octet.
    pub(crate) mac: MacAddress,
    /// Its clock's offset from simulated time, and its rate's, in parts
    /// per million.
    clock_offset: Nanos,
    clock_ppm: f64,
    pub(crate) link_up: Vec<bool>,
    pub(crate) gptp: BridgeGptp,
    /// Its Working Clock, gPTP domain 1, if its PICS says it runs one.
    pub(crate) working_clock: Option<BridgeWorkingClock>,
    pub(crate) mrp: BridgeMrp,
    pub(crate) forwarding: Forwarding,
}

impl FaultyBridge {
    /// The bridge a PICS describes, with a fault or none. On software time
    /// its gPTP takes the link delays and the scatter of a virtual link.
    pub fn for_pics(pics: &Pics, fault: Option<Fault>, software_time: bool) -> Self {
        let mac = MacAddress([0x02, 0x00, 0x5e, 0x20, 0x00, 0x00]);
        let fault = self::fault(fault);
        Self {
            pics: pics.clone(),
            fault,
            mac,
            clock_offset: 51 * SECOND + 654_321,
            clock_ppm: -7.5,
            link_up: vec![false; BRIDGE_PORTS],
            gptp: BridgeGptp::new(mac, fault, software_time),
            working_clock: BridgeWorkingClock::for_pics(
                pics,
                clock_identity(mac),
                fault,
                software_time,
            ),
            mrp: BridgeMrp::new(pics, mac, fault),
            forwarding: Forwarding::new(pics),
        }
    }

    /// What it claims to be and do.
    pub fn pics(&self) -> &Pics {
        &self.pics
    }

    /// The MAC address of port `port`.
    pub(crate) fn port_mac(&self, port: PortIndex) -> MacAddress {
        let mut mac = self.mac;
        mac.0[5] = mac.0[5].wrapping_add(u8::try_from(port + 1).unwrap_or(u8::MAX));
        mac
    }

    /// Whether a frame's destination is one of the bridge's own addresses.
    pub(crate) fn is_own(&self, destination: MacAddress) -> bool {
        destination == self.mac || (0..BRIDGE_PORTS).any(|port| self.port_mac(port) == destination)
    }

    /// Its own clock's time at simulated time `now`.
    pub(crate) fn local(&self, now: Nanos) -> Nanos {
        now + self.clock_offset + (now as f64 * self.clock_ppm * 1e-6) as Nanos
    }

    /// Sends a frame of its own from `port`, `delay` after now.
    #[allow(clippy::too_many_arguments, reason = "an emission has this many parts")]
    pub(crate) fn emit_from(
        &self,
        port: PortIndex,
        destination: MacAddress,
        ethertype: u16,
        payload: Vec<u8>,
        delay: Nanos,
        token: Option<u64>,
        out: &mut Vec<Emission>,
    ) {
        let mut payload = payload;
        if payload.len() < MINIMUM_PAYLOAD {
            // As its MAC would: a short frame goes out padded with zeros.
            payload.resize(MINIMUM_PAYLOAD, 0);
        }
        out.push(Emission {
            port,
            frame: Frame {
                destination,
                source: self.port_mac(port),
                ethertype,
                payload,
            },
            delay,
            token,
        });
    }

    /// Tells MSRP how each port stands now, from its link and gPTP.
    pub(crate) fn update_port_status(&mut self, now: Nanos) {
        let mut statuses = BTreeMap::new();
        for port in 0..BRIDGE_PORTS {
            let up = self.link_up[port];
            statuses.insert(port, (up, up && self.gptp.as_capable(port)));
        }
        self.mrp.set_ports(duration(now), &statuses);
    }
}

/// The earlier of two deadlines, either of which may be none.
fn earliest(first: Option<Nanos>, second: Option<Nanos>) -> Option<Nanos> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (first, None) => first,
        (None, second) => second,
    }
}

impl SimDevice for FaultyBridge {
    fn port_count(&self) -> usize {
        BRIDGE_PORTS
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.port_mac(port)
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        let due = earliest(self.gptp.poll_timeout(), self.mrp.poll_timeout());
        earliest(due, self.working_clock_poll_timeout())
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.handle_gptp_timeout(now, out);
        self.handle_working_clock_timeout(now, out);
        self.handle_mrp_timeout(now, out);
    }

    fn handle_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if port >= BRIDGE_PORTS || !self.link_up[port] {
            return;
        }
        match frame.ethertype {
            crate::bridge_gptp::ETHERTYPE => {
                self.handle_gptp_frame(now, port, frame, out);
                self.handle_working_clock_frame(now, port, frame, out);
            }
            crate::bridge_mrp::ETHERTYPE_MSRP | crate::bridge_mrp::ETHERTYPE_MVRP => {
                self.handle_mrp_frame(now, port, frame, out);
            }
            _ => {
                if self.handle_entity_frame(now, port, frame, out) {
                    return;
                }
                self.forward(now, port, frame, out);
            }
        }
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        if token >> 48 != TOKEN_TAG {
            return;
        }
        if token & DOMAIN1_TOKEN != 0 {
            self.handle_working_clock_transmitted(now, token, out);
        } else {
            self.handle_gptp_transmitted(now, token, out);
        }
    }

    fn set_link(&mut self, now: Nanos, port: PortIndex, up: bool) {
        if port >= BRIDGE_PORTS {
            return;
        }
        self.link_up[port] = up;
        self.set_gptp_link(now, port, up);
        self.set_working_clock_link(now, port, up);
        self.forwarding.set_link(port, up);
        self.update_port_status(now);
        self.hold_mrp(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_pics_files_are_the_samples() {
        let bridge = Pics::from_toml(include_str!("../pics/bridge.toml")).unwrap();
        assert_eq!(bridge, bridge_pics());
        let robotics = Pics::from_toml(include_str!("../pics/bridge-robotics.toml")).unwrap();
        assert_eq!(robotics, robotics_tscf_pics());
        let no_class_c =
            Pics::from_toml(include_str!("../pics/bridge-tscf-no-class-c.toml")).unwrap();
        assert_eq!(no_class_c, tscf_pics_without_class_c());
    }
}
