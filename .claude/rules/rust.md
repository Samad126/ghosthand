# Rust rules

- Edition 2021, MSRV 1.89 (`rust-version` in the workspace `Cargo.toml`). Don't use newer features.
- Share dependency versions through `[workspace.dependencies]`; crates use `dep.workspace = true`.
- Errors: `thiserror` for library crates, `anyhow` only in binaries (`ghostwright-cli`, `ghostwright-ui`).
- Async runtime is tokio; use `async-trait` for async traits. Never block the runtime with sync I/O or
  `std::thread::sleep` inside async code.
- Logging goes through `tracing`, not `println!` (the CLI's user-facing output is the exception).
- Clippy is `-D warnings` in CI; fix lints instead of adding `#[allow]` unless justified in a comment.
- Pure logic goes in testable functions; test it with unit tests. Use `ghostwright-core::mock` for
  desktop-free tests of the agent.
