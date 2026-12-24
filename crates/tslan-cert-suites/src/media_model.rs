//! Tests of the entity model of audio and video, and of the latency and
//! the pairing it states: Basic Audio §4 and §5, and Basic Video §5 and
//! its rules for the audio that accompanies video.
//!
//! Those here read the DUT's units, stream ports, clusters and mappings,
//! and judge what they say; each check is a function over what was read.
//! Those that change the DUT's formats, rates and mappings, or take its
//! streams, are in [`crate::media_changes`]. Each of them puts back what
//! it changed.

use std::collections::BTreeSet;

use atdecc::EntityCapabilities;
use atdecc::aem::AudioMapping;
use atdecc::descriptor::{DescriptorType, SamplingRate, StreamFlags};
use atdecc::stream_format::StreamFormat;
use tslan_cert_engine::atdecc::{Atdecc, AtdeccError};
use tslan_cert_engine::media::{MediaStream, sampling_rate_hertz};
use tslan_cert_engine::media_access::{MediaRead, read_media};
use tslan_cert_engine::media_audio::{AafFormat, BASIC_RATE};
use tslan_cert_engine::media_model::{
    AspectRatio, AudioClusterFormat, Direction, FrameSize, Media, StreamPort, UnitPort,
    VideoCluster, VideoClusterFormat,
};
use tslan_cert_engine::media_video::mjpeg_format;
use tslan_cert_engine::restart::restartable;
use tslan_cert_engine::{Evidence, Harness, HarnessError, Outcome};

use crate::audio::{Finding, audio_endpoints, audio_listeners, audio_talkers};
use crate::media_changes;
use crate::video::{video_endpoints, video_listeners, video_talkers};
use crate::{Observes, Pics, Role, TestCase};

/// The tests of the audio and video entity model.
pub static TESTS: [TestCase; 22] = [
    TestCase {
        id: "BA-09.1",
        requirement: "BA-09",
        title: "Talker states its audio latency",
        purpose: "Reads every AUDIO_CLUSTER of the talker's audio STREAM_PORT_OUTPUTs and checks \
            that its path_latency is not 0. That the delay stays constant does not show on the \
            wire.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_talkers,
        ports: 1,
        run: run_talker_latency,
    },
    TestCase {
        id: "BA-10.1",
        requirement: "BA-10",
        title: "Listener states its audio latency",
        purpose: "Reads every AUDIO_CLUSTER of the listener's audio STREAM_PORT_INPUTs and checks \
            that its path_latency is not 0. The profile only recommends it, so a 0 gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_listeners,
        ports: 1,
        run: run_listener_latency,
    },
    TestCase {
        id: "BA-11.1",
        requirement: "BA-11",
        title: "Audio streams flag their classes",
        purpose: "Checks that each audio stream sets CLASS_B in its stream_flags, sets CLASS_A \
            where it lists a format of SR Class A, and lists its current format.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_stream_flags,
    },
    TestCase {
        id: "BA-12.1",
        requirement: "BA-12",
        title: "AUDIO_UNITs and one-channel clusters",
        purpose: "Checks that the clock domain of each audio stream has an AUDIO_UNIT that lists \
            48 kHz, that a talker has a STREAM_PORT_OUTPUT and a listener a STREAM_PORT_INPUT in \
            an AUDIO_UNIT, that every AUDIO_CLUSTER there is MBLA with one channel, and that \
            there are as many as the PICS gives channels (talker_channels, listener_channels).",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_endpoints,
        ports: 1,
        run: run_audio_units,
    },
    TestCase {
        id: "BA-13.1",
        requirement: "BA-13",
        title: "Input mappings change while bound",
        purpose: "Checks that no audio STREAM_PORT_INPUT has an AUDIO_MAP. Then binds stream \
            input 0 to a stream of the tester's, moves one mapping of its port with \
            REMOVE_AUDIO_MAPPINGS and ADD_AUDIO_MAPPINGS, checks each with GET_AUDIO_MAP, and \
            puts the mapping back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: audio_listeners,
        ports: 1,
        run: media_changes::run_mapping_while_bound,
    },
    TestCase {
        id: "BA-14.1",
        requirement: "BA-14",
        title: "Output maps fit the smallest format",
        purpose: "Checks that the AUDIO_MAPs of each STREAM_PORT_OUTPUT name only channels that \
            the smallest AAF format of the stream has, and that no two mappings of a port, in \
            an AUDIO_MAP or dynamic, name the same channel of a stream.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: audio_talkers,
        ports: 1,
        run: run_output_maps,
    },
    TestCase {
        id: "BA-15.1",
        requirement: "BA-15",
        title: "Audio format, rate and map commands",
        purpose: "Sets each audio stream to the other bit depth of its format and back, sets \
            each AUDIO_UNIT to the sampling rate it has, and on each port without an AUDIO_MAP \
            reads the mappings, removes one and adds it back. Checks every answer, and the GET \
            commands against the descriptors.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: audio_endpoints,
        ports: 1,
        run: media_changes::run_audio_commands,
    },
    TestCase {
        id: "BA-16.1",
        requirement: "BA-16",
        title: "Format changes refused when unsafe",
        purpose: "Asks for another format of a stream output the tester listens to, and of \
            stream input 0 while it is bound: each has to answer STREAM_IS_RUNNING and keep its \
            format. Then asks a stopped stream of 8 channels, with a mapping of channel 8, for \
            2 channels, which has to answer BAD_ARGUMENTS. Puts everything back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: audio_endpoints,
        ports: 1,
        run: media_changes::run_unsafe_formats,
    },
    TestCase {
        id: "BA-17.1",
        requirement: "BA-17",
        title: "Invalid mappings refused as a whole",
        purpose: "On each port without an AUDIO_MAP, adds a valid mapping together with one of a \
            channel the stream lacks, and then two mappings into one cluster, or into one \
            channel of an output stream: each has to answer BAD_ARGUMENTS and add nothing. On \
            each output port with an AUDIO_MAP, ADD_AUDIO_MAPPINGS and REMOVE_AUDIO_MAPPINGS \
            have to answer NOT_SUPPORTED.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: audio_endpoints,
        ports: 1,
        run: media_changes::run_invalid_mappings,
    },
    TestCase {
        id: "BA-18.1",
        requirement: "BA-18",
        title: "number_of_maps stays the same",
        purpose: "On each port without an AUDIO_MAP, compares the number_of_maps of \
            GET_AUDIO_MAP with the port's own mappings, with none and with one, and puts its \
            mappings back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: audio_endpoints,
        ports: 1,
        run: media_changes::run_map_count,
    },
    TestCase {
        id: "BA-19.1",
        requirement: "BA-19",
        title: "Audio settings kept over a restart",
        purpose: "Sets one audio stream to the other bit depth of its format, moves one dynamic \
            mapping, restarts the DUT as the PICS says, and checks that both, and the sampling \
            rate of each AUDIO_UNIT, are as before the restart. Puts them back.",
        observes: Observes::WireAndManagement,
        duration_seconds: 60,
        applies: restarting_audio_endpoints,
        ports: 1,
        run: media_changes::run_kept_over_restart,
    },
    TestCase {
        id: "BV-31.1",
        requirement: "BV-31",
        title: "VIDEO_UNIT, clusters and video maps",
        purpose: "Checks that each video stream is in a stream port of a VIDEO_UNIT, with a \
            VIDEO_CLUSTER for each codec it lists. A stream of one codec needs a VIDEO_MAP; one \
            of several has none, and GET_VIDEO_MAP names the cluster of its current format.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_endpoints,
        ports: 1,
        run: run_video_units,
    },
    TestCase {
        id: "BV-32.1",
        requirement: "BV-32",
        title: "What the VIDEO_CLUSTERs state",
        purpose: "Checks the format-specific fields, the 1:1 aspect ratio, the picture sizes and \
            the frame rates of every VIDEO_CLUSTER: each size its stream lists in that codec, a \
            talker's current frame rate, and at least 30 frames a second on a listener.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_endpoints,
        ports: 1,
        run: run_video_clusters,
    },
    TestCase {
        id: "BV-33.1",
        requirement: "BV-33",
        title: "GET_VIDEO_FORMAT, GET_SAMPLING_RATE",
        purpose: "Sends GET_VIDEO_FORMAT and GET_SAMPLING_RATE to every VIDEO_CLUSTER of the \
            DUT's video streams, and checks that both succeed and agree with its descriptor.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_endpoints,
        ports: 1,
        run: media_changes::run_video_reads,
    },
    TestCase {
        id: "BV-36.1",
        requirement: "BV-36",
        title: "Talker takes the choices it offers",
        purpose: "On each stopped video stream output, sets another format it lists, and another \
            H.264 picture size and another frame rate where its VIDEO_CLUSTER lists two, checks \
            that each succeeds and is echoed, and puts it back. NOT APPLICABLE where the talker \
            offers no choice.",
        observes: Observes::WireAndManagement,
        duration_seconds: 4,
        applies: video_talkers,
        ports: 1,
        run: media_changes::run_video_choices,
    },
    TestCase {
        id: "BV-37.1",
        requirement: "BV-37",
        title: "VIDEO_CLUSTER says what is sent",
        purpose: "Checks that the VIDEO_CLUSTER of each MJPEG or H.264 stream output has the \
            codec and the picture size of its stream format, takes 1 s of the stream, and \
            compares the pictures that come. Then sets another MJPEG size, if the output lists \
            one, repeats this, and puts the size back. Of raw video it takes 4 frames, and \
            compares their headers with the stream format.",
        observes: Observes::WireAndManagement,
        duration_seconds: 10,
        applies: video_talkers,
        ports: 1,
        run: media_changes::run_cluster_on_the_wire,
    },
    TestCase {
        id: "BV-41.1",
        requirement: "BV-41",
        title: "Talker states its video latency",
        purpose: "Checks that every VIDEO_CLUSTER of the talker's streams states a path_latency \
            that is not 0, and for MJPEG and H.264 one of at least a frame period at its current \
            frame rate, which the presentation offset holds.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_talkers,
        ports: 1,
        run: run_video_talker_latency,
    },
    TestCase {
        id: "BV-42.1",
        requirement: "BV-42",
        title: "Listener states its video latency",
        purpose: "Checks that every VIDEO_CLUSTER of the listener's streams states a path_latency \
            that is not 0. The profile only recommends it, so a 0 gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_listeners,
        ports: 1,
        run: run_video_listener_latency,
    },
    TestCase {
        id: "BV-58.1",
        requirement: "BV-58",
        title: "Audio beside video is Basic Audio",
        purpose: "Checks that the audio that accompanies video, by the PICS or by the indexes of \
            its units, is in AAF streams of its own, and that the PICS claims the Basic or the \
            Extended Audio Profile, whose tests then check that audio.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: paired_endpoints,
        ports: 1,
        run: run_paired_audio,
    },
    TestCase {
        id: "BV-62.1",
        requirement: "BV-62",
        title: "Audio and video paired by unit index",
        purpose: "Checks that each audio stream the PICS pairs with a video stream \
            (video.paired_audio) is in the AUDIO_UNIT with the index of that stream's \
            VIDEO_UNIT, and that every other audio stream is in an AUDIO_UNIT whose index no \
            VIDEO_UNIT with streams in the same direction has.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: video_with_audio,
        ports: 1,
        run: run_unit_indexes,
    },
    TestCase {
        id: "BV-63.1",
        requirement: "BV-63",
        title: "Association ID in ADP and ENTITY",
        purpose: "Checks that the DUT advertises the association_id of the PICS, with \
            ASSOCIATION_ID_SUPPORTED and ASSOCIATION_ID_VALID, and that its ENTITY descriptor \
            holds the same. The profile only recommends it, so a difference gives WARN.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: associated_endpoints,
        ports: 1,
        run: run_association_id,
    },
    TestCase {
        id: "BV-66.1",
        requirement: "BV-66",
        title: "Paired streams come together",
        purpose: "Joins each video stream output that the PICS pairs with audio, together with \
            its audio streams, through MSRP, takes 1 s of them all, and checks that every one \
            comes throughout.",
        observes: Observes::WireAndManagement,
        duration_seconds: 6,
        applies: paired_talkers,
        ports: 1,
        run: media_changes::run_pair_together,
    },
];

/// BA-19's test, for an audio endpoint the run can restart.
fn restarting_audio_endpoints(pics: &Pics) -> Option<&'static str> {
    audio_endpoints(pics).or_else(|| restartable(pics.restart))
}

/// A test of audio that accompanies video.
fn paired_endpoints(pics: &Pics) -> Option<&'static str> {
    video_endpoints(pics).or_else(|| {
        pics.video
            .paired_audio
            .is_empty()
            .then_some("the PICS pairs no audio with video (video.paired_audio)")
    })
}

/// A test of a talker's paired streams together.
fn paired_talkers(pics: &Pics) -> Option<&'static str> {
    video_talkers(pics).or_else(|| {
        let pairs = &pics.video.paired_audio;
        (!pairs.iter().any(|pair| pair.direction == Direction::Output))
            .then_some("the PICS pairs no audio with a video stream output (video.paired_audio)")
    })
}

/// A test of a device with audio streams beside its video streams.
fn video_with_audio(pics: &Pics) -> Option<&'static str> {
    video_endpoints(pics).or_else(|| {
        let audio = [&pics.streams.inputs, &pics.streams.outputs]
            .into_iter()
            .flatten()
            .filter_map(|port| port.stream_format(&pics.audio))
            .any(|format| AafFormat::of(format).is_some());
        (!audio && audio_endpoints(pics).is_some())
            .then_some("the PICS gives the DUT no audio stream beside its video")
    })
}

/// A test of a device that is one of several entities with one association.
fn associated_endpoints(pics: &Pics) -> Option<&'static str> {
    video_endpoints(pics).or_else(|| {
        pics.video
            .association()
            .is_none()
            .then_some("the PICS gives no video.association_id")
    })
}

/// What the parts of a test found, for one finding.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    pub(crate) failures: Vec<String>,
    pub(crate) notes: Vec<String>,
    /// Why a part could not be judged.
    pub(crate) unjudged: Vec<String>,
}

impl Parts {
    /// FAIL where a part failed, else INCONCLUSIVE where one could not be
    /// judged, else PASS with `passed`.
    pub(crate) fn finding(self, passed: impl Into<String>) -> Finding {
        let mut notes = self.notes;
        notes.extend(self.unjudged.iter().cloned());
        match self.unjudged.into_iter().next() {
            Some(first) if self.failures.is_empty() => {
                Finding::new(tslan_cert_engine::Verdict::Inconclusive, first, notes)
            }
            _ => Finding::judged(self.failures, passed, notes),
        }
    }
}

/// Reads the DUT's media descriptors and mappings: the controller, what it
/// read and the evidence that says so, or the outcome when they cannot be
/// read.
pub(crate) fn read_dut(
    harness: &mut dyn Harness,
) -> Result<(Atdecc, MediaRead, Vec<Evidence>), Outcome> {
    let mut atdecc = Atdecc::new(harness);
    let read = match read_media(&mut atdecc, harness, 0) {
        Ok(read) => read,
        Err(error) => {
            return Err(Outcome::inconclusive(
                format!("the DUT's entity model cannot be read: {error}"),
                Vec::new(),
            ));
        }
    };
    let time = harness.now();
    let media = &read.media;
    let mut evidence = vec![Evidence {
        time,
        note: format!(
            "read configuration {}: {} audio and {} video units, {} stream ports, {} audio and \
             {} video clusters",
            read.configuration,
            media.audio_units.len(),
            media.video_units.len(),
            media.ports.len(),
            media.audio_clusters.len(),
            media.video_clusters.len()
        ),
    }];
    evidence.extend(
        media
            .undecoded
            .iter()
            .map(|(descriptor_type, index, error)| Evidence {
                time,
                note: format!("{descriptor_type:?} {index} does not decode: {error}"),
            }),
    );
    evidence.extend(
        read.unread_maps
            .iter()
            .map(|(direction, index, error)| Evidence {
                time,
                note: format!("{}: {error}", port_label(*direction, *index)),
            }),
    );
    Ok((atdecc, read, evidence))
}

/// "STREAM_PORT_INPUT 0", for messages.
pub(crate) fn port_label(direction: Direction, index: u16) -> String {
    match direction {
        Direction::Input => format!("STREAM_PORT_INPUT {index}"),
        Direction::Output => format!("STREAM_PORT_OUTPUT {index}"),
    }
}

/// The directions the DUT's roles use.
pub(crate) fn directions(pics: &Pics) -> Vec<Direction> {
    let mut directions = Vec::new();
    if pics.has_role(Role::Listener) {
        directions.push(Direction::Input);
    }
    if pics.has_role(Role::Talker) {
        directions.push(Direction::Output);
    }
    directions
}

/// The DUT's streams in `direction` that `keep` picks.
pub(crate) fn streams(
    read: &MediaRead,
    direction: Direction,
    keep: fn(&MediaStream) -> bool,
) -> Vec<&MediaStream> {
    read.media
        .streams
        .iter()
        .filter(|stream| stream.descriptor_type == direction.stream_type() && keep(stream))
        .collect()
}

/// The channels of an AAF format, `None` of any other.
pub(crate) fn channels(format: StreamFormat) -> Option<u16> {
    AafFormat::of(format).map(|found| found.channels)
}

/// Runs a check over what `read_dut` reads.
fn run_check(
    harness: &mut dyn Harness,
    check: impl Fn(&MediaRead) -> Finding,
) -> Result<Outcome, HarnessError> {
    Ok(match read_dut(harness) {
        Ok((_, read, evidence)) => check(&read).outcome(harness.now(), evidence),
        Err(outcome) => outcome,
    })
}

/// BA-09 and BA-10: every AUDIO_CLUSTER of the ports in `direction` states
/// a `path_latency`.
pub fn check_audio_latency(read: &MediaRead, direction: Direction) -> Finding {
    let mut parts = Parts::default();
    let mut stated = BTreeSet::new();
    for UnitPort { port, .. } in read.media.unit_ports(Media::Audio, direction) {
        for index in port.clusters {
            match read.media.audio_cluster(index) {
                None => parts
                    .unjudged
                    .push(format!("AUDIO_CLUSTER {index} cannot be read")),
                Some(cluster) if cluster.path_latency == 0 => parts
                    .failures
                    .push(format!("AUDIO_CLUSTER {index} states a path_latency of 0")),
                Some(cluster) => {
                    stated.insert(cluster.path_latency);
                }
            }
        }
    }
    if stated.is_empty() && parts.failures.is_empty() && parts.unjudged.is_empty() {
        return Finding::inconclusive(format!(
            "the DUT has no AUDIO_CLUSTER in an audio {:?} port, so it states no latency",
            direction
        ));
    }
    let stated: Vec<String> = stated.iter().map(|latency| format!("{latency}")).collect();
    parts.finding(format!(
        "every AUDIO_CLUSTER states its path_latency: {} ns",
        stated.join(", ")
    ))
}

fn run_talker_latency(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_audio_latency(read, Direction::Output))
}

fn run_listener_latency(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| {
        check_audio_latency(read, Direction::Input).recommended()
    })
}

/// BA-11: each audio stream's class flags, and its current format among
/// those it lists.
pub fn check_stream_flags(read: &MediaRead, pics: &Pics) -> Finding {
    let mut parts = Parts::default();
    let mut found = 0;
    for direction in directions(pics) {
        for stream in streams(read, direction, MediaStream::is_audio) {
            found += 1;
            let label = stream.label();
            let class_a = stream
                .formats
                .iter()
                .filter_map(|format| AafFormat::of(*format))
                .any(|format| format.class() == Some(crate::SrClass::A));
            if !stream.flags.contains(StreamFlags::CLASS_B) {
                parts
                    .failures
                    .push(format!("{label} does not set CLASS_B in stream_flags"));
            }
            if class_a && !stream.flags.contains(StreamFlags::CLASS_A) {
                parts.failures.push(format!(
                    "{label} lists formats of Class A and does not set CLASS_A in stream_flags"
                ));
            }
            if !stream.formats.contains(&stream.current_format) {
                parts.failures.push(format!(
                    "{label} does not list its current format {:#018x}",
                    stream.current_format.0
                ));
            }
            parts.notes.push(format!(
                "{label}: stream_flags {:#06x}, {} formats",
                stream.flags.0,
                stream.formats.len()
            ));
        }
    }
    if found == 0 {
        return Finding::inconclusive("the DUT lists no audio stream");
    }
    parts.finding("every audio stream flags the classes of its formats")
}

fn run_stream_flags(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_stream_flags(read, pics))
}

/// The `clock_domain_index` of a stream descriptor.
fn clock_domain(read: &MediaRead, stream: &MediaStream) -> Option<u16> {
    const AT: usize = 70;
    let octets = read
        .model
        .descriptor(read.configuration, stream.descriptor_type, stream.index)?;
    Some(u16::from_be_bytes([*octets.get(AT)?, *octets.get(AT + 1)?]))
}

/// BA-12: an AUDIO_UNIT at 48 kHz for each audio stream's clock domain,
/// stream ports in the directions the DUT uses, and an MBLA cluster of one
/// channel for each of its channels.
pub fn check_audio_units(read: &MediaRead, pics: &Pics) -> Finding {
    let media = &read.media;
    let mut parts = Parts::default();
    for direction in directions(pics) {
        let audio = streams(read, direction, MediaStream::is_audio);
        if audio.is_empty() {
            continue;
        }
        for stream in &audio {
            let domain = clock_domain(read, stream);
            let at_basic_rate = media.audio_units.iter().any(|unit| {
                Some(unit.clock_domain) == domain
                    && unit
                        .sampling_rates
                        .iter()
                        .any(|rate| rate.pull() == 0 && rate.base_frequency() == BASIC_RATE)
            });
            if !at_basic_rate {
                parts.failures.push(format!(
                    "no AUDIO_UNIT that lists 48 kHz has the clock domain of {}",
                    stream.label()
                ));
            }
        }
        let ports = media.unit_ports(Media::Audio, direction);
        if ports.is_empty() {
            let role = match direction {
                Direction::Input => "listener has no STREAM_PORT_INPUT",
                Direction::Output => "talker has no STREAM_PORT_OUTPUT",
            };
            parts.failures.push(format!("the {role} in an AUDIO_UNIT"));
            continue;
        }
        let mut clusters = 0;
        for UnitPort { unit, port, .. } in ports {
            parts.notes.push(format!(
                "AUDIO_UNIT {unit}: {} with {} AUDIO_CLUSTERs",
                port_label(direction, port.index),
                port.clusters.len()
            ));
            for index in port.clusters {
                clusters += 1;
                let Some(cluster) = media.audio_cluster(index) else {
                    parts
                        .failures
                        .push(format!("AUDIO_CLUSTER {index} cannot be read"));
                    continue;
                };
                if cluster.format != AudioClusterFormat::MBLA {
                    parts.failures.push(format!(
                        "AUDIO_CLUSTER {index} has the format {}, not MBLA",
                        cluster.format.name()
                    ));
                }
                if cluster.channel_count != 1 {
                    parts.failures.push(format!(
                        "AUDIO_CLUSTER {index} has {} channels, not 1",
                        cluster.channel_count
                    ));
                }
            }
        }
        let (stated, item) = match direction {
            Direction::Input => (pics.audio.listener_channels, "listener_channels"),
            Direction::Output => (pics.audio.talker_channels, "talker_channels"),
        };
        if clusters < stated {
            parts.failures.push(format!(
                "{clusters} AUDIO_CLUSTERs for the {stated} channels of the PICS ({item})"
            ));
        }
    }
    if parts.notes.is_empty() && parts.failures.is_empty() {
        return Finding::inconclusive("the DUT lists no audio stream");
    }
    parts.finding("its AUDIO_UNITs list 48 kHz and have an MBLA cluster for each channel")
}

fn run_audio_units(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_audio_units(read, pics))
}

/// BA-14: what the mappings of the talker's audio ports may name.
pub fn check_output_maps(read: &MediaRead) -> Finding {
    let media = &read.media;
    let mut parts = Parts::default();
    for UnitPort { port, .. } in media.unit_ports(Media::Audio, Direction::Output) {
        let label = port_label(Direction::Output, port.index);
        let mappings = media.audio_mappings(&port);
        let mut named: BTreeSet<(u16, u16)> = BTreeSet::new();
        for AudioMapping {
            stream_index,
            stream_channel,
            ..
        } in &mappings
        {
            if !named.insert((*stream_index, *stream_channel)) {
                parts.failures.push(format!(
                    "two mappings of {label} name channel {} of STREAM_OUTPUT {stream_index}",
                    stream_channel + 1
                ));
            }
            if port.has_dynamic_mappings() {
                continue;
            }
            let smallest = media
                .stream(Direction::Output, *stream_index)
                .and_then(|stream| stream.formats.iter().filter_map(|it| channels(*it)).min());
            match smallest {
                Some(smallest) if *stream_channel < smallest => {}
                Some(smallest) => parts.failures.push(format!(
                    "the AUDIO_MAP of {label} names channel {} of STREAM_OUTPUT {stream_index}, \
                     which lists a format of {smallest} channels",
                    stream_channel + 1
                )),
                None => parts.failures.push(format!(
                    "the AUDIO_MAP of {label} names STREAM_OUTPUT {stream_index}, which lists no \
                     AAF format"
                )),
            }
        }
        if port_unread(read, &port) {
            parts
                .unjudged
                .push(format!("the mappings of {label} cannot be read"));
        }
        let kind = if port.has_dynamic_mappings() {
            "dynamic"
        } else {
            "AUDIO_MAP"
        };
        parts
            .notes
            .push(format!("{label}: {} {kind} mappings", mappings.len()));
    }
    if parts.notes.is_empty() {
        return Finding::inconclusive("the DUT has no audio STREAM_PORT_OUTPUT");
    }
    parts.finding("every output mapping names a channel of its own that every format has")
}

/// Whether the dynamic mappings of `port` did not read.
fn port_unread(read: &MediaRead, port: &StreamPort) -> bool {
    read.unread_maps
        .iter()
        .any(|(direction, index, _)| (*direction, *index) == (port.direction, port.index))
}

fn run_output_maps(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, check_output_maps)
}

/// The codecs a video stream lists.
fn codecs(stream: &MediaStream) -> Vec<VideoClusterFormat> {
    let mut found = Vec::new();
    for codec in stream
        .formats
        .iter()
        .filter_map(|format| VideoClusterFormat::of_stream(*format))
    {
        if !found.contains(&codec) {
            found.push(codec);
        }
    }
    found
}

/// BV-31: each video stream's stream port, its clusters and its map.
pub fn check_video_units(read: &MediaRead, pics: &Pics) -> Finding {
    let media = &read.media;
    let mut parts = Parts::default();
    for direction in directions(pics) {
        for stream in streams(read, direction, MediaStream::is_video) {
            let label = stream.label();
            let codecs = codecs(stream);
            let Some(found) = media.stream_clusters(direction, stream.index) else {
                parts.failures.push(format!(
                    "no stream port of a VIDEO_UNIT has a VIDEO_CLUSTER mapped to {label}"
                ));
                continue;
            };
            let Some(port) = media.port(direction, found.port) else {
                continue;
            };
            let place = port_label(direction, found.port);
            parts.notes.push(format!(
                "{label} is in {place} of VIDEO_UNIT {} with {} VIDEO_CLUSTERs and {} VIDEO_MAPs",
                found.unit,
                port.clusters.len(),
                port.maps.len()
            ));
            for codec in &codecs {
                let has = port.clusters.clone().any(|index| {
                    media
                        .video_cluster(index)
                        .is_some_and(|cluster| cluster.format == *codec)
                });
                if !has {
                    parts.failures.push(format!(
                        "{place} has no VIDEO_CLUSTER for the {} that {label} lists",
                        codec.name()
                    ));
                }
            }
            if codecs.len() == 1 && port.maps.is_empty() {
                parts.failures.push(format!(
                    "{place} has no VIDEO_MAP, though {label} lists one codec only"
                ));
            }
            if codecs.len() > 1 {
                if !port.maps.is_empty() {
                    parts.failures.push(format!(
                        "{place} has a VIDEO_MAP, though {label} lists {} codecs",
                        codecs.len()
                    ));
                }
                let current = VideoClusterFormat::of_stream(stream.current_format);
                let names_current = found.mapped
                    && found.clusters.iter().all(|index| {
                        media.video_cluster(*index).map(|cluster| cluster.format) == current
                    });
                if !names_current {
                    parts.failures.push(format!(
                        "GET_VIDEO_MAP of {place} does not name the cluster of the current \
                         format of {label}"
                    ));
                }
            }
        }
    }
    if parts.notes.is_empty() && parts.failures.is_empty() {
        return Finding::inconclusive("the DUT lists no video stream");
    }
    parts.finding("every video stream has its VIDEO_CLUSTERs and its map")
}

fn run_video_units(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_video_units(read, pics))
}

/// The VIDEO_CLUSTERs of the ports in `direction`, each with its port, and
/// what the parts note where one cannot be read.
pub(crate) fn video_clusters(
    read: &MediaRead,
    direction: Direction,
    parts: &mut Parts,
) -> Vec<(StreamPort, VideoCluster)> {
    let mut clusters = Vec::new();
    for UnitPort { port, .. } in read.media.unit_ports(Media::Video, direction) {
        for index in port.clusters.clone() {
            match read.media.video_cluster(index) {
                Some(cluster) => clusters.push((port.clone(), cluster.clone())),
                None => parts
                    .unjudged
                    .push(format!("VIDEO_CLUSTER {index} cannot be read")),
            }
        }
    }
    clusters
}

/// Whether a format-specific field has the common layout: the content
/// protection in its first four bits, of a kind that is defined, and the
/// rest clear.
fn common_layout(field: u32) -> bool {
    const LAST_KIND: u32 = 3;
    field >> 28 <= LAST_KIND && field & 0x0fff_ffff == 0
}

/// The least frame rate every listener takes.
const LISTENER_RATE: f64 = 30.0;

/// BV-32: what each VIDEO_CLUSTER states of itself.
pub fn check_video_clusters(read: &MediaRead, pics: &Pics) -> Finding {
    const SQUARE: AspectRatio = AspectRatio {
        width: 1,
        height: 1,
    };
    let mut parts = Parts::default();
    for direction in directions(pics) {
        for (port, cluster) in video_clusters(read, direction, &mut parts) {
            let label = format!("VIDEO_CLUSTER {}", cluster.index);
            let current = cluster.current;
            let fields = std::iter::once(&current.format_specific).chain(&cluster.format_specifics);
            for field in fields {
                if !common_layout(*field) {
                    parts.failures.push(format!(
                        "{label} has the format-specific field {field:#010x}, not of the common \
                         layout"
                    ));
                }
            }
            if current.aspect_ratio != SQUARE {
                parts.failures.push(format!(
                    "{label} has a current_aspect_ratio of {}:{}, not 1:1",
                    current.aspect_ratio.width, current.aspect_ratio.height
                ));
            }
            let mapped: Vec<u16> = streams(read, direction, MediaStream::is_video)
                .into_iter()
                .map(|stream| stream.index)
                .filter(|index| {
                    read.media
                        .stream_clusters(direction, *index)
                        .is_some_and(|found| found.port == port.index)
                })
                .collect();
            for size in listed_sizes(read, direction, &mapped, cluster.format) {
                if !cluster.sizes.contains(&size) {
                    parts.failures.push(format!(
                        "{label} does not list {}x{}, which its stream lists",
                        size.width, size.height
                    ));
                }
            }
            let rates: Vec<f64> = cluster
                .sampling_rates
                .iter()
                .map(|rate| sampling_rate_hertz(*rate))
                .collect();
            if direction == Direction::Output
                && !cluster
                    .sampling_rates
                    .contains(&cluster.current_sampling_rate)
            {
                parts.failures.push(format!(
                    "{label} does not list its current frame rate, {}",
                    rate_text(cluster.current_sampling_rate)
                ));
            }
            if direction == Direction::Input && !rates.iter().any(|rate| *rate >= LISTENER_RATE) {
                parts.failures.push(format!(
                    "{label} lists no frame rate of 30 frames a second or more"
                ));
            }
            parts.notes.push(format!(
                "{label}: {}, {} sizes, frame rates {rates:?}",
                cluster.format.name(),
                cluster.sizes.len()
            ));
        }
    }
    if parts.notes.is_empty() && parts.failures.is_empty() && parts.unjudged.is_empty() {
        return Finding::inconclusive("the DUT has no VIDEO_CLUSTER");
    }
    parts.finding("every VIDEO_CLUSTER states square pixels, its sizes and its frame rates")
}

/// The picture sizes the formats of `streams` name in `codec`: those of
/// MJPEG, as H.264's format names none.
fn listed_sizes(
    read: &MediaRead,
    direction: Direction,
    streams: &[u16],
    codec: VideoClusterFormat,
) -> Vec<FrameSize> {
    if codec != VideoClusterFormat::MJPEG {
        return Vec::new();
    }
    let sizes: BTreeSet<(u16, u16)> = streams
        .iter()
        .filter_map(|index| read.media.stream(direction, *index))
        .flat_map(|stream| &stream.formats)
        .filter_map(|format| mjpeg_format(*format))
        .map(|format| (format.width, format.height))
        .collect();
    sizes
        .into_iter()
        .map(|(width, height)| FrameSize { width, height })
        .collect()
}

/// "30 frames a second".
pub(crate) fn rate_text(rate: SamplingRate) -> String {
    let hertz = (sampling_rate_hertz(rate) * 1000.0).round() / 1000.0;
    format!("{hertz} frames a second")
}

fn run_video_clusters(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_video_clusters(read, pics))
}

/// BV-41 and BV-42: every VIDEO_CLUSTER in `direction` states a
/// `path_latency`, a talker's of MJPEG or H.264 at least a frame period.
pub fn check_video_latency(read: &MediaRead, direction: Direction) -> Finding {
    let mut parts = Parts::default();
    for (_, cluster) in video_clusters(read, direction, &mut parts) {
        let label = format!("VIDEO_CLUSTER {}", cluster.index);
        let latency = cluster.path_latency;
        parts.notes.push(format!(
            "{label}: {}, path_latency {latency} ns",
            cluster.format.name()
        ));
        if latency == 0 {
            parts
                .failures
                .push(format!("{label} states a path_latency of 0"));
            continue;
        }
        let whole_frames = matches!(
            cluster.format,
            VideoClusterFormat::MJPEG | VideoClusterFormat::H264
        );
        let rate = sampling_rate_hertz(cluster.current_sampling_rate);
        if direction == Direction::Output && whole_frames && rate > 0.0 {
            let period = (1e9 / rate).floor();
            if f64::from(latency) < period {
                parts.failures.push(format!(
                    "{label} states a path_latency of {latency} ns, less than the {period} ns of \
                     a frame at {}",
                    rate_text(cluster.current_sampling_rate)
                ));
            }
        }
    }
    if parts.notes.is_empty() && parts.unjudged.is_empty() {
        return Finding::inconclusive("the DUT has no VIDEO_CLUSTER for its video streams");
    }
    parts.finding("every VIDEO_CLUSTER states its path_latency")
}

fn run_video_talker_latency(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_video_latency(read, Direction::Output))
}

fn run_video_listener_latency(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| {
        check_video_latency(read, Direction::Input).recommended()
    })
}

/// BV-58: the audio that accompanies video is AAF in streams of its own,
/// under a claimed audio profile.
pub fn check_paired_audio(read: &MediaRead, pics: &Pics) -> Finding {
    let mut parts = Parts::default();
    let mut paired: Vec<(Direction, u16)> = pics
        .video
        .paired_audio
        .iter()
        .flat_map(|pair| {
            pair.audio_streams
                .iter()
                .map(|index| (pair.direction, *index))
        })
        .collect();
    paired.extend(read.media.unit_pairs().iter().flat_map(|pair| {
        pair.audio_streams
            .iter()
            .map(|index| (pair.direction, *index))
    }));
    paired.sort_unstable_by_key(|(direction, index)| (direction.stream_type().0, *index));
    paired.dedup();
    for (direction, index) in paired {
        let Some(stream) = read.media.stream(direction, index) else {
            parts.failures.push(format!(
                "the DUT has no {:?} {index}, which the PICS pairs with video",
                direction.stream_type()
            ));
            continue;
        };
        let label = stream.label();
        if AafFormat::of(stream.current_format).is_none() || stream.is_video() {
            parts.failures.push(format!(
                "{label} accompanies video and is not an AAF stream of its own"
            ));
        }
        parts.notes.push(format!("{label} accompanies video"));
    }
    if !pics.claims("audio_basic") && !pics.claims("audio_extended") {
        parts.failures.push(
            "audio accompanies its video, and the PICS claims neither audio profile for it"
                .to_owned(),
        );
    }
    parts.finding("the audio beside its video is AAF under a claimed audio profile")
}

fn run_paired_audio(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_paired_audio(read, pics))
}

/// The AUDIO_UNIT of an audio stream: that of its mappings, or else the
/// only one with a stream port in its direction.
fn audio_unit(read: &MediaRead, direction: Direction, stream: u16) -> Option<u16> {
    let mapped = read.media.stream_clusters(direction, stream);
    if let Some(found) = mapped.filter(|found| found.media == Media::Audio) {
        return Some(found.unit);
    }
    let units: BTreeSet<u16> = read
        .media
        .unit_ports(Media::Audio, direction)
        .iter()
        .map(|port| port.unit)
        .collect();
    units.first().copied().filter(|_| units.len() == 1)
}

/// BV-62: the index of each audio stream's AUDIO_UNIT against those of the
/// VIDEO_UNITs with streams in the same direction.
pub fn check_unit_indexes(read: &MediaRead, pics: &Pics) -> Finding {
    let media = &read.media;
    let mut parts = Parts::default();
    for direction in directions(pics) {
        let video_units: BTreeSet<u16> = streams(read, direction, MediaStream::is_video)
            .iter()
            .filter_map(|stream| media.stream_clusters(direction, stream.index))
            .map(|found| found.unit)
            .collect();
        for stream in streams(read, direction, |stream| !stream.is_video()) {
            if !stream.is_audio() {
                continue;
            }
            let label = stream.label();
            let videos: Vec<u16> = pics
                .video
                .paired_audio
                .iter()
                .filter(|pair| {
                    pair.direction == direction && pair.audio_streams.contains(&stream.index)
                })
                .map(|pair| pair.video_stream)
                .collect();
            let Some(unit) = audio_unit(read, direction, stream.index) else {
                let note = format!("no mapping says which AUDIO_UNIT {label} is in");
                if videos.is_empty() {
                    parts.notes.push(note);
                } else {
                    parts.unjudged.push(note);
                }
                continue;
            };
            parts.notes.push(format!("{label} is in AUDIO_UNIT {unit}"));
            for video in &videos {
                match media.stream_clusters(direction, *video) {
                    None => parts.unjudged.push(format!(
                        "the VIDEO_UNIT of video stream {video}, which {label} accompanies, is \
                         not known"
                    )),
                    Some(found) if found.unit != unit => parts.failures.push(format!(
                        "{label} is in AUDIO_UNIT {unit}, and the video stream {video} it \
                         accompanies is in VIDEO_UNIT {}",
                        found.unit
                    )),
                    Some(_) => {}
                }
            }
            if videos.is_empty() && video_units.contains(&unit) {
                parts.failures.push(format!(
                    "{label} accompanies no video by the PICS, and is in AUDIO_UNIT {unit}, the \
                     index of a VIDEO_UNIT with streams in the same direction"
                ));
            }
        }
    }
    if parts.notes.is_empty() && parts.failures.is_empty() && parts.unjudged.is_empty() {
        return Finding::inconclusive("the DUT lists no audio stream");
    }
    parts.finding("the indexes of its AUDIO_UNITs pair its audio with its video as the PICS says")
}

fn run_unit_indexes(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    run_check(harness, |read| check_unit_indexes(read, pics))
}

/// BV-63: the association ID that `advertised` capabilities and ID, and
/// the ENTITY descriptor, give against the `expected` one.
pub fn check_association_id(
    expected: u64,
    capabilities: EntityCapabilities,
    advertised: u64,
    described: Option<u64>,
) -> Finding {
    let mut failures = Vec::new();
    for (flag, name) in [
        (
            EntityCapabilities::ASSOCIATION_ID_SUPPORTED,
            "ASSOCIATION_ID_SUPPORTED",
        ),
        (
            EntityCapabilities::ASSOCIATION_ID_VALID,
            "ASSOCIATION_ID_VALID",
        ),
    ] {
        if capabilities.0 & flag.0 == 0 {
            failures.push(format!("its ADP does not set {name}"));
        }
    }
    if advertised != expected {
        failures.push(format!(
            "its ADP gives the association_id {advertised:#018x}, not {expected:#018x}"
        ));
    }
    match described {
        Some(described) if described == expected => {}
        Some(described) => failures.push(format!(
            "its ENTITY descriptor holds the association_id {described:#018x}, not \
             {expected:#018x}"
        )),
        None => failures.push("its ENTITY descriptor cannot be read".to_owned()),
    }
    Finding::judged(
        failures,
        format!("it advertises and describes the association_id {expected:#018x}"),
        vec![format!(
            "entity_capabilities {:#010x}, association_id {advertised:#018x}",
            capabilities.0
        )],
    )
    .recommended()
}

fn run_association_id(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let (mut atdecc, read, evidence) = match read_dut(harness) {
        Ok(read) => read,
        Err(outcome) => return Ok(outcome),
    };
    let expected = pics.video.association().unwrap_or(0);
    let advertised = match atdecc.advertisement(harness, 0) {
        Ok(advertised) => advertised,
        Err(AtdeccError::Harness(error)) => return Err(error),
        Err(error) => {
            return Ok(Outcome::inconclusive(
                format!("the DUT's advertisement cannot be read: {error}"),
                evidence,
            ));
        }
    };
    let finding = check_association_id(
        expected,
        advertised.entity_capabilities,
        advertised.association_id,
        read.association_id(),
    );
    Ok(finding.outcome(harness.now(), evidence))
}

/// The stream a mapping of `port` may name, for a port none maps yet: the
/// audio streams of its direction.
pub(crate) fn port_streams(read: &MediaRead, port: &StreamPort) -> Vec<u16> {
    let ports = read.media.unit_ports(Media::Audio, port.direction).len();
    streams(read, port.direction, MediaStream::is_audio)
        .iter()
        .filter(
            |stream| match read.media.stream_clusters(port.direction, stream.index) {
                Some(found) if found.media == Media::Audio => found.port == port.index,
                _ => ports == 1,
            },
        )
        .map(|stream| stream.index)
        .collect()
}

/// The audio stream ports the DUT's roles use whose mappings are dynamic,
/// or whose mappings an AUDIO_MAP gives.
pub(crate) fn audio_ports(read: &MediaRead, pics: &Pics, dynamic: bool) -> Vec<StreamPort> {
    directions(pics)
        .into_iter()
        .flat_map(|direction| read.media.unit_ports(Media::Audio, direction))
        .map(|unit_port| unit_port.port)
        .filter(|port| port.has_dynamic_mappings() == dynamic)
        .collect()
}

/// A descriptor type and index, for a command to a stream port.
pub(crate) fn port_target(port: &StreamPort) -> (DescriptorType, u16) {
    (port.direction.port_type(), port.index)
}

#[cfg(test)]
#[path = "media_model_tests.rs"]
pub(crate) mod tests;
