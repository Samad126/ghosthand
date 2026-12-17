//! The built-in speech engine: [`LocalStt`] runs an installed model inside this process.
//!
//! The actual recogniser sits behind the small [`Recognizer`] trait so everything here (lazy
//! loading, one decode at a time, skipping partials while busy, the 30 s cap) is tested with
//! fakes. The real one is [`crate::sherpa`], compiled only with the `local-stt` feature.

use crate::models::ModelSpec;
use async_trait::async_trait;
use ghostwright_core::audio::{Pcm, Stt};
use ghostwright_core::{Error, Result};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, TryLockError};

/// Longest audio decoded in one go, in seconds (Whisper works on 30 s windows). Anything beyond
/// is dropped with a warning rather than failing the whole request.
pub const MAX_SECONDS: usize = 30;

/// A loaded speech model. Samples are 16 kHz mono.
pub trait Recognizer: Send {
    fn recognize(&mut self, samples: &[i16]) -> Result<String>;
}

/// Loads a model: `(spec, the model's directory, normalised language)`.
pub type Loader =
    Arc<dyn Fn(&ModelSpec, &Path, Option<&str>) -> Result<Box<dyn Recognizer>> + Send + Sync>;

/// The real loader, when this build has an engine.
pub fn default_loader() -> Option<Loader> {
    #[cfg(feature = "local-stt")]
    {
        Some(crate::sherpa::loader())
    }
    #[cfg(not(feature = "local-stt"))]
    {
        None
    }
}

/// Is a real engine compiled into this build?
pub const fn engine_compiled() -> bool {
    cfg!(feature = "local-stt")
}

type Slot = Arc<Mutex<Option<Box<dyn Recognizer>>>>;

pub struct LocalStt {
    spec: ModelSpec,
    dir: PathBuf,
    language: Option<String>,
    loader: Loader,
    engine: Slot,
}

impl LocalStt {
    /// `dir` is the model's own directory (`spec.dir(root)`). Nothing is loaded until the first
    /// transcription, so building one costs no memory.
    pub fn new(spec: ModelSpec, dir: PathBuf, language: Option<String>, loader: Loader) -> Self {
        Self {
            spec,
            dir,
            language,
            loader,
            engine: Arc::new(Mutex::new(None)),
        }
    }

    pub fn model(&self) -> &ModelSpec {
        &self.spec
    }

    fn run(&self, pcm: &Pcm, wait: bool) -> Result<Option<String>> {
        run(
            &self.spec,
            &self.dir,
            self.language.as_deref(),
            &self.loader,
            &self.engine,
            pcm,
            wait,
        )
    }

    /// Load the model now (for `doctor` and benchmarks) and report how long it took.
    pub fn warm(&self) -> Result<std::time::Duration> {
        let t = std::time::Instant::now();
        // One second of silence: shorter clips make some engines warn about their length limits.
        self.run(&Pcm::new(16_000, vec![0; 16_000]), true)?;
        Ok(t.elapsed())
    }

    pub fn transcribe_blocking(&self, pcm: &Pcm) -> Result<String> {
        Ok(self.run(pcm, true)?.unwrap_or_default())
    }
}

fn run(
    spec: &ModelSpec,
    dir: &Path,
    language: Option<&str>,
    loader: &Loader,
    slot: &Slot,
    pcm: &Pcm,
    wait: bool,
) -> Result<Option<String>> {
    let mut guard = match slot.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => {
            if !wait {
                return Ok(None); // busy with an earlier request: skip this partial
            }
            slot.lock().unwrap_or_else(|e| {
                let mut g = e.into_inner();
                *g = None; // a panicked decode leaves unknown state: reload
                g
            })
        }
        Err(TryLockError::Poisoned(e)) => {
            let mut g = e.into_inner();
            *g = None;
            g
        }
    };
    if guard.is_none() {
        *guard = Some(loader(spec, dir, language)?);
    }
    let pcm16;
    let pcm = if pcm.sample_rate == 16_000 {
        pcm
    } else {
        pcm16 = pcm.resample(16_000);
        &pcm16
    };
    let max = MAX_SECONDS * 16_000;
    let samples = if pcm.samples.len() > max {
        tracing::warn!(
            "speech longer than {MAX_SECONDS} s: only the first {MAX_SECONDS} s are transcribed"
        );
        &pcm.samples[..max]
    } else {
        &pcm.samples[..]
    };
    let rec = guard.as_mut().expect("loaded above");
    rec.recognize(samples).map(|t| Some(t.trim().to_string()))
}

#[async_trait]
impl Stt for LocalStt {
    fn name(&self) -> &str {
        "local-engine"
    }

    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        let (spec, dir, lang, loader, slot, pcm) = self.parts(pcm);
        tokio::task::spawn_blocking(move || {
            run(&spec, &dir, lang.as_deref(), &loader, &slot, &pcm, true)
        })
        .await
        .map_err(|e| Error::model(format!("local speech engine stopped: {e}")))?
        .map(|t| t.unwrap_or_default())
    }

    async fn transcribe_partial(&self, pcm: &Pcm) -> Result<Option<String>> {
        let (spec, dir, lang, loader, slot, pcm) = self.parts(pcm);
        tokio::task::spawn_blocking(move || {
            run(&spec, &dir, lang.as_deref(), &loader, &slot, &pcm, false)
        })
        .await
        .map_err(|e| Error::model(format!("local speech engine stopped: {e}")))?
    }
}

type Parts = (ModelSpec, PathBuf, Option<String>, Loader, Slot, Pcm);

impl LocalStt {
    fn parts(&self, pcm: &Pcm) -> Parts {
        (
            self.spec.clone(),
            self.dir.clone(),
            self.language.clone(),
            self.loader.clone(),
            self.engine.clone(),
            pcm.clone(),
        )
    }
}
