//! Audio and video in the simulated DUT, for the Basic Audio, Extended
//! Audio and Basic Video profiles: the formats its stream inputs and
//! outputs list, the frame rate its VIDEO_CLUSTER reports, the audio and
//! video its talker sends, and a fault for each media requirement a test
//! checks.
//!
//! A DUT whose PICS claims a media profile answers READ_DESCRIPTOR of its
//! STREAM_INPUT and STREAM_OUTPUT descriptors here, with every format the
//! profiles ask of it, and its stream outputs send through the payloads
//! here: AAF with a tone in the channels its talker uses, or video made as
//! the Basic Video Profile says, one frame each frame period, each frame's
//! AVTPDUs one a Class B interval.

use std::collections::VecDeque;

use atdecc::descriptor::{DescriptorType, SamplingRate, StreamFlags};
use atdecc::{AemCommandType, AemStatus, StreamFormat};
use avb_stream::aaf;
use tslan_cert_engine::media;
use tslan_cert_engine::media_audio::{
    self, AafFormat, BASIC_RATE, EXTENDED_RATES, aaf_24_in_32, table_formats,
};
use tslan_cert_engine::media_video::{
    self, CLASS_B_INTERVAL, H264Packing, JpegPacking, MOST_AVTPDU, RESTART_TYPES, SIZE_720P,
    SIZE_1080P, SpsShape, VideoContent, VideoPlan, h264_stream_format, mjpeg_format,
    mjpeg_stream_format,
};
use tslan_cert_engine::pics::{
    AudioPics, DeviceInfo, Pics, PictureSize, ProfileClaim, Role, SrClass, StreamPortPics,
    StreamsPics, VideoPics,
};
use tslan_cert_engine::playback::{self, AudioRecording};
use tslan_cert_engine::{MILLISECOND, Nanos, SECOND, Verdict};

use crate::streams::{PayloadBuilder, StreamPayload, TalkerFrame};
use crate::{Fault, FaultKind, FaultyDut};

/// A media requirement broken on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaFault {
    /// BA-01: AAF at 48 kHz in 24-bit samples packed in 3 octets, not in
    /// 32-bit integers.
    PackedSamples,
    /// BA-02: no Class B format at 48 kHz.
    NoClassB,
    /// BA-03: no Class A format at 48 kHz, though the PICS claims Class A.
    NoClassA,
    /// BA-04: 2-channel streams only at 48 kHz.
    StereoOnly,
    /// BA-05: 2, 8 and 32 channels in Class A at 48 kHz, but not 16.
    NoSixteenInClassA,
    /// BA-06: a 32-channel Class B format, with AVTPDUs of 1560 octets,
    /// listed and sent.
    OversizeAudio,
    /// BA-07: a mono talker's audio in the second channel.
    SecondChannel,
    /// BA-07: a listener whose output 1 plays channel 2, and channel 1 nowhere.
    ListenerSkipsFirst,
    /// BA-08: a Class B stream sent at Class A's frame rate, 6-sample
    /// frames 8000 times a second.
    ClassBAtClassARate,
    /// EA-01: no Class A at 48 kHz, on an Extended Audio endpoint.
    NoClassAAt48,
    /// EA-02: 96 and 192 kHz in 24-bit samples packed in 3 octets.
    PackedHighRates,
    /// EA-03: no Class A at 192 kHz.
    NoClassAAt192,
    /// EA-04: 2 channels only in Class A at 96 kHz.
    StereoOnlyAt96,
    /// BV-01: video streams flagged Class A only.
    VideoClassA,
    /// BV-02: interlaced MJPEG, listed and sent as fields.
    Interlaced,
    /// BV-03: MJPEG of the restart types 64 and 65 only.
    RestartTypesOnly,
    /// BV-04: MJPEG with Q 50 and no tables.
    NoTables,
    /// BV-05: MJPEG of type 65 sent to a listener that lists types 0 and
    /// 1 only.
    RestartTypeSent,
    /// BV-06: MJPEG at 1080p only.
    No720pOffered,
    /// BV-07: H.264 in the High profile at level 4.2.
    HighProfile,
    /// BV-08: an IDR picture every 2 s.
    RareIdr,
    /// BV-09: full range in the VUI, the colour not described.
    FullRangeUndescribed,
    /// BV-10: MJPEG AVTPDUs of 1624 octets, from a stream output that
    /// reserves 1000.
    OversizeVideo,
    /// BV-11: `tv` set in every MJPEG AVTPDU.
    TvEverywhere,
    /// BV-12: H.264 parameter sets in STAP-B, of the interleaved mode.
    StapB,
    /// BV-13: 1600-octet AVTPDUs reserved for video at 1080p.
    WideReservation,
    /// BV-14: each MJPEG frame's AVTPDUs in a burst, 12 µs apart.
    BurstyVideo,
    /// BV-16: MJPEG sent at 1080p from an output that lists 720p only,
    /// though the PICS offers 1080p too.
    UnlistedSize,
    /// BV-17: the VIDEO_CLUSTER reports 25 frames a second for a stream
    /// of 30.
    WrongFrameRate,
    /// BV-20: MJPEG accepted at 1080p only.
    No720pAccepted,
    /// BV-27: MJPEG accepted at 1080p in type 1 only.
    OneTypeAt1080p,
    /// BV-28: MJPEG offered, and no H.264.
    NoH264Offered,
    /// BV-29: H.264 with a 4:3 sample aspect ratio in its VUI.
    NonSquarePixels,
    /// BV-30: 1500-octet AVTPDUs reserved for video at 720p.
    FullReservationAt720p,
}

impl MediaFault {
    /// Every media fault.
    pub const ALL: [Self; 34] = [
        Self::PackedSamples,
        Self::NoClassB,
        Self::NoClassA,
        Self::StereoOnly,
        Self::NoSixteenInClassA,
        Self::OversizeAudio,
        Self::SecondChannel,
        Self::ListenerSkipsFirst,
        Self::NoClassAAt48,
        Self::PackedHighRates,
        Self::NoClassAAt192,
        Self::StereoOnlyAt96,
        Self::VideoClassA,
        Self::Interlaced,
        Self::RestartTypesOnly,
        Self::NoTables,
        Self::RestartTypeSent,
        Self::No720pOffered,
        Self::HighProfile,
        Self::RareIdr,
        Self::FullRangeUndescribed,
        Self::OversizeVideo,
        Self::TvEverywhere,
        Self::StapB,
        Self::WideReservation,
        Self::BurstyVideo,
        Self::UnlistedSize,
        Self::WrongFrameRate,
        Self::No720pAccepted,
        Self::OneTypeAt1080p,
        Self::ClassBAtClassARate,
        Self::NoH264Offered,
        Self::NonSquarePixels,
        Self::FullReservationAt720p,
    ];
}

impl FaultKind for MediaFault {
    fn name(&self) -> &'static str {
        match self {
            Self::PackedSamples => "packed-samples",
            Self::NoClassB => "no-class-b-audio",
            Self::NoClassA => "no-class-a-audio",
            Self::StereoOnly => "stereo-only",
            Self::NoSixteenInClassA => "no-16-channels-in-class-a",
            Self::OversizeAudio => "oversize-audio",
            Self::SecondChannel => "second-channel",
            Self::ListenerSkipsFirst => "listener-skips-first-channel",
            Self::NoClassAAt48 => "no-class-a-at-48k",
            Self::PackedHighRates => "packed-high-rates",
            Self::NoClassAAt192 => "no-class-a-at-192k",
            Self::StereoOnlyAt96 => "stereo-only-at-96k",
            Self::VideoClassA => "video-class-a",
            Self::Interlaced => "interlaced-video",
            Self::RestartTypesOnly => "restart-types-only",
            Self::NoTables => "mjpeg-without-tables",
            Self::RestartTypeSent => "restart-type-sent",
            Self::No720pOffered => "no-720p-offered",
            Self::HighProfile => "h264-high-profile",
            Self::RareIdr => "rare-idr",
            Self::FullRangeUndescribed => "full-range-undescribed",
            Self::OversizeVideo => "oversize-video",
            Self::TvEverywhere => "tv-everywhere",
            Self::StapB => "stap-b",
            Self::WideReservation => "wide-video-reservation",
            Self::BurstyVideo => "bursty-video",
            Self::UnlistedSize => "unlisted-size",
            Self::WrongFrameRate => "wrong-frame-rate",
            Self::No720pAccepted => "no-720p-accepted",
            Self::OneTypeAt1080p => "one-type-at-1080p",
            Self::ClassBAtClassARate => "class-b-at-class-a-rate",
            Self::NoH264Offered => "no-h264-offered",
            Self::NonSquarePixels => "non-square-pixels",
            Self::FullReservationAt720p => "full-720p-reservation",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::PackedSamples => "BA-01",
            Self::NoClassB => "BA-02",
            Self::NoClassA => "BA-03",
            Self::StereoOnly => "BA-04",
            Self::NoSixteenInClassA => "BA-05",
            Self::OversizeAudio => "BA-06",
            Self::SecondChannel | Self::ListenerSkipsFirst => "BA-07",
            Self::NoClassAAt48 => "EA-01",
            Self::PackedHighRates => "EA-02",
            Self::NoClassAAt192 => "EA-03",
            Self::StereoOnlyAt96 => "EA-04",
            Self::VideoClassA => "BV-01",
            Self::Interlaced => "BV-02",
            Self::RestartTypesOnly => "BV-03",
            Self::NoTables => "BV-04",
            Self::RestartTypeSent => "BV-05",
            Self::No720pOffered => "BV-06",
            Self::HighProfile => "BV-07",
            Self::RareIdr => "BV-08",
            Self::FullRangeUndescribed => "BV-09",
            Self::OversizeVideo => "BV-10",
            Self::TvEverywhere => "BV-11",
            Self::StapB => "BV-12",
            Self::WideReservation => "BV-13",
            Self::BurstyVideo => "BV-14",
            Self::UnlistedSize => "BV-16",
            Self::WrongFrameRate => "BV-17",
            Self::No720pAccepted => "BV-20",
            Self::OneTypeAt1080p => "BV-27",
            Self::ClassBAtClassARate => "BA-08",
            Self::NoH264Offered => "BV-28",
            Self::NonSquarePixels => "BV-29",
            Self::FullReservationAt720p => "BV-30",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::PackedSamples => "lists AAF at 48 kHz in 24-bit samples packed in 3 octets",
            Self::NoClassB => "lists AAF at 48 kHz in Class A only",
            Self::NoClassA => "claims Class A but lists AAF at 48 kHz in Class B only",
            Self::StereoOnly => "lists 2-channel AAF streams only",
            Self::NoSixteenInClassA => "lists 2, 8 and 32 channels in Class A, but not 16",
            Self::OversizeAudio => "lists and sends 32 channels in Class B, 1560-octet AVTPDUs",
            Self::SecondChannel => "sends its mono audio in the second channel",
            Self::ListenerSkipsFirst => "plays the stream from its second channel, at output 1",
            Self::NoClassAAt48 => "lists no Class A at 48 kHz",
            Self::PackedHighRates => "lists 96 and 192 kHz in 24-bit samples packed in 3 octets",
            Self::NoClassAAt192 => "lists no Class A at 192 kHz",
            Self::StereoOnlyAt96 => "lists 2 channels only in Class A at 96 kHz",
            Self::VideoClassA => "flags its video streams Class A only",
            Self::Interlaced => "lists and sends interlaced MJPEG",
            Self::RestartTypesOnly => "lists MJPEG of types 64 and 65 only",
            Self::NoTables => "sends MJPEG with Q 50 and no tables",
            Self::RestartTypeSent => "sends MJPEG of type 65 to a listener of types 0 and 1",
            Self::No720pOffered => "lists MJPEG at 1080p only",
            Self::HighProfile => "sends H.264 in the High profile at level 4.2",
            Self::RareIdr => "sends an IDR picture every 2 s",
            Self::FullRangeUndescribed => "says full range in its VUI without its colour",
            Self::OversizeVideo => "sends MJPEG AVTPDUs of 1624 octets on 1000 reserved",
            Self::TvEverywhere => "sets tv in every MJPEG AVTPDU",
            Self::StapB => "sends H.264 parameter sets in STAP-B",
            Self::WideReservation => "reserves 1600-octet AVTPDUs for its 1080p video",
            Self::BurstyVideo => "sends each MJPEG frame's AVTPDUs in a burst",
            Self::UnlistedSize => "sends MJPEG at 1080p from an output that lists 720p only",
            Self::WrongFrameRate => "reports 25 frames a second for a stream of 30",
            Self::No720pAccepted => "lists MJPEG inputs at 1080p only",
            Self::OneTypeAt1080p => "lists MJPEG inputs at 1080p in type 1 only",
            Self::ClassBAtClassARate => "sends a Class B stream in 6-sample frames, 8000 a second",
            Self::NoH264Offered => "offers MJPEG and no H.264",
            Self::NonSquarePixels => "sends H.264 with a 4:3 sample aspect ratio",
            Self::FullReservationAt720p => "reserves 1500-octet AVTPDUs for its 720p video",
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::ClassBAtClassARate | Self::NoH264Offered | Self::FullReservationAt720p => {
                Verdict::Warn
            }
            _ => Verdict::Fail,
        }
    }

    fn pics(&self) -> Pics {
        let packed_stereo = packed_format(aaf_24_in_32(BASIC_RATE, SrClass::B, 2));
        let class_a_stereo = aaf_24_in_32(BASIC_RATE, SrClass::A, 2);
        let class_b_stereo = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
        let wide = aaf_24_in_32(BASIC_RATE, SrClass::B, 32);
        let mjpeg_720p = mjpeg_stream_format(1, SIZE_720P);
        match self {
            Self::PackedSamples => basic_audio_with(SrClass::B, packed_stereo, packed_stereo),
            Self::NoClassB => basic_audio_with(SrClass::A, class_a_stereo, class_a_stereo),
            Self::OversizeAudio => {
                basic_audio_with(SrClass::B, wide, aaf_24_in_32(BASIC_RATE, SrClass::B, 2))
            }
            Self::NoClassA | Self::StereoOnly | Self::NoSixteenInClassA => basic_audio(),
            Self::SecondChannel => basic_audio_talker(),
            Self::ListenerSkipsFirst => basic_audio_listener(),
            Self::NoClassAAt48 => extended_audio(),
            Self::PackedHighRates => extended_audio_with([
                (SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
                (
                    SrClass::A,
                    packed_format(aaf_24_in_32(96_000, SrClass::A, 8)),
                ),
                (
                    SrClass::A,
                    packed_format(aaf_24_in_32(192_000, SrClass::A, 8)),
                ),
            ]),
            Self::NoClassAAt192 => extended_audio_with([
                (SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
                (SrClass::A, aaf_24_in_32(96_000, SrClass::A, 8)),
                (SrClass::B, aaf_24_in_32(192_000, SrClass::B, 2)),
            ]),
            Self::StereoOnlyAt96 => extended_audio_with([
                (SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
                (SrClass::A, aaf_24_in_32(96_000, SrClass::A, 2)),
                (SrClass::A, aaf_24_in_32(192_000, SrClass::A, 8)),
            ]),
            Self::Interlaced => {
                video_talker_with(vec![interlaced(mjpeg_720p), h264_stream_format()])
            }
            Self::RestartTypesOnly => {
                let mut pics = video_talker_with(vec![
                    mjpeg_stream_format(RESTART_TYPES + 1, SIZE_720P),
                    h264_stream_format(),
                ]);
                pics.video.mjpeg_restart_markers = false;
                pics
            }
            Self::No720pOffered => {
                let mut pics = video_talker_with(vec![
                    mjpeg_stream_format(1, SIZE_1080P),
                    h264_stream_format(),
                ]);
                pics.video.mjpeg_sizes = [PictureSize::Hd1080].into();
                pics
            }
            // Their MJPEG goes from the second output, so that AVB Core's
            // TSpec test, which streams the first, sees H.264 only.
            Self::OversizeVideo | Self::BurstyVideo => {
                video_talker_with(vec![h264_stream_format(), mjpeg_720p])
            }
            Self::No720pAccepted => {
                let mut pics = video_listener_with(mjpeg_stream_format(0, SIZE_1080P));
                pics.video.mjpeg_sizes = [PictureSize::Hd1080].into();
                pics
            }
            Self::OneTypeAt1080p => video_listener(),
            Self::ClassBAtClassARate => {
                basic_audio_with(SrClass::B, class_a_stereo, class_b_stereo)
            }
            Self::NoH264Offered => {
                let mut pics = video_talker_with(vec![mjpeg_720p]);
                pics.video.h264 = false;
                pics
            }
            // Its MJPEG goes at 1080p, so that its 720p H.264 shows the
            // 720p reservation only BV-30 is about.
            Self::WideReservation => video_talker_with(vec![
                mjpeg_stream_format(1, SIZE_1080P),
                h264_stream_format(),
            ]),
            Self::VideoClassA
            | Self::NoTables
            | Self::RestartTypeSent
            | Self::HighProfile
            | Self::RareIdr
            | Self::FullRangeUndescribed
            | Self::TvEverywhere
            | Self::StapB
            | Self::UnlistedSize
            | Self::WrongFrameRate
            | Self::NonSquarePixels
            | Self::FullReservationAt720p => video_talker(),
        }
    }
}

/// The DUT's own media fault, if its fault is one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<MediaFault> {
    match fault {
        Some(Fault::Media(fault)) => Some(fault),
        _ => None,
    }
}

/// How long the listener keeps what it played.
pub(crate) const KEEP_PLAYED: Nanos = 4 * SECOND;

/// How long the simulated operator listens before answering.
const OPERATOR_LISTENS: Nanos = SECOND;

impl FaultyDut {
    /// What its outputs played from `from` to `to`: a voice endpoint's own
    /// sound, or else output 1 plays input 1's channel 1, and so on.
    pub(crate) fn played_outputs(&self, from: Nanos, to: Nanos) -> Option<AudioRecording> {
        if let Some(recording) = self.local_sound_recording(from, to) {
            return Some(recording);
        }
        let outputs = usize::from(self.pics.audio.listener_channels);
        if outputs == 0 {
            return None;
        }
        let input = self.srp.inputs.first()?;
        let layout = aaf::Layout::of(input.format)?;
        let channels = usize::from(layout.channels);
        let skipped = usize::from(fault(self.fault) == Some(MediaFault::ListenerSkipsFirst));
        let mut recording = AudioRecording {
            rate: layout.sample_rate,
            channels: vec![Vec::new(); outputs],
        };
        for (_, words) in input
            .played
            .iter()
            .filter(|(time, _)| (from..=to).contains(time))
        {
            for samples in words.chunks_exact(channels) {
                for (output, played) in recording.channels.iter_mut().enumerate() {
                    let word = samples.get(output + skipped).copied().unwrap_or(0);
                    played.push((f64::from(word) / 2_147_483_648.0) as f32);
                }
            }
        }
        Some(recording)
    }

    /// Asks the simulated operator at `now` whether the tone plays from `output` alone.
    pub(crate) fn ask_listening_operator(&mut self, now: Nanos, output: u16) -> bool {
        if self.pics.audio.listener_channels == 0 {
            return false;
        }
        self.tone_question = Some((now, output));
        true
    }

    /// After a second: yes when the asked output plays, and no other does.
    pub(crate) fn listening_answer(&mut self, now: Nanos) -> Option<bool> {
        let (asked, output) = self.tone_question?;
        if now < asked + OPERATOR_LISTENS {
            return None;
        }
        self.tone_question = None;
        let Some(heard) = self.played_outputs(asked, now) else {
            return Some(false);
        };
        Some(heard.channels.iter().enumerate().all(|(index, samples)| {
            (playback::level(samples) > playback::SILENCE) == (index + 1 == usize::from(output))
        }))
    }
}

// ---------------------------------------------------------------------
// The sample PICS

fn claim(key: &str, version: &str) -> ProfileClaim {
    ProfileClaim {
        key: key.to_owned(),
        version: version.to_owned(),
    }
}

/// A device of this name.
fn named(name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.to_owned(),
        ..DeviceInfo::default()
    }
}

/// A stream input or output of `class` in `format`.
fn port(class: SrClass, format: StreamFormat) -> StreamPortPics {
    StreamPortPics {
        class: Some(class),
        format: format!("{:#018x}", format.0),
    }
}

/// A Basic Audio talker and listener in Classes A and B, with a 2-channel
/// Class B stream each way at 48 kHz, its talker sending one channel.
pub fn basic_audio() -> Pics {
    let stereo = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
    basic_audio_with(SrClass::B, stereo, stereo)
}

/// [`basic_audio`] with an output and an input of `class` in the formats
/// given.
fn basic_audio_with(class: SrClass, output: StreamFormat, input: StreamFormat) -> Pics {
    Pics {
        device: named("basic audio endpoint"),
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("audio_basic", "1.1-draft"),
        ],
        roles: [Role::Talker, Role::Listener].into(),
        sr_classes: [SrClass::A, SrClass::B].into(),
        audio: AudioPics {
            sample_rates: [BASIC_RATE].into(),
            channel_counts: [2, 8, 16, 32].into(),
            talker_channels: 1,
            listener_channels: 2,
        },
        streams: StreamsPics {
            outputs: vec![port(class, output)],
            inputs: vec![port(class, input)],
            ..StreamsPics::default()
        },
        ..Pics::endpoint()
    }
}

/// [`basic_audio`] as a talker alone.
fn basic_audio_talker() -> Pics {
    let mut pics = basic_audio();
    pics.device = named("basic audio talker");
    pics.roles = [Role::Talker].into();
    pics.streams.inputs.clear();
    pics.audio.listener_channels = 0;
    pics
}

/// [`basic_audio`] as a listener alone, with stereo outputs.
fn basic_audio_listener() -> Pics {
    let mut pics = basic_audio();
    pics.device = named("basic audio listener");
    pics.roles = [Role::Listener].into();
    pics.streams.outputs.clear();
    pics.audio.talker_channels = 0;
    pics
}

/// An Extended Audio talker and listener with a stream each way at 48,
/// 96 and 192 kHz, each listing every rate.
pub fn extended_audio() -> Pics {
    extended_audio_with([
        (SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
        (SrClass::A, aaf_24_in_32(96_000, SrClass::A, 8)),
        (SrClass::A, aaf_24_in_32(192_000, SrClass::A, 8)),
    ])
}

/// [`extended_audio`] with its streams in the classes and formats given.
fn extended_audio_with(streams: [(SrClass, StreamFormat); 3]) -> Pics {
    let ports: Vec<StreamPortPics> = streams
        .iter()
        .map(|(class, format)| port(*class, *format))
        .collect();
    let mut pics = basic_audio();
    pics.device = named("extended audio endpoint");
    pics.profiles.push(claim("audio_extended", "1.1-draft"));
    pics.audio.sample_rates = [BASIC_RATE, 96_000, 192_000].into();
    pics.streams.outputs = ports.clone();
    pics.streams.inputs = ports;
    pics
}

/// A Basic Video talker at 30 frames a second: MJPEG of type 1 at 720p
/// from its first stream output, H.264 from its second.
pub fn video_talker() -> Pics {
    video_talker_with(vec![
        mjpeg_stream_format(1, SIZE_720P),
        h264_stream_format(),
    ])
}

/// [`video_talker`] with Class B stream outputs in the formats given.
fn video_talker_with(outputs: Vec<StreamFormat>) -> Pics {
    Pics {
        device: named("video talker"),
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("video_basic", "1.0-draft"),
        ],
        roles: [Role::Talker].into(),
        sr_classes: [SrClass::B].into(),
        video: VideoPics {
            mjpeg_sizes: [PictureSize::Hd720, PictureSize::Hd1080].into(),
            h264: true,
            mjpeg_restart_markers: true,
            frame_rate: 30,
        },
        streams: StreamsPics {
            outputs: outputs
                .into_iter()
                .map(|format| port(SrClass::B, format))
                .collect(),
            ..StreamsPics::default()
        },
        ..Pics::endpoint()
    }
}

/// A Basic Video listener of MJPEG and H.264 at both picture sizes. Its
/// first stream input is AAF, for its sound, as AVB Core's listener tests
/// send AAF to the first input.
pub fn video_listener() -> Pics {
    video_listener_with(mjpeg_stream_format(0, SIZE_720P))
}

/// [`video_listener`] with its MJPEG input in `mjpeg`.
fn video_listener_with(mjpeg: StreamFormat) -> Pics {
    Pics {
        device: named("video listener"),
        profiles: vec![
            claim("avb_core", "0.9-draft"),
            claim("video_basic", "1.0-draft"),
        ],
        roles: [Role::Listener].into(),
        sr_classes: [SrClass::B].into(),
        video: VideoPics {
            mjpeg_sizes: [PictureSize::Hd720, PictureSize::Hd1080].into(),
            h264: true,
            mjpeg_restart_markers: false,
            frame_rate: 0,
        },
        streams: StreamsPics {
            inputs: vec![
                port(SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
                port(SrClass::B, mjpeg),
                port(SrClass::B, h264_stream_format()),
            ],
            ..StreamsPics::default()
        },
        ..Pics::endpoint()
    }
}

/// The media samples: Basic Audio, Extended Audio, a video talker and a
/// video listener.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![
        basic_audio(),
        extended_audio(),
        video_talker(),
        video_listener(),
    ]
}

// ---------------------------------------------------------------------
// The formats its descriptors list

/// Whether the PICS claims a media profile, so the DUT lists its formats.
fn media_profiles(pics: &Pics) -> bool {
    ["audio_basic", "audio_extended", "video_basic"]
        .iter()
        .any(|key| pics.claims(key))
}

/// `formats` without the AAF ones `drop` picks.
fn without(formats: Vec<StreamFormat>, drop: impl Fn(&AafFormat) -> bool) -> Vec<StreamFormat> {
    formats
        .into_iter()
        .filter(|format| AafFormat::of(*format).is_none_or(|found| !drop(&found)))
        .collect()
}

/// `format` in 24-bit samples packed in 3 octets.
fn packed_format(format: StreamFormat) -> StreamFormat {
    let mut octets = format.0.to_be_bytes();
    octets[2] = aaf::sample_format::INT_24;
    StreamFormat(u64::from_be_bytes(octets))
}

/// `formats` with the AAF ones `pick` picks in 24-bit samples packed in 3
/// octets.
fn packed(formats: Vec<StreamFormat>, pick: impl Fn(&AafFormat) -> bool) -> Vec<StreamFormat> {
    formats
        .into_iter()
        .map(|format| match AafFormat::of(format) {
            Some(found) if pick(&found) => packed_format(format),
            _ => format,
        })
        .collect()
}

/// The AAF formats an audio stream lists.
fn audio_formats(pics: &Pics, fault: Option<MediaFault>) -> Vec<StreamFormat> {
    let mut formats = table_formats(BASIC_RATE);
    if pics.claims("audio_extended") {
        for rate in EXTENDED_RATES {
            formats.extend(table_formats(rate));
        }
    }
    let basic = |found: &AafFormat| found.rate == BASIC_RATE;
    let class_a = |found: &AafFormat| found.class() == Some(SrClass::A);
    match fault {
        Some(MediaFault::PackedSamples) => packed(formats, basic),
        Some(MediaFault::NoClassB) => without(formats, |found| {
            basic(found) && found.class() == Some(SrClass::B)
        }),
        Some(MediaFault::NoClassA | MediaFault::NoClassAAt48) => {
            without(formats, |found| basic(found) && class_a(found))
        }
        Some(MediaFault::StereoOnly) => {
            without(formats, |found| basic(found) && found.channels != 2)
        }
        Some(MediaFault::NoSixteenInClassA) => without(formats, |found| {
            basic(found) && class_a(found) && found.channels == 16
        }),
        Some(MediaFault::OversizeAudio) => {
            formats.push(aaf_24_in_32(BASIC_RATE, SrClass::B, 32));
            formats
        }
        Some(MediaFault::PackedHighRates) => packed(formats, |found| !basic(found)),
        Some(MediaFault::NoClassAAt192) => {
            without(formats, |found| found.rate == 192_000 && class_a(found))
        }
        Some(MediaFault::StereoOnlyAt96) => without(formats, |found| {
            found.rate == 96_000 && class_a(found) && found.channels != 2
        }),
        _ => formats,
    }
}

/// The MJPEG formats of `kinds` at `sizes`.
fn mjpeg_formats(kinds: &[u8], sizes: &[(u16, u16)]) -> Vec<StreamFormat> {
    sizes
        .iter()
        .flat_map(|size| kinds.iter().map(|kind| mjpeg_stream_format(*kind, *size)))
        .collect()
}

/// `format` as interlaced fields: its p flag clear.
fn interlaced(format: StreamFormat) -> StreamFormat {
    let mut octets = format.0.to_be_bytes();
    octets[3] &= !0x80;
    StreamFormat(u64::from_be_bytes(octets))
}

/// The picture sizes the PICS offers or accepts MJPEG at.
fn picture_sizes(pics: &Pics) -> Vec<(u16, u16)> {
    pics.video
        .mjpeg_sizes
        .iter()
        .map(|size| match size {
            PictureSize::Hd720 => SIZE_720P,
            PictureSize::Hd1080 => SIZE_1080P,
        })
        .collect()
}

/// The video formats a stream output lists, `current` among them.
fn video_output_formats(
    pics: &Pics,
    current: StreamFormat,
    fault: Option<MediaFault>,
) -> Vec<StreamFormat> {
    if media_video::is_h264(current) {
        return vec![current];
    }
    let kinds: &[u8] = match fault {
        Some(MediaFault::RestartTypesOnly) => &[RESTART_TYPES, RESTART_TYPES + 1],
        _ if pics.video.mjpeg_restart_markers => &[0, 1, RESTART_TYPES, RESTART_TYPES + 1],
        _ => &[0, 1],
    };
    let sizes = if fault == Some(MediaFault::UnlistedSize) {
        vec![SIZE_720P]
    } else {
        picture_sizes(pics)
    };
    let mut formats = mjpeg_formats(kinds, &sizes);
    if fault == Some(MediaFault::Interlaced) {
        formats.insert(0, current);
    }
    formats
}

/// The video formats a stream input lists.
fn video_input_formats(pics: &Pics, fault: Option<MediaFault>) -> Vec<StreamFormat> {
    let mut formats = Vec::new();
    for size in picture_sizes(pics) {
        let kinds: &[u8] = if fault == Some(MediaFault::OneTypeAt1080p) && size == SIZE_1080P {
            &[1]
        } else {
            &[0, 1]
        };
        formats.extend(mjpeg_formats(kinds, &[size]));
    }
    if pics.video.h264 {
        formats.push(h264_stream_format());
    }
    formats
}

impl FaultyDut {
    /// The formats a media DUT's stream input or output lists, the current
    /// one first if the others leave it out.
    fn media_formats(
        &self,
        descriptor_type: DescriptorType,
        current: StreamFormat,
    ) -> Vec<StreamFormat> {
        let fault = fault(self.fault);
        let mut formats = if !current.is_video() {
            audio_formats(&self.pics, fault)
        } else if descriptor_type == DescriptorType::STREAM_OUTPUT {
            video_output_formats(&self.pics, current, fault)
        } else {
            video_input_formats(&self.pics, fault)
        };
        if !formats.contains(&current) {
            formats.insert(0, current);
        }
        formats
    }

    /// Whether the media module answers this AEM command: READ_DESCRIPTOR
    /// of a STREAM_INPUT or STREAM_OUTPUT, and GET_SAMPLING_RATE of a
    /// VIDEO_CLUSTER, for a DUT that claims a media profile.
    pub(crate) fn answers_media_command(
        &self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> bool {
        if !media_profiles(&self.pics) {
            return false;
        }
        if command_type == AemCommandType::READ_DESCRIPTOR {
            let target = target(payload.get(4..).unwrap_or_default());
            return target.is_some_and(|(descriptor_type, _)| {
                descriptor_type == DescriptorType::STREAM_INPUT
                    || descriptor_type == DescriptorType::STREAM_OUTPUT
            });
        }
        command_type == AemCommandType::GET_SAMPLING_RATE
            && self.pics.claims("video_basic")
            && target(payload).is_some_and(|(descriptor_type, _)| {
                descriptor_type == DescriptorType::VIDEO_CLUSTER
            })
    }

    /// The answer to an AEM command [`Self::answers_media_command`] takes.
    pub(crate) fn media_aem_response(
        &self,
        command_type: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let answer = if command_type == AemCommandType::READ_DESCRIPTOR {
            self.media_stream_descriptor(payload)
        } else {
            self.video_cluster_rate(payload)
        };
        answer.unwrap_or((AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec()))
    }

    /// READ_DESCRIPTOR of a STREAM_INPUT or STREAM_OUTPUT, with every
    /// format it lists.
    fn media_stream_descriptor(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (descriptor_type, index) = target(payload.get(4..)?)?;
        let slot = usize::from(index);
        let (class, current) = if descriptor_type == DescriptorType::STREAM_OUTPUT {
            let output = self.srp.outputs.get(slot)?;
            (output.class, output.payload.format())
        } else {
            let input = self.srp.inputs.get(slot)?;
            (input.class, input.format)
        };
        let video_class_a =
            current.is_video() && fault(self.fault) == Some(MediaFault::VideoClassA);
        let flags = if class == SrClass::B && !video_class_a {
            StreamFlags::CLASS_B
        } else {
            StreamFlags::CLASS_A
        };
        let formats = self.media_formats(descriptor_type, current);
        let mut response = vec![0; 4];
        response[..2].copy_from_slice(payload.get(..2)?);
        response.extend(media::stream_descriptor(
            descriptor_type,
            index,
            "stream",
            flags,
            current,
            &formats,
        ));
        Some((AemStatus::SUCCESS, response))
    }

    /// GET_SAMPLING_RATE of its one VIDEO_CLUSTER: its frame rate.
    fn video_cluster_rate(&self, payload: &[u8]) -> Option<(AemStatus, Vec<u8>)> {
        let (_, index) = target(payload)?;
        if index != 0 {
            return None;
        }
        let rate = if fault(self.fault) == Some(MediaFault::WrongFrameRate) {
            25
        } else {
            30
        };
        let mut answer = payload.get(..4)?.to_vec();
        answer.extend_from_slice(&SamplingRate(rate).0.to_be_bytes());
        Some((AemStatus::SUCCESS, answer))
    }
}

/// The descriptor type and index at the start of `payload`.
fn target(payload: &[u8]) -> Option<(DescriptorType, u16)> {
    let [type_high, type_low, index_high, index_low, ..] = *payload else {
        return None;
    };
    Some((
        DescriptorType(u16::from_be_bytes([type_high, type_low])),
        u16::from_be_bytes([index_high, index_low]),
    ))
}

// ---------------------------------------------------------------------
// What its talker sends

/// The stream payload builders of this module, for `payload_builders` in
/// lib.rs.
pub(crate) const PAYLOADS: &[PayloadBuilder] = &[payload];

/// The payload of a media DUT's stream output: AAF with a tone, or video.
fn payload(
    pics: &Pics,
    output: &StreamPortPics,
    _index: u16,
    dut_fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    if !media_profiles(pics) {
        return None;
    }
    let format = output.stream_format(&pics.audio)?;
    let fault = fault(dut_fault);
    if format.is_video() {
        return VideoPayload::new(format, fault)
            .map(|payload| Box::new(payload) as Box<dyn StreamPayload>);
    }
    let channels = pics.audio.talker_channels.max(1);
    let shift = u16::from(fault == Some(MediaFault::SecondChannel));
    TonePayload::new(format, shift..channels + shift)
        .map(|payload| Box::new(payload) as Box<dyn StreamPayload>)
}

/// AAF with a tone in the channels a talker uses, its others silent.
pub struct TonePayload {
    format: StreamFormat,
    layout: aaf::Layout,
    /// The channels the tone is in, from 0.
    channels: std::ops::Range<u16>,
    /// Samples each channel has sent.
    sent: usize,
}

impl TonePayload {
    /// A 1 kHz tone in `channels` of `format`, or None if `format` is not
    /// AAF.
    pub fn new(format: StreamFormat, channels: std::ops::Range<u16>) -> Option<Self> {
        Some(Self {
            format,
            layout: aaf::Layout::of(format)?,
            channels,
            sent: 0,
        })
    }
}

impl StreamPayload for TonePayload {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn max_frame_size(&self) -> u16 {
        u16::try_from(self.layout.pdu_length()).unwrap_or(u16::MAX)
    }

    fn interval(&self) -> Nanos {
        Nanos::from(self.layout.interval_nanos())
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        let period = usize::try_from(self.layout.sample_rate / 1000)
            .unwrap_or(48)
            .max(2);
        let channels = self.channels.clone();
        let tone = move |place: usize, channel: u16| -> i32 {
            if !channels.contains(&channel) {
                return 0;
            }
            // A triangle wave at a quarter of full scale.
            let half = i64::try_from(period / 2).unwrap_or(1).max(1);
            let phase = i64::try_from(place % period).unwrap_or(0);
            let level = ((phase - half).abs() - half / 2) * (1 << 29) / half;
            i32::try_from(level).unwrap_or(0)
        };
        let avtpdu = media_audio::aaf_pdu(
            self.format,
            frame.stream_id,
            frame.sequence,
            frame.presentation as u32,
            self.sent,
            &tone,
        );
        self.sent += usize::from(self.layout.samples_per_frame);
        avtpdu.unwrap_or_default()
    }
}

/// The largest AVTPDU the talker sends and reserves for a 720p stream.
const FRAME_SIZE_AT_720P: usize = 1000;

/// How long after the talker sends a frame's first AVTPDU it says the
/// AVTPDU is to be presented: [`VideoPayload`] takes it back off to find
/// when the frame started.
const TALKER_LEAD: Nanos = 2 * MILLISECOND;

/// Video, one frame each frame period, each frame's AVTPDUs one a Class B
/// interval.
///
/// The talker asks for the time between AVTPDUs before it takes each one,
/// so the payload builds each frame ahead, and its `interval` is the gap
/// after the AVTPDU it gives next.
pub struct VideoPayload {
    format: StreamFormat,
    plan: VideoPlan,
    max_frame_size: u16,
    /// The AVTPDUs of the frame being sent, each with the time to wait
    /// after it.
    queue: VecDeque<(Nanos, Vec<u8>)>,
    /// Frames built so far.
    frames: usize,
    /// When the frame last built started, in gPTP time.
    frame_start: Nanos,
    /// Set `tv` in every AVTPDU.
    tv_everywhere: bool,
}

impl VideoPayload {
    /// The payload of an output in `format`, with the DUT's fault, or None
    /// if `format` is neither MJPEG nor H.264.
    pub fn new(format: StreamFormat, fault: Option<MediaFault>) -> Option<Self> {
        let mut plan = if media_video::is_h264(format) {
            VideoPlan::h264(0)
        } else {
            let mjpeg = mjpeg_format(format)?;
            let mut packing = JpegPacking::new(20_000);
            packing.kind = mjpeg.kind;
            packing.size = (mjpeg.width, mjpeg.height);
            VideoPlan {
                content: VideoContent::Mjpeg(packing),
                fields: !mjpeg.progressive,
                ..VideoPlan::mjpeg(0)
            }
        };
        let mut max_frame_size = u16::try_from(MOST_AVTPDU).unwrap_or(u16::MAX);
        let size = match &plan.content {
            VideoContent::Mjpeg(packing) => packing.size,
            VideoContent::H264 { shape, .. } => shape.size,
        };
        if size == SIZE_720P && fault != Some(MediaFault::FullReservationAt720p) {
            // Less than the 1500 octets BV-13 allows, as BV-30 asks at
            // 720p, its AVTPDUs as much smaller.
            let less = MOST_AVTPDU - FRAME_SIZE_AT_720P;
            max_frame_size = u16::try_from(FRAME_SIZE_AT_720P).unwrap_or(u16::MAX);
            plan.room = plan.room.saturating_sub(less);
            if let VideoContent::Mjpeg(packing) = &mut plan.content {
                packing.room = packing.room.saturating_sub(less);
            }
        }
        match (fault, &mut plan.content) {
            (Some(MediaFault::NoTables), VideoContent::Mjpeg(packing)) => packing.q = 50,
            (Some(MediaFault::RestartTypeSent), VideoContent::Mjpeg(packing)) => {
                packing.kind = RESTART_TYPES + 1;
            }
            (Some(MediaFault::OversizeVideo), VideoContent::Mjpeg(packing)) => {
                packing.room = 1600;
            }
            (Some(MediaFault::UnlistedSize), VideoContent::Mjpeg(packing)) => {
                packing.size = SIZE_1080P;
            }
            (Some(MediaFault::BurstyVideo), VideoContent::Mjpeg(_)) => plan.spacing = 12_000,
            (Some(MediaFault::HighProfile), VideoContent::H264 { shape, .. }) => {
                *shape = SpsShape {
                    profile_idc: 100,
                    constraints: 0,
                    level_idc: 42,
                    ..SpsShape::new()
                };
            }
            (Some(MediaFault::RareIdr), VideoContent::H264 { idr_every, .. }) => *idr_every = 60,
            (Some(MediaFault::FullRangeUndescribed), VideoContent::H264 { shape, .. }) => {
                shape.colour = false;
                shape.full_range = true;
            }
            (Some(MediaFault::StapB), VideoContent::H264 { packing, .. }) => {
                *packing = H264Packing::StapB;
            }
            (Some(MediaFault::NonSquarePixels), VideoContent::H264 { shape, .. }) => {
                shape.sample_aspect = Some((4, 3));
            }
            _ => {}
        }
        if size != SIZE_720P && fault == Some(MediaFault::WideReservation) {
            max_frame_size = 1600;
        }
        Some(Self {
            format,
            plan,
            max_frame_size,
            queue: VecDeque::new(),
            frames: 0,
            frame_start: 0,
            tv_everywhere: fault == Some(MediaFault::TvEverywhere)
                && mjpeg_format(format).is_some(),
        })
    }

    /// Builds the frame that starts at `start`, in gPTP time.
    fn build(&mut self, start: Nanos) {
        let built = media_video::video_frame(&self.plan, self.frames, start);
        self.frames += 1;
        self.frame_start = start;
        let sends: Vec<Nanos> = built.iter().map(|(after, _)| *after).collect();
        for (place, (after, avtpdu)) in built.into_iter().enumerate() {
            let next = sends.get(place + 1).copied().unwrap_or(self.plan.period);
            self.queue
                .push_back((next.saturating_sub(after).max(1), avtpdu));
        }
    }
}

impl StreamPayload for VideoPayload {
    fn format(&self) -> StreamFormat {
        self.format
    }

    fn max_frame_size(&self) -> u16 {
        self.max_frame_size
    }

    fn interval(&self) -> Nanos {
        self.queue.front().map_or(CLASS_B_INTERVAL, |(gap, _)| *gap)
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        if self.queue.is_empty() {
            let presentation = Nanos::from(frame.presentation);
            self.build(presentation - TALKER_LEAD);
        }
        let Some((_, mut avtpdu)) = self.queue.pop_front() else {
            return Vec::new();
        };
        if self.queue.is_empty() {
            self.build(self.frame_start + self.plan.period);
        }
        if let Some(sequence) = avtpdu.get_mut(2) {
            *sequence = frame.sequence;
        }
        if let Some(stream_id) = avtpdu.get_mut(4..12) {
            stream_id.copy_from_slice(&frame.stream_id.to_be_bytes());
        }
        if self.tv_everywhere
            && let Some(flags) = avtpdu.get_mut(1)
        {
            *flags |= 0x01;
        }
        avtpdu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sequence: u8, presentation: u64) -> TalkerFrame {
        TalkerFrame {
            stream_id: 0x0200_5e10_0001_0001,
            sequence,
            presentation,
            uncertain: false,
            index: u64::from(sequence),
        }
    }

    #[test]
    fn video_paces_each_frame_and_gives_the_gap_ahead() {
        let mut payload =
            VideoPayload::new(mjpeg_stream_format(1, SIZE_720P), None).expect("MJPEG");
        assert_eq!(payload.interval(), CLASS_B_INTERVAL);
        let mut gaps = Vec::new();
        let mut avtpdus = Vec::new();
        for sequence in 0..40u8 {
            gaps.push(payload.interval());
            avtpdus.push(payload.pdu(&frame(sequence, 10_000_000_000)));
        }
        let last = gaps
            .iter()
            .position(|gap| *gap > CLASS_B_INTERVAL)
            .expect("a frame's last AVTPDU");
        let total: Nanos = gaps[..=last].iter().sum();
        assert_eq!(total, media_video::FASTEST_PERIOD);
        assert!(avtpdus.iter().all(|avtpdu| avtpdu.len() <= MOST_AVTPDU));
        assert_eq!(avtpdus[3][2], 3);
        assert_eq!(&avtpdus[0][4..12], &0x0200_5e10_0001_0001u64.to_be_bytes());
    }

    #[test]
    fn the_sample_pics_files_are_the_samples() {
        let samples = [
            ("audio-basic.toml", basic_audio()),
            ("audio-extended.toml", extended_audio()),
            ("video-talker.toml", video_talker()),
            ("video-listener.toml", video_listener()),
        ];
        for (file, sample) in samples {
            let path = format!("{}/../../scripts/pics/{file}", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).expect("the sample PICS file");
            assert_eq!(Pics::from_toml(&text).expect(file), sample, "{file}");
        }
    }

    #[test]
    fn the_tone_is_in_the_talker_channels_only() {
        let format = aaf_24_in_32(BASIC_RATE, SrClass::B, 2);
        let mut payload = TonePayload::new(format, 1..2).expect("AAF");
        assert_eq!(payload.interval(), CLASS_B_INTERVAL);
        let avtpdu = payload.pdu(&frame(0, 0));
        assert_eq!(usize::from(payload.max_frame_size()), avtpdu.len());
        let words: Vec<[u8; 4]> = avtpdu[24..].as_chunks::<4>().0.to_vec();
        assert!(words.iter().step_by(2).all(|word| *word == [0; 4]));
        assert!(words.iter().skip(1).step_by(2).any(|word| *word != [0; 4]));
    }
}
