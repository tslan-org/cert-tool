//! Robotics TSCF Streams Profile 1.0: the sensor talker's streams and
//! entity model (§2 to §4, §6, §7), the motion controller's control
//! streams (§2), and the actuator listener's entity model (§7).
//!
//! The tests find the sensor streams through the PICS
//! `[robotics] sensor_streams`, each with the index of the STREAM_OUTPUT
//! that describes it, and a motion controller's stream through
//! `[robotics] command_stream`. The streams are captured as the DUT sends
//! them, without a reservation. The tests of SR classes and reservations
//! (§5) are in [`crate::tscf_srp`].

use std::collections::{BTreeMap, BTreeSet};

use tslan_cert_engine::atdecc::Atdecc;
use tslan_cert_engine::peer::{Control, GptpPeer, PeerEvent};
use tslan_cert_engine::pics::Role;
use tslan_cert_engine::robotics::{self, ACF_GPC, ACF_SENSOR, ControlFormat, ControlHeader};
use tslan_cert_engine::robotics_atdecc::{self, SensorModel, Side};
use tslan_cert_engine::tscf::{
    ClusterFormat, ORIENTATION, SensorFrame, TscfFormat, ValueCount, eui48_text, is_assigned_eui48,
    is_quiet_nan, is_reserved_format, value_format,
};
use tslan_cert_engine::{
    Evidence, Harness, HarnessError, MICROSECOND, MILLISECOND, Nanos, Outcome, SECOND,
};

use crate::robotics::{capture_on_working_clock, duration_text, lead};
use crate::{Observes, Pics, TestCase, Untested, UntestedRequirement};

/// The Robotics TSCF Streams requirements covered without a test.
pub const UNTESTED: &[UntestedRequirement] = &[
    UntestedRequirement {
        requirement: "TSCF-12",
        how: Untested::Declared(
            "which actuators form a group is the robot's design, so the PICS states that each \
             group has one setpoint or control stream",
        ),
    },
    UntestedRequirement {
        requirement: "TSCF-13",
        how: Untested::NotTestable(
            "when an actuator applies a value is seen only in its motion, not on the network",
        ),
    },
    UntestedRequirement {
        requirement: "TSCF-14",
        how: Untested::NotTestable(
            "how an actuator listener handles a NaN setpoint is seen only in its motion; for \
             control streams, the defining profile's tests check it (ROBO-14.1)",
        ),
    },
    UntestedRequirement {
        requirement: "TSCF-15",
        how: Untested::NotTestable(
            "which indices an actuator listener uses is seen only in its motion, not on the \
             network",
        ),
    },
    UntestedRequirement {
        requirement: "TSCF-22",
        how: Untested::Declared(
            "the tester cannot make a controller connect streams, so the PICS states that it \
             connects only clusters of matching format",
        ),
    },
];

pub static TESTS: [TestCase; 8] = [
    TestCase {
        id: "TSCF-01.1",
        requirement: "TSCF-01",
        title: "Sensor streams of ACF_SENSOR",
        purpose: "Captures each sensor stream for 1 s and checks that every AVTPDU is TSCF with \
            sv set, carries only ACF_SENSOR messages with sz = 0, and no two messages of one \
            cluster.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: sensor_talkers,
        ports: 1,
        run: sensor_framing,
    },
    TestCase {
        id: "TSCF-02.1",
        requirement: "TSCF-02",
        title: "Sensor values as binary32",
        purpose: "Reads the sensor model, captures each sensor stream for 1 s, and checks that \
            each message carries the number of values its cluster's tsLAN format gives, as \
            big-endian binary32 that is finite or a quiet NaN, and that orientations are unit \
            quaternions.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: sensor_talkers,
        ports: 1,
        run: sensor_values,
    },
    TestCase {
        id: "TSCF-03.1",
        requirement: "TSCF-03",
        title: "Presentation and acquisition times",
        purpose: "Captures each sensor stream for 1 s and checks tv and mtv, one acquisition \
            time per AVTPDU, never going back, and an avtp_timestamp a constant transit time \
            after it.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: sensor_talkers,
        ports: 1,
        run: sensor_timestamps,
    },
    TestCase {
        id: "TSCF-06.1",
        requirement: "TSCF-06",
        title: "One AVTPDU per instant, one stream per rate",
        purpose: "Reads the sensor model and captures each sensor stream for 1 s: each AVTPDU \
            must carry one message for every cluster mapped to its stream, the clusters of a \
            stream must share a rate that its AVTPDUs keep, and no two streams share a rate.",
        observes: Observes::WireAndManagement,
        duration_seconds: 3,
        applies: sensor_talkers,
        ports: 1,
        run: sample_packing,
    },
    TestCase {
        id: "TSCF-07.1",
        requirement: "TSCF-07",
        title: "Sensor talker's stream descriptions",
        purpose: "Reads the STREAM_OUTPUTs, STREAM_PORT_OUTPUTs, SENSOR_CLUSTERs and SENSOR_MAPs \
            and checks the TSCF stream format (m = 0, t0v = 1, ACF_SENSOR or ACF_GPC alone), \
            vendor-defined cluster formats with an assigned EUI-48, and a mapping of every \
            cluster to a signal of 0 to 63.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: sensor_talkers,
        ports: 1,
        run: talker_model,
    },
    TestCase {
        id: "TSCF-08.1",
        requirement: "TSCF-08",
        title: "Setpoint and control stream messages",
        purpose: "Captures the motion controller's stream for 1 s and checks that each AVTPDU \
            is TSCF and carries only ACF_SENSOR messages with sz = 0, or only ACF_GPC messages \
            whose gpc_msg_id is an assigned EUI-48.",
        observes: Observes::Wire,
        duration_seconds: 2,
        applies: tscf_controllers,
        ports: 1,
        run: control_stream_messages,
    },
    TestCase {
        id: "TSCF-09.1",
        requirement: "TSCF-09",
        title: "Presentation time when values apply",
        purpose: "Runs the Working Clock with the DUT (as its neighbor if the DUT is the \
            grandmaster, else as grandmaster) and captures the motion controller's stream for \
            1 s: each AVTPDU's presentation time must be a Working Clock time after the AVTPDU \
            arrives, the time its values apply, and within 1 s of it.",
        observes: Observes::Wire,
        duration_seconds: 4,
        applies: tscf_working_clock_controllers,
        ports: 1,
        run: presentation_times,
    },
    TestCase {
        id: "TSCF-16.1",
        requirement: "TSCF-16",
        title: "Actuator listener's input descriptions",
        purpose: "Reads the STREAM_INPUTs, STREAM_PORT_INPUTs, SENSOR_CLUSTERs and SENSOR_MAPs \
            and checks the TSCF stream format, and that each input cluster's format is \
            vendor-defined with an assigned EUI-48 that names what it accepts.",
        observes: Observes::WireAndManagement,
        duration_seconds: 2,
        applies: tscf_actuators,
        ports: 1,
        run: listener_model,
    },
];

/// Whether the DUT claims the Robotics TSCF Streams Profile and plays
/// `role`.
fn tscf_role(pics: &Pics, role: Role) -> bool {
    pics.claims("robotics_tscf") && pics.has_role(role)
}

/// A test for sensor talkers.
fn sensor_talkers(pics: &Pics) -> Option<&'static str> {
    (!tscf_role(pics, Role::SensorTalker)).then_some("the DUT is not a TSCF sensor talker")
}

/// A test for motion controllers that send setpoint or control streams.
fn tscf_controllers(pics: &Pics) -> Option<&'static str> {
    (!tscf_role(pics, Role::MotionController)).then_some("the DUT is not a TSCF motion controller")
}

/// A test for motion controllers that run the Working Clock.
fn tscf_working_clock_controllers(pics: &Pics) -> Option<&'static str> {
    tscf_controllers(pics).or_else(|| crate::working_clock(pics))
}

/// A test for actuator listeners.
fn tscf_actuators(pics: &Pics) -> Option<&'static str> {
    (!tscf_role(pics, Role::Actuator)).then_some("the DUT is not a TSCF actuator listener")
}

fn note(time: Nanos, text: impl Into<String>) -> Evidence {
    Evidence {
        time,
        note: text.into(),
    }
}

/// A sensor stream of the PICS: its ID and the STREAM_OUTPUT that
/// describes it.
#[derive(Debug, Clone, Copy)]
struct PicsStream {
    id: u64,
    descriptor: u16,
}

/// The PICS's sensor streams, or the inconclusive outcome of none.
fn pics_streams(pics: &Pics) -> Result<Vec<PicsStream>, Outcome> {
    let streams: Vec<PicsStream> = pics
        .robotics
        .sensor_streams
        .iter()
        .filter_map(|stream| {
            Some(PicsStream {
                id: stream.id()?,
                descriptor: stream.descriptor_index,
            })
        })
        .collect();
    if streams.is_empty() {
        return Err(Outcome::inconclusive(
            "the PICS lists no sensor streams ([robotics] sensor_streams)",
            Vec::new(),
        ));
    }
    Ok(streams)
}

/// The frames of each stream in `streams` the DUT sends within
/// `duration`, decoded, while a gPTP neighbor answers it. A frame that
/// does not decode ends the capture with a failure.
fn capture(
    harness: &mut dyn Harness,
    streams: &[u64],
    duration: Nanos,
) -> Result<Result<BTreeMap<u64, Vec<SensorFrame>>, Outcome>, HarnessError> {
    let mut peer = GptpPeer::new(harness, 0);
    let deadline = harness.now() + duration;
    let mut frames: BTreeMap<u64, Vec<SensorFrame>> =
        streams.iter().map(|id| (*id, Vec::new())).collect();
    let mut broken = None;
    peer.run_until(harness, deadline, &mut |event| {
        let PeerEvent::Other { received } = event else {
            return Control::Continue;
        };
        let Some((_, avtpdu)) = robotics::avtpdu(&received.frame) else {
            return Control::Continue;
        };
        let Ok((header, _)) = ControlHeader::decode(avtpdu) else {
            return Control::Continue;
        };
        let Some(list) = frames.get_mut(&header.stream_id) else {
            return Control::Continue;
        };
        match SensorFrame::decode(&received.frame, received.time) {
            Ok(frame) => {
                list.push(frame);
                Control::Continue
            }
            Err(error) => {
                broken = Some(Outcome::fail(
                    format!(
                        "an AVTPDU of stream {:016x} does not decode: {error}",
                        header.stream_id
                    ),
                    vec![note(received.time, error.to_string())],
                ));
                Control::Stop
            }
        }
    })?;
    if let Some(outcome) = broken {
        return Ok(Err(outcome));
    }
    if let Some((id, _)) = frames.iter().find(|(_, list)| list.is_empty()) {
        return Ok(Err(Outcome::inconclusive(
            format!(
                "saw no AVTPDU of stream {id:016x} in {}",
                duration_text(duration)
            ),
            Vec::new(),
        )));
    }
    Ok(Ok(frames))
}

/// Reads one side of the DUT's sensor model, or gives the outcome of
/// failing to.
fn sensor_model(harness: &mut dyn Harness, side: Side) -> Result<SensorModel, Outcome> {
    let mut atdecc = Atdecc::new(harness);
    robotics_atdecc::read_sensor_model(&mut atdecc, harness, 0, side).map_err(|error| {
        Outcome::inconclusive(
            format!("the sensor model could not be read: {error}"),
            Vec::new(),
        )
    })
}

/// Unwraps a step's value, or returns its outcome from the test.
macro_rules! step {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(outcome) => return Ok(outcome),
        }
    };
}

fn sensor_framing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let streams = step!(pics_streams(pics));
    let ids: Vec<u64> = streams.iter().map(|stream| stream.id).collect();
    let captured = step!(capture(harness, &ids, SECOND)?);
    let mut count = 0;
    for frame in captured.values().flatten() {
        count += 1;
        let fail = |text: String| {
            Ok(Outcome::fail(
                format!("an AVTPDU of stream {:016x} {text}", frame.header.stream_id),
                vec![note(frame.time, text)],
            ))
        };
        if frame.header.format != ControlFormat::Tscf {
            return fail("is NTSCF, not TSCF".to_owned());
        }
        if !frame.header.stream_valid {
            return fail("has sv clear".to_owned());
        }
        if let Some(other) = frame.other_types.first() {
            return fail(format!(
                "carries an ACF message of type 0x{other:02x} beside ACF_SENSOR"
            ));
        }
        if frame.sensors.is_empty() {
            return fail("carries no ACF_SENSOR message".to_owned());
        }
        if let Some(message) = frame.sensors.iter().find(|message| message.sz != 0) {
            return fail(format!("has a message with sz = {}", message.sz));
        }
        let groups: BTreeSet<u8> = frame
            .sensors
            .iter()
            .map(|message| message.sensor_group)
            .collect();
        if groups.len() != frame.sensors.len() {
            return fail("carries two messages of one cluster".to_owned());
        }
    }
    Ok(Outcome::pass(
        format!(
            "{count} AVTPDUs of {} streams: TSCF with sv set, ACF_SENSOR messages only, sz = 0, \
             one message per cluster",
            streams.len()
        ),
        Vec::new(),
    ))
}

/// Whether a binary32 value is subnormal, as a value written
/// little-endian and read big-endian often is.
fn is_subnormal(value: f32) -> bool {
    value != 0.0 && value.is_finite() && !value.is_normal()
}

fn sensor_values(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let streams = step!(pics_streams(pics));
    let model = step!(sensor_model(harness, Side::Output));
    let ids: Vec<u64> = streams.iter().map(|stream| stream.id).collect();
    let captured = step!(capture(harness, &ids, SECOND)?);
    let mut counts: BTreeMap<(u64, u8), u16> = BTreeMap::new();
    let mut values = 0;
    let mut makers = BTreeSet::new();
    for stream in &streams {
        for frame in captured.get(&stream.id).into_iter().flatten() {
            for message in &frame.sensors {
                let fail = |text: String| {
                    Ok(Outcome::fail(
                        format!(
                            "signal {} of stream {:016x}: {text}",
                            message.sensor_group, stream.id
                        ),
                        vec![note(frame.time, text)],
                    ))
                };
                let Some(decoded) = message.values() else {
                    return fail(format!(
                        "sz = {} or too few octets, not binary32 values",
                        message.sz
                    ));
                };
                let cluster = model.cluster_for(stream.descriptor, u16::from(message.sensor_group));
                let format = cluster.map(|cluster| ClusterFormat::decode(cluster.current_format));
                let known = format
                    .filter(ClusterFormat::is_profile_format)
                    .and_then(|format| value_format(format.eui48));
                match known.map(|format| format.values) {
                    Some(ValueCount::Fixed(expected)) if message.num_sensors != expected => {
                        return fail(format!(
                            "{} values, where its format has {expected}",
                            message.num_sensors
                        ));
                    }
                    Some(ValueCount::Variable) => {
                        let first = *counts
                            .entry((stream.id, message.sensor_group))
                            .or_insert(message.num_sensors);
                        if first != message.num_sensors {
                            return fail(format!(
                                "{} values, then {}: the count changed while it ran",
                                first, message.num_sensors
                            ));
                        }
                    }
                    _ => {}
                }
                if known.is_none()
                    && let Some(format) = format
                {
                    makers.insert(eui48_text(format.eui48));
                }
                if let Some(problem) = value_problem(&decoded) {
                    return fail(problem);
                }
                if known.is_some_and(|format| format.id == ORIENTATION)
                    && decoded.iter().all(|value| value.is_finite())
                {
                    let norm = decoded
                        .iter()
                        .map(|value| value * value)
                        .sum::<f32>()
                        .sqrt();
                    if (norm - 1.0).abs() > 1e-3 {
                        return fail(format!(
                            "an orientation of norm {norm}, not a unit quaternion: are the \
                             values big-endian?"
                        ));
                    }
                }
                values += decoded.len();
            }
        }
    }
    let mut evidence = Vec::new();
    if !makers.is_empty() {
        evidence.push(note(
            harness.now(),
            format!(
                "maker's formats, checked as binary32 only: {}",
                makers.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    Ok(Outcome::pass(
        format!(
            "{values} values: counts as their tsLAN formats give, big-endian binary32, finite or \
             quiet NaN"
        ),
        evidence,
    ))
}

/// What is wrong with a message's values, if anything.
fn value_problem(values: &[f32]) -> Option<String> {
    for value in values {
        if value.is_nan() && !is_quiet_nan(*value) {
            return Some(format!(
                "the signalling NaN 0x{:08x}; a missing value is a quiet NaN",
                value.to_bits()
            ));
        }
        if value.is_infinite() {
            return Some("an infinite value".to_owned());
        }
        if is_subnormal(*value) {
            return Some(format!(
                "the subnormal value {value:e}, which a sensor does not measure: are the values \
                 big-endian?"
            ));
        }
    }
    None
}

fn sensor_timestamps(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let streams = step!(pics_streams(pics));
    let ids: Vec<u64> = streams.iter().map(|stream| stream.id).collect();
    let captured = step!(capture(harness, &ids, SECOND)?);
    let mut evidence = Vec::new();
    for (id, frames) in &captured {
        let mut transits: Vec<Nanos> = Vec::new();
        let mut last_acquired: Option<u64> = None;
        for frame in frames {
            let fail = |text: String| {
                Ok(Outcome::fail(
                    format!("an AVTPDU of stream {id:016x} {text}"),
                    vec![note(frame.time, text)],
                ))
            };
            if !frame.header.timestamp_valid {
                return fail("has tv clear: no presentation time".to_owned());
            }
            let Some(first) = frame.sensors.first() else {
                return fail("carries no ACF_SENSOR message".to_owned());
            };
            if frame.sensors.iter().any(|message| !message.mtv) {
                return fail("has a message with mtv clear: no acquisition time".to_owned());
            }
            let acquired = first.message_timestamp;
            if frame
                .sensors
                .iter()
                .any(|message| message.message_timestamp != acquired)
            {
                return fail("has messages of different acquisition times".to_owned());
            }
            if last_acquired.is_some_and(|last| acquired < last) {
                return fail("has an acquisition time before the previous AVTPDU's".to_owned());
            }
            last_acquired = Some(acquired);
            let transit = robotics::wrapping_difference(
                frame.header.avtp_timestamp,
                (acquired & 0xffff_ffff) as u32,
            );
            if transit <= 0 || Nanos::from(transit) > 50 * MILLISECOND {
                return fail(format!(
                    "has avtp_timestamp {transit} ns from its acquisition time: not the \
                     acquisition time plus a transit time"
                ));
            }
            transits.push(Nanos::from(transit));
        }
        let low = transits.iter().copied().min().unwrap_or(0);
        let high = transits.iter().copied().max().unwrap_or(0);
        if high - low > MICROSECOND {
            return Ok(Outcome::fail(
                format!(
                    "stream {id:016x}'s avtp_timestamp lies {} to {} after its acquisition \
                     times: not a constant maximum transit time",
                    duration_text(low),
                    duration_text(high)
                ),
                evidence,
            ));
        }
        evidence.push(note(
            harness.now(),
            format!(
                "stream {id:016x}: {} AVTPDUs, presentation {} after acquisition",
                frames.len(),
                duration_text(low)
            ),
        ));
    }
    Ok(Outcome::pass(
        "tv and mtv set, one acquisition time per AVTPDU, presentation a constant transit time \
         after acquisition",
        evidence,
    ))
}

fn sample_packing(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let streams = step!(pics_streams(pics));
    let model = step!(sensor_model(harness, Side::Output));
    let ids: Vec<u64> = streams.iter().map(|stream| stream.id).collect();
    let captured = step!(capture(harness, &ids, SECOND)?);
    let mut evidence = Vec::new();
    let mut rates: BTreeMap<u32, u64> = BTreeMap::new();
    for stream in &streams {
        let mapped: BTreeSet<u16> = model
            .mappings_of(stream.descriptor)
            .iter()
            .map(|mapping| mapping.signal)
            .collect();
        if mapped.is_empty() {
            return Ok(Outcome::inconclusive(
                format!(
                    "no cluster is mapped to STREAM_OUTPUT {}, stream {:016x}",
                    stream.descriptor, stream.id
                ),
                evidence,
            ));
        }
        let stream_rates: BTreeSet<u32> = model
            .mappings_of(stream.descriptor)
            .iter()
            .filter_map(|mapping| mapping.cluster)
            .filter_map(|index| model.cluster(index))
            .map(|cluster| cluster.rate_hertz())
            .collect();
        if stream_rates.len() > 1 {
            return Ok(Outcome::fail(
                format!(
                    "stream {:016x} carries clusters of rates {:?} Hz: one stream per rate",
                    stream.id, stream_rates
                ),
                evidence,
            ));
        }
        let frames = captured.get(&stream.id).map_or(&[][..], Vec::as_slice);
        for frame in frames {
            let carried: BTreeSet<u16> = frame
                .sensors
                .iter()
                .map(|message| u16::from(message.sensor_group))
                .collect();
            if carried != mapped || frame.sensors.len() != mapped.len() {
                return Ok(Outcome::fail(
                    format!(
                        "an AVTPDU of stream {:016x} carries signals {carried:?}, where the \
                         stream's sample instant has {mapped:?}",
                        stream.id
                    ),
                    vec![note(frame.time, "not one AVTPDU per sample instant")],
                ));
            }
        }
        if let Some(rate) = stream_rates.into_iter().next() {
            if let Some(other) = rates.insert(rate, stream.id) {
                return Ok(Outcome::fail(
                    format!(
                        "streams {other:016x} and {:016x} both run at {rate} Hz: one stream per \
                         rate",
                        stream.id
                    ),
                    evidence,
                ));
            }
            if frames.len() >= 2 && rate > 0 {
                let span = frames[frames.len() - 1].time - frames[0].time;
                let measured = (frames.len() - 1) as f64 * 1e9 / span.max(1) as f64;
                if (measured - f64::from(rate)).abs() > f64::from(rate) * 0.02 {
                    return Ok(Outcome::fail(
                        format!(
                            "stream {:016x} sends {measured:.1} AVTPDUs a second; its clusters' \
                             rate is {rate} Hz",
                            stream.id
                        ),
                        evidence,
                    ));
                }
                evidence.push(note(
                    harness.now(),
                    format!(
                        "stream {:016x}: {rate} Hz, {measured:.1} AVTPDUs/s, {} clusters each",
                        stream.id,
                        mapped.len()
                    ),
                ));
            }
        }
    }
    Ok(Outcome::pass(
        "every AVTPDU carries all of its stream's clusters, and each stream has a rate of its own",
        evidence,
    ))
}

/// Checks one side of a sensor model against §7, for the streams the
/// PICS lists, or all of the side's TSCF streams if it lists none.
fn check_model(model: &SensorModel, side: Side, listed: &[u16]) -> Result<String, Outcome> {
    let (stream_name, _) = side.names();
    let fail = |text: String| Err(Outcome::fail(text, Vec::new()));
    let tscf: Vec<u16> = model
        .streams
        .iter()
        .filter(|stream| TscfFormat::decode(stream.current_format).is_some())
        .map(|stream| stream.index)
        .collect();
    let required: Vec<u16> = if listed.is_empty() {
        tscf.clone()
    } else {
        listed.to_vec()
    };
    if required.is_empty() {
        return fail(format!("no {stream_name} has the TSCF stream format"));
    }
    for index in &required {
        let Some(stream) = model.stream(*index) else {
            return fail(format!("{stream_name} {index} does not exist"));
        };
        let format = TscfFormat::decode(stream.current_format);
        if format.and_then(|format| format.profile_type()).is_none() {
            return fail(format!(
                "{stream_name} {index}'s format {:016x} is not TSCF with m = 0, t0v = 1 and \
                 ACF_SENSOR or ACF_GPC alone",
                stream.current_format
            ));
        }
        // Every TSCF format it lists, not only the current one.
        if let Some(listed) = stream.formats.iter().find(|listed| {
            TscfFormat::decode(**listed).is_some_and(|format| format.profile_type().is_none())
        }) {
            return fail(format!(
                "{stream_name} {index} lists the TSCF format {listed:016x}, which is not m = 0, \
                 t0v = 1 with ACF_SENSOR or ACF_GPC alone"
            ));
        }
        if model.mappings_of(*index).is_empty() {
            return fail(format!("no cluster is mapped to {stream_name} {index}"));
        }
    }
    if model.clusters.is_empty() {
        return fail("its stream ports have no SENSOR_CLUSTER".to_owned());
    }
    for cluster in &model.clusters {
        let format = ClusterFormat::decode(cluster.current_format);
        let name = format!("SENSOR_CLUSTER {} ({})", cluster.index, cluster.object_name);
        if !format.is_profile_format() {
            return fail(format!(
                "{name}'s format {:016x} is not vendor-defined with type 0",
                cluster.current_format
            ));
        }
        if is_reserved_format(format.eui48) || !is_assigned_eui48(format.eui48) {
            return fail(format!(
                "{name}'s format names {}, which is not an assigned EUI-48",
                eui48_text(format.eui48)
            ));
        }
        if !(1..=4_000).contains(&cluster.rate_hertz()) {
            return fail(format!("{name} has a rate of {} Hz", cluster.rate_hertz()));
        }
        if !model
            .mappings
            .iter()
            .any(|mapping| mapping.cluster == Some(cluster.index))
        {
            return fail(format!("{name} is mapped to no stream"));
        }
    }
    let mut seen = BTreeSet::new();
    for mapping in &model.mappings {
        if mapping.signal > 63 {
            return fail(format!(
                "a mapping uses signal {}; a sensor_group is 0 to 63",
                mapping.signal
            ));
        }
        if mapping.cluster.is_none() {
            return fail("a mapping names a cluster outside its stream port".to_owned());
        }
        if !tscf.contains(&mapping.stream_index) {
            return fail(format!(
                "a mapping names {stream_name} {}, which is not a TSCF stream",
                mapping.stream_index
            ));
        }
        if !seen.insert((mapping.stream_index, mapping.signal)) {
            return fail(format!(
                "two clusters map to signal {} of {stream_name} {}",
                mapping.signal, mapping.stream_index
            ));
        }
    }
    Ok(format!(
        "{} TSCF {stream_name}s, {} SENSOR_CLUSTERs with vendor-defined formats, {} mappings",
        tscf.len(),
        model.clusters.len(),
        model.mappings.len()
    ))
}

fn talker_model(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let listed: Vec<u16> = pics
        .robotics
        .sensor_streams
        .iter()
        .map(|stream| stream.descriptor_index)
        .collect();
    let model = step!(sensor_model(harness, Side::Output));
    let summary = step!(check_model(&model, Side::Output, &listed));
    Ok(Outcome::pass(summary, Vec::new()))
}

fn listener_model(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
    let model = step!(sensor_model(harness, Side::Input));
    let summary = step!(check_model(&model, Side::Input, &[]));
    Ok(Outcome::pass(summary, Vec::new()))
}

fn control_stream_messages(
    harness: &mut dyn Harness,
    pics: &Pics,
) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.command_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no setpoint or control stream ID ([robotics] command_stream)",
            Vec::new(),
        ));
    };
    let captured = step!(capture(harness, &[stream_id], SECOND)?);
    let frames = captured.get(&stream_id).map_or(&[][..], Vec::as_slice);
    let mut kinds = BTreeSet::new();
    for frame in frames {
        let fail = |text: String| {
            Ok(Outcome::fail(
                format!("an AVTPDU of stream {stream_id:016x} {text}"),
                vec![note(frame.time, text)],
            ))
        };
        if frame.header.format != ControlFormat::Tscf {
            return fail("is NTSCF, not TSCF".to_owned());
        }
        let gpc_only = frame.sensors.is_empty()
            && !frame.other_types.is_empty()
            && frame.other_types.iter().all(|kind| *kind == ACF_GPC);
        let sensor_only = !frame.sensors.is_empty() && frame.other_types.is_empty();
        if sensor_only {
            if let Some(message) = frame.sensors.iter().find(|message| message.sz != 0) {
                return fail(format!(
                    "has an ACF_SENSOR message with sz = {}",
                    message.sz
                ));
            }
            kinds.insert(ACF_SENSOR);
        } else if gpc_only {
            if let Some(id) = frame.gpc_ids.iter().find(|id| !is_assigned_eui48(**id)) {
                return fail(format!(
                    "has gpc_msg_id {}, which is not an assigned EUI-48",
                    eui48_text(*id)
                ));
            }
            kinds.insert(ACF_GPC);
        } else {
            return fail("mixes ACF message types".to_owned());
        }
    }
    let kind = if kinds.contains(&ACF_GPC) {
        "ACF_GPC with assigned gpc_msg_id"
    } else {
        "ACF_SENSOR with sz = 0"
    };
    Ok(Outcome::pass(
        format!("{} AVTPDUs: TSCF, {kind}", frames.len()),
        Vec::new(),
    ))
}

/// How far ahead of its arrival a presentation time may lie.
const LATEST_PRESENTATION: Nanos = SECOND;

fn presentation_times(harness: &mut dyn Harness, pics: &Pics) -> Result<Outcome, HarnessError> {
    let Some(stream_id) = pics.robotics.command_stream.id() else {
        return Ok(Outcome::inconclusive(
            "the PICS gives no setpoint or control stream ID ([robotics] command_stream)",
            Vec::new(),
        ));
    };
    let frames = step!(capture_on_working_clock(harness, pics, stream_id, SECOND)?);
    if frames.is_empty() {
        return Ok(Outcome::inconclusive(
            format!("saw no AVTPDU of stream {stream_id:016x} in 1 s"),
            Vec::new(),
        ));
    }
    for frame in &frames {
        let time = frame.received.time;
        if !frame.header.timestamp_valid {
            return Ok(Outcome::fail(
                "an AVTPDU has tv clear: no presentation time",
                vec![note(time, "tv clear")],
            ));
        }
        let ahead = lead(frame);
        if ahead <= 0 || ahead > LATEST_PRESENTATION {
            return Ok(Outcome::fail(
                format!(
                    "an AVTPDU's presentation time lies {ahead} ns from the Working Clock at its \
                     arrival: not a time still to come when its values apply"
                ),
                vec![note(time, format!("presentation {ahead} ns ahead"))],
            ));
        }
    }
    let low = frames.iter().map(lead).min().unwrap_or(0);
    let high = frames.iter().map(lead).max().unwrap_or(0);
    Ok(Outcome::pass(
        format!(
            "{} AVTPDUs: presentation {} to {} after arrival on the Working Clock",
            frames.len(),
            duration_text(low),
            duration_text(high)
        ),
        Vec::new(),
    ))
}
