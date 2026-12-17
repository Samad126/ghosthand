//! Microphone capture.
//!
//! Linux records through a system recorder process (`arecord` / `parecord`), which needs no native
//! build dependencies, so Ghostwright stays a pure `cargo build` there. Windows and macOS use the
//! operating system's audio API directly (through `cpal`), because they ship no such program.
//! `voice.mic_command` replaces either with your own command on every system.

use ghostwright_core::audio::SAMPLE_RATE;
use ghostwright_core::{Error, Result};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use tokio::sync::mpsc;

pub struct Mic {
    source: Source,
}

enum Source {
    Command(Child),
    #[cfg(not(target_os = "linux"))]
    Native(native::Capture),
}

/// Turns what a sound card delivers (any rate, any channel count, floats) into what the speech
/// code wants: 16 kHz mono signed 16-bit, in chunks of 20 ms. Downsampling averages the input
/// samples that fall into each output sample, which keeps most aliasing out of the speech band.
#[cfg(any(test, not(target_os = "linux")))]
struct Resampler {
    channels: usize,
    ratio: f64,
    phase: f64,
    acc: f64,
    count: f64,
    pending: Vec<i16>,
}

#[cfg(any(test, not(target_os = "linux")))]
impl Resampler {
    fn new(channels: u16, rate: u32) -> Self {
        Self {
            channels: channels.max(1) as usize,
            ratio: f64::from(rate.max(1)) / f64::from(SAMPLE_RATE),
            phase: 0.0,
            acc: 0.0,
            count: 0.0,
            pending: Vec::new(),
        }
    }

    /// Feed interleaved samples in -1.0..=1.0; returns every full 20 ms chunk that is ready.
    fn push(&mut self, interleaved: &[f32]) -> Vec<Vec<i16>> {
        let chunk = SAMPLE_RATE as usize / 50;
        let mut out = vec![];
        for frame in interleaved.chunks_exact(self.channels) {
            let mono = frame.iter().sum::<f32>() / self.channels as f32;
            self.acc += f64::from(mono);
            self.count += 1.0;
            self.phase += 1.0;
            if self.phase >= self.ratio {
                self.phase -= self.ratio;
                let v = (self.acc / self.count).clamp(-1.0, 1.0);
                self.pending.push((v * 32767.0).round() as i16);
                self.acc = 0.0;
                self.count = 0.0;
                if self.pending.len() == chunk {
                    out.push(std::mem::take(&mut self.pending));
                }
            }
        }
        out
    }
}

fn candidates() -> Vec<Vec<String>> {
    let rate = SAMPLE_RATE.to_string();
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    vec![
        v(&[
            "arecord", "-q", "-f", "S16_LE", "-r", &rate, "-c", "1", "-t", "raw",
        ]),
        v(&[
            "parecord",
            "--raw",
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
        ]),
        v(&[
            "parec",
            "--raw",
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
        ]),
    ]
}

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// The recorder command that would be used (for `doctor`).
pub fn detect_recorder(custom: Option<&str>) -> Option<Vec<String>> {
    if let Some(c) = custom {
        let parts: Vec<String> = c.split_whitespace().map(String::from).collect();
        return (!parts.is_empty()).then_some(parts);
    }
    if cfg!(target_os = "linux") {
        candidates().into_iter().find(|c| on_path(&c[0]))
    } else {
        None
    }
}

/// The name of the microphone the operating system would use (Windows and macOS), for `doctor`.
/// `None` on Linux, where a recorder program is used instead, and when there is no microphone.
pub fn native_input_name() -> Option<String> {
    #[cfg(not(target_os = "linux"))]
    {
        native::default_input_name()
    }
    #[cfg(target_os = "linux")]
    {
        None
    }
}

impl Mic {
    /// Start recording 16 kHz mono s16le and stream ~20 ms chunks to the returned receiver.
    pub fn start(custom_command: Option<&str>) -> Result<(Mic, mpsc::UnboundedReceiver<Vec<i16>>)> {
        #[cfg(not(target_os = "linux"))]
        if detect_recorder(custom_command).is_none() {
            let (tx, rx) = mpsc::unbounded_channel();
            let capture = native::Capture::start(tx)?;
            return Ok((
                Mic {
                    source: Source::Native(capture),
                },
                rx,
            ));
        }
        let cmd = detect_recorder(custom_command)
            .ok_or_else(|| Error::Unsupported("no recorder found: install alsa-utils (arecord) or pulseaudio-utils (parecord), or set voice.mic_command".into()))?;
        let mut child = Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::platform(format!("cannot start {}: {e}", cmd[0])))?;
        let mut out = child
            .stdout
            .take()
            .ok_or_else(|| Error::platform("recorder has no stdout"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("ghostwright-mic".into())
            .spawn(move || {
                let mut buf = vec![0u8; (SAMPLE_RATE as usize / 50) * 2]; // 20 ms
                let mut filled = 0;
                loop {
                    match out.read(&mut buf[filled..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            filled += n;
                            if filled == buf.len() {
                                let chunk = (0..buf.len() / 2)
                                    .map(|i| i16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]))
                                    .collect();
                                if tx.send(chunk).is_err() {
                                    break;
                                }
                                filled = 0;
                            }
                        }
                    }
                }
            })
            .map_err(Error::platform)?;
        Ok((
            Mic {
                source: Source::Command(child),
            },
            rx,
        ))
    }

    pub fn stop(&mut self) {
        match &mut self.source {
            Source::Command(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(not(target_os = "linux"))]
            Source::Native(capture) => capture.stop(),
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Capture through the operating system's audio API (WASAPI on Windows, Core Audio on macOS).
#[cfg(not(target_os = "linux"))]
mod native {
    use super::Resampler;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample};
    use ghostwright_core::{Error, Result};
    use std::sync::mpsc as std_mpsc;
    use tokio::sync::mpsc;

    pub fn default_input_name() -> Option<String> {
        let device = cpal::default_host().default_input_device()?;
        device.description().ok().map(|d| d.name().to_string())
    }

    /// A running capture. The stream lives on its own thread (streams are not `Send` on every
    /// platform); dropping the sender in `stop` makes that thread end it.
    pub struct Capture {
        stop: Option<std_mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    fn build<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        tx: mpsc::UnboundedSender<Vec<i16>>,
    ) -> Result<cpal::Stream>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let mut resampler = Resampler::new(config.channels, config.sample_rate);
        let mut floats: Vec<f32> = Vec::new();
        device
            .build_input_stream(
                config,
                move |data: &[T], _: &_| {
                    floats.clear();
                    floats.extend(data.iter().map(|s| f32::from_sample(*s)));
                    for chunk in resampler.push(&floats) {
                        let _ = tx.send(chunk);
                    }
                },
                |e| tracing::warn!("microphone stream: {e}"),
                None,
            )
            .map_err(|e| Error::platform(format!("cannot open the microphone: {e}")))
    }

    impl Capture {
        pub fn start(tx: mpsc::UnboundedSender<Vec<i16>>) -> Result<Self> {
            let (ready_tx, ready_rx) = std_mpsc::channel::<std::result::Result<(), String>>();
            let (stop_tx, stop_rx) = std_mpsc::channel::<()>();
            let thread = std::thread::Builder::new()
                .name("ghostwright-mic".into())
                .spawn(move || {
                    let started = (|| -> std::result::Result<cpal::Stream, String> {
                        let device = cpal::default_host()
                            .default_input_device()
                            .ok_or("no microphone found (check the system sound settings and the microphone permission)")?;
                        let supported = device
                            .default_input_config()
                            .map_err(|e| format!("cannot read the microphone's format: {e}"))?;
                        let format = supported.sample_format();
                        let config: cpal::StreamConfig = supported.into();
                        let stream = match format {
                            SampleFormat::F32 => build::<f32>(&device, config, tx),
                            SampleFormat::I16 => build::<i16>(&device, config, tx),
                            SampleFormat::I32 => build::<i32>(&device, config, tx),
                            SampleFormat::U16 => build::<u16>(&device, config, tx),
                            other => {
                                return Err(format!("unsupported microphone format {other}"))
                            }
                        }
                        .map_err(|e| e.to_string())?;
                        stream
                            .play()
                            .map_err(|e| format!("cannot start the microphone: {e}"))?;
                        Ok(stream)
                    })();
                    match started {
                        Ok(stream) => {
                            let _ = ready_tx.send(Ok(()));
                            // Wait until `stop` drops the sender, then end the stream.
                            let _ = stop_rx.recv();
                            drop(stream);
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                })
                .map_err(Error::platform)?;
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    stop: Some(stop_tx),
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(Error::Unsupported(e))
                }
                Err(_) => Err(Error::platform("the microphone thread ended unexpectedly")),
            }
        }

        pub fn stop(&mut self) {
            self.stop.take();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_command_is_split() {
        assert_eq!(
            detect_recorder(Some("myrec --raw -r 16000")).unwrap(),
            ["myrec", "--raw", "-r", "16000"]
        );
        assert!(detect_recorder(Some("   ")).is_none());
    }

    #[tokio::test]
    async fn streams_chunks_from_any_command() {
        // `head -c` over /dev/zero stands in for a recorder: 1 second of silence.
        let (mut mic, mut rx) = Mic::start(Some("head -c 32000 /dev/zero")).unwrap();
        let mut samples = 0;
        while let Some(c) = rx.recv().await {
            assert_eq!(c.len(), 320);
            samples += c.len();
        }
        assert_eq!(samples, 16_000);
        mic.stop();
    }

    #[test]
    fn missing_recorder_is_a_clear_error() {
        let e = Mic::start(Some("definitely-not-a-recorder-xyz"))
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("cannot start"), "{e}");
    }

    #[test]
    fn resampler_averages_down_to_16k_mono_chunks() {
        // 48 kHz stereo, a constant 0.5 on both channels: 3 input frames per output sample.
        let mut r = Resampler::new(2, 48_000);
        let frames = 48_000 / 50; // 20 ms of input
        let input = vec![0.5f32; frames * 2];
        let chunks = r.push(&input);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len(), 320);
        assert!(
            chunks[0].iter().all(|&v| (v - 16384).abs() <= 1),
            "{:?}",
            &chunks[0][..4]
        );
    }

    #[test]
    fn resampler_keeps_partial_chunks_between_calls() {
        let mut r = Resampler::new(1, 16_000);
        assert!(r.push(&vec![0.0; 100]).is_empty());
        assert!(r.push(&vec![0.0; 100]).is_empty());
        let out = r.push(&vec![0.0; 120]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 320);
    }

    #[test]
    fn resampler_clamps_and_handles_44_1k() {
        let mut r = Resampler::new(1, 44_100);
        let out = r.push(&vec![2.0; 44_100 / 5 + 3]); // a little over 200 ms, over full scale
        assert_eq!(out.len(), 10);
        assert!(out.iter().flatten().all(|&v| v == 32767));
    }
}
