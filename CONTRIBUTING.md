# Contributing to Ghostwright

Thanks for helping! Ghostwright is 100% Rust (an optional Python sidecar is allowed only for small ML models).

## Setup

```bash
git clone https://github.com/Samad126/ghostwright && cd ghostwright
cargo build
```

On Linux the tests need `xserver-xephyr`, `x11-utils` and `pkg-config`.

## Workflow

1. Branch from `main`: `feat/<name>`, `fix/<name>`, `chore/<name>` or `ci/<name>`.
2. Make small commits in [Conventional Commits](https://www.conventionalcommits.org/) style
   (`feat(ui): ...`, `fix(update): ...`).
3. Before opening a pull request, run what CI runs:

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. Open a PR and say what you changed and how you tested it. Be clear about Windows/macOS code that was
   only compiled, not run.

## Guidelines

- Keep OS-specific code behind `cfg` in the platform/overlay/voice crates.
- New capabilities should be available through the API, not only the CLI or UI.
- Never commit secrets or API keys.

By contributing you agree your work is licensed under the project's MIT license.
