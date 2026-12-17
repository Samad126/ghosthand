#!/usr/bin/env bash
# PostToolUse hook: after Claude edits a .rs file, format the workspace.
input=$(cat)
case "$input" in
  *'.rs"'*) cargo fmt --all >/dev/null 2>&1 || true ;;
esac
exit 0
