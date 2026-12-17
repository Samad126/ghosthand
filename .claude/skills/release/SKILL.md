---
name: release
description: Cut a Veilrig release (version bump, changelog commit, tag). Use when the user asks to release or bump the version.
---
# Release

1. Work on a `chore/release-<version>` branch, never directly on `main`.
2. Bump `version` in `[workspace.package]` **and** in every `veilrig-*` entry of `[workspace.dependencies]`
   in the root `Cargo.toml` (they must all match); run `cargo check` to refresh `Cargo.lock`.
3. Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
4. Commit as `chore: release X.Y.Z`, merge into `main` with `--no-ff`.
5. Tagging (`git tag vX.Y.Z`) and pushing the tag triggers `.github/workflows/release.yml`, which builds
   installers and a draft GitHub release. Only tag/push when the user explicitly says so.
6. Publishing to crates.io (only when the user asks, after `cargo login` by the user): run
   `cargo publish --workspace --dry-run`, then `cargo publish --workspace`. `veilrig-ui` is `publish = false`.
   Publishing is permanent (versions can only be yanked), so never do it unprompted.
