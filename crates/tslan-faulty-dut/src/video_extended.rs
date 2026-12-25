//! What the simulated Extended Video device has beside its streams: the
//! CONTROLs of §5 for its raw and its H.264 streams, on a talker and on a
//! listener, and the two samples. Its raw video is in `extended_raw`, and
//! its H.264 in `extended_h264`.

use atdecc::control::ValueType;
use atdecc::descriptor::DescriptorType;
use atdecc::{AemCommandType, AemStatus};
use tslan_cert_engine::media_raw::RawFormat;
use tslan_cert_engine::media_video::{
    SIZE_720P, SIZE_1080P, h264_stream_format, is_h264, mjpeg_stream_format,
};
use tslan_cert_engine::pics::{
    HdrTransfer, Pics, PictureSize, SrClass, StreamPortPics, VideoExtendedPics,
};
use tslan_cert_engine::video_extended::{
    H264_PROFILE_LEVEL, HIGH, MAIN, StreamControl, TRANSFER_FUNCTION, control_descriptor,
    h264_option, transfer,
};

use crate::entity::EntityModel;
use crate::media::{named, port, video_listener_at, video_talker_with};
use crate::{FaultyDut, claim, media_raw};

/// The link rate of both samples, in Mb/s.
const LINK_RATE: u32 = 2_500;

/// The CONTROLs of the Extended Video Profile, each with the index of its
/// descriptor.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExtendedControls {
    pub controls: Vec<StreamControl>,
    /// The places of those that changed with their stream's format, whose
    /// notifications are still to go.
    pub untold: Vec<usize>,
}

/// The streams of `ports` whose format `pick` takes, by index.
fn streams<'a>(
    pics: &'a Pics,
    ports: &'a [StreamPortPics],
    pick: impl Fn(atdecc::StreamFormat) -> bool + 'a,
) -> impl DoubleEndedIterator<Item = u16> + 'a {
    ports.iter().enumerate().filter_map(move |(index, stream)| {
        let format = stream.stream_format(&pics.audio)?;
        pick(format).then(|| u16::try_from(index).ok())?
    })
}

/// The stream output that carries H.264 in the Main or High profile: its
/// last H.264 one.
pub(crate) fn high_output(pics: &Pics) -> Option<u16> {
    let extended = pics.claims("video_extended") && pics.video_extended.h264_main_high;
    streams(pics, &pics.streams.outputs, is_h264)
        .next_back()
        .filter(|_| extended)
}

impl ExtendedControls {
    /// The CONTROLs of the device `pics` describes, numbered after
    /// `before` others.
    pub(crate) fn for_pics(pics: &Pics, before: u16) -> Self {
        let mut found = Self::default();
        if !pics.claims("video_extended") {
            return found;
        }
        let is_raw = |format| RawFormat::of(format).is_some();
        let output = DescriptorType::STREAM_OUTPUT;
        let input = DescriptorType::STREAM_INPUT;
        let (outputs, inputs) = (&pics.streams.outputs, &pics.streams.inputs);
        if !pics.video_extended.hdr.is_empty() {
            let mut options = vec![u16::from(transfer::SDR)];
            options.extend(
                pics.video_extended
                    .hdr
                    .iter()
                    .map(|hdr| u16::from(hdr.code())),
            );
            let raw = streams(pics, outputs, is_raw).map(|index| (output, index));
            for stream in raw.chain(streams(pics, inputs, is_raw).map(|index| (input, index))) {
                found.controls.push(StreamControl {
                    index: 0,
                    control_type: TRANSFER_FUNCTION,
                    value_type: ValueType::SELECTOR_UINT8,
                    read_only: stream.0 == input,
                    stream,
                    current: options.first().copied(),
                    options: options.clone(),
                });
            }
        }
        if pics.video_extended.h264_main_high {
            let mut h264 = |stream, options: Vec<u16>| {
                found.controls.push(StreamControl {
                    index: 0,
                    control_type: H264_PROFILE_LEVEL,
                    value_type: ValueType::SELECTOR_UINT16,
                    read_only: true,
                    stream,
                    current: options.last().copied(),
                    options,
                });
            };
            if let Some(index) = high_output(pics) {
                h264((output, index), vec![h264_option(HIGH, 60)]);
            }
            for index in streams(pics, inputs, is_h264) {
                let options = [MAIN, HIGH].map(|profile| h264_option(profile, 51));
                h264((input, index), options.to_vec());
            }
        }
        for (index, control) in (before..).zip(&mut found.controls) {
            control.index = index;
        }
        found
    }

    /// The control a command's payload names, if it is one of these.
    fn named(&self, payload: &[u8]) -> Option<usize> {
        let (descriptor_type, index) = atdecc::aem::target_descriptor(payload)?;
        let place = self
            .controls
            .iter()
            .position(|control| control.index == index);
        place.filter(|_| descriptor_type == DescriptorType::CONTROL)
    }
}

impl FaultyDut {
    /// Adds its CONTROLs of the Extended Video Profile to `model`.
    pub(crate) fn add_extended_video_descriptors(&self, model: &mut EntityModel) {
        for control in &self.extended_video.controls {
            let name = if control.control_type == TRANSFER_FUNCTION {
                "transfer function"
            } else {
                "H.264 profile and level"
            };
            model.add(control_descriptor(control, name));
        }
    }

    /// Whether an AEM command is for one of these CONTROLs, which
    /// [`extended_video_aem_response`](Self::extended_video_aem_response)
    /// answers.
    pub(crate) fn answers_extended_video(&self, command: AemCommandType, payload: &[u8]) -> bool {
        [AemCommandType::GET_CONTROL, AemCommandType::SET_CONTROL].contains(&command)
            && self.extended_video.named(payload).is_some()
    }

    /// GET_CONTROL and SET_CONTROL of its Extended Video CONTROLs.
    pub(crate) fn extended_video_aem_response(
        &mut self,
        command: AemCommandType,
        payload: &[u8],
    ) -> (AemStatus, Vec<u8>) {
        let Some(place) = self.extended_video.named(payload) else {
            return (AemStatus::NO_SUCH_DESCRIPTOR, payload.to_vec());
        };
        let mut control = self.extended_video.controls[place].clone();
        let mut status = AemStatus::SUCCESS;
        if command == AemCommandType::SET_CONTROL {
            let asked = control.value_in(&payload[4..]);
            let asked = asked.filter(|value| control.options.contains(value));
            match asked.filter(|value| self.may_carry(control.stream, *value)) {
                Some(value) if !control.read_only => {
                    control.current = Some(value);
                    self.extended_video.controls[place].current = Some(value);
                    self.apply_transfer(control.stream.1);
                }
                _ => status = AemStatus::BAD_ARGUMENTS,
            }
        }
        let mut response = payload[..4].to_vec();
        response.extend(control.value_octets(control.current.unwrap_or_default()));
        (status, response)
    }
}

/// An Extended Video talker on a 2.5 Gb/s link, without sound, with an
/// output each for MJPEG at 720p and at 1080p, H.264 in the Constrained Baseline profile, H.264
/// in the High profile, and raw video, which it also sends in HLG.
pub fn extended_video_talker() -> Pics {
    let mut pics = video_talker_with(vec![
        mjpeg_stream_format(1, SIZE_720P),
        h264_stream_format(),
        mjpeg_stream_format(1, SIZE_1080P),
        h264_stream_format(),
    ]);
    pics.device = named("extended video talker");
    pics.profiles.push(claim("video_extended"));
    pics.video.link_rate_mbps = LINK_RATE;
    pics.video
        .raw_sizes
        .extend([PictureSize::Hd720, PictureSize::Hd1080]);
    pics.video.h264_sizes.insert(PictureSize::Uhd4320);
    pics.video_extended = extended_items();
    if let Some(raw) = pics.streams.outputs.last_mut() {
        *raw = raw_720p();
    }
    pics
}

/// An Extended Video listener on a 2.5 Gb/s link, without sound for its
/// pictures, which also takes HLG.
pub fn extended_video_listener() -> Pics {
    let mut pics = video_listener_at(LINK_RATE);
    pics.device = named("extended video listener");
    pics.profiles.push(claim("video_extended"));
    pics.sr_classes = [SrClass::A, SrClass::B].into();
    pics.video_extended = extended_items();
    if let Some(raw) = pics.streams.inputs.last_mut() {
        *raw = raw_720p();
    }
    pics
}

/// Raw 720p at 30 frames a second in Class A, which every device of the
/// profile has.
fn raw_720p() -> StreamPortPics {
    port(SrClass::A, media_raw::raw(SIZE_720P, 30).stream_format())
}

fn extended_items() -> VideoExtendedPics {
    VideoExtendedPics {
        hdr: [HdrTransfer::Hlg].into(),
        h264_main_high: true,
    }
}

/// The Extended Video samples: a talker and a listener.
pub(crate) fn sample_pics() -> Vec<Pics> {
    vec![extended_video_talker(), extended_video_listener()]
}

#[cfg(test)]
mod tests {
    use tslan_cert_engine::media_raw::{color, depth};

    use super::*;

    #[test]
    fn the_sample_pics_files_are_the_samples() {
        for (file, sample) in [
            ("video-extended-talker.toml", extended_video_talker()),
            ("video-extended-listener.toml", extended_video_listener()),
        ] {
            let path = format!("{}/../../scripts/pics/{file}", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).expect("the sample PICS file");
            assert_eq!(Pics::from_toml(&text).expect(file), sample, "{file}");
        }
    }

    #[test]
    fn a_talkers_transfer_function_is_set_and_a_listeners_is_not() {
        let set = |pics: &Pics| {
            let mut dut = FaultyDut::for_pics(pics, None, false);
            let control = dut.extended_video.controls[0].clone();
            let mut payload = DescriptorType::CONTROL.0.to_be_bytes().to_vec();
            payload.extend(control.index.to_be_bytes());
            payload.push(transfer::HLG);
            if let Some(output) = pics.streams.outputs.len().checked_sub(1) {
                let deep = RawFormat {
                    color_space: color::BT2020,
                    pixel_depth: depth::BITS_10,
                    ..media_raw::raw(SIZE_720P, 30)
                };
                let index = u16::try_from(output).expect("an index");
                dut.rebuild_output(0, index, Some(deep.stream_format()));
            }
            dut.extended_video_aem_response(AemCommandType::SET_CONTROL, &payload)
        };
        let (status, answer) = set(&extended_video_talker());
        assert_eq!((status, answer[4]), (AemStatus::SUCCESS, transfer::HLG));
        let (status, answer) = set(&extended_video_listener());
        assert_eq!(
            (status, answer[4]),
            (AemStatus::BAD_ARGUMENTS, transfer::SDR)
        );
    }
}
