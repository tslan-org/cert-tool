//! The ATDECC controller, the entity model and the restarts, against a
//! small simulated entity that answers from descriptors.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use atdecc::aem::{AudioMapping, DynamicQuery, MappingChange, encode_response};
use atdecc::descriptor::{SamplingRate, aem_string};
use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    ClockIdentity, DescriptorType, EntityId, StreamFormat,
};
use tslan_cert_engine::atdecc::{
    ADP_DESTINATION, Atdecc, AtdeccError, Controllers, ETHERTYPE, Entity, collect_unsolicited,
    is_silent,
};
use tslan_cert_engine::atdecc_commands::{ACQUIRE_RELEASE, Availability, LOCK_UNLOCK, owner};
use tslan_cert_engine::entity_model::{DescriptorKey, EntityModel, read_model, read_summary};
use tslan_cert_engine::link_rate::{LinkRateError, link_rate_mbps};
use tslan_cert_engine::media_model::{
    AspectRatio, AudioCluster, AudioClusterFormat, Direction, FrameSize, Media, VideoCluster,
    VideoClusterFormat, VideoFormat, VideoMap, VideoMapping,
};
use tslan_cert_engine::model_responder::ModelResponder;
use tslan_cert_engine::pics::{Pics, Restart};
use tslan_cert_engine::restart::{Restarted, reboot, restart_and_wait};
use tslan_cert_engine::sim::{Emission, SimConfig, SimDevice, SimHarness};
use tslan_cert_engine::{
    Frame, Harness, MICROSECOND, MILLISECOND, MacAddress, Nanos, OperatorTask, PortIndex, Received,
    SECOND,
};

const ENTITY: EntityId = EntityId(0x0200_00ff_fe00_0099);
const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x99]);
const AAF_STEREO: u64 = 0x0205_0220_0080_6000;
const H264: u64 = 0x0302_0100_0000_0000;

/// Octets written at offsets, for a descriptor or a payload.
struct Octets(Vec<u8>);

impl Octets {
    fn descriptor(descriptor_type: DescriptorType, index: u16, length: usize) -> Self {
        Self(vec![0; length])
            .put(0, &descriptor_type.0.to_be_bytes())
            .word(2, index)
    }

    fn put(mut self, at: usize, octets: &[u8]) -> Self {
        self.0[at..at + octets.len()].copy_from_slice(octets);
        self
    }

    fn word(self, at: usize, value: u16) -> Self {
        self.put(at, &value.to_be_bytes())
    }

    fn long(self, at: usize, value: u32) -> Self {
        self.put(at, &value.to_be_bytes())
    }

    /// A list at the end, with its offset and count written where given.
    fn list(mut self, offset_at: usize, count_at: usize, count: u16, octets: &[u8]) -> Self {
        let offset = self.0.len() as u16;
        self.0.extend_from_slice(octets);
        self.word(offset_at, offset).word(count_at, count)
    }
}

fn entity_descriptor(available_index: u32) -> Vec<u8> {
    Octets::descriptor(DescriptorType::ENTITY, 0, 312)
        .put(4, &ENTITY.to_bytes())
        .long(36, available_index)
        .put(48, b"studio")
        .word(308, 1)
        .0
}

fn configuration(counts: &[(DescriptorType, u16)]) -> Vec<u8> {
    let entries: Vec<u8> = counts
        .iter()
        .flat_map(|(descriptor_type, count)| [descriptor_type.0, *count])
        .flat_map(u16::to_be_bytes)
        .collect();
    let configuration = Octets::descriptor(DescriptorType::CONFIGURATION, 0, 74)
        .word(70, counts.len() as u16)
        .word(72, 74);
    let mut octets = configuration.0;
    octets.extend(entries);
    octets
}

fn stream(descriptor_type: DescriptorType, index: u16, format: u64) -> Vec<u8> {
    Octets::descriptor(descriptor_type, index, 132)
        .put(74, &format.to_be_bytes())
        .list(82, 84, 1, &format.to_be_bytes())
        .0
}

fn stream_port(index: u16, clusters: (u16, u16), maps: (u16, u16)) -> Vec<u8> {
    Octets::descriptor(DescriptorType::STREAM_PORT_OUTPUT, index, 20)
        .word(12, clusters.0)
        .word(14, clusters.1)
        .word(16, maps.0)
        .word(18, maps.1)
        .0
}

fn audio_cluster(index: u16) -> Vec<u8> {
    Octets::descriptor(DescriptorType::AUDIO_CLUSTER, index, 90)
        .put(4, b"mic")
        .word(70, DescriptorType::INTERNAL_PORT_OUTPUT.0)
        .word(72, 7)
        .word(74, 1)
        .long(76, 125_000)
        .long(80, 20_833)
        .word(84, 2)
        .put(86, &[0x40, 3])
        .word(88, 0x0102)
        .0
}

fn video_cluster(index: u16, format: VideoClusterFormat) -> Vec<u8> {
    Octets::descriptor(DescriptorType::VIDEO_CLUSTER, index, 133)
        .put(4, b"camera")
        .word(70, DescriptorType::EXTERNAL_PORT_INPUT.0)
        .word(72, 3)
        .long(76, 8_000_000)
        .long(80, 16_000_000)
        .put(84, &[format.0])
        .long(85, 0x0a0b_0c0d)
        .long(93, 30)
        .put(101, &[1, 1])
        .long(107, 1920 << 16 | 1080)
        .word(115, 5)
        .list(89, 91, 1, &0x0a0b_0c0d_u32.to_be_bytes())
        .list(97, 99, 2, &[0, 0, 0, 30, 0, 0, 0, 60])
        .list(103, 105, 2, &[1, 1, 4, 3])
        .list(
            111,
            113,
            2,
            &[0x07, 0x80, 0x04, 0x38, 0x05, 0x00, 0x02, 0xd0],
        )
        .list(117, 119, 1, &[0, 5])
        .0
}

/// A camera: AUDIO_UNIT 0 with a mapped stream output, and VIDEO_UNIT 0
/// with two H.264 and MJPEG clusters, its stream mapped by none.
fn camera() -> Vec<Vec<u8>> {
    let unit = |descriptor_type, length, port| {
        Octets::descriptor(descriptor_type, 0, length)
            .word(76, 1)
            .word(78, port)
    };
    vec![
        entity_descriptor(1),
        configuration(&[
            (DescriptorType::AUDIO_UNIT, 1),
            (DescriptorType::VIDEO_UNIT, 1),
            (DescriptorType::STREAM_OUTPUT, 2),
        ]),
        unit(DescriptorType::AUDIO_UNIT, 144, 0)
            .long(136, 48_000)
            .list(140, 142, 1, &48_000_u32.to_be_bytes())
            .0,
        unit(DescriptorType::VIDEO_UNIT, 136, 1).0,
        stream(DescriptorType::STREAM_OUTPUT, 0, H264),
        stream(DescriptorType::STREAM_OUTPUT, 1, AAF_STEREO),
        stream_port(0, (2, 4), (1, 0)),
        stream_port(1, (2, 8), (0, 0)),
        audio_cluster(4),
        audio_cluster(5),
        Octets::descriptor(DescriptorType::AUDIO_MAP, 0, 8)
            .list(4, 6, 1, &[0, 1, 0, 0, 0, 1, 0, 0])
            .0,
        video_cluster(8, VideoClusterFormat::MJPEG),
        video_cluster(9, VideoClusterFormat::H264),
    ]
}

fn model(descriptors: Vec<Vec<u8>>) -> EntityModel {
    EntityModel::from_descriptors(descriptors.into_iter().map(|octets| (0, octets)))
}

/// How the device takes REBOOT.
#[derive(Clone, Copy)]
struct Reboot {
    /// Whether it answers it.
    answers: bool,
    /// When it goes after it, and for how long; `None` never goes.
    gone: Option<(Nanos, Nanos)>,
}

type Scripted = VecDeque<(AemCommandType, AemStatus, Vec<u8>)>;

/// An entity that answers from a model, and other commands as scripted.
struct Device {
    responder: Rc<RefCell<ModelResponder>>,
    /// The answers to commands the responder does not know, in order.
    script: Scripted,
    /// The scripted commands' payloads, as they came.
    asked: Rc<RefCell<Vec<Vec<u8>>>>,
    reboot: Reboot,
    /// It is gone from the first of these to the second.
    away: Option<(Nanos, Nanos)>,
}

impl Device {
    fn new(descriptors: Vec<Vec<u8>>) -> Self {
        Self {
            responder: Rc::new(RefCell::new(ModelResponder::new(
                ENTITY,
                model(descriptors),
            ))),
            script: Scripted::new(),
            asked: Rc::default(),
            reboot: Reboot {
                answers: true,
                gone: None,
            },
            away: None,
        }
    }

    fn harness(self) -> SimHarness {
        SimHarness::new(Box::new(self), SimConfig::default())
    }

    fn away(&mut self, now: Nanos) -> bool {
        let Some((from, to)) = self.away else {
            return false;
        };
        if now >= to {
            self.away = None;
            self.responder.borrow_mut().model = model(vec![entity_descriptor(0)]);
        }
        (from..to).contains(&now)
    }

    fn leave(&mut self, now: Nanos) {
        self.away = self
            .reboot
            .gone
            .map(|(after, time)| (now + after, now + after + time));
    }

    fn answer(&mut self, now: Nanos, frame: &Frame) -> Option<Vec<u8>> {
        let command = AemPdu::decode(&frame.payload).ok()?;
        let respond = |status, payload: &[u8]| {
            let mut out = vec![0; 1500];
            let answer = AemPdu { payload, ..command };
            let length = encode_response(&answer, status, &mut out).expect("a response");
            out.truncate(length);
            out
        };
        if command.command_type == AemCommandType::REBOOT {
            self.leave(now);
            return self
                .reboot
                .answers
                .then(|| respond(AemStatus::SUCCESS, command.payload));
        }
        if let Some((expected, _, _)) = self.script.front()
            && *expected == command.command_type
        {
            let (_, status, payload) = self.script.pop_front()?;
            self.asked.borrow_mut().push(command.payload.to_vec());
            return Some(respond(status, &payload));
        }
        self.responder.borrow_mut().answer(&Received {
            time: now,
            frame: frame.clone(),
        })
    }
}

impl SimDevice for Device {
    fn mac(&self, _port: PortIndex) -> MacAddress {
        DEVICE
    }

    fn poll_timeout(&self) -> Option<Nanos> {
        None
    }

    fn handle_timeout(&mut self, _now: Nanos, _out: &mut Vec<Emission>) {}

    fn handle_frame(
        &mut self,
        now: Nanos,
        _port: PortIndex,
        frame: &Frame,
        out: &mut Vec<Emission>,
    ) {
        if self.away(now) {
            return;
        }
        let discover = Adpdu::decode(&frame.payload)
            .is_ok_and(|adpdu| adpdu.message_type == AdpMessageType::ENTITY_DISCOVER);
        let (destination, payload) = if discover {
            let available = Adpdu {
                message_type: AdpMessageType::ENTITY_AVAILABLE,
                entity_id: ENTITY,
                ..Adpdu::default()
            };
            (
                ADP_DESTINATION,
                available.to_bytes().expect("an ADPDU").to_vec(),
            )
        } else {
            let Some(answer) = self.answer(now, frame) else {
                return;
            };
            (frame.source, answer)
        };
        out.push(Emission {
            port: 0,
            frame: Frame {
                destination,
                source: DEVICE,
                ethertype: ETHERTYPE,
                payload,
            },
            delay: 50 * MICROSECOND,
            token: None,
        });
    }

    fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

    fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}

    fn ask_operator(&mut self, now: Nanos, _task: OperatorTask) -> bool {
        self.leave(now);
        true
    }
}

#[test]
fn reads_the_whole_model_and_what_its_units_lead_to() {
    let device = Device::new(camera());
    let responder = device.responder.clone();
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    let read = read_model(&mut atdecc, &mut harness, 0).expect("a model");
    assert_eq!(read, model(camera()));
    assert_eq!(read.count(0, DescriptorType::STREAM_OUTPUT), 2);
    let reads = responder.borrow().reads.clone();
    assert_eq!(reads.len(), camera().len(), "each descriptor once");
    assert!(
        reads
            .iter()
            .all(|read| read.controller == atdecc.controller_id())
    );

    let summary = read_summary(&mut atdecc, &mut harness, 0).expect("a summary");
    assert_eq!(summary.entity_id, ENTITY);
    assert_eq!(summary.entity_name, "studio");
    assert_eq!(summary.count(DescriptorType::VIDEO_UNIT), 1);
}

#[test]
fn a_descriptor_that_does_not_read_is_kept_as_failed() {
    let mut descriptors = camera();
    descriptors.pop();
    let mut harness = Device::new(descriptors).harness();
    let mut atdecc = Atdecc::new(&harness);
    let read = read_model(&mut atdecc, &mut harness, 0).expect("a model");
    assert_eq!(read.failed.len(), 1, "{:?}", read.failed);
    let failed = &read.failed[0];
    assert_eq!(
        failed.key,
        DescriptorKey::new(0, DescriptorType::VIDEO_CLUSTER, 9)
    );
    assert!(matches!(
        failed.error,
        AtdeccError::Refused { status, .. } if status == AemStatus::NO_SUCH_DESCRIPTOR.0
    ));
    assert!(!read.cut_short);
}

#[test]
fn decodes_the_clusters_at_the_offsets_of_the_standard() {
    let audio = AudioCluster::decode(&audio_cluster(4)).expect("an AUDIO_CLUSTER");
    assert_eq!((audio.index, audio.name.as_str()), (4, "mic"));
    assert_eq!(
        audio.signal.descriptor_type,
        DescriptorType::INTERNAL_PORT_OUTPUT
    );
    assert_eq!((audio.signal.index, audio.signal.output), (7, 1));
    assert_eq!((audio.path_latency, audio.block_latency), (125_000, 20_833));
    assert_eq!(audio.channel_count, 2);
    assert_eq!(audio.format, AudioClusterFormat::MBLA);
    assert_eq!(audio.aes3_data_type, Some((3, 0x0102)));
    let short = AudioCluster::decode(&audio_cluster(4)[..87]).expect("the 2013 form");
    assert_eq!(short.aes3_data_type, None);
    assert!(AudioCluster::decode(&audio_cluster(4)[..86]).is_err());

    let octets = video_cluster(9, VideoClusterFormat::H264);
    let video = VideoCluster::decode(&octets).expect("a VIDEO_CLUSTER");
    assert_eq!(video.format, VideoClusterFormat::H264);
    assert_eq!(
        (video.path_latency, video.block_latency),
        (8_000_000, 16_000_000)
    );
    let full = FrameSize {
        width: 1920,
        height: 1080,
    };
    let square = AspectRatio {
        width: 1,
        height: 1,
    };
    assert_eq!(
        video.current,
        VideoFormat {
            format_specific: 0x0a0b_0c0d,
            aspect_ratio: square,
            color_space: 5,
            frame_size: full,
        }
    );
    assert_eq!(video.current_sampling_rate, SamplingRate(30));
    assert_eq!(video.format_specifics, [0x0a0b_0c0d]);
    assert_eq!(video.sampling_rates, [SamplingRate(30), SamplingRate(60)]);
    assert_eq!(
        video.aspect_ratios,
        [
            square,
            AspectRatio {
                width: 4,
                height: 3
            }
        ]
    );
    assert_eq!(
        video.sizes,
        [
            full,
            FrameSize {
                width: 1280,
                height: 720
            }
        ]
    );
    assert_eq!(video.color_spaces, [5]);
    assert!(VideoCluster::decode(&octets[..octets.len() - 1]).is_err());
}

#[test]
fn a_video_map_gives_its_mappings() {
    let octets = Octets::descriptor(DescriptorType::VIDEO_MAP, 3, 8)
        .list(4, 6, 1, &[0, 1, 0, 2, 0, 3, 0, 4])
        .0;
    let map = VideoMap::decode(&octets).expect("a VIDEO_MAP");
    assert_eq!(map.index, 3);
    assert_eq!(
        map.mappings,
        [VideoMapping {
            stream_index: 1,
            program_stream: 2,
            elementary_stream: 3,
            cluster_offset: 4,
        }]
    );
    assert!(VideoMap::decode(&octets[..15]).is_err());
}

#[test]
fn finds_a_streams_clusters_and_the_units_that_go_together() {
    let mut media = model(camera()).media(0);
    assert_eq!(media.undecoded, []);
    assert_eq!(media.audio_units[0].sampling_rates, [SamplingRate(48_000)]);
    let audio = media
        .stream_clusters(Direction::Output, 1)
        .expect("a mapped stream");
    assert_eq!((audio.media, audio.unit, audio.port), (Media::Audio, 0, 0));
    assert_eq!((audio.clusters, audio.mapped), (vec![5], true));
    let video = media
        .stream_clusters(Direction::Output, 0)
        .expect("the only H.264 cluster");
    assert_eq!((video.port, video.clusters), (1, vec![9]));
    assert!(!video.mapped);
    let pairs = media.unit_pairs();
    assert_eq!(pairs.len(), 1);
    assert_eq!((pairs[0].index, pairs[0].direction), (0, Direction::Output));
    assert_eq!(
        (&pairs[0].audio_streams, &pairs[0].video_streams),
        (&vec![1], &vec![0])
    );

    media.set_video_mappings(
        Direction::Output,
        1,
        vec![VideoMapping {
            stream_index: 0,
            program_stream: 0,
            elementary_stream: 0,
            cluster_offset: 0,
        }],
    );
    let mapped = media
        .stream_clusters(Direction::Output, 0)
        .expect("a mapped stream");
    assert_eq!((mapped.clusters, mapped.mapped), (vec![8], true));
}

#[test]
fn two_clusters_of_a_codec_settle_nothing_without_a_mapping() {
    let mut descriptors = camera();
    descriptors.pop();
    descriptors.pop();
    descriptors.push(video_cluster(8, VideoClusterFormat::H264));
    descriptors.push(video_cluster(9, VideoClusterFormat::H264));
    let media = model(descriptors).media(0);
    assert_eq!(media.stream_clusters(Direction::Output, 0), None);
}

#[test]
fn sends_the_commands_the_standard_describes() {
    let mut device = Device::new(camera());
    let other = EntityId(0x0274_736c_c700_0002);
    let target = |descriptor_type: DescriptorType, index: u16| {
        [descriptor_type.0.to_be_bytes(), index.to_be_bytes()].concat()
    };
    let format = VideoFormat {
        format_specific: 1,
        aspect_ratio: AspectRatio {
            width: 1,
            height: 1,
        },
        color_space: 5,
        frame_size: FrameSize {
            width: 1280,
            height: 720,
        },
    };
    let format_octets = [0, 0, 0, 1, 1, 1, 0, 5, 5, 0, 2, 0xd0];
    let video_map = |parts: u16, map: u16| {
        let mut payload = target(DescriptorType::STREAM_PORT_OUTPUT, 1);
        for field in [map, parts, 1, 0, map, 0, 0, 1] {
            payload.extend(field.to_be_bytes());
        }
        payload
    };
    device.script = [
        (
            AemCommandType::LOCK_ENTITY,
            AemStatus::ENTITY_LOCKED,
            [&[0; 4][..], &other.to_bytes(), &[0; 4]].concat(),
        ),
        (AemCommandType::LOCK_ENTITY, AemStatus::SUCCESS, vec![0; 16]),
        (
            AemCommandType::GET_VIDEO_FORMAT,
            AemStatus::SUCCESS,
            [
                target(DescriptorType::VIDEO_CLUSTER, 9),
                format_octets.to_vec(),
            ]
            .concat(),
        ),
        (
            AemCommandType::SET_VIDEO_FORMAT,
            AemStatus::NOT_SUPPORTED,
            Vec::new(),
        ),
        (
            AemCommandType::GET_VIDEO_MAP,
            AemStatus::SUCCESS,
            video_map(2, 0),
        ),
        (
            AemCommandType::GET_VIDEO_MAP,
            AemStatus::SUCCESS,
            video_map(2, 1),
        ),
        (
            AemCommandType::GET_SAMPLING_RATE,
            AemStatus::SUCCESS,
            [
                target(DescriptorType::AUDIO_UNIT, 0),
                48_000_u32.to_be_bytes().to_vec(),
            ]
            .concat(),
        ),
        (
            AemCommandType::GET_STREAM_FORMAT,
            AemStatus::SUCCESS,
            [
                target(DescriptorType::STREAM_OUTPUT, 0),
                H264.to_be_bytes().to_vec(),
            ]
            .concat(),
        ),
    ]
    .into();
    let asked = device.asked.clone();
    let mut harness = device.harness();
    let harness = &mut harness;
    let mut atdecc = Atdecc::new(harness);

    let locked = atdecc
        .lock_entity(harness, 0, DescriptorType::ENTITY, 0, false)
        .expect("an answer");
    assert_eq!(locked.status, AemStatus::ENTITY_LOCKED);
    assert_eq!(owner(&locked.payload), Some(other));
    assert!(
        atdecc
            .lock_entity(harness, 0, DescriptorType::ENTITY, 0, true)
            .is_ok_and(|answer| answer.succeeded())
    );
    assert_eq!(atdecc.video_format(harness, 0, 9), Ok(format));
    let refused = atdecc
        .set_video_format(harness, 0, 9, &format)
        .expect("an answer");
    assert_eq!(refused.status, AemStatus::NOT_SUPPORTED);
    let maps = atdecc
        .video_maps(harness, 0, DescriptorType::STREAM_PORT_OUTPUT, 1)
        .expect("two parts");
    assert_eq!(maps.len(), 2);
    assert_eq!((maps[1][0].stream_index, maps[1][0].cluster_offset), (1, 1));
    assert_eq!(
        atdecc.sampling_rate(harness, 0, DescriptorType::AUDIO_UNIT, 0),
        Ok(SamplingRate(48_000))
    );
    assert_eq!(
        atdecc.stream_format(harness, 0, DescriptorType::STREAM_OUTPUT, 0),
        Ok(StreamFormat(H264))
    );
    assert!(
        atdecc
            .entity_available(harness, 0)
            .is_ok_and(|answer| answer.succeeded())
    );

    let asked = asked.borrow();
    assert_eq!(asked[0], [0; 16]);
    assert_eq!(asked[1][..4], LOCK_UNLOCK.to_be_bytes());
    assert_eq!(asked[2], target(DescriptorType::VIDEO_CLUSTER, 9));
    assert_eq!(asked[3][4..], format_octets);
    assert_eq!(asked[5][4..], [0, 1, 0, 0]);
    assert_eq!(asked[6], target(DescriptorType::AUDIO_UNIT, 0));
}

#[test]
fn sends_the_audio_commands_the_standard_describes() {
    let mut device = Device::new(camera());
    let port = (DescriptorType::STREAM_PORT_INPUT, 2);
    let start = |(descriptor_type, index): (DescriptorType, u16)| {
        [descriptor_type.0.to_be_bytes(), index.to_be_bytes()].concat()
    };
    let words = |fields: &[u16]| -> Vec<u8> {
        fields
            .iter()
            .flat_map(|field| field.to_be_bytes())
            .collect()
    };
    let audio_map = |map: u16, mappings: &[u16]| {
        let count = mappings.len() as u16 / 4;
        let mut payload = start(port);
        payload.extend(words(&[map, 2, count, 0]));
        payload.extend(words(mappings));
        payload
    };
    let unit = (DescriptorType::AUDIO_UNIT, 1);
    let rate = [start(unit), 96_000_u32.to_be_bytes().to_vec()].concat();
    let output = (DescriptorType::STREAM_OUTPUT, 0);
    let format = [start(output), AAF_STEREO.to_be_bytes().to_vec()].concat();
    let mapping = AudioMapping {
        stream_index: 3,
        stream_channel: 1,
        cluster_offset: 4,
        cluster_channel: 0,
    };
    let change = [start(port), words(&[1, 0, 3, 1, 4, 0])].concat();
    device.script = [
        (
            AemCommandType::GET_AUDIO_MAP,
            AemStatus::SUCCESS,
            audio_map(0, &[3, 1, 4, 0]),
        ),
        (
            AemCommandType::GET_AUDIO_MAP,
            AemStatus::SUCCESS,
            audio_map(1, &[]),
        ),
        (
            AemCommandType::REMOVE_AUDIO_MAPPINGS,
            AemStatus::SUCCESS,
            change.clone(),
        ),
        (
            AemCommandType::ADD_AUDIO_MAPPINGS,
            AemStatus::BAD_ARGUMENTS,
            change.clone(),
        ),
        (
            AemCommandType::SET_SAMPLING_RATE,
            AemStatus::SUCCESS,
            rate.clone(),
        ),
        (
            AemCommandType::SET_STREAM_FORMAT,
            AemStatus::SUCCESS,
            format.clone(),
        ),
        (
            AemCommandType::SET_STREAM_FORMAT,
            AemStatus::STREAM_IS_RUNNING,
            format.clone(),
        ),
    ]
    .into();
    let asked = device.asked.clone();
    let mut harness = device.harness();
    let harness = &mut harness;
    let mut atdecc = Atdecc::new(harness);

    assert_eq!(
        atdecc.audio_maps(harness, 0, port.0, port.1),
        Ok(vec![vec![mapping], Vec::new()])
    );
    let removed = atdecc
        .change_audio_mappings(
            harness,
            0,
            MappingChange::Remove,
            port.0,
            port.1,
            &[mapping],
        )
        .expect("an answer");
    assert!(removed.succeeded());
    let refused = atdecc
        .change_audio_mappings(harness, 0, MappingChange::Add, port.0, port.1, &[mapping])
        .expect("an answer");
    assert_eq!(refused.status, AemStatus::BAD_ARGUMENTS);
    assert!(
        atdecc
            .set_sampling_rate(harness, 0, unit.0, unit.1, SamplingRate(96_000))
            .is_ok_and(|answer| answer.succeeded())
    );
    let wanted = StreamFormat(AAF_STEREO);
    assert_eq!(
        atdecc.set_stream_format(harness, 0, output.0, output.1, wanted),
        Ok(wanted)
    );
    assert_eq!(
        atdecc.set_stream_format(harness, 0, output.0, output.1, wanted),
        Err(AtdeccError::Refused {
            command: "SET_STREAM_FORMAT",
            status: AemStatus::STREAM_IS_RUNNING.0,
        })
    );

    let asked = asked.borrow();
    assert_eq!(asked[0], [start(port), vec![0; 4]].concat());
    assert_eq!(asked[1], [start(port), vec![0, 1, 0, 0]].concat());
    assert_eq!(asked[2], change);
    assert_eq!(asked[3], change);
    assert_eq!(asked[4], rate);
    assert_eq!(asked[5], format);
}

#[test]
fn reads_what_the_entity_advertises_now() {
    let mut harness = Device::new(camera()).harness();
    let mut atdecc = Atdecc::new(&harness);
    let advertised = atdecc.advertisement(&mut harness, 0).expect("an answer");
    assert_eq!(advertised.entity_id, ENTITY);
    assert_eq!(advertised.association_id, 0);
}

#[test]
fn sorts_the_notifications_by_controller_and_gives_the_rest_back() {
    let device = Device::new(camera());
    let responder = device.responder.clone();
    let mut harness = device.harness();
    let mut controllers = Controllers::new(&harness, 3);
    let entity = controllers.entity(&mut harness, 0).expect("an entity");
    for controller in controllers.iter_mut() {
        controller
            .register_unsolicited(&mut harness, 0)
            .expect("registered");
    }
    controllers[1]
        .deregister_unsolicited(&mut harness, 0)
        .expect("deregistered");
    let ids = controllers.ids();
    assert!(responder.borrow().is_registered(ids[0]));
    assert!(!responder.borrow().is_registered(ids[1]));
    assert!(ids.iter().all(|id| !is_silent(*id)));
    assert!(
        Controllers::silent(&harness, 2)
            .ids()
            .iter()
            .all(|id| is_silent(*id))
    );

    let notification = |controller: EntityId, unsolicited: bool| {
        let pdu = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_RESPONSE,
                status: 0,
                target_entity_id: ENTITY,
                controller_entity_id: controller,
                sequence_id: 5,
            },
            unsolicited,
            controller_request: false,
            command_type: AemCommandType::SET_NAME,
            payload: &[1, 2],
        };
        let mut out = vec![0; 64];
        let length = pdu.encode(&mut out).expect("a response");
        out.truncate(length);
        let now = harness.now();
        (
            0,
            Received {
                time: now,
                frame: Frame {
                    destination: harness.mac(0),
                    source: DEVICE,
                    ethertype: ETHERTYPE,
                    payload: out,
                },
            },
        )
    };
    let frames = vec![
        notification(ids[2], true),
        notification(ids[0], true),
        notification(ids[2], false),
        notification(ids[2], true),
        notification(EntityId(77), true),
    ];
    harness.give_back(frames);
    let until = harness.now() + SECOND;
    let collected =
        collect_unsolicited(&mut harness, 0, until, entity.id, &ids).expect("the harness works");
    let counts: Vec<usize> = collected.iter().map(Vec::len).collect();
    assert_eq!(counts, [1, 0, 2]);
    assert_eq!(collected[0][0].command_type, AemCommandType::SET_NAME);
    assert_eq!(collected[0][0].payload, [1, 2]);
    let until = harness.now() + SECOND;
    let mut left = 0;
    while harness.receive(until).expect("the harness works").is_some() {
        left += 1;
    }
    assert_eq!(left, 2);
}

fn restarted(reboot: Reboot, restart: Restart) -> Restarted {
    let mut device = Device::new(vec![entity_descriptor(9)]);
    device.reboot = reboot;
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    restart_and_wait(&mut atdecc, &mut harness, 0, restart).expect("a restart")
}

#[test]
fn waits_until_the_entity_has_gone_and_is_back() {
    let slow = Reboot {
        answers: true,
        gone: Some((SECOND, 5 * SECOND)),
    };
    for restart in [Restart::AtdeccReboot, Restart::Operator] {
        let seen = restarted(slow, restart);
        let asked = seen.restarting.asked;
        let gone = seen.gone.expect("it went");
        let back = seen.back.expect("it came back");
        assert!(gone > asked && gone < asked + 2 * SECOND);
        assert!(back >= asked + 5 * SECOND && back < asked + 8 * SECOND);
    }
}

#[test]
fn an_unanswered_reboot_counts_as_a_restart() {
    let silent = Reboot {
        answers: false,
        gone: Some((0, 3 * SECOND)),
    };
    let seen = restarted(silent, Restart::AtdeccReboot);
    assert_eq!(seen.gone, Some(seen.restarting.asked));
    assert!(seen.back.is_some());

    let mut device = Device::new(vec![entity_descriptor(9)]);
    device.reboot = silent;
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    assert_eq!(reboot(&mut atdecc, &mut harness, 0), Ok(false));
}

#[test]
fn tells_a_fast_restart_by_the_available_index() {
    let fast = Reboot {
        answers: true,
        gone: Some((SECOND, 50 * MILLISECOND)),
    };
    let seen = restarted(fast, Restart::AtdeccReboot);
    assert!(seen.gone.is_some() && seen.back.is_some());
}

#[test]
fn tells_a_restart_that_did_not_come_or_did_not_end() {
    let stays = Reboot {
        answers: true,
        gone: None,
    };
    let seen = restarted(stays, Restart::AtdeccReboot);
    assert_eq!(seen.gone, None);
    assert!(seen.back.is_some());
    let never_back = Reboot {
        answers: true,
        gone: Some((SECOND, 100_000 * SECOND)),
    };
    let seen = restarted(never_back, Restart::AtdeccReboot);
    assert!(seen.gone.is_some());
    assert_eq!(seen.back, None);
}

#[test]
fn a_responder_answers_names_and_logs_the_reads_it_refuses() {
    let device = Device::new(camera());
    let responder = device.responder.clone();
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    let mut name = |atdecc: &mut Atdecc, descriptor_type, index| {
        let octets = atdecc
            .name(&mut harness, 0, 0, descriptor_type, index, 0)
            .expect("a name");
        aem_string(&octets).to_owned()
    };
    assert_eq!(name(&mut atdecc, DescriptorType::AUDIO_CLUSTER, 4), "mic");
    assert_eq!(name(&mut atdecc, DescriptorType::ENTITY, 0), "studio");
    let missing = atdecc.read_descriptor(&mut harness, 0, 0, DescriptorType::MATRIX, 3);
    assert!(matches!(missing, Err(AtdeccError::Refused { .. })));
    let reads = responder.borrow().reads.clone();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].status, AemStatus::NO_SUCH_DESCRIPTOR);
    assert_eq!(
        reads[0].descriptor,
        DescriptorKey::new(0, DescriptorType::MATRIX, 3)
    );

    let mut empty = Device::new(Vec::new()).harness();
    let mut atdecc = Atdecc::new(&empty);
    let refused = atdecc.read_descriptor(&mut empty, 0, 0, DescriptorType::ENTITY, 0);
    assert!(matches!(
        refused,
        Err(AtdeccError::Refused { status, .. }) if status == AemStatus::NOT_IMPLEMENTED.0
    ));
}

#[test]
fn the_pics_and_the_port_settle_the_link_rate_together() {
    let rate = |pics_rate: u32, port_rate: Option<u32>| {
        let harness = SimHarness::new(
            Box::new(Device::new(Vec::new())),
            SimConfig {
                link_rate_mbps: port_rate,
                ..SimConfig::default()
            },
        );
        let mut pics = Pics::default();
        pics.video.link_rate_mbps = pics_rate;
        link_rate_mbps(&harness, &pics, 0)
    };
    assert_eq!(rate(1000, None), Ok(1000));
    assert_eq!(rate(0, Some(100)), Ok(100));
    assert_eq!(rate(1000, Some(1000)), Ok(1000));
    assert_eq!(
        rate(1000, Some(100)),
        Err(LinkRateError::Differ {
            pics: 1000,
            port: 100
        })
    );
    assert_eq!(rate(0, None), Err(LinkRateError::Unknown));
}

#[test]
fn a_second_controller_shares_the_entity_it_is_given() {
    let mut harness = Device::new(camera()).harness();
    let mut second = Atdecc::new(&harness).with_controller(EntityId(5));
    second.assume_entity(
        0,
        Entity {
            id: ENTITY,
            mac: DEVICE,
            interface: 0,
        },
    );
    assert!(second.register_unsolicited(&mut harness, 0).is_ok());
}

#[test]
fn sends_the_commands_that_change_an_entity() {
    let mut device = Device::new(camera());
    let holder = EntityId(0x0274_736c_c700_0002);
    let of = |descriptor_type: DescriptorType, index: u16, rest: &[u8]| {
        [
            &descriptor_type.0.to_be_bytes()[..],
            &index.to_be_bytes(),
            rest,
        ]
        .concat()
    };
    let domain = of(DescriptorType::CLOCK_DOMAIN, 0, &[0, 3, 0, 0]);
    let output = of(DescriptorType::STREAM_OUTPUT, 1, &[]);
    let transit = [&output[..], &2_000_000_u64.to_be_bytes()].concat();
    let clock = 0x0200_00ff_fe00_0001_u64;
    let success = |command, payload: Vec<u8>| (command, AemStatus::SUCCESS, payload);
    device.script = [
        (
            AemCommandType::ACQUIRE_ENTITY,
            AemStatus::ENTITY_ACQUIRED,
            [&[0; 4][..], &holder.to_bytes(), &[0; 4]].concat(),
        ),
        success(AemCommandType::GET_CONFIGURATION, vec![0, 0, 0, 2]),
        (
            AemCommandType::SET_CONFIGURATION,
            AemStatus::STREAM_IS_RUNNING,
            vec![0, 0, 0, 2],
        ),
        success(AemCommandType::GET_CLOCK_SOURCE, domain.clone()),
        success(AemCommandType::SET_CLOCK_SOURCE, domain.clone()),
        success(AemCommandType::START_STREAMING, output.clone()),
        success(AemCommandType::STOP_STREAMING, output.clone()),
        success(AemCommandType::GET_MAX_TRANSIT_TIME, transit.clone()),
        success(AemCommandType::SET_MAX_TRANSIT_TIME, transit.clone()),
        success(
            AemCommandType::GET_AS_PATH,
            [&[0, 0, 0, 1][..], &clock.to_be_bytes()].concat(),
        ),
    ]
    .into();
    let asked = device.asked.clone();
    let mut harness = device.harness();
    let harness = &mut harness;
    let mut atdecc = Atdecc::new(harness);

    let acquired = atdecc
        .acquire_entity(harness, 0, DescriptorType::ENTITY, 0, ACQUIRE_RELEASE)
        .expect("an answer");
    assert_eq!(acquired.status, AemStatus::ENTITY_ACQUIRED);
    assert_eq!(owner(&acquired.payload), Some(holder));
    assert_eq!(atdecc.configuration(harness, 0), Ok(2));
    let refused = atdecc.set_configuration(harness, 0, 2).expect("an answer");
    assert_eq!(refused.status, AemStatus::STREAM_IS_RUNNING);
    assert_eq!(atdecc.clock_source(harness, 0, 0), Ok(3));
    assert!(
        atdecc
            .set_clock_source(harness, 0, 0, 3)
            .is_ok_and(|answer| answer.succeeded())
    );
    for start in [true, false] {
        let answer = atdecc.set_streaming(harness, 0, DescriptorType::STREAM_OUTPUT, 1, start);
        assert!(answer.is_ok_and(|answer| answer.succeeded()));
    }
    assert_eq!(atdecc.max_transit_time(harness, 0, 1), Ok(2_000_000));
    assert!(
        atdecc
            .set_max_transit_time(harness, 0, 1, 2_000_000)
            .is_ok_and(|answer| answer.succeeded())
    );
    assert_eq!(
        atdecc.as_path(harness, 0, 0),
        Ok(vec![ClockIdentity(clock)])
    );

    let asked = asked.borrow();
    assert_eq!(asked[0][..4], ACQUIRE_RELEASE.to_be_bytes());
    assert_eq!(asked[0][4..], [0; 12]);
    assert_eq!(asked[1], []);
    assert_eq!(asked[2], [0, 0, 0, 2]);
    assert_eq!(asked[3], domain[..4]);
    assert_eq!(asked[4], domain);
    assert_eq!(asked[5], output);
    assert_eq!(asked[6], output);
    assert_eq!(asked[7], output);
    assert_eq!(asked[8], transit);
    assert_eq!(asked[9][..2], [0, 0]);
}

#[test]
fn a_registration_ends_and_availability_reads_back() {
    let device = Device::new(camera());
    let responder = device.responder.clone();
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    assert_eq!(atdecc.register_unsolicited(&mut harness, 0), Ok(()));
    assert!(responder.borrow().is_registered(atdecc.controller_id()));
    assert_eq!(atdecc.deregister_unsolicited(&mut harness, 0), Ok(()));
    assert!(!responder.borrow().is_registered(atdecc.controller_id()));

    let held = Availability {
        flags: Availability::ENTITY_LOCKED,
        acquired_by: EntityId(0),
        locked_by: EntityId(7),
    };
    assert_eq!(Availability::decode(&held.encode()), Some(held));
    assert_eq!(Availability::decode(&[]), None);
}

#[test]
fn reads_each_answer_of_get_dynamic_info() {
    let mut device = Device::new(camera());
    // Each a length, the status in the high bits of an octet, the command
    // and its data.
    let answer = |status: AemStatus, command: AemCommandType, data: &[u8]| {
        let [high, low] = command.0.to_be_bytes();
        [
            &[0, data.len() as u8, 0, 0, status.0 << 3, 0, high, low],
            data,
        ]
        .concat()
    };
    let domain = [0, 0x24, 0, 0, 0, 3, 0, 0];
    let answers = [
        answer(
            AemStatus::SUCCESS,
            AemCommandType::GET_CLOCK_SOURCE,
            &domain,
        ),
        answer(
            AemStatus::NO_SUCH_DESCRIPTOR,
            AemCommandType::GET_STREAM_FORMAT,
            &[0; 4],
        ),
    ]
    .concat();
    device.script = [(
        AemCommandType::GET_DYNAMIC_INFO,
        AemStatus::SUCCESS,
        answers,
    )]
    .into();
    let asked = device.asked.clone();
    let mut harness = device.harness();
    let mut atdecc = Atdecc::new(&harness);
    let queries = [
        DynamicQuery::ClockSource { domain: 0 },
        DynamicQuery::StreamFormat {
            descriptor_type: DescriptorType::STREAM_INPUT,
            index: 9,
        },
    ];
    let read = atdecc.dynamic_info(&mut harness, 0, 0, &queries);
    let read = read.expect("the answers");
    assert_eq!(read.len(), 2, "{read:?}");
    assert_eq!(read[0].command_type, AemCommandType::GET_CLOCK_SOURCE);
    assert_eq!(read[0].status, AemStatus::SUCCESS);
    assert_eq!(read[0].data, domain);
    assert_eq!(read[1].command_type, AemCommandType::GET_STREAM_FORMAT);
    assert_eq!(read[1].status, AemStatus::NO_SUCH_DESCRIPTOR);
    assert!(!asked.borrow()[0].is_empty());
}
