//! Latency accounting: where the time goes between "the screen" and "the screen reacted".
//!
//! Every action carries up to six clocks, in milliseconds:
//!
//! | clock | what it measures |
//! |---|---|
//! | `observe` | capturing, redacting and encoding the screenshot the model is looking at |
//! | `transport` | sending the request until the model's stream is open (connect + headers) |
//! | `inference` | stream open until this action's tool call was complete |
//! | `dispatch` | the executor running the action (pacing, mouse travel, the input itself) |
//! | `app_response` | waiting for the screen to stop changing after the batch of actions |
//! | `feedback` | producing the new screenshot (and controls list) for the model |
//!
//! `app_response` and `feedback` belong to a whole batch of actions, so they are recorded on every
//! action of that batch. Records go to a local JSONL file, opt-in (`agent.latency_log`), and hold
//! only the kind of action and the times: no screenshots, no typed text, no coordinates.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_response_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_ms: Option<u64>,
}

/// The names of the clocks, in table order.
pub const CLOCKS: [&str; 6] = [
    "observe",
    "transport",
    "inference",
    "dispatch",
    "app_response",
    "feedback",
];

impl Timings {
    fn values(&self) -> [Option<u64>; 6] {
        [
            self.observe_ms,
            self.transport_ms,
            self.inference_ms,
            self.dispatch_ms,
            self.app_response_ms,
            self.feedback_ms,
        ]
    }

    /// Sum of the clocks that were measured.
    pub fn total_ms(&self) -> u64 {
        self.values().iter().flatten().sum()
    }
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencyRecord {
    pub session: String,
    /// Milliseconds since the Unix epoch when the record was written.
    pub ts_ms: u64,
    /// Model turn the action belongs to (0 = an instant command, which has no model turn).
    pub turn: u32,
    /// Position of the action in the session, from 1.
    pub index: u64,
    /// Kind of action (`click`, `type`, …); never its arguments.
    pub action: String,
    #[serde(flatten)]
    pub timings: Timings,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `$XDG_STATE_HOME/ghosthand/runs` (default `~/.local/state/ghosthand/runs`).
pub fn runs_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("ghosthand").join("runs"))
}

/// Append-only JSONL writer for one session.
pub struct LatencyLog {
    path: PathBuf,
    file: Mutex<std::fs::File>,
}

impl LatencyLog {
    /// Create `<runs dir>/<session>.jsonl` (directory 0700, file 0600 on Unix).
    pub fn create(session: &str) -> std::io::Result<Self> {
        let dir = runs_dir().ok_or_else(|| std::io::Error::other("no state directory"))?;
        Self::create_in(&dir, session)
    }

    pub fn create_in(dir: &Path, session: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{session}.jsonl"));
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            let _ = std::fs::DirBuilder::new().mode(0o700).create(dir);
            opts.mode(0o600);
        }
        Ok(Self {
            file: Mutex::new(opts.open(&path)?),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, rec: &LatencyRecord) {
        let Ok(mut line) = serde_json::to_string(rec) else {
            return;
        };
        line.push('\n');
        if let Err(e) = self.file.lock().unwrap().write_all(line.as_bytes()) {
            tracing::warn!("latency log: {e}");
        }
    }
}

/// Read a log file; lines that do not parse are skipped.
pub fn read_records(path: &Path) -> std::io::Result<Vec<LatencyRecord>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

/// The newest `.jsonl` file in `dir`.
pub fn latest_log(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max()
        .map(|(_, p)| p)
}

/// Nearest-rank percentile of an ascending slice (`p` in 0..=100). Empty input gives 0.
pub fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[rank.min(sorted.len()) - 1]
}

/// Statistics of one clock over many records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub clock: &'static str,
    pub n: usize,
    pub median: u64,
    pub p95: u64,
    pub max: u64,
}

pub fn summarize(records: &[LatencyRecord]) -> Vec<Stat> {
    CLOCKS
        .iter()
        .enumerate()
        .filter_map(|(i, clock)| {
            let mut v: Vec<u64> = records
                .iter()
                .filter_map(|r| r.timings.values()[i])
                .collect();
            if v.is_empty() {
                return None;
            }
            v.sort_unstable();
            Some(Stat {
                clock,
                n: v.len(),
                median: percentile(&v, 50.0),
                p95: percentile(&v, 95.0),
                max: *v.last().unwrap(),
            })
        })
        .collect()
}

fn cell(v: Option<u64>) -> String {
    v.map_or("-".to_string(), |v| v.to_string())
}

/// A readable table of the records, followed by a summary of each clock.
pub fn render_table(records: &[LatencyRecord]) -> String {
    let mut out = format!(
        "{:>4} {:>4} {:<14}{}  {:>6}\n",
        "#",
        "turn",
        "action",
        CLOCKS
            .iter()
            .map(|c| format!("{c:>13}"))
            .collect::<String>(),
        "total"
    );
    for r in records {
        out.push_str(&format!(
            "{:>4} {:>4} {:<14}{}  {:>6}\n",
            r.index,
            r.turn,
            r.action.chars().take(14).collect::<String>(),
            r.timings
                .values()
                .iter()
                .map(|v| format!("{:>13}", cell(*v)))
                .collect::<String>(),
            r.timings.total_ms()
        ));
    }
    out.push_str("\nms        n    median       p95       max\n");
    for s in summarize(records) {
        out.push_str(&format!(
            "{:<13}{:>3} {:>9} {:>9} {:>9}\n",
            s.clock, s.n, s.median, s.p95, s.max
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(index: u64, action: &str, t: Timings) -> LatencyRecord {
        LatencyRecord {
            session: "s".into(),
            ts_ms: 1,
            turn: 1,
            index,
            action: action.into(),
            timings: t,
        }
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&v, 50.0), 50);
        assert_eq!(percentile(&v, 95.0), 95);
        assert_eq!(percentile(&v, 100.0), 100);
        assert_eq!(percentile(&v, 0.0), 1);
        assert_eq!(percentile(&[7], 95.0), 7);
        assert_eq!(percentile(&[], 50.0), 0);
    }

    #[test]
    fn records_round_trip_through_jsonl_and_skip_junk() {
        let dir = std::env::temp_dir().join(format!("gh-lat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = LatencyLog::create_in(&dir, "abc").unwrap();
        let a = rec(
            1,
            "click",
            Timings {
                dispatch_ms: Some(12),
                inference_ms: Some(400),
                ..Default::default()
            },
        );
        log.append(&a);
        log.append(&rec(2, "type", Timings::default()));
        std::fs::OpenOptions::new()
            .append(true)
            .open(log.path())
            .unwrap()
            .write_all(b"this is not json\n")
            .unwrap();
        let got = read_records(log.path()).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], a);
        // Unmeasured clocks are absent from the file, not zero.
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(text.lines().next().unwrap().contains("\"dispatch_ms\":12"));
        assert!(!text.contains("observe_ms"));
        assert_eq!(latest_log(&dir).unwrap(), log.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(log.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_log_never_holds_what_was_typed_or_clicked() {
        // The record type has no field for arguments; this guards against adding one by accident.
        let r = rec(1, "type", Timings::default());
        let json = serde_json::to_value(&r).unwrap();
        let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        for k in keys {
            assert!(
                ["session", "ts_ms", "turn", "index", "action"].contains(&k.as_str()),
                "unexpected field {k}"
            );
        }
    }

    #[test]
    fn summary_and_table() {
        let recs: Vec<_> = (1..=10)
            .map(|i| {
                rec(
                    i,
                    "click",
                    Timings {
                        dispatch_ms: Some(i * 10),
                        app_response_ms: (i % 2 == 0).then_some(100),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let stats = summarize(&recs);
        assert_eq!(
            stats.iter().map(|s| s.clock).collect::<Vec<_>>(),
            ["dispatch", "app_response"]
        );
        let d = &stats[0];
        assert_eq!((d.n, d.median, d.p95, d.max), (10, 50, 100, 100));
        assert_eq!(stats[1].n, 5);
        let t = render_table(&recs);
        assert!(t.contains("dispatch") && t.contains("median"));
        assert!(t.lines().nth(1).unwrap().contains("click"));
        assert_eq!(recs[1].timings.total_ms(), 120);
    }
}
