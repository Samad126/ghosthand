# Veilrig

[![CI](https://github.com/Samad126/veilrig/actions/workflows/ci.yml/badge.svg)](https://github.com/Samad126/veilrig/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/Samad126/veilrig)](https://github.com/Samad126/veilrig/releases/latest)

![Veilrig: the open-source, 100% Rust alternative to OpenAI Skydive](docs/veilrig-skydive-banner.png)

![Demo: the AI cursor glides to Save and ripples as it clicks, while the top bar says what Veilrig is doing](docs/demo.gif)

*The AI cursor and the top bar, recorded on a nested X11 display. Every item is also drawable through the API (`POST /v1/overlay`).*

**An open-source, 100 % Rust alternative to OpenAI's Skydive** — a fast, interruptible computer-use agent
that looks at your screen, listens (or reads), and clicks, types and scrolls for you. Every capability is
also an API: Rust library, REST, Server-Sent Events, WebSocket, MCP, and a CLI.

No Electron, no JavaScript, no web view. One `cargo build`.

> OpenAI's Skydive (December 2026) is macOS-only, tied to the ChatGPT app, and has no developer API.
> Veilrig runs locally, works with the model you choose (Anthropic Claude, any OpenAI-compatible
> endpoint, Google Gemini), and exposes everything it does.

## What maps to what

| Skydive | Veilrig |
|---|---|
| Acts while you're still talking | Tool calls execute **the moment they stream in**; `--early` also starts the task from the first words of a spoken request (`start_while_speaking`) |
| Voice and text, switchable mid-session | `veilrig listen` (mic → VAD → speech-to-text) and typed steering; both can redirect a running task |
| On-screen overlays and annotations | Native shaped, click-through X11 overlay: a distinct **AI cursor** (an arrow tagged "veilrig") that glides to each target and ripples on every click, a floating **top bar** with the current action or live voice transcript, a pulsing mic indicator and a Stop button, plus boxes, arrows, captions and an "agent active" frame — all drawable through the API |
| Up to ~300 clicks/min, adjustable mouse speed | `careful` 60 / `default` 150 / `fastest` 300 clicks per minute caps, plus a `mouse_speed` multiplier (0 = teleport) |
| Stop button, Escape ×2, session shortcut | On-screen **Stop** button, double-Escape, Ctrl+Space, spoken "stop", `POST …/stop`, `veilrig stop`, Ctrl+C — all interrupt even a mouse move or a `wait` in flight; and it aborts if **you** grab the mouse |
| (no API) | REST + SSE + WebSocket + MCP + Rust SDK + CLI + OpenAPI |

## Install

Two products, for Windows, macOS and Linux. Download them from the [latest release](https://github.com/Samad126/veilrig/releases/latest):

| | Windows | macOS | Linux |
|---|---|---|---|
| **Veilrig CLI** (`veilrig`: run, up, serve, mcp, listen) | `veilrig-<v>-windows-x64.msi` (adds `veilrig` to PATH) | `veilrig-<v>-macos-universal.pkg` (installs to `/usr/local/bin`) | `veilrig-<v>-linux-amd64.deb` |
| **Veilrig Desktop** (the window app) | `veilrig-desktop-<v>-windows-x64.msi` (Start menu) | `veilrig-desktop-<v>-macos-universal.dmg` (drag to Applications) | `veilrig-desktop-<v>-linux-amd64.deb` |

Plain archives (`.zip`, `.tar.gz`) and `SHA256SUMS` are attached too.

**Updating.** Nothing to download by hand: in the desktop app, **Settings > Updates** (it also checks when it starts, which you can switch off there or with `update.check = false`) and press *Update and restart*; for the CLI run `veilrig update` (`--check` only says whether a newer version exists). The installer for your system is downloaded from the release, checked against its `SHA256SUMS`, and run (Windows asks for permission once, macOS asks for your password for the CLI package, Linux uses `pkexec`). The checksum catches damaged downloads; it is not a signature.


**First run on Windows and macOS.** The installers are not signed unless the project's maintainers add signing certificates to the release workflow, so:

* *Windows*: SmartScreen may say "unknown publisher"; choose *More info > Run anyway*. Windows cannot let a program control a window that runs as administrator unless Veilrig runs as administrator too.
* *macOS*: open the app with right-click > *Open* the first time. Then grant, in **System Settings > Privacy & Security**: **Screen & System Audio Recording** (so it can see the screen), **Accessibility** (so it can click and type) and, for voice, **Microphone**. Veilrig says which one is missing. Without a Developer ID signature, macOS asks again after each update.

**With Rust:** `cargo install veilrig` installs the command-line tool from crates.io (the desktop app is installer-only).

### How far each system is

| | Linux (X11) | Windows | macOS |
|---|---|---|---|
| Screen, mouse, keyboard, windows, clipboard, open app / URL | yes | yes | yes |
| Overlay, top bar, Stop button | yes | yes (translucent) | **experimental**, off unless `VEILRIG_MAC_OVERLAY=1` |
| Double-Escape, Ctrl+Space, `voice.hotkey` | yes | yes | yes |
| Microphone | `arecord` / `parecord` | built in | built in |
| Spoken replies | `spd-say` / `espeak` / server | built in (Windows speech) | `say` |
| Start at login (`autostart`) | XDG entry | `Run` registry value | LaunchAgent |
| Numbered controls of the focused app, `background` mode | yes (AT-SPI) | not yet | not yet |
| Workspaces | yes | no | no |

The Windows backend was written on Linux and then tried by the author on a real Windows desktop; the macOS backend was written the same way but has only been compiled and unit-tested (the CI jobs build and test both on real Windows and macOS runners), and a person has not yet driven it end to end. The Windows column above reflects that manual test, not a full per-feature test matrix. On macOS the desktop is measured in points (what the pointer uses), so on a Retina display screenshots are at point size, not at physical pixels.

## Quick start

```bash
cargo build --release            # binary: target/release/veilrig
veilrig doctor                 # what works on this machine
veilrig config init            # writes ~/.config/veilrig/config.toml (mode 600)

export ANTHROPIC_API_KEY=...     # or OPENAI_API_KEY / GEMINI_API_KEY
veilrig run "open the calculator and compute 17 * 23"
```

Use a local model through any OpenAI-compatible server (llama.cpp, Ollama, vLLM, LM Studio):

```bash
veilrig run --provider openai --base-url http://localhost:8080/v1 --model my-vision-model "…"
```

While a task runs you can type to steer it (`/stop`, `/pause`, `/resume` also work), or press Escape twice.

### Direct control (no model needed)

```bash
veilrig screenshot -o now.png --region 0,0,800,600
veilrig act click 400 300
veilrig act type "hello world"
veilrig act key ctrl+shift+t
veilrig act '{"type":"scroll","x":400,"y":300,"dy":5}'
veilrig windows
```

### Voice

```bash
export OPENAI_API_KEY=...        # speech-to-text (or voice.stt = "gemini", or a local whisper server via voice.base_url)
veilrig listen --early         # speak a task; say "stop", "pause", "resume"; speak again to steer
```

Add `--speak` (or `voice.speak = true`) and the agent reads its final answer aloud. It uses a local speech command when one is installed (`spd-say`, `espeak-ng`, `espeak`, or your own `voice.tts_command`, with the text appended as the last argument), otherwise an OpenAI-compatible `/audio/speech` endpoint (`voice.tts = "openai"`, with `voice.tts_model`, `voice.tts_voice` and `voice.tts_base_url`; a local TTS server works). By default the microphone is ignored while it speaks so the agent doesn't hear itself (see "Talking over it" below to change that); Stop, Escape ×2 and Ctrl+Space always work.

### No speech-to-text key? A local server is used automatically

Speech-to-text is separate from your model: Anthropic, for example, has none, so the default transcriber (OpenAI's) needs its own `OPENAI_API_KEY`. If **no key and no `voice.base_url` is configured**, Veilrig looks for a Whisper-compatible server already running on your own machine (`127.0.0.1` ports 8178, 8080, 8000 and 9000, which cover `whisper.cpp`'s `whisper-server`, faster-whisper and Speaches style servers) and uses it, so audio never leaves the computer. A server counts only if it really answers `POST /v1/audio/transcriptions` with JSON containing `text`; a web server that merely uses the port is ignored. `veilrig doctor` and the desktop app say when this happens. If neither a key nor a local server is found, voice is unavailable and the error says what to do; typed tasks keep working. Anything you configure (a key, `voice.base_url`, `stt = "gemini"`) always wins, and `voice.local_fallback = false` turns this off. Veilrig does not start a Whisper server for you; to avoid running one, use the built-in engine below.

### Voice setup: pick one

| You want | Do this |
|---|---|
| **No key, audio stays on this computer** | Desktop app: **Settings > Voice > Speech to text: Built-in**, then download a speech model once. CLI: `veilrig speech-model install`. The installers (0.2.1 and later) include the engine. |
| **OpenAI** | Settings > Voice > *OpenAI-compatible*, paste the key (saved privately on this computer), or set `OPENAI_API_KEY`. |
| **Gemini** | Settings > Voice > *Gemini*, paste the key, or set `GEMINI_API_KEY`. |
| **A local Whisper server** | Run one on `127.0.0.1:8178`; it is found automatically. |
| **Nothing** | Type your task instead. Everything except voice works without any of this. |

### A speech model built in: no key, no server

Veilrig can run the speech-to-text model **inside its own process**, so voice works with no key and no separate server, and audio never leaves the machine. The installers include it. If you build from source or use `cargo install veilrig`, it is **off by default**, because it makes the build heavier (see the costs below) and downloads a prebuilt ONNX Runtime while building; turn it on with `--features local-stt`:

```bash
cargo build --release --features local-stt    # (from source) the engine: sherpa-onnx (ONNX Runtime, statically linked)
veilrig speech-model install                # you choose; nothing is downloaded without that
```

`veilrig speech-model install` with no arguments shows a numbered list (size, languages, licence) and asks which to install, then shows the total download and asks again. In a script, name the models and pass `--yes`: `veilrig speech-model install moonshine-tiny-en whisper-small --yes`. `list`, `remove <id>`, `path` and `list --verify` (re-hashes every file) need no network. The desktop app has the same thing under **Settings > Speech models**: tick the models, press *Install selected*, read the size and licence in the confirmation, and press *Download* (nothing is fetched before that; closing the app pauses the download and it resumes next time).

| id | size | languages | licence | for |
|---|---|---|---|---|
| `moonshine-tiny-en` | 124 MB | English | MIT | fast, short commands |
| `moonshine-base-en` | 287 MB | English | MIT | more accurate English |
| `whisper-small` | 375 MB | many, including Azerbaijani | MIT | light multilingual |
| `whisper-turbo` | 1.04 GB | many, including Azerbaijani | MIT | best multilingual quality |

Where the files come from and how they are checked: each model is pinned to one **Hugging Face commit** and every file to a **SHA-256** (both in the source, [`models.rs`](crates/veilrig-voice/src/models.rs)); a download that does not match is discarded and never put in place. Downloads resume (`.part` file, `Range` request), are renamed into place only after the hash matches, and a model counts as installed only once all of its files have. They are stored in `$XDG_DATA_HOME/veilrig/models` (`voice.model_dir` to change it) and never bundled or fetched silently. The hashes were taken from Hugging Face's own metadata and then confirmed by installing two of the models for real.

Choosing the model (`voice.language`, `--stt-language`):

* **English, or nothing said:** the first installed English model (Moonshine) is used.
* **`voice.language = "az"`:** an installed multilingual Whisper model is used (`whisper-turbo` before `whisper-small`), and the language is passed to it. If only English models are installed, the error tells you what to install.
* **`voice.local_model = "whisper-small"`** pins one model (it must be installed and must support the language).
* An unset language with Whisper installed **does not auto-detect** unless Whisper is the only thing installed; say `voice.language`.

```toml
[voice]
stt = "local"            # or leave it unset: with no key and no server, an installed model is used
language = "az"          # or "en"
# local_model = "whisper-small"
# local_only = true      # the built-in engine satisfies it; nothing else is contacted
```

Order of precedence is unchanged: anything you configured (a key, `voice.base_url`, `stt = "gemini"`) wins. With nothing configured: an installed model (if this build has the engine), then a Whisper server on this machine (see above), then the error. `voice.local_fallback = false` turns off both. `veilrig doctor` loads the model and decodes a moment of silence as a self-test; `veilrig bench --stt [clip.wav]` times it. Without the feature, everything else works as before and `stt = "local"` says exactly how to enable it.

**Measured on one machine** (i7-12650H, 16 threads, release build, the engine using 4 of them; one clip of 6.6 s of read English from the model's own test set, so this is one data point, not a benchmark): Moonshine tiny loaded in 0.5 to 0.7 s, used about 210 MB of memory, and transcribed the clip correctly in about 105 ms (21 ms for its first 1.7 s, so a partial costs a fraction of the final). Whisper small loaded in 1.4 to 2.9 s, used about 840 MB, and took about 1.7 s for the same clip (also correct). Run through the real `veilrig listen` loop with a fake microphone (`voice.mic_command = "cat clip.raw"`) the same clip came out correctly through the voice-activity detector and the engine into the controller; what the agent then did with it was not checked in that run (it used a mock model). Whisper stops decoding after a number of tokens proportional to the audio length (6 a second by default). Azerbaijani needs many tokens per word, so on short phrases that cut the text off and the engine printed "decode stopped at the token limit" warnings; Veilrig raises the limit to 20 a second for Whisper (checked on slices of one real recording and on short synthetic phrases: the warnings are gone and the text is the same or fuller). The price is that Whisper's "thanks for watching" hallucination on near-silence is no longer cut short, so Veilrig ignores it in English, Azerbaijani and Turkish; other hallucinated phrases in other languages may still get through as a request.

**Azerbaijani, smoke test only:** with `voice.language = "az"`, five short sentences made by the `espeak-ng` Azerbaijani voice (a robotic synthesiser, **not human speech**, so this says little about how it hears you) went through both Whisper models. Both wrote Azerbaijani in the right script, and both got "Dayan" (stop) exactly. "Salam, necəsən" came out right on `whisper-small` and nearly on `whisper-turbo` ("neca sen"). The three longer commands ("Zəhmət olmasa brauzeri aç", "Ekranı aşağı sürüşdür", "Bu gün hava çox gözəldir") were wrong or mangled on both, and `whisper-turbo` was not better than `whisper-small` on this tiny set. Treat spoken Azerbaijani commands as unreliable until it has been tried on real recordings of your voice; short stop words are the part that looked dependable. **Not measured: real Azerbaijani speech, noisy rooms, accents, other CPUs, the speed and memory of `whisper-turbo`, `moonshine-base-en`, and short commands such as "stop" on real recordings.**

Costs of the feature: a clean release build takes about 30 s on that machine (the first build also downloads a 173 MB prebuilt ONNX Runtime from GitHub, **which the `sherpa-onnx` crate does not check against a hash**; point `SHERPA_ONNX_LIB_DIR` at a copy you trust to avoid it), and the binary grows from 23 MB to 63 MB. It needs a C compiler to build (for a build dependency) but no cmake, C++ toolchain or libclang, and links only libstdc++ dynamically.

### Turn voice on from anywhere: `voice.hotkey`

Set a global key combination and it turns the microphone on and off, whatever window is in front:

```toml
[voice]
hotkey = "ctrl+alt+v"      # unset (the default) = no hotkey
```

**Customise it** under **Settings > Voice hotkey** in the desktop app: type a combination, or press **Record** and then press the keys you want (a combination that cannot be used, such as Ctrl+Space, is refused with the reason and it keeps waiting; Esc cancels), then **Save**: the new shortcut works at once, with no restart, and is written to `voice.hotkey` in your config file. **Clear** turns it off. `veilrig up` reads the config when it starts, so restart it after changing the shortcut. It works in the desktop app and in `veilrig up` (with or without `--listen`; press it to start or stop the microphone loop, and the top bar's mic dot follows). `veilrig listen` is always listening, so it ignores it. Rules:

* **Off by default**, because a shortcut that opens your microphone should be one you chose.
* Write it as modifiers plus one key: `ctrl`, `alt`, `shift`, `super`, then a letter, digit, `space` or a function key (`ctrl+shift+f9`; `f9` may stand alone). A bare letter is refused (it would fire while you type), and so is anything with Escape or Ctrl+Space, which already mean Stop.
* **Exact match**: `ctrl+alt+v` does not fire when Shift is also held.
* **It does not grab the keys.** Like the Escape-twice kill switch it only watches which keys are down, so the keys also reach the focused application. Pick a combination nothing else uses (some desktops give Ctrl+Alt+letter shortcuts of their own).
* X11 only, like the rest of the keyboard handling. `veilrig doctor` checks the combination.
* A press is one toggle, not "hold to talk". Holding it does not repeat.

### Talking over it, and keeping audio local

Spoken replies are queued **sentence by sentence**, so the first sentence starts while the rest is still queued, and `voice.narrate = true` also speaks the model's commentary as it streams in (the final answer is only added if it says something new).

* **Barge-in** (`voice.barge_in`, `--barge-in`): `off` (default) ignores the microphone while Veilrig speaks; `auto` listens with a higher bar (`voice.barge_in_factor`, default 2.5x the normal threshold) so a normal voice cuts the reply off but the reply's own sound is less likely to; `always` lets any speech interrupt. What you say while interrupting is your next request.
* **Echo filter** (`voice.echo_overlap`, default 0.6): a transcript that shares at least that fraction of its words with what Veilrig just said is treated as its own voice coming back through the microphone and dropped; it never starts or steers a task. Fewer than three words are never judged, so "stop" always gets through.
* **Stop and corrections.** "stop", "cancel", "never mind" stop the task, "wait" / "pause" pause it, and `voice.cancel_words` adds your own (defaults include `halt`, `stopp`, `abbrechen`, `iptal`, and the Azerbaijani `dayan` / `dayandır`; they only count when they are the whole utterance). Anything else you say while a task runs is a correction and is sent as `Previous request: …; correction: …`, so the model keeps the original goal; it also cuts off a spoken reply.
* **Audio that stays on this machine** (`voice.local_only = true` or `listen --stt-local`): speech-to-text (and a speech endpoint, if you use one) must be a server on a literal loopback address such as `http://127.0.0.1:8178/v1`. Host names (even `localhost`), other addresses and credentials in the URL are refused; redirects are never followed, proxy settings (including the environment's) are ignored and no API key is sent. `veilrig doctor` checks that something is listening. The text of your request still goes to the model you chose. `--stt-language es` (or `voice.language`) tells the transcriber your language.

Any OpenAI-compatible transcription server that listens on a loopback address works; for example `whisper.cpp`'s `whisper-server`, started with `--host 127.0.0.1 --port 8178 --inference-path /v1/audio/transcriptions -m <model>` (check `whisper-server --help` for your version; Veilrig's own tests use a mocked server, not a real Whisper). Then:

```toml
[voice]
local_only = true
base_url = "http://127.0.0.1:8178/v1"
barge_in = "auto"        # use headphones for reliable hands-free interruption
```

On Linux the microphone is read through `arecord` / `parecord` (alsa-utils / pulseaudio-utils), so Veilrig needs no native audio libraries to build; Windows and macOS use the system audio API.

## Always ready: `veilrig up`

`veilrig up` starts **one long-lived instance** per user: the REST/SSE/WebSocket API and MCP on a private loopback port (a free one, unless you pass `--bind`), the overlay with its top bar and Stop button, and, with `--listen`, the microphone (the same loop as `veilrig listen`; `--early`, `--speak`, `--stt-local`, `--stt-language` and `--barge-in` work the same). Tasks started by voice are ordinary sessions: they appear in `GET /v1/sessions` and are stopped by the Stop button, Escape x2 or `veilrig stop`.

```bash
veilrig up --listen --speak    # start it (stays in the foreground; use the autostart entry below to run it at login)
veilrig status                 # running? where? how long? how many tasks?  (--show-token prints the secret)
veilrig up                     # run again: it finds the first one, flashes its top bar, exits 0
veilrig stop                   # stop its running tasks, no URL or token to copy
veilrig down                   # stop the instance itself (SIGTERM: tasks stop, overlay closes, state is removed)
veilrig autostart enable --listen   # start it at login (arguments after `enable` go to `up`)
veilrig autostart status | disable
```

How it stays single and private: `up` holds an exclusive lock on `$XDG_RUNTIME_DIR/veilrig/instance.lock` for as long as it lives. The operating system releases the lock however the process ends, so a crash can never leave a stale "already running". The address and bearer token are published in `state.json` in that directory (mode 0700, file 0600, owned by you), which is how `status`, `stop` and `down` find it. The API is the same loopback-only, token-protected, `Host`-checked one as `serve`.

* **No tray icon.** The control surface is the overlay top bar and these commands; a tray icon would need a D-Bus StatusNotifier dependency, which was left out on purpose.
* **Confirmations.** A risky action asks on the top bar (see "Asking before risky actions" under the safety model): say yes or no, or press Allow / Deny. Nobody answering counts as no. `--yes` approves *everything* without asking and is not recommended for an instance that listens all day.
* Start-at-login uses the XDG autostart entry (`~/.config/autostart/veilrig.desktop`), honoured by GNOME, KDE, Xfce, Cinnamon and most session managers; it is removed again by `autostart disable`.
* Requires Rust 1.89 to build (the standard library's file locking is what makes the single-instance lock possible without extra dependencies or `unsafe`).

## Desktop app

```bash
cargo run --release -p veilrig-ui     # binary: target/release/veilrig-ui
```

A native window (pure Rust, `egui` — no web view) with three pages:

* **Run** — describe a task, pick a speed, press Enter. A live activity list shows each action as it happens, and the panel on the right shows the last frame the agent saw with a marker on the point it touched. Type while it works to steer it; **Pause** / **Stop** are in the header. When a task has finished, **New task** (or Ctrl+N) clears it and puts the cursor in the message box; the finished task is not kept, and a task that is still running is never cleared. The window hides itself while the agent works so it doesn't end up in its own screenshots. **Listen** turns on voice.
* **Settings** — provider, model, server URL, the key variable (or a key held in memory for the session), speed, privacy list of windows to never show, voice. **Save** writes the same config file the CLI uses; keys are never written to it.
* **Check** — the same diagnostics as `veilrig doctor`.

## The API

```bash
veilrig serve                  # prints the address and a bearer token
```

Everything is under `/v1`, authenticated with `Authorization: Bearer <token>` (or `x-api-key`).
The full machine-readable description is served at `/openapi.json`.

| | |
|---|---|
| Sessions | `POST/GET /v1/sessions`, `GET/DELETE /v1/sessions/{id}`, `POST …/messages`, `…/stop`, `…/pause`, `…/resume`, `POST …/audio` (one spoken utterance, WAV or raw PCM) |
| Live events | `GET /v1/sessions/{id}/events` (SSE, backlog then live) and `GET /v1/sessions/{id}/ws` (WebSocket; send `{"type":"message","text":…}`, `pause`, `resume`, `stop`) |
| Direct control | `GET /v1/screen` (png/jpeg, region, monitor, downscale), `GET /v1/screen/info`, `GET /v1/monitors`, `POST /v1/actions`, `POST /v1/actions/batch`, `GET /v1/windows`, `GET/PUT /v1/clipboard` |
| Overlay | `POST /v1/overlay`, `DELETE /v1/overlay`, `DELETE /v1/overlay/{id}` |
| Info | `GET /v1/models`, `GET /v1/config` (secrets removed), `GET /healthz` |
| MCP | `POST /mcp` (Streamable-HTTP style), same token |

```bash
TOKEN=...   # printed by `veilrig serve`
curl -s -H "Authorization: Bearer $TOKEN" -X POST localhost:7777/v1/sessions \
     -H 'content-type: application/json' -d '{"task":"open firefox","speed":"fastest"}'
curl -N -H "Authorization: Bearer $TOKEN" localhost:7777/v1/sessions/<id>/events
```

Rust client: `veilrig-sdk` (`Client::create_session`, `events`, `socket`, `action`, `screenshot`, …).

### MCP

Give Claude Desktop, an IDE agent, or any MCP client control of your screen — with Veilrig's safety policy applied:

```json
{ "mcpServers": { "veilrig": { "command": "veilrig", "args": ["mcp"] } } }
```

Tools: `screenshot`, `click`, `mouse_move`, `drag`, `scroll`, `type`, `key`, `wait`, `list_windows`, `focus_window`,
`clipboard_get/set`, `open_url`, `annotate`, `clear_overlay`, plus `run_task`, `session_status`, `session_message`, `session_stop`
to delegate whole tasks to Veilrig's own agent. The direct tools work without any model configured.

## Multiple monitors

Veilrig reads your monitor layout from the display server (RandR, the same source as `xrandr`) and works on **one monitor at a time**, so the model sees a sharp, full-resolution picture instead of two screens squashed together.

```bash
veilrig monitors                      # list them, and which one the pointer is on
veilrig run "…"                       # default: the monitor your mouse is on when the task starts
veilrig run --monitor 2 "…"           # a specific one (numbers start at 1); also: primary, pointer, all
veilrig screenshot --monitor 2 -o second.png
```

* Coordinates the model uses always refer to the screenshot of the monitor it is viewing; Veilrig adds that monitor's offset before clicking, so clicks land on the right screen.
* The model can switch monitors itself with the `focus_monitor` tool (and `list_monitors`); window lists and pointer positions are reported in the viewed monitor's coordinates, with the monitor number of each window.
* `--monitor all` shows the whole desktop as one wide image (lower resolution per monitor).
* The top bar appears on the monitor being worked on (or on the pointer's monitor in voice mode); the AI cursor and click ripples appear wherever the agent clicks.
* The layout is re-read every turn, so docking/undocking mid-task is handled; if the chosen monitor disappears, it falls back to the primary one.
* API: `GET /v1/monitors`, and `GET /v1/screen?monitor=2` (a `region` is then relative to that monitor). Direct `POST /v1/actions` coordinates are always whole-desktop coordinates. Desktop app: **Settings → Monitor**.

## System commands: workspaces, windows, volume

A set of **safe, reversible system commands** that run directly, with no model call, so they are instant and cannot get stuck. Say or type them as the whole request (extra words, "and ...", send it to the model instead):

| Say | Does |
|---|---|
| "switch workspace", "next workspace", "workspace right" | next workspace (wraps around) |
| "previous workspace", "workspace left" | previous workspace |
| "workspace 2", "go to desktop three", "second workspace" | that workspace (numbered from 1) |
| "show desktop" | minimise everything (again: bring it back) |
| "minimize", "maximize", "restore window", "fullscreen", "exit fullscreen" | the active window |
| "close window" | closes the active window, **after asking you** (Allow / Deny), since unsaved work can be lost |
| "switch to firefox", "focus the terminal", "go to files" | bring that window to the front (by title or application name) |
| "next window", "previous window" | Alt+Tab / Alt+Shift+Tab |
| "volume up", "quieter", "mute", "volume up a lot", "volume down 3" | volume keys (two presses by default, "a bit" = 1, "a lot" = 5, a number up to 20) |
| "play music", "pause the music", "next song", "previous track" | media keys (play and pause are one key) |
| "reopen closed tab" | Ctrl+Shift+T |

They sit next to the older instant commands (scroll, tabs, back, reload, copy, paste, undo, zoom, "open firefox", "type hello"). If one cannot be done (no window with that name, a window manager without workspaces), the request goes on to the model instead.

The same operations are tools for the model (`workspace`, `window`), so when it does handle a request it asks the window manager directly instead of guessing a keyboard shortcut, and they are available through the REST API (`{"type":"workspace","to":"next"}`, `{"type":"window","op":"maximize"}`), MCP and `veilrig act workspace next`, `veilrig act window focus firefox`. In `guide` and `background` modes they are refused like any other input, and `dry-run` only says what it would do.

How: workspaces and window state use the standard window-manager requests (EWMH, the same ones a desktop pager sends), so they work on Cinnamon, GNOME on X11, KDE, Xfce and most others, and `veilrig doctor` tells you whether yours reports its workspaces. Volume and media use the keyboard's media keys, so they need a desktop that handles them (most do). **Deliberately not included:** anything that locks the screen, logs out, sleeps or powers off, closes apps other than the active window, or deletes files. X11 only. Tested here against a stand-in window manager and the mock platform; not yet run against every desktop.

## Instant commands

Simple requests skip the model entirely: they are matched by a small built-in grammar, run in about a millisecond, and go through exactly the same safety policy, click-rate cap and blocked-window rules as everything else. They work from `run`, `listen` (spoken), the API (`POST /v1/sessions`), MCP `run_task` and the desktop app.

| Say or type | Runs |
|---|---|
| `scroll down` / `up` / `left` / `right`, `… a bit`, `… a lot`, `… 3` | wheel scroll at the pointer |
| `scroll to the top` / `bottom`, `page down` | `Home` / `End` / `Page_Down` |
| `next tab`, `previous tab`, `new tab`, `close tab` | `ctrl+Tab`, `ctrl+shift+Tab`, `ctrl+t`, `ctrl+w` |
| `go back`, `go forward`, `reload`, `zoom in`, `zoom out` | `alt+Left`, `alt+Right`, `F5`, `ctrl+=`, `ctrl+minus` |
| `copy`, `paste`, `cut`, `undo`, `redo`, `select all` | the usual chords |
| `press ctrl+t`, `press control t`, `press enter` | that key chord |
| `type hello`, `type "see you at 5, ok"` | types the text (unquoted text must be short and plain; anything task-like goes to the model) |
| `click`, `double click`, `right click` | at the pointer |
| `open example.com`, `open github.com/trending` | opens the page in the default browser (`http`/`https` only) |
| `open firefox`, `open the calculator app` | starts an installed application from its `.desktop` entry (no shell) |
| `again`, `a little more` | repeats the last instant scroll or key press, or half of a scroll, within 15 seconds |

Anything else, including task-shaped requests such as "open the calculator and compute 17 * 23", goes to the model as before. If an instant command fails before doing anything (for example an app that is not installed), the model takes over; a safety refusal is final. Turn it off with `agent.instant_commands = false` or `--no-instant`. A partial transcript from `--early` is never run as an instant command. `veilrig doctor` reports how many application entries were found for `open <app>`.

## Modes

How much Veilrig may do is a setting, not a prompt: `agent.mode` in the config, `--mode` on `run` / `listen` / `act`, or `"mode"` when creating an API session.

| Mode | What happens | Real pointer and keyboard |
|---|---|---|
| `drive` (default) | Acts like a person, with the real mouse and keyboard. | used |
| `dry-run` | Plans as usual, shows where it would act (the AI cursor flies there and a ring appears), and every action's result says what *would* have happened. Safety refusals still apply; a confirmation that would be asked is reported instead of asked. | never touched |
| `guide` | Explains and points: the model gets a `point` tool (ring plus short label) and none of the acting tools. Any click, key or typing that is attempted anyway is refused. | never touched |
| `background` | Acts only through the numbered accessibility controls (`press_control`, `set_text`, `open_url`); pixel clicks, scrolling and typed keys are refused, so the pointer never moves and nothing is typed into whatever has focus. Needs AT-SPI; without it the session fails with a clear message. | never touched |

The mode is enforced in the executor, so it holds for the CLI, the API, MCP and the desktop app alike, and instant commands obey it too (`scroll down` in dry-run is reported, in guide mode it is refused). Mouse-takeover detection only applies in `drive`, since nothing else uses the pointer.

## Controls by number (accessibility)

On Linux, Veilrig reads the **focused application's controls** through AT-SPI (the desktop's accessibility bus) and sends the model a numbered list with every screenshot:

```
Controls in the focused app (use press_control or set_text with the number; …):
#1 button "Cancel" at (405, 336)
#2 button "Send" at (494, 336)
#3 entry "To" [editable] at (200, 120)
```

The model can then call `press_control {n: 2}` or `set_text {n: 3, text: "…"}` instead of guessing pixels: no near misses, and no need for the screen to be readable. `veilrig controls` prints the list the model would get, and `veilrig doctor` says whether the bus is reachable.

* **Only the focused app, never secrets.** Just the active window of the focused application is read. Password fields are never listed or opened, only names and roles are read (never field contents), controls under `blackout_regions` or blocked windows are left out, and nothing is read while a blocked window is active.
* **Always confirmed when it matters.** Pressing a control whose name says it sends, deletes, pays, submits, … (`safety.confirm_control_names`) asks for confirmation even if the model did not flag it, and so does a plain pixel click that lands on such a control. It is asked as described under "Asking before risky actions"; `--yes` answers it for you.
* **Checked before acting.** Right before a press the control is looked up again; if its role, name or place changed, nothing happens and the model is told to look at the new list.
* **Optional.** Build without it with `--no-default-features` (no D-Bus dependencies); set `agent.a11y = false` to turn it off. Without a reachable bus everything works from screenshots as before. The list comes from your session's accessibility bus, which does not know which X server you point `$DISPLAY` at: if that is not your own desktop (a nested or remote X server), set `agent.a11y = false`.

## How the model sees the screen

After a batch of actions Veilrig waits for the screen to **settle**: the speed profile's short pause, then tiny captures every ~60 ms until two in a row match (one in `fastest`), capped by `agent.settle_max_ms`. A menu or page is shown finished instead of half drawn, and a static screen costs only a couple of polls. Constantly animating screens (video) simply hit the cap. The screenshot carries a faint **coordinate grid** with labelled lines (`agent.grid`, `agent.grid_step`; off with `grid = false`), which makes first-try clicks more accurate; the grid is added only to the picture sent to the model, never to change detection or to frames shown in the UI. Only the newest `agent.keep_images` screenshots stay in the conversation, so requests stay small.

## Screen sampler

Veilrig cannot stream video to a model: provider APIs take one image per request. What it can do cheaply is keep **one recent frame** ready while you talk. With `agent.sampler = true`, speaking wakes a background sampler that captures the screen area it would work on at most `agent.fps` times a second (default 1, never more than 10), keeps one redacted, downscaled frame in memory plus whether the screen changed since the previous one, and goes back to sleep after 30 seconds without speech. Nothing is written to disk, and blackout regions and blocked windows are redacted exactly as for the model.

It is used in two small ways: the **first** screenshot of a task reuses the sample if it is under 300 ms old (every later screenshot is captured fresh, because by then the agent's own actions have made an older frame stale), and the model is told when "the screen was changing while the user was speaking". On a development machine a release-build capture plus downscale is about 35 ms (`veilrig bench`), so reuse saves at most that, and only when the sample happens to be that fresh at the default 1 fps. Treat it as a way to make the model aware of recent change, not as a speed-up. It is off by default because it captures the screen in the background whenever you speak.

## Ignoring background talk

By default Veilrig only acts on speech meant for it, so the microphone can stay open while you talk to other people or think aloud. Speech that is not for it is dropped and shown as `(not for me, ignored: …)`; the desktop app has an **Only act when addressed** switch under Settings > Voice, and `voice.ignore_unaddressed = false` turns the filter off (every clear utterance is then a request). The judge is the `[decider]`:

* `heuristic` (default): offline rules, instant. Calling it by name (`voice.wake_words`, default `veilrig`; "veil rig" as two words counts too), a command it understands, a request opener ("can you…", "please…") or a leading action verb means yes; chatter ("yeah I told him…", "hmm okay") means no; anything else is *unsure*. Unsure speech is acted on only during a conversation: while Veilrig is working or speaking, and for `voice.follow_up_secs` (20) afterwards, so "now the second one" works as a follow-up but a remark about the dog in the next room, a minute later, does not. `--early` still starts a task from the first words when those words are clearly a request.
* `provider`: asks a model (`decider.model`, ideally a small fast one, through the same provider settings) to call an `answer` tool with a hard `decider.timeout_ms` (800). On a timeout, an error or an unreadable answer it falls back to the rules, so it can never stall the voice loop for longer than the timeout. Only the text of the speech is sent, never a screenshot.

"stop", "pause" and your cancel words are always handled first, so they work whether or not filtering is on. 

## Latency log, `replay` and `bench`

Where does the time go? Turn on `agent.latency_log = true` (or pass `--latency-log`) and every action records six clocks, in milliseconds, to `~/.local/state/veilrig/runs/<session>.jsonl` (override with `agent.latency_log_dir`):

| clock | what it measures |
|---|---|
| `observe` | capturing, redacting and encoding the screenshot the model is looking at |
| `transport` | sending the request until the model's stream is open |
| `inference` | stream open until this action's tool call was complete |
| `dispatch` | the executor running the action (pacing, mouse travel, the input itself) |
| `app_response` | waiting for the screen to stop changing after the batch of actions |
| `feedback` | producing the new screenshot (and controls list) for the model |

`app_response` and `feedback` belong to a whole batch, so they appear on each action of that batch. Instant commands have only `dispatch`. The log holds **only the kind of action and the times**: no screenshots, no typed text, no coordinates; the file is mode 0600 and nothing is written unless you turn it on.

```bash
veilrig run --latency-log "open the calculator and compute 17 * 23"
veilrig replay                 # newest run: a table per action, then median / p95 / max per clock
veilrig replay some.jsonl      # or a file, or a directory
veilrig bench                  # capture, downscale, JPEG encode, controls list; nothing is clicked or typed
veilrig bench --roundtrip      # also one real model request (sends ONE screenshot to your provider)
```

Benchmark a release build (`cargo build --release`): debug builds are an order of magnitude slower at image work (about 700 ms against about 40 ms for one observe on a development machine).

## Safety model

This software drives your real keyboard and mouse. The defaults are conservative:

* **Always interruptible**: Stop button, Escape ×2, Ctrl+Space, voice, API, Ctrl+C. Stop interrupts mid-action, not "after the current step".
* **Mouse takeover**: if you move the mouse during a run, the agent stops.
* **Rate cap** per speed profile, plus an optional lower cap (`safety.max_clicks_per_minute`).
* **Denied key combos** (Ctrl+Alt+Delete, Ctrl+Alt+F1–F7, …), **URL scheme allow-list** (`http`/`https`), and **confirmation** before typing destructive-looking shell commands (`rm -rf`, `sudo`, `curl | sh`, …).
* **Asking before risky actions.** Sending, deleting, paying, submitting and destructive-looking typed commands never run on their own. Veilrig shows the question on the top bar (amber edge, **Allow** and **Deny** buttons) and, in the desktop app, in the Run page too. You can answer with a button or by voice: a whole utterance of "yes", "ok", "allow", "go ahead", "bəli", "hə" allows it; "no", "nope", "deny", "don't", "yox", "xeyr" refuses it (`voice.approve_words` / `voice.deny_words` add more; a word in both lists means no). Only a whole utterance counts, and only while a question is waiting, so "yes please open the browser" is an ordinary request and a stray "yes" does nothing. **No answer within `agent.confirm_timeout_s` (60) seconds, or Stop, counts as no**, and the model is told "not confirmed". Several questions are asked one at a time, oldest first. This works in the desktop app, `listen`, and `up`; a typed `veilrig run` asks `Allow? [y/N]` in the terminal as before, and `--yes` (or "Approve risky actions" in the app) skips asking and approves everything. A spoken yes can be a mishearing, so for anything you would hate to lose, press the button or keep `--yes` off and watch the bar.
* **Privacy**: `safety.blackout_regions` and `safety.blocked_window_titles` are painted black **before** a frame leaves the machine, and input is refused while a blocked window is active. Frames and audio are never written to disk.
* **API hardening**: bearer token (constant-time compare), loopback-only by default, `Host` header allow-list against DNS rebinding, refusal to bind a non-loopback address without a fixed token, API keys never serialised back out.

## Configuration

`~/.config/veilrig/config.toml` (see `veilrig config init`):

```toml
[provider]
kind = "anthropic"            # anthropic | openai | gemini | mock
# model = "..."; base_url = "..."; api_key_env = "MY_KEY_VAR"

[agent]
speed = "default"             # careful | default | fastest
mouse_speed = 1.0
monitor = "pointer"           # pointer | primary | all | 1, 2, …
max_steps = 60
max_image_side = 1280
grid = true                   # faint labelled coordinate grid on screenshots (helps click placement)
grid_step = 100               # grid spacing, in screenshot pixels
keep_images = 2               # newest screenshots kept in the conversation
settle_max_ms = 1500          # wait at most this long for the screen to stop changing (0 = fixed pause)
confirm_timeout_s = 60        # a risky action waits this long for Allow / Deny; no answer = no
instant_commands = true       # "scroll down", "next tab", "open firefox" run without calling the model
a11y = true                   # give the model a numbered list of the focused app's controls (AT-SPI)
a11y_max_controls = 120       # most controls listed per screenshot
latency_log = false           # write per-action timings to a local JSONL file (see `veilrig replay`)
mode = "drive"                # drive | dry_run | guide | background (see "Modes")
sampler = false               # keep a recent frame ready while you speak (see "Screen sampler")
fps = 1.0                     # how often the sampler looks while awake (at most 10)

[safety]
blocked_window_titles = ["KeePass", "1Password"]
blackout_regions = []
# Pressing/clicking a control whose name contains one of these words always asks first,
# even if the model did not flag it. (Default: send, delete, remove, pay, purchase, buy, submit,
# post, publish, transfer, place order, confirm order, checkout, sign, erase, format, uninstall, …)
# confirm_control_names = ["send", "delete"]

[voice]
stt = "openai"                # openai (also whisper.cpp / Groq / any compatible) | gemini
ignore_unaddressed = true     # skip speech that is not meant for Veilrig (see "Ignoring background talk")
follow_up_secs = 20           # how long after it last worked or spoke that unclear speech counts as a follow-up
local_fallback = true         # no STT key: use a Whisper server found on 127.0.0.1
# hotkey = "ctrl+alt+v"       # global shortcut that turns the microphone on and off (default: none)
# approve_words = ["tamam"]   # extra words that mean yes to "Allow?"  (deny_words: extra no)

[decider]
kind = "heuristic"            # heuristic (offline rules) | provider (ask a small, fast model)
# model = "..."; timeout_ms = 800
```

## Architecture

| Crate | Role |
|---|---|
| `veilrig-core` | Types, `Platform`/`Overlay`/`ModelProvider` traits, safety policy, action executor, config, wire types, mock platform |
| `veilrig-platform` | OS backends: X11 in pure Rust (`x11rb`), Windows (Win32), macOS (Core Graphics / Accessibility); clipboard, kill-switch watcher |
| `veilrig-models` | Anthropic, OpenAI-compatible and Gemini providers with SSE streaming + tool use; scripted mock |
| `veilrig-agent` | The streaming agent loop: act-while-streaming, steering, pause/resume, coordinate mapping, image pruning |
| `veilrig-overlay` | Click-through overlay drawn with `tiny-skia`; a native window per OS (X11 SHAPE, Windows layered window, macOS `NSWindow`) with the Stop button |
| `veilrig-voice` | Mic capture, VAD, speech-to-text (OpenAI-compatible / Gemini), spoken control |
| `veilrig-server` | REST + SSE + WebSocket API (`axum`), OpenAPI |
| `veilrig-mcp` | MCP server (stdio + HTTP) |
| `veilrig-sdk` | Typed Rust client |
| `veilrig` | The `veilrig` command-line crate and binary (including `up`, the single-instance lock and start-at-login) |
| `veilrig-ui` | The desktop app (`veilrig-ui`) |

Adding a platform means implementing the `Platform` trait; everything above it (safety, pacing, redaction, agent, APIs) is shared.

## Honest limitations

* **The built-in speech engine is lightly tested on real audio.** The installers include it; a source build needs `--features local-stt`. Either way it needs a downloaded model (see above), adds about 40 MB to the binary, and was measured on one English clip on one machine. Azerbaijani goes through Whisper, which was **not tested on real Azerbaijani speech**. It decodes one thing at a time: while it transcribes a final request, partial transcripts are skipped rather than queued, and speech longer than 30 s is cut at 30 s. Only English (Moonshine) and Whisper-family models are offered; there is no streaming recogniser, so partials re-transcribe the utterance so far.
* **Windows has been tried on a real desktop by the author, but not exhaustively; macOS has not been exercised on a real machine** (see "How far each system is"). Experimental options such as `agent.background_click` are covered only as far as that test went. On Linux only X11 / XWayland is supported; pure-Wayland sessions are not (`doctor` says so).
* **The screen sampler is not video either.** It is one frame a second at most, only while you speak, and it makes little difference to speed (see above).
* **Not literal video streaming.** Skydive feeds a continuous video stream to a natively multimodal model. Veilrig sends a fresh screenshot after each batch of actions (skipping unchanged screens) and executes tool calls as they stream in. It is fast, but it is turn-based, not frame-by-frame.
* **No echo cancellation.** Barge-in raises a threshold and the echo filter compares words, which helps but is not acoustic echo cancellation: on laptop speakers Veilrig can still interrupt itself or miss you. Use headphones for hands-free barge-in, or keep `voice.barge_in = "off"`. Sentences are spoken in order as they complete; synthesising the next one while the current one plays is not done.
* **Voice is speech-to-text based**, not a native audio model. Spoken replies are a separate text-to-speech step (see below), not native audio output, so there is a short delay between the answer and the voice.
* The overlay is opaque and 1-bit-shaped (works without a compositor): no translucency, and the AI cursor's outer edge is slightly jagged. The AI cursor glides between actions but doesn't trace the exact path of the real pointer.
* **`background` is accessibility-only.** There is no way to send synthetic mouse or key events to a window that is not in front on X11 that applications reliably honour, so background mode uses AT-SPI controls and nothing else; apps that do not expose controls cannot be driven in it.
* **Accessibility controls depend on the app.** GTK and Qt apps expose them by default; Electron and Chromium-based apps (including most editors and browsers) often do not unless accessibility is switched on for them, and some apps expose names but no actions. The list is capped (120 controls, under a second) so a huge web page cannot slow the agent down. Without a list, Veilrig falls back to screenshots and pixel clicks.
* Provider integrations are tested against faithful mocked HTTP servers (request shapes, streaming, tool calls, retries), **not against live APIs** in this repository's CI. Please report any provider-specific quirks.

## Troubleshooting

Start with `veilrig doctor` — it reports which of the checks below is failing on your machine, and the desktop app surfaces the same information.

- **macOS permissions missing.** Veilrig needs **Screen & System Audio Recording** (to see the screen), **Accessibility** (to click and type) and, for voice, **Microphone**, all under **System Settings > Privacy & Security**. Veilrig tells you which one is missing; because the installers are not signed with a Developer ID, macOS may ask again after an update, so re-grant them if it stops seeing or controlling the screen. On first run, open the app with right-click > **Open**.
- **Windows SmartScreen / administrator windows.** The installers are not signed yet, so SmartScreen may say "unknown publisher" — choose **More info > Run anyway**. Windows also will not let Veilrig control a program window that runs as administrator unless Veilrig itself runs as administrator too.
- **Linux: Wayland session.** Veilrig controls an X11/XWayland desktop; a pure Wayland session is not supported. If clicks and screenshots do nothing, log into an X11 session instead — `veilrig doctor` says which session type it detected.
- **Voice unavailable / no speech-to-text key.** Speech-to-text is separate from your model: set `OPENAI_API_KEY` (or use Gemini via `GEMINI_API_KEY` / `voice.stt = "gemini"`), point `voice.base_url` at a Whisper-compatible server, or run a local Whisper server and let Veilrig find it. With none of these, voice is unavailable but typed tasks keep working.
- **Linux: no microphone / no spoken replies.** Voice capture shells out to `arecord` (ALSA) or `parecord` (PulseAudio/PipeWire), and spoken replies use `spd-say` or `espeak`. If `veilrig doctor` reports them missing, install your distro's ALSA/PulseAudio utilities and `speech-dispatcher` or `espeak` — typed tasks work without them.
- **Where keys live.** Keys can come from the environment or from `secrets.toml` next to `config.toml` in Veilrig's config directory (`~/.config/veilrig/` on Linux, `%APPDATA%\veilrig\` on Windows, `~/Library/Application Support/veilrig/` on macOS) — never commit that file.
- **Model API key missing or rejected.** Set the key for your provider (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`, or the variable named by `api_key_env` for an OpenAI-compatible endpoint) in the environment Veilrig runs in, and check the key is still valid with the provider.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace      # X11 tests use a nested Xephyr server if installed (never your real desktop)
# The built-in speech engine is a separate, opt-in build; its tests use fakes, except one that
# uses a model you installed (VEILRIG_TEST_MODEL_DIR) and skips itself without one:
cargo test -p veilrig-voice -p veilrig --features veilrig-voice/local-stt
```

## License

MIT
