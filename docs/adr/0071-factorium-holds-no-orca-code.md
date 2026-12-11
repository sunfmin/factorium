# 71. factorium holds no Orca code

Status: accepted

## Context

ADR 0070 moved worktrees and terminals behind a backend CLI, yet factorium
kept its own Orca client: a `backend` of `orca` bypassed the CLI and called
`orca` directly, and what factorium said (refusals, doctor's fixes, docs)
named Orca where the backend was meant.

## Decision

- `crates/host/src/backend.rs` holds the client and the types its answers
  are read into (`Term`, `Delivery`, `Listed`). Nothing in factorium calls
  `orca`: a `backend` of `orca` is an ordinary program name, failing the
  contract as any other does; a host on Orca sets `factorium-orca`.
- What factorium says names the backend: a failed backend call is refused
  as `backend`; doctor's fixes name the configured backend's command
  (`<backend> terminal close --handle …`).
- One grace after a delivery that saw no turn start, whatever the backend:
  the session's own file confirms the prompt.
- Text about the Orca app itself stays: the harnesses' hooks that report a
  session's state to Orca's app where it installed them (a no-op elsewhere),
  and the memory guard of Orca's studio.
- What records no backend still opened on `factorium-orca`, while a host
  holds worktrees opened before backends were recorded.

## Consequences

- The scenarios' fake backend answers the contract itself
  (`crates/factorium/tests/scenarios/fixture/backend.rs`), and truefit's `backend`
  and `backend-claude` stand-ins hold it to the host's real backend. What only
  Orca does (its selectors, its retries, the tabs it keeps after a reboot) is
  `factorium-orca`'s to handle and test, not factorium's.
