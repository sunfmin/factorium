# 57. Worktrees and terminals belong to a pluggable backend CLI

Status: accepted

## Context

factorium used Orca directly (`crates/host/src/orca.rs`) for two jobs: managing
git worktrees (for workers and for line jobs such as landing, promotion, cut and
idle work) and managing interactive terminals (for workers, the watch, and the
owner chat). That coupled factorium to one macOS desktop app and prevented
running on Rex server (including Linux or headless hosts) or any other
multiplexer without adding backend-specific code to factorium itself.

Just as accounts belong to `stablehand` (ADR 0009), worktree and terminal
management belongs to a standalone CLI behind one contract.

## Decision

- factorium talks to a pluggable **backend CLI** named by the host text setting
  `backend` (unset / empty defaults to `"factorium-rex"`, or `"factorium-orca"`
  / any program on `PATH` implementing the contract below). factorium carries
  no Orca- or Rex-specific code or settings.
- Two standalone MoonBit CLIs built with `tide-cli` implement this contract and
  are published to `sunfmin/tap`:
  - `factorium-orca`: delegates both worktrees and terminals to `orca`.
  - `factorium-rex`: manages worktrees with pure `git worktree` under
    `$XDG_DATA_HOME/factorium-rex/worktrees/<checkout>/<name>` (plus lightweight
    metadata JSON for `name`, `comment`, and `pid`) and manages terminals on a
    Rex server via `rex`. Rex-specific configuration (such as the `-S` server
    target via `FACTORIUM_REX_SERVER` or its own config) belongs solely to
    `factorium-rex`.
- **Smooth switching**: each worker, watch session, and owner chat records the
  backend program name that opened it (missing or empty defaults to
  `"factorium-rex"`). Changing `backend` applies to newly opened worktrees and
  terminals while in-flight sessions continue to be read, delivered to, and
  closed through the backend that opened them. Worktree operations on an
  existing path route to the backend that owns it.
- **Startup and worker rules**: daemon startup checks `git` and the configured
  `backend` program on `PATH` (rather than hardcoding `orca`). `worker_rules.md`
  names the configured backend for any extra worktree a worker creates.

### Backend CLI contract

Every command prints one JSON object on stdout (exit 0) or `{"error": "…"}`
(non-zero exit), per `tide-cli`'s output contract. Every backend also implements
`doctor` and `--version`.

#### Worktree commands

- `worktree create --repo <path> --name <name> --branch <branch> --rev <sha> --comment <text>`
  -> `{"path": "<worktree-path>"}`
- `worktree list`
  -> `{"worktrees": [{"path": "...", "name": "...", "comment": "..."}]}`
- `worktree set --path <path> [--name <name>] [--comment <text>]`
  -> `{"ok": true}`
- `worktree remove --path <path>`
  -> `{"ok": true}`
- `worktree clear --path <path>` (closes all terminals in that worktree)
  -> `{"ok": true}`

#### Terminal commands

- `terminal open --dir <path> --title <title> --command <line> [--group <name>]`
  -> `{"handle": "<handle>"}`
  - factorium passes `--group factorium:<checkout>` for workers and
    `--group factorium` for the watch and owner chat. `factorium-rex` maps
    `--group` to the Rex session name and creates the window with
    `--focus=false`; `factorium-orca` accepts and ignores `--group`.
- `terminal ready --handle <handle> [--timeout <secs>]`
  -> `{"ok": true}`
- `terminal send --handle <handle> --text <text>` (types text + Enter)
  -> `{"ok": true}`
- `terminal press --handle <handle> --key <key>` (raw key, no Enter, short settle)
  -> `{"ok": true}`
- `terminal deliver --handle <handle> --text <text> [--interrupt <key>]`
  -> `{"delivery": "submitted" | "queued"}`
- `terminal screen --handle <handle> [--lines <n>]`
  -> `{"status": "running", "lines": ["..."]}` or `{"status": "exited"}`
  (non-zero exit or timeout maps to `Term::Unreadable` in factorium)
- `terminal list`
  -> `{"terminals": [{"handle": "...", "title": "..."}]}`
- `terminal close --handle <handle>`
  -> `{"ok": true}`
- `terminal run --dir <path> --title <title> --command <line> [--group <name>] [--timeout <secs>]`
  -> `{"exit_code": <int|null>, "timed_out": <bool>, "output": "<text>"}`
  - Runs a background line job (`landing`, `promotion`, `cut`, `idle`) directly inside a non-focused backend terminal window so the owner can watch live output and cancel it via `Ctrl+C` or closing the tab; excluded from `terminal list`.

### Rex backend semantics (`factorium-rex`)

- `screen` checks `com.superlogical.terminal.process` (`not_found` or non-null
  `last_exit` -> `{"status": "exited"}`) and `com.superlogical.terminal.format`
  (`format: "text", trim: true`, tail `--lines`).
- `ready` polls `process`, `com.superlogical.terminal.program_status` (OSC 7501
  `idle` fast path), and `format` (screen stability) up to `--timeout`.
- `press` sends raw bytes via `rex send` and settles briefly (using OSC 7501
  `idle` as fast path when reported).
- `deliver` sends optional `--interrupt` + settle, then `rex send` + `rex
  send-key enter`. If `program_status` reports `working`, it returns
  `submitted`; otherwise it returns `queued`, and factorium's outbox confirms
  the turn from the harness's session file.

## Consequences

- factorium works on any host with a backend CLI implementing the contract
  (macOS with Orca or Rex, Linux with Rex, or future multiplexers like tmux).
- Existing SQLite databases with Orca handles continue working through
  `factorium-orca` without data migration.
- `crates/host/src/orca.rs` is replaced by a generic backend client in
  `crates/host`, and scenario stand-ins implement the backend CLI contract.
