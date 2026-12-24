//! What the media tests ask of the DUT beside single commands: its units,
//! stream ports, clusters and mappings in one go, what it advertises
//! itself with, and the frames of several of its streams at once.

use std::collections::BTreeMap;

use atdecc::descriptor::EntityDescriptor;
use atdecc::{Adpdu, EntityId};

use crate::atdecc::{
    ADP_DESTINATION, Atdecc, AtdeccError, ETHERTYPE, advertised, receive_matching,
};
use crate::entity_model::{EntityModel, read_model, read_summary};
use crate::media_model::{Direction, Media, MediaDescriptors};
use crate::peer::Control;
use crate::srp::{SrpEvent, SrpPeer, avtp_stream_id};
use crate::{Frame, Harness, HarnessError, Nanos, PortIndex, SECOND};

/// How long the DUT has to answer ENTITY_DISCOVER.
const ADVERTISE_WAIT: Nanos = 10 * SECOND;

/// The media part of the DUT's current configuration.
#[derive(Debug, Clone)]
pub struct MediaRead {
    pub configuration: u16,
    pub media: MediaDescriptors,
    /// Every descriptor the DUT gave.
    pub model: EntityModel,
    /// The stream ports without map descriptors whose mappings did not
    /// read, with why.
    pub unread_maps: Vec<(Direction, u16, AtdeccError)>,
}

impl MediaRead {
    /// The association ID of its ENTITY descriptor.
    pub fn association_id(&self) -> Option<u64> {
        self.model
            .entity()
            .map(|entity: EntityDescriptor| entity.association_id)
    }
}

/// Reads the DUT's entity model, and the mappings of each stream port
/// that has no map descriptors with GET_AUDIO_MAP or GET_VIDEO_MAP, by
/// its unit's kind.
pub fn read_media(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<MediaRead, AtdeccError> {
    let configuration = read_summary(atdecc, harness, port)?.configuration;
    let model = read_model(atdecc, harness, port)?;
    let mut media = model.media(configuration);
    let mut unread_maps = Vec::new();
    for kind in [Media::Audio, Media::Video] {
        for direction in Direction::BOTH {
            for unit_port in media.unit_ports(kind, direction) {
                if !unit_port.port.has_dynamic_mappings() {
                    continue;
                }
                let index = unit_port.port.index;
                let port_type = direction.port_type();
                let read = if kind == Media::Audio {
                    atdecc
                        .audio_maps(harness, port, port_type, index)
                        .map(|maps| media.set_audio_mappings(direction, index, maps.concat()))
                } else {
                    atdecc
                        .video_maps(harness, port, port_type, index)
                        .map(|maps| media.set_video_mappings(direction, index, maps.concat()))
                };
                match read {
                    Ok(()) => {}
                    Err(AtdeccError::Harness(error)) => return Err(AtdeccError::Harness(error)),
                    Err(error) => unread_maps.push((direction, index, error)),
                }
            }
        }
    }
    Ok(MediaRead {
        configuration,
        media,
        model,
        unread_maps,
    })
}

impl Atdecc {
    /// What the DUT advertises itself with: its answer to an
    /// ENTITY_DISCOVER, which starts a new one every call.
    pub fn advertisement(
        &mut self,
        harness: &mut dyn Harness,
        port: PortIndex,
    ) -> Result<Adpdu, AtdeccError> {
        let entity = self.entity(harness, port)?;
        let discover = Adpdu::discover(EntityId(0))
            .to_bytes()
            .map_err(|_| AtdeccError::Malformed("ENTITY_DISCOVER"))?;
        let source = harness.mac(port);
        harness.send(
            port,
            &Frame {
                destination: ADP_DESTINATION,
                source,
                ethertype: ETHERTYPE,
                payload: discover.to_vec(),
            },
        )?;
        let deadline = harness.now() + ADVERTISE_WAIT;
        receive_matching(harness, port, deadline, &mut |received| {
            advertised(received).filter(|found| found.id == entity.id)?;
            Adpdu::decode(&received.frame.payload).ok()
        })?
        .ok_or(AtdeccError::NoEntity)
    }
}

impl SrpPeer {
    /// When each frame of the DUT's streams `stream_ids` came, until
    /// `deadline`: an entry for each stream, empty where none came.
    pub fn collect_streams(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        stream_ids: &[u64],
    ) -> Result<BTreeMap<u64, Vec<Nanos>>, HarnessError> {
        let mut times: BTreeMap<u64, Vec<Nanos>> =
            stream_ids.iter().map(|id| (*id, Vec::new())).collect();
        self.run_until(harness, deadline, &mut |event| {
            if let SrpEvent::Stream { received, inner } = event
                && let Some(stream_id) = avtp_stream_id(inner.payload)
                && let Some(stream) = times.get_mut(&stream_id)
            {
                stream.push(received.time);
            }
            Control::Continue
        })?;
        Ok(times)
    }
}
