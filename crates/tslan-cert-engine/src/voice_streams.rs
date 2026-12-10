//! The tester's side of the streams of a voice endpoint (Voice Assistant
//! Profile, §2) and of a call endpoint (AV Calling Profile, §2, §4.2): a
//! neighbor that listens to one of the DUT's stream outputs, and the
//! samples of the AAF frames it gets.

use atdecc::EntityId;
use atdecc::acmp::AcmpStatus;

use crate::pics::{Pics, SrClass};
use crate::srp::{
    AAF_HEADER_LEN, AafHeader, ListenerState, SrpPeer, StreamFrame, TalkerDeclaration, class_domain,
};
use crate::{Harness, HarnessError, Nanos, PortIndex, SECOND};

/// The AAF sample format code of 32-bit integers (IEEE 1722-2016,
/// Table 9).
pub const INT_32BIT: u8 = 2;

/// How long the tester waits for the DUT to advertise a stream output it
/// sent CONNECT_TX for.
pub const ADVERTISE_WAIT: Nanos = 10 * SECOND;

/// How long the tester waits for the first frame after Listener Ready.
pub const STREAM_WAIT: Nanos = 5 * SECOND;

/// A neighbor on `port` that declares the Domain of each SR class the DUT
/// supports, Class A when its PICS lists none.
pub fn neighbor(harness: &mut dyn Harness, pics: &Pics, port: PortIndex) -> SrpPeer {
    let mut peer = SrpPeer::new(harness, port);
    let now = harness.now();
    let classes: Vec<SrClass> = if pics.sr_classes.is_empty() {
        vec![SrClass::A]
    } else {
        pics.sr_classes.iter().copied().collect()
    };
    for class in classes {
        peer.declare_domain(now, class_domain(class));
    }
    peer
}

/// The stream ID of a DUT's stream output `output`, if `stream_id` is
/// one: its low 16 bits are the output's unique ID (AVB Core, §4.1).
fn is_output(stream_id: u64, output: u16) -> bool {
    stream_id & 0xffff == u64::from(output)
}

/// Listens to the DUT's stream output `output`: sends CONNECT_TX for it,
/// waits for its Talker Advertise, and declares Listener Ready for it.
/// Gives the declaration, or why the DUT cannot be made to stream it.
pub fn listen_to_output(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    output: u16,
) -> Result<Result<TalkerDeclaration, String>, HarnessError> {
    let answer = peer.connect_dut_talker(harness, dut, output)?;
    let named = answer
        .filter(|answer| answer.status == AcmpStatus::SUCCESS)
        .map(|answer| answer.stream_id.0)
        .filter(|stream_id| *stream_id != 0);
    let deadline = harness.now() + ADVERTISE_WAIT;
    let talker = peer.wait_for_talker(harness, deadline, &mut |talker| match named {
        Some(stream_id) => talker.stream_id == stream_id,
        None => is_output(talker.stream_id, output),
    })?;
    let Some(talker) = talker else {
        return Ok(Err(format!(
            "the DUT advertised no stream for its stream output {output} within {} s of \
             CONNECT_TX",
            ADVERTISE_WAIT / SECOND
        )));
    };
    peer.declare_listener(harness.now(), talker.stream_id, ListenerState::Ready);
    Ok(Ok(talker))
}

/// Stops listening to the DUT's stream output `output`, whose stream is
/// `stream_id`: withdraws Listener Ready and sends DISCONNECT_TX.
pub fn stop_listening(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    dut: EntityId,
    output: u16,
    stream_id: u64,
) -> Result<(), HarnessError> {
    peer.withdraw_listener(harness.now(), stream_id);
    peer.disconnect_dut_talker(harness, dut, output)?;
    Ok(())
}

/// An AAF frame's header and samples, in the order they come: channel by
/// channel within each sample frame. `None` for a frame that is not AAF
/// in 32-bit integers.
pub fn aaf_samples(avtpdu: &[u8]) -> Option<(AafHeader, Vec<u32>)> {
    let header = AafHeader::decode(avtpdu)?;
    if header.sample_format != INT_32BIT {
        return None;
    }
    let data = avtpdu.get(AAF_HEADER_LEN..AAF_HEADER_LEN + usize::from(header.data_length))?;
    let samples = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|octets| u32::from_be_bytes(*octets))
        .collect();
    Some((header, samples))
}

/// The samples of the frames, in order, that share the first AAF frame's
/// bit depth and channels: that header, and the samples.
pub fn stream_samples(frames: &[StreamFrame]) -> Option<(AafHeader, Vec<u32>)> {
    let mut read = frames.iter().filter_map(|frame| aaf_samples(&frame.avtpdu));
    let (first, mut samples) = read.next()?;
    for (header, more) in read {
        if header.bit_depth == first.bit_depth && header.channels == first.channels {
            samples.extend(more);
        }
    }
    Some((first, samples))
}

/// Whether any of an AAF frame's samples is not zero: whether it carries
/// sound rather than silence. A frame that is not AAF in 32-bit integers
/// counts as carrying something.
pub fn carries_sound(avtpdu: &[u8]) -> bool {
    aaf_samples(avtpdu).is_none_or(|(_, samples)| samples.iter().any(|sample| *sample != 0))
}

/// Silence that shows the DUT restarting: no MRPDU for longer than twice
/// the longest periodic interval.
pub const RESTART_SILENCE: Nanos = 3 * SECOND;

/// The longest the tester waits for the DUT to come back after REBOOT.
pub const RESTART_LIMIT: Nanos = 60 * SECOND;

/// When the DUT came back from a restart asked for at `asked`, from the
/// times of its MRPDUs: its first MRPDU after a silence of
/// [`RESTART_SILENCE`].
pub fn back_from_restart(times: &[Nanos], asked: Nanos) -> Option<Nanos> {
    let mut previous = times
        .iter()
        .rev()
        .find(|time| **time < asked)
        .copied()
        .unwrap_or(asked);
    for time in times.iter().copied().filter(|time| *time >= asked) {
        if time - previous >= RESTART_SILENCE {
            return Some(time);
        }
        previous = time;
    }
    None
}

/// Runs `peer` until the DUT is back from a restart asked for at
/// `asked`, as its MRP shows, or for [`RESTART_LIMIT`]: when it came
/// back.
pub fn wait_for_restart(
    peer: &mut SrpPeer,
    harness: &mut dyn Harness,
    asked: Nanos,
) -> Result<Option<Nanos>, HarnessError> {
    let deadline = asked + RESTART_LIMIT;
    let mut back = None;
    peer.wait_for(harness, deadline, &mut |peer| {
        let times: Vec<Nanos> = peer.records.iter().map(|record| record.time).collect();
        back = back_from_restart(&times, asked);
        back.is_some()
    })?;
    Ok(back)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::srp::AafLayout;
    use crate::srp::{aaf_format, aaf_pdu};

    fn frame(samples: &[u32]) -> Vec<u8> {
        let layout = AafLayout::of(aaf_format(48_000, 2, 8000)).expect("an AAF layout");
        let mut avtpdu = aaf_pdu(&layout, 0x0200_5e10_0001_0000, 1, 0, false);
        for (index, sample) in samples.iter().enumerate() {
            let at = AAF_HEADER_LEN + 4 * index;
            avtpdu[at..at + 4].copy_from_slice(&sample.to_be_bytes());
        }
        avtpdu
    }

    #[test]
    fn samples_come_back_in_order() {
        let avtpdu = frame(&[1, 2, 3]);
        let (header, samples) = aaf_samples(&avtpdu).expect("an AAF frame");
        assert_eq!(header.channels, 2);
        assert_eq!(&samples[..4], &[1, 2, 3, 0]);
        assert_eq!(samples.len(), 12);
    }

    #[test]
    fn silence_carries_no_sound() {
        assert!(!carries_sound(&frame(&[])));
        assert!(carries_sound(&frame(&[0, 0x100])));
        assert!(carries_sound(&[0x03, 0x80]));
    }

    #[test]
    fn a_restart_shows_as_silence_then_mrp() {
        let times = [0, SECOND, 2 * SECOND, 6 * SECOND, 7 * SECOND];
        assert_eq!(back_from_restart(&times, 2 * SECOND), Some(6 * SECOND));
        assert_eq!(back_from_restart(&times[..3], 2 * SECOND), None);
        assert_eq!(back_from_restart(&[0, SECOND, 2 * SECOND], 0), None);
    }

    #[test]
    fn an_output_is_known_by_its_unique_id() {
        assert!(is_output(0x0200_5e10_0001_0001, 1));
        assert!(!is_output(0x0200_5e10_0001_0001, 0));
    }
}
