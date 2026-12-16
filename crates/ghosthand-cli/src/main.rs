//! `ghosthand` — an open-source, local computer-use agent.

mod act;
mod bench;
mod display;
mod setup;

use anyhow::{anyhow, bail, Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use ghosthand_agent::{Agent, Session, StartOptions};
use ghosthand_cli::doctor;
use ghosthand_core::config::{Config, SttKind};
use ghosthand_core::event::SessionState;
use ghosthand_core::executor::Executor;
use ghosthand_core::geometry::Rect;
use ghosthand_core::safety::SafetyPolicy;
use ghosthand_voice::{VoiceController, VoiceEvent};
use setup::*;
use std::io::{BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(name = "ghosthand", version, about = "Open-source computer-use agent: it watches your screen and clicks, types and scrolls for you.", long_about = None)]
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
        #[arg(long, env = "GHOSTHAND_TOKEN")]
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
    },
    /// Stop sessions on a running `ghosthand serve`.
    Stop {
        /// Session id (default: all running sessions)
        id: Option<uuid::Uuid>,
        #[arg(long, env = "GHOSTHAND_URL", default_value = "http://127.0.0.1:7777")]
        url: String,
        #[arg(long, env = "GHOSTHAND_TOKEN")]
        token: String,
    },
    /// Configuration helpers.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Print shell completions.
    Completions { shell: clap_complete::Shell },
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

#[tokio::main]
async fn main() -> ExitCode {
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
        } => bench::bench(&common, &model, iterations, roundtrip).await,
        Cmd::Doctor => Ok(if doctor::run(common.config.as_deref()) {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }),
        Cmd::Stop { id, url, token } => cmd_stop(id, &url, &token).await,
        Cmd::Config { cmd } => cmd_config(&common, cmd),
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "ghosthand",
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
        eprintln!("timings written; show them with `ghosthand replay`");
    }
    Ok(exit_for(result.state))
}

/// The voice-related flags of `ghosthand listen`.
struct ListenFlags {
    early: bool,
    speak: bool,
    stt_local: bool,
    stt_language: Option<String>,
    barge_in: Option<String>,
}

async fn cmd_listen(common: &CommonOpts, m: &ModelOpts, flags: ListenFlags) -> Result<ExitCode> {
    let ListenFlags {
        early,
        speak,
        stt_local,
        stt_language,
        barge_in,
    } = flags;
    let mut cfg = load_config(common, m)?;
    cfg.voice.speak |= speak;
    cfg.voice.local_only |= stt_local;
    if let Some(l) = stt_language {
        cfg.voice.language = Some(l);
    }
    if let Some(b) = barge_in {
        cfg.voice.barge_in = serde_json::from_value(serde_json::Value::String(b.to_lowercase()))
            .map_err(|_| anyhow!("--barge-in must be off, auto or always"))?;
    }
    let platform = build_platform(common.platform)?;
    let provider = build_model(&cfg, m)?;
    let stt = ghosthand_voice::build_stt(&cfg.voice).map_err(|e| anyhow!("{e}"))?;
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
    let agent = Agent::new(platform, provider, cfg.clone())
        .with_overlay(screen.overlay.clone())
        .with_confirmer(confirmer(m.yes));
    let speaker = ghosthand_voice::build_tts(&cfg.voice)
        .map_err(|e| anyhow!("{e}"))?
        .map(|t| {
            Arc::new(
                ghosthand_voice::Speaker::new(t, cfg.voice.tts_max_chars).on_error(|e| {
                    eprintln!("speech error: {e}");
                }),
            )
        });
    let decider = build_decider(&cfg, m);
    let (mut mic, audio) = ghosthand_voice::mic::Mic::start(cfg.voice.mic_command.as_deref())
        .map_err(|e| anyhow!("{e}"))?;
    let handle = tokio::runtime::Handle::current();
    let controller = {
        let current = current.clone();
        let guards = guards.clone();
        let mut c = VoiceController::new(agent, stt, cfg.voice.clone())
            .start_while_speaking(early || cfg.agent.start_while_speaking);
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
    let (etx, mut erx) = mpsc::unbounded_channel();
    if let Some(o) = &screen.x11 {
        o.set_listening(true);
    }
    let bar = screen.overlay.clone();
    let printer = tokio::spawn(async move {
        while let Some(e) = erx.recv().await {
            if let VoiceEvent::Partial(t) | VoiceEvent::Transcript(t) = &e {
                let _ = bar.draw(ghosthand_core::overlay::OverlayItem::Bar { text: t.clone() });
            }
            match e {
                VoiceEvent::SpeechStart => {}
                VoiceEvent::Partial(t) => println!("… {t}"),
                VoiceEvent::Transcript(t) => println!("🎤 {t}"),
                VoiceEvent::Command(c) => println!("(voice command: {c:?})"),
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
    });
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
    let mut cfg = load_config(common, m)?;
    if let Some(b) = bind {
        cfg.server.bind = b;
    }
    let addr: SocketAddr = cfg
        .server
        .bind
        .parse()
        .with_context(|| format!("invalid bind address '{}'", cfg.server.bind))?;
    let explicit_token = token.or_else(|| cfg.server.token.clone());
    if !addr.ip().is_loopback() && explicit_token.is_none() {
        bail!("refusing to listen on {addr} without a fixed token: this API controls your computer. Pass --token (or set GHOSTHAND_TOKEN)");
    }
    let token = explicit_token.unwrap_or_else(ghosthand_server::random_token_string);
    let platform = build_platform(common.platform)?;
    let (provider, warning) = build_model_lenient(&cfg, m);
    if let Some(w) = warning {
        eprintln!("note: {w}\n      direct control, MCP tools and the voice endpoint still work; agent sessions will fail until a model is configured.");
    }
    let screen = build_overlay(&cfg, common.platform);
    let agent = Agent::new(platform, provider.clone(), cfg.clone())
        .with_overlay(screen.overlay.clone())
        .with_confirmer(confirmer(m.yes));
    let hosts = (addr.ip().is_loopback() && addr.port() != 0)
        .then(|| ghosthand_server::loopback_hosts(addr));
    let state = ghosthand_server::AppState::new(
        agent.clone(),
        screen.overlay.clone(),
        provider.name(),
        provider.model(),
        token.clone(),
        hosts,
    );
    if cfg.voice.stt != SttKind::Mock {
        match ghosthand_voice::build_stt(&cfg.voice) {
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
    let mcp = ghosthand_mcp::McpServer::new(agent, screen.overlay.clone());
    let app = ghosthand_server::router(state).merge(ghosthand_mcp::http_router(mcp, token.clone()));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot bind {addr}"))?;
    let local = listener.local_addr()?;
    println!("listening on http://{local}");
    println!("token: {token}");
    println!("openapi: http://{local}/openapi.json   mcp: http://{local}/mcp");
    std::io::stdout().flush().ok();
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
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
    let server = ghosthand_mcp::McpServer::new(agent, screen.overlay.clone());
    ghosthand_mcp::serve_stdio(server).await?;
    Ok(ExitCode::SUCCESS)
}

fn direct_executor(common: &CommonOpts, yes: bool) -> Result<Executor> {
    let cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    let platform = build_platform(common.platform)?;
    Ok(Executor::new(
        platform,
        Arc::new(ghosthand_core::overlay::NullOverlay),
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
    let under_pointer = ghosthand_core::monitors::resolve(
        ghosthand_core::monitors::MonitorChoice::Pointer,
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
            use ghosthand_core::monitors as mon;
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

async fn cmd_stop(id: Option<uuid::Uuid>, url: &str, token: &str) -> Result<ExitCode> {
    let c = ghosthand_sdk::Client::new(url, token);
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
                "# Ghosthand configuration. API keys are read from environment variables\n# (ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY) unless you set `api_key_env`.\n\n{}",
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
