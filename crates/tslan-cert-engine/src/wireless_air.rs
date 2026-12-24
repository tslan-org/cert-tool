//! AVB Wireless requirement checks on a monitor-mode 802.11 capture.
//!
//! The tester's harness is wired Ethernet: it neither sees nor sends
//! 802.11 frames. Most of the AVB Wireless Profile is about frames on the
//! air, so these checks read a capture made beside the DUT, on its
//! channel, and give a verdict with evidence for each requirement a
//! capture can show. They are pure functions: [`analyze`] takes a
//! [`Capture`] and the DUT's PICS and gives back one [`AirCheck`] for each
//! entry of [`AIR_CHECKS`], NOT APPLICABLE where the DUT's role or time
//! mode rules it out.
//!
//! The checks on time carriers (beacons, FTM and TM frames) are in
//! [`wireless_air_time`](crate::wireless_air_time); those on data frames
//! (gPTP, streams, ATDECC, MSRP) in
//! [`wireless_air_data`](crate::wireless_air_data). Data checks need the
//! frames' bodies, so they see nothing of a protected BSS: capture an
//! open one.
//!
//! The checks that compare the air with a capture of the access point's
//! wired port, given to [`analyze_with_wired`], are in
//! [`wireless_air_wired`](crate::wireless_air_wired); without that
//! capture they are INCONCLUSIVE.

use std::collections::BTreeSet;

use crate::pics::{Pics, Role, WirelessMode};
use crate::verdict::{Evidence, Outcome, Verdict};
use crate::wireless_air_data as data;
use crate::wireless_air_time as time;
use crate::wireless_air_wired as wired;
use crate::wireless_capture::{AirFrame, Capture, Msdu, WiredCapture};
use crate::{MacAddress, Nanos};

/// A check's verdict on one capture.
#[derive(Debug, Clone, PartialEq)]
pub struct AirCheck {
    /// Its ID, such as `WL-06.1`.
    pub id: &'static str,
    /// The requirement it checks, such as `WL-06`.
    pub requirement: &'static str,
    pub title: &'static str,
    pub outcome: Outcome,
}

/// Whether a check applies to the DUT: `None` when it does, or the reason
/// it does not.
pub type AirApplies = fn(&Pics) -> Option<&'static str>;

/// One capture check, as the coverage report lists it.
pub struct AirCheckInfo {
    /// Its ID, the requirement's with a number, such as `WL-06.1`.
    pub id: &'static str,
    /// The requirement it checks.
    pub requirement: &'static str,
    /// Under 42 characters.
    pub title: &'static str,
    /// What it looks for, in a sentence or two.
    pub purpose: &'static str,
    /// The DUTs it applies to, in words.
    pub applies_to: &'static str,
    /// Whether it applies to the DUT a PICS describes.
    pub applies: AirApplies,
    /// The check itself.
    pub run: fn(&Air) -> Outcome,
}

/// Every check on a capture. A check's ID is its requirement's with `.1`,
/// or `.2` where an ATDECC test already took `.1` (WL-04, WL-54).
pub const AIR_CHECKS: &[AirCheckInfo] = &[
    AirCheckInfo {
        id: "WL-06.1",
        requirement: "WL-06",
        title: "Mode B beacon time element",
        purpose: "Finds the beacon time element in every Beacon and Probe Response of the \
            access point, checks its identifier, length and Follow_Up, that it is refreshed \
            about every 125 ms and never stalls for over 1 s, that its grandmaster time and TSF \
            stay paired (the offset between them spreads by at most 100 ms), and that a step \
            of the offset comes with a change of gmTimeBaseIndicator.",
        applies_to: "access points serving Mode B",
        applies: access_points_in_mode_b,
        run: time::beacon_element,
    },
    AirCheckInfo {
        id: "WL-10.1",
        requirement: "WL-10",
        title: "FTM responder, fixed channel width",
        purpose: "Checks that the access point's beacons set the FTM Responder Extended \
            Capability, that it answers the FTM Requests sent to it with FTM frames, and that \
            the channel width its HT, VHT and HE Operation elements give stays the same.",
        applies_to: "access points",
        applies: access_points,
        run: time::ftm_responder,
    },
    AirCheckInfo {
        id: "WL-03.1",
        requirement: "WL-03",
        title: "Mode A: 802.1AS element in FTM or TM",
        purpose: "Checks that each FTM or TM frame of the access point that follows up an \
            earlier one carries the IEEE 802.1AS-2020 12.7 element, names a frame it sent, \
            gives t4 after t1 modulo 2^48 (2^32 for TM) by under 1 ms, and that the \
            grandmaster time in the elements follows t1 on a straight line within 1 us, as \
            a mapping made in hardware does.",
        applies_to: "access points serving Mode A",
        applies: access_points_in_mode_a,
        run: time::mode_a_element,
    },
    AirCheckInfo {
        id: "WL-04.2",
        requirement: "WL-04",
        title: "Mode A: FTM burst parameters asked for",
        purpose: "Reads the station's initial FTM Requests: one burst of three frames (two on \
            a retry), as soon as possible, with the Burst Duration and Min Delta FTM of log -5, \
            or those of its own sync interval.",
        applies_to: "stations in Mode A over FTM",
        applies: stations_in_mode_a_ftm,
        run: time::burst_parameters,
    },
    AirCheckInfo {
        id: "WL-56.1",
        requirement: "WL-56",
        title: "Mode A: FTM bursts sized for log -5",
        purpose: "Reads the station's initial FTM Requests, and checks that it asks for the \
            Burst Duration and Min Delta FTM of log -5, and for those of its own sync interval \
            only after the access point refused the log -5 ones.",
        applies_to: "stations in Mode A over FTM",
        applies: stations_in_mode_a_ftm,
        run: time::log_minus_5_bursts,
    },
    AirCheckInfo {
        id: "WL-05.1",
        requirement: "WL-05",
        title: "Mode A: re-phasing after a refusal",
        purpose: "After each FTM session the access point refused or failed, checks that the \
            station waits out any wait time it was given and starts its schedule again at a \
            new phase in the sync interval, as the profile recommends.",
        applies_to: "stations in Mode A over FTM",
        applies: stations_in_mode_a_ftm,
        run: time::rephasing,
    },
    AirCheckInfo {
        id: "WL-02.1",
        requirement: "WL-02",
        title: "Announce and Signaling to each station",
        purpose: "Checks that the access point sends each associated station individually \
            addressed Announce messages, and Signaling with the gPTP-capable TLV, and does not \
            send Announce only to the group address.",
        applies_to: "access points",
        applies: access_points,
        run: data::announce_and_signaling,
    },
    AirCheckInfo {
        id: "WL-12.1",
        requirement: "WL-12",
        title: "Stream frames individually addressed",
        purpose: "Checks that the stream frames the DUT sends on the air are individually \
            addressed; group addressed ones are a fallback the profile allows only without a \
            listener mapping, and give a warning.",
        applies_to: "access points and stations",
        applies: wireless_devices,
        run: data::individually_addressed,
    },
    AirCheckInfo {
        id: "WL-14.1",
        requirement: "WL-14",
        title: "No group addressing once unicast",
        purpose: "Checks that no stream the access point sends to a station individually \
            addressed is also sent group addressed on the wireless port.",
        applies_to: "access points",
        applies: access_points,
        run: data::never_group_once_unicast,
    },
    AirCheckInfo {
        id: "WL-15.1",
        requirement: "WL-15",
        title: "Talker sends to the BSSID carrier",
        purpose: "Checks that the station's stream frames go to the BSSID with the U/L bit set, \
            or to a listening station in the BSS, never to the plain BSSID, and that the \
            destination address it advertises in MSRP is a multicast or locally administered \
            one.",
        applies_to: "stations",
        applies: stations,
        run: data::carrier_destination,
    },
    AirCheckInfo {
        id: "WL-16.1",
        requirement: "WL-16",
        title: "Universally administered BSSID",
        purpose: "Checks that the access point's BSSID is universally administered; a locally \
            administered one is allowed only if the access point treats stream frames sent to \
            it as carrier frames, which the air does not show.",
        applies_to: "access points",
        applies: access_points,
        run: data::universal_bssid,
    },
    AirCheckInfo {
        id: "WL-17.1",
        requirement: "WL-17",
        title: "Carrier destination never kept",
        purpose: "Compares the stream frames stations send to the carrier with the access \
            point's wired port: no frame there may keep the carrier destination, while those \
            streams cross.",
        applies_to: "access points",
        applies: access_points,
        run: wired::carrier_restored,
    },
    AirCheckInfo {
        id: "WL-45.1",
        requirement: "WL-45",
        title: "Advertised destination restored",
        purpose: "Compares the stream frames stations send to the carrier with the access \
            point's wired port: each stream leaves with the destination its talker advertised \
            for that stream_id, whichever station sent it.",
        applies_to: "access points",
        applies: access_points,
        run: wired::destination_restored,
    },
    AirCheckInfo {
        id: "WL-46.1",
        requirement: "WL-46",
        title: "BSSID carrier frames by stream_id",
        purpose: "For an access point that takes stream frames to its BSSID as carrier frames: \
            those a station sends of a stream it advertised leave the wired port with the \
            advertised destination, and no other frame to the BSSID does, such as another \
            station's frames of that stream.",
        applies_to: "access points that claim bssid_carrier",
        applies: access_points_with_bssid_carrier,
        run: wired::bssid_carrier_by_stream,
    },
    AirCheckInfo {
        id: "WL-26.1",
        requirement: "WL-26",
        title: "Downlink stream frames at UP 5",
        purpose: "Checks the user priority (TID) of the stream frames the access point sends \
            to stations: 5 is recommended.",
        applies_to: "access points",
        applies: access_points,
        run: data::downlink_priority,
    },
    AirCheckInfo {
        id: "WL-27.1",
        requirement: "WL-27",
        title: "Uplink stream frames at their PCP",
        purpose: "Checks that the user priority (TID) of the station's stream frames equals \
            their PCP, from their 802.1Q tag or the priority of their MSRP Talker Advertise.",
        applies_to: "stations",
        applies: stations,
        run: data::uplink_priority,
    },
    AirCheckInfo {
        id: "WL-28.1",
        requirement: "WL-28",
        title: "Wired egress PCP of the SR class",
        purpose: "Follows the stream frames stations send onto the access point's wired port \
            and checks that they leave with the PCP of their SR class, the priority of their \
            Talker Advertise, whatever UP they crossed the air at.",
        applies_to: "access points",
        applies: access_points,
        run: wired::wired_priority,
    },
    AirCheckInfo {
        id: "WL-11.1",
        requirement: "WL-11",
        title: "Station stays in active mode",
        purpose: "Checks that the station sets the Power Management bit in none of its frames \
            while it ranges or streams. The other parts of the requirement, a new time source \
            on a new BSSID or a TSF going backward, and no media until locked, do not show on \
            the air.",
        applies_to: "stations",
        applies: stations,
        run: data::active_mode,
    },
    AirCheckInfo {
        id: "WL-19.1",
        requirement: "WL-19",
        title: "ADP and AECP forwarded unchanged",
        purpose: "Checks that ADP stays group addressed and AECP individually addressed on the \
            air, and, with the wired capture, that the ADP and AECP frames crossing the access \
            point in either direction arrive unchanged and none goes missing.",
        applies_to: "access points",
        applies: access_points,
        run: wired::control_unchanged,
    },
    AirCheckInfo {
        id: "WL-21.1",
        requirement: "WL-21",
        title: "ACMP copied to the entity's station",
        purpose: "Learns which station runs each entity from its ADP advertisements, and checks \
            that each ACMP frame the access point sends group addressed toward an entity on a \
            station also goes, within 100 ms, individually addressed to that station.",
        applies_to: "access points",
        applies: access_points,
        run: data::acmp_copies,
    },
    AirCheckInfo {
        id: "WL-22.1",
        requirement: "WL-22",
        title: "Repeated ACMP command answered once",
        purpose: "Finds ACMP commands the station received twice, group addressed and as an \
            individually addressed copy, and checks that it answered each only once.",
        applies_to: "stations",
        applies: stations,
        run: data::answered_once,
    },
    AirCheckInfo {
        id: "WL-23.1",
        requirement: "WL-23",
        title: "Station listener asks for Class B",
        purpose: "Checks that every CONNECT_TX command the station sends sets CLASS_B.",
        applies_to: "stations that are listeners",
        applies: station_listeners,
        run: data::class_b_requested,
    },
    AirCheckInfo {
        id: "WL-25.1",
        requirement: "WL-25",
        title: "One stream frame per MSDU",
        purpose: "Checks that each MSDU carrying a stream frame holds exactly one AVTPDU, \
            whatever A-MSDU or A-MPDU aggregation carries it; several are another \
            encapsulation, allowed only toward a peer that has indicated support for it.",
        applies_to: "access points and stations",
        applies: wireless_devices,
        run: data::one_frame_per_msdu,
    },
    AirCheckInfo {
        id: "WL-13.1",
        requirement: "WL-13",
        title: "Downlink streams to Ready stations",
        purpose: "Learns from the MSRP Listener Ready declarations that stations send on the \
            wireless port which station listens to which stream, and checks that the access \
            point sends each such stream to a Ready station individually addressed, and not \
            to a group once the station is Ready.",
        applies_to: "access points",
        applies: access_points,
        run: data::listener_mapping,
    },
    AirCheckInfo {
        id: "WL-20.1",
        requirement: "WL-20",
        title: "Long LeaveAll on the wireless port",
        purpose: "For an access point that uses the longer leavealltimer the profile allows, \
            checks that its LeaveAll messages on the air come 30 s to 90 s apart (the timer \
            runs up to 1.5 times its value). Whether it sends none while no station is \
            associated, which it may, is not judged.",
        applies_to: "access points that claim long_leaveall",
        applies: access_points_with_long_leaveall,
        run: data::long_leaveall,
    },
    AirCheckInfo {
        id: "WL-35.1",
        requirement: "WL-35",
        title: "Interval request changes one station",
        purpose: "After a station's Signaling asks for another message interval, checks that \
            the beacon element keeps refreshing as before, and that the access point's other \
            stations keep getting Announce and Signaling as often as before.",
        applies_to: "access points serving Mode B",
        applies: access_points_in_mode_b,
        run: time::interval_request_kept,
    },
    AirCheckInfo {
        id: "WL-36.1",
        requirement: "WL-36",
        title: "First FTM session at a random phase",
        purpose: "After each Association or Reassociation Response, finds the station's first \
            initial FTM Request, and warns if each starts at the same point of the sync \
            interval, within 5 ms. Needs at least three associations: have the station \
            re-associate while capturing.",
        applies_to: "stations in Mode A over FTM",
        applies: stations_in_mode_a_ftm,
        run: time::first_session_phase,
    },
    AirCheckInfo {
        id: "WL-37.1",
        requirement: "WL-37",
        title: "Both burst sizings granted",
        purpose: "Reads the stations' initial FTM Requests and the access point's answers, and \
            checks that it grants both the burst parameters for log -5 and IEEE 802.1AS-2020 \
            §12.6's for a station's own interval, refusing neither with Incapable.",
        applies_to: "access points serving Mode A over FTM",
        applies: access_points_in_mode_a_ftm,
        run: time::both_grants,
    },
    AirCheckInfo {
        id: "WL-38.1",
        requirement: "WL-38",
        title: "gPTP time sampled before the TSF",
        purpose: "Fits a line through the beacon element's offset between its two times, and \
            warns if the residuals spread above their median rather than below, as when the \
            TSF is sampled first.",
        applies_to: "access points serving Mode B",
        applies: access_points_in_mode_b,
        run: time::sampling_order,
    },
    AirCheckInfo {
        id: "WL-44.1",
        requirement: "WL-44",
        title: "Unserved listeners counted",
        purpose: "Finds the stations that declare Listener Ready for a stream on the wired \
            port and get none of it on the air, and warns if listeners_unserved, in the access \
            point's GET_WIRELESS_STATUS responses on the wired port, never counts as many.",
        applies_to: "access points",
        applies: access_points,
        run: wired::unserved_counted,
    },
    AirCheckInfo {
        id: "WL-47.1",
        requirement: "WL-47",
        title: "Unicast copy to listener stations",
        purpose: "Finds the other stations of the BSS that declare Listener Ready for the \
            station's stream, and checks that the station sends each a copy addressed to it.",
        applies_to: "stations that are talkers",
        applies: station_talkers,
        run: data::bss_listener_copies,
    },
    AirCheckInfo {
        id: "WL-49.1",
        requirement: "WL-49",
        title: "Talker Failed codes toward stations",
        purpose: "For the streams advertised on the access point's wired port, checks the \
            failure code of each Talker Failed it declares toward its stations: 3 for a Class \
            A stream while it does not admit Class A, else 1.",
        applies_to: "access points",
        applies: access_points,
        run: wired::failure_codes,
    },
    AirCheckInfo {
        id: "WL-54.2",
        requirement: "WL-54",
        title: "Admission rerun on a CLASS_A change",
        purpose: "Finds changes of CLASS_A_ALLOWED in the access point's responses on the \
            wired port, and checks that within 2 s its Class A declarations toward its \
            stations change between Talker Failed and Talker Advertise.",
        applies_to: "access points",
        applies: access_points,
        run: wired::admission_rerun,
    },
];

/// Every check on a capture, for the DUT the PICS describes, in the order
/// of [`AIR_CHECKS`]. A check the PICS rules out is NOT APPLICABLE, with
/// the reason.
pub fn analyze(capture: &Capture, pics: &Pics) -> Vec<AirCheck> {
    analyze_with_wired(capture, None, pics)
}

/// Every check on a capture and, when given, a capture of the access
/// point's wired port taken at the same time, in the order of
/// [`AIR_CHECKS`].
pub fn analyze_with_wired(
    capture: &Capture,
    wired: Option<&WiredCapture>,
    pics: &Pics,
) -> Vec<AirCheck> {
    let mut air = Air::new(capture, pics);
    air.wired = wired;
    AIR_CHECKS
        .iter()
        .map(|info| AirCheck {
            id: info.id,
            requirement: info.requirement,
            title: info.title,
            outcome: match (info.applies)(pics) {
                Some(reason) => Outcome::new(Verdict::NotApplicable, reason, Vec::new()),
                None => air.run(info.run),
            },
        })
        .collect()
}

fn access_points(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::AccessPoint)).then_some("the DUT is not an access point")
}

fn stations(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::Station)).then_some("the DUT is not a station")
}

fn wireless_devices(pics: &Pics) -> Option<&'static str> {
    (!pics.has_role(Role::AccessPoint) && !pics.has_role(Role::Station))
        .then_some("the DUT is neither an access point nor a station")
}

fn access_points_in_mode_b(pics: &Pics) -> Option<&'static str> {
    access_points(pics)
        .or((pics.wireless.mode != WirelessMode::ModeB).then_some("the DUT does not serve Mode B"))
}

fn access_points_in_mode_a(pics: &Pics) -> Option<&'static str> {
    access_points(pics)
        .or((!pics.wireless.mode.is_mode_a()).then_some("the DUT does not serve Mode A"))
}

fn stations_in_mode_a_ftm(pics: &Pics) -> Option<&'static str> {
    stations(pics).or((pics.wireless.mode != WirelessMode::ModeAFtm)
        .then_some("the DUT does not use Mode A over FTM"))
}

fn access_points_in_mode_a_ftm(pics: &Pics) -> Option<&'static str> {
    access_points(pics).or((pics.wireless.mode != WirelessMode::ModeAFtm)
        .then_some("the DUT does not serve Mode A over FTM"))
}

fn access_points_with_bssid_carrier(pics: &Pics) -> Option<&'static str> {
    access_points(pics).or((!pics.wireless.bssid_carrier)
        .then_some("the DUT does not take frames to its BSSID as carrier frames (bssid_carrier)"))
}

fn station_talkers(pics: &Pics) -> Option<&'static str> {
    stations(pics).or((!pics.has_role(Role::Talker)).then_some("the DUT is not a talker"))
}

fn station_listeners(pics: &Pics) -> Option<&'static str> {
    stations(pics).or((!pics.has_role(Role::Listener)).then_some("the DUT is not a listener"))
}

fn access_points_with_long_leaveall(pics: &Pics) -> Option<&'static str> {
    access_points(pics).or((!pics.wireless.long_leaveall)
        .then_some("the DUT does not claim the longer leavealltimer (long_leaveall)"))
}

/// An MSDU of the DUT's BSS and the frame that carried it.
#[derive(Debug, Clone)]
pub struct AirMsdu<'a> {
    pub frame: &'a AirFrame,
    pub msdu: Msdu,
    /// From the access point to a station or a group; else from a station
    /// to the access point.
    pub downlink: bool,
}

impl AirMsdu<'_> {
    /// The station on the air: the receiver downlink, the transmitter
    /// uplink; a group address downlink when the frame went to a group.
    pub fn station(&self) -> Option<MacAddress> {
        if self.downlink {
            Some(self.frame.receiver())
        } else {
            self.frame.transmitter()
        }
    }
}

/// A capture as the checks see it: the DUT's BSS, its stations, and the
/// MSDUs that crossed it.
pub struct Air<'a> {
    pub capture: &'a Capture,
    pub pics: &'a Pics,
    /// The BSS the checks are about, once known.
    pub bssid: Option<MacAddress>,
    /// The DUT, when it is a station.
    pub station: Option<MacAddress>,
    /// The stations seen exchanging data with the access point, protected
    /// or not.
    pub stations: BTreeSet<MacAddress>,
    /// The unprotected MSDUs between the access point and its stations.
    pub msdus: Vec<AirMsdu<'a>>,
    /// Data frames of the BSS whose body is protected.
    pub protected_frames: usize,
    /// Why the DUT could not be found in the capture, if it could not.
    pub unknown: Option<String>,
    /// The capture of the access point's wired port, if given.
    pub wired: Option<&'a WiredCapture>,
}

/// A MAC address written as six hexadecimal octets, split by `:` or `-`.
pub fn parse_mac(text: &str) -> Option<MacAddress> {
    let mut mac = [0; 6];
    let mut parts = text.trim().split([':', '-']);
    for octet in &mut mac {
        *octet = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(MacAddress(mac))
}

/// Whether an address is a group address.
pub fn is_group(mac: MacAddress) -> bool {
    mac.0[0] & 0x01 != 0
}

/// Whether an address is locally administered: its U/L bit is set.
pub fn is_local(mac: MacAddress) -> bool {
    mac.0[0] & 0x02 != 0
}

/// The BSSID with its U/L bit set: a station talker's carrier address.
pub fn carrier(bssid: MacAddress) -> MacAddress {
    let mut mac = bssid;
    mac.0[0] |= 0x02;
    mac
}

impl<'a> Air<'a> {
    /// The DUT's BSS and stations in `capture`, as the PICS names them or
    /// as the frames show.
    pub fn new(capture: &'a Capture, pics: &'a Pics) -> Self {
        let named = parse_mac(&pics.wireless.mac);
        let mut air = Self {
            capture,
            pics,
            bssid: None,
            station: None,
            stations: BTreeSet::new(),
            msdus: Vec::new(),
            protected_frames: 0,
            unknown: None,
            wired: None,
        };
        if pics.has_role(Role::Station) {
            air.find_station(named);
        } else {
            air.find_access_point(named);
        }
        if let Some(bssid) = air.bssid {
            air.read_bss(bssid);
        }
        air
    }

    /// The BSSID the PICS names, or the one beaconing BSS, or the one of
    /// several that carries data.
    fn find_access_point(&mut self, named: Option<MacAddress>) {
        if named.is_some() {
            self.bssid = named;
            return;
        }
        let mut beaconing: Vec<(MacAddress, usize)> = Vec::new();
        for frame in &self.capture.frames {
            if frame.is_beacon_or_probe_response()
                && let Some(bssid) = frame.bssid()
                && !beaconing.iter().any(|(known, _)| *known == bssid)
            {
                let data = self
                    .capture
                    .frames
                    .iter()
                    .filter(|other| other.is_data() && other.bssid() == Some(bssid))
                    .count();
                beaconing.push((bssid, data));
            }
        }
        match beaconing.as_slice() {
            [] => self.unknown = Some("the capture holds no Beacon or Probe Response".into()),
            [(bssid, _)] => self.bssid = Some(*bssid),
            several => {
                let with_data: Vec<_> = several.iter().filter(|(_, count)| *count > 0).collect();
                if let [(bssid, _)] = with_data.as_slice() {
                    self.bssid = Some(*bssid);
                } else {
                    self.unknown = Some(format!(
                        "{} BSSs beacon in the capture; give the DUT's BSSID as `mac` in [wireless]",
                        several.len()
                    ));
                }
            }
        }
    }

    /// The station the PICS names, or the one station sending data, and
    /// the BSS it sends to most.
    fn find_station(&mut self, named: Option<MacAddress>) {
        let mut senders: Vec<(MacAddress, MacAddress, usize)> = Vec::new();
        for frame in &self.capture.frames {
            if !(frame.is_data() && frame.header.to_ds && !frame.header.from_ds) {
                continue;
            }
            let Some(source) = frame.transmitter() else {
                continue;
            };
            let bssid = frame.receiver();
            match senders
                .iter_mut()
                .find(|(known, known_bssid, _)| *known == source && *known_bssid == bssid)
            {
                Some(entry) => entry.2 += 1,
                None => senders.push((source, bssid, 1)),
            }
        }
        let distinct: BTreeSet<MacAddress> = senders.iter().map(|(source, ..)| *source).collect();
        let station = named.or_else(|| {
            (distinct.len() == 1)
                .then(|| distinct.first().copied())
                .flatten()
        });
        let Some(station) = station else {
            self.unknown = Some(if senders.is_empty() {
                "no station sends data in the capture".into()
            } else {
                "several stations send data in the capture; give the DUT's MAC address as `mac` in [wireless]".into()
            });
            return;
        };
        self.station = Some(station);
        self.bssid = senders
            .iter()
            .filter(|(sender, _, _)| *sender == station)
            .max_by_key(|(_, _, count)| *count)
            .map(|(_, bssid, _)| *bssid);
        if self.bssid.is_none() {
            self.unknown = Some(format!(
                "the station {station} sends no data in the capture"
            ));
        }
    }

    /// The stations and MSDUs of the BSS.
    fn read_bss(&mut self, bssid: MacAddress) {
        for frame in &self.capture.frames {
            if !frame.is_data() {
                continue;
            }
            let header = &frame.header;
            let downlink = !header.to_ds && header.from_ds && frame.transmitter() == Some(bssid);
            let uplink = header.to_ds && !header.from_ds && frame.receiver() == bssid;
            if uplink && let Some(station) = frame.transmitter() {
                self.stations.insert(station);
            }
            if downlink && !is_group(frame.receiver()) {
                self.stations.insert(frame.receiver());
            }
            if !(downlink || uplink) {
                continue;
            }
            if header.protected {
                self.protected_frames += 1;
                continue;
            }
            for msdu in frame.msdus() {
                self.msdus.push(AirMsdu {
                    frame,
                    msdu,
                    downlink,
                });
            }
        }
    }

    /// Runs a check, or says why none can run on this capture.
    fn run(&self, check: fn(&Air) -> Outcome) -> Outcome {
        match &self.unknown {
            Some(reason) => Outcome::inconclusive(
                format!("the DUT cannot be found in the capture: {reason}"),
                Vec::new(),
            ),
            None => check(self),
        }
    }

    /// The frames of the capture.
    pub fn frames(&self) -> &'a [AirFrame] {
        &self.capture.frames
    }

    /// The MSDUs the DUT sent: downlink for an access point, the
    /// station's own uplink for a station.
    pub fn sent_by_dut(&self) -> impl Iterator<Item = &AirMsdu<'a>> {
        self.msdus.iter().filter(move |item| match self.station {
            Some(station) => !item.downlink && item.frame.transmitter() == Some(station),
            None => item.downlink,
        })
    }

    /// The outcome of a data check that saw nothing to judge: every data
    /// frame protected, or none of the kind it needs.
    pub fn nothing_seen(&self, what: &str) -> Outcome {
        if self.msdus.is_empty() && self.protected_frames > 0 {
            return Outcome::inconclusive(
                format!(
                    "all {} data frames of the BSS are protected, so {what} cannot be seen: capture an open BSS",
                    self.protected_frames
                ),
                Vec::new(),
            );
        }
        Outcome::inconclusive(format!("the capture holds no {what}"), Vec::new())
    }
}

/// How many evidence entries a check keeps.
pub const MOST_EVIDENCE: usize = 12;

/// One thing seen in a frame, with its number and capture time.
pub fn seen(frame: &AirFrame, text: impl AsRef<str>) -> Evidence {
    Evidence {
        time: frame.time,
        note: format!("frame {}: {}", frame.number, text.as_ref()),
    }
}

/// Adds an entry unless the evidence is already full.
pub fn push_evidence(evidence: &mut Vec<Evidence>, entry: Evidence) {
    if evidence.len() < MOST_EVIDENCE {
        evidence.push(entry);
    }
}

/// A WARN outcome.
pub fn warn(summary: impl Into<String>, evidence: Vec<Evidence>) -> Outcome {
    Outcome::new(Verdict::Warn, summary, evidence)
}

/// `time` in milliseconds, for messages.
pub fn milliseconds(time: Nanos) -> f64 {
    crate::milliseconds(time)
}

/// The least-squares line through `points`: its slope and intercept, or
/// none for fewer than two distinct x values.
pub fn fit_line(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    if points.len() < 2 {
        return None;
    }
    let count = points.len() as f64;
    let mean_x = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let mean_y = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let mut covariance = 0.0;
    let mut variance = 0.0;
    for (x, y) in points {
        covariance += (x - mean_x) * (y - mean_y);
        variance += (x - mean_x) * (x - mean_x);
    }
    if variance == 0.0 {
        return None;
    }
    let slope = covariance / variance;
    Some((slope, mean_y - slope * mean_x))
}

/// The residuals of `points` from the least-squares line through them.
pub fn residuals(points: &[(f64, f64)]) -> Option<Vec<f64>> {
    let (slope, intercept) = fit_line(points)?;
    Some(
        points
            .iter()
            .map(|(x, y)| y - (slope * x + intercept))
            .collect(),
    )
}

/// Helpers that build synthetic captures for the checks' tests.
#[cfg(test)]
pub(crate) mod testing {
    use crate::pics::{Pics, Role, WirelessMode};
    use crate::verdict::Verdict;
    use crate::wireless_capture::{
        LINKTYPE_ETHERNET, build, read_capture, read_wired_capture, write_pcap, write_pcap_of,
    };
    use crate::{MILLISECOND, MacAddress, Nanos, SECOND};

    use super::{AirCheck, analyze_with_wired};

    pub const BSSID: MacAddress = MacAddress([0x30, 0xed, 0xa0, 0x11, 0x22, 0x33]);
    pub const STATION: MacAddress = MacAddress([0xfc, 0x01, 0x2c, 0xfd, 0x80, 0x00]);
    pub const OTHER_STATION: MacAddress = MacAddress([0xfc, 0x01, 0x2c, 0xfd, 0x80, 0x01]);
    /// A device on the access point's wired side.
    pub const WIRED: MacAddress = MacAddress([0x00, 0x1b, 0x21, 0x00, 0x00, 0x07]);
    /// When the synthetic captures start.
    pub const START: Nanos = 1_700_000_000 * SECOND;

    /// Frames of a synthetic capture, each with its capture time.
    #[derive(Default, Clone)]
    pub struct Builder {
        pub frames: Vec<(Nanos, Vec<u8>)>,
        /// Ethernet frames of the access point's wired port, if any.
        pub wired: Vec<(Nanos, Vec<u8>)>,
    }

    impl Builder {
        /// Adds a frame `at` after the start.
        pub fn add(&mut self, at: Nanos, frame: Vec<u8>) {
            self.frames.push((START + at, build::on_air(&frame)));
        }

        /// Adds an Ethernet frame of the wired capture `at` after the
        /// start.
        pub fn add_wired(&mut self, at: Nanos, frame: Vec<u8>) {
            self.wired.push((START + at, frame));
        }

        /// The checks' verdicts on the capture, for `pics`.
        pub fn analyze(&self, pics: &Pics) -> Vec<AirCheck> {
            let mut frames = self.frames.clone();
            frames.sort_by_key(|(time, _)| *time);
            let capture = read_capture(&write_pcap(&frames)).expect("a capture");
            let mut wired = self.wired.clone();
            wired.sort_by_key(|(time, _)| *time);
            let wired = (!wired.is_empty()).then(|| {
                read_wired_capture(&write_pcap_of(LINKTYPE_ETHERNET, &wired))
                    .expect("a wired capture")
            });
            analyze_with_wired(&capture, wired.as_ref(), pics)
        }

        /// The verdict and summary of one check.
        pub fn verdict(&self, pics: &Pics, id: &str) -> (Verdict, String) {
            let checks = self.analyze(pics);
            let check = checks
                .iter()
                .find(|check| check.id == id)
                .expect("the check");
            (check.outcome.verdict, check.outcome.summary.clone())
        }
    }

    /// An access point's PICS in `mode`.
    pub fn access_point(mode: WirelessMode) -> Pics {
        let mut pics = Pics::default();
        pics.roles.insert(Role::AccessPoint);
        pics.wireless.mode = mode;
        pics
    }

    /// A station's PICS in `mode`, named by its MAC address.
    pub fn station(mode: WirelessMode) -> Pics {
        let mut pics = Pics::default();
        pics.roles.insert(Role::Station);
        pics.wireless.mode = mode;
        pics.wireless.mac = "fc:01:2c:fd:80:00".into();
        pics
    }

    /// Milliseconds as Nanos.
    pub fn ms(count: i128) -> Nanos {
        count * MILLISECOND
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::wireless_capture::build;

    #[test]
    fn reads_mac_addresses() {
        assert_eq!(parse_mac("30:ed:a0:11:22:33"), Some(BSSID));
        assert_eq!(parse_mac("30-ED-A0-11-22-33"), Some(BSSID));
        assert_eq!(parse_mac("30:ed:a0:11:22"), None);
        assert_eq!(parse_mac("30:ed:a0:11:22:33:44"), None);
        assert_eq!(parse_mac(""), None);
        assert_eq!(carrier(BSSID).0[0], 0x32);
        assert!(is_local(carrier(BSSID)) && !is_local(BSSID));
    }

    #[test]
    fn fits_a_line() {
        let points = [(0.0, 1.0), (1.0, 3.0), (2.0, 5.0)];
        let (slope, intercept) = fit_line(&points).unwrap();
        assert!((slope - 2.0).abs() < 1e-12 && (intercept - 1.0).abs() < 1e-12);
        assert!(
            residuals(&points)
                .unwrap()
                .iter()
                .all(|residual| residual.abs() < 1e-12)
        );
        assert_eq!(fit_line(&[(1.0, 1.0), (1.0, 2.0)]), None);
    }

    #[test]
    fn every_check_answers_and_ids_are_unique() {
        let mut ids = BTreeSet::new();
        for info in AIR_CHECKS {
            assert!(ids.insert(info.id), "{} twice", info.id);
            assert!(info.id.starts_with(&format!("{}.", info.requirement)));
            assert!(info.title.len() < 42, "{}", info.title);
        }
        let mut capture = Builder::default();
        capture.add(0, build::beacon(BSSID, 1, 1, &[]));
        let pics = access_point(WirelessMode::ModeB);
        let checks = capture.analyze(&pics);
        assert_eq!(checks.len(), AIR_CHECKS.len());
        let stations_only = checks.iter().find(|check| check.id == "WL-23.1").unwrap();
        assert_eq!(stations_only.outcome.verdict, Verdict::NotApplicable);
    }

    #[test]
    fn a_capture_without_the_dut_is_inconclusive() {
        let pics = access_point(WirelessMode::ModeB);
        let checks = Builder::default().analyze(&pics);
        let check = checks.iter().find(|check| check.id == "WL-06.1").unwrap();
        assert_eq!(check.outcome.verdict, Verdict::Inconclusive);
        assert!(check.outcome.summary.contains("no Beacon"));
    }
}
