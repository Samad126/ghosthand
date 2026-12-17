//! `ghostwright replay` (timing tables from the latency log) and `ghostwright bench` (how fast is
//! this machine at the parts of the loop that do not need a model).

use crate::setup::*;
use anyhow::{anyhow, bail, Context, Result};
use futures::StreamExt;
use ghostwright_core::config::{Config, ProviderKind};
use ghostwright_core::executor::Executor;
use ghostwright_core::model::{ContentBlock, Message, ModelChunk, ModelRequest, Role};
use ghostwright_core::safety::SafetyPolicy;
use ghostwright_core::timing;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

/// Print the timing table of a latency log: a file, a directory (its newest log), or by default
/// the newest log in the state directory.
pub fn replay(path: Option<PathBuf>) -> Result<ExitCode> {
    let file = match path {
        Some(p) if p.is_dir() => timing::latest_log(&p)
            .with_context(|| format!("no .jsonl latency log in {}", p.display()))?,
        Some(p) => p,
        None => {
            let dir = timing::runs_dir().ok_or_else(|| anyhow!("no state directory"))?;
            timing::latest_log(&dir).ok_or_else(|| {
                anyhow!(
                    "no latency logs in {} (turn them on with `agent.latency_log = true`)",
                    dir.display()
                )
            })?
        }
    };
    let records =
        timing::read_records(&file).with_context(|| format!("reading {}", file.display()))?;
    if records.is_empty() {
        bail!("{} holds no records", file.display());
    }
    println!("{}\n", file.display());
    print!("{}", timing::render_table(&records));
    Ok(ExitCode::SUCCESS)
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

struct Series(Vec<f64>);

impl Series {
    fn line(&mut self, name: &str) {
        self.0.sort_by(|a, b| a.total_cmp(b));
        let pick = |p: f64| {
            let rank = ((p / 100.0) * self.0.len() as f64).ceil().max(1.0) as usize;
            self.0[rank.min(self.0.len()) - 1]
        };
        println!(
            "{name:<28}{:>4} {:>9.1} {:>9.1} {:>9.1}",
            self.0.len(),
            pick(50.0),
            pick(95.0),
            self.0.last().copied().unwrap_or(0.0)
        );
    }
}

/// Measure capture, downscale and encode (and the controls list when available) `iterations`
/// times. Nothing is clicked or typed. With `roundtrip`, also send **one real screenshot** to the
/// configured model and time the answer.
pub async fn bench(
    common: &CommonOpts,
    m: &ModelOpts,
    iterations: usize,
    roundtrip: bool,
) -> Result<ExitCode> {
    let cfg = load_config(common, m)?;
    let platform = build_platform(common.platform)?;
    let ex = Executor::new(
        platform.clone(),
        Arc::new(ghostwright_core::overlay::NullOverlay),
        SafetyPolicy::new(cfg.safety.clone()),
    );
    let n = iterations.clamp(1, 1000);
    println!(
        "platform {} · {n} iterations (nothing is clicked or typed)\n",
        platform.name()
    );
    println!(
        "{:<28}{:>4} {:>9} {:>9} {:>9}",
        "step (ms)", "n", "median", "p95", "max"
    );

    let (mut capture, mut scale, mut encode, mut total, mut controls) = (
        Series(vec![]),
        Series(vec![]),
        Series(vec![]),
        Series(vec![]),
        Series(vec![]),
    );
    let mut last_jpeg = None;
    for _ in 0..n {
        let t0 = Instant::now();
        let frame = ex.capture(None).map_err(|e| anyhow!("{e}"))?;
        let t1 = Instant::now();
        let shown = frame.downscale(cfg.agent.max_image_side);
        let t2 = Instant::now();
        let jpeg = shown
            .to_jpeg(cfg.agent.jpeg_quality)
            .map_err(|e| anyhow!("{e}"))?;
        let t3 = Instant::now();
        capture.0.push(ms(t1 - t0));
        scale.0.push(ms(t2 - t1));
        encode.0.push(ms(t3 - t2));
        total.0.push(ms(t3 - t0));
        last_jpeg = Some(jpeg);
        if ex.platform().a11y_available() {
            let c0 = Instant::now();
            if ex.a11y_refresh(cfg.agent.a11y_max_controls).is_ok() {
                controls.0.push(ms(c0.elapsed()));
            }
        }
    }
    capture.line("capture + redact");
    scale.line("downscale");
    encode.line("jpeg encode");
    total.line("observe (all three)");
    if controls.0.is_empty() {
        println!(
            "{:<28}    (accessibility controls not available)",
            "controls list"
        );
    } else {
        controls.line("controls list");
    }

    if !roundtrip {
        println!("\nAdd --roundtrip to also time one real model request (it sends one screenshot of your screen to the configured provider).");
        return Ok(ExitCode::SUCCESS);
    }
    if cfg.provider.kind == ProviderKind::Mock {
        println!("\nround trip: skipped (the mock provider has no network)");
        return Ok(ExitCode::SUCCESS);
    }
    model_roundtrip(&cfg, m, last_jpeg.expect("at least one iteration")).await
}

async fn model_roundtrip(
    cfg: &Config,
    m: &ModelOpts,
    image: ghostwright_core::EncodedImage,
) -> Result<ExitCode> {
    let provider = build_model(cfg, m)?;
    println!(
        "\nround trip to {} / {} (one screenshot, {} KB)",
        provider.name(),
        provider.model(),
        image.data.len() * 3 / 4 / 1024
    );
    let req = ModelRequest {
        system: Some("Reply with the single word: ok".into()),
        messages: vec![Message {
            role: Role::User,
            content: vec![
                ContentBlock::text("Is anything on this screen?"),
                ContentBlock::Image { image },
            ],
        }],
        tools: vec![],
        max_tokens: 16,
        temperature: None,
    };
    let start = Instant::now();
    let mut stream = provider.stream(req).await.map_err(|e| anyhow!("{e}"))?;
    let opened = start.elapsed();
    let mut first = None;
    while let Some(chunk) = stream.next().await {
        if let ModelChunk::TextDelta(_) = chunk.map_err(|e| anyhow!("{e}"))? {
            first.get_or_insert(start.elapsed());
        }
    }
    println!("  transport (stream open)  {:>8.0} ms", ms(opened));
    if let Some(f) = first {
        println!("  first text               {:>8.0} ms", ms(f));
    }
    println!("  complete                 {:>8.0} ms", ms(start.elapsed()));
    Ok(ExitCode::SUCCESS)
}

fn rss_mb() -> Option<f64> {
    let t = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = t
        .lines()
        .find(|l| l.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some(kb / 1024.0)
}

/// `ghostwright bench --stt [WAV]`: how long does the configured speech-to-text take on this
/// machine? Uses whatever `build_stt` would pick (the built-in engine, a local server or the
/// cloud). Without a recording it times 3 s of tone, which says something about speed but nothing
/// about accuracy. Nothing leaves the machine unless the configured transcriber is a remote one.
pub async fn speech(
    common: &CommonOpts,
    wav: Option<PathBuf>,
    iterations: usize,
) -> Result<ExitCode> {
    use ghostwright_core::audio::Pcm;
    let cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    let stt = ghostwright_voice::build_stt(&cfg.voice).map_err(|e| anyhow!("{e}"))?;
    let (pcm, what) = match &wav {
        Some(p) => {
            let bytes = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            let pcm = Pcm::from_wav(&bytes).map_err(|e| anyhow!("{e}"))?;
            (pcm.resample(16_000), p.display().to_string())
        }
        None => (
            Pcm::new(
                16_000,
                (0..48_000)
                    .map(|i| (4000.0 * (i as f64 * 0.12).sin()) as i16)
                    .collect(),
            ),
            "3 s of tone (pass a .wav to time real speech)".to_string(),
        ),
    };
    let secs = pcm.samples.len() as f64 / 16_000.0;
    let n = iterations.clamp(1, 200);
    println!(
        "speech-to-text: {} ({})\naudio: {what}, {secs:.1} s\n",
        stt.name(),
        cfg.voice.model()
    );
    if matches!(stt.name(), "openai-stt" | "gemini-stt") {
        println!("(this transcriber is a remote service: the audio is sent to it)\n");
    }
    let t = Instant::now();
    let first = stt.transcribe(&pcm).await.map_err(|e| anyhow!("{e}"))?;
    println!(
        "first request (includes loading the model)  {:>8.0} ms",
        ms(t.elapsed())
    );
    if let Some(r) = rss_mb() {
        println!("process memory after loading                {r:>8.0} MB");
    }
    println!("heard: {first:?}\n");
    println!(
        "{:<28}{:>4} {:>9} {:>9} {:>9}",
        "step (ms)", "n", "median", "p95", "max"
    );
    let mut rows = vec![];
    for pct in [25usize, 50, 75, 100] {
        let part = Pcm::new(
            16_000,
            pcm.samples[..pcm.samples.len() * pct / 100].to_vec(),
        );
        let mut times = Series(vec![]);
        for _ in 0..n {
            let t = Instant::now();
            stt.transcribe(&part).await.map_err(|e| anyhow!("{e}"))?;
            times.0.push(ms(t.elapsed()));
        }
        let mut sorted = times.0.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        rows.push((pct, sorted[sorted.len() / 2]));
        times.line(&format!(
            "transcribe first {pct}% ({:.1} s)",
            secs * pct as f64 / 100.0
        ));
    }
    let (_, full) = rows[rows.len() - 1];
    println!(
        "\nmedian for the whole clip is {:.2}x real time (below 1.0 is faster than speaking).",
        full / 1000.0 / secs
    );
    println!("Partials re-transcribe the growing utterance, so a partial costs about the row for its length.");
    Ok(ExitCode::SUCCESS)
}
