# Cross-platform rules

- Gate OS code with `#[cfg(target_os = "...")]`; keep a stub or clear error for unsupported systems.
- Linux needs X11 (Xephyr is used in tests). Wayland is not supported.
- macOS desktop is in points, not pixels; Windows overlay is translucent; macOS overlay is
  experimental behind `GHOSTWRIGHT_MAC_OVERLAY=1`.
- Don't claim a Windows/macOS behaviour works unless CI exercised it; say "compiles and unit-tested".
- Installers live in `packaging/`; release logic in `.github/workflows/release.yml`.
