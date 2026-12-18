# 13. Agents that run commands in a sandbox

Status: accepted

## Decision
- An agent's sandbox may not be allowed to write pithio's home (Codex on Windows grants its sandbox read access only).
  A pithio process that cannot write the home keeps its originals and log in `<home>/sandbox` instead, and every
  reader (recovery, stats, audit, the dashboard) reads both places. A process that can write the home works as before.
- `<home>/sandbox` holds data only: originals, their shortened views and expiries, and the savings log. Settings
  (`config.json`, which names the programs the MCP gateway starts), pause flags and approval records stay in the home
  and are never read from `sandbox`.
- `pithio setup codex` adds `<home>/sandbox`, and nothing else of pithio's, to Codex's
  `sandbox_workspace_write.writable_roots`; `pithio remove codex` takes it out. The rest of Codex's `config.toml` is
  kept byte for byte, and a form pithio does not edit (a dotted key, an inline table) is left alone with a message.
- `pithio doctor` fails when Codex runs with a sandbox that cannot write `<home>/sandbox`, because pithio then passes
  every output through unchanged and saves nothing.

## Why
- Letting the sandbox write the whole home would let a command in the sandbox change `config.json` and so start any
  program outside the sandbox the next time the gateway runs. A data-only folder keeps that boundary.
- What a sandboxed command can still do (change or delete stored originals and log lines) it could already do to the
  project's own files; `pithio audit` finds a changed original by its hash.
