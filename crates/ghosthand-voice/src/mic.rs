//! Microphone capture through a system recorder process (arecord / parecord).
//! This needs no native build dependencies, so Ghosthand stays a pure `cargo build`.

use ghosthand_core::audio::SAMPLE_RATE;
use ghosthand_core::{Error, Result};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use tokio::sync::mpsc;

pub struct Mic {
    child: Child,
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
    candidates().into_iter().find(|c| on_path(&c[0]))
}

impl Mic {
    /// Start recording 16 kHz mono s16le and stream ~20 ms chunks to the returned receiver.
    pub fn start(custom_command: Option<&str>) -> Result<(Mic, mpsc::UnboundedReceiver<Vec<i16>>)> {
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
            .name("ghosthand-mic".into())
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
        Ok((Mic { child }, rx))
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop();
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
}
