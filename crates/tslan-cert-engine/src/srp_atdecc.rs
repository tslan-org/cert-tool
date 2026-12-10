//! The AEM commands the stream tests read the DUT's streams with:
//! READ_DESCRIPTOR, GET_STREAM_INFO, GET_STREAM_FORMAT, SET_STREAM_FORMAT,
//! GET_COUNTERS and REBOOT, through the tester's ATDECC controller
//! ([`Atdecc`]), and the restart of the DUT that REBOOT asks for.

use atdecc::aem::{self, Addressing, Counters, SetStreamFormat, StreamInfo};
use atdecc::descriptor::{EntityDescriptor, StreamDescriptor};
use atdecc::{AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, DescriptorType};

use crate::atdecc::{Atdecc, AtdeccError};
use crate::{Harness, MILLISECOND, Nanos, PortIndex, SECOND};

pub use atdecc::StreamFormat;

/// How long the DUT has to come back after REBOOT before the tester gives
/// up on it.
pub const RESTART_WAIT: Nanos = 60 * SECOND;

/// Encodes an AEM command whose payload is given.
fn encode(
    addressing: Addressing,
    command_type: AemCommandType,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, atdecc::EncodeError> {
    AemPdu {
        header: AecpHeader {
            message_type: AecpMessageType::AEM_COMMAND,
            status: AemStatus::SUCCESS.0,
            target_entity_id: addressing.target,
            controller_entity_id: addressing.controller,
            sequence_id: addressing.sequence_id,
        },
        unsolicited: false,
        controller_request: false,
        command_type,
        payload,
    }
    .encode(out)
}

/// A descriptor's type and index, as most commands' payloads start.
fn target(descriptor_type: DescriptorType, index: u16) -> [u8; 4] {
    let mut payload = [0; 4];
    payload[..2].copy_from_slice(&descriptor_type.0.to_be_bytes());
    payload[2..].copy_from_slice(&index.to_be_bytes());
    payload
}

/// A descriptor of the DUT's current configuration, from its
/// descriptor_type field on.
pub fn read_descriptor(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Vec<u8>, AtdeccError> {
    let configuration = if matches!(
        descriptor_type,
        DescriptorType::ENTITY | DescriptorType::CONFIGURATION
    ) {
        0
    } else {
        current_configuration(atdecc, harness, port)?
    };
    let payload = atdecc.command(
        harness,
        port,
        "READ_DESCRIPTOR",
        AemCommandType::READ_DESCRIPTOR,
        &|addressing, out| {
            aem::encode_read_descriptor(addressing, configuration, descriptor_type, index, out)
        },
    )?;
    let response = aem::ReadDescriptorResponse::decode(&payload)
        .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?;
    Ok(response.descriptor.to_vec())
}

/// The DUT's current configuration, from its ENTITY descriptor.
pub fn current_configuration(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<u16, AtdeccError> {
    let entity = read_descriptor(atdecc, harness, port, DescriptorType::ENTITY, 0)?;
    EntityDescriptor::decode(&entity)
        .map(|descriptor| descriptor.current_configuration)
        .map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))
}

/// The DUT's STREAM_OUTPUT or STREAM_INPUT descriptor `index`, read and
/// handed to `read`, as [`StreamDescriptor`] borrows the octets.
pub fn with_stream_descriptor<T>(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
    read: impl FnOnce(&StreamDescriptor) -> T,
) -> Result<T, AtdeccError> {
    let bytes = read_descriptor(atdecc, harness, port, descriptor_type, index)?;
    let descriptor =
        StreamDescriptor::decode(&bytes).map_err(|_| AtdeccError::Malformed("READ_DESCRIPTOR"))?;
    Ok(read(&descriptor))
}

/// GET_STREAM_INFO of a STREAM_OUTPUT or STREAM_INPUT.
pub fn stream_info(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<StreamInfo, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_STREAM_INFO",
        AemCommandType::GET_STREAM_INFO,
        &|addressing, out| aem::encode_get_stream_info(addressing, descriptor_type, index, out),
    )?;
    StreamInfo::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_STREAM_INFO"))
}

/// GET_STREAM_FORMAT of a STREAM_OUTPUT or STREAM_INPUT.
pub fn stream_format(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<StreamFormat, AtdeccError> {
    let request = target(descriptor_type, index);
    let payload = atdecc.command(
        harness,
        port,
        "GET_STREAM_FORMAT",
        AemCommandType::GET_STREAM_FORMAT,
        &|addressing, out| encode(addressing, AemCommandType::GET_STREAM_FORMAT, &request, out),
    )?;
    SetStreamFormat::decode(&payload)
        .map(|answer| answer.format)
        .map_err(|_| AtdeccError::Malformed("GET_STREAM_FORMAT"))
}

/// SET_STREAM_FORMAT of a STREAM_OUTPUT or STREAM_INPUT: the format the
/// DUT now has.
pub fn set_stream_format(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
    format: StreamFormat,
) -> Result<StreamFormat, AtdeccError> {
    let request = SetStreamFormat {
        descriptor_type,
        index,
        format,
    };
    let payload = atdecc.command(
        harness,
        port,
        "SET_STREAM_FORMAT",
        AemCommandType::SET_STREAM_FORMAT,
        &|addressing, out| request.encode(addressing, out),
    )?;
    SetStreamFormat::decode(&payload)
        .map(|answer| answer.format)
        .map_err(|_| AtdeccError::Malformed("SET_STREAM_FORMAT"))
}

/// GET_COUNTERS of a descriptor.
pub fn counters(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    descriptor_type: DescriptorType,
    index: u16,
) -> Result<Counters, AtdeccError> {
    let payload = atdecc.command(
        harness,
        port,
        "GET_COUNTERS",
        AemCommandType::GET_COUNTERS,
        &|addressing, out| aem::encode_get_counters(addressing, descriptor_type, index, out),
    )?;
    Counters::decode(&payload).map_err(|_| AtdeccError::Malformed("GET_COUNTERS"))
}

/// Sends REBOOT to the DUT's entity, which answers before it restarts.
pub fn reboot(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<(), AtdeccError> {
    let request = target(DescriptorType::ENTITY, 0);
    atdecc.command(
        harness,
        port,
        "REBOOT",
        AemCommandType::REBOOT,
        &|addressing, out| encode(addressing, AemCommandType::REBOOT, &request, out),
    )?;
    Ok(())
}

/// Waits until the DUT answers AEM commands again after a restart, asking
/// every second until `deadline`: the time it first answered.
pub fn wait_for_entity(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    deadline: Nanos,
) -> Result<Option<Nanos>, AtdeccError> {
    loop {
        match read_descriptor(atdecc, harness, port, DescriptorType::ENTITY, 0) {
            Ok(_) => return Ok(Some(harness.now())),
            Err(AtdeccError::Harness(error)) => return Err(AtdeccError::Harness(error)),
            Err(_) if harness.now() >= deadline => return Ok(None),
            Err(_) => {
                let next = harness.now() + 500 * MILLISECOND;
                harness.wait_until(next.min(deadline))?;
            }
        }
    }
}
