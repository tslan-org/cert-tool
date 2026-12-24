//! The tester's side of a call's streams (AV Calling Profile, §2, §4.2):
//! the sound stream the tester states as a caller, beside its call peer
//! on one port, and the picture frames of IEEE 1722's CVF.

use atdecc::StreamFormat;
use atdecc::call::CallStream;
use avb_stream::cvf::Codec;

use crate::calling::{
    CallPeer, MJPEG_720P, SOUND_CLASS_A, SOUND_CLASS_B, StreamSide, stream_classes,
};
use crate::media_video::{JpegPacking, cvf_avtpdu, mjpeg_payloads};
use crate::pics::{Pics, SrClass};
use crate::srp::{TesterStream, class_domain};
use crate::voice_streams::neighbor;
use crate::{Harness, MacAddress, PortIndex, SECOND};

/// The AVTP subtype of CVF, the compressed video format.
pub const CVF_SUBTYPE: u8 = 0x03;

/// The length of a CVF header, up to its stream data.
pub const CVF_HEADER_LEN: usize = 24;

/// The CVF format of RFC payloads, and its MJPEG subtype.
const CVF_FORMAT_RFC: u8 = 0x02;
const CVF_MJPEG: u8 = 0x00;

/// The tester's call sound output, as it states it in a call.
pub const TESTER_SOUND_OUTPUT: u16 = 0;

/// The tester's call picture output, as it states it in a call.
pub const TESTER_PICTURE_OUTPUT: u16 = 1;

/// Gives `peer` a stream neighbor on its port, which advertises the call
/// sound the peer states, in Class B, and has the peer state the
/// neighbor's entity as the one with its outputs, so that the DUT can
/// bind its inputs to them: the tester's stream ID. The neighbor
/// advertises the stream but sends no frames of it.
pub fn add_call_streams(peer: &mut CallPeer, harness: &mut dyn Harness, pics: &Pics) -> u64 {
    add_call_streams_in(peer, harness, pics, peer.port, SOUND_CLASS_B)
}

/// The same, on `port` and in `format`.
pub fn add_call_streams_in(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    port: PortIndex,
    format: StreamFormat,
) -> u64 {
    add_sound(peer, harness, pics, port, format, SrClass::B)
}

/// The streams of the tester's side of a call, by stream ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallMedia {
    pub sound: u64,
    pub picture: Option<u64>,
}

/// Gives `peer` a stream neighbor on its port as [`add_call_streams`]
/// does, with sound in `class`, and pictures in MJPEG at 720p in the same
/// class if `pictures`; the peer states them all.
pub fn add_call_media(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    class: SrClass,
    pictures: bool,
) -> CallMedia {
    let class_a = class == SrClass::A;
    let format = if class_a {
        SOUND_CLASS_A
    } else {
        SOUND_CLASS_B
    };
    let sound = add_sound(peer, harness, pics, peer.port, format, class);
    let mut classes = if class_a {
        stream_classes::SOUND_CLASS_A
    } else {
        0
    };
    let mut picture = None;
    if pictures && let Some(side) = peer.streams.as_mut() {
        let stream = picture_stream(harness.mac(peer.port), class);
        picture = Some(stream.stream_id());
        side.peer.add_stream(harness.now(), stream, true);
        peer.policy.streams.streams.video = Some(CallStream {
            output: TESTER_PICTURE_OUTPUT,
            format: MJPEG_720P,
        });
        if class_a {
            classes |= stream_classes::PICTURE_CLASS_A;
        }
    }
    peer.policy.streams.stream_classes = Some(classes);
    CallMedia { sound, picture }
}

/// The tester's pictures: small MJPEG frames of one AVTPDU, 30 a second.
fn picture_stream(mac: MacAddress, class: SrClass) -> TesterStream {
    const SCAN_OCTETS: usize = 1000;
    let payload = mjpeg_payloads(&JpegPacking::new(SCAN_OCTETS), 0).concat();
    let frame_size = CVF_HEADER_LEN + payload.len();
    TesterStream::new(
        mac,
        TESTER_PICTURE_OUTPUT,
        class_domain(class),
        MJPEG_720P,
        u16::try_from(frame_size).unwrap_or(u16::MAX),
        SECOND / 30,
        Box::new(move |context| {
            cvf_avtpdu(
                Codec::Mjpeg,
                context.stream_id,
                context.sequence,
                Some(context.timestamp),
                None,
                true,
                &payload,
            )
        }),
    )
}

/// Gives `peer` a stream neighbor on `port` that advertises sound in
/// `format` and `class`, and has the peer state it.
fn add_sound(
    peer: &mut CallPeer,
    harness: &mut dyn Harness,
    pics: &Pics,
    port: PortIndex,
    format: StreamFormat,
    class: SrClass,
) -> u64 {
    let mut neighbor = neighbor(harness, pics, port);
    let stream = TesterStream::aaf(
        harness.mac(port),
        TESTER_SOUND_OUTPUT,
        class_domain(class),
        format,
    );
    let stream_id = stream.stream_id();
    neighbor.add_stream(harness.now(), stream, true);
    let streams = &mut peer.policy.streams.streams;
    streams.entity = neighbor.entity();
    if let Some(sound) = streams.audio.as_mut() {
        sound.output = TESTER_SOUND_OUTPUT;
        sound.format = format;
    }
    peer.streams = Some(StreamSide::new(neighbor));
    stream_id
}

/// A CVF frame's stream data length, if it is a CVF frame.
pub fn cvf_data_length(avtpdu: &[u8]) -> Option<u16> {
    if avtpdu.first() != Some(&CVF_SUBTYPE) || avtpdu.len() < CVF_HEADER_LEN {
        return None;
    }
    Some(u16::from_be_bytes([avtpdu[20], avtpdu[21]]))
}

/// Whether a frame of a picture stream carries a picture: a CVF frame
/// with stream data. A frame that is not CVF counts as carrying
/// something.
pub fn carries_picture(avtpdu: &[u8]) -> bool {
    cvf_data_length(avtpdu).is_none_or(|length| length > 0)
}

/// A CVF frame of MJPEG with `data` as its stream data, the M bit set on
/// each frame (IEEE 1722-2016, §8).
pub fn mjpeg_pdu(stream_id: u64, sequence: u8, timestamp: u32, data: &[u8]) -> Vec<u8> {
    let mut avtpdu = vec![0; CVF_HEADER_LEN + data.len()];
    avtpdu[0] = CVF_SUBTYPE;
    // sv, version 0, tv.
    avtpdu[1] = 0x81;
    avtpdu[2] = sequence;
    avtpdu[4..12].copy_from_slice(&stream_id.to_be_bytes());
    avtpdu[12..16].copy_from_slice(&timestamp.to_be_bytes());
    avtpdu[16] = CVF_FORMAT_RFC;
    avtpdu[17] = CVF_MJPEG;
    let length = u16::try_from(data.len()).unwrap_or(u16::MAX);
    avtpdu[20..22].copy_from_slice(&length.to_be_bytes());
    // ptv and M.
    avtpdu[22] = 0x30;
    avtpdu[CVF_HEADER_LEN..].copy_from_slice(data);
    avtpdu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_frame_carries_its_data_length() {
        let empty = mjpeg_pdu(7, 1, 0, &[]);
        assert_eq!(cvf_data_length(&empty), Some(0));
        assert!(!carries_picture(&empty));
        let full = mjpeg_pdu(7, 2, 0, &[0xff; 40]);
        assert_eq!(cvf_data_length(&full), Some(40));
        assert!(carries_picture(&full));
        assert!(carries_picture(&[0x02, 0x80]));
    }
}
