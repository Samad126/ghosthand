//! `ghostwright doctor`: tell the user exactly what will and won't work on this machine.

use ghostwright_core::config::{Config, ProviderKind, SttKind};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

pub struct Check {
    pub level: Level,
    pub name: String,
    pub detail: String,
}

struct Report {
    rows: Vec<(Level, String, String)>,
}

impl Report {
    fn add(&mut self, l: Level, name: &str, detail: impl Into<String>) {
        self.rows.push((l, name.to_string(), detail.into()));
    }
}

/// `host:port` of a (already validated) loopback URL.
fn socket_addr(url: &str) -> Option<std::net::SocketAddr> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if let Ok(a) = authority.parse::<std::net::SocketAddr>() {
        return Some(a);
    }
    let default = if url.starts_with("https") { 443 } else { 80 };
    authority
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| std::net::SocketAddr::new(ip, default))
}

fn env_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty())
}

/// The built-in speech engine: is it compiled in, which models are installed, which one would be
/// used, and (when it can) load it and decode a moment of silence as a self-test.
fn speech_engine_row(r: &mut Report, cfg: &Config) {
    use ghostwright_voice::models;
    let explicit = cfg.voice.stt == SttKind::Local;
    let root = models::model_root(cfg.voice.model_dir.as_deref());
    let have = models::installed(&models::builtin(), &root);
    let compiled = ghostwright_voice::engine_compiled();
    if !explicit && have.is_empty() && !compiled {
        return; // not in use and nothing about it to report
    }
    let name = "speech engine";
    let ids = have
        .iter()
        .map(|m| m.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let bad = if explicit { Level::Fail } else { Level::Warn };
    if !compiled {
        r.add(
            if explicit || !have.is_empty() { bad } else { Level::Ok },
            name,
            format!(
                "this build has no built-in speech engine (rebuild with `--features local-stt`); installed models: {}",
                if ids.is_empty() { "none".into() } else { ids }
            ),
        );
        return;
    }
    let lang = models::normalize_language(cfg.voice.language.as_deref());
    match models::choose(&have, cfg.voice.local_model.as_deref(), lang.as_deref()) {
        Err(e) => r.add(
            if explicit || !have.is_empty() {
                bad
            } else {
                Level::Ok
            },
            name,
            if have.is_empty() && !explicit {
                "built in; no model installed yet (ghostwright speech-model install)".to_string()
            } else {
                e.to_string()
            },
        ),
        Ok(spec) => {
            let dir = spec.dir(&root);
            let loader = ghostwright_voice::local::default_loader().expect("compiled");
            let engine = ghostwright_voice::LocalStt::new(spec.clone(), dir, lang, loader);
            match engine.warm() {
                Ok(t) => r.add(
                    Level::Ok,
                    name,
                    format!(
                        "{} loaded in {} ms and decoded a test clip; installed: {ids}",
                        spec.id,
                        t.as_millis()
                    ),
                ),
                Err(e) => r.add(bad, name, format!("{} could not be loaded: {e}", spec.id)),
            }
        }
    }
}

/// Returns true when nothing failed.
pub fn run(config_path: Option<&Path>) -> bool {
    let rows = checks(config_path);
    let mut failed = false;
    for c in &rows {
        let mark = match c.level {
            Level::Ok => "✓",
            Level::Warn => "!",
            Level::Fail => {
                failed = true;
                "✗"
            }
        };
        println!("{mark} {:<16} {}", c.name, c.detail);
    }
    !failed
}

/// The name of the "desktop backend" row (the Linux one keeps its historical name).
fn backend_row() -> &'static str {
    if cfg!(target_os = "linux") {
        "x11 + XTEST"
    } else {
        "desktop"
    }
}

/// Run every environment check.
pub fn checks(config_path: Option<&Path>) -> Vec<Check> {
    let mut r = Report { rows: vec![] };

    // Session type
    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
        let display = std::env::var("DISPLAY").ok();
        match (&display, std::env::var_os("WAYLAND_DISPLAY").is_some()) {
            (Some(d), false) => r.add(Level::Ok, "display", format!("X11 on {d} (session: {session})")),
            (Some(d), true) => r.add(Level::Warn, "display", format!("Wayland session with XWayland ({d}); only X11/XWayland windows can be controlled reliably")),
            (None, true) => r.add(Level::Fail, "display", "Wayland-only session: DISPLAY is not set. Ghostwright needs X11 or XWayland for now"),
            (None, false) => r.add(Level::Fail, "display", "DISPLAY is not set (no graphical session?)"),
        }
    }

    // Platform
    match ghostwright_platform::default_platform() {
        Ok(p) => {
            let size = p
                .screen_info()
                .map(|s| format!("{}x{}", s.width, s.height))
                .unwrap_or_default();
            r.add(
                Level::Ok,
                backend_row(),
                format!("connected, screen {size}, input injection available"),
            );
            let t = std::time::Instant::now();
            match p.capture(None) {
                Ok(f) => r.add(
                    Level::Ok,
                    "screen capture",
                    format!("{}x{} in {} ms", f.width, f.height, t.elapsed().as_millis()),
                ),
                Err(e) => r.add(Level::Fail, "screen capture", e.to_string()),
            }
            match p.desktops() {
                Ok(d) => r.add(
                    Level::Ok,
                    "workspaces",
                    format!(
                        "{} workspaces, now on number {}: \"switch workspace\", \"workspace 2\" and the window commands work",
                        d.count,
                        d.current + 1
                    ),
                ),
                Err(e) => r.add(
                    Level::Warn,
                    "workspaces",
                    format!("{e}; workspace commands will not work, window and media commands may still"),
                ),
            }
            match p.monitors() {
                Ok(m) if m.len() > 1 => r.add(
                    Level::Ok,
                    "monitors",
                    format!(
                        "{} monitors: {}",
                        m.len(),
                        ghostwright_core::monitors::describe(&m)
                    ),
                ),
                Ok(m) => r.add(
                    Level::Ok,
                    "monitors",
                    format!("1 monitor: {}", ghostwright_core::monitors::describe(&m)),
                ),
                Err(e) => r.add(Level::Warn, "monitors", e.to_string()),
            }
            if cfg!(not(target_os = "linux")) {
                // Other systems report their own accessibility state through the backend.
                if p.a11y_available() {
                    r.add(
                        Level::Ok,
                        "accessibility controls",
                        "available: the model gets a numbered list of the focused app's controls",
                    );
                } else {
                    r.add(
                        Level::Warn,
                        "accessibility controls",
                        "not available on this system yet; screenshots still work",
                    );
                }
            } else if cfg!(feature = "atspi") {
                if p.a11y_available() {
                    r.add(Level::Ok, "accessibility controls", "AT-SPI bus reachable: the model gets a numbered list of the focused app's controls (`ghostwright controls` shows it)");
                } else {
                    r.add(Level::Warn, "accessibility controls", "AT-SPI bus not reachable (is at-spi2-core running? GTK/Qt apps expose controls by default; Chromium and Firefox may need accessibility switched on); screenshots still work");
                }
            } else {
                r.add(
                    Level::Warn,
                    "accessibility controls",
                    "this build has no AT-SPI support (built without the `atspi` feature)",
                );
            }
            match ghostwright_platform::count_launchable_apps() {
                Some(apps) => r.add(
                    if apps > 0 { Level::Ok } else { Level::Warn },
                    "open <app> commands",
                    if apps > 0 {
                        format!("{apps} applications found (\"open firefox\" launches without the model)")
                    } else {
                        "no applications found; \"open <app>\" will be left to the model".to_string()
                    },
                ),
                None => r.add(
                    Level::Warn,
                    "open <app> commands",
                    "not available on this system; \"open <app>\" will be left to the model",
                ),
            }
            match p.list_windows() {
                Ok(w) if !w.is_empty() => {
                    r.add(Level::Ok, "window list", format!("{} windows", w.len()))
                }
                Ok(_) => r.add(
                    Level::Warn,
                    "window list",
                    "no windows reported (on Linux: is an EWMH window manager running?)",
                ),
                Err(e) => r.add(Level::Warn, "window list", e.to_string()),
            }
            match p.clipboard_get() {
                Ok(_) => r.add(Level::Ok, "clipboard", "readable"),
                Err(e) => r.add(Level::Warn, "clipboard", e.to_string()),
            }
        }
        Err(e) => r.add(Level::Fail, backend_row(), e.to_string()),
    }

    // Overlay
    match ghostwright_overlay::X11Overlay::start(None) {
        Ok(o) => {
            r.add(
                Level::Ok,
                "overlay",
                "click-through overlay and Stop button will work",
            );
            o.shutdown();
        }
        Err(e) => r.add(
            Level::Warn,
            "overlay",
            format!("{e} (agent runs without on-screen annotations)"),
        ),
    }

    // Kill switch
    match ghostwright_platform::watch::spawn(|_| {}) {
        Ok(_k) => r.add(
            Level::Ok,
            "kill switch",
            "double-Escape and Ctrl+Space watcher can start",
        ),
        Err(e) => r.add(Level::Warn, "kill switch", e.to_string()),
    }

    // Voice
    match (
        ghostwright_voice::mic::detect_recorder(None),
        ghostwright_voice::mic::native_input_name(),
    ) {
        (Some(c), _) => r.add(Level::Ok, "microphone", format!("recorder: {}", c[0])),
        (None, Some(name)) => r.add(Level::Ok, "microphone", format!("input device: {name}")),
        (None, None) if cfg!(target_os = "linux") => r.add(
            Level::Warn,
            "microphone",
            "no arecord/parecord found (install alsa-utils or pulseaudio-utils for voice mode)",
        ),
        (None, None) => r.add(
            Level::Warn,
            "microphone",
            "no microphone found (check the system sound settings and that Ghostwright may use the microphone)",
        ),
    }

    // Config
    let path = config_path
        .map(Path::to_path_buf)
        .or_else(Config::default_path);
    let cfg = match &path {
        Some(p) if p.exists() => match Config::load(p) {
            Ok(c) => {
                r.add(Level::Ok, "config", format!("{} (valid)", p.display()));
                c
            }
            Err(e) => {
                r.add(Level::Fail, "config", format!("{}: {e}", p.display()));
                Config::default()
            }
        },
        Some(p) => {
            r.add(
                Level::Ok,
                "config",
                format!(
                    "{} not found; using defaults (`ghostwright config init` creates it)",
                    p.display()
                ),
            );
            Config::default()
        }
        None => {
            r.add(
                Level::Warn,
                "config",
                "cannot determine config location (HOME unset)",
            );
            Config::default()
        }
    };

    // Model keys
    let mut any_key = false;
    for kind in [
        ProviderKind::Anthropic,
        ProviderKind::Openai,
        ProviderKind::Gemini,
    ] {
        let env = if kind == cfg.provider.kind {
            cfg.provider
                .api_key_env
                .clone()
                .unwrap_or_else(|| kind.default_key_env().to_string())
        } else {
            kind.default_key_env().to_string()
        };
        let present =
            env_set(&env) || (kind == cfg.provider.kind && cfg.provider.api_key.is_some());
        any_key |= present;
        let active = if kind == cfg.provider.kind {
            " (selected)"
        } else {
            ""
        };
        r.add(
            if present { Level::Ok } else { Level::Warn },
            &format!("model: {kind:?}").to_lowercase(),
            format!(
                "${env} {}{active}",
                if present { "is set" } else { "is not set" }
            ),
        );
    }
    if !any_key && cfg.provider.base_url.is_none() {
        r.add(Level::Warn, "model", "no API key found: agent tasks need one (or `--base-url` for a local server); direct control and MCP still work");
    }
    if cfg.voice.speak {
        let local = ghostwright_voice::tts::detect_speech_command(cfg.voice.tts_command.as_deref());
        let player = ghostwright_voice::tts::detect_player();
        match (local, player) {
            (Some(c), _) => r.add(Level::Ok, "spoken replies", format!("speech command: {}", c[0])),
            (None, _) if ghostwright_voice::tts::builtin_voice().is_some() => r.add(
                Level::Ok,
                "spoken replies",
                format!(
                    "built-in voice: {}",
                    ghostwright_voice::tts::builtin_voice().unwrap_or_default()
                ),
            ),
            (None, Some(p)) => r.add(
                Level::Ok,
                "spoken replies",
                format!("speech endpoint, played with {}", p[0]),
            ),
            _ => r.add(
                Level::Warn,
                "spoken replies",
                "voice.speak is on but no speech command (spd-say, espeak-ng) or audio player (aplay, paplay) was found",
            ),
        }
    }

    if cfg.voice.local_only {
        match (cfg.voice.stt, cfg.voice.base_url.as_deref()) {
            (SttKind::Openai, Some(url)) => {
                match ghostwright_voice::require_loopback(url, "the speech-to-text server") {
                    Err(e) => r.add(Level::Fail, "local-only speech", e.to_string()),
                    Ok(()) => {
                        // A plain TCP connect: is anything listening there?
                        let addr = socket_addr(url);
                        let up = addr.is_some_and(|a| {
                            std::net::TcpStream::connect_timeout(
                                &a,
                                std::time::Duration::from_millis(500),
                            )
                            .is_ok()
                        });
                        r.add(
                        if up { Level::Ok } else { Level::Warn },
                        "local-only speech",
                        if up {
                            format!("{url} answers; audio never leaves this machine (no redirects, no proxy, no key sent)")
                        } else {
                            format!("nothing is listening at {url}: start a local whisper server (see the README)")
                        },
                    )
                    }
                }
            }
            (SttKind::Openai, None) => {
                // No server configured: only the built-in engine can satisfy local-only.
                if ghostwright_voice::build_stt(&cfg.voice).is_err() {
                    r.add(
                        Level::Fail,
                        "local-only speech",
                        "voice.local_only needs voice.base_url (e.g. http://127.0.0.1:8178/v1) or the built-in engine: voice.stt = \"local\" with an installed model (ghostwright speech-model install)",
                    )
                }
            }
            (SttKind::Gemini, _) => r.add(
                Level::Fail,
                "local-only speech",
                "voice.local_only cannot use stt = \"gemini\" (remote)",
            ),
            (SttKind::Mock | SttKind::Local, _) => {}
        }
    }

    speech_engine_row(&mut r, &cfg);

    if let Some(h) = cfg
        .voice
        .hotkey
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        match ghostwright_platform::watch::Chord::parse(h) {
            Err(e) => r.add(Level::Fail, "voice hotkey", format!("voice.hotkey: {e}")),
            Ok(_) => r.add(
                Level::Ok,
                "voice hotkey",
                format!("{h} turns the microphone on and off (in `ghostwright up` and the desktop app); the keys also reach the app in front"),
            ),
        }
    }

    let stt_env = match cfg.voice.stt {
        SttKind::Openai => "OPENAI_API_KEY",
        SttKind::Gemini => "GEMINI_API_KEY",
        SttKind::Mock | SttKind::Local => "",
    };
    if !stt_env.is_empty() {
        let configured = cfg.voice.resolve_api_key().is_some() || cfg.voice.base_url.is_some();
        let implicit = !configured && cfg.voice.stt == SttKind::Openai && cfg.voice.local_fallback;
        // An installed model is preferred over a server (building one loads nothing).
        let engine = implicit
            && ghostwright_voice::build_stt(&cfg.voice).is_ok_and(|s| s.name() == "local-engine");
        let local = (implicit && !engine)
            .then(|| ghostwright_voice::detect_local_stt(&ghostwright_voice::LOCAL_STT_PORTS))
            .flatten();
        if engine {
            r.add(
                Level::Ok,
                "speech-to-text",
                "no key set: the built-in engine (an installed model) is used automatically and audio stays on this machine",
            );
        } else if let Some(url) = local {
            r.add(
                Level::Ok,
                "speech-to-text",
                format!("no key set, but a local Whisper server answers at {url}: it is used automatically and audio stays on this machine"),
            );
        } else {
            r.add(
                if configured { Level::Ok } else { Level::Warn },
                "speech-to-text",
                if configured {
                    format!("{:?} backend: credentials found", cfg.voice.stt).to_lowercase()
                } else {
                    "no key, no installed speech model and no local Whisper server found: voice mode is unavailable (typed tasks work). Set $OPENAI_API_KEY, run `ghostwright speech-model install` (needs a build with --features local-stt), or start whisper-server on 127.0.0.1:8178".to_string()
                },
            );
        }
    }

    r.rows
        .into_iter()
        .map(|(level, name, detail)| Check {
            level,
            name,
            detail,
        })
        .collect()
}
