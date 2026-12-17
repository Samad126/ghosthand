# Changelog

All notable changes are listed here. Format based on [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]
- **Renamed the project from Ghosthand to Ghostwright** (crates, binary, config folder, environment variables `GHOSTWRIGHT_*`, installers). Existing settings, models and run history are moved from the old `ghosthand` folders automatically on first start.
- CodeQL and cargo-audit workflows, Dependabot, security policy, contributing docs, roadmap.

## [0.1.1]
- Save the API key on this machine (private `secrets.toml`), used by the app and the CLI.
- Updater waits for the password-prompted installer and reports how it ended; treats "no published release" as up to date.
- Speech model row no longer overlaps its Remove button.
- CI: macOS is optional for a release; Linux packages built on Ubuntu 22.04.

## [0.1.0]
- First release: agent loop, voice, overlay, REST/SSE/WebSocket/MCP APIs, CLI and desktop app.
