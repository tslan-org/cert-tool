//! The two CONTROLs of the Extended Video Profile (§5): the transfer
//! function of a raw video stream, and the profiles and levels of an
//! H.264 stream.

use atdecc::DescriptorType;
use atdecc::control::{ControlDescriptor, ControlType, Number, ValueType};

use crate::entity_model::EntityModel;

/// The control type of a raw video stream's transfer function.
pub const TRANSFER_FUNCTION: ControlType = ControlType(0x8c1f_6436_c100_0003);

/// The control type of an H.264 stream's profile and level.
pub const H264_PROFILE_LEVEL: ControlType = ControlType(0x8c1f_6436_c100_0004);

/// `evt` and the transfer function control's options.
pub mod transfer {
    pub const SDR: u8 = 0;
    pub const HLG: u8 = 1;
    pub const PQ: u8 = 2;
}

/// `profile_idc` of the Main and High profiles.
pub const MAIN: u8 = 77;
pub const HIGH: u8 = 100;

/// The highest `level_idc` of a Main or High stream, level 6.2.
pub const HIGHEST_LEVEL: u8 = 62;

/// An H.264 control's option for a profile at a level.
pub fn h264_option(profile_idc: u8, level_idc: u8) -> u16 {
    u16::from_be_bytes([profile_idc, level_idc])
}

/// A CONTROL of one of the profile's types, as its descriptor reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamControl {
    /// Its descriptor index.
    pub index: u16,
    pub control_type: ControlType,
    pub value_type: ValueType,
    pub read_only: bool,
    /// The stream it is for, by its signal_type and signal_index.
    pub stream: (DescriptorType, u16),
    /// Its options, and its current value: none for a control that is no
    /// selector.
    pub options: Vec<u16>,
    pub current: Option<u16>,
}

impl StreamControl {
    /// A CONTROL descriptor read, `None` for one that does not decode.
    pub fn decode(descriptor: &[u8]) -> Option<Self> {
        let control = ControlDescriptor::decode(descriptor).ok()?;
        let selector = control.selector();
        Some(Self {
            index: control.index,
            control_type: control.control_type,
            value_type: control.value_type,
            read_only: control.read_only,
            stream: (control.signal_type, control.signal_index),
            options: selector
                .iter()
                .flat_map(|selector| selector.options().filter_map(whole))
                .collect(),
            current: selector.and_then(|selector| whole(selector.current)),
        })
    }

    /// The current value that the values of GET_CONTROL, SET_CONTROL or a
    /// notification of either say, by the control's own value type.
    pub fn value_in(&self, values: &[u8]) -> Option<u16> {
        match (self.value_type, values) {
            (ValueType::SELECTOR_UINT8, [value]) => Some(u16::from(*value)),
            (ValueType::SELECTOR_UINT16, [high, low]) => Some(u16::from_be_bytes([*high, *low])),
            _ => None,
        }
    }

    /// `value` as SET_CONTROL carries it for the control's value type.
    pub fn value_octets(&self, value: u16) -> Vec<u8> {
        match self.value_type {
            ValueType::SELECTOR_UINT8 => vec![value.to_be_bytes()[1]],
            _ => value.to_be_bytes().to_vec(),
        }
    }
}

/// A selector's number as both controls hold it.
fn whole(number: Number) -> Option<u16> {
    match number {
        Number::Uint(value) => u16::try_from(value).ok(),
        Number::Int(value) => u16::try_from(value).ok(),
        Number::Float(_) => None,
    }
}

/// The CONTROLs of `control_type` in a configuration, by index.
pub fn controls(
    model: &EntityModel,
    configuration: u16,
    control_type: ControlType,
) -> Vec<StreamControl> {
    model
        .descriptors(configuration, DescriptorType::CONTROL)
        .filter_map(|(_, descriptor)| StreamControl::decode(descriptor))
        .filter(|control| control.control_type == control_type)
        .collect()
}

/// A CONTROL descriptor (IEEE 1722.1-2021, Table 7-38) of `control`, with
/// its first option as the default.
pub fn control_descriptor(control: &StreamControl, name: &str) -> Vec<u8> {
    const FIXED: u16 = 104;
    let mut bytes = vec![0; usize::from(FIXED)];
    let mut put = |at: usize, octets: &[u8]| bytes[at..at + octets.len()].copy_from_slice(octets);
    let name = &name.as_bytes()[..name.len().min(64)];
    let read_only = if control.read_only { 0x8000 } else { 0 };
    let count = u16::try_from(control.options.len()).unwrap_or(u16::MAX);
    put(0, &DescriptorType::CONTROL.0.to_be_bytes());
    put(2, &control.index.to_be_bytes());
    put(4, name);
    put(68, &0xffff_u16.to_be_bytes());
    put(80, &(control.value_type.0 | read_only).to_be_bytes());
    put(82, &control.control_type.0.to_be_bytes());
    put(94, &FIXED.to_be_bytes());
    put(96, &count.to_be_bytes());
    put(98, &control.stream.0.0.to_be_bytes());
    put(100, &control.stream.1.to_be_bytes());
    let default = control.options.first().copied().unwrap_or(0);
    let values = [control.current.unwrap_or(default), default];
    for value in values.iter().chain(&control.options) {
        bytes.extend_from_slice(&control.value_octets(*value));
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_reads_as_it_was_written() {
        let transfer = StreamControl {
            index: 3,
            control_type: TRANSFER_FUNCTION,
            value_type: ValueType::SELECTOR_UINT8,
            read_only: false,
            stream: (DescriptorType::STREAM_OUTPUT, 2),
            options: vec![0, 1],
            current: Some(1),
        };
        let h264 = StreamControl {
            index: 0,
            control_type: H264_PROFILE_LEVEL,
            value_type: ValueType::SELECTOR_UINT16,
            read_only: true,
            stream: (DescriptorType::STREAM_INPUT, 1),
            options: vec![h264_option(MAIN, 51), h264_option(HIGH, 51)],
            current: Some(0x6433),
        };
        for control in [transfer, h264] {
            let descriptor = control_descriptor(&control, "control");
            assert_eq!(StreamControl::decode(&descriptor), Some(control.clone()));
            let octets = control.value_octets(control.options[1]);
            assert_eq!(control.value_in(&octets), Some(control.options[1]));
        }
    }
}
