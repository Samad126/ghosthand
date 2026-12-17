---
description: Start a new work branch from main
argument-hint: <type>/<short-name>  e.g. feat/wayland
---
Create the branch `$ARGUMENTS` from an up-to-date `main` (`git checkout main && git checkout -b $ARGUMENTS`).
The name must start with feat/, fix/, chore/ or ci/. Refuse if the working tree is dirty, and say so.
