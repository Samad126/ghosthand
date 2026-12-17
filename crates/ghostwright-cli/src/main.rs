//! `ghostwright` — an open-source, local computer-use agent.

mod act;
mod bench;
mod display;
mod setup;

use anyhow::{anyhow, bail, Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use ghostwright_agent::{Agent, Session, StartOptions};
use ghostwright_cli::{autostart, doctor, instance};
use ghostwright_core::config::{Config, SttKind};
use ghostwright_core::event::SessionState;
use ghostwright_core::executor::Executor;
use ghostwright_core::geometry::Rect;
use ghostwright_core::safety::SafetyPolicy;
use ghostwright_voice::{VoiceController, VoiceEvent};
use setup::*;
use std::io::{BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(name = "ghostwright", version, about = "Open-source computer-use agent: it watches your screen and clicks, types and scrolls for you.", long_about = None)]
struct Cli {
    #[command(flatten)]
    common: CommonOpts,
    /// More logging (-v, -vv)
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a task with the agent. Type while it works to steer it (/stop, /pause, /resume).
    Run {
        #[command(flatten)]
        model: ModelOpts,
        /// What you want done
        #[arg(required = true, trailing_var_arg = true)]
        task: Vec<String>,
    },
    /// Listen to the microphone: speak a task, steer by voice, say "stop".
    Listen {
        #[command(flatten)]
        model: ModelOpts,
        /// Start acting on the first words, before you finish the sentence
        #[arg(long)]
        early: bool,
        /// Speak the agent's answer aloud (same as voice.speak = true)
        #[arg(long)]
        speak: bool,
        /// Keep audio on this machine: speech-to-text must be a server on 127.0.0.1 / [::1]
        /// (voice.base_url); redirects and proxies are refused and no key is sent
        #[arg(long)]
        stt_local: bool,
        /// Language of your speech, an ISO 639-1 code such as es, fr, de (default: detect)
        #[arg(long)]
        stt_language: Option<String>,
        /// Let speaking interrupt spoken replies: off | auto | always (see voice.barge_in)
        #[arg(long)]
        barge_in: Option<String>,
    },
    /// Serve the REST / SSE / WebSocket API (and MCP over HTTP at /mcp).
    Serve {
        #[command(flatten)]
        model: ModelOpts,
        /// Address to bind (non-loopback addresses require --token)
        #[arg(long)]
        bind: Option<String>,
        /// Bearer token (generated and printed if omitted)
        #[arg(long, env = "GHOSTWRIGHT_TOKEN")]
        token: Option<String>,
    },
    /// Run as an MCP server over stdio (for Claude Desktop, IDEs and other agents).
    Mcp {
        #[command(flatten)]
        model: ModelOpts,
    },
    /// Save a screenshot.
    Screenshot {
        /// Output file (.png or .jpg)
        #[arg(short, long, default_value = "screenshot.png")]
        output: std::path::PathBuf,
        /// x,y,width,height (relative to the monitor when --monitor is given)
        #[arg(long)]
        region: Option<String>,
        /// Capture one monitor: a number from 1, primary, pointer or all (default: the whole desktop)
        #[arg(long)]
        monitor: Option<String>,
    },
    /// List the connected monitors.
    Monitors,
    /// Perform one action: `act click 100 200`, `act type hello`, `act key ctrl+c`, or a JSON action.
    Act {
        /// Approve risky actions
        #[arg(long, short = 'y')]
        yes: bool,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        action: Vec<String>,
    },
    /// List windows.
    Windows,
    /// List the focused application's controls as the model would see them (needs AT-SPI).
    Controls,
    /// Check what works on this machine.
    Doctor,
    /// Show the timing table of a latency log (default: the newest run). Turn logging on with
    /// `agent.latency_log = true` or `--latency-log`.
    Replay {
        /// A .jsonl log, or a directory of them
        path: Option<std::path::PathBuf>,
    },
    /// Time capture, downscale and encode on this machine (nothing is clicked or typed).
    Bench {
        #[command(flatten)]
        model: ModelOpts,
        /// How many times to repeat each step
        #[arg(long, short = 'n', default_value_t = 20)]
        iterations: usize,
        /// Also time one real model request (sends one screenshot to the configured provider)
        #[arg(long)]
        roundtrip: bool,
        /// Instead, time speech-to-text on this machine (optionally on a .wav recording)
        #[arg(long, num_args = 0..=1, value_name = "WAV")]
        stt: Option<Option<std::path::PathBuf>>,
    },
    /// Stop sessions on a running instance (`ghostwright up` is found automatically; for a plain
    /// `ghostwright serve` pass --url and --token).
    Stop {
        /// Session id (default: all running sessions)
        id: Option<uuid::Uuid>,
        #[arg(long, env = "GHOSTWRIGHT_URL")]
        url: Option<String>,
        #[arg(long, env = "GHOSTWRIGHT_TOKEN")]
        token: Option<String>,
    },
    /// Start the one long-lived instance: the API and MCP on a private loopback port, the
    /// overlay, and optionally the microphone, ready in the background. A second `up` finds the
    /// first and exits.
    Up {
        #[command(flatten)]
        model: ModelOpts,
        /// Address to bind (default: 127.0.0.1 on a free port; see `ghostwright status`)
        #[arg(long)]
        bind: Option<String>,
        /// Also listen to the microphone, like `ghostwright listen`
        #[arg(long)]
        listen: bool,
        /// With --listen: start acting on the first words of a request
        #[arg(long)]
        early: bool,
        /// With --listen: speak answers aloud
        #[arg(long)]
        speak: bool,
        /// With --listen: keep speech-to-text on this machine (see `listen --stt-local`)
        #[arg(long)]
        stt_local: bool,
        /// With --listen: language of your speech, e.g. es, fr, de
        #[arg(long)]
        stt_language: Option<String>,
        /// With --listen: off | auto | always (see voice.barge_in)
        #[arg(long)]
        barge_in: Option<String>,
        /// Windows: detach from the console window (used by start-at-login)
        #[arg(long, hide = true)]
        no_console: bool,
    },
    /// Update Ghostwright to the newest release (downloads the installer for this system, checks
    /// it, and runs it).
    Update {
        /// Only say whether a newer version exists
        #[arg(long)]
        check: bool,
    },
    /// Show whether `ghostwright up` is running, and where.
    Status {
        /// Also print the bearer token (a secret)
        #[arg(long)]
        show_token: bool,
    },
    /// Stop the running `ghostwright up` instance.
    Down,
    /// Start `ghostwright up` at login (Linux: an XDG autostart entry; macOS: a LaunchAgent;
    /// Windows: a Run registry value).
    Autostart {
        #[command(subcommand)]
        cmd: AutostartCmd,
    },
    /// Configuration helpers.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Speech models for the built-in speech-to-text engine: list, install, remove.
    SpeechModel {
        #[command(subcommand)]
        cmd: SpeechModelCmd,
    },
    /// Print shell completions.
    Completions { shell: clap_complete::Shell },
}

#[derive(Subcommand)]
enum AutostartCmd {
    /// Add the login entry. Extra arguments are passed to `ghostwright up`.
    Enable {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Remove the login entry.
    Disable,
    /// Say whether the login entry exists.
    Status,
}

#[derive(Subcommand)]
enum SpeechModelCmd {
    /// Show the models you can install, their size, languages and whether they are installed.
    List {
        /// Re-hash installed files against their pinned SHA-256
        #[arg(long)]
        verify: bool,
    },
    /// Download models (shows size and licence first; with no ids, asks you to choose).
    Install {
        /// Model ids, e.g. moonshine-tiny-en whisper-small
        ids: Vec<String>,
        /// Do not ask for confirmation (only with explicit ids)
        #[arg(short, long)]
        yes: bool,
    },
    /// Delete installed models.
    Remove { ids: Vec<String> },
    /// Print the directory models are stored in.
    Path,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the config file location.
    Path,
    /// Print the effective configuration (secrets removed).
    Show,
    /// Write a default config file.
    Init {
        #[arg(long)]
        force: bool,
    },
}

fn init_logging(verbose: u8) {
    let level = match verbose {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level));
    // stdout is reserved for results (and for the MCP protocol): logs go to stderr.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .without_time()
        .init();
}

fn main() -> ExitCode {
    ghostwright_core::paths::migrate_legacy_dirs();
    // On macOS the overlay needs the main thread for AppKit, so the program runs on a worker
    // thread there (only when the experimental overlay is switched on; see the overlay crate).
    #[cfg(target_os = "macos")]
    {
        ghostwright_overlay::surface::run_with_main_loop(real_main)
    }
    #[cfg(not(target_os = "macos"))]
    {
        real_main()
    }
}

#[tokio::main]
async fn real_main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match dispatch(cli).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

async fn dispatch(cli: Cli) -> Result<ExitCode> {
    let common = cli.common;
    match cli.command {
        Cmd::Run { model, task } => cmd_run(&common, &model, task.join(" ")).await,
        Cmd::Listen {
            model,
            early,
            speak,
            stt_local,
            stt_language,
            barge_in,
        } => {
            cmd_listen(
                &common,
                &model,
                ListenFlags {
                    early,
                    speak,
                    stt_local,
                    stt_language,
                    barge_in,
                },
            )
            .await
        }
        Cmd::Serve { model, bind, token } => cmd_serve(&common, &model, bind, token).await,
        Cmd::Mcp { model } => cmd_mcp(&common, &model).await,
        Cmd::Screenshot {
            output,
            region,
            monitor,
        } => cmd_screenshot(&common, output, region, monitor),
        Cmd::Monitors => cmd_monitors(&common),
        Cmd::Act { yes, action } => cmd_act(&common, yes, &action),
        Cmd::Windows => cmd_windows(&common),
        Cmd::Controls => cmd_controls(&common),
        Cmd::Replay { path } => bench::replay(path),
        Cmd::Bench {
            model,
            iterations,
            roundtrip,
            stt,
        } => match stt {
            Some(wav) => bench::speech(&common, wav, iterations).await,
            None => bench::bench(&common, &model, iterations, roundtrip).await,
        },
        Cmd::Doctor => Ok(if doctor::run(common.config.as_deref()) {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }),
        Cmd::SpeechModel { cmd } => cmd_speech_model(&common, cmd).await,
        Cmd::Stop { id, url, token } => cmd_stop(id, url, token).await,
        Cmd::Up {
            model,
            bind,
            listen,
            early,
            speak,
            stt_local,
            stt_language,
            barge_in,
            no_console,
        } => {
            if no_console {
                detach_console();
            }
            let flags = ListenFlags {
                early,
                speak,
                stt_local,
                stt_language,
                barge_in,
            };
            cmd_up(&common, &model, bind, listen.then_some(flags)).await
        }
        Cmd::Update { check } => cmd_update(check).await,
        Cmd::Status { show_token } => cmd_status(show_token).await,
        Cmd::Down => cmd_down().await,
        Cmd::Autostart { cmd } => cmd_autostart(cmd),
        Cmd::Config { cmd } => cmd_config(&common, cmd),
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "ghostwright",
                &mut std::io::stdout(),
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn exit_for(state: SessionState) -> ExitCode {
    match state {
        SessionState::Finished => ExitCode::SUCCESS,
        SessionState::Stopped => ExitCode::from(130),
        _ => ExitCode::from(1),
    }
}

/// Print a session's events until it ends.
async fn follow(session: &Session) {
    let (backlog, mut rx) = session.subscribe();
    let mut streaming = false;
    for ev in backlog {
        if display::print_event(&ev, &mut streaming) {
            return;
        }
    }
    loop {
        match rx.recv().await {
            Ok(ev) => {
                if display::print_event(&ev, &mut streaming) {
                    return;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        }
    }
}

async fn cmd_run(common: &CommonOpts, m: &ModelOpts, task: String) -> Result<ExitCode> {
    let cfg = load_config(common, m)?;
    let platform = build_platform(common.platform)?;
    let provider = build_model(&cfg, m)?;
    let screen = build_overlay(&cfg, common.platform);
    let current: Arc<Mutex<Option<Session>>> = Arc::new(Mutex::new(None));
    let guards = {
        let c = current.clone();
        Guards::install(
            screen.x11.as_ref(),
            common.platform == PlatformChoice::Auto,
            Arc::new(move |why| {
                if let Some(s) = c.lock().unwrap().as_ref() {
                    s.stop(why);
                }
            }),
        )
    };
    let agent = Agent::new(platform, provider, cfg.clone())
        .with_overlay(screen.overlay.clone())
        .with_confirmer(confirmer(m.yes));
    let session = agent.start(task, StartOptions::default());
    *current.lock().unwrap() = Some(session.clone());
    guards.set_active(true);

    if std::io::stdin().is_terminal() {
        let s = session.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(|l| l.ok()) {
                let line = line.trim();
                match line {
                    "" => {}
                    "/stop" => s.stop("stopped by user"),
                    "/pause" => s.pause(),
                    "/resume" => s.resume(),
                    text => s.send_message(text),
                }
            }
        });
    }
    let ctrl_c = {
        let s = session.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                s.stop("interrupted (Ctrl+C)");
            }
        })
    };
    follow(&session).await;
    let result = session.wait().await;
    ctrl_c.abort();
    guards.set_active(false);
    if let Some(o) = &screen.x11 {
        o.shutdown();
    }
    if cfg.agent.latency_log {
        eprintln!("timings written; show them with `ghostwright replay`");
    }
    Ok(exit_for(result.state))
}

/// The voice-related flags of `ghostwright listen`.
#[derive(Clone, Default)]
struct ListenFlags {
    early: bool,
    speak: bool,
    stt_local: bool,
    stt_language: Option<String>,
    barge_in: Option<String>,
}

/// Fold the `listen` / `up --listen` voice flags into the configuration.
fn apply_listen_flags(cfg: &mut Config, f: &ListenFlags) -> Result<()> {
    cfg.voice.speak |= f.speak;
    cfg.voice.local_only |= f.stt_local;
    if let Some(l) = &f.stt_language {
        cfg.voice.language = Some(l.clone());
    }
    if let Some(b) = &f.barge_in {
        cfg.voice.barge_in = serde_json::from_value(serde_json::Value::String(b.to_lowercase()))
            .map_err(|_| anyhow!("--barge-in must be off, auto or always"))?;
    }
    Ok(())
}

/// Print what the voice loop hears and shows the live transcript in the top bar.
fn spawn_voice_printer(
    mut erx: mpsc::UnboundedReceiver<VoiceEvent>,
    bar: Arc<dyn ghostwright_core::overlay::Overlay>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(e) = erx.recv().await {
            if let VoiceEvent::Partial(t) | VoiceEvent::Transcript(t) = &e {
                let _ = bar.draw(ghostwright_core::overlay::OverlayItem::Bar { text: t.clone() });
            }
            match e {
                VoiceEvent::SpeechStart => {}
                VoiceEvent::Partial(t) => println!("… {t}"),
                VoiceEvent::Transcript(t) => println!("🎤 {t}"),
                VoiceEvent::Command(c) => println!("(voice command: {c:?})"),
                VoiceEvent::Answered(a) => {
                    println!("(answered: {})", if a { "allowed" } else { "refused" })
                }
                VoiceEvent::SessionStarted { early, .. } => {
                    println!("(started{})", if early { " early" } else { "" })
                }
                VoiceEvent::Steered => println!("(sent to the running task)"),
                VoiceEvent::Ignored(t) => println!("(not for me, ignored: {t})"),
                VoiceEvent::BargeIn => println!("(interrupted the spoken reply)"),
                VoiceEvent::Echo(t) => println!("(ignored my own voice: {t})"),
                VoiceEvent::Error(e) => eprintln!("voice error: {e}"),
            }
        }
    })
}

async fn cmd_speech_model(common: &CommonOpts, cmd: SpeechModelCmd) -> Result<ExitCode> {
    use ghostwright_cli::speech_model as sm;
    let cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    let root = ghostwright_voice::models::model_root(cfg.voice.model_dir.as_deref());
    let manifest = ghostwright_voice::models::builtin();
    let mut out = std::io::stdout();
    match cmd {
        SpeechModelCmd::List { verify } => sm::list(&manifest, &root, verify, &mut out).await?,
        SpeechModelCmd::Install { ids, yes } => {
            let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let stdin = std::io::stdin();
            sm::install(
                &manifest,
                &root,
                &ids,
                yes,
                interactive,
                &mut stdin.lock(),
                &mut out,
            )
            .await?
        }
        SpeechModelCmd::Remove { ids } => sm::remove(&manifest, &root, &ids, &mut out)?,
        SpeechModelCmd::Path => println!("{}", root.display()),
    }
    Ok(ExitCode::SUCCESS)
}

async fn cmd_listen(common: &CommonOpts, m: &ModelOpts, flags: ListenFlags) -> Result<ExitCode> {
    let (early, mut cfg) = (flags.early, load_config(common, m)?);
    apply_listen_flags(&mut cfg, &flags)?;
    let platform = build_platform(common.platform)?;
    let provider = build_model(&cfg, m)?;
    let stt = ghostwright_voice::build_stt(&cfg.voice).map_err(|e| anyhow!("{e}"))?;
    match stt.name() {
        "local-stt" => {
            println!("speech-to-text: using a Whisper server on this machine (audio stays here)")
        }
        "local-engine" => println!("speech-to-text: using the built-in engine (audio stays here)"),
        _ => {}
    }
    let screen = build_overlay(&cfg, common.platform);
    let current: Arc<Mutex<Option<Session>>> = Arc::new(Mutex::new(None));
    let guards = Arc::new({
        let c = current.clone();
        Guards::install(
            screen.x11.as_ref(),
            common.platform == PlatformChoice::Auto,
            Arc::new(move |why| {
                if let Some(s) = c.lock().unwrap().as_ref() {
                    s.stop(why);
                }
            }),
        )
    });
    let (confirm, confirms) = asking_confirmer(&cfg, m.yes, screen.x11.as_ref());
    let agent = Agent::new(platform, provider, cfg.clone())
        .with_overlay(screen.overlay.clone())
        .with_confirmer(confirm);
    let speaker = ghostwright_voice::build_tts(&cfg.voice)
        .map_err(|e| anyhow!("{e}"))?
        .map(|t| {
            Arc::new(
                ghostwright_voice::Speaker::new(t, cfg.voice.tts_max_chars).on_error(|e| {
                    eprintln!("speech error: {e}");
                }),
            )
        });
    let decider = build_decider(&cfg, m);
    let (mut mic, audio) = ghostwright_voice::mic::Mic::start(cfg.voice.mic_command.as_deref())
        .map_err(|e| anyhow!("{e}"))?;
    let handle = tokio::runtime::Handle::current();
    let controller = {
        let current = current.clone();
        let guards = guards.clone();
        let mut c = VoiceController::new(agent, stt, cfg.voice.clone())
            .start_while_speaking(early || cfg.agent.start_while_speaking);
        if let Some(b) = confirms {
            c = c.with_confirms(b);
        }
        if let Some(sp) = speaker {
            c = c.with_speaker(sp);
        }
        if let Some(d) = decider {
            c = c.with_decider(d);
        }
        c.on_session(move |s| {
            *current.lock().unwrap() = Some(s.clone());
            guards.set_active(true);
            let (s, guards) = (s.clone(), guards.clone());
            handle.spawn(async move {
                follow(&s).await;
                guards.set_active(false);
            });
        })
    };
    println!(
        "Listening… speak a task. Say \"stop\" to stop, or press Escape twice. Ctrl+C to quit."
    );
    let (etx, erx) = mpsc::unbounded_channel();
    if let Some(o) = &screen.x11 {
        o.set_listening(true);
    }
    let printer = spawn_voice_printer(erx, screen.overlay.clone());
    tokio::select! {
        _ = controller.run(audio, etx) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    mic.stop();
    printer.abort();
    if let Some(o) = &screen.x11 {
        o.set_listening(false);
    }
    if let Some(s) = current.lock().unwrap().as_ref() {
        s.stop("listen ended");
    }
    if let Some(o) = &screen.x11 {
        o.shutdown();
    }
    Ok(ExitCode::SUCCESS)
}

async fn cmd_serve(
    common: &CommonOpts,
    m: &ModelOpts,
    bind: Option<String>,
    token: Option<String>,
) -> Result<ExitCode> {
    serve_instance(common, m, bind, token, None).await
}

/// What turns a server into the one long-lived `up` instance.
struct UpOpts {
    lock: instance::Lock,
    /// Also listen to the microphone (the same voice loop as `ghostwright listen`).
    listen: Option<ListenFlags>,
}

/// The microphone loop of `up --listen`.
struct VoiceRun {
    mic: ghostwright_voice::mic::Mic,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

fn start_voice(
    agent: &Agent,
    cfg: &Config,
    m: &ModelOpts,
    state: &Arc<ghostwright_server::AppState>,
    overlay: Arc<dyn ghostwright_core::overlay::Overlay>,
    flags: &ListenFlags,
    confirms: Option<Arc<ghostwright_core::confirm::ConfirmBroker>>,
) -> Result<VoiceRun> {
    let stt = ghostwright_voice::build_stt(&cfg.voice).map_err(|e| anyhow!("{e}"))?;
    let speaker = ghostwright_voice::build_tts(&cfg.voice)
        .map_err(|e| anyhow!("{e}"))?
        .map(|t| {
            Arc::new(
                ghostwright_voice::Speaker::new(t, cfg.voice.tts_max_chars).on_error(|e| {
                    eprintln!("speech error: {e}");
                }),
            )
        });
    let (mic, audio) = ghostwright_voice::mic::Mic::start(cfg.voice.mic_command.as_deref())
        .map_err(|e| anyhow!("{e}"))?;
    let mut c = VoiceController::new(agent.clone(), stt, cfg.voice.clone())
        .start_while_speaking(flags.early || cfg.agent.start_while_speaking);
    if let Some(b) = confirms {
        c = c.with_confirms(b);
    }
    if let Some(sp) = speaker {
        c = c.with_speaker(sp);
    }
    if let Some(d) = build_decider(cfg, m) {
        c = c.with_decider(d);
    }
    // Voice-started tasks are ordinary sessions: listed by the API, stopped by Stop / Escape x2.
    let st = state.clone();
    let c = c.on_session(move |s| st.track_session(s.clone()));
    let (etx, erx) = mpsc::unbounded_channel();
    let printer = spawn_voice_printer(erx, overlay);
    let run = tokio::spawn(async move {
        c.run(audio, etx).await;
    });
    Ok(VoiceRun {
        mic,
        tasks: vec![printer, run],
    })
}

/// Resolves when the process is asked to end: Ctrl+C, or what `ghostwright down` sends (SIGTERM,
/// or a request file on Windows).
async fn shutdown_signal(up: bool) {
    // Windows has no SIGTERM: `ghostwright down` leaves a request file, which `up` polls for.
    #[cfg(not(unix))]
    if up {
        let dir = instance::default_dir();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                while !instance::take_shutdown_request(&dir) {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                }
            } => {}
        }
        return;
    }
    let _ = up;
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve_instance(
    common: &CommonOpts,
    m: &ModelOpts,
    bind: Option<String>,
    token: Option<String>,
    up: Option<UpOpts>,
) -> Result<ExitCode> {
    let mut cfg = load_config(common, m)?;
    if let Some(l) = up.as_ref().and_then(|u| u.listen.as_ref()) {
        apply_listen_flags(&mut cfg, l)?;
    }
    if let Some(b) = bind {
        cfg.server.bind = b;
    }
    let addr: SocketAddr = cfg
        .server
        .bind
        .parse()
        .with_context(|| format!("invalid bind address '{}'", cfg.server.bind))?;
    // The voice hotkey only applies to `up`; a bad combination is an error now, not a silent miss.
    let hotkey = match (&up, cfg.voice.hotkey.as_deref().map(str::trim)) {
        (Some(_), Some(h)) if !h.is_empty() => Some(
            ghostwright_platform::watch::Chord::parse(h)
                .map_err(|e| anyhow!("voice.hotkey: {e}"))?,
        ),
        _ => None,
    };
    let explicit_token = token.or_else(|| cfg.server.token.clone());
    if !addr.ip().is_loopback() && explicit_token.is_none() {
        bail!("refusing to listen on {addr} without a fixed token: this API controls your computer. Pass --token (or set GHOSTWRIGHT_TOKEN)");
    }
    let token = explicit_token.unwrap_or_else(ghostwright_server::random_token_string);
    // Bind first, so the Host allow-list (DNS-rebinding guard) is built from the real address,
    // including when the port was left to the system.
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot bind {addr}"))?;
    let local = listener.local_addr()?;
    let platform = build_platform(common.platform)?;
    let (provider, warning) = build_model_lenient(&cfg, m);
    if let Some(w) = warning {
        eprintln!("note: {w}\n      direct control, MCP tools and the voice endpoint still work; agent sessions will fail until a model is configured.");
    }
    let screen = build_overlay(&cfg, common.platform);
    // Someone must be able to answer a question: the bar's buttons or the microphone. With neither
    // (a bare `serve`), keep the old behaviour: ask on the terminal, or refuse.
    let can_answer = screen.x11.is_some() || up.as_ref().is_some_and(|u| u.listen.is_some());
    let (confirm, confirms) = if can_answer {
        asking_confirmer(&cfg, m.yes, screen.x11.as_ref())
    } else {
        (confirmer(m.yes), None)
    };
    let agent = Agent::new(platform, provider.clone(), cfg.clone())
        .with_overlay(screen.overlay.clone())
        .with_confirmer(confirm);
    let hosts = addr
        .ip()
        .is_loopback()
        .then(|| ghostwright_server::loopback_hosts(local));
    let state = ghostwright_server::AppState::new(
        agent.clone(),
        screen.overlay.clone(),
        provider.name(),
        provider.model(),
        token.clone(),
        hosts,
    );
    if cfg.voice.stt != SttKind::Mock {
        match ghostwright_voice::build_stt(&cfg.voice) {
            Ok(stt) => state.set_stt(stt),
            Err(e) => tracing::info!("voice endpoint disabled: {e}"),
        }
    }
    let guards = {
        let st = state.clone();
        Guards::install(
            screen.x11.as_ref(),
            common.platform == PlatformChoice::Auto,
            Arc::new(move |why| st.stop_all(why)),
        )
    };
    // Stop button + frame follow whether any session is running.
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut was = false;
            loop {
                let now = st.active_sessions() > 0;
                if now != was {
                    guards.set_active(now);
                    was = now;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        });
    }
    // The microphone loop. `--listen` starts it now; the voice hotkey (voice.hotkey) turns it on
    // and off later, from any application.
    let voice: Arc<Mutex<Option<VoiceRun>>> = Arc::new(Mutex::new(None));
    let flags = up
        .as_ref()
        .and_then(|u| u.listen.clone())
        .unwrap_or_default();
    if up.as_ref().is_some_and(|u| u.listen.is_some()) {
        *voice.lock().unwrap() = Some(start_voice(
            &agent,
            &cfg,
            m,
            &state,
            screen.overlay.clone(),
            &flags,
            confirms.clone(),
        )?);
        if let Some(o) = &screen.x11 {
            o.set_listening(true);
        }
    }
    let hotkey_watch = match (&up, hotkey) {
        (Some(_), Some(chord)) => {
            let (agent, cfg, m, state, flags, confirms) = (
                agent.clone(),
                cfg.clone(),
                m.clone(),
                state.clone(),
                flags.clone(),
                confirms.clone(),
            );
            let (overlay, x11, voice) = (screen.overlay.clone(), screen.x11.clone(), voice.clone());
            let handle = tokio::runtime::Handle::current();
            let watch = ghostwright_platform::watch::spawn_hotkey(None, chord, move || {
                let mut slot = voice.lock().unwrap();
                if let Some(mut v) = slot.take() {
                    v.mic.stop();
                    for t in v.tasks {
                        t.abort();
                    }
                    if let Some(o) = &x11 {
                        o.set_listening(false);
                    }
                    println!("voice hotkey: microphone off");
                    return;
                }
                let _in_runtime = handle.enter();
                match start_voice(
                    &agent,
                    &cfg,
                    &m,
                    &state,
                    overlay.clone(),
                    &flags,
                    confirms.clone(),
                ) {
                    Ok(v) => {
                        *slot = Some(v);
                        if let Some(o) = &x11 {
                            o.set_listening(true);
                        }
                        println!("voice hotkey: microphone on");
                    }
                    Err(e) => eprintln!("voice hotkey: cannot start listening: {e}"),
                }
            })
            .map_err(|e| anyhow!("voice.hotkey: {e}"))?;
            Some(watch)
        }
        _ => None,
    };
    let mcp = ghostwright_mcp::McpServer::new(agent, screen.overlay.clone());
    let app =
        ghostwright_server::router(state).merge(ghostwright_mcp::http_router(mcp, token.clone()));
    if let Some(up) = &up {
        // Publish before announcing: anything that reacts to the "listening" line below (a
        // script, `ghostwright status`) must already be able to find this instance.
        up.lock
            .publish(&instance::InstanceState {
                pid: std::process::id(),
                url: format!("http://{local}"),
                token: token.clone(),
                started_ms: ghostwright_core::timing::now_ms(),
            })
            .context("cannot publish the instance state")?;
    }
    println!("listening on http://{local}");
    println!("token: {token}");
    println!("openapi: http://{local}/openapi.json   mcp: http://{local}/mcp");
    if up.is_some() && voice.lock().unwrap().is_some() {
        println!("listening to the microphone: speak a task, say \"stop\" to stop");
    }
    if let Some(h) = cfg
        .voice
        .hotkey
        .as_deref()
        .filter(|_| hotkey_watch.is_some())
    {
        println!("voice hotkey: {h} turns the microphone on and off");
    }
    std::io::stdout().flush().ok();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(up.is_some()))
        .await?;
    drop(hotkey_watch);
    if let Some(mut v) = voice.lock().unwrap().take() {
        v.mic.stop();
        for t in v.tasks {
            t.abort();
        }
    }
    if let Some(o) = &screen.x11 {
        o.shutdown();
    }
    drop(up); // releases the lock and removes the state file
    Ok(ExitCode::SUCCESS)
}

async fn cmd_mcp(common: &CommonOpts, m: &ModelOpts) -> Result<ExitCode> {
    let cfg = load_config(common, m)?;
    let platform = build_platform(common.platform)?;
    let (provider, warning) = build_model_lenient(&cfg, m);
    if let Some(w) = warning {
        tracing::warn!("{w}; run_task is unavailable but the direct tools work");
    }
    let screen = build_overlay(&cfg, common.platform);
    let st_x11 = screen.x11.clone();
    let agent = Agent::new(platform, provider, cfg).with_overlay(screen.overlay.clone());
    let _guards = Guards::install(
        st_x11.as_ref(),
        common.platform == PlatformChoice::Auto,
        Arc::new(|_| {}),
    );
    let server = ghostwright_mcp::McpServer::new(agent, screen.overlay.clone());
    ghostwright_mcp::serve_stdio(server).await?;
    Ok(ExitCode::SUCCESS)
}

fn direct_executor(common: &CommonOpts, yes: bool) -> Result<Executor> {
    let cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    let platform = build_platform(common.platform)?;
    Ok(Executor::new(
        platform,
        Arc::new(ghostwright_core::overlay::NullOverlay),
        SafetyPolicy::new(cfg.safety.clone()),
    )
    .with_speed(cfg.agent.speed, cfg.agent.mouse_speed)
    .with_mode(cfg.agent.mode)
    .with_confirmer(confirmer(yes)))
}

fn cmd_monitors(common: &CommonOpts) -> Result<ExitCode> {
    let platform = build_platform(common.platform)?;
    let mons = platform.monitors().map_err(|e| anyhow!("{e}"))?;
    let pointer = platform.cursor_position().ok();
    let under_pointer = ghostwright_core::monitors::resolve(
        ghostwright_core::monitors::MonitorChoice::Pointer,
        &mons,
        pointer,
    );
    for m in &mons {
        println!(
            "{}  {:<14} {:>5}x{:<5} at {},{}{}{}",
            m.index + 1,
            m.name,
            m.rect.width,
            m.rect.height,
            m.rect.x,
            m.rect.y,
            if m.primary { "  primary" } else { "" },
            if Some(m.index) == under_pointer {
                "  (pointer is here)"
            } else {
                ""
            }
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_screenshot(
    common: &CommonOpts,
    output: std::path::PathBuf,
    region: Option<String>,
    monitor: Option<String>,
) -> Result<ExitCode> {
    let ex = direct_executor(common, false)?;
    let region = region
        .map(|r| -> Result<Rect> {
            let p: Vec<i64> = r
                .split(',')
                .map(|v| v.trim().parse())
                .collect::<std::result::Result<_, _>>()
                .context("region must be x,y,width,height")?;
            if p.len() != 4 || p[2] <= 0 || p[3] <= 0 {
                bail!("region must be x,y,width,height with positive size");
            }
            Ok(Rect::new(
                p[0] as i32,
                p[1] as i32,
                p[2] as u32,
                p[3] as u32,
            ))
        })
        .transpose()?;
    // --monitor: capture that monitor; a --region is then relative to it.
    let region = match monitor {
        None => region,
        Some(m) => {
            use ghostwright_core::monitors as mon;
            let choice: mon::MonitorChoice = m.parse().map_err(|e: String| anyhow!(e))?;
            let mons = ex.platform().monitors().map_err(|e| anyhow!("{e}"))?;
            if let mon::MonitorChoice::Index(i) = choice {
                if !mons.iter().any(|x| x.index == i) {
                    bail!(
                        "there is no monitor {}; monitors: {}",
                        i + 1,
                        mon::describe(&mons)
                    );
                }
            }
            let pointer = ex.platform().cursor_position().ok();
            let rect = match mon::resolve(choice, &mons, pointer) {
                Some(i) => mons
                    .iter()
                    .find(|x| x.index == i)
                    .map(|x| x.rect)
                    .unwrap_or_default(),
                None => mon::bounding(&mons),
            };
            Some(match region {
                Some(r) => Rect::new(rect.x + r.x, rect.y + r.y, r.width, r.height),
                None => rect,
            })
        }
    };
    let frame = ex.capture(region).map_err(|e| anyhow!("{e}"))?;
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let img = if matches!(ext.as_str(), "jpg" | "jpeg") {
        frame.to_jpeg(90)
    } else {
        frame.to_png()
    }
    .map_err(|e| anyhow!("{e}"))?;
    std::fs::write(&output, img.bytes().map_err(|e| anyhow!("{e}"))?)
        .with_context(|| format!("writing {}", output.display()))?;
    println!("{} ({}x{})", output.display(), frame.width, frame.height);
    Ok(ExitCode::SUCCESS)
}

fn cmd_act(common: &CommonOpts, yes: bool, args: &[String]) -> Result<ExitCode> {
    let action = act::parse(args)?;
    let ex = direct_executor(common, yes)?;
    let outcome = ex.execute(&action).map_err(|e| anyhow!("{e}"))?;
    if let Some(d) = &outcome.data {
        println!("{}", serde_json::to_string_pretty(d)?);
    } else if let Some(m) = &outcome.message {
        println!("{m}");
    } else {
        println!("ok");
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_controls(common: &CommonOpts) -> Result<ExitCode> {
    let ex = direct_executor(common, false)?;
    let cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    if !ex.platform().a11y_available() {
        eprintln!("accessibility controls are not available here (needs the AT-SPI bus, and a build with the `atspi` feature)");
        return Ok(ExitCode::from(1));
    }
    let nodes = ex
        .a11y_refresh(cfg.agent.a11y_max_controls)
        .map_err(|e| anyhow!("{e}"))?;
    if nodes.is_empty() {
        println!("no controls found in the focused application");
    }
    for (i, n) in nodes.iter().enumerate() {
        let c = n.center();
        println!(
            "#{:<3} {:<14} {:<40} at {},{}{}",
            i + 1,
            n.role,
            n.name.chars().take(40).collect::<String>(),
            c.x,
            c.y,
            if n.editable { "  [editable]" } else { "" }
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_windows(common: &CommonOpts) -> Result<ExitCode> {
    let platform = build_platform(common.platform)?;
    for w in platform.list_windows().map_err(|e| anyhow!("{e}"))? {
        println!(
            "{}{:<10} {:>5}x{:<5} +{},{}  {}  [{}]",
            if w.active { "*" } else { " " },
            w.id,
            w.rect.width,
            w.rect.height,
            w.rect.x,
            w.rect.y,
            w.title,
            w.class
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Start the long-lived instance, or say that one is already running.
async fn cmd_up(
    common: &CommonOpts,
    m: &ModelOpts,
    bind: Option<String>,
    listen: Option<ListenFlags>,
) -> Result<ExitCode> {
    let dir = instance::default_dir();
    match instance::acquire(&dir)
        .with_context(|| format!("instance directory {}", dir.display()))?
    {
        instance::Acquired::Running(s) => {
            println!(
                "ghostwright is already running (pid {}) at {}",
                s.pid, s.url
            );
            // Let the user see it: ask the running instance to flash its top bar.
            let c = ghostwright_sdk::Client::new(&s.url, &s.token);
            let bar = ghostwright_core::overlay::OverlayItem::Bar {
                text: "ghostwright is already running".into(),
            };
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), c.draw_overlay(bar)).await;
            Ok(ExitCode::SUCCESS)
        }
        instance::Acquired::Ours(lock) => {
            let bind = bind.or_else(|| Some("127.0.0.1:0".to_string()));
            serve_instance(common, m, bind, None, Some(UpOpts { lock, listen })).await
        }
    }
}

async fn cmd_status(show_token: bool) -> Result<ExitCode> {
    let Some(s) = instance::discover(&instance::default_dir()) else {
        println!("ghostwright is not running (start it with `ghostwright up`)");
        return Ok(ExitCode::from(1));
    };
    let c = ghostwright_sdk::Client::new(&s.url, &s.token);
    let running = match tokio::time::timeout(std::time::Duration::from_secs(2), c.sessions()).await
    {
        Ok(Ok(v)) => Some(v.iter().filter(|x| !x.state.is_terminal()).count()),
        _ => None,
    };
    let up_for = ghostwright_core::timing::now_ms().saturating_sub(s.started_ms) / 1000;
    println!("ghostwright is running");
    println!("  pid      {}", s.pid);
    println!("  api      {}", s.url);
    println!(
        "  uptime   {}h {:02}m {:02}s",
        up_for / 3600,
        up_for / 60 % 60,
        up_for % 60
    );
    match running {
        Some(n) => println!("  tasks    {n} running"),
        None => println!("  tasks    (the instance did not answer)"),
    }
    if show_token {
        println!("  token    {}", s.token);
    }
    Ok(ExitCode::SUCCESS)
}

/// Windows: let go of the console so no window stays open when started at login.
fn detach_console() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::System::Console::FreeConsole();
    }
}

async fn cmd_update(check_only: bool) -> Result<ExitCode> {
    use ghostwright_cli::update::{self, Installed, Product};
    let current = update::current_version();
    let Some(found) = update::check(Product::Cli).await? else {
        println!("ghostwright {current} is the newest version");
        return Ok(ExitCode::SUCCESS);
    };
    println!(
        "ghostwright {} is available (you have {current})",
        found.version
    );
    if check_only {
        return Ok(ExitCode::SUCCESS);
    }
    println!("downloading {} ...", found.asset.name);
    let file = update::download(&found).await?;
    println!("checked against SHA256SUMS; starting the installer");
    match update::install(Product::Cli, &file)? {
        Installed::ExitNow => {
            println!("the installer is running; this program now exits so it can replace files")
        }
        Installed::Manual(note) => println!("{note}"),
    }
    Ok(ExitCode::SUCCESS)
}

async fn cmd_down() -> Result<ExitCode> {
    let dir = instance::default_dir();
    let Some(s) = instance::discover(&dir) else {
        println!("ghostwright is not running");
        return Ok(ExitCode::SUCCESS);
    };
    // The instance stops its tasks, closes the overlay and removes its state: on Unix it handles
    // SIGTERM; where there are no signals (Windows) it watches for a request file.
    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .args(["-TERM", &s.pid.to_string()])
            .status()
            .context("cannot run `kill`")?;
        if !status.success() {
            bail!("could not signal process {}", s.pid);
        }
    }
    #[cfg(not(unix))]
    instance::request_shutdown(&dir).context("cannot ask the instance to stop")?;
    for _ in 0..100 {
        if instance::discover(&dir).is_none() {
            println!("ghostwright stopped");
            return Ok(ExitCode::SUCCESS);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    bail!("process {} did not stop within 5 seconds", s.pid)
}

fn cmd_autostart(cmd: AutostartCmd) -> Result<ExitCode> {
    match cmd {
        AutostartCmd::Enable { args } => {
            let exe = std::env::current_exe().context("cannot find this executable")?;
            let at = autostart::enable_here(&exe, &args).context("cannot enable start at login")?;
            println!("ghostwright will start at login: {at}");
        }
        AutostartCmd::Disable => {
            let at = autostart::location().unwrap_or_default();
            if autostart::disable_here().context("cannot disable start at login")? {
                println!("removed {at}");
            } else {
                println!("it was not enabled");
            }
        }
        AutostartCmd::Status => {
            let on = autostart::is_enabled();
            println!("start at login: {}", if on { "on" } else { "off" });
            return Ok(ExitCode::from(if on { 0 } else { 1 }));
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn cmd_stop(
    id: Option<uuid::Uuid>,
    url: Option<String>,
    token: Option<String>,
) -> Result<ExitCode> {
    let (url, token) = match (url, token) {
        (Some(u), Some(t)) => (u, t),
        (None, None) => match instance::discover(&instance::default_dir()) {
            Some(s) => (s.url, s.token),
            None => bail!("no ghostwright instance is running; start one with `ghostwright up`, or pass --url and --token for a `serve`"),
        },
        _ => bail!("pass both --url and --token, or neither to find `ghostwright up`"),
    };
    let c = ghostwright_sdk::Client::new(&url, &token);
    let targets: Vec<uuid::Uuid> = match id {
        Some(id) => vec![id],
        None => c
            .sessions()
            .await?
            .into_iter()
            .filter(|s| !s.state.is_terminal())
            .map(|s| s.id)
            .collect(),
    };
    if targets.is_empty() {
        println!("no running sessions");
    }
    for t in targets {
        c.stop(t).await?;
        println!("stopping {t}");
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_config(common: &CommonOpts, cmd: ConfigCmd) -> Result<ExitCode> {
    let path = common
        .config
        .clone()
        .or_else(Config::default_path)
        .ok_or_else(|| anyhow!("cannot determine the config location (HOME is not set)"))?;
    match cmd {
        ConfigCmd::Path => println!("{}", path.display()),
        ConfigCmd::Show => {
            let cfg = Config::load_or_default(Some(&path)).map_err(|e| anyhow!("{e}"))?;
            println!("{}", cfg.to_toml().map_err(|e| anyhow!("{e}"))?);
        }
        ConfigCmd::Init { force } => {
            if path.exists() && !force {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    path.display()
                );
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let body = format!(
                "# Ghostwright configuration. API keys are read from environment variables\n# (ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY) unless you set `api_key_env`.\n\n{}",
                Config::default().to_toml().map_err(|e| anyhow!("{e}"))?
            );
            std::fs::write(&path, body)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
            println!("wrote {}", path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}
