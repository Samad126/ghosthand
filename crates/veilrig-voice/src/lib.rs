//! Voice for Veilrig: speak a task, steer mid-run, say "stop".
//!
//! Pipeline: microphone ([`mic`]) → voice-activity detection ([`vad`]) → speech-to-text
//! ([`stt`]) → [`controller::VoiceController`], which starts sessions, steers the running one,
//! or acts on spoken commands. With `start_while_speaking`, the first words of a request start
//! the agent before the speaker has finished.

pub mod controller;
pub mod local;
pub mod mic;
pub mod models;
#[cfg(feature = "local-stt")]
pub mod sherpa;
pub mod stt;
pub mod tts;
pub mod vad;

pub use controller::{VoiceController, VoiceEvent};
pub use local::{LocalStt, Recognizer, engine_compiled};
pub use stt::{
    GeminiStt, LOCAL_STT_PORTS, MockStt, OpenAiStt, build_stt, build_stt_using, build_stt_with,
    detect_local_stt, require_loopback,
};
pub use tts::{
    ECHO_WINDOW, MockTts, SentenceBuffer, Speaker, announce, announce_with, build_tts,
    split_sentences,
};
pub use veilrig_core::audio::{VoiceCommand, parse_command};
