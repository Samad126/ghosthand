#!/usr/bin/env bash
# PreToolUse hook: refuse edits and commits while on main; work belongs on its own branch.
branch=$(git -C "${CLAUDE_PROJECT_DIR:-.}" rev-parse --abbrev-ref HEAD 2>/dev/null)
input=$(cat)
if [ "$branch" = "main" ]; then
  case "$input" in
    *'"Bash"'*)
      # only guard commits made directly on main
      case "$input" in *'git commit'*) ;; *) exit 0 ;; esac ;;
  esac
  echo "You are on main. Create a branch first (git checkout -b feat/<name>); merge to main when finished (/finish-branch)." >&2
  exit 2
fi
exit 0
