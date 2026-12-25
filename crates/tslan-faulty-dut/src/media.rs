//! Audio and video in the simulated DUT, for the Basic Audio, Extended
//! Audio and Basic Video profiles: the formats its stream inputs and
//! outputs list, the audio and video its talker sends, and a fault for each media requirement a test
//! checks.
//!
//! A DUT whose PICS claims a media profile answers READ_DESCRIPTOR of its
//! STREAM_INPUT and STREAM_OUTPUT descriptors here, with every format the
//! profiles ask of it, and its stream outputs send through the payloads
//! here: AAF with a tone in the channels its talker uses, or video made as
//! the Basic Video Profile says, one frame each frame period, each frame's
//! AVTPDUs spread evenly over the Class B intervals. Raw video is in
//! `media_raw`.

use std::collections::{BTreeSet, VecDeque};

use atdecc::StreamFormat;
use atdecc::descriptor::{DescriptorType, StreamFlags};
use avb_stream::aaf;
use tslan_cert_engine::media;
use tslan_cert_engine::media_audio::{
    self, AafFormat, BASIC_RATE, EXTENDED_RATES, aaf_24_in_32, at_both_depths, table_formats,
};
use tslan_cert_engine::media_model::Direction;
use tslan_cert_engine::media_raw::RawFormat;
use tslan_cert_engine::media_video::{
    self, CLASS_B_INTERVAL, H264Packing, JpegPacking, MOST_AVTPDU, RESTART_TYPES, SIZE_720P,
    SIZE_1080P, SpsShape, VideoContent, VideoPlan, h264_stream_format, mjpeg_format,
    mjpeg_stream_format,
};
use tslan_cert_engine::pics::{
    AudioPics, DeviceInfo, PairedAudioPics, Pics, PictureSize, Restart, Role, SrClass,
    StreamPortPics, StreamsPics, VideoPics,
};
use tslan_cert_engine::playback::{self, AudioRecording};
use tslan_cert_engine::video_limits::{LinkRow, SIZE_240P, lowest_level};
use tslan_cert_engine::{Nanos, SECOND, Verdict};

use crate::claim;
use crate::entity::EntityModel;
use crate::extended_h264;
use crate::extended_raw;
use crate::media_audio_entity::{self, VideoChoice, model_fault};
use crate::media_raw::{self, RawPayload, VideoFault};
use crate::streams::{PayloadBuilder, StreamPayload, TalkerFrame};
use crate::video_extended::high_output;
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
    /// BV-16: MJPEG in 1080p from an output that lists 720p only,
    /// though the PICS offers 1080p too.
    UnlistedSize,
    /// BV-17: the VIDEO_CLUSTER reports 60 frames a second for a stream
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
    pub const ALL: [Self; 33] = [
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
            Self::WrongFrameRate => "reports 60 frames a second for a stream of 30",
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

    fn still_passes(&self) -> &'static [&'static str] {
        match self {
            Self::HighProfile => &["BV-07.2"],
            _ => &[],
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
                let mut pics = video_listener_with(1_000, mjpeg_stream_format(0, SIZE_1080P));
                pics.video.mjpeg_sizes = [PictureSize::Qvga240, PictureSize::Hd1080].into();
                pics
            }
            // On a slow link, where 1080p is not required of it.
            Self::OneTypeAt1080p => {
                let mut pics = video_listener_at(100);
                pics.video.mjpeg_sizes.insert(PictureSize::Hd1080);
                pics
            }
            Self::ClassBAtClassARate => {
                basic_audio_with(SrClass::B, class_a_stereo, class_b_stereo)
            }
            Self::NoH264Offered => {
                let mut pics = video_talker_with(vec![mjpeg_720p]);
                pics.video.h264 = false;
                pics.video.h264_sizes.clear();
                pics
            }
            Self::UnlistedSize => video_talker_with(vec![
                mjpeg_stream_format(1, SIZE_1080P),
                h264_stream_format(),
            ]),
            // Its MJPEG goes at 1080p, so that its 720p H.264 shows the
            // 720p reservation only BV-30 is about.
            Self::WideReservation => video_talker_with(vec![
                mjpeg_stream_format(1, SIZE_1080P),
                h264_stream_format(),
            ]),
            Self::VideoClassA
            | Self::NoTables
            | Self::HighProfile
            | Self::RareIdr
            | Self::FullRangeUndescribed
            | Self::TvEverywhere
            | Self::StapB
            | Self::WrongFrameRate
            | Self::NonSquarePixels
            | Self::FullReservationAt720p => {
                video_talker_with(vec![mjpeg_720p, h264_stream_format()])
            }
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
    /// sound, or else the channels of input 1 mapped to them, output 1
    /// playing channel 1 at first, and so on.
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
        let sources = self.played_channels(0, outputs);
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
                for (source, played) in sources.iter().zip(&mut recording.channels) {
                    let word = source.and_then(|channel| samples.get(channel + skipped));
                    let word = word.copied().unwrap_or(0);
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

/// A device of this name.
pub(crate) fn named(name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.to_owned(),
        ..DeviceInfo::default()
    }
}

/// A stream input or output of `class` in `format`.
pub(crate) fn port(class: SrClass, format: StreamFormat) -> StreamPortPics {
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
pub(crate) fn basic_audio_with(class: SrClass, output: StreamFormat, input: StreamFormat) -> Pics {
    Pics {
        device: named("basic audio endpoint"),
        profiles: vec![claim("avb_core"), claim("audio_basic")],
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
        restart: Restart::AtdeccReboot,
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
    pics.profiles.push(claim("audio_extended"));
    pics.audio.sample_rates = [BASIC_RATE, 96_000, 192_000].into();
    pics.streams.outputs = ports.clone();
    pics.streams.inputs = ports;
    pics
}

/// A Basic Video talker at 30 frames a second on a 1 Gb/s link: MJPEG of
/// type 1 at 720p from its first stream output, H.264 from its second, raw
/// 240p in Class A from its third, and MJPEG at 1080p, two frames an
/// interval, from its fourth.
pub fn video_talker() -> Pics {
    let mut pics = video_talker_with(vec![
        mjpeg_stream_format(1, SIZE_720P),
        h264_stream_format(),
    ]);
    pics.streams
        .outputs
        .push(port(SrClass::B, mjpeg_stream_format(1, SIZE_1080P)));
    pics
}

/// A talker as [`video_talker`] with Class B stream outputs in the formats
/// given, then its raw one.
pub(crate) fn video_talker_with(outputs: Vec<StreamFormat>) -> Pics {
    let mut outputs: Vec<StreamPortPics> = outputs
        .into_iter()
        .map(|format| port(SrClass::B, format))
        .collect();
    outputs.push(media_raw::raw_output());
    Pics {
        device: named("video talker"),
        profiles: vec![claim("avb_core"), claim("video_basic")],
        roles: [Role::Talker].into(),
        sr_classes: [SrClass::A, SrClass::B].into(),
        video: VideoPics {
            mjpeg_sizes: [PictureSize::Hd720, PictureSize::Hd1080].into(),
            raw_sizes: [PictureSize::Qvga240].into(),
            h264_sizes: [PictureSize::Hd720, PictureSize::Hd1080].into(),
            h264: true,
            mjpeg_restart_markers: true,
            frame_rate: 30,
            link_rate_mbps: 1_000,
            ..VideoPics::default()
        },
        streams: StreamsPics {
            outputs,
            ..StreamsPics::default()
        },
        ..Pics::endpoint()
    }
}

/// The association ID the video listener shares with the entity that
/// plays its sound.
const ASSOCIATION_ID: &str = "0x02005e0000000001";

/// A Basic Video listener on a 1 Gb/s link, which presents whole pictures,
/// of MJPEG, H.264 and raw video at the sizes the profile asks for, one
/// entity of an association. Its first stream input is AAF, which
/// accompanies no video, as AVB Core's listener tests send AAF to the
/// first input.
pub fn video_listener() -> Pics {
    video_listener_at(1_000)
}

/// [`video_listener`] on a link of `link_rate_mbps`, with the picture sizes
/// the profile asks for at that rate.
pub fn video_listener_at(link_rate_mbps: u32) -> Pics {
    video_listener_with(link_rate_mbps, mjpeg_stream_format(0, SIZE_720P))
}

/// [`video_listener_at`] with its MJPEG input in `mjpeg`.
fn video_listener_with(link_rate_mbps: u32, mjpeg: StreamFormat) -> Pics {
    let row = LinkRow::of(link_rate_mbps);
    let up_to = |largest: (u16, u16)| {
        [
            PictureSize::Qvga240,
            PictureSize::Hd720,
            PictureSize::Hd1080,
            PictureSize::Uhd2160,
        ]
        .into_iter()
        .filter(move |size| size.pixels() <= largest)
    };
    let largest = row.listener_largest();
    Pics {
        device: named("video listener"),
        profiles: vec![claim("avb_core"), claim("video_basic")],
        roles: [Role::Listener].into(),
        sr_classes: [SrClass::B].into(),
        video: VideoPics {
            mjpeg_sizes: up_to(largest.min(SIZE_1080P)).collect(),
            raw_sizes: up_to(row.listener_raw().size).collect(),
            h264_sizes: up_to(largest)
                .filter(|size| *size != PictureSize::Qvga240)
                .collect(),
            h264: true,
            whole_pictures: true,
            link_rate_mbps,
            association_id: ASSOCIATION_ID.to_owned(),
            ..VideoPics::default()
        },
        streams: StreamsPics {
            inputs: vec![
                port(SrClass::B, aaf_24_in_32(BASIC_RATE, SrClass::B, 2)),
                port(SrClass::B, mjpeg),
                port(SrClass::B, h264_stream_format()),
                port(SrClass::B, media_raw::raw(SIZE_240P, 30).stream_format()),
            ],
            ..StreamsPics::default()
        },
        ..Pics::endpoint()
    }
}

/// A camera with a microphone and a display with a speaker in one
/// device, which claims Basic Video and Basic Audio: an AAF stream, an
/// MJPEG, an H.264 and a raw stream each way, the audio accompanying every
/// video stream. It also sends MJPEG at 1080p, two frames an interval.
pub fn av_endpoint() -> Pics {
    let streams = |mjpeg| {
        [
            aaf_24_in_32(BASIC_RATE, SrClass::B, 2),
            mjpeg,
            h264_stream_format(),
            media_raw::raw(SIZE_240P, 30).stream_format(),
        ]
        .map(|format| port(SrClass::B, format))
        .to_vec()
    };
    let mut paired_audio: Vec<PairedAudioPics> = Direction::BOTH
        .into_iter()
        .flat_map(|direction| {
            [1, 2, 3].map(|video_stream| PairedAudioPics {
                direction,
                video_stream,
                audio_streams: vec![0],
            })
        })
        .collect();
    paired_audio.push(PairedAudioPics {
        direction: Direction::Output,
        video_stream: 4,
        audio_streams: vec![0],
    });
    let mut pics = basic_audio();
    pics.device = named("audio and video endpoint");
    pics.profiles.push(claim("video_basic"));
    pics.video = VideoPics {
        mjpeg_sizes: [
            PictureSize::Qvga240,
            PictureSize::Hd720,
            PictureSize::Hd1080,
        ]
        .into(),
        raw_sizes: [PictureSize::Qvga240, PictureSize::Hd720].into(),
        h264_sizes: [PictureSize::Hd720, PictureSize::Hd1080].into(),
        h264: true,
        mjpeg_restart_markers: false,
        frame_rate: 30,
        link_rate_mbps: 1_000,
        paired_audio,
        ..VideoPics::default()
    };
    pics.streams.outputs = streams(mjpeg_stream_format(1, SIZE_720P));
    pics.streams.outputs[3] = media_raw::raw_output();
    pics.streams
        .outputs
        .push(port(SrClass::B, mjpeg_stream_format(1, SIZE_1080P)));
    pics.streams.inputs = streams(mjpeg_stream_format(0, SIZE_720P));
    pics
}

/// A Basic Video talker and listener on a 2.5 Gb/s link.
pub(crate) fn fast_video_endpoint() -> Pics {
    let mut pics = video_listener_at(2_500);
    let talker = video_talker();
    pics.device = named("2.5 Gb/s video endpoint");
    pics.roles.insert(Role::Talker);
    pics.sr_classes = talker.sr_classes;
    pics.streams.outputs = talker.streams.outputs;
    pics.video.frame_rate = talker.video.frame_rate;
    pics
}

/// The media samples: Basic Audio, Extended Audio, a video talker, a video
/// listener on a fast and a slow link, a faster video endpoint, and an
/// endpoint of audio and video.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![
        basic_audio(),
        extended_audio(),
        video_talker(),
        video_listener(),
        video_listener_at(100),
        fast_video_endpoint(),
        av_endpoint(),
    ]
}

// ---------------------------------------------------------------------
// The formats its descriptors list

/// Whether the PICS claims a media profile, so the DUT lists its formats.
pub(crate) fn media_profiles(pics: &Pics) -> bool {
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

/// The AAF formats an audio stream lists, each at both bit depths.
fn audio_formats(pics: &Pics, dut_fault: Option<Fault>) -> Vec<StreamFormat> {
    let mut formats = at_both_depths(table_formats(BASIC_RATE));
    if pics.claims("audio_extended") {
        for rate in EXTENDED_RATES {
            formats.extend(at_both_depths(table_formats(rate)));
        }
    }
    let basic = |found: &AafFormat| found.rate == BASIC_RATE;
    let class_a = |found: &AafFormat| found.class() == Some(SrClass::A);
    let mut formats = media_audio_entity::listed_depths(formats, model_fault(dut_fault));
    match fault(dut_fault) {
        Some(MediaFault::PackedSamples) => {
            packed(formats, |found| basic(found) && found.is_24_in_32())
        }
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
            formats.extend(at_both_depths(vec![aaf_24_in_32(
                BASIC_RATE,
                SrClass::B,
                32,
            )]));
            formats
        }
        Some(MediaFault::PackedHighRates) => {
            packed(formats, |found| !basic(found) && found.is_24_in_32())
        }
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
pub(crate) fn picture_sizes(pics: &Pics) -> Vec<(u16, u16)> {
    media_raw::sizes(&pics.video.mjpeg_sizes).collect()
}

/// The video formats a stream output lists, `current` among them.
fn video_output_formats(
    pics: &Pics,
    current: StreamFormat,
    dut_fault: Option<Fault>,
) -> Vec<StreamFormat> {
    if let Some(raw) = RawFormat::of(current) {
        if pics.claims("video_extended") {
            return extended_raw::output_formats(pics, dut_fault);
        }
        return media_raw::raw_output_formats(pics, raw, media_raw::fault(dut_fault));
    }
    let fault = fault(dut_fault);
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

/// The video formats stream input `index` lists.
fn video_input_formats(pics: &Pics, index: u16, dut_fault: Option<Fault>) -> Vec<StreamFormat> {
    let fault = fault(dut_fault);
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
    if pics.claims("video_extended") {
        let others = formats.len();
        formats.extend(extended_raw::input_share(pics, index, others, dut_fault));
    } else {
        let fault = media_raw::fault(dut_fault);
        formats.extend(media_raw::raw_input_formats(pics, fault));
    }
    formats
}

impl FaultyDut {
    /// The formats a media DUT's stream input or output `index` lists, the current
    /// one first if the others leave it out, but for the unlisted-size
    /// fault.
    pub(crate) fn media_formats(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
        current: StreamFormat,
    ) -> Vec<StreamFormat> {
        let mut formats = if !current.is_video() {
            audio_formats(&self.pics, self.fault)
        } else if descriptor_type == DescriptorType::STREAM_OUTPUT {
            video_output_formats(&self.pics, current, self.fault)
        } else {
            video_input_formats(&self.pics, index, self.fault)
        };
        let unlisted = fault(self.fault) == Some(MediaFault::UnlistedSize) && current.is_video();
        if !formats.contains(&current) && !unlisted {
            formats.insert(0, current);
        }
        formats
    }

    /// Adds its STREAM_INPUTs and STREAM_OUTPUTs to `model`, each with
    /// every format it lists, for a DUT that claims a media profile.
    pub(crate) fn add_media_descriptors(&self, model: &mut EntityModel) {
        if !media_profiles(&self.pics) {
            return;
        }
        for (descriptor_type, count) in [
            (DescriptorType::STREAM_INPUT, self.srp.inputs.len()),
            (DescriptorType::STREAM_OUTPUT, self.srp.outputs.len()),
        ] {
            for index in 0..u16::try_from(count).unwrap_or(u16::MAX) {
                if let Some(bytes) = self.media_stream_descriptor(descriptor_type, index) {
                    model.add(bytes);
                }
            }
        }
    }

    /// A STREAM_INPUT or STREAM_OUTPUT with every format it lists.
    fn media_stream_descriptor(
        &self,
        descriptor_type: DescriptorType,
        index: u16,
    ) -> Option<Vec<u8>> {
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
        let formats = self.media_formats(descriptor_type, index, current);
        let flags = if !current.is_video() {
            media_audio_entity::audio_flags(&formats, model_fault(self.fault))
        } else if class == SrClass::A && RawFormat::of(current).is_some() {
            StreamFlags(StreamFlags::CLASS_A.0 | StreamFlags::CLASS_B.0)
        } else if class == SrClass::B && !video_class_a {
            StreamFlags::CLASS_B
        } else {
            StreamFlags::CLASS_A
        };
        Some(media::stream_descriptor(
            descriptor_type,
            index,
            "stream",
            flags,
            current,
            &formats,
        ))
    }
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
    index: u16,
    dut_fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    if !media_profiles(pics) {
        return None;
    }
    let format = output.stream_format(&pics.audio)?;
    if high_output(pics) == Some(index) {
        return Some(Box::new(extended_h264::high_payload(format, dut_fault)));
    }
    if format.is_video() {
        return video_payload(pics, format, VideoChoice::default(), dut_fault);
    }
    let channels = pics.audio.talker_channels.max(1);
    tone_payload(format, 0..channels, dut_fault)
}

/// Video in `format`, with the frame rate and H.264 picture size a
/// controller chose.
pub(crate) fn video_payload(
    pics: &Pics,
    format: StreamFormat,
    choice: VideoChoice,
    dut_fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    let video_fault = media_raw::fault(dut_fault);
    if RawFormat::of(format).is_some() {
        return RawPayload::new(format, dut_fault)
            .map(|payload| Box::new(payload) as Box<dyn StreamPayload>);
    }
    let choice = VideoChoice {
        size: choice
            .size
            .or_else(|| media_raw::sizes(&pics.video.h264_sizes).next()),
        ..choice
    };
    VideoPayload::chosen(format, choice, fault(dut_fault)).map(|payload| {
        Box::new(payload.of_device(pics, choice.rate, video_fault)) as Box<dyn StreamPayload>
    })
}

/// AAF in `format` with a tone in `channels`, or the channels after them
/// with the second-channel fault.
pub(crate) fn tone_payload(
    format: StreamFormat,
    channels: impl IntoIterator<Item = u16>,
    dut_fault: Option<Fault>,
) -> Option<Box<dyn StreamPayload>> {
    let shift = u16::from(fault(dut_fault) == Some(MediaFault::SecondChannel));
    TonePayload::new(format, channels.into_iter().map(|channel| channel + shift))
        .map(|payload| Box::new(payload) as Box<dyn StreamPayload>)
}

/// AAF with a tone in the channels a talker uses, its others silent.
pub struct TonePayload {
    format: StreamFormat,
    layout: aaf::Layout,
    /// The channels the tone is in, from 0.
    channels: BTreeSet<u16>,
    /// Samples each channel has sent.
    sent: usize,
}

impl TonePayload {
    /// A 1 kHz tone in `channels` of `format`, or None if `format` is not
    /// AAF.
    pub fn new(format: StreamFormat, channels: impl IntoIterator<Item = u16>) -> Option<Self> {
        Some(Self {
            format,
            layout: aaf::Layout::of(format)?,
            channels: channels.into_iter().collect(),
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
        let channels = &self.channels;
        let tone = |place: usize, channel: u16| -> i32 {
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

/// Compressed video, one frame each frame period, each frame's AVTPDUs one
/// a Class B interval, or two at a picture size over 720p.
///
/// The talker asks for the time between AVTPDUs before it takes each one,
/// so the payload builds each frame ahead, and its `interval` is the gap
/// after the AVTPDU it gives next.
pub struct VideoPayload {
    format: StreamFormat,
    plan: VideoPlan,
    max_frame_size: u16,
    max_interval_frames: u16,
    /// The AVTPDUs of the frame being sent, each with the time to wait
    /// after it.
    queue: VecDeque<(Nanos, Vec<u8>)>,
    /// Frames built so far.
    frames: usize,
    /// When the frame last built started, in gPTP time.
    frame_start: Nanos,
    /// The next AVTPDU is a frame's first.
    starts_frame: bool,
    /// Leave the frame period out of the presentation times.
    late: bool,
    /// Set `tv` in every AVTPDU.
    tv_everywhere: bool,
    /// Its reservation goes down to one frame an interval when a listener
    /// has no bandwidth for more.
    falls_back: bool,
}

impl VideoPayload {
    /// The payload of an output in `format` that sends as `plan` says, in
    /// AVTPDUs of up to 1500 octets, and keeps to `max_interval_frames`.
    pub(crate) fn planned(format: StreamFormat, plan: VideoPlan, max_interval_frames: u16) -> Self {
        Self {
            format,
            plan,
            max_frame_size: u16::try_from(MOST_AVTPDU).unwrap_or(u16::MAX),
            max_interval_frames,
            queue: VecDeque::new(),
            frames: 0,
            frame_start: 0,
            starts_frame: false,
            late: false,
            tv_everywhere: false,
            falls_back: false,
        }
    }

    /// The payload of an output in `format`, with the DUT's fault, or None
    /// if `format` is neither MJPEG nor H.264.
    pub fn new(format: StreamFormat, fault: Option<MediaFault>) -> Option<Self> {
        Self::chosen(format, VideoChoice::default(), fault)
    }

    /// [`Self::new`] at the frame rate a controller chose, and for H.264
    /// the picture size.
    pub(crate) fn chosen(
        format: StreamFormat,
        choice: VideoChoice,
        fault: Option<MediaFault>,
    ) -> Option<Self> {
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
        if let VideoContent::H264 { shape, .. } = &mut plan.content
            && let Some(size) = choice.size
        {
            shape.size = size;
            shape.level_idc = lowest_level((size.0.into(), size.1.into()), 30).unwrap_or(40);
        }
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
            (Some(MediaFault::OversizeVideo), VideoContent::Mjpeg(packing)) => {
                packing.room = 1600;
            }
            (Some(MediaFault::BurstyVideo), VideoContent::Mjpeg(_)) => plan.spacing = 12_000,
            (Some(MediaFault::HighProfile), VideoContent::H264 { shape, .. }) => {
                *shape = SpsShape {
                    profile_idc: 100,
                    constraints: 0,
                    level_idc: 42,
                    ..*shape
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
            max_frame_size,
            tv_everywhere: fault == Some(MediaFault::TvEverywhere)
                && mjpeg_format(format).is_some(),
            falls_back: true,
            ..Self::planned(format, plan, 1)
        })
    }

    /// The payload at the frame rate `chosen`, or that of `pics`, and the
    /// reservation its link rate allows, with the DUT's fault.
    fn of_device(mut self, pics: &Pics, chosen: Option<u32>, fault: Option<VideoFault>) -> Self {
        let rate = match fault {
            Some(VideoFault::MoreFramesThanRate) => 30,
            _ => chosen.unwrap_or(pics.video.frame_rate).max(1),
        };
        self.plan.period = SECOND / Nanos::from(rate);
        self.late = fault == Some(VideoFault::LateVideo);
        let slow_link = LinkRow::of(pics.video.link_rate_mbps) == LinkRow::Mbps100;
        match &mut self.plan.content {
            VideoContent::Mjpeg(packing) => {
                if packing.size > SIZE_720P && !slow_link {
                    self.max_interval_frames = 2;
                }
                if fault == Some(VideoFault::Wide720pInterval) {
                    const NARROW: u16 = 700;
                    let less = usize::from(self.max_frame_size - NARROW);
                    self.max_frame_size = NARROW;
                    packing.room -= less;
                    self.max_interval_frames = 2;
                }
            }
            VideoContent::H264 {
                shape, idr_every, ..
            } => {
                if rate < 30 {
                    *idr_every = rate as usize;
                }
                if rate > 30 {
                    let size = (shape.size.0.into(), shape.size.1.into());
                    shape.level_idc = lowest_level(size, rate).unwrap_or(shape.level_idc);
                }
                if fault == Some(VideoFault::LevelAboveNeed) {
                    shape.level_idc = 40;
                }
            }
        }
        if self.plan.spacing == CLASS_B_INTERVAL {
            self.plan.spacing = CLASS_B_INTERVAL / Nanos::from(self.max_interval_frames);
        }
        self
    }

    /// Moves the presentation times of the frame built ahead to a start at
    /// `start`.
    fn start_at(&mut self, start: Nanos) {
        let moved = (start - self.frame_start) as u32;
        self.frame_start = start;
        for (_, avtpdu) in &mut self.queue {
            if avtpdu[1] & 0x01 != 0
                && let Some(octets) = avtpdu[12..].first_chunk_mut::<4>()
            {
                *octets = u32::from_be_bytes(*octets)
                    .wrapping_add(moved)
                    .to_be_bytes();
            }
        }
    }

    /// Builds the frame that starts at `start`, in gPTP time.
    fn build(&mut self, start: Nanos) {
        let built = media_video::video_frame(&self.plan, self.frames, start);
        self.frames += 1;
        self.frame_start = start;
        self.starts_frame = true;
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
        self.queue
            .front()
            .map_or(self.plan.spacing, |(gap, _)| *gap)
    }

    fn max_interval_frames(&self, _class: SrClass) -> u16 {
        self.max_interval_frames
    }

    fn start(&mut self) {
        self.queue.clear();
    }

    fn fall_back(&mut self) -> bool {
        let falls = self.falls_back && self.max_interval_frames > 1;
        if falls {
            self.max_interval_frames = 1;
            self.max_frame_size = self.max_frame_size.min(MOST_AVTPDU as u16);
            self.plan.spacing = CLASS_B_INTERVAL;
            self.queue.clear();
        }
        falls
    }

    fn pdu(&mut self, frame: &TalkerFrame) -> Vec<u8> {
        let start = Nanos::from(frame.presentation) - frame.transit;
        self.plan.transit = if self.late {
            frame.transit - self.plan.period
        } else {
            frame.transit
        };
        if self.queue.is_empty() {
            self.build(start);
        }
        if std::mem::take(&mut self.starts_frame) {
            self.start_at(start);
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
            transit: 0,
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
            ("av-endpoint.toml", av_endpoint()),
            ("video-listener-100m.toml", video_listener_at(100)),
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
