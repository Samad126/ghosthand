//! `veilrig speech-model list | install | remove | path`: the explicit, user-driven way models
//! get onto this machine. Input and output are passed in so the flow is testable.

use anyhow::{Result, anyhow, bail};
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use veilrig_voice::models::{self, ModelSpec, Status};

fn status_word(s: Status) -> &'static str {
    match s {
        Status::Installed => "installed",
        Status::Partial => "partial (install again to resume)",
        Status::NotInstalled => "-",
    }
}

fn lang_text(m: &ModelSpec) -> String {
    if m.is_multilingual() {
        "many languages (incl. Azerbaijani)".into()
    } else {
        m.languages.join(", ")
    }
}

/// Print the numbered list of models with size, languages and state.
pub fn print_list(
    manifest: &[ModelSpec],
    root: &Path,
    numbered: bool,
    out: &mut dyn Write,
) -> Result<()> {
    for (i, m) in manifest.iter().enumerate() {
        let n = if numbered {
            format!("{:>2}) ", i + 1)
        } else {
            String::new()
        };
        writeln!(
            out,
            "{n}{:<18} {:>8}  {}  [{}]",
            m.id,
            models::human_bytes(m.total_bytes()),
            lang_text(m),
            status_word(models::status(m, root)),
        )?;
        writeln!(out, "    {} - {} (licence {})", m.title, m.note, m.licence)?;
    }
    Ok(())
}

pub async fn list(
    manifest: &[ModelSpec],
    root: &Path,
    verify: bool,
    out: &mut dyn Write,
) -> Result<()> {
    writeln!(out, "models are stored in {}", root.display())?;
    print_list(manifest, root, false, out)?;
    if verify {
        for m in manifest {
            if models::status(m, root) == Status::Installed {
                match models::verify(m, root).await {
                    Ok(()) => writeln!(
                        out,
                        "verified {}: every file matches its pinned SHA-256",
                        m.id
                    )?,
                    Err(e) => writeln!(out, "FAILED {e}")?,
                }
            }
        }
    }
    if !veilrig_voice::engine_compiled() {
        writeln!(
            out,
            "note: this build has no speech engine, so installed models are not used yet. Build with: cargo build --release --features local-stt"
        )?;
    }
    Ok(())
}

fn ask(input: &mut dyn BufRead, out: &mut dyn Write, prompt: &str) -> Result<String> {
    write!(out, "{prompt}")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(line)
}

/// Install models. With no `ids`, an interactive terminal gets a picker; a script gets an
/// error (it never guesses). Nothing is downloaded before the user has seen the size and licence
/// and said yes (or passed `--yes` with explicit ids).
pub async fn install(
    manifest: &[ModelSpec],
    root: &Path,
    ids: &[String],
    yes: bool,
    interactive: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    let chosen: Vec<ModelSpec> = if ids.is_empty() {
        if !interactive {
            print_list(manifest, root, false, out)?;
            bail!(
                "name the model(s) to install, e.g. `veilrig speech-model install moonshine-tiny-en` (nothing is downloaded without a choice)"
            );
        }
        writeln!(out, "Speech models (stored in {}):\n", root.display())?;
        print_list(manifest, root, true, out)?;
        let answer = ask(
            input,
            out,
            "\nWhich to install? Numbers separated by spaces (e.g. 2 3), `all`, or Enter to cancel: ",
        )?;
        let idx = models::parse_picker(&answer, manifest.len()).map_err(|e| anyhow!("{e}"))?;
        idx.into_iter().map(|i| manifest[i].clone()).collect()
    } else {
        models::select(manifest, ids).map_err(|e| anyhow!("{e}"))?
    };
    if chosen.is_empty() {
        writeln!(out, "nothing selected; nothing downloaded")?;
        return Ok(());
    }
    let (have, todo): (Vec<_>, Vec<_>) = chosen
        .into_iter()
        .partition(|m| models::status(m, root) == Status::Installed);
    for m in &have {
        writeln!(out, "{} is already installed", m.id)?;
    }
    if todo.is_empty() {
        return Ok(());
    }
    writeln!(out, "\nAbout to download:\n{}", models::consent_text(&todo))?;
    // `--yes` is an answer to this question, but only for models that were named on the command line:
    // the picker always asks.
    if !(yes && !ids.is_empty()) {
        if !interactive {
            bail!(
                "this needs your confirmation: run it in a terminal, or pass --yes with the model ids"
            );
        }
        let a = ask(input, out, "Download and install? [y/N] ")?;
        if !matches!(a.trim().to_lowercase().as_str(), "y" | "yes") {
            writeln!(out, "cancelled; nothing downloaded")?;
            return Ok(());
        }
    }
    for m in &todo {
        writeln!(out, "installing {} ...", m.id)?;
        let last = AtomicU64::new(u64::MAX);
        // A live counter on a terminal; in a log or a pipe, one line per finished file.
        let tty = std::io::stderr().is_terminal();
        let progress = move |p: models::Progress| {
            let done = p.done == p.total;
            if tty {
                let step = p.done / 5_000_000;
                if done || last.swap(step, Ordering::Relaxed) != step {
                    eprint!(
                        "\r  {} {}/{} MB   ",
                        p.file,
                        p.done / 1_000_000,
                        p.total / 1_000_000
                    );
                    if done {
                        eprintln!();
                    }
                }
            } else if done {
                eprintln!("  {} ({} MB)", p.file, p.total / 1_000_000);
            }
        };
        models::install(m, root, &progress)
            .await
            .map_err(|e| anyhow!("{e}"))?;
        writeln!(
            out,
            "installed {} (every file matched its pinned SHA-256)",
            m.id
        )?;
    }
    writeln!(
        out,
        "\nUse it: set `voice.stt = \"local\"` (and `voice.language`, e.g. \"az\"), or leave voice unconfigured and it is used when there is no speech key."
    )?;
    if !veilrig_voice::engine_compiled() {
        writeln!(
            out,
            "note: this build has no speech engine yet. Build with: cargo build --release --features local-stt"
        )?;
    }
    Ok(())
}

pub fn remove(
    manifest: &[ModelSpec],
    root: &Path,
    ids: &[String],
    out: &mut dyn Write,
) -> Result<()> {
    if ids.is_empty() {
        bail!("name the model(s) to remove; see `veilrig speech-model list`");
    }
    for m in models::select(manifest, ids).map_err(|e| anyhow!("{e}"))? {
        if models::remove(&m, root).map_err(|e| anyhow!("{e}"))? {
            writeln!(out, "removed {}", m.id)?;
        } else {
            writeln!(out, "{} was not installed", m.id)?;
        }
    }
    Ok(())
}
