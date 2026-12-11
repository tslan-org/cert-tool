//! The tester's audio input: a sound card capture device, recorded with `arecord`.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use crate::playback::AudioRecording;

/// The rate the audio input records at, in Hz.
pub const RATE: u32 = 48_000;

/// An ALSA capture device, as `arecord -D` names it, such as `plughw:1,0`.
pub struct AudioInput {
    device: String,
    channels: u16,
    recording: Option<Recording>,
}

/// An `arecord` that is recording, and the thread that reads its samples.
struct Recording {
    child: Child,
    reader: JoinHandle<Vec<u8>>,
}

impl AudioInput {
    pub fn new(device: impl Into<String>, channels: u16) -> Self {
        Self {
            device: device.into(),
            channels: channels.max(1),
            recording: None,
        }
    }

    /// Whether `arecord` runs here, or why not.
    pub fn check() -> Result<(), String> {
        match Command::new("arecord")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(_) => Ok(()),
            Err(error) => Err(format!(
                "cannot run arecord, which records the audio input ({error}): install alsa-utils"
            )),
        }
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Starts `arecord` on the device.
    pub fn start(&mut self) -> Result<(), String> {
        self.discard();
        let mut child = Command::new("arecord")
            .args(["-q", "-D", &self.device, "-t", "raw", "-f", "S32_LE"])
            .args(["-r", &RATE.to_string(), "-c", &self.channels.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot run arecord: {error}"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "arecord gave no output".to_owned())?;
        let reader = std::thread::spawn(move || {
            let mut octets = Vec::new();
            let _ = stdout.read_to_end(&mut octets);
            octets
        });
        self.recording = Some(Recording { child, reader });
        Ok(())
    }

    /// Stops `arecord`, and gives what it recorded.
    pub fn stop(&mut self) -> Result<AudioRecording, String> {
        let Some(Recording { mut child, reader }) = self.recording.take() else {
            return Err("the audio input is not recording".to_owned());
        };
        let ended_early = matches!(child.try_wait(), Ok(Some(_)));
        let _ = child.kill();
        let _ = child.wait();
        let octets = reader.join().unwrap_or_default();
        let mut errors = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut errors);
        }
        let recording = AudioRecording::from_s32_le(&octets, self.channels, RATE);
        if ended_early || recording.seconds() == 0.0 {
            let errors = errors.trim();
            return Err(if errors.is_empty() {
                format!("arecord recorded nothing from {}", self.device)
            } else {
                format!("arecord on {}: {errors}", self.device)
            });
        }
        Ok(recording)
    }

    /// Stops a recording no one took.
    fn discard(&mut self) {
        if let Some(Recording { mut child, reader }) = self.recording.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
        }
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.discard();
    }
}
