//! Voice for Ghosthand: speak a task, steer mid-run, say "stop".
//!
//! Pipeline: microphone ([`mic`]) → voice-activity detection ([`vad`]) → speech-to-text
//! ([`stt`]) → [`controller::VoiceController`], which starts sessions, steers the running one,
//! or acts on spoken commands. With `start_while_speaking`, the first words of a request start
//! the agent before the speaker has finished.

pub mod controller;
pub mod mic;
pub mod stt;
pub mod tts;
pub mod vad;

pub use controller::{VoiceController, VoiceEvent};
pub use ghosthand_core::audio::{parse_command, VoiceCommand};
pub use stt::{build_stt, GeminiStt, MockStt, OpenAiStt};
pub use tts::{announce, build_tts, MockTts, Speaker};
