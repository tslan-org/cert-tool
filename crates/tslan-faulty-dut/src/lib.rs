//! A simulated device under test that meets the tsLAN requirements, or
//! breaks one of them on request, for testing the tests.
//!
//! Every test is run against [`FaultyDut`] with no fault, where it must
//! pass, and with each [`Fault`], where it must fail if the fault breaks
//! its requirement and pass otherwise. A test that cannot tell a fault
//! from a good device, or that fails a good one, is caught before it is
//! run against a real device.
//!
//! Its port is a gPTP end station port, the `gptp` crate's link state
//! machine on a clock with an offset and a rate of its own. It is an
//! ATDECC entity too, with one AVB_INTERFACE: it answers ENTITY_DISCOVER,
//! and GET_AVB_INFO from its port's gPTP state, faults included, and
//! answers every other AEM command NOT_IMPLEMENTED.

use core::time::Duration;

use atdecc::aem::AvbInfoFlags;
use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    DescriptorType, EntityCapabilities, EntityId, EntityModelId,
};
use gptp::link::{Config, Link};
use gptp::message::Body;
use gptp::{ClockIdentity, ETHERTYPE_GPTP, Message, MessageType, PortIdentity};
use tslan_cert_engine::atdecc::{ADP_DESTINATION, ETHERTYPE as ETHERTYPE_ATDECC};
use tslan_cert_engine::sim::{Emission, SimDevice};
use tslan_cert_engine::{Frame, MICROSECOND, MILLISECOND, MacAddress, Nanos, SECOND};

/// How long the DUT takes to answer an ATDECC message.
const ATDECC_TURNAROUND: Nanos = 300 * MICROSECOND;

/// One requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fault {
    /// Sends `Pdelay_Req` every 2 s.
    SlowPdelay,
    /// Sets asCapable after its first exchange.
    EarlyAsCapable,
    /// Sets asCapable only after its sixth exchange.
    LateAsCapable,
    /// Answers `Pdelay_Req` 20 ms after it arrives.
    LateResponse,
    /// Drops asCapable when it measures a negative link delay.
    NegativeDelayIncapable,
    /// Keeps sending `Pdelay_Req` while several clocks answer each one.
    IgnoresMultipleResponders,
}

impl Fault {
    pub const ALL: [Self; 6] = [
        Self::SlowPdelay,
        Self::EarlyAsCapable,
        Self::LateAsCapable,
        Self::LateResponse,
        Self::NegativeDelayIncapable,
        Self::IgnoresMultipleResponders,
    ];

    /// Its name on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::SlowPdelay => "slow-pdelay",
            Self::EarlyAsCapable => "early-ascapable",
            Self::LateAsCapable => "late-ascapable",
            Self::LateResponse => "late-response",
            Self::NegativeDelayIncapable => "negative-delay-incapable",
            Self::IgnoresMultipleResponders => "ignores-multiple-responders",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fault| fault.name() == name)
    }

    /// The requirement it breaks.
    pub fn requirement(self) -> &'static str {
        match self {
            Self::SlowPdelay => "CORE-01",
            Self::EarlyAsCapable | Self::LateAsCapable => "CORE-03",
            Self::LateResponse => "CORE-04",
            Self::NegativeDelayIncapable => "CORE-05",
            Self::IgnoresMultipleResponders => "CORE-06",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::SlowPdelay => "sends Pdelay_Req every 2 s",
            Self::EarlyAsCapable => "sets asCapable after its first exchange",
            Self::LateAsCapable => "sets asCapable only after its sixth exchange",
            Self::LateResponse => "answers Pdelay_Req after 20 ms",
            Self::NegativeDelayIncapable => {
                "drops asCapable when the link delay it measures is negative"
            }
            Self::IgnoresMultipleResponders => {
                "keeps sending Pdelay_Req while several clocks answer"
            }
        }
    }
}

/// The simulated DUT.
pub struct FaultyDut {
    fault: Option<Fault>,
    mac: MacAddress,
    own: PortIdentity,
    link: Link,
    /// Its clock's offset from simulated time, and its rate's, in parts
    /// per million.
    clock_offset: Nanos,
    clock_ppm: f64,
    /// Time from a request's arrival to its response leaving.
    turnaround: Nanos,
    /// Exchanges of its own requests completed since the link came up.
    exchanges: u32,
}

/// The tokens of frames whose time the DUT wants back.
fn token(message_type: MessageType, sequence: u16) -> u64 {
    (message_type as u64) << 16 | u64::from(sequence)
}

fn duration(time: Nanos) -> Duration {
    Duration::from_nanos(u64::try_from(time.max(0)).unwrap_or(u64::MAX))
}

impl FaultyDut {
    pub fn new(fault: Option<Fault>) -> Self {
        Self::with_timing(fault, false)
    }

    /// The device as it runs on a port that times frames in software, such
    /// as a virtual link: it takes a link delay of up to 10 ms, and delay
    /// measurements that scatter by up to 1 ms, as a cable's.
    pub fn on_software_time(fault: Option<Fault>) -> Self {
        Self::with_timing(fault, true)
    }

    fn with_timing(fault: Option<Fault>, software_time: bool) -> Self {
        let mac = MacAddress([0x02, 0x00, 0x5e, 0x10, 0x00, 0x01]);
        let [a, b, c, d, e, f] = mac.0;
        let own = PortIdentity {
            clock: ClockIdentity(u64::from_be_bytes([a, b, c, 0xff, 0xfe, d, e, f])),
            port: 1,
        };
        let mut config = Config::default();
        if software_time {
            config.neighbor_prop_delay_thresh = 10_000_000.0;
            config.delay_outlier = 1_000_000.0;
        }
        match fault {
            Some(Fault::SlowPdelay) => config.log_interval = 1,
            Some(Fault::IgnoresMultipleResponders) => config.cease_after_multiple = u8::MAX,
            _ => {}
        }
        let turnaround = if fault == Some(Fault::LateResponse) {
            20 * MILLISECOND
        } else {
            200 * MICROSECOND
        };
        Self {
            fault,
            mac,
            own,
            link: Link::new(own, config),
            clock_offset: 37 * SECOND + 123_456,
            clock_ppm: 12.5,
            turnaround,
            exchanges: 0,
        }
    }

    /// Its own clock's time at simulated time `now`.
    fn local(&self, now: Nanos) -> Nanos {
        now + self.clock_offset + (now as f64 * self.clock_ppm * 1e-6) as Nanos
    }

    fn entity_id(&self) -> EntityId {
        EntityId::from_mac(atdecc::MacAddress(self.mac.0))
    }

    /// Whether its port is asCapable, as it reports it, faults included.
    fn as_capable(&self) -> bool {
        let as_capable = self.link.as_capable();
        match self.fault {
            Some(Fault::EarlyAsCapable) => as_capable || self.exchanges >= 1,
            Some(Fault::LateAsCapable) => as_capable && self.exchanges >= 6,
            Some(Fault::NegativeDelayIncapable) => {
                as_capable
                    && self
                        .link
                        .measurement()
                        .is_some_and(|measurement| measurement.mean_link_delay >= 0.0)
            }
            _ => as_capable,
        }
    }

    /// GET_AVB_INFO's response payload for its one AVB_INTERFACE. A
    /// negative link delay goes in two's complement.
    fn avb_info(&self) -> Vec<u8> {
        let delay = self
            .link
            .measurement()
            .map_or(0, |measurement| measurement.mean_link_delay.round() as i32);
        let mut flags = AvbInfoFlags::GPTP_ENABLED;
        if self.as_capable() {
            flags |= AvbInfoFlags::AS_CAPABLE;
        }
        let mut payload = vec![0; 20];
        payload[0..2].copy_from_slice(&DescriptorType::AVB_INTERFACE.0.to_be_bytes());
        payload[4..12].copy_from_slice(&self.own.clock.0.to_be_bytes());
        payload[12..16].copy_from_slice(&(delay as u32).to_be_bytes());
        payload[17] = flags.0;
        payload
    }

    fn emit_atdecc(&self, destination: MacAddress, payload: Vec<u8>, out: &mut Vec<Emission>) {
        out.push(Emission {
            frame: Frame {
                destination,
                source: self.mac,
                ethertype: ETHERTYPE_ATDECC,
                payload,
            },
            delay: ATDECC_TURNAROUND,
            token: None,
        });
    }

    /// Answers ENTITY_DISCOVER and AEM commands.
    fn handle_atdecc(&self, frame: &Frame, out: &mut Vec<Emission>) {
        if let Ok(adpdu) = Adpdu::decode(&frame.payload) {
            let for_it = adpdu.entity_id == EntityId(0) || adpdu.entity_id == self.entity_id();
            if adpdu.message_type == AdpMessageType::ENTITY_DISCOVER && for_it {
                let available = Adpdu {
                    message_type: AdpMessageType::ENTITY_AVAILABLE,
                    valid_time: 31,
                    entity_id: self.entity_id(),
                    entity_model_id: EntityModelId(0x0200_5e10_0000_0001),
                    entity_capabilities: EntityCapabilities::AEM_SUPPORTED
                        | EntityCapabilities::GPTP_SUPPORTED
                        | EntityCapabilities::AEM_INTERFACE_INDEX_VALID,
                    gptp_grandmaster_id: atdecc::ClockIdentity(self.own.clock.0),
                    ..Adpdu::default()
                };
                if let Ok(bytes) = available.to_bytes() {
                    self.emit_atdecc(ADP_DESTINATION, bytes.to_vec(), out);
                }
            }
            return;
        }
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return;
        };
        if command.header.message_type != AecpMessageType::AEM_COMMAND
            || command.header.target_entity_id != self.entity_id()
        {
            return;
        }
        let our_interface = command.payload.get(..4).is_some_and(|target| {
            target[..2] == DescriptorType::AVB_INTERFACE.0.to_be_bytes() && target[2..] == [0, 0]
        });
        let (status, payload) = match command.command_type {
            AemCommandType::GET_AVB_INFO if our_interface => (AemStatus::SUCCESS, self.avb_info()),
            AemCommandType::GET_AVB_INFO => {
                (AemStatus::NO_SUCH_DESCRIPTOR, command.payload.to_vec())
            }
            _ => (AemStatus::NOT_IMPLEMENTED, command.payload.to_vec()),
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
            self.emit_atdecc(frame.source, bytes, out);
        }
    }

    fn emit(&self, message: &Message, delay: Nanos, stamp: bool, out: &mut Vec<Emission>) {
        let mut payload = vec![0; message.encoded_len()];
        let Ok(length) = message.encode(&mut payload) else {
            return;
        };
        payload.truncate(length);
        out.push(Emission {
            frame: Frame {
                destination: MacAddress(gptp::DESTINATION),
                source: self.mac,
                ethertype: ETHERTYPE_GPTP,
                payload,
            },
            delay,
            token: stamp.then(|| token(message.message_type(), message.header.sequence_id)),
        });
    }
}

impl SimDevice for FaultyDut {
    fn mac(&self) -> MacAddress {
        self.mac
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        self.link
            .poll_timeout()
            .map(|due| i128::try_from(due.as_nanos()).unwrap_or(Nanos::MAX))
    }

    fn handle_timeout(&mut self, now: Nanos, out: &mut Vec<Emission>) {
        if let Some(transmit) = self.link.handle_timeout(duration(now)) {
            self.emit(&transmit.message, 10 * MICROSECOND, transmit.stamp, out);
        }
    }

    fn handle_frame(&mut self, now: Nanos, frame: &Frame, out: &mut Vec<Emission>) {
        if frame.ethertype == ETHERTYPE_ATDECC {
            self.handle_atdecc(frame, out);
            return;
        }
        if frame.ethertype != ETHERTYPE_GPTP {
            return;
        }
        let Ok(message) = Message::decode(&frame.payload) else {
            return;
        };
        let completes_exchange = matches!(
            message.body,
            Body::PdelayRespFollowUp { requesting, .. } if requesting == self.own
        );
        if let Some(transmit) = self.link.handle_message(&message, self.local(now)) {
            self.emit(&transmit.message, self.turnaround, transmit.stamp, out);
        }
        if completes_exchange {
            self.exchanges = self.exchanges.saturating_add(1);
        }
    }

    fn handle_transmitted(&mut self, now: Nanos, token: u64, out: &mut Vec<Emission>) {
        let message_type = match token >> 16 {
            value if value == MessageType::PdelayReq as u64 => MessageType::PdelayReq,
            value if value == MessageType::PdelayResp as u64 => MessageType::PdelayResp,
            _ => return,
        };
        let sequence = (token & 0xffff) as u16;
        if let Some(transmit) =
            self.link
                .handle_transmit_time(message_type, sequence, self.local(now))
        {
            self.emit(&transmit.message, 50 * MICROSECOND, transmit.stamp, out);
        }
    }

    fn set_link(&mut self, now: Nanos, up: bool) {
        self.link.set_enabled(duration(now), up);
        self.exchanges = 0;
    }
}
