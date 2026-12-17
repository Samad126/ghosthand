---
description: Run the same checks CI runs (fmt, clippy, tests)
---
Run, in order, stopping at the first failure and fixing it:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`

Report which passed and show the output of any failure.
