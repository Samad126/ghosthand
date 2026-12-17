---
name: add-platform-backend
description: Add or change OS-specific behaviour (screen, input, windows, overlay, audio) in Ghostwright. Use when touching ghostwright-platform, ghostwright-overlay or ghostwright-voice.
---
# Adding OS-specific behaviour

1. Look at how the existing Linux, Windows and macOS modules implement the same trait in
   `crates/ghostwright-platform/src` and mirror the structure.
2. Gate with `#[cfg(target_os = "...")]`; every OS must still compile (CI builds all three).
3. Put parsing/maths in pure functions and unit-test them, since Windows/macOS code can't be run locally.
4. Update the "How far each system is" table in `README.md` if support changes.
5. Run `/check`. Be honest in the PR/commit about what was only compiled vs. actually run.
