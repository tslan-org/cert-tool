//! The entity model of the tester's side of a call (AV Calling Profile,
//! §2.4): the outputs with its sound and pictures, and the clusters that
//! give their `path_latency`, which the DUT reads before it plays them.

use atdecc::descriptor::{ClockSourceType, InterfaceFlags, SamplingRate, StreamFlags};
use atdecc::stream_format::FormatKind;
use atdecc::{
    DescriptorType, EntityCapabilities, EntityId, MacAddress, StreamFormat, TalkerCapabilities,
};

use crate::entity_model::{DescriptorKey, EntityModel};
use crate::media::stream_descriptor;
use crate::media_model::{AudioClusterFormat, VideoClusterFormat};
use crate::pics::SrClass;

/// The delays from capture the tester states for its sound and its
/// pictures, in nanoseconds: apart, as a camera's and a microphone's are.
pub const SOUND_PATH_LATENCY: u32 = 5_000_000;
pub const PICTURE_PATH_LATENCY: u32 = 45_000_000;

/// The first octets of the tester's entity model IDs.
const MODEL_ID_BASE: u64 = 0x0274_736c_0000_0000;

/// The entity model ID of a call entity with no streams of its own.
const PLAIN_MODEL_ID: u64 = MODEL_ID_BASE;

/// A sound or picture output of the tester's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallOutput {
    pub format: StreamFormat,
    pub class: SrClass,
}

/// The entity with the tester's call outputs: the sound is STREAM_OUTPUT
/// 0, and the pictures, if it has any, STREAM_OUTPUT 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallModel {
    pub entity: EntityId,
    /// Its `entity_model_id`, from [`fresh_model_id`] where the DUT must
    /// not know the model already.
    pub model_id: u64,
    /// The address of its AVB_INTERFACE 0.
    pub mac: MacAddress,
    pub sound: CallOutput,
    pub picture: Option<CallOutput>,
}

/// An entity model ID made from `random`, which no other call test uses.
pub fn fresh_model_id(random: u64) -> u64 {
    MODEL_ID_BASE | (random & 0xffff_ffff).max(1)
}

fn put_u16(octets: &mut [u8], at: usize, value: u16) {
    octets[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

fn put_u32(octets: &mut [u8], at: usize, value: u32) {
    octets[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

/// A descriptor of `length` octets with its type, its index, its name and
/// no localized description.
fn named(length: usize, descriptor_type: DescriptorType, index: u16, name: &str) -> Vec<u8> {
    let mut octets = vec![0; length];
    put_u16(&mut octets, 0, descriptor_type.0);
    put_u16(&mut octets, 2, index);
    octets[4..4 + name.len()].copy_from_slice(name.as_bytes());
    put_u16(&mut octets, 68, 0xffff);
    octets
}

fn entity(
    entity: EntityId,
    model_id: u64,
    capabilities: EntityCapabilities,
    outputs: u16,
    talker: TalkerCapabilities,
) -> Vec<u8> {
    const NAME: &[u8] = b"tslan-cert";
    let mut octets = vec![0; 312];
    octets[4..12].copy_from_slice(&entity.0.to_be_bytes());
    octets[12..20].copy_from_slice(&model_id.to_be_bytes());
    put_u32(&mut octets, 20, capabilities.0);
    put_u16(&mut octets, 24, outputs);
    put_u16(&mut octets, 26, talker.0);
    octets[48..48 + NAME.len()].copy_from_slice(NAME);
    put_u16(&mut octets, 112, 0xffff);
    put_u16(&mut octets, 114, 0xffff);
    put_u16(&mut octets, 308, 1);
    octets
}

/// CONFIGURATION 0, which counts `counts`.
fn configuration(counts: &[(DescriptorType, u16)]) -> Vec<u8> {
    let mut octets = named(74, DescriptorType::CONFIGURATION, 0, "call");
    put_u16(&mut octets, 70, counts.len() as u16);
    put_u16(&mut octets, 72, 74);
    for (descriptor_type, count) in counts {
        octets.extend_from_slice(&descriptor_type.0.to_be_bytes());
        octets.extend_from_slice(&count.to_be_bytes());
    }
    octets
}

/// A STREAM_PORT_OUTPUT with `clusters` clusters from `base_cluster` and
/// one map, number 0.
fn output_port(index: u16, clusters: u16) -> Vec<u8> {
    let mut octets = vec![0; 20];
    put_u16(&mut octets, 0, DescriptorType::STREAM_PORT_OUTPUT.0);
    put_u16(&mut octets, 2, index);
    put_u16(&mut octets, 12, clusters);
    put_u16(&mut octets, 16, 1);
    octets
}

/// A map with these mappings, each of four fields.
fn map(descriptor_type: DescriptorType, mappings: &[[u16; 4]]) -> Vec<u8> {
    let mut octets = vec![0; 8];
    put_u16(&mut octets, 0, descriptor_type.0);
    put_u16(&mut octets, 4, 8);
    put_u16(&mut octets, 6, mappings.len() as u16);
    for field in mappings.iter().flatten() {
        octets.extend_from_slice(&field.to_be_bytes());
    }
    octets
}

/// Fills in a cluster's signal, which is its unit, and its latencies.
fn from_unit(octets: &mut [u8], unit: DescriptorType, output: u16, path_latency: u32) {
    put_u16(octets, 70, unit.0);
    put_u16(octets, 74, output);
    put_u32(octets, 76, path_latency);
    put_u32(octets, 80, path_latency);
}

/// A VIDEO_CLUSTER 0 of pictures in `format`, 30 a second.
fn video_cluster(format: StreamFormat) -> Vec<u8> {
    const FIXED: u16 = 133;
    let mut octets = named(
        usize::from(FIXED),
        DescriptorType::VIDEO_CLUSTER,
        0,
        "camera",
    );
    from_unit(
        &mut octets,
        DescriptorType::VIDEO_UNIT,
        0,
        PICTURE_PATH_LATENCY,
    );
    octets[84] = VideoClusterFormat::of_stream(format).map_or(0xff, |codec| codec.0);
    let (width, height) = match format.kind() {
        FormatKind::Cvf(atdecc::stream_format::Cvf::Mjpeg(picture)) => {
            (picture.width, picture.height)
        }
        _ => (1280, 720),
    };
    let size = u32::from(width) << 16 | u32::from(height);
    let lists: [(usize, Vec<u8>, u16); 5] = [
        (89, vec![0; 4], 1),
        (97, 30u32.to_be_bytes().to_vec(), 1),
        (103, vec![1, 1], 1),
        (111, size.to_be_bytes().to_vec(), 1),
        (117, vec![0; 2], 1),
    ];
    put_u32(&mut octets, 93, 30);
    octets[101..103].copy_from_slice(&[1, 1]);
    put_u32(&mut octets, 107, size);
    for (at, values, count) in lists {
        let offset = octets.len() as u16;
        put_u16(&mut octets, at, offset);
        put_u16(&mut octets, at + 2, count);
        octets.extend_from_slice(&values);
    }
    octets
}

/// The model of a call entity with no streams of its own.
pub fn plain_model(id: EntityId) -> EntityModel {
    let capabilities =
        EntityCapabilities::AEM_SUPPORTED | EntityCapabilities::VENDOR_UNIQUE_SUPPORTED;
    EntityModel::from_descriptors([
        (
            0,
            entity(id, PLAIN_MODEL_ID, capabilities, 0, TalkerCapabilities(0)),
        ),
        (0, configuration(&[])),
    ])
}

impl CallModel {
    /// Its descriptors, in one configuration.
    pub fn descriptors(&self) -> EntityModel {
        let mut talker = TalkerCapabilities::IMPLEMENTED | TalkerCapabilities::AUDIO_SOURCE;
        if self.picture.is_some() {
            talker |= TalkerCapabilities::VIDEO_SOURCE;
        }
        let capabilities = EntityCapabilities::AEM_SUPPORTED
            | EntityCapabilities::GPTP_SUPPORTED
            | EntityCapabilities::CLASS_A_SUPPORTED
            | EntityCapabilities::CLASS_B_SUPPORTED;
        let outputs = 1 + u16::from(self.picture.is_some());
        let mut counts = vec![
            (DescriptorType::AUDIO_UNIT, 1),
            (DescriptorType::STREAM_OUTPUT, outputs),
            (DescriptorType::AVB_INTERFACE, 1),
            (DescriptorType::CLOCK_SOURCE, 1),
            (DescriptorType::CLOCK_DOMAIN, 1),
        ];
        if self.picture.is_some() {
            counts.push((DescriptorType::VIDEO_UNIT, 1));
        }
        let mut octets = vec![
            entity(self.entity, self.model_id, capabilities, outputs, talker),
            configuration(&counts),
            self.interface(),
            self.stream(0, "sound", self.sound),
        ];
        octets.extend(self.clock());
        octets.extend(self.sound_descriptors());
        if let Some(picture) = self.picture {
            octets.push(self.stream(1, "pictures", picture));
            octets.extend(picture_descriptors(picture.format));
        }
        EntityModel::from_descriptors(octets.into_iter().map(|descriptor| (0, descriptor)))
    }

    /// The AUDIO_CLUSTERs of its sound.
    pub fn sound_clusters(&self) -> Vec<DescriptorKey> {
        (0..self.channels())
            .map(|index| DescriptorKey::new(0, DescriptorType::AUDIO_CLUSTER, index))
            .collect()
    }

    /// The VIDEO_CLUSTERs of its pictures.
    pub fn picture_clusters(&self) -> Vec<DescriptorKey> {
        self.picture
            .map(|_| DescriptorKey::new(0, DescriptorType::VIDEO_CLUSTER, 0))
            .into_iter()
            .collect()
    }

    fn channels(&self) -> u16 {
        match self.sound.format.kind() {
            FormatKind::Aaf(aaf) => aaf.channels,
            _ => 2,
        }
    }

    fn stream(&self, index: u16, name: &str, output: CallOutput) -> Vec<u8> {
        let flags = match output.class {
            SrClass::A => StreamFlags::CLASS_A,
            _ => StreamFlags::CLASS_B,
        };
        let formats = [output.format];
        let kind = DescriptorType::STREAM_OUTPUT;
        stream_descriptor(kind, index, name, flags, output.format, &formats)
    }

    fn interface(&self) -> Vec<u8> {
        let mut octets = named(98, DescriptorType::AVB_INTERFACE, 0, "port");
        octets[70..76].copy_from_slice(&self.mac.0);
        let flags = InterfaceFlags::GPTP_SUPPORTED | InterfaceFlags::SRP_SUPPORTED;
        put_u16(&mut octets, 76, flags.0);
        put_u16(&mut octets, 96, 1);
        octets
    }

    fn clock(&self) -> [Vec<u8>; 2] {
        let mut source = named(86, DescriptorType::CLOCK_SOURCE, 0, "internal");
        put_u16(&mut source, 72, ClockSourceType::INTERNAL.0);
        source[74..80].copy_from_slice(&self.mac.0);
        let mut domain = named(78, DescriptorType::CLOCK_DOMAIN, 0, "media clock");
        put_u16(&mut domain, 72, 76);
        put_u16(&mut domain, 74, 1);
        [source, domain]
    }

    /// AUDIO_UNIT 0 and its port, with a cluster for each channel.
    fn sound_descriptors(&self) -> Vec<Vec<u8>> {
        const RATE: SamplingRate = SamplingRate(48_000);
        let channels = self.channels();
        let mut unit = named(148, DescriptorType::AUDIO_UNIT, 0, "microphone");
        put_u16(&mut unit, 76, 1);
        put_u32(&mut unit, 136, RATE.0);
        put_u16(&mut unit, 140, 144);
        put_u16(&mut unit, 142, 1);
        put_u32(&mut unit, 144, RATE.0);
        let mappings: Vec<[u16; 4]> = (0..channels)
            .map(|channel| [0, channel, channel, 0])
            .collect();
        let mut octets = vec![
            unit,
            output_port(0, channels),
            map(DescriptorType::AUDIO_MAP, &mappings),
        ];
        octets.extend((0..channels).map(|channel| {
            let mut cluster = named(90, DescriptorType::AUDIO_CLUSTER, channel, "channel");
            from_unit(
                &mut cluster,
                DescriptorType::AUDIO_UNIT,
                channel,
                SOUND_PATH_LATENCY,
            );
            put_u16(&mut cluster, 84, 1);
            cluster[86] = AudioClusterFormat::MBLA.0;
            cluster
        }));
        octets
    }
}

/// VIDEO_UNIT 0 and its port, with the cluster of `format`.
fn picture_descriptors(format: StreamFormat) -> [Vec<u8>; 4] {
    let mut unit = named(136, DescriptorType::VIDEO_UNIT, 0, "camera");
    put_u16(&mut unit, 76, 1);
    put_u16(&mut unit, 78, 1);
    [
        unit,
        output_port(1, 1),
        map(DescriptorType::VIDEO_MAP, &[[1, 0, 0, 0]]),
        video_cluster(format),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calling::{MJPEG_720P, SOUND_CLASS_B};
    use crate::media_model::Direction;

    fn model(picture: bool) -> CallModel {
        let class = SrClass::B;
        CallModel {
            entity: EntityId(7),
            model_id: fresh_model_id(9),
            mac: MacAddress([2, 0, 0, 0, 0, 1]),
            sound: CallOutput {
                format: SOUND_CLASS_B,
                class,
            },
            picture: picture.then_some(CallOutput {
                format: MJPEG_720P,
                class,
            }),
        }
    }

    #[test]
    fn the_call_outputs_lead_to_clusters_that_state_their_latency() {
        let call = model(true);
        let descriptors = call.descriptors();
        let media = descriptors.media(0);
        assert!(media.undecoded.is_empty(), "{:?}", media.undecoded);
        let sound = media.stream_clusters(Direction::Output, 0).expect("sound");
        assert!(sound.mapped);
        assert_eq!(sound.clusters, [0, 1]);
        for cluster in &media.audio_clusters {
            assert_eq!(cluster.path_latency, SOUND_PATH_LATENCY);
            assert_eq!(cluster.format, AudioClusterFormat::MBLA);
        }
        let pictures = media
            .stream_clusters(Direction::Output, 1)
            .expect("pictures");
        assert!(pictures.mapped);
        assert_eq!(pictures.clusters, [0]);
        let cluster = &media.video_clusters[0];
        assert_eq!(cluster.path_latency, PICTURE_PATH_LATENCY);
        assert_eq!(cluster.format, VideoClusterFormat::MJPEG);
        assert_eq!(cluster.sizes, [cluster.current.frame_size]);
        assert_eq!(cluster.current.frame_size.width, 1280);
    }

    #[test]
    fn its_clusters_are_in_its_model() {
        for picture in [false, true] {
            let call = model(picture);
            let descriptors = call.descriptors();
            assert_eq!(call.sound_clusters().len(), 2);
            assert_eq!(call.picture_clusters().len(), usize::from(picture));
            for key in call.sound_clusters().iter().chain(&call.picture_clusters()) {
                let found =
                    descriptors.descriptor(key.configuration, key.descriptor_type, key.index);
                assert!(found.is_some(), "{key}");
            }
        }
    }

    #[test]
    fn a_plain_call_entity_has_one_empty_configuration() {
        let model = plain_model(EntityId(7));
        let entity = model.entity().expect("an ENTITY");
        assert_eq!(entity.entity_id, EntityId(7));
        assert_eq!(entity.configurations_count, 1);
        let configuration = model.configuration(0).expect("a CONFIGURATION");
        assert_eq!(configuration.descriptor_counts().count(), 0);
    }

    #[test]
    fn fresh_model_ids_differ() {
        assert_ne!(fresh_model_id(1), fresh_model_id(2));
        assert_ne!(fresh_model_id(0), PLAIN_MODEL_ID);
    }
}
