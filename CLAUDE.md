# Ghostwright

Open-source, 100% Rust computer-use agent (screen + voice/text in, mouse/keyboard out), exposed as a
Rust library, REST/SSE/WebSocket, MCP and a CLI. Targets Linux (X11), Windows, macOS. See README.md.

## Layout (Cargo workspace, `crates/*`)

- `ghostwright-core` — shared types, config, actions, executor, grammar, mock desktop. No platform code.
- `ghostwright-agent` — the agent loop (decide/sample/execute, interruptible).
- `ghostwright-models` — model providers (Anthropic, OpenAI-compatible, Gemini).
- `ghostwright-platform` — screen/input/windows/clipboard backends per OS (+ AT-SPI on Linux).
- `ghostwright-overlay` — AI cursor, top bar, Stop button overlay.
- `ghostwright-voice` — mic, VAD, speech-to-text, spoken replies.
- `ghostwright-server` / `ghostwright-mcp` / `ghostwright-sdk` — API surfaces.
- `ghostwright-cli` (`ghostwright` binary) and `ghostwright-ui` (desktop app).

## Commands

```bash
cargo build --release
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings   # CI treats warnings as errors
cargo test --workspace                                   # needs xserver-xephyr + x11-utils on Linux
```

Details of what CI runs per OS: `.github/workflows/ci.yml`. Releases: `.github/workflows/release.yml`.

## Rules

- Rust only. An optional Python sidecar is allowed only for small ML models; nothing else.
- Keep OS-specific code inside `ghostwright-platform` / `ghostwright-overlay` / `ghostwright-voice` behind
  `cfg`; Windows/macOS code can't be run on Linux, so it must at least compile and have unit tests for
  its pure parts.
- Every new capability should be reachable through the API, not only the CLI/UI.
- Anything that interrupts the agent (Stop, double-Escape, user grabbing the mouse) must also interrupt
  in-flight moves and waits.
- Never commit secrets. API keys live in the private `secrets.toml` / env vars, never in the repo.
- More detail in `.claude/rules/`.

## Git workflow

- **Never work directly on `main`.** Every change (feature, fix, chore, docs, tooling) goes on its own
  branch: `feat/<name>`, `fix/<name>`, `chore/<name>`, `ci/<name>`.
- Commit in Conventional Commits style (`feat(ui): ...`, `fix(update): ...`, `ci: ...`, `chore: ...`).
- When the work is finished and `fmt`, `clippy` and `test` pass, **merge the branch into `main`**
  with a merge commit (`git merge --no-ff <branch>`, message `Merge <branch>`), as the history already
  does. Do not squash or rebase `main`. Push only when asked.
- The `/finish-branch` command does this safely.
