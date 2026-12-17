# Changelog

All notable changes are listed here. Format based on [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]
- **Windows and macOS text in the overlay.** The top bar and cursor label looked for Linux fonts only, so on Windows they fell back to a tiny bitmap font and non-English text (for example Azerbaijani) came out garbled. They now load Segoe UI / Arial (Windows) and Arial (macOS). Compiles and unit-tested; not yet checked on a real Windows desktop.
- **Update check no longer fails when GitHub's API limit is hit.** The 403 "rate limit exceeded" (60 unauthenticated requests an hour per IP address, not specific to any OS) now falls back to the release page.
- **The agent puts your mouse back.** After a click or scroll the real pointer returns to where you had it; the AI cursor still shows where the agent acted. Turn off with `agent.restore_pointer = false`.

## [0.2.1] - 2026-12-17
- **Voice works out of the box.** The installers now include the built-in speech engine, and Settings > Voice has a field for an OpenAI or Gemini key (saved privately) plus a plain status line. The "no speech-to-text" message now says what to do. An old `wake_words = ["ghosthand"]` default is upgraded to `veilrig`.
- Dependencies: toml 1.2, base64 0.23, sha2 0.11, tiny-skia 0.12, tokio-tungstenite 0.30.
- Moved the workspace to Rust edition 2024 (needs Rust 1.89, as before). No behaviour change; the code is reformatted with the 2024 style.
- 0.2.x releases also carry the installers under the old `ghosthand-…` names, so 0.1.x can update itself (0.2.0 was patched by hand). Crates now declare their repository.

## [0.2.0] - 2026-12-17
- README: demo GIF of the AI cursor and top bar; upgrade notes for people coming from Ghosthand.
- **Renamed the project from Ghosthand to Veilrig** (crates, binary, config folder, environment variables `VEILRIG_*`, installers). Existing settings, models and run history are moved from the old `ghosthand` folders automatically on first start. `GHOSTHAND_*` environment variables are no longer read; use `VEILRIG_*`. 0.1.x cannot self-update to this release (new installer names), so install it by hand once.
- CodeQL and cargo-audit workflows, Dependabot, security policy, contributing docs, roadmap.

## [0.1.1]
- Save the API key on this machine (private `secrets.toml`), used by the app and the CLI.
- Updater waits for the password-prompted installer and reports how it ended; treats "no published release" as up to date.
- Speech model row no longer overlaps its Remove button.
- CI: macOS is optional for a release; Linux packages built on Ubuntu 22.04.

## [0.1.0]
- First release: agent loop, voice, overlay, REST/SSE/WebSocket/MCP APIs, CLI and desktop app.
