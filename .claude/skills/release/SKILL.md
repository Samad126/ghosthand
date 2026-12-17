---
name: release
description: Cut a Ghostwright release (version bump, changelog commit, tag). Use when the user asks to release or bump the version.
---
# Release

1. Work on a `chore/release-<version>` branch, never directly on `main`.
2. Bump `version` in `[workspace.package]` and the `ghostwright-core` entry of `[workspace.dependencies]` in
   the root `Cargo.toml` (they must match); run `cargo check` to refresh `Cargo.lock`.
3. Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
4. Commit as `chore: release X.Y.Z`, merge into `main` with `--no-ff`.
5. Tagging (`git tag vX.Y.Z`) and pushing the tag triggers `.github/workflows/release.yml`, which builds
   installers and a draft GitHub release. Only tag/push when the user explicitly says so.
