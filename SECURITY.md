# Security policy

## Supported versions

Only the latest release receives security fixes.

## Reporting a vulnerability

Please **do not open a public issue**. Report it privately through GitHub:
**Security > Report a vulnerability** on https://github.com/Samad126/ghostwright/security/advisories/new

Include what you found, how to reproduce it, and the version. You can expect an acknowledgement within
a few days. Fixes are released as a new patch version and credited to you unless you prefer otherwise.

## Scope notes

Ghostwright controls your mouse, keyboard and screen by design, and can expose a local API (REST, SSE,
WebSocket, MCP). Reports about that API being reachable without authentication, leaking the saved API
key (`secrets.toml`), or the updater accepting a tampered download are in scope.
