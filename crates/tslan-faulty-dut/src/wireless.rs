//! A simulated AVB Wireless access point or station, as the tester sees it
//! from its wired port: the endpoint of [`FaultyDut`] for gPTP and the
//! ATDECC entity on that port (AVB_INTERFACE 0), and a wireless port,
//! AVB_INTERFACE 1, that the entity reports on with GET_WIRELESS_STATUS,
//! takes SET_WIRELESS_CONFIG for, and answers GET_AVB_INFO for (AVB
//! Wireless Profile §5). The air itself is not simulated: the wireless
//! port's state is fixed, but for CLASS_A_ALLOWED, which a controller sets.
//!
//! The access point stands for one with two stations associated and one
//! Class B stream, 4000 frames a second, sent on to its listener stations.
//! With a frame budget of 9750 (13000 frames a second) it serves both; with
//! 6000 (8000 frames a second) it serves one and counts the other as
//! unserved. The station stands for one in Mode A over FTM, granted the
//! interim burst of eight frames (so its asCapable is FALSE), or in Mode B.

use ::atdecc::aem::AvbInfoFlags;
use ::atdecc::wireless::{
    AsCapableReason, Band, Station, StationFlags, TimeMode, WIRELESS_PROTOCOL_ID,
    WirelessCommandType, WirelessConfigFlags, WirelessFlags, WirelessMessage, WirelessStatus,
};
use ::atdecc::{
    AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, ClockIdentity, DescriptorType,
    EntityId, MacAddress as AtdeccMac, VendorUniquePdu,
};
use tslan_cert_engine::pics::{Pics, ProfileClaim, Role, SrClass, WirelessMode, WirelessPics};
use tslan_cert_engine::sim::{Emission, SimDevice};
use tslan_cert_engine::{Frame, MICROSECOND, MacAddress, Nanos, PortIndex, SECOND};

use crate::{AVTP_ETHERTYPE, Fault, FaultKind, FaultyDut, subtype};

/// The AVB_INTERFACE of the wired port, cabled to the tester.
const WIRED_INTERFACE: u16 = 0;
/// The AVB_INTERFACE of the wireless port.
const WIRELESS_INTERFACE: u16 = 1;

/// How long the DUT takes to answer an ATDECC message.
const TURNAROUND: Nanos = 300 * MICROSECOND;

/// The access point's BSSID, universally administered, from the range
/// RFC 7042 sets aside for documentation.
const BSSID: [u8; 6] = [0x00, 0x00, 0x5e, 0x00, 0x53, 0xa1];
/// The stations associated with the access point.
const STATIONS: [[u8; 6]; 2] = [
    [0x00, 0x00, 0x5e, 0x00, 0x53, 0x51],
    [0x00, 0x00, 0x5e, 0x00, 0x53, 0x52],
];
/// The clock of the access point's wireless port, from its BSSID.
const AP_CLOCK: u64 = 0x0000_5eff_fe00_53a1;
const AP_PORT: u16 = 2;

/// Frames a second of the one Class B stream, and how many listener
/// stations declare Ready for it.
const STREAM_FRAMES: u32 = 4000;
const READY_STATIONS: u32 = 2;

/// The individually addressed frames a second the access point delivers,
/// and so its frame budget, 75% of them (§4), with and without the rate
/// Class A needs.
const RATE_FOR_CLASS_A: u32 = 13_000;
const RATE_WITHOUT_CLASS_A: u32 = 8_000;

/// An AVB Wireless requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WirelessFault {
    /// Answers GET_WIRELESS_STATUS with NOT_IMPLEMENTED.
    StatusNotImplemented,
    /// An access point that reports a station's RTT, servo error and FTM
    /// grant.
    ApReportsStationFields,
    /// Sends no unsolicited GET_WIRELESS_STATUS response on a change.
    NoUnsolicitedStatus,
    /// Starts with CLASS_A_ALLOWED set.
    ClassAAllowedByDefault,
    /// Takes CLASS_A_ALLOWED though it delivers under 12000 frames a
    /// second.
    ClassAAllowedBelow12000,
    /// Commits more frames a second than its frame budget.
    OverBudget,
    /// A Mode B station that reports its wireless port asCapable.
    ModeBAsCapable,
    /// A Mode A station granted bursts of eight frames that reports
    /// asCapable TRUE.
    InterimBurstAsCapable,
    /// A Mode A station on an interim burst that does not report the
    /// grant.
    InterimBurstUnreported,
}

impl WirelessFault {
    /// Every wireless fault.
    pub const ALL: &[Self] = &[
        Self::StatusNotImplemented,
        Self::ApReportsStationFields,
        Self::NoUnsolicitedStatus,
        Self::ClassAAllowedByDefault,
        Self::ClassAAllowedBelow12000,
        Self::OverBudget,
        Self::ModeBAsCapable,
        Self::InterimBurstAsCapable,
        Self::InterimBurstUnreported,
    ];
}

impl FaultKind for WirelessFault {
    fn name(&self) -> &'static str {
        match self {
            Self::StatusNotImplemented => "wireless-status-not-implemented",
            Self::ApReportsStationFields => "ap-reports-station-fields",
            Self::NoUnsolicitedStatus => "no-unsolicited-wireless-status",
            Self::ClassAAllowedByDefault => "class-a-allowed-by-default",
            Self::ClassAAllowedBelow12000 => "class-a-allowed-below-12000",
            Self::OverBudget => "over-frame-budget",
            Self::ModeBAsCapable => "mode-b-as-capable",
            Self::InterimBurstAsCapable => "interim-burst-as-capable",
            Self::InterimBurstUnreported => "interim-burst-unreported",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::StatusNotImplemented
            | Self::ApReportsStationFields
            | Self::NoUnsolicitedStatus => "WL-34",
            Self::ClassAAllowedByDefault | Self::ClassAAllowedBelow12000 => "WL-31",
            Self::OverBudget => "WL-29",
            Self::ModeBAsCapable => "WL-08",
            Self::InterimBurstAsCapable | Self::InterimBurstUnreported => "WL-04",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::StatusNotImplemented => "answers GET_WIRELESS_STATUS with NOT_IMPLEMENTED",
            Self::ApReportsStationFields => {
                "an access point that reports an RTT, a servo error and an FTM grant of its own"
            }
            Self::NoUnsolicitedStatus => {
                "sends no unsolicited GET_WIRELESS_STATUS response when its status changes"
            }
            Self::ClassAAllowedByDefault => "starts with CLASS_A_ALLOWED set",
            Self::ClassAAllowedBelow12000 => {
                "takes CLASS_A_ALLOWED though it delivers 8000 frames a second"
            }
            Self::OverBudget => "commits 8000 frames a second on a frame budget of 6000",
            Self::ModeBAsCapable => "a Mode B station that reports its Wi-Fi port asCapable",
            Self::InterimBurstAsCapable => {
                "a station granted bursts of eight FTM frames that reports asCapable TRUE"
            }
            Self::InterimBurstUnreported => {
                "a station on an interim FTM burst that does not report the grant"
            }
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::StatusNotImplemented | Self::ModeBAsCapable => station_pics(WirelessMode::ModeB),
            Self::InterimBurstAsCapable | Self::InterimBurstUnreported => {
                station_pics(WirelessMode::ModeAFtm)
            }
            Self::NoUnsolicitedStatus | Self::ClassAAllowedByDefault => access_point_pics(true),
            Self::ApReportsStationFields | Self::ClassAAllowedBelow12000 | Self::OverBudget => {
                access_point_pics(false)
            }
        }
    }
}

/// The wireless fault among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<WirelessFault> {
    match fault {
        Some(Fault::Wireless(fault)) => Some(fault),
        _ => None,
    }
}

/// The profiles an AVB Wireless device claims.
fn profiles() -> Vec<ProfileClaim> {
    vec![
        ProfileClaim {
            key: "avb_core".to_owned(),
            version: "0.9-draft".to_owned(),
        },
        ProfileClaim {
            key: "avb_wireless".to_owned(),
            version: "1.1-draft".to_owned(),
        },
    ]
}

/// An access point with an ATDECC entity, serving Mode B where it can
/// carry Class A, and Mode A over FTM where it cannot.
fn access_point_pics(class_a: bool) -> Pics {
    let mode = if class_a {
        WirelessMode::ModeB
    } else {
        WirelessMode::ModeAFtm
    };
    Pics {
        profiles: profiles(),
        roles: [Role::AccessPoint].into(),
        sr_classes: [SrClass::A, SrClass::B].into(),
        wireless: WirelessPics {
            mode,
            ap_entity: true,
            class_a,
            ..WirelessPics::default()
        },
        ..Pics::default()
    }
}

/// A station in `mode`. The Mode B one names its wireless interface in
/// its PICS; for the Mode A one the tester looks for it.
fn station_pics(mode: WirelessMode) -> Pics {
    let interface = (mode == WirelessMode::ModeB).then_some(WIRELESS_INTERFACE);
    Pics {
        profiles: profiles(),
        roles: [Role::Station].into(),
        sr_classes: [SrClass::B].into(),
        wireless: WirelessPics {
            mode,
            interface,
            ..WirelessPics::default()
        },
        ..Pics::default()
    }
}

/// The kinds of simulated DUT the AVB Wireless tests run on: an access
/// point that can carry Class A and one that cannot, and a station in
/// each mode.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![
        access_point_pics(true),
        access_point_pics(false),
        station_pics(WirelessMode::ModeAFtm),
        station_pics(WirelessMode::ModeB),
    ]
}

/// The simulated DUT for a PICS whose roles are an access point's or a
/// station's, or `None` for any other.
pub(crate) fn device(
    pics: &Pics,
    fault: Option<Fault>,
    software_time: bool,
) -> Option<Box<dyn SimDevice>> {
    let access_point = pics.has_role(Role::AccessPoint);
    if !access_point && !pics.has_role(Role::Station) {
        return None;
    }
    Some(Box::new(WirelessDut::new(
        pics,
        fault,
        software_time,
        access_point,
    )))
}

/// The simulated access point or station.
pub struct WirelessDut {
    /// The wired port's gPTP and the ATDECC entity.
    inner: FaultyDut,
    access_point: bool,
    mode: WirelessMode,
    fault: Option<WirelessFault>,
    class_a_allowed: bool,
    /// Controllers registered for unsolicited notifications, and their
    /// MAC addresses.
    registered: Vec<(EntityId, MacAddress)>,
    unsolicited_sequence: u16,
    /// When the device started, for its association age.
    started: Option<Nanos>,
}

impl WirelessDut {
    fn new(pics: &Pics, fault: Option<Fault>, software_time: bool, access_point: bool) -> Self {
        let fault_here = self::fault(fault);
        Self {
            inner: FaultyDut::for_pics(pics, fault, software_time),
            access_point,
            mode: pics.wireless.mode,
            fault: fault_here,
            class_a_allowed: fault_here == Some(WirelessFault::ClassAAllowedByDefault),
            registered: Vec::new(),
            unsolicited_sequence: 0,
            started: None,
        }
    }

    /// The individually addressed frames a second it delivers.
    fn deliverable_rate(&self) -> u32 {
        if self.inner.pics().wireless.class_a {
            RATE_FOR_CLASS_A
        } else {
            RATE_WITHOUT_CLASS_A
        }
    }

    /// Its frame budget, 75% of what it delivers (§4).
    fn frame_budget(&self) -> u32 {
        self.deliverable_rate() / 4 * 3
    }

    /// The listener stations it serves, each one's copy within the budget.
    fn served_stations(&self) -> u32 {
        if self.fault == Some(WirelessFault::OverBudget) {
            return READY_STATIONS;
        }
        (self.frame_budget() / STREAM_FRAMES).min(READY_STATIONS)
    }

    /// Whether a controller may set CLASS_A_ALLOWED on it.
    fn takes_class_a(&self) -> bool {
        self.access_point
            && (self.deliverable_rate() >= 12_000
                || self.fault == Some(WirelessFault::ClassAAllowedBelow12000))
    }

    /// The FTM burst a Mode A station was granted, as GET_WIRELESS_STATUS
    /// reports it: frames, burst duration and min delta. One burst of
    /// eight frames in 8 ms, 2 ms apart.
    fn ftm_grant(&self) -> (u8, u8, u8) {
        if self.fault == Some(WirelessFault::InterimBurstUnreported) {
            (0xff, 0xff, 0xff)
        } else {
            (8, 7, 20)
        }
    }

    /// Whether its wireless port is asCapable, as it reports it.
    fn wireless_as_capable(&self) -> bool {
        matches!(
            self.fault,
            Some(WirelessFault::ModeBAsCapable | WirelessFault::InterimBurstAsCapable)
        )
    }

    fn station_status(&self, age: u32) -> WirelessStatus {
        let mut status = blank_status();
        status.flags = WirelessFlags::LOCKED | WirelessFlags::SERVO_ERROR_VALID;
        status.band = Band::GHZ_5;
        status.channel = 36;
        status.channel_width = 80;
        status.phy_generation = 6;
        status.rssi = -52;
        status.phy_rate = 600;
        status.listeners_unserved = 0;
        status.servo_error = -380;
        status.association_age = age;
        status.time_age = 120;
        status.bssid = AtdeccMac(BSSID);
        match self.mode {
            WirelessMode::ModeB => {
                status.time_mode = TimeMode::MODE_B;
                status.flags |= WirelessFlags::RTT_VALID;
                status.ftm_success = 97;
                status.ftm_burst_frames = 16;
                status.ftm_burst_duration = 8;
                status.ftm_min_delta = 10;
                status.ftm_rtt = 35;
            }
            _ => {
                let (frames, duration, min_delta) = self.ftm_grant();
                status.time_mode = TimeMode::MODE_A_FTM;
                status.flags |= WirelessFlags::RTT_VALID;
                status.ftm_success = 98;
                status.ftm_burst_frames = frames;
                status.ftm_burst_duration = duration;
                status.ftm_min_delta = min_delta;
                status.ftm_rtt = 42;
                if !self.wireless_as_capable() {
                    status.as_capable_reason = AsCapableReason::BURST_FRAMES;
                }
            }
        }
        status
    }

    fn access_point_status(&self, age: u32) -> WirelessStatus {
        let mut status = blank_status();
        status.flags = WirelessFlags::ACCESS_POINT;
        if self.class_a_allowed {
            status.flags |= WirelessFlags::CLASS_A_ALLOWED;
        }
        status.time_mode = match self.mode {
            WirelessMode::ModeB => TimeMode::MODE_B,
            WirelessMode::ModeATm => TimeMode::MODE_A_TM,
            WirelessMode::ModeAFtm => TimeMode::MODE_A_FTM,
            WirelessMode::None => TimeMode::NONE,
        };
        status.band = Band::GHZ_5;
        status.channel = 36;
        status.channel_width = 80;
        status.phy_generation = 6;
        let served = self.served_stations();
        status.listeners_unserved = (READY_STATIONS - served) as u8;
        status.association_age = age;
        status.time_age = 0xffff;
        status.bssid = AtdeccMac(BSSID);
        status.downlink_readdressed = STREAM_FRAMES * age * served;
        status.frame_budget = self.frame_budget();
        status.frames_committed = STREAM_FRAMES * served;
        status.station_count = STATIONS.len() as u16;
        if self.fault == Some(WirelessFault::ApReportsStationFields) {
            status.flags |= WirelessFlags::RTT_VALID | WirelessFlags::SERVO_ERROR_VALID;
            status.ftm_burst_frames = 3;
            status.ftm_burst_duration = 8;
            status.ftm_min_delta = 25;
            status.ftm_success = 100;
            status.ftm_rtt = 30;
            status.servo_error = 12;
        }
        status
    }

    /// GET_WIRELESS_STATUS's data after the command type at `now`: the
    /// status, then an access point's stations.
    fn status_data(&self, now: Nanos) -> Vec<u8> {
        let age = self
            .started
            .map_or(0, |started| ((now - started) / SECOND) as u32);
        if !self.access_point {
            return self.station_status(age).to_bytes().to_vec();
        }
        let mut data = self.access_point_status(age).to_bytes().to_vec();
        for mac in STATIONS {
            let station = Station {
                mac: AtdeccMac(mac),
                rssi: -48,
                flags: StationFlags::FTM_INITIATOR | StationFlags::FTM_KNOWN,
            };
            data.extend_from_slice(&station.to_bytes());
        }
        data
    }

    /// GET_AVB_INFO's response payload for the wireless AVB_INTERFACE.
    fn wireless_avb_info(&self) -> Vec<u8> {
        let mut flags = AvbInfoFlags::GPTP_ENABLED;
        if self.wireless_as_capable() {
            flags |= AvbInfoFlags::AS_CAPABLE;
        }
        let mut payload = vec![0; 20];
        payload[0..2].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
        payload[2..4].copy_from_slice(&WIRELESS_INTERFACE.to_be_bytes());
        payload[4..12].copy_from_slice(&AP_CLOCK.to_be_bytes());
        payload[17] = flags.0;
        payload
    }

    fn emit_atdecc(
        &self,
        destination: MacAddress,
        payload: Vec<u8>,
        delay: Nanos,
        out: &mut Vec<Emission>,
    ) {
        self.inner
            .emit(destination, AVTP_ETHERTYPE, payload, delay, None, out);
    }

    /// Sends the status unsolicited to each registered controller.
    fn notify(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if self.fault == Some(WirelessFault::NoUnsolicitedStatus) {
            return;
        }
        let data = self.status_data(now);
        let word = 0x8000 | WirelessCommandType::GET_WIRELESS_STATUS.0;
        for (controller, mac) in self.registered.clone() {
            self.unsolicited_sequence = self.unsolicited_sequence.wrapping_add(1);
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: AemStatus::SUCCESS.0,
                target_entity_id: self.inner.entity_id(),
                controller_entity_id: controller,
                sequence_id: self.unsolicited_sequence,
            };
            if let Some(bytes) = wireless_pdu(header, AemStatus::SUCCESS, word, &data) {
                self.emit_atdecc(mac, bytes, 2 * TURNAROUND, out);
            }
        }
    }

    /// Answers a status query command.
    fn handle_wireless_command(
        &mut self,
        now: Nanos,
        frame: &Frame,
        command: &VendorUniquePdu,
        out: &mut Vec<Emission>,
    ) {
        let Ok(message) = WirelessMessage::from_pdu(command) else {
            return;
        };
        let interface = message
            .data
            .get(..2)
            .map(|octets| u16::from_be_bytes([octets[0], octets[1]]));
        let (status, data, changed) =
            self.wireless_response(now, message.command_type, interface, message.data);
        if let Some(bytes) = wireless_pdu(command.header, status, message.command_type.0, &data) {
            self.emit_atdecc(frame.source, bytes, TURNAROUND, out);
        }
        if changed {
            self.notify(now, out);
        }
    }

    /// The status, data and whether the status changed, for a status query
    /// command to `interface`.
    fn wireless_response(
        &mut self,
        now: Nanos,
        command_type: WirelessCommandType,
        interface: Option<u16>,
        data: &[u8],
    ) -> (AemStatus, Vec<u8>, bool) {
        if self.fault == Some(WirelessFault::StatusNotImplemented) {
            return (AemStatus::NOT_IMPLEMENTED, data.to_vec(), false);
        }
        match interface {
            Some(WIRELESS_INTERFACE) => {}
            Some(WIRED_INTERFACE) => return (AemStatus::NOT_SUPPORTED, data.to_vec(), false),
            _ => return (AemStatus::NO_SUCH_DESCRIPTOR, data.to_vec(), false),
        }
        match command_type {
            WirelessCommandType::GET_WIRELESS_STATUS => {
                (AemStatus::SUCCESS, self.status_data(now), false)
            }
            WirelessCommandType::SET_WIRELESS_CONFIG => self.set_config(data),
            _ => (AemStatus::NOT_IMPLEMENTED, data.to_vec(), false),
        }
    }

    /// Applies SET_WIRELESS_CONFIG's data, and answers with the
    /// configuration after it.
    fn set_config(&mut self, data: &[u8]) -> (AemStatus, Vec<u8>, bool) {
        let Some(&flags) = data.get(2) else {
            return (AemStatus::BAD_ARGUMENTS, data.to_vec(), false);
        };
        let wanted = flags & WirelessConfigFlags::CLASS_A_ALLOWED.0 != 0;
        let reserved = flags & !WirelessConfigFlags::CLASS_A_ALLOWED.0 != 0
            || data.get(3..6).is_some_and(|rest| rest != [0, 0, 0]);
        let mut answer = data.get(..2).map_or_else(|| vec![0, 0], <[u8]>::to_vec);
        if reserved || (wanted && !self.takes_class_a()) {
            answer.extend_from_slice(&[self.config_flags(), 0, 0, 0]);
            return (AemStatus::BAD_ARGUMENTS, answer, false);
        }
        let changed = wanted != self.class_a_allowed;
        self.class_a_allowed = wanted;
        answer.extend_from_slice(&[self.config_flags(), 0, 0, 0]);
        (AemStatus::SUCCESS, answer, changed)
    }

    fn config_flags(&self) -> u8 {
        if self.class_a_allowed {
            WirelessConfigFlags::CLASS_A_ALLOWED.0
        } else {
            0
        }
    }

    /// Answers the AEM commands the wireless port adds: GET_AVB_INFO of
    /// the wireless interface and of one it does not have, and
    /// registering for unsolicited notifications. Gives back `false` for
    /// any other, which the endpoint answers.
    fn handle_aem_command(&mut self, frame: &Frame, out: &mut Vec<Emission>) -> bool {
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return false;
        };
        let controller = command.header.controller_entity_id;
        let (status, payload) = match command.command_type {
            AemCommandType::GET_AVB_INFO => {
                let index = command
                    .payload
                    .get(2..4)
                    .map(|octets| u16::from_be_bytes([octets[0], octets[1]]));
                match index {
                    Some(WIRED_INTERFACE) | None => return false,
                    Some(WIRELESS_INTERFACE) => (AemStatus::SUCCESS, self.wireless_avb_info()),
                    Some(_) => (AemStatus::NO_SUCH_DESCRIPTOR, command.payload.to_vec()),
                }
            }
            AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                if !self.registered.iter().any(|(id, _)| *id == controller) {
                    self.registered.push((controller, frame.source));
                }
                (AemStatus::SUCCESS, command.payload.to_vec())
            }
            AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                self.registered.retain(|(id, _)| *id != controller);
                (AemStatus::SUCCESS, command.payload.to_vec())
            }
            _ => return false,
        };
        let response = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_RESPONSE,
                status: status.0,
                ..command.header
            },
            unsolicited: false,
            controller_request: false,
            command_type: command.command_type,
            payload: &payload,
        };
        let mut bytes = vec![0; AecpHeader::LEN + 2 + payload.len()];
        if let Ok(length) = response.encode(&mut bytes) {
            bytes.truncate(length);
            self.emit_atdecc(frame.source, bytes, TURNAROUND, out);
        }
        true
    }

    /// Handles an AECPDU for the wireless port, and gives back whether it
    /// did; the endpoint handles the rest.
    fn handle_wireless_aecp(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) -> bool {
        let Ok((header, _)) = AecpHeader::decode(&frame.payload) else {
            return false;
        };
        if header.target_entity_id != self.inner.entity_id() {
            return false;
        }
        match header.message_type {
            AecpMessageType::VENDOR_UNIQUE_COMMAND => {
                let Ok(command) = VendorUniquePdu::decode(&frame.payload) else {
                    return false;
                };
                if command.protocol_id != WIRELESS_PROTOCOL_ID {
                    return false;
                }
                self.handle_wireless_command(now, frame, &command, out);
                true
            }
            AecpMessageType::AEM_COMMAND => self.handle_aem_command(frame, out),
            _ => false,
        }
    }
}

/// A status on the wireless interface with every field zero, but those
/// that a station or an access point reports as unknown when it has
/// nothing to say there, and the access point's port identity.
fn blank_status() -> WirelessStatus {
    WirelessStatus {
        interface: WIRELESS_INTERFACE,
        flags: WirelessFlags::empty(),
        time_mode: TimeMode::NONE,
        band: Band::UNKNOWN,
        channel: 0,
        channel_width: 0,
        phy_generation: 0,
        rssi: 0x7f,
        phy_rate: 0,
        ftm_success: 0xff,
        as_capable_reason: AsCapableReason::NONE,
        ftm_burst_frames: 0xff,
        listeners_unserved: 0,
        ftm_burst_duration: 0xff,
        ftm_min_delta: 0xff,
        ftm_rtt: 0,
        servo_error: 0,
        association_age: 0,
        time_age: 0,
        ap_resets: 0,
        bssid: AtdeccMac([0; 6]),
        ap_clock: ClockIdentity(AP_CLOCK),
        ap_port: AP_PORT,
        downlink_readdressed: 0,
        downlink_unmapped: 0,
        downlink_dropped: 0,
        uplink_restored: 0,
        frame_budget: 0,
        frames_committed: 0,
        station_count: 0,
    }
}

/// A status query response with `word` (the u flag and the command type)
/// and `data` after it, answering the command whose header is `header`.
fn wireless_pdu(header: AecpHeader, status: AemStatus, word: u16, data: &[u8]) -> Option<Vec<u8>> {
    let mut payload = word.to_be_bytes().to_vec();
    payload.extend_from_slice(data);
    let response = VendorUniquePdu {
        header: AecpHeader {
            message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
            status: status.0,
            ..header
        },
        protocol_id: WIRELESS_PROTOCOL_ID,
        payload: &payload,
    };
    let mut bytes = vec![0; AecpHeader::LEN + 6 + payload.len()];
    let length = response.encode(&mut bytes).ok()?;
    bytes.truncate(length);
    Some(bytes)
}

impl SimDevice for WirelessDut {
    fn mac(&self, port: PortIndex) -> MacAddress {
        self.inner.mac(port)
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        self.inner.poll_timeout()
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        self.inner.handle_timeout(now, out);
    }

    fn handle_frame(
        &mut self,
        now: Nanos,
        port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        let aecp =
            frame.ethertype == AVTP_ETHERTYPE && frame.payload.first() == Some(&subtype::AECP);
        if aecp && self.handle_wireless_aecp(now, frame, out) {
            return;
        }
        self.inner.handle_frame(now, port, frame, out);
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        self.inner.handle_transmitted(now, token, out);
    }

    fn set_link(&mut self, now: Nanos, port: PortIndex, up: bool) {
        self.started.get_or_insert(now);
        self.inner.set_link(now, port, up);
    }
}
