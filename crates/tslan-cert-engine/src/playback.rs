//! The tones tslan-cert streams to a listener, and which of them each recorded output plays.

use std::f64::consts::TAU;

use atdecc::stream_format::StreamFormat;
use avb_stream::aaf;

use crate::media_audio;
use crate::srp::{FrameContext, PayloadBuilder};

/// Each stream channel's tone, from channel 1, in Hz.
pub const TONES: [f64; 8] = [500.0, 700.0, 1100.0, 1300.0, 1700.0, 1900.0, 2300.0, 2900.0];

/// The tone the operator listens for, in Hz.
pub const OPERATOR_TONE: f64 = 1000.0;

/// The tones' level, as a fraction of full scale: -20 dBFS.
pub const TONE_LEVEL: f64 = 0.1;

/// Below this, in dBFS, an output plays no tone.
pub const SILENCE: f64 = -60.0;

/// How far, in dB, an output's own tone must stand above any other channel's.
pub const APART: f64 = 20.0;

/// AAF frames of `format` with a tone in each channel that `tones` gives in Hz, the rest silent.
pub fn tone_builder(format: StreamFormat, tones: Vec<Option<f64>>) -> PayloadBuilder {
    let (rate, samples_per_frame) = aaf::Layout::of(format).map_or((48_000, 6), |layout| {
        (layout.sample_rate, usize::from(layout.samples_per_frame))
    });
    Box::new(move |context: &FrameContext| {
        let first = usize::try_from(context.index).unwrap_or(0) * samples_per_frame;
        let sample = |place: usize, channel: u16| -> i32 {
            match tones.get(usize::from(channel)).copied().flatten() {
                Some(hz) => {
                    let phase = TAU * hz * place as f64 / f64::from(rate);
                    (TONE_LEVEL * phase.sin() * 2_147_483_647.0) as i32
                }
                None => 0,
            }
        };
        media_audio::aaf_pdu(
            format,
            context.stream_id,
            context.sequence,
            context.timestamp,
            first,
            &sample,
        )
        .unwrap_or_default()
    })
}

/// What an audio input recorded: each channel's samples, from -1 to 1.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioRecording {
    /// Samples a second.
    pub rate: u32,
    /// Each channel's samples, from channel 1.
    pub channels: Vec<Vec<f32>>,
}

impl AudioRecording {
    /// From interleaved samples, as `arecord -f S32_LE -t raw` writes them.
    pub fn from_s32_le(octets: &[u8], channels: u16, rate: u32) -> Self {
        let count = usize::from(channels.max(1));
        let mut recording = Self {
            rate,
            channels: vec![Vec::new(); count],
        };
        let (words, _) = octets.as_chunks::<4>();
        for (place, word) in words.iter().enumerate() {
            let value = i32::from_le_bytes(*word);
            recording.channels[place % count].push((f64::from(value) / 2_147_483_648.0) as f32);
        }
        let whole = recording.channels.iter().map(Vec::len).min().unwrap_or(0);
        for samples in &mut recording.channels {
            samples.truncate(whole);
        }
        recording
    }

    pub fn seconds(&self) -> f64 {
        let length = self.channels.first().map_or(0, Vec::len);
        length as f64 / f64::from(self.rate.max(1))
    }

    /// The part from `start` seconds on, at most `length` seconds of it.
    pub fn part(&self, start: f64, length: f64) -> Self {
        let rate = f64::from(self.rate);
        let first = (start * rate) as usize;
        let count = (length * rate) as usize;
        Self {
            rate: self.rate,
            channels: self
                .channels
                .iter()
                .map(|samples| samples.iter().skip(first).take(count).copied().collect())
                .collect(),
        }
    }
}

/// The level of `samples`, in dB of a full-scale sine.
pub fn level(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return f64::NEG_INFINITY;
    }
    let power: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum::<f64>()
        / samples.len() as f64;
    decibels((2.0 * power).sqrt())
}

/// The level of a `hz` tone in `samples`, in dB of a full-scale sine (Goertzel, Hann window).
pub fn tone_level(samples: &[f32], rate: u32, hz: f64) -> f64 {
    let count = samples.len();
    if count < 2 {
        return f64::NEG_INFINITY;
    }
    let step = TAU * hz / f64::from(rate);
    let coefficient = 2.0 * step.cos();
    let (mut previous, mut before) = (0.0_f64, 0.0_f64);
    let mut weights = 0.0;
    for (place, sample) in samples.iter().enumerate() {
        let weight = 0.5 - 0.5 * (TAU * place as f64 / (count - 1) as f64).cos();
        weights += weight;
        let current = weight * f64::from(*sample) + coefficient * previous - before;
        before = previous;
        previous = current;
    }
    let power = previous * previous + before * before - coefficient * previous * before;
    decibels(2.0 * power.max(0.0).sqrt() / weights)
}

fn decibels(amplitude: f64) -> f64 {
    if amplitude > 0.0 {
        20.0 * amplitude.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// What one of the DUT's outputs played, as a recording of it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputHeard {
    /// The output, counted from 1.
    pub output: u16,
    /// Its level, in dB of a full-scale sine.
    pub level: f64,
    /// The level of each stream channel's tone in it, from channel 1.
    pub tones: Vec<f64>,
}

impl OutputHeard {
    /// The channel, from 1, whose tone it plays loudest above [`SILENCE`], and its level.
    pub fn loudest(&self) -> Option<(u16, f64)> {
        self.tones
            .iter()
            .enumerate()
            .filter(|(_, level)| **level > SILENCE)
            .max_by(|(_, one), (_, other)| one.total_cmp(other))
            .map(|(channel, level)| (u16::try_from(channel + 1).unwrap_or(u16::MAX), *level))
    }
}

/// What each recorded output plays of the first `channels` channels' [`TONES`].
pub fn hear(recording: &AudioRecording, channels: usize) -> Vec<OutputHeard> {
    recording
        .channels
        .iter()
        .enumerate()
        .map(|(index, samples)| OutputHeard {
            output: u16::try_from(index + 1).unwrap_or(u16::MAX),
            level: level(samples),
            tones: TONES
                .iter()
                .take(channels)
                .map(|hz| tone_level(samples, recording.rate, *hz))
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, amplitude: f64, rate: u32, seconds: f64) -> Vec<f32> {
        let count = (seconds * f64::from(rate)) as usize;
        (0..count)
            .map(|place| (amplitude * (TAU * hz * place as f64 / f64::from(rate)).sin()) as f32)
            .collect()
    }

    #[test]
    fn reads_a_tones_level_and_not_its_neighbors() {
        let samples = sine(TONES[0], TONE_LEVEL, 48_000, 1.0);
        assert!((tone_level(&samples, 48_000, TONES[0]) + 20.0).abs() < 0.1);
        assert!((level(&samples) + 20.0).abs() < 0.1);
        assert!(tone_level(&samples, 48_000, TONES[1]) < SILENCE);
        assert_eq!(tone_level(&[], 48_000, 1000.0), f64::NEG_INFINITY);
    }

    #[test]
    fn hears_which_channel_each_output_plays() {
        let rate = 48_000;
        let recording = AudioRecording {
            rate,
            channels: vec![sine(TONES[1], TONE_LEVEL, rate, 0.5), vec![0.0; 24_000]],
        };
        let heard = hear(&recording, 2);
        assert_eq!(heard[0].loudest().map(|(channel, _)| channel), Some(2));
        assert_eq!(heard[1].loudest(), None);
        assert_eq!(heard[1].output, 2);
    }

    #[test]
    fn reads_arecords_samples_channel_by_channel() {
        let words: [i32; 5] = [i32::MAX, i32::MIN, 0, 1 << 30, 7];
        let octets: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let recording = AudioRecording::from_s32_le(&octets, 2, 48_000);
        assert_eq!(recording.channels[0], vec![1.0, 0.0]);
        assert_eq!(recording.channels[1], vec![-1.0, 0.5]);
        assert_eq!(recording.part(1.0 / 48_000.0, 1.0).channels[0], vec![0.0]);
    }

    #[test]
    fn builds_frames_with_a_tone_in_the_channels_given() {
        let format = media_audio::aaf_24_in_32(48_000, crate::SrClass::B, 2);
        let mut builder = tone_builder(format, vec![None, Some(TONES[0])]);
        let layout = aaf::Layout::of(format).unwrap();
        let mut samples = Vec::new();
        for index in 0..400 {
            let pdu = builder(&FrameContext {
                stream_id: 1,
                sequence: index as u8,
                timestamp: 0,
                index,
            });
            aaf::read_samples(&pdu[aaf::HEADER_LEN..], &layout, &mut samples);
        }
        let first: Vec<f32> = samples.iter().step_by(2).copied().collect();
        let second: Vec<f32> = samples.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(level(&first), f64::NEG_INFINITY);
        assert!((tone_level(&second, 48_000, TONES[0]) + 20.0).abs() < 0.2);
    }
}
