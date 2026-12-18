# Changelog

All notable changes are listed here. Format based on [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]
- Docs: the Windows backend has now been tried on a real Windows desktop; README "How far each system is", the limitations list and the roadmap say so. macOS is still compiled and unit-tested only.

## [0.2.2] - 2026-12-17
- **Click without moving your pointer (experimental, off by default).** `agent.background_click = true` (Settings > Agent, or `background_click` when creating a session) hands each click to the window under the target instead of moving the real mouse: synthetic button events on X11, posted mouse messages on Windows, `CGEventPostToPid` on macOS. If the window cannot take it, a normal click is made. X11 is tested against a real server; Windows and macOS compile and have unit tests for their pure parts but are not yet tried on real desktops. Windows declines UWP/XAML windows and macOS needs the same Accessibility permission as before; apps that ignore synthetic clicks will show no change on the next screenshot.
- Removed the leftovers of the old project name: folder and wake-word migration, legacy installer names and upgrade notes.
- **Windows and macOS text in the overlay.** The top bar and cursor label looked for Linux fonts only, so on Windows they fell back to a tiny bitmap font and non-English text (for example Azerbaijani) came out garbled. They now load Segoe UI / Arial (Windows) and Arial (macOS). Compiles and unit-tested; not yet checked on a real Windows desktop.
- **Update check no longer fails when GitHub's API limit is hit.** The 403 "rate limit exceeded" (60 unauthenticated requests an hour per IP address, not specific to any OS) now falls back to the release page.
- **The agent puts your mouse back.** After a click or scroll the real pointer returns to where you had it; the AI cursor still shows where the agent acted. Turn off with `agent.restore_pointer = false`.

## [0.2.1] - 2026-12-17
- **Voice works out of the box.** The installers now include the built-in speech engine, and Settings > Voice has a field for an OpenAI or Gemini key (saved privately) plus a plain status line. The "no speech-to-text" message now says what to do.
- Dependencies: toml 1.2, base64 0.23, sha2 0.11, tiny-skia 0.12, tokio-tungstenite 0.30.
- Moved the workspace to Rust edition 2024 (needs Rust 1.89, as before). No behaviour change; the code is reformatted with the 2024 style.

## [0.2.0] - 2026-12-17
- README: demo GIF of the AI cursor and top bar.
- **The project is now called Veilrig** (crates, binary, config folder, environment variables `VEILRIG_*`, installers).
- CodeQL and cargo-audit workflows, Dependabot, security policy, contributing docs, roadmap.

## [0.1.1]
- Save the API key on this machine (private `secrets.toml`), used by the app and the CLI.
- Updater waits for the password-prompted installer and reports how it ended; treats "no published release" as up to date.
- Speech model row no longer overlaps its Remove button.
- CI: macOS is optional for a release; Linux packages built on Ubuntu 22.04.

## [0.1.0]
- First release: agent loop, voice, overlay, REST/SSE/WebSocket/MCP APIs, CLI and desktop app.
