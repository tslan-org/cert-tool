//! The reserved streams of the DUT's Robotics TSCF Streams Profile roles
//! (§5): a sensor talker's and a motion controller's stream outputs, as
//! the streams module declares them through MSRP, with TSCF payloads.
//!
//! An output that the PICS puts in Class C feeds a control loop. It
//! takes Class C while its port's neighbor declares Class C, and Class A
//! while it does not, or once only Listener Asking Failed comes back for
//! its Class C stream (§5.2). Its priority and VLAN follow the Class C
//! Domain, which the streams module takes care of (§5.1).
//!
//! The sensor talker's Class C output carries a wrist force/torque
//! sensor at 4 kHz, so it sends two frames each 500 µs Class C interval;
//! its other output carries joint temperatures at 250 Hz. The motion
//! controller's output carries one `ACF_GPC` message each control cycle.

use ::atdecc::StreamFormat;
use tslan_cert_engine::pics::{Pics, Role, SrClass, StreamPortPics};
use tslan_cert_engine::robotics::{self, ACF_GPC, ACF_SENSOR, ControlHeader, GPC_MSG_ID};
use tslan_cert_engine::srp::{ListenerState, Tag, class_domain};
use tslan_cert_engine::tscf::{SensorMessage, TscfFormat};
use tslan_cert_engine::{MILLISECOND, Nanos, SECOND};

use crate::streams::{PayloadBuilder, StreamPayload, TalkerFrame};
use crate::tscf::TscfFault;
use crate::{Fault, FaultyDut};

/// The payload builders of the TSCF roles.
pub(crate) const PAYLOADS: &[PayloadBuilder] = &[tscf_payload];

/// The rate of a sensor talker's Class C output, in hertz.
const FAST_SENSOR_RATE: u32 = 4_000;

/// The rate of a sensor talker's other outputs, in hertz.
const SLOW_SENSOR_RATE: u32 = 250;

/// The time a sensor stream's presentation time adds to the time of
/// acquisition.
const SENSOR_TRANSIT: Nanos = 2 * MILLISECOND;

/// How often the DUT looks again at which class its outputs should use.
const CLASS_CHECK: Nanos = MILLISECOND;

/// The octets the short-frame-size fault leaves out of MaxFrameSize.
const SHORT_BY: u16 = 8;

/// What one TSCF stream output sends.
struct TscfPayload {
    message_type: u8,
    interval: Nanos,
    values: Vec<f32>,
    short_frame_size: bool,
}

impl TscfPayload {
    /// The AVTPDU of a frame with `stream_id`, `sequence` and
    /// presentation time `presentation`.
    fn avtpdu(&self, stream_id: u64, sequence: u8, presentation: u64) -> Vec<u8> {
        let header = ControlHeader::tscf(stream_id, sequence, Some(presentation as u32));
        let acf = if self.message_type == ACF_SENSOR {
            let acquired = presentation.saturating_sub(SENSOR_TRANSIT as u64);
            SensorMessage::new(0, acquired, &self.values).encode()
        } else {
            let data: Vec<u8> = self
                .values
                .iter()
                .flat_map(|value| value.to_bits().to_be_bytes())
                .collect();
            robotics::gpc_message(GPC_MSG_ID, &data)
        };
        header.encode(&acf)
    }
}

impl StreamPayload for TscfPayload {
    fn format(&self) -> StreamFormat {
        StreamFormat(TscfFormat::single(self.message_type))
    }

    fn max_frame_size(&self) -> u16 {
        let size = u16::try_from(self.avtpdu(0, 0, 0).len()).unwrap_or(u16::MAX);
        if self.short_frame_size {
            size.saturating_sub(SHORT_BY)
        } else {
            size
        }
    }

    fn interval(&self) -> Nanos {
        self.interval
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        self.avtpdu(frame.stream_id, frame.sequence, frame.presentation)
    }
}

/// The payload of a TSCF role's stream output, or `None` for a DUT
/// without one.
fn tscf_payload(
    pics: &Pics,
    output: &StreamPortPics,
    _index: u16,
    fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    if !pics.claims("robotics_tscf") {
        return None;
    }
    let short_frame_size = crate::tscf::fault(fault) == Some(TscfFault::FrameSizeShort);
    if pics.has_role(Role::SensorTalker) {
        let (rate, values) = if output.sr_class() == SrClass::C {
            (FAST_SENSOR_RATE, vec![1.5, -0.25, 12.0, 0.01, 0.02, -0.03])
        } else {
            (SLOW_SENSOR_RATE, vec![31.5, 32.0])
        };
        return Some(Box::new(TscfPayload {
            message_type: ACF_SENSOR,
            interval: SECOND / Nanos::from(rate),
            values,
            short_frame_size,
        }));
    }
    if pics.has_role(Role::MotionController) {
        return Some(Box::new(TscfPayload {
            message_type: ACF_GPC,
            interval: pics.robotics.cycle_period(),
            values: vec![0.25, -0.5, 1.0, 0.0],
            short_frame_size: crate::tscf::fault(fault)
                == Some(TscfFault::ControllerFrameSizeShort),
        }));
    }
    None
}

/// The class choices of the outputs a TSCF role puts in Class C.
pub(crate) struct ReservedOutputs {
    /// The outputs the PICS puts in Class C, by index.
    class_c: Vec<usize>,
    /// Which of them have fallen back to Class A after Listener Asking
    /// Failed.
    fallen_back: Vec<bool>,
    /// When it next looks at their classes.
    next_check: Option<Nanos>,
}

impl ReservedOutputs {
    pub(crate) fn for_pics(pics: &Pics) -> Self {
        let tscf_talker = pics.claims("robotics_tscf")
            && (pics.has_role(Role::SensorTalker) || pics.has_role(Role::MotionController));
        let class_c: Vec<usize> = if tscf_talker {
            pics.streams
                .outputs
                .iter()
                .enumerate()
                .filter(|(_, output)| output.sr_class() == SrClass::C)
                .map(|(index, _)| index)
                .collect()
        } else {
            Vec::new()
        };
        Self {
            fallen_back: vec![false; class_c.len()],
            next_check: (!class_c.is_empty()).then_some(0),
            class_c,
        }
    }
}

impl FaultyDut {
    /// When it next looks at its Class C outputs' classes.
    pub(crate) fn reserved_poll_timeout(&self) -> Option<Nanos> {
        self.tscf_reserved.next_check
    }

    /// Picks each Class C output's class, and declares again what
    /// changed; with the ignores-class-c-domain faults, tags their frames
    /// with the default Class C priority and VLAN.
    pub(crate) fn handle_reserved_timeout(&mut self, now: Nanos) {
        let fault = crate::tscf::fault(self.fault);
        if matches!(
            fault,
            Some(TscfFault::SensorIgnoresClassCDomain | TscfFault::ControllerIgnoresClassCDomain)
        ) {
            let default = class_domain(SrClass::C);
            for index in self.tscf_reserved.class_c.clone() {
                if let Some(output) = self.srp.outputs.get_mut(index)
                    && output.class == SrClass::C
                {
                    output.tag = Tag {
                        priority: default.priority,
                        vlan: default.vlan_id,
                    };
                }
            }
        }
        let Some(next) = self.tscf_reserved.next_check else {
            return;
        };
        if next > now {
            return;
        }
        self.tscf_reserved.next_check = Some(now + CLASS_CHECK);
        if self.choose_reserved_classes(fault) {
            self.update_srp(now);
        }
    }

    /// Sets the class of each Class C output; whether any changed.
    fn choose_reserved_classes(&mut self, fault: Option<TscfFault>) -> bool {
        let offered = self.class_reaches_neighbor(SrClass::C);
        let mut changed = false;
        for slot in 0..self.tscf_reserved.class_c.len() {
            let index = self.tscf_reserved.class_c[slot];
            let stream_id = self.stream_id(u16::try_from(index).unwrap_or(u16::MAX));
            let asking_failed =
                self.srp.listeners.get(&stream_id) == Some(&ListenerState::AskingFailed);
            let Some(current) = self.srp.outputs.get(index).map(|output| output.class) else {
                continue;
            };
            if !offered {
                self.tscf_reserved.fallen_back[slot] = false;
            } else if current == SrClass::C
                && asking_failed
                && fault != Some(TscfFault::NoClassCFallback)
            {
                self.tscf_reserved.fallen_back[slot] = true;
            }
            let usable = offered || fault == Some(TscfFault::ClassCWithoutDomain);
            let wanted = if usable && !self.tscf_reserved.fallen_back[slot] {
                SrClass::C
            } else {
                SrClass::A
            };
            if current != wanted
                && let Some(output) = self.srp.outputs.get_mut(index)
            {
                output.class = wanted;
                changed = true;
            }
        }
        changed
    }
}
