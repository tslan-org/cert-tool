//! The tests of a call's streams from both ends (AV Calling Profile,
//! §2.2 to §2.4, §4.6): what the DUT reads of the tester's outputs before
//! it plays them, and a call in Class A.

use super::*;

use atdecc::MacAddress;
use tslan_cert_engine::call_model::{CallModel, CallOutput, fresh_model_id};
use tslan_cert_engine::calling_streams::{CallMedia, add_call_media};
use tslan_cert_engine::entity_model::DescriptorKey;
use tslan_cert_engine::model_responder::{ModelRead, ModelResponder};

/// How long after the DUT binds its inputs the tester's streams start,
/// so that a DUT that reads their clusters once bound has the time to.
const START_AFTER: Nanos = SECOND;

/// How far ahead of its sending the presentation time of each frame the
/// tester sends is.
const PRESENTED_AFTER: Nanos = 2 * MILLISECOND;

/// The tester's streams in a call and the clusters that describe them.
pub(super) struct Described {
    media: CallMedia,
    model: CallModel,
}

/// Gives `peer` sound, and pictures if `pictures`, in Class B, from an
/// entity whose model gives the `path_latency` of each, under an
/// `entity_model_id` that no DUT has seen.
pub(super) fn describe_media(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    pictures: bool,
    salt: u64,
) -> Described {
    let class = SrClass::B;
    let media = add_call_media(peer, harness, pics, class, pictures);
    let streams = peer.policy.streams.streams;
    let output = |stream: CallStream| CallOutput {
        format: stream.format,
        class,
    };
    let model = CallModel {
        entity: streams.entity,
        model_id: fresh_model_id(call_id(harness.now(), salt)),
        mac: MacAddress(harness.mac(peer.port).0),
        sound: CallOutput {
            format: SOUND_CLASS_B,
            class,
        },
        picture: streams.video.map(output),
    };
    let responder = ModelResponder::new(streams.entity, model.descriptors());
    peer.serve_model(harness.now(), responder);
    Described { media, model }
}

/// What the DUT had not read of `clusters` by `presented`, the
/// presentation time of the first frame of the stream they carry.
pub fn unread_clusters(
    reads: &[ModelRead],
    clusters: &[DescriptorKey],
    presented: Nanos,
) -> Vec<DescriptorKey> {
    clusters
        .iter()
        .filter(|cluster| {
            !reads.iter().any(|read| {
                read.descriptor == **cluster
                    && read.status == AemStatus::SUCCESS
                    && read.time < presented
            })
        })
        .copied()
        .collect()
}

/// Runs `peer` for `length`.
fn run_peer(peer: &mut CallPeer, harness: &mut dyn Harness, length: Nanos) -> Result<(), Stop> {
    let deadline = harness.now() + length;
    peer.run_until(harness, deadline, &mut |_| Control::Continue)?;
    Ok(())
}

/// Runs `peer` until the DUT's Listener declaration for each of
/// `streams` is Ready, or for [`BINDING_WAIT`]: those that are.
fn wait_for_ready(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    streams: &[u64],
) -> Result<Vec<u64>, Stop> {
    let deadline = harness.now() + BINDING_WAIT;
    loop {
        let ready: Vec<u64> = streams
            .iter()
            .copied()
            .filter(|stream_id| {
                let side = peer.streams.as_ref();
                side.and_then(|side| side.peer.registered_listener(*stream_id))
                    == Some(ListenerState::Ready)
            })
            .collect();
        if ready.len() == streams.len() || harness.now() >= deadline {
            return Ok(ready);
        }
        run_peer(peer, harness, 20 * MILLISECOND)?;
    }
}

/// In an answered call: waits for the DUT to bind its inputs to the
/// tester's streams, sends them for [`WATCH`] / 2, and says how the DUT
/// read their clusters. `Err` gives why it cannot tell.
fn played_streams(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    described: &Described,
    evidence: &mut Vec<Evidence>,
) -> Result<Result<Vec<Played>, String>, Stop> {
    let CallMedia { sound, picture } = described.media;
    let streams: Vec<u64> = std::iter::once(sound).chain(picture).collect();
    let ready = wait_for_ready(peer, harness, &streams)?;
    if !ready.contains(&sound) {
        return Ok(Err(format!(
            "the DUT did not declare Listener Ready for the tester's sound within {} s of the \
             answer, so it played nothing",
            BINDING_WAIT / SECOND
        )));
    }
    run_peer(peer, harness, START_AFTER)?;
    let started = harness.now();
    evidence.push(note(started, "the tester's call streams start"));
    if let Some(side) = peer.streams.as_mut() {
        for stream_id in &ready {
            side.peer.set_sending(started, *stream_id, true);
        }
    }
    run_peer(peer, harness, WATCH / 2)?;
    let entity = described.model.entity;
    let reads: Vec<ModelRead> = peer
        .models
        .iter()
        .filter(|model| model.entity == entity)
        .flat_map(|model| model.reads.iter().copied())
        .collect();
    evidence.push(note(
        harness.now(),
        format!(
            "the DUT read {} descriptors of the entity with the tester's outputs",
            reads.len()
        ),
    ));
    let mut played = Vec::new();
    for (name, stream_id, clusters) in [
        ("sound", Some(sound), described.model.sound_clusters()),
        ("pictures", picture, described.model.picture_clusters()),
    ] {
        let Some(stream_id) = stream_id else {
            continue;
        };
        if !ready.contains(&stream_id) {
            evidence.push(note(
                harness.now(),
                format!("the DUT did not bind an input to the tester's {name}"),
            ));
            continue;
        }
        played.push(Played {
            name,
            unread: unread_clusters(&reads, &clusters, started + PRESENTED_AFTER),
        });
    }
    Ok(Ok(played))
}

/// A stream of the tester's that the DUT bound an input to.
struct Played {
    name: &'static str,
    /// Its clusters that the DUT had not read when it had to play it.
    unread: Vec<DescriptorKey>,
}

/// What is wrong with how the DUT read the clusters of the streams it
/// played, if anything.
fn latency_problem(played: &[Played]) -> Option<String> {
    let missed: Vec<String> = played
        .iter()
        .filter(|stream| !stream.unread.is_empty())
        .map(|stream| {
            let clusters: Vec<String> =
                stream.unread.iter().map(DescriptorKey::to_string).collect();
            format!(
                "{} of the other side's {}",
                clusters.join(" and "),
                stream.name
            )
        })
        .collect();
    (!missed.is_empty()).then(|| {
        format!(
            "had not read {} by the presentation time of the stream's first frame, where §2.4 \
             has it read path_latency before it plays the stream",
            missed.join(", nor ")
        )
    })
}

/// What a DUT that read them passes with.
fn latency_summary(played: &[Played]) -> String {
    let names: Vec<&str> = played.iter().map(|stream| stream.name).collect();
    format!(
        "read the path_latency of the clusters of the other side's {} before it played them; \
         whether it presents sound and pictures the same time after their capture is not checked, \
         as that shows only at its speaker and display",
        names.join(" and ")
    )
}

pub(super) fn callee_reads_latency(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let pictures = pics.calling.pictures;
        let described = describe_media(&mut caller.peer, harness, pics, pictures, 0x0601);
        let rung = caller.call(
            harness,
            0x0602,
            if pictures { 0 } else { ring_flags::AUDIO_ONLY },
        )?;
        caller.accept(harness, &rung)?;
        let played = played_streams(&mut caller.peer, harness, &described, &mut caller.evidence)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        caller.side()?.peer.finish(harness)?;
        let played = played.map_err(|reason| caller.inconclusive(reason))?;
        match latency_problem(&played) {
            Some(problem) => Err(caller.fail(problem)),
            None => caller.pass(latency_summary(&played)),
        }
    })())
}

/// What keeps a side's streams from being the Class A streams the caller
/// stated, if anything (§4.6): sound in the Class A format, and pictures,
/// if `ours` has them, in the same format and class.
pub fn class_a_problem(ours: &SideStreams, theirs: &SideStreams) -> Option<String> {
    let Some(sound) = theirs.streams.audio else {
        return Some("stated no sound output".to_owned());
    };
    if sound.format != SOUND_CLASS_A {
        return Some(format!(
            "stated its sound as {:016x}, not in the caller's Class A format {:016x}",
            sound.format.0, SOUND_CLASS_A.0
        ));
    }
    let wanted = ours.streams.video?;
    let Some(picture) = theirs.streams.video else {
        return Some("stated no picture output".to_owned());
    };
    if !same_pictures(picture, wanted) {
        return Some(format!(
            "stated its pictures as {:016x}, not in the caller's format {:016x}",
            picture.format.0, wanted.format.0
        ));
    }
    let classes = theirs.stream_classes.unwrap_or(0);
    (classes & stream_classes::PICTURE_CLASS_A == 0)
        .then(|| "stated its pictures in Class B".to_owned())
}

pub(super) fn class_a_call(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    finish((|| {
        let mut caller = Caller::find(harness, pics)?;
        let flags = caller
            .probe(harness, TESTER_VERSION, &[])?
            .filter(|response| response.status() == CallStatus::SUCCESS.0)
            .and_then(|response| response.data.first().copied());
        let Some(flags) = flags else {
            return Err(caller.inconclusive("the DUT did not answer CALL_PROBE SUCCESS"));
        };
        if flags & probe_flags::CLASS_A == 0 {
            return Err(caller.fail(
                "leaves CLASS_A clear in its CALL_PROBE response, though its PICS claims \
                 calling.class_a",
            ));
        }
        let pictures = pics.calling.pictures;
        let media = add_call_media(&mut caller.peer, harness, pics, SrClass::A, pictures);
        let ring_flags = if pictures { 0 } else { ring_flags::AUDIO_ONLY };
        let rung = caller.call(harness, 0x5901, ring_flags)?;
        let (accept, stated) = caller.accept(harness, &rung)?;
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        let Some(stated) = stated else {
            return Err(caller.inconclusive("the DUT's CALL_ACCEPT states no streams"));
        };
        if let Some(problem) = class_a_problem(&caller.peer.policy.streams, &stated) {
            return Err(caller.fail(format!(
                "{problem}, in a call whose caller chose Class A for every stream"
            )));
        }
        let mut outputs = CallOutputs {
            learned_end: accept.time,
            sound: stated.streams.audio,
            picture: stated.streams.video.filter(|_| pictures),
            sound_stream: None,
            picture_stream: None,
        };
        if let Some(sound) = outputs.sound {
            outputs.sound_stream = Some(caller.listen(harness, sound.output)?);
        }
        if let Some(picture) = outputs.picture {
            outputs.picture_stream = Some(caller.listen(harness, picture.output)?);
        }
        let rung = caller.call(harness, 0x5902, ring_flags)?;
        caller.accept(harness, &rung)?;
        let streams: Vec<u64> = std::iter::once(media.sound).chain(media.picture).collect();
        let ready = wait_for_ready(&mut caller.peer, harness, &streams)?;
        caller.run_for(harness, WATCH)?;
        let talkers = caller.side()?.peer.registered_talkers();
        caller.end(harness, &rung, CallMessageType::HANG_UP)?;
        caller.stop_streams(harness, &outputs)?;
        let priority = class_domain(SrClass::A).priority;
        for (name, stream_id) in [
            ("sound", outputs.sound_stream),
            ("picture", outputs.picture_stream),
        ] {
            let Some(stream_id) = stream_id else {
                continue;
            };
            let advertised = talkers.iter().find(|talker| talker.stream_id == stream_id);
            match advertised {
                Some(talker) if talker.priority == priority => {}
                Some(talker) => {
                    return Err(caller.fail(format!(
                        "advertised its call {name} output with priority {} in a call in Class \
                         A, not Class A's {priority}",
                        talker.priority
                    )));
                }
                None => {
                    return Err(caller.fail(format!(
                        "did not advertise its call {name} output while a call in Class A lasted"
                    )));
                }
            }
        }
        let missed_pictures = media
            .picture
            .is_some_and(|picture| !ready.contains(&picture));
        let takes_pictures = !missed_pictures || {
            let mut atdecc = Atdecc::new(harness);
            let inputs = caller.input_formats(harness, &mut atdecc)?;
            inputs.iter().flatten().any(is_mjpeg)
        };
        let received = media.picture.filter(|_| takes_pictures);
        for (name, stream_id) in [("sound", Some(media.sound)), ("pictures", received)] {
            if stream_id.is_some_and(|stream_id| !ready.contains(&stream_id)) {
                return Err(caller.fail(format!(
                    "did not declare Listener Ready for the caller's {name} in Class A within {} \
                     s of the answer",
                    BINDING_WAIT / SECOND
                )));
            }
        }
        caller.pass(match (pictures, takes_pictures) {
            (false, _) => "sent and received the sound of a call in Class A",
            (true, true) => "sent and received the sound and pictures of a call in Class A",
            (true, false) => {
                "sent the sound and pictures of a call in Class A and received its sound; it has \
                 no STREAM_INPUT that takes MJPEG, which CALL-01.1 judges"
            }
        })
    })())
}

/// CALL-06.2's part once the DUT's call to the tester has rung: answers it
/// and says how the DUT read the clusters of what it played.
pub(super) fn judge_played(
    callee: &mut caller_checks::Callee,
    harness: &mut dyn Harness,
    described: &Described,
) -> Result<Result<(bool, String), String>, Stop> {
    let played = played_streams(&mut callee.peer, harness, described, &mut callee.evidence)?;
    Ok(played.map(|played| match latency_problem(&played) {
        Some(problem) => (false, problem),
        None => (true, latency_summary(&played)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(index: u16, time: Nanos, status: AemStatus) -> ModelRead {
        ModelRead {
            time,
            controller: EntityId(1),
            descriptor: cluster(index),
            status,
        }
    }

    fn cluster(index: u16) -> DescriptorKey {
        DescriptorKey::new(0, DescriptorType::AUDIO_CLUSTER, index)
    }

    #[test]
    fn a_cluster_counts_once_read_before_the_first_presentation_time() {
        let clusters = [cluster(0), cluster(1)];
        let in_time = [
            read(0, 10, AemStatus::SUCCESS),
            read(1, 19, AemStatus::SUCCESS),
        ];
        assert_eq!(unread_clusters(&in_time, &clusters, 20), []);
        assert_eq!(unread_clusters(&in_time, &clusters, 19), [cluster(1)]);
        let refused = [read(0, 10, AemStatus::NO_SUCH_DESCRIPTOR)];
        assert_eq!(unread_clusters(&refused, &clusters, 20), clusters);
        assert_eq!(unread_clusters(&[], &[], 20), []);
    }

    #[test]
    fn a_missed_cluster_is_named() {
        let stream = |name, unread| Played { name, unread };
        assert_eq!(latency_problem(&[stream("sound", vec![])]), None);
        let problem = latency_problem(&[
            stream("sound", vec![]),
            stream("pictures", vec![cluster(1)]),
        ])
        .expect("a problem");
        assert!(
            problem.contains("pictures") && !problem.contains("sound"),
            "{problem}"
        );
    }

    fn side(sound: StreamFormat, picture: Option<StreamFormat>, classes: u8) -> SideStreams {
        SideStreams {
            streams: CallStreams {
                entity: TESTER_ENTITY,
                video: picture.map(|format| CallStream { output: 1, format }),
                audio: Some(CallStream {
                    output: 0,
                    format: sound,
                }),
            },
            stream_classes: Some(classes),
            accept_flags: None,
        }
    }

    #[test]
    fn a_class_a_call_has_no_stream_in_class_b() {
        let both = stream_classes::SOUND_CLASS_A | stream_classes::PICTURE_CLASS_A;
        let ours = side(SOUND_CLASS_A, Some(MJPEG_720P), both);
        assert_eq!(class_a_problem(&ours, &ours), None);
        for fallen_back in [
            side(
                SOUND_CLASS_B,
                Some(MJPEG_720P),
                stream_classes::PICTURE_CLASS_A,
            ),
            side(
                SOUND_CLASS_A,
                Some(MJPEG_720P),
                stream_classes::SOUND_CLASS_A,
            ),
            side(SOUND_CLASS_A, None, both),
        ] {
            assert!(class_a_problem(&ours, &fallen_back).is_some());
        }
        let sound_alone = side(SOUND_CLASS_A, None, stream_classes::SOUND_CLASS_A);
        assert_eq!(class_a_problem(&sound_alone, &sound_alone), None);
    }
}
