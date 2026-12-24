//! The tests of [`crate::media_model`] that change the DUT's formats,
//! rates and mappings, or take its streams. Each puts back what it
//! changed, and says in its evidence where the DUT would not let it.

use std::collections::{BTreeMap, BTreeSet};

use atdecc::aem::{AudioMapping, MAX_MAPPINGS_PER_CHANGE, MappingChange};
use atdecc::descriptor::{DescriptorType, SamplingRate};
use atdecc::stream_format::StreamFormat;
use atdecc::{AemStatus, EntityId};
use tslan_cert_engine::atdecc::{AemAnswer, Atdecc, AtdeccError, status_name};
use tslan_cert_engine::media::MediaStream;
use tslan_cert_engine::media_access::{MediaRead, read_media};
use tslan_cert_engine::media_audio::{AafFormat, BIT_DEPTHS, at_bit_depth};
use tslan_cert_engine::media_model::{
    Direction, FrameSize, Media, StreamPort, VideoCluster, VideoClusterFormat, VideoFormat,
};
use tslan_cert_engine::media_raw::{AllowedPictures, RawFormat};
use tslan_cert_engine::media_video::{self, VideoReport, mjpeg_format, size_name};
use tslan_cert_engine::restart::restart_and_wait;
use tslan_cert_engine::srp::{SrpPeer, class_domain};
use tslan_cert_engine::voice_streams::{listen_to_output, stop_listening};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MILLISECOND, Nanos, Outcome, SECOND, Verdict,
};

use crate::audio::{CAPTURE, Finding, STREAM_WAIT, capture_output};
use crate::media_model::{
    Parts, audio_ports, channels, directions, port_label, port_streams, port_target, rate_text,
    read_dut, streams, video_clusters,
};
use crate::raw_video::{Lead, check_raw_in_use, take_raw};
use crate::{Pics, Role, SrClass};

type Mappings = BTreeSet<AudioMapping>;

/// Keeps a DUT's refusal or silence apart from an error of the harness,
/// which ends the test.
fn settle<T>(result: Result<T, AtdeccError>) -> Result<Result<T, AtdeccError>, HarnessError> {
    match result {
        Err(AtdeccError::Harness(error)) => Err(error),
        other => Ok(other),
    }
}

/// A stream's label, for messages.
fn stream_label(direction: Direction, index: u16) -> String {
    match direction {
        Direction::Input => format!("STREAM_INPUT {index}"),
        Direction::Output => format!("STREAM_OUTPUT {index}"),
    }
}

/// "channel 1 of stream 0 at cluster 0", for messages.
fn mapping_text(mapping: &AudioMapping) -> String {
    format!(
        "channel {} of stream {} at cluster {}",
        mapping.stream_channel + 1,
        mapping.stream_index,
        mapping.cluster_offset
    )
}

/// The mapping of a stream's channel to the first channel of the cluster
/// at `cluster_offset`.
fn mapping(stream_index: u16, stream_channel: u16, cluster_offset: u16) -> AudioMapping {
    AudioMapping {
        stream_index,
        stream_channel,
        cluster_offset,
        cluster_channel: 0,
    }
}

/// The answer to a command: its status, or why there is none.
fn answer_text(answer: &Result<AemStatus, AtdeccError>) -> String {
    match answer {
        Ok(status) => status_name(*status),
        Err(error) => error.to_string(),
    }
}

/// A mapping to take away from a port, and the one to add in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Move {
    from: AudioMapping,
    to: AudioMapping,
}

/// Moves the first mapping of a port to another channel of its stream,
/// one free on an output, or adds the same one again where there is none.
/// `None` where it has no mapping.
fn choose_move(
    direction: Direction,
    mappings: &Mappings,
    channels_of: impl Fn(u16) -> u16,
) -> Option<Move> {
    let from = *mappings.first()?;
    let free = |channel: &u16| match direction {
        Direction::Input => *channel != from.stream_channel,
        Direction::Output => !mappings.iter().any(|other| {
            (other.stream_index, other.stream_channel) == (from.stream_index, *channel)
        }),
    };
    let to = (0..channels_of(from.stream_index)).find(free);
    Some(Move {
        from,
        to: AudioMapping {
            stream_channel: to.unwrap_or(from.stream_channel),
            ..from
        },
    })
}

/// The format of a stream at its other bit depth, if it lists that.
fn other_depth(stream: &MediaStream) -> Option<StreamFormat> {
    let current = AafFormat::of(stream.current_format)?;
    BIT_DEPTHS
        .into_iter()
        .filter(|bit_depth| current.is_at_depth(24) || current.is_at_depth(32) && *bit_depth != 32)
        .map(|bit_depth| at_bit_depth(stream.current_format, bit_depth))
        .find(|format| *format != stream.current_format && stream.formats.contains(format))
}

/// Another AAF format the stream lists, of the class it has and with at
/// least its channels: its own at the other bit depth where it lists that.
fn another_format(stream: &MediaStream) -> Option<StreamFormat> {
    let current = AafFormat::of(stream.current_format)?;
    other_depth(stream).or_else(|| {
        stream
            .formats
            .iter()
            .copied()
            .filter(|format| *format != stream.current_format)
            .find(|format| {
                AafFormat::of(*format).is_some_and(|found| {
                    found.channels >= current.channels && found.class() == current.class()
                })
            })
    })
}

/// The format the stream lists of `size` channels most like its current
/// one: of its rate and class, and its bit depth where it can be.
fn format_of_size(stream: &MediaStream, size: u16) -> Option<StreamFormat> {
    let current = AafFormat::of(stream.current_format)?;
    stream
        .formats
        .iter()
        .copied()
        .filter_map(|format| Some((format, AafFormat::of(format)?)))
        .filter(|(_, found)| {
            found.channels == size
                && !found.up_to
                && found.rate == current.rate
                && found.class() == current.class()
        })
        .min_by_key(|(_, found)| found.bit_depth != current.bit_depth)
        .map(|(format, _)| format)
}

/// The DUT as one test changes it, and what the test has found.
struct Bench {
    atdecc: Atdecc,
    read: MediaRead,
    evidence: Vec<Evidence>,
    parts: Parts,
}

impl Bench {
    fn open(harness: &mut dyn Harness) -> Result<Self, Outcome> {
        read_dut(harness).map(|(atdecc, read, evidence)| Self {
            atdecc,
            read,
            evidence,
            parts: Parts::default(),
        })
    }

    fn note(&mut self, harness: &dyn Harness, note: impl Into<String>) {
        self.evidence.push(Evidence {
            time: harness.now(),
            note: note.into(),
        });
    }

    fn fail(&mut self, failure: impl Into<String>) {
        self.parts.failures.push(failure.into());
    }

    fn unjudged(&mut self, why: impl Into<String>) {
        self.parts.unjudged.push(why.into());
    }

    /// Leaves a part open for the reason `outcome` gives, and keeps what
    /// the other parts found.
    fn leave_open(&mut self, outcome: Outcome) {
        self.evidence.extend(outcome.evidence);
        self.unjudged(outcome.summary);
    }

    fn finish(self, harness: &dyn Harness, passed: &str) -> Outcome {
        self.parts
            .finding(passed)
            .outcome(harness.now(), self.evidence)
    }

    fn entity(
        &mut self,
        harness: &mut dyn Harness,
    ) -> Result<Result<EntityId, Outcome>, HarnessError> {
        Ok(match settle(self.atdecc.entity(harness, 0))? {
            Ok(entity) => Ok(entity.id),
            Err(error) => Err(Outcome::inconclusive(
                format!("the DUT's ATDECC entity cannot be found: {error}"),
                std::mem::take(&mut self.evidence),
            )),
        })
    }

    fn stream(&self, direction: Direction, index: u16) -> Option<MediaStream> {
        self.read.media.stream(direction, index).cloned()
    }

    /// The channels a stream has in the format its descriptor gave.
    fn channels(&self, direction: Direction, index: u16) -> u16 {
        self.stream(direction, index)
            .and_then(|stream| channels(stream.current_format))
            .unwrap_or(0)
    }

    /// The dynamic mappings of a port now, and its number_of_maps.
    fn mappings(
        &mut self,
        harness: &mut dyn Harness,
        port: &StreamPort,
    ) -> Result<Option<(Mappings, usize)>, HarnessError> {
        let (descriptor_type, index) = port_target(port);
        match settle(self.atdecc.audio_maps(harness, 0, descriptor_type, index))? {
            Ok(maps) => Ok(Some((maps.concat().into_iter().collect(), maps.len()))),
            Err(error) => {
                let label = port_label(port.direction, port.index);
                self.unjudged(format!("the mappings of {label} cannot be read: {error}"));
                Ok(None)
            }
        }
    }

    /// Adds or removes mappings, as many commands as they need: the first
    /// status that is not SUCCESS, or SUCCESS.
    fn change(
        &mut self,
        harness: &mut dyn Harness,
        change: MappingChange,
        port: &StreamPort,
        mappings: &[AudioMapping],
    ) -> Result<Result<AemStatus, AtdeccError>, HarnessError> {
        let (descriptor_type, index) = port_target(port);
        for part in mappings.chunks(MAX_MAPPINGS_PER_CHANGE) {
            let answer = settle(self.atdecc.change_audio_mappings(
                harness,
                0,
                change,
                descriptor_type,
                index,
                part,
            ))?;
            match answer {
                Ok(answer) if answer.succeeded() => {}
                Ok(answer) => return Ok(Ok(answer.status)),
                Err(error) => return Ok(Err(error)),
            }
        }
        Ok(Ok(AemStatus::SUCCESS))
    }

    /// Changes the mappings of a port, and has it fail unless the DUT
    /// answers SUCCESS and then gives `expected`. Whether it did.
    fn change_and_check(
        &mut self,
        harness: &mut dyn Harness,
        change: MappingChange,
        port: &StreamPort,
        mappings: &[AudioMapping],
        expected: &Mappings,
    ) -> Result<bool, HarnessError> {
        let label = port_label(port.direction, port.index);
        let command = match change {
            MappingChange::Add => "ADD_AUDIO_MAPPINGS",
            MappingChange::Remove => "REMOVE_AUDIO_MAPPINGS",
        };
        let named: Vec<String> = mappings.iter().map(mapping_text).collect();
        let answer = self.change(harness, change, port, mappings)?;
        self.note(
            harness,
            format!(
                "{command} of {label}, {}: {}",
                named.join(" and "),
                answer_text(&answer)
            ),
        );
        if answer != Ok(AemStatus::SUCCESS) {
            self.fail(format!(
                "{command} of {label} did not succeed: {}",
                answer_text(&answer)
            ));
            return Ok(false);
        }
        let Some((now, _)) = self.mappings(harness, port)? else {
            return Ok(false);
        };
        if now != *expected {
            self.fail(format!(
                "GET_AUDIO_MAP of {label} gives {} mappings after {command}, not the {} it should \
                 have",
                now.len(),
                expected.len()
            ));
            return Ok(false);
        }
        Ok(true)
    }

    /// Gives a port the mappings `original` again, and notes it where the
    /// DUT does not take them.
    fn restore_mappings(
        &mut self,
        harness: &mut dyn Harness,
        port: &StreamPort,
        original: &Mappings,
    ) -> Result<(), HarnessError> {
        let (descriptor_type, index) = port_target(port);
        let maps = settle(self.atdecc.audio_maps(harness, 0, descriptor_type, index))?;
        let now: Mappings = maps.unwrap_or_default().concat().into_iter().collect();
        let more: Vec<AudioMapping> = now.difference(original).copied().collect();
        let missing: Vec<AudioMapping> = original.difference(&now).copied().collect();
        let mut problems = Vec::new();
        for (change, mappings) in [(MappingChange::Remove, more), (MappingChange::Add, missing)] {
            let answer = self.change(harness, change, port, &mappings)?;
            if answer != Ok(AemStatus::SUCCESS) {
                problems.push(answer_text(&answer));
            }
        }
        if !problems.is_empty() {
            let label = port_label(port.direction, port.index);
            self.note(
                harness,
                format!(
                    "the mappings of {label} could not be put back: {}",
                    problems.join(", ")
                ),
            );
        }
        Ok(())
    }

    /// SET_STREAM_FORMAT: the format in the answer to one that succeeds.
    fn set_format(
        &mut self,
        harness: &mut dyn Harness,
        direction: Direction,
        index: u16,
        format: StreamFormat,
    ) -> Result<Result<StreamFormat, AtdeccError>, HarnessError> {
        let descriptor_type = direction.stream_type();
        settle(
            self.atdecc
                .set_stream_format(harness, 0, descriptor_type, index, format),
        )
    }

    fn format(
        &mut self,
        harness: &mut dyn Harness,
        direction: Direction,
        index: u16,
    ) -> Result<Result<StreamFormat, AtdeccError>, HarnessError> {
        let descriptor_type = direction.stream_type();
        settle(
            self.atdecc
                .stream_format(harness, 0, descriptor_type, index),
        )
    }

    /// Sets a format and has it fail unless the DUT echoes it. Whether it
    /// did.
    fn set_and_check_format(
        &mut self,
        harness: &mut dyn Harness,
        direction: Direction,
        index: u16,
        format: StreamFormat,
    ) -> Result<bool, HarnessError> {
        let label = stream_label(direction, index);
        match self.set_format(harness, direction, index, format)? {
            Ok(echoed) if echoed == format => {
                self.note(harness, format!("set {label} to {:#018x}", format.0));
                Ok(true)
            }
            Ok(echoed) => {
                self.fail(format!(
                    "SET_STREAM_FORMAT of {label} to {:#018x} was answered with {:#018x}",
                    format.0, echoed.0
                ));
                Ok(false)
            }
            Err(error) => {
                self.fail(format!(
                    "SET_STREAM_FORMAT of {label} to {:#018x} did not succeed: {error}",
                    format.0
                ));
                Ok(false)
            }
        }
    }

    /// Gives a stream its format again, and notes it where the DUT does
    /// not take it.
    fn restore_format(
        &mut self,
        harness: &mut dyn Harness,
        direction: Direction,
        index: u16,
        format: StreamFormat,
    ) -> Result<(), HarnessError> {
        if let Err(error) = self.set_format(harness, direction, index, format)? {
            let label = stream_label(direction, index);
            self.note(
                harness,
                format!("the format of {label} could not be put back: {error}"),
            );
        }
        Ok(())
    }

    /// Asks for a format the DUT has to refuse with `wanted`, and keep the
    /// one it has. `why` says what makes it.
    fn refuses_format(
        &mut self,
        harness: &mut dyn Harness,
        (direction, index): (Direction, u16),
        format: StreamFormat,
        wanted: AemStatus,
        why: &str,
    ) -> Result<(), HarnessError> {
        let label = stream_label(direction, index);
        let before = match self.format(harness, direction, index)? {
            Ok(before) => before,
            Err(error) => {
                self.unjudged(format!("the format of {label} cannot be read: {error}"));
                return Ok(());
            }
        };
        let answer = self
            .set_format(harness, direction, index, format)?
            .map(|_| AemStatus::SUCCESS);
        let answer = match answer {
            Err(AtdeccError::Refused { status, .. }) => Ok(AemStatus(status)),
            other => other,
        };
        self.note(
            harness,
            format!(
                "SET_STREAM_FORMAT of {label} to {:#018x} {why}: {}",
                format.0,
                answer_text(&answer)
            ),
        );
        if answer != Ok(wanted) {
            self.fail(format!(
                "SET_STREAM_FORMAT of {label} {why} was answered with {}, not {}",
                answer_text(&answer),
                status_name(wanted)
            ));
        }
        match self.format(harness, direction, index)? {
            Ok(after) if after != before => {
                self.fail(format!(
                    "SET_STREAM_FORMAT changed the format of {label} {why}"
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// Runs `step` while stream input 0 is bound to a stream of the
    /// tester's: the outcome when it cannot be bound.
    fn while_bound(
        &mut self,
        harness: &mut dyn Harness,
        pics: &Pics,
        step: impl FnOnce(&mut Self, &mut dyn Harness) -> Result<(), HarnessError>,
    ) -> Result<Result<(), Outcome>, HarnessError> {
        let dut = match self.entity(harness)? {
            Ok(dut) => dut,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let mut peer = crate::srp::neighbor(harness, pics);
        let vlan = class_domain(SrClass::A).vlan_id;
        let stream = crate::srp::tester_stream(&peer, &mut self.atdecc, harness, pics, 0, vlan);
        peer.add_stream(harness.now(), stream, true);
        let bound = crate::srp::bind_first_input(&mut peer, harness, dut, &mut self.evidence)?;
        if let Err(outcome) = bound {
            peer.finish(harness)?;
            return Ok(Err(outcome));
        }
        step(self, harness)?;
        crate::srp::tidy_listener(&mut peer, harness, dut)?;
        Ok(Ok(()))
    }
}

/// Opens the bench, or gives the outcome.
macro_rules! open {
    ($harness:expr) => {
        match Bench::open($harness) {
            Ok(bench) => bench,
            Err(outcome) => return Ok(outcome),
        }
    };
}

/// The dynamic port of stream input 0, if its mappings are dynamic.
fn first_input_port(bench: &Bench, pics: &Pics) -> Option<StreamPort> {
    audio_ports(&bench.read, pics, true)
        .into_iter()
        .filter(|port| port.direction == Direction::Input)
        .find(|port| port_streams(&bench.read, port).contains(&0))
}

/// BA-13.
pub(crate) fn run_mapping_while_bound(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    for port in audio_ports(&bench.read, pics, false) {
        if port.direction == Direction::Input {
            bench.fail(format!(
                "{} has {} AUDIO_MAPs, where its mappings have to be dynamic",
                port_label(port.direction, port.index),
                port.maps.len()
            ));
        }
    }
    let Some(port) = first_input_port(&bench, pics) else {
        bench.unjudged("no STREAM_PORT_INPUT with dynamic mappings has stream input 0");
        return Ok(bench.finish(harness, ""));
    };
    let Some((original, _)) = bench.mappings(harness, &port)? else {
        return Ok(bench.finish(harness, ""));
    };
    let bound = bench.while_bound(harness, pics, |bench, harness| {
        move_mapping(bench, harness, &port, &original)
    })?;
    bench.restore_mappings(harness, &port, &original)?;
    if let Err(outcome) = bound {
        bench.leave_open(outcome);
    }
    Ok(bench.finish(
        harness,
        "its input mappings are dynamic, and changed while the input was bound",
    ))
}

/// Moves one mapping of `port` and checks each step; a port without a
/// mapping gets one and loses it.
fn move_mapping(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    port: &StreamPort,
    original: &Mappings,
) -> Result<(), HarnessError> {
    let direction = port.direction;
    let chosen = choose_move(direction, original, |stream| {
        bench.channels(direction, stream)
    });
    let Some(Move { from, to }) = chosen else {
        let Some(stream) = port_streams(&bench.read, port).first().copied() else {
            bench.unjudged(format!(
                "no audio stream belongs to {}",
                port_label(direction, port.index)
            ));
            return Ok(());
        };
        let first = mapping(stream, 0, 0);
        let one = Mappings::from([first]);
        if bench.change_and_check(harness, MappingChange::Add, port, &[first], &one)? {
            bench.change_and_check(harness, MappingChange::Remove, port, &[first], original)?;
        }
        return Ok(());
    };
    let mut expected = original.clone();
    expected.remove(&from);
    if bench.change_and_check(harness, MappingChange::Remove, port, &[from], &expected)? {
        expected.insert(to);
        bench.change_and_check(harness, MappingChange::Add, port, &[to], &expected)?;
    }
    Ok(())
}

/// BA-15.
pub(crate) fn run_audio_commands(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let mut asked = 0;
    for direction in directions(pics) {
        let audio: Vec<MediaStream> = streams(&bench.read, direction, MediaStream::is_audio)
            .into_iter()
            .filter(|stream| !stream.is_video())
            .cloned()
            .collect();
        for stream in audio {
            asked += 1;
            let label = stream.label();
            let current = stream.current_format;
            match bench.format(harness, direction, stream.index)? {
                Ok(format) if format == current => {}
                Ok(format) => bench.fail(format!(
                    "GET_STREAM_FORMAT of {label} gives {:#018x}, its descriptor {:#018x}",
                    format.0, current.0
                )),
                Err(error) => bench.fail(format!("{label}: {error}")),
            }
            let other = other_depth(&stream);
            if other.is_none() {
                bench.note(
                    harness,
                    format!("{label} lists its format at one bit depth, so it is set to that"),
                );
            }
            if bench.set_and_check_format(
                harness,
                direction,
                stream.index,
                other.unwrap_or(current),
            )? && other.is_some()
            {
                bench.set_and_check_format(harness, direction, stream.index, current)?;
            }
        }
    }
    let units: Vec<(u16, SamplingRate)> = bench
        .read
        .media
        .audio_units
        .iter()
        .map(|unit| (unit.index, unit.current_sampling_rate))
        .collect();
    for (unit, rate) in units {
        asked += 1;
        check_unit_rate(&mut bench, harness, unit, rate)?;
    }
    for port in audio_ports(&bench.read, pics, true) {
        let Some((original, _)) = bench.mappings(harness, &port)? else {
            let label = port_label(port.direction, port.index);
            bench.fail(format!(
                "GET_AUDIO_MAP of {label} does not give its mappings"
            ));
            continue;
        };
        if let Some(first) = original.first().copied() {
            let mut fewer = original.clone();
            fewer.remove(&first);
            if bench.change_and_check(harness, MappingChange::Remove, &port, &[first], &fewer)? {
                bench.change_and_check(harness, MappingChange::Add, &port, &[first], &original)?;
            }
            bench.restore_mappings(harness, &port, &original)?;
        }
    }
    if asked == 0 {
        bench.unjudged("the DUT has neither an audio stream nor an AUDIO_UNIT");
    }
    Ok(bench.finish(
        harness,
        "it took every format, sampling rate and mapping command, and echoed it",
    ))
}

/// GET_SAMPLING_RATE and SET_SAMPLING_RATE of an AUDIO_UNIT, to the rate
/// its descriptor gives.
fn check_unit_rate(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    unit: u16,
    rate: SamplingRate,
) -> Result<(), HarnessError> {
    let audio_unit = DescriptorType::AUDIO_UNIT;
    match settle(bench.atdecc.sampling_rate(harness, 0, audio_unit, unit))? {
        Ok(found) if found == rate => {}
        Ok(found) => bench.fail(format!(
            "GET_SAMPLING_RATE of AUDIO_UNIT {unit} gives {} Hz, its descriptor {} Hz",
            found.base_frequency(),
            rate.base_frequency()
        )),
        Err(error) => bench.fail(format!("AUDIO_UNIT {unit}: {error}")),
    }
    let set = bench
        .atdecc
        .set_sampling_rate(harness, 0, audio_unit, unit, rate);
    let problem = rate_problem(settle(set)?, rate);
    bench.note(
        harness,
        format!(
            "SET_SAMPLING_RATE of AUDIO_UNIT {unit} to {} Hz: {}",
            rate.base_frequency(),
            problem.as_deref().unwrap_or("SUCCESS")
        ),
    );
    if let Some(problem) = problem {
        bench.fail(format!("SET_SAMPLING_RATE of AUDIO_UNIT {unit}: {problem}"));
    }
    Ok(())
}

/// What is wrong with the answer to a SET_SAMPLING_RATE of `rate`, if
/// anything.
fn rate_problem(answer: Result<AemAnswer, AtdeccError>, rate: SamplingRate) -> Option<String> {
    match answer {
        Err(error) => Some(error.to_string()),
        Ok(answer) if !answer.succeeded() => Some(status_name(answer.status)),
        Ok(answer) => (answer.payload.get(4..8) != Some(&rate.0.to_be_bytes()[..]))
            .then(|| "the answer does not echo the rate".to_owned()),
    }
}

/// BA-16.
pub(crate) fn run_unsafe_formats(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let audio = |stream: &MediaStream| AafFormat::of(stream.current_format).is_some();
    if pics.has_role(Role::Talker) {
        let output = streams(&bench.read, Direction::Output, audio)
            .first()
            .map(|stream| (*stream).clone());
        match output {
            None => bench.unjudged("the DUT has no stream output whose current format is AAF"),
            Some(output) => refuse_while_streaming(&mut bench, harness, pics, &output)?,
        }
    }
    if pics.has_role(Role::Listener) {
        let input = bench
            .stream(Direction::Input, 0)
            .filter(|stream| audio(stream));
        match input.map(|input| (another_format(&input), input)) {
            None => bench.unjudged("the DUT's stream input 0 does not take AAF"),
            Some((None, _)) => bench.unjudged("STREAM_INPUT 0 lists no other format to ask for"),
            Some((Some(other), input)) => {
                let bound = bench.while_bound(harness, pics, |bench, harness| {
                    let target = (Direction::Input, 0);
                    let refusal = AemStatus::STREAM_IS_RUNNING;
                    bench.refuses_format(harness, target, other, refusal, "while it was bound")
                })?;
                if let Err(outcome) = bound {
                    bench.leave_open(outcome);
                }
                bench.restore_format(harness, Direction::Input, 0, input.current_format)?;
            }
        }
    }
    refuse_missing_channel(&mut bench, harness, pics)?;
    Ok(bench.finish(
        harness,
        "it refused every format change of a stream in use, or without a mapped channel",
    ))
}

/// Asks for another format of a stream output the tester listens to.
fn refuse_while_streaming(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    pics: &Pics,
    output: &MediaStream,
) -> Result<(), HarnessError> {
    let label = output.label();
    let Some(other) = another_format(output) else {
        bench.unjudged(format!("{label} lists no other format to ask for"));
        return Ok(());
    };
    let Ok(dut) = bench.entity(harness)? else {
        bench.unjudged("the DUT's ATDECC entity cannot be found");
        return Ok(());
    };
    let mut peer = crate::srp::neighbor(harness, pics);
    let stream_id = match listen_to_output(&mut peer, harness, dut, output.index)? {
        Ok(declaration) => declaration.stream_id,
        Err(reason) => {
            peer.finish(harness)?;
            bench.unjudged(reason);
            return Ok(());
        }
    };
    let deadline = harness.now() + STREAM_WAIT;
    let streams = peer
        .wait_for_stream(harness, deadline, stream_id)?
        .is_some();
    if streams {
        let target = (Direction::Output, output.index);
        let refusal = AemStatus::STREAM_IS_RUNNING;
        bench.refuses_format(harness, target, other, refusal, "while it was streaming")?;
    } else {
        bench.unjudged(format!("the DUT did not send the stream of {label}"));
    }
    stop_listening(&mut peer, harness, dut, output.index, stream_id)?;
    peer.finish(harness)?;
    bench.restore_format(
        harness,
        Direction::Output,
        output.index,
        output.current_format,
    )
}

/// Asks a stopped stream of 8 channels, with its last one mapped, for 2.
fn refuse_missing_channel(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<(), HarnessError> {
    const WIDE: u16 = 8;
    const NARROW: u16 = 2;
    let ports = audio_ports(&bench.read, pics, true);
    let found = ports.iter().find_map(|port| {
        let mut own = port_streams(&bench.read, port).into_iter();
        own.find_map(|index| {
            let stream = bench.stream(port.direction, index)?;
            let formats = (
                format_of_size(&stream, WIDE)?,
                format_of_size(&stream, NARROW)?,
            );
            Some((port.clone(), stream, formats))
        })
    });
    let Some((port, stream, (wide, narrow))) = found else {
        bench.note(
            harness,
            "no stream with dynamic mappings lists 8 and 2 channels, so no format can lack a \
             mapped channel",
        );
        return Ok(());
    };
    let (direction, index) = (port.direction, stream.index);
    let Some((original, _)) = bench.mappings(harness, &port)? else {
        return Ok(());
    };
    if let Err(error) = bench.set_format(harness, direction, index, wide)? {
        bench.unjudged(format!(
            "{} does not take 8 channels: {error}",
            stream.label()
        ));
        return Ok(());
    }
    let taken = original
        .iter()
        .find(|mapping| mapping.stream_index == index)
        .or_else(|| original.first())
        .copied();
    let last = mapping(
        index,
        WIDE - 1,
        taken.map_or(0, |mapping| mapping.cluster_offset),
    );
    let removed: Vec<AudioMapping> = taken
        .into_iter()
        .filter(|_| direction == Direction::Input)
        .collect();
    let mut answer = bench.change(harness, MappingChange::Remove, &port, &removed)?;
    if answer == Ok(AemStatus::SUCCESS) {
        answer = bench.change(harness, MappingChange::Add, &port, &[last])?;
    }
    if answer == Ok(AemStatus::SUCCESS) {
        let why = "with channel 8 mapped, to 2 channels";
        let refusal = AemStatus::BAD_ARGUMENTS;
        bench.refuses_format(harness, (direction, index), narrow, refusal, why)?;
    } else {
        bench.unjudged(format!(
            "channel 8 of {} could not be mapped: {}",
            stream.label(),
            answer_text(&answer)
        ));
    }
    if !removed.is_empty() || answer == Ok(AemStatus::SUCCESS) {
        // The mappings go back first, as the narrower format lacks one.
        bench.restore_mappings(harness, &port, &original)?;
    }
    bench.restore_format(harness, direction, index, stream.current_format)
}

/// BA-17.
pub(crate) fn run_invalid_mappings(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let mut asked = 0;
    for port in audio_ports(&bench.read, pics, true) {
        let Some((original, _)) = bench.mappings(harness, &port)? else {
            continue;
        };
        asked += 1;
        refuse_invalid(&mut bench, harness, &port, &original)?;
        bench.restore_mappings(harness, &port, &original)?;
    }
    for port in audio_ports(&bench.read, pics, false) {
        if port.direction == Direction::Input {
            continue;
        }
        let Some(first) = bench.read.media.audio_mappings(&port).first().copied() else {
            continue;
        };
        asked += 1;
        let label = port_label(port.direction, port.index);
        for (change, command) in [
            (MappingChange::Remove, "REMOVE_AUDIO_MAPPINGS"),
            (MappingChange::Add, "ADD_AUDIO_MAPPINGS"),
        ] {
            let answer = bench.change(harness, change, &port, &[first])?;
            let text = answer_text(&answer);
            bench.note(harness, format!("{command} of {label}: {text}"));
            if answer != Ok(AemStatus::NOT_SUPPORTED) {
                bench.fail(format!(
                    "{command} of {label}, which has an AUDIO_MAP, was answered with {text}, not \
                     NOT_SUPPORTED"
                ));
            }
        }
    }
    if asked == 0 {
        bench.unjudged("the DUT has no audio stream port with mappings");
    }
    Ok(bench.finish(
        harness,
        "it refused every invalid mapping, and added none of a refused command",
    ))
}

/// Asks a port with dynamic mappings for two sets of mappings of which one
/// is invalid.
fn refuse_invalid(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    port: &StreamPort,
    original: &Mappings,
) -> Result<(), HarnessError> {
    let direction = port.direction;
    let label = port_label(direction, port.index);
    let mut kept = original.clone();
    let valid = match original.first().copied() {
        Some(first) => {
            let answer = bench.change(harness, MappingChange::Remove, port, &[first])?;
            if answer != Ok(AemStatus::SUCCESS) {
                let text = answer_text(&answer);
                bench.unjudged(format!("{label} does not let go of a mapping: {text}"));
                return Ok(());
            }
            kept.remove(&first);
            first
        }
        None => match port_streams(&bench.read, port).first() {
            Some(stream) => mapping(*stream, 0, 0),
            None => {
                bench.unjudged(format!("no audio stream belongs to {label}"));
                return Ok(());
            }
        },
    };
    let stream = valid.stream_index;
    let count = bench.channels(direction, stream);
    let clusters = u16::try_from(port.clusters.len()).unwrap_or(u16::MAX);
    let other_cluster = (0..clusters).find(|offset| *offset != valid.cluster_offset);
    let absent = AudioMapping {
        stream_channel: count,
        cluster_offset: other_cluster.unwrap_or(valid.cluster_offset),
        ..valid
    };
    let double = match direction {
        Direction::Input => (0..count)
            .find(|channel| *channel != valid.stream_channel)
            .map(|stream_channel| AudioMapping {
                stream_channel,
                ..valid
            }),
        Direction::Output => other_cluster.map(|cluster_offset| AudioMapping {
            cluster_offset,
            ..valid
        }),
    };
    if double.is_none() {
        bench.note(
            harness,
            format!("{label} has one channel, so no two can be mapped to the same place"),
        );
    }
    let sets = [
        (Some(absent), "with a channel the stream lacks"),
        (double, "with two mappings to the same place"),
    ];
    for (invalid, what) in sets {
        let Some(invalid) = invalid else {
            continue;
        };
        let answer = bench.change(harness, MappingChange::Add, port, &[valid, invalid])?;
        let text = answer_text(&answer);
        bench.note(
            harness,
            format!("ADD_AUDIO_MAPPINGS of {label} {what}: {text}"),
        );
        if answer != Ok(AemStatus::BAD_ARGUMENTS) {
            bench.fail(format!(
                "ADD_AUDIO_MAPPINGS of {label} {what} was answered with {text}, not BAD_ARGUMENTS"
            ));
        }
        let Some((now, _)) = bench.mappings(harness, port)? else {
            return Ok(());
        };
        if now != kept {
            bench.fail(format!(
                "ADD_AUDIO_MAPPINGS of {label} {what} left {} mappings where there were {}",
                now.len(),
                kept.len()
            ));
            bench.restore_mappings(harness, port, &kept)?;
        }
    }
    Ok(())
}

/// BA-18.
pub(crate) fn run_map_count(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let ports = audio_ports(&bench.read, pics, true);
    if ports.is_empty() {
        if audio_ports(&bench.read, pics, false).is_empty() {
            bench.unjudged("the DUT has no audio stream port");
        }
        let passed = "every audio stream port has an AUDIO_MAP, so none has a number_of_maps to \
                      keep";
        return Ok(bench.finish(harness, passed));
    }
    for port in ports {
        compare_map_counts(&mut bench, harness, &port)?;
    }
    Ok(bench.finish(
        harness,
        "number_of_maps is the same with its own mappings, none and one",
    ))
}

fn compare_map_counts(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    port: &StreamPort,
) -> Result<(), HarnessError> {
    let label = port_label(port.direction, port.index);
    let Some((original, own_count)) = bench.mappings(harness, port)? else {
        return Ok(());
    };
    let one = original.first().copied().or_else(|| {
        let own = port_streams(&bench.read, port);
        own.first().map(|stream| mapping(*stream, 0, 0))
    });
    let all: Vec<AudioMapping> = original.iter().copied().collect();
    let mut counts = vec![(all.len(), own_count)];
    let steps = [
        (MappingChange::Remove, all, 0),
        (MappingChange::Add, one.into_iter().collect(), 1),
    ];
    for (change, mappings, left) in steps {
        let answer = bench.change(harness, change, port, &mappings)?;
        if answer != Ok(AemStatus::SUCCESS) {
            let text = answer_text(&answer);
            bench.unjudged(format!("the mappings of {label} do not change: {text}"));
            break;
        }
        if let Some((_, count)) = bench.mappings(harness, port)? {
            counts.push((left, count));
        }
    }
    bench.restore_mappings(harness, port, &original)?;
    let told: Vec<String> = counts
        .iter()
        .map(|(mappings, maps)| format!("{maps} with {mappings} mappings"))
        .collect();
    let told = format!("number_of_maps of {label}: {}", told.join(", "));
    bench.note(harness, told.clone());
    if counts.iter().any(|(_, count)| *count != own_count) {
        bench.fail(told);
    }
    Ok(())
}

/// What a restart has to keep, as the DUT gives it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Kept {
    format: Option<StreamFormat>,
    mappings: Option<Mappings>,
    rates: BTreeMap<u16, SamplingRate>,
}

/// BA-19.
pub(crate) fn run_kept_over_restart(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let changed_stream = directions(pics).into_iter().find_map(|direction| {
        streams(&bench.read, direction, MediaStream::is_audio)
            .into_iter()
            .find_map(|stream| Some((direction, stream.clone(), other_depth(stream)?)))
    });
    if let Some((direction, stream, format)) = &changed_stream {
        if let Err(error) = bench.set_format(harness, *direction, stream.index, *format)? {
            bench.unjudged(format!(
                "{} does not change format: {error}",
                stream.label()
            ));
        }
    } else {
        bench.note(
            harness,
            "no audio stream lists its format at another bit depth",
        );
    }
    let port = audio_ports(&bench.read, pics, true).into_iter().next();
    let mut original = None;
    if let Some(port) = &port
        && let Some((mappings, _)) = bench.mappings(harness, port)?
    {
        move_quietly(&mut bench, harness, port, &mappings)?;
        original = Some(mappings);
    }
    let stream = changed_stream
        .as_ref()
        .map(|(direction, stream, _)| (*direction, stream.index));
    let before = what_is_kept(&mut bench, harness, stream, port.as_ref())?;
    let problem = match restart_and_wait(&mut bench.atdecc, harness, 0, pics.restart) {
        Err(error) => Some(error.to_string()),
        Ok(restarted) => {
            bench.evidence.push(Evidence {
                time: restarted.restarting.asked,
                note: restarted.restarting.how.to_owned(),
            });
            match (restarted.gone, restarted.back) {
                (_, None) => Some(format!(
                    "the DUT did not come back within {}",
                    restarted.restarting.limit()
                )),
                (None, Some(_)) => Some("the tester did not see the DUT restart".to_owned()),
                _ => None,
            }
        }
    };
    if let Some(problem) = problem {
        bench.unjudged(problem);
    } else {
        bench.note(harness, "the DUT restarted and answers again");
        let after = what_is_kept(&mut bench, harness, stream, port.as_ref())?;
        compare_kept(&mut bench, &before, &after);
    }
    if let (Some(port), Some(original)) = (&port, &original) {
        bench.restore_mappings(harness, port, original)?;
    }
    if let Some((direction, stream, _)) = &changed_stream {
        bench.restore_format(harness, *direction, stream.index, stream.current_format)?;
    }
    Ok(bench.finish(
        harness,
        "its formats, mappings and sampling rates are as before the restart",
    ))
}

/// Moves one mapping of a port, for a test of something else: what the DUT
/// says to it goes unjudged.
fn move_quietly(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    port: &StreamPort,
    mappings: &Mappings,
) -> Result<(), HarnessError> {
    let direction = port.direction;
    let chosen = choose_move(direction, mappings, |stream| {
        bench.channels(direction, stream)
    });
    let Some(Move { from, to }) = chosen else {
        return Ok(());
    };
    for (change, mapping) in [(MappingChange::Remove, from), (MappingChange::Add, to)] {
        let answer = bench.change(harness, change, port, &[mapping])?;
        if answer != Ok(AemStatus::SUCCESS) {
            let label = port_label(direction, port.index);
            let text = answer_text(&answer);
            bench.unjudged(format!("the mappings of {label} do not change: {text}"));
            break;
        }
    }
    Ok(())
}

fn what_is_kept(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    stream: Option<(Direction, u16)>,
    port: Option<&StreamPort>,
) -> Result<Kept, HarnessError> {
    let mut kept = Kept::default();
    if let Some((direction, index)) = stream {
        match bench.format(harness, direction, index)? {
            Ok(format) => kept.format = Some(format),
            Err(error) => bench.unjudged(error.to_string()),
        }
    }
    if let Some(port) = port {
        kept.mappings = bench.mappings(harness, port)?.map(|(mappings, _)| mappings);
    }
    let units: Vec<u16> = bench
        .read
        .media
        .audio_units
        .iter()
        .map(|unit| unit.index)
        .collect();
    for unit in units {
        let audio_unit = DescriptorType::AUDIO_UNIT;
        match settle(bench.atdecc.sampling_rate(harness, 0, audio_unit, unit))? {
            Ok(rate) => {
                kept.rates.insert(unit, rate);
            }
            Err(error) => bench.unjudged(format!("AUDIO_UNIT {unit}: {error}")),
        }
    }
    Ok(kept)
}

/// Has the test fail for each thing the restart did not keep.
fn compare_kept(bench: &mut Bench, before: &Kept, after: &Kept) {
    if let (Some(before), Some(after)) = (before.format, after.format)
        && before != after
    {
        bench.fail(format!(
            "a stream format set to {:#018x} was {:#018x} after the restart",
            before.0, after.0
        ));
    }
    if let (Some(before), Some(after)) = (&before.mappings, &after.mappings)
        && before != after
    {
        let lost: Vec<String> = before.difference(after).map(mapping_text).collect();
        bench.fail(format!(
            "the dynamic mappings differ after the restart, without {}",
            if lost.is_empty() {
                "any lost".to_owned()
            } else {
                lost.join(", ")
            }
        ));
    }
    for (unit, rate) in &before.rates {
        if let Some(found) = after.rates.get(unit)
            && found != rate
        {
            bench.fail(format!(
                "the sampling rate of AUDIO_UNIT {unit} was {} Hz before the restart and {} Hz \
                 after",
                rate.base_frequency(),
                found.base_frequency()
            ));
        }
    }
}

/// BV-33.
pub(crate) fn run_video_reads(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let mut clusters = Vec::new();
    for direction in directions(pics) {
        clusters.extend(video_clusters(&bench.read, direction, &mut bench.parts));
    }
    if clusters.is_empty() {
        bench.unjudged("the DUT has no VIDEO_CLUSTER for its video streams");
    }
    for (_, cluster) in clusters {
        let index = cluster.index;
        match settle(bench.atdecc.video_format(harness, 0, index))? {
            Ok(format) if format == cluster.current => {}
            Ok(format) => bench.fail(format!(
                "GET_VIDEO_FORMAT of VIDEO_CLUSTER {index} gives {}x{}, its descriptor {}x{}, or \
                 another of its fields differs",
                format.frame_size.width,
                format.frame_size.height,
                cluster.current.frame_size.width,
                cluster.current.frame_size.height
            )),
            Err(error) => bench.fail(format!("VIDEO_CLUSTER {index}: {error}")),
        }
        let descriptor_type = DescriptorType::VIDEO_CLUSTER;
        match settle(
            bench
                .atdecc
                .sampling_rate(harness, 0, descriptor_type, index),
        )? {
            Ok(rate) if rate == cluster.current_sampling_rate => {}
            Ok(rate) => bench.fail(format!(
                "GET_SAMPLING_RATE of VIDEO_CLUSTER {index} gives {}, its descriptor {}",
                rate_text(rate),
                rate_text(cluster.current_sampling_rate)
            )),
            Err(error) => bench.fail(format!("VIDEO_CLUSTER {index}: {error}")),
        }
        bench.note(
            harness,
            format!("asked VIDEO_CLUSTER {index} for its format and rate"),
        );
    }
    Ok(bench.finish(
        harness,
        "every VIDEO_CLUSTER answers both commands as its descriptor says",
    ))
}

/// The clusters that carry a stream: those of its mappings, or the only
/// one of its codec.
fn clusters_of(read: &MediaRead, direction: Direction, stream: u16) -> Vec<VideoCluster> {
    read.media
        .stream_clusters(direction, stream)
        .filter(|found| found.media == Media::Video)
        .into_iter()
        .flat_map(|found| found.clusters)
        .filter_map(|index| read.media.video_cluster(index).cloned())
        .collect()
}

/// The formats to ask a video output for: its MJPEG at another size, its
/// raw video at another size and at another frame rate, or else any other
/// it lists. BV-48 judges the raw formats the profiles leave out.
fn other_video_formats(stream: &MediaStream) -> Vec<StreamFormat> {
    let mut others: Vec<StreamFormat> = another_mjpeg_size(stream).into_iter().collect();
    if let Some(current) = RawFormat::of(stream.current_format) {
        let raw = || {
            stream
                .formats
                .iter()
                .filter_map(|format| RawFormat::of(*format))
        };
        let size = raw().find(|format| format.size() != current.size());
        let rate = raw().find(|format| {
            format.size() == current.size() && format.nominal_rate() != current.nominal_rate()
        });
        others.extend(
            size.into_iter()
                .chain(rate)
                .map(|format| format.stream_format()),
        );
    }
    if others.is_empty() {
        others.extend(another_format_listed(stream));
    }
    others
}

fn another_format_listed(stream: &MediaStream) -> Option<StreamFormat> {
    let allowed = |raw: RawFormat| {
        AllowedPictures::BASIC_AND_EXTENDED
            .refused(raw.pixel_depth, raw.pixel_format, raw.color_space)
            .is_empty()
    };
    stream.formats.iter().copied().find(|format| {
        *format != stream.current_format && RawFormat::of(*format).is_none_or(allowed)
    })
}

/// The MJPEG format of another picture size and the same type that a video
/// output lists.
fn another_mjpeg_size(stream: &MediaStream) -> Option<StreamFormat> {
    let current = mjpeg_format(stream.current_format)?;
    stream.formats.iter().copied().find(|format| {
        mjpeg_format(*format).is_some_and(|found| {
            found.kind == current.kind
                && (found.width, found.height) != (current.width, current.height)
        })
    })
}

/// BV-36.
pub(crate) fn run_video_choices(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let outputs: Vec<MediaStream> = streams(&bench.read, Direction::Output, MediaStream::is_video)
        .into_iter()
        .cloned()
        .collect();
    if outputs.is_empty() {
        bench.unjudged("the DUT lists no video stream output");
        return Ok(bench.finish(harness, ""));
    }
    let mut choices = 0;
    for output in outputs {
        for format in other_video_formats(&output) {
            choices += 1;
            let direction = Direction::Output;
            if bench.set_and_check_format(harness, direction, output.index, format)? {
                bench.restore_format(harness, direction, output.index, output.current_format)?;
            }
        }
        for cluster in clusters_of(&bench.read, Direction::Output, output.index) {
            let current = cluster.current;
            let mut sizes = cluster.sizes.iter().copied();
            let size = sizes.find(|size| *size != current.frame_size);
            if cluster.format == VideoClusterFormat::H264
                && let Some(frame_size) = size
            {
                choices += 1;
                let other = VideoFormat {
                    frame_size,
                    ..current
                };
                choose_size(&mut bench, harness, cluster.index, other, current)?;
            }
            let own = cluster.current_sampling_rate;
            let rate = cluster.sampling_rates.iter().find(|rate| **rate != own);
            // The frame rate of raw video is in its stream format.
            if cluster.format != VideoClusterFormat::RVF
                && let Some(rate) = rate
            {
                choices += 1;
                choose_rate(&mut bench, harness, cluster.index, *rate, own)?;
            }
        }
    }
    if choices == 0 {
        let finding = Finding::new(
            Verdict::NotApplicable,
            "the talker offers one format, one picture size and one frame rate",
            Vec::new(),
        );
        return Ok(finding.outcome(harness.now(), bench.evidence));
    }
    Ok(bench.finish(
        harness,
        "it took every other format, picture size and frame rate it offers",
    ))
}

/// Sets the frame rate of a VIDEO_CLUSTER, checks the answer, and sets the
/// one it had again.
fn choose_rate(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    cluster: u16,
    rate: SamplingRate,
    own: SamplingRate,
) -> Result<(), HarnessError> {
    let descriptor_type = DescriptorType::VIDEO_CLUSTER;
    let set = bench
        .atdecc
        .set_sampling_rate(harness, 0, descriptor_type, cluster, rate);
    let problem = rate_problem(settle(set)?, rate);
    let text = format!(
        "SET_SAMPLING_RATE of VIDEO_CLUSTER {cluster} to {}, which it lists",
        rate_text(rate)
    );
    if let Some(problem) = problem {
        bench.fail(format!("{text}: {problem}"));
        return Ok(());
    }
    bench.note(harness, format!("{text}: SUCCESS"));
    let back = bench
        .atdecc
        .set_sampling_rate(harness, 0, descriptor_type, cluster, own);
    if let Some(problem) = rate_problem(settle(back)?, own) {
        bench.note(
            harness,
            format!("the frame rate of VIDEO_CLUSTER {cluster} could not be put back: {problem}"),
        );
    }
    Ok(())
}

/// Sets the picture size of a VIDEO_CLUSTER, checks the answer, and sets
/// the one it had again.
fn choose_size(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    cluster: u16,
    other: VideoFormat,
    own: VideoFormat,
) -> Result<(), HarnessError> {
    let FrameSize { width, height } = other.frame_size;
    let text =
        format!("SET_VIDEO_FORMAT of VIDEO_CLUSTER {cluster} to {width}x{height}, which it lists");
    let set = bench.atdecc.set_video_format(harness, 0, cluster, &other);
    match settle(set)? {
        Err(error) => bench.fail(format!("{text}: {error}")),
        Ok(answer) if !answer.succeeded() => {
            bench.fail(format!("{text}: {}", status_name(answer.status)));
        }
        Ok(answer) => {
            let echoed = answer.payload.get(4..).and_then(VideoFormat::decode);
            if echoed == Some(other) {
                bench.note(harness, format!("{text}: SUCCESS"));
            } else {
                bench.fail(format!("{text}: the answer does not echo the format"));
            }
            let back = settle(bench.atdecc.set_video_format(harness, 0, cluster, &own))?;
            if !back.is_ok_and(|answer| answer.succeeded()) {
                bench.note(
                    harness,
                    format!("the format of VIDEO_CLUSTER {cluster} could not be put back"),
                );
            }
        }
    }
    Ok(())
}

/// BV-37: what the cluster of a stream in `format` states against the
/// format and the pictures that came.
///
/// Each codec has an arm of its own; one without an arm is NOT APPLICABLE
/// here. [`check_raw_in_use`] compares raw video.
pub fn check_cluster_on_the_wire(
    cluster: &VideoCluster,
    format: StreamFormat,
    report: &VideoReport,
) -> Finding {
    let label = format!("VIDEO_CLUSTER {}", cluster.index);
    let FrameSize { width, height } = cluster.current.frame_size;
    let stated = (width, height);
    let Some(codec) = VideoClusterFormat::of_stream(format) else {
        return Finding::inconclusive("the stream's format is no video format");
    };
    let mut parts = Parts::default();
    if cluster.format != codec {
        parts.failures.push(format!(
            "{label} has the format {}, and its stream {}",
            cluster.format.name(),
            codec.name()
        ));
    }
    match codec {
        VideoClusterFormat::MJPEG => {
            let Some(mjpeg) = mjpeg_format(format) else {
                return Finding::inconclusive("the stream's MJPEG format does not read");
            };
            let size = (mjpeg.width, mjpeg.height);
            if stated != size {
                parts.failures.push(format!(
                    "{label} states {}, and its stream format {}",
                    size_name(stated),
                    size_name(size)
                ));
            }
            if report.mjpeg_formats.is_empty() {
                parts.unjudged.push("no MJPEG frame came".to_owned());
            }
            for (kind, width, height) in &report.mjpeg_formats {
                if (*kind, *width, *height) != (mjpeg.kind, mjpeg.width, mjpeg.height) {
                    parts.failures.push(format!(
                        "the stream carries MJPEG of type {kind} at {}, not of type {} at {} as \
                         its format says",
                        size_name((*width, *height)),
                        mjpeg.kind,
                        size_name(size)
                    ));
                }
            }
        }
        VideoClusterFormat::H264 => {
            if report.sps.is_empty() {
                parts
                    .unjudged
                    .push("no H.264 sequence parameter set came to give a picture size".to_owned());
            }
            let sizes: BTreeSet<(u32, u32)> = report.sps.iter().map(|sps| sps.size()).collect();
            for (width, height) in sizes {
                if (width, height) != (u32::from(stated.0), u32::from(stated.1)) {
                    parts.failures.push(format!(
                        "the stream carries H.264 at {width}x{height}, and {label} states {}",
                        size_name(stated)
                    ));
                }
            }
        }
        other => {
            return Finding::new(
                Verdict::NotApplicable,
                format!("this test does not compare {}", other.name()),
                Vec::new(),
            );
        }
    }
    parts.finding(format!(
        "{label} states the {} at {} that comes",
        codec.name(),
        size_name(stated)
    ))
}

/// BV-37.
pub(crate) fn run_cluster_on_the_wire(
    harness: &mut dyn Harness,
    _pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let outputs: Vec<MediaStream> = streams(&bench.read, Direction::Output, MediaStream::is_video)
        .into_iter()
        .filter(|stream| stream.current_format.is_video())
        .cloned()
        .collect();
    if outputs.is_empty() {
        bench.unjudged("the DUT has no stream output whose current format is video");
        return Ok(bench.finish(harness, ""));
    }
    let mut findings = Vec::new();
    for output in outputs {
        let label = output.label();
        let finding = compare_with_wire(&mut bench, harness, &output)?;
        findings.push((label.clone(), finding));
        let Some(other) = another_mjpeg_size(&output) else {
            continue;
        };
        let direction = Direction::Output;
        if let Err(error) = bench.set_format(harness, direction, output.index, other)? {
            bench.note(
                harness,
                format!("{label} does not take another picture size: {error}"),
            );
            continue;
        }
        let compared = match settle(read_media(&mut bench.atdecc, harness, 0))? {
            Ok(read) => {
                bench.read = read;
                compare_with_wire(&mut bench, harness, &output)?
            }
            Err(error) => {
                Finding::inconclusive(format!("the entity model cannot be read again: {error}"))
            }
        };
        bench.restore_format(harness, direction, output.index, output.current_format)?;
        findings.push((format!("{label} at another size"), compared));
    }
    Ok(crate::video::combine(findings).outcome(harness.now(), bench.evidence))
}

/// Takes 1 s of a video output and compares it with its cluster, as the
/// bench read it last.
fn compare_with_wire(
    bench: &mut Bench,
    harness: &mut dyn Harness,
    output: &MediaStream,
) -> Result<Finding, HarnessError> {
    let clusters = clusters_of(&bench.read, Direction::Output, output.index);
    let Some(cluster) = clusters.first() else {
        return Ok(Finding::inconclusive(
            "no VIDEO_CLUSTER is mapped to it, and more than one or none has its codec",
        ));
    };
    let Some(stream) = bench.stream(Direction::Output, output.index) else {
        return Ok(Finding::inconclusive("its descriptor cannot be read"));
    };
    let evidence = &mut bench.evidence;
    if let Some(format) = RawFormat::of(stream.current_format) {
        let lead = Lead::Neighbor;
        let taken = take_raw(&mut bench.atdecc, harness, &stream, format, lead, evidence)?;
        return Ok(match taken {
            Ok(taken) => check_raw_in_use(&taken),
            Err(outcome) => {
                bench.evidence.extend(outcome.evidence);
                Finding::new(outcome.verdict, outcome.summary, Vec::new())
            }
        });
    }
    let capture = match capture_output(&mut bench.atdecc, harness, &stream, CAPTURE, evidence)? {
        Ok(capture) => capture,
        Err(outcome) => {
            bench.evidence.extend(outcome.evidence);
            return Ok(Finding::new(outcome.verdict, outcome.summary, Vec::new()));
        }
    };
    let report = media_video::check_video(&capture.pdus(media_video::SUBTYPE));
    Ok(check_cluster_on_the_wire(
        cluster,
        stream.current_format,
        &report,
    ))
}

/// The longest a stream of a pair may pause, or start late or end early in
/// the second the tester takes of it: several frames of the slowest video.
const LONGEST_PAUSE: Nanos = 250 * MILLISECOND;

/// How long the tester waits for every stream of a pair to come.
const PAIR_WAIT: Nanos = 3 * SECOND;

/// BV-66: whether each stream came throughout from `from` to `to`, by when
/// its frames came.
pub fn check_together(streams: &[(String, Vec<Nanos>)], from: Nanos, to: Nanos) -> Finding {
    let mut parts = Parts::default();
    for (label, times) in streams {
        let edges = std::iter::once(from)
            .chain(times.iter().copied())
            .chain([to]);
        let edges: Vec<Nanos> = edges.collect();
        let longest = edges
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .max()
            .unwrap_or(0);
        parts.notes.push(format!(
            "{label}: {} frames, the longest pause {:.0} ms",
            times.len(),
            tslan_cert_engine::milliseconds(longest)
        ));
        if times.is_empty() {
            parts.failures.push(format!(
                "{label} did not come while the streams it is paired with were taken too"
            ));
        } else if longest > LONGEST_PAUSE {
            parts.failures.push(format!(
                "{label} paused for {:.0} ms while the streams it is paired with were taken too",
                tslan_cert_engine::milliseconds(longest)
            ));
        }
    }
    parts.finding("every stream of each pair came throughout")
}

/// BV-66.
pub(crate) fn run_pair_together(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let mut bench = open!(harness);
    let dut = match bench.entity(harness)? {
        Ok(dut) => dut,
        Err(outcome) => return Ok(outcome),
    };
    let mut findings = Vec::new();
    for pair in &pics.video.paired_audio {
        if pair.direction != Direction::Output {
            continue;
        }
        let mut outputs = vec![pair.video_stream];
        outputs.extend(&pair.audio_streams);
        let mut peer = crate::srp::neighbor(harness, pics);
        let finding = take_together(&mut peer, harness, dut, &outputs)?;
        peer.finish(harness)?;
        findings.push((format!("video stream {}", pair.video_stream), finding));
    }
    Ok(crate::video::combine(findings).outcome(harness.now(), bench.evidence))
}

/// Joins the DUT's stream outputs `outputs` together and takes 1 s of
/// them.
fn take_together(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    outputs: &[u16],
) -> Result<Finding, HarnessError> {
    let mut joined: Vec<(u16, u64)> = Vec::new();
    let mut problem = None;
    for output in outputs {
        match listen_to_output(peer, harness, dut, *output)? {
            Ok(declaration) => joined.push((*output, declaration.stream_id)),
            Err(reason) => {
                problem = Some(reason);
                break;
            }
        }
    }
    let ids: Vec<u64> = joined.iter().map(|(_, stream_id)| *stream_id).collect();
    let finding = if let Some(problem) = problem {
        Finding::inconclusive(problem)
    } else {
        let mut waiting: BTreeSet<u64> = ids.iter().copied().collect();
        let give_up = harness.now() + PAIR_WAIT;
        while !waiting.is_empty() && harness.now() < give_up {
            let until = harness.now() + 100 * MILLISECOND;
            let came = peer.collect_streams(harness, until, &ids)?;
            waiting.retain(|id| came.get(id).is_none_or(Vec::is_empty));
        }
        let from = harness.now();
        let mut came = peer.collect_streams(harness, from + CAPTURE, &ids)?;
        let times: Vec<(String, Vec<Nanos>)> = joined
            .iter()
            .map(|(output, id)| {
                let times = came.remove(id).unwrap_or_default();
                (stream_label(Direction::Output, *output), times)
            })
            .collect();
        check_together(&times, from, harness.now())
    };
    for (output, stream_id) in joined {
        stop_listening(peer, harness, dut, output, stream_id)?;
    }
    Ok(finding)
}

/// The mappings a playback test should know of: those of stream input 0's
/// port, for its evidence.
pub(crate) fn first_input_mappings(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
) -> Result<String, HarnessError> {
    let read = match settle(read_media(atdecc, harness, 0))? {
        Ok(read) => read,
        Err(error) => {
            return Ok(format!(
                "the mappings of STREAM_INPUT 0 are not read: {error}"
            ));
        }
    };
    let mappings: Vec<String> = read
        .media
        .unit_ports(Media::Audio, Direction::Input)
        .iter()
        .flat_map(|unit_port| read.media.audio_mappings(&unit_port.port))
        .filter(|mapping| mapping.stream_index == 0)
        .map(|mapping| mapping_text(&mapping))
        .collect();
    Ok(if mappings.is_empty() {
        "no mapping names STREAM_INPUT 0".to_owned()
    } else {
        format!("STREAM_INPUT 0 is mapped: {}", mappings.join(", "))
    })
}

#[cfg(test)]
#[path = "media_changes_tests.rs"]
mod tests;
