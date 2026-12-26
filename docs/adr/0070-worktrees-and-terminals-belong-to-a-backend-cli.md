# 70. Worktrees and terminals belong to a pluggable backend CLI

Status: accepted

## Context

factorium used Orca directly for git worktrees (workers and line jobs) and
terminals (workers, watch, owner chat). That tied factorium to one macOS app
and blocked Rex server (Linux, headless) or other multiplexers without
backend-specific code inside factorium.

As accounts belong to `stablehand` (ADR 0009), worktrees and terminals belong
to a standalone CLI behind one contract.

## Decision

- factorium calls a **backend CLI** named by host setting `backend`
  (unset/empty defaults to `"factorium-rex"`, or `"factorium-orca"` / any
  `PATH` program implementing the contract). factorium carries no Orca- or
  Rex-specific code or settings.
- Two standalone CLIs implement the contract:
  - `factorium-orca`: delegates worktrees and terminals to `orca`.
  - `factorium-rex`: manages worktrees via `git worktree` under
    `$XDG_DATA_HOME/factorium-rex/worktrees/<checkout>/<name>` and terminals
    via `rex`; Rex config (`FACTORIUM_REX_SERVER`) stays in `factorium-rex`.
- **Smooth switching**: each worker, watch, and owner chat records its backend.
  Changing `backend` applies to new sessions; in-flight sessions and existing
  worktree paths route to the backend that opened them; none recorded:
  `"factorium-orca"` (opened on Orca).
- **Startup and rules**: daemon startup checks `git` and the configured
  `backend` on `PATH`; `crates/factorium/src/session/worker_rules.md` names
  the configured backend for extra worktrees.

### Backend CLI contract

Each call factorium makes, its flags and the answer read, is in
`factorium help backend` (`crates/factorium/src/backend.md`), their one home.
Commands emit one JSON object on stdout (exit 0) or `{"error": "…"}`
(non-zero). A backend also has `doctor` and `--version`, for people and
factorium's fixes; factorium calls neither.

### Rex backend semantics (`factorium-rex`)

- `screen` checks `process` (`not_found` or non-null `last_exit` -> `exited`)
  and `format` (`format: "text", trim: true`, tail `--lines`).
- `ready` polls `process`, `program_status` (OSC 7501 `idle` fast path), and
  `format` (screen stability) up to `--timeout`.
- `press` sends raw bytes via `rex send` and settles (`idle` fast path).
- `deliver` sends optional `--interrupt`, then `rex send` + enter; returns
  `submitted` when `program_status` is `working`, else `queued` (outbox
  confirms the turn from the harness session file).

## Consequences

- factorium runs on any host with a conforming backend CLI (macOS with Orca or
  Rex, Linux with Rex, or other multiplexers).
- Existing SQLite databases with Orca handles work via `factorium-orca`
  without migration.
- `crates/host/src/backend.rs` holds the client (ADR 0071).
