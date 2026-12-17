//! Energy-based voice-activity detection with an adaptive noise floor.

use ghostwright_core::audio::{Pcm, SAMPLE_RATE};
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct VadConfig {
    pub sample_rate: u32,
    pub frame_ms: u32,
    /// RMS above the noise floor that counts as speech.
    pub threshold: f32,
    /// Silence that ends an utterance.
    pub silence_ms: u32,
    /// Utterances shorter than this are discarded as clicks/bumps.
    pub min_speech_ms: u32,
    /// Audio kept from before speech was detected, so the first syllable isn't clipped.
    pub preroll_ms: u32,
    /// Hard cap on one utterance.
    pub max_utterance_ms: u32,
    /// Consecutive loud frames needed to start.
    pub start_frames: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            frame_ms: 20,
            threshold: 350.0,
            silence_ms: 700,
            min_speech_ms: 200,
            preroll_ms: 300,
            max_utterance_ms: 30_000,
            start_frames: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum VadEvent {
    SpeechStart,
    /// A complete utterance.
    End(Pcm),
}

pub struct Vad {
    cfg: VadConfig,
    frame_len: usize,
    carry: Vec<i16>,
    floor: f32,
    loud_run: u32,
    silent_frames: u32,
    speaking: bool,
    preroll: VecDeque<Vec<i16>>,
    utterance: Vec<i16>,
}

fn rms(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / frame.len() as f64).sqrt() as f32
}

impl Vad {
    pub fn new(cfg: VadConfig) -> Self {
        let frame_len = (cfg.sample_rate * cfg.frame_ms / 1000) as usize;
        Self {
            cfg,
            frame_len,
            carry: vec![],
            floor: 80.0,
            loud_run: 0,
            silent_frames: 0,
            speaking: false,
            preroll: VecDeque::new(),
            utterance: vec![],
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Change how far above the noise floor speech must be (used to demand more while the agent
    /// itself is talking). Takes effect from the next frame.
    pub fn set_threshold(&mut self, threshold: f32) {
        self.cfg.threshold = threshold;
    }

    /// The utterance recorded so far (for partial transcription).
    pub fn snapshot(&self) -> Option<Pcm> {
        self.speaking
            .then(|| Pcm::new(self.cfg.sample_rate, self.utterance.clone()))
    }

    pub fn push(&mut self, samples: &[i16]) -> Vec<VadEvent> {
        self.carry.extend_from_slice(samples);
        let mut events = vec![];
        while self.carry.len() >= self.frame_len {
            let frame: Vec<i16> = self.carry.drain(..self.frame_len).collect();
            self.frame(frame, &mut events);
        }
        events
    }

    fn frame(&mut self, frame: Vec<i16>, events: &mut Vec<VadEvent>) {
        let level = rms(&frame);
        let loud = level > self.floor + self.cfg.threshold;
        if !self.speaking {
            if !loud {
                self.floor = 0.95 * self.floor + 0.05 * level;
            }
            let keep = (self.cfg.preroll_ms / self.cfg.frame_ms) as usize;
            self.preroll.push_back(frame);
            while self.preroll.len() > keep.max(1) + self.cfg.start_frames as usize {
                self.preroll.pop_front();
            }
            self.loud_run = if loud { self.loud_run + 1 } else { 0 };
            if self.loud_run >= self.cfg.start_frames {
                self.speaking = true;
                self.silent_frames = 0;
                self.utterance = self.preroll.drain(..).flatten().collect();
                events.push(VadEvent::SpeechStart);
            }
            return;
        }
        self.utterance.extend_from_slice(&frame);
        if loud {
            self.silent_frames = 0;
        } else {
            self.silent_frames += 1;
        }
        let silence_limit = self.cfg.silence_ms / self.cfg.frame_ms;
        let too_long = self.utterance.len() as u64 * 1000 / self.cfg.sample_rate as u64
            >= self.cfg.max_utterance_ms as u64;
        if self.silent_frames >= silence_limit || too_long {
            self.speaking = false;
            self.loud_run = 0;
            let trailing = (self.silent_frames as usize * self.frame_len).min(self.utterance.len());
            let speech_ms =
                (self.utterance.len() - trailing) as u64 * 1000 / self.cfg.sample_rate as u64;
            let pcm = Pcm::new(self.cfg.sample_rate, std::mem::take(&mut self.utterance));
            self.silent_frames = 0;
            if speech_ms >= self.cfg.min_speech_ms as u64 {
                events.push(VadEvent::End(pcm));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tone burst (speech stand-in) of `ms` milliseconds.
    pub fn tone(ms: u32, amp: f64) -> Vec<i16> {
        (0..(SAMPLE_RATE * ms / 1000))
            .map(|i| {
                (amp * (i as f64 * 2.0 * std::f64::consts::PI * 300.0 / SAMPLE_RATE as f64).sin())
                    as i16
            })
            .collect()
    }

    pub fn silence(ms: u32) -> Vec<i16> {
        vec![0; (SAMPLE_RATE * ms / 1000) as usize]
    }

    #[test]
    fn detects_one_utterance() {
        let mut v = Vad::new(VadConfig::default());
        let mut ev = vec![];
        ev.extend(v.push(&silence(500)));
        ev.extend(v.push(&tone(800, 6000.0)));
        assert!(v.is_speaking());
        assert!(v.snapshot().unwrap().duration_ms() >= 700);
        ev.extend(v.push(&silence(1000)));
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], VadEvent::SpeechStart);
        match &ev[1] {
            VadEvent::End(p) => {
                // preroll + speech + trailing silence
                assert!(
                    (800..1900).contains(&p.duration_ms()),
                    "{}",
                    p.duration_ms()
                );
            }
            e => panic!("{e:?}"),
        }
        assert!(!v.is_speaking());
    }

    #[test]
    fn ignores_short_bumps_and_quiet_noise() {
        let mut v = Vad::new(VadConfig::default());
        let mut ev = v.push(&tone(60, 8000.0)); // 60ms click: below start_frames*... then silence
        ev.extend(v.push(&silence(1000)));
        assert!(ev.iter().all(|e| !matches!(e, VadEvent::End(_))), "{ev:?}");
        // quiet hiss never triggers
        let mut v = Vad::new(VadConfig::default());
        assert!(v.push(&tone(2000, 60.0)).is_empty());
    }

    #[test]
    fn two_utterances_and_chunking_independence() {
        let mut v = Vad::new(VadConfig::default());
        let mut audio = silence(300);
        audio.extend(tone(600, 5000.0));
        audio.extend(silence(900));
        audio.extend(tone(600, 5000.0));
        audio.extend(silence(900));
        let mut ends = 0;
        // Feed in awkward chunk sizes: framing must not depend on them.
        for c in audio.chunks(137) {
            ends += v
                .push(c)
                .iter()
                .filter(|e| matches!(e, VadEvent::End(_)))
                .count();
        }
        assert_eq!(ends, 2);
    }

    #[test]
    fn adapts_to_background_noise() {
        let mut v = Vad::new(VadConfig::default());
        // Steady loud-ish hum (rms ~ 1000/sqrt2=707 > threshold 350) should be learned as the floor
        // only if it is introduced gradually; here we check speech on top of a moderate hum still triggers.
        let hum = tone(1500, 120.0);
        assert!(v.push(&hum).is_empty());
        let ev = v.push(&tone(500, 6000.0));
        assert!(ev.contains(&VadEvent::SpeechStart));
    }

    #[test]
    fn caps_runaway_utterances() {
        let cfg = VadConfig {
            max_utterance_ms: 1000,
            ..Default::default()
        };
        let mut v = Vad::new(cfg);
        let ev = v.push(&tone(3000, 5000.0));
        assert!(ev.iter().any(|e| matches!(e, VadEvent::End(_))));
    }
}
