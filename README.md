# Ghosthand

An open-source, **100% Rust** alternative to OpenAI's Skydive: a fast, interruptible computer-use agent
that watches your screen, listens (or reads), and clicks, types and scrolls for you — with every
capability available over an API.

> Skydive (Dec 2026) is macOS-only and has no developer API. Ghosthand runs locally, works with
> any model provider (Anthropic Claude, OpenAI-compatible endpoints, Google Gemini), and exposes
> a Rust library, REST + WebSocket/SSE API, MCP server and CLI.

**Status:** under active development. Linux/X11 first; macOS/Windows backends are planned behind the same traits.

## Design

| Crate | Role |
|---|---|
| `ghosthand-core` | Types, traits (`Platform`, `Overlay`, `ModelProvider`), safety policy, action executor, mock platform |
| `ghosthand-platform` | OS backends (X11) |
| `ghosthand-models` | Anthropic / OpenAI-compatible / Gemini providers |
| `ghosthand-agent` | Real-time agent loop |
| `ghosthand-server` / `-sdk` / `-mcp` | REST, WebSocket, SSE, MCP, and a Rust client |
| `ghosthand-overlay` | Native on-screen annotations and Stop button |
| `ghosthand-voice` | Mic capture, VAD, speech-to-text |
| `ghosthand-cli` | The `ghosthand` binary |

## Safety first

* Double-Escape, an on-screen Stop button, and a stop API abort a run immediately.
* Click rate is capped per speed profile (`careful` 60, `default` 150, `fastest` 300 per minute).
* Blackout regions and blocked windows are redacted from frames **before** they leave the machine.
* No frames or audio are persisted. The API binds to localhost and requires a bearer token.

## License

MIT
