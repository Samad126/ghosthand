//! PCM audio and WAV helpers (16-bit mono is the interchange format everywhere).

use crate::error::{Error, Result};

pub const SAMPLE_RATE: u32 = 16_000;

/// Mono signed-16-bit PCM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pcm {
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

impl Pcm {
    pub fn new(sample_rate: u32, samples: Vec<i16>) -> Self {
        Self {
            sample_rate,
            samples,
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / self.sample_rate.max(1) as u64
    }

    /// From little-endian s16 bytes (an odd trailing byte is dropped).
    pub fn from_s16le(sample_rate: u32, bytes: &[u8]) -> Self {
        let samples = (0..bytes.len() / 2)
            .map(|i| i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
            .collect();
        Self {
            sample_rate,
            samples,
        }
    }

    pub fn to_wav(&self) -> Vec<u8> {
        let data_len = (self.samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.extend_from_slice(&(self.sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in &self.samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// Parse a PCM WAV (16-bit; multi-channel input is down-mixed to mono).
    pub fn from_wav(bytes: &[u8]) -> Result<Self> {
        let bad = |m: &str| Error::InvalidAction(format!("invalid WAV: {m}"));
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(bad("missing RIFF/WAVE header"));
        }
        let (mut pos, mut fmt, mut data) = (12usize, None, None);
        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let body = pos + 8;
            let end = (body + len).min(bytes.len());
            match id {
                b"fmt " if end - body >= 16 => {
                    let b = &bytes[body..end];
                    fmt = Some((
                        u16::from_le_bytes([b[0], b[1]]),
                        u16::from_le_bytes([b[2], b[3]]),
                        u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                        u16::from_le_bytes([b[14], b[15]]),
                    ));
                }
                b"data" => data = Some(&bytes[body..end]),
                _ => {}
            }
            pos = body + len + (len & 1);
        }
        let (format, channels, rate, bits) = fmt.ok_or_else(|| bad("no fmt chunk"))?;
        let data = data.ok_or_else(|| bad("no data chunk"))?;
        if format != 1 || bits != 16 || channels == 0 {
            return Err(bad("only 16-bit PCM is supported"));
        }
        let all = Pcm::from_s16le(rate, data).samples;
        let ch = channels as usize;
        let samples = if ch == 1 {
            all
        } else {
            all.chunks_exact(ch)
                .map(|f| (f.iter().map(|s| *s as i32).sum::<i32>() / ch as i32) as i16)
                .collect()
        };
        Ok(Pcm {
            sample_rate: rate,
            samples,
        })
    }

    /// Linear resample to `rate` (good enough for speech recognition).
    pub fn resample(&self, rate: u32) -> Pcm {
        if rate == self.sample_rate || self.samples.is_empty() {
            return Pcm {
                sample_rate: rate,
                samples: self.samples.clone(),
            };
        }
        let n = (self.samples.len() as u64 * rate as u64 / self.sample_rate as u64) as usize;
        let ratio = self.sample_rate as f64 / rate as f64;
        let samples = (0..n)
            .map(|i| {
                let pos = i as f64 * ratio;
                let a = pos.floor() as usize;
                let b = (a + 1).min(self.samples.len() - 1);
                let t = pos - a as f64;
                (self.samples[a] as f64 * (1.0 - t) + self.samples[b] as f64 * t) as i16
            })
            .collect();
        Pcm {
            sample_rate: rate,
            samples,
        }
    }
}

/// Speech-to-text.
#[async_trait::async_trait]
pub trait Stt: Send + Sync {
    fn name(&self) -> &str;
    async fn transcribe(&self, pcm: &Pcm) -> Result<String>;
    /// A transcript of an utterance that is still being spoken. `Ok(None)` means "skip this one"
    /// (an engine that is still busy with an earlier request should not queue a partial in front
    /// of the final). The default just transcribes.
    async fn transcribe_partial(&self, pcm: &Pcm) -> Result<Option<String>> {
        self.transcribe(pcm).await.map(Some)
    }
}

/// Text-to-speech: speaks `text` and returns when playback has finished.
/// Dropping the returned future stops the speech.
#[async_trait::async_trait]
pub trait Tts: Send + Sync {
    fn name(&self) -> &str;
    async fn speak(&self, text: &str) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCommand {
    Stop,
    Pause,
    Resume,
}

/// Lower-case, punctuation-free, single-spaced form of an utterance.
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Recognise a bare spoken command (the whole utterance, ignoring case and punctuation).
pub fn parse_command(text: &str) -> Option<VoiceCommand> {
    parse_command_with(text, &[])
}

/// Like [`parse_command`], with extra words or phrases that also mean "stop" (other languages,
/// house words: `voice.cancel_words`).
pub fn parse_command_with(text: &str, extra_stop: &[String]) -> Option<VoiceCommand> {
    let t = normalize(text);
    match t.as_str() {
        "stop" | "stop it" | "stop that" | "cancel" | "abort" | "never mind" | "nevermind"
        | "stop ghostwright" | "ghostwright stop" => Some(VoiceCommand::Stop),
        "pause" | "hold on" | "wait" | "pause ghostwright" => Some(VoiceCommand::Pause),
        "resume" | "continue" | "go on" | "carry on" | "keep going" => Some(VoiceCommand::Resume),
        other if !other.is_empty() && extra_stop.iter().any(|w| normalize(w) == other) => {
            Some(VoiceCommand::Stop)
        }
        _ => None,
    }
}

/// Words that answer "Allow?" with yes, in English and Azerbaijani (`voice.approve_words` adds more).
const APPROVE_WORDS: &[&str] = &[
    "yes",
    "yeah",
    "yep",
    "yup",
    "ok",
    "okay",
    "sure",
    "allow",
    "allow it",
    "approve",
    "approved",
    "confirm",
    "confirmed",
    "go ahead",
    "do it",
    "send it",
    "proceed",
    "bəli",
    "hə",
    "olar",
    "təsdiq",
    "icazə ver",
];
/// Words that answer it with no (`voice.deny_words` adds more).
const DENY_WORDS: &[&str] = &[
    "no",
    "nope",
    "nah",
    "deny",
    "denied",
    "don t",
    "do not",
    "don t do it",
    "skip",
    "not now",
    "yox",
    "xeyr",
];

/// A spoken answer to "Allow?": `Some(true)` for yes, `Some(false)` for no. Only a whole
/// utterance counts ("yes", not "yes please open the browser"), so ordinary speech can never
/// approve something by accident; anything else is `None` and is treated as a normal request.
pub fn parse_confirm_answer(text: &str, approve: &[String], deny: &[String]) -> Option<bool> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let hit = |builtin: &[&str], extra: &[String]| {
        builtin.iter().any(|w| normalize(w) == t) || extra.iter().any(|w| normalize(w) == t)
    };
    // "No" wins a tie, so a word in both lists can never approve.
    if hit(DENY_WORDS, deny) {
        Some(false)
    } else if hit(APPROVE_WORDS, approve) {
        Some(true)
    } else {
        None
    }
}

/// How much of `heard` is covered by `spoken`: the fraction of the distinct words of `heard` that
/// also occur in `spoken` (0.0 to 1.0). Used to recognise the agent's own voice coming back
/// through the microphone. Utterances of fewer than three words are never judged (returns 0.0):
/// "stop" must always get through.
pub fn echo_overlap(heard: &str, spoken: &str) -> f32 {
    let words = |s: &str| -> std::collections::BTreeSet<String> {
        normalize(s)
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    };
    let (h, s) = (words(heard), words(spoken));
    if h.len() < 3 || s.is_empty() {
        return 0.0;
    }
    h.intersection(&s).count() as f32 / h.len() as f32
}

/// Whisper-style models "hear" words in silence ("you", "Thanks for watching."); drop trivial output.
pub fn is_noise(text: &str) -> bool {
    // `to_lowercase` turns the Turkic capital İ into "i" plus a combining dot; drop the dot.
    let t = text.trim().to_lowercase().replace('\u{307}', "");
    let bare = t.trim_matches(|c: char| !c.is_alphanumeric());
    // A decode that loops ("the the the the ...") runs into the token limit; that is never speech.
    let words: Vec<&str> = bare.split_whitespace().collect();
    let looping = words.len() >= 6
        && words
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            * 4
            <= words.len();
    looping
        || t.chars().filter(|c| c.is_alphanumeric()).count() < 2
        || matches!(bare, "you" | "thank you" | "thanks for watching" | "bye")
        // The same hallucination in Azerbaijani and Turkish ("thanks for watching"), which Whisper
        // writes for near-silence. Prefixes, because it adds endings ("...təşəkkürlər", "...edirik").
        || ["izlədiyiniz üçün təşək", "izlediğiniz için teşekkür", "izlediğin için teşekkür"]
            .iter()
            .any(|p| bare.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_hallucinations_are_noise_but_real_requests_are_not() {
        for junk in [
            "Thank you.",
            "İzlədiyiniz üçün təşəkkürlər",
            "İzlədiyiniz üçün təşəkkürl",
            "İzlədiyiniz üçün təşəkkür edirik!",
            "İzlediğiniz için teşekkürler.",
            "a",
            "",
            "the the the the the the the the",
        ] {
            assert!(is_noise(junk), "{junk:?}");
        }
        for real in [
            "Brauzeri aç, Vikipediyaya gir",
            "Dayan",
            "open the browser",
            "Mesaj göndər",
            "təşəkkürlər, indi brauzeri aç",
        ] {
            assert!(!is_noise(real), "{real:?}");
        }
    }

    #[test]
    fn extra_stop_words_and_echo_overlap() {
        let extra = vec!["Abbrechen".to_string(), "dur dur".to_string()];
        assert_eq!(
            parse_command_with("Abbrechen!", &extra),
            Some(VoiceCommand::Stop)
        );
        assert_eq!(
            parse_command_with("dur, dur", &extra),
            Some(VoiceCommand::Stop)
        );
        assert_eq!(parse_command_with("abbrechen", &[]), None);
        assert_eq!(parse_command_with("", &extra), None);
        assert_eq!(parse_command_with("stop", &extra), Some(VoiceCommand::Stop));
        assert_eq!(
            parse_command_with("wait", &extra),
            Some(VoiceCommand::Pause)
        );

        let said = "I opened the calculator and typed seventeen times twenty three";
        assert!(echo_overlap("opened the calculator and typed seventeen", said) >= 0.99);
        assert!(echo_overlap("opened the calculator and typed it", said) >= 0.8);
        assert!(echo_overlap("now open the browser please", said) < 0.4);
        // Too short to judge: a command is never mistaken for an echo.
        assert_eq!(echo_overlap("stop", "stop everything now"), 0.0);
        assert_eq!(echo_overlap("stop it", "stop it now"), 0.0);
        assert_eq!(echo_overlap("anything at all here", ""), 0.0);
    }

    #[test]
    fn wav_roundtrip() {
        let p = Pcm::new(16_000, vec![0, 1, -1, 32767, -32768]);
        assert_eq!(Pcm::from_wav(&p.to_wav()).unwrap(), p);
        assert_eq!(p.duration_ms(), 0);
        assert_eq!(Pcm::new(16_000, vec![0; 16_000]).duration_ms(), 1000);
    }

    #[test]
    fn rejects_garbage_and_stereo_downmixes() {
        assert!(Pcm::from_wav(b"nope").is_err());
        let mut wav = Pcm::new(8000, vec![100, 300, -100, -300]).to_wav();
        wav[22] = 2; // channels = 2
        let p = Pcm::from_wav(&wav).unwrap();
        assert_eq!(p.samples, vec![200, -200]);
    }

    #[test]
    fn resample_changes_length() {
        let p = Pcm::new(8000, (0..800).map(|i| i as i16).collect());
        let r = p.resample(16_000);
        assert_eq!(r.samples.len(), 1600);
        assert_eq!(r.sample_rate, 16_000);
        assert_eq!(r.samples[0], 0);
    }

    #[test]
    fn from_s16le_ignores_odd_byte() {
        assert_eq!(Pcm::from_s16le(16000, &[1, 0, 2, 0, 9]).samples, vec![1, 2]);
    }

    #[test]
    fn commands() {
        assert_eq!(parse_command("Stop!"), Some(VoiceCommand::Stop));
        assert_eq!(parse_command("  never   mind. "), Some(VoiceCommand::Stop));
        assert_eq!(parse_command("Hold on"), Some(VoiceCommand::Pause));
        assert_eq!(parse_command("Continue"), Some(VoiceCommand::Resume));
        assert_eq!(parse_command("stop the music in spotify"), None);
        assert_eq!(parse_command("open the calculator"), None);
    }

    #[test]
    fn noise_filter() {
        assert!(is_noise(""));
        assert!(is_noise("."));
        assert!(is_noise("You"));
        assert!(is_noise("Thank you."));
        assert!(!is_noise("open firefox"));
    }
}
