//! The real engine: sherpa-onnx (ONNX Runtime, statically linked) running Moonshine or Whisper.
//! Compiled only with the `local-stt` feature.

use crate::local::{Loader, Recognizer};
use crate::models::{Family, ModelSpec};
use ghostwright_core::{Error, Result};
use sherpa_onnx::{
    OfflineMoonshineModelConfig, OfflineRecognizer, OfflineRecognizerConfig,
    OfflineWhisperModelConfig,
};
use std::path::Path;
use std::sync::Arc;

/// Whisper stops after `max_tokens_per_second` x the audio length (default 6). Short phrases in
/// languages that need many tokens per word (Azerbaijani, Turkish, ...) hit that and were cut
/// off, with a "stopped at the token limit" warning. 20 is above what speech needs (Whisper's own
/// ceiling is about 15 a second) and only guards against a runaway decode.
const WHISPER_TOKENS_PER_SECOND: &str = "20";

struct Sherpa {
    rec: OfflineRecognizer,
    whisper: bool,
}

impl Recognizer for Sherpa {
    fn recognize(&mut self, samples: &[i16]) -> Result<String> {
        let f: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let stream = self.rec.create_stream();
        if self.whisper {
            stream.set_option("max_tokens_per_second", WHISPER_TOKENS_PER_SECOND);
        }
        stream.accept_waveform(16_000, &f);
        self.rec.decode(&stream);
        Ok(stream.get_result().map(|r| r.text).unwrap_or_default())
    }
}

fn path(spec: &ModelSpec, dir: &Path, role: &str) -> Result<String> {
    let p = spec
        .file_path(dir, role)
        .ok_or_else(|| Error::Config(format!("{}: manifest has no {role} file", spec.id)))?;
    if !p.is_file() {
        return Err(Error::Config(format!(
            "{} is missing. Reinstall with: ghostwright speech-model install {}",
            p.display(),
            spec.id
        )));
    }
    Ok(p.to_string_lossy().into_owned())
}

pub fn loader() -> Loader {
    Arc::new(|spec: &ModelSpec, dir: &Path, language: Option<&str>| {
        let mut cfg = OfflineRecognizerConfig::default();
        let mc = &mut cfg.model_config;
        mc.tokens = Some(path(spec, dir, "tokens")?);
        // Leave cores for the rest of the machine (a local vision model may be running).
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        mc.num_threads = (cores / 2).clamp(1, 4) as i32;
        match spec.family {
            Family::Moonshine => {
                mc.moonshine = OfflineMoonshineModelConfig {
                    preprocessor: Some(path(spec, dir, "preprocessor")?),
                    encoder: Some(path(spec, dir, "encoder")?),
                    uncached_decoder: Some(path(spec, dir, "uncached_decoder")?),
                    cached_decoder: Some(path(spec, dir, "cached_decoder")?),
                    ..Default::default()
                };
            }
            Family::Whisper => {
                mc.whisper = OfflineWhisperModelConfig {
                    encoder: Some(path(spec, dir, "encoder")?),
                    decoder: Some(path(spec, dir, "decoder")?),
                    // Empty means "detect the language".
                    language: Some(language.unwrap_or("").to_string()),
                    task: Some("transcribe".into()),
                    tail_paddings: -1,
                    ..Default::default()
                };
            }
        }
        let rec = OfflineRecognizer::create(&cfg).ok_or_else(|| {
            Error::Config(format!(
                "the speech engine could not load {} (see the message above it). Reinstall with: ghostwright speech-model install {}",
                spec.id, spec.id
            ))
        })?;
        Ok(Box::new(Sherpa {
            rec,
            whisper: spec.family == Family::Whisper,
        }) as Box<dyn Recognizer>)
    })
}
