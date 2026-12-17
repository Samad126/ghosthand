---
description: Verify the current branch, then merge it into main
---
1. Make sure the current branch is not `main` and the working tree is clean (commit any pending work first).
2. Run `/check` (fmt, clippy, tests). Stop and report if anything fails.
3. `git checkout main && git merge --no-ff <branch> -m "Merge <branch>"`.
4. Report the merge commit. Do NOT push and do NOT delete the branch unless the user asks.
