# 66. Effects are three crates, not one

Status: accepted

## Context

agent-cli's `crates` rule (`agent-cli help crates`) wants pure crates, one
effect library crate holding `handle(Request) -> Answer`, and a binary
crate whose main file is one line. factorium is split otherwise:

- `crates/domain` is pure: it reads no clock and touches no host.
  `agent-cli doctor` knows a pure crate only by `[package.metadata.flux]`,
  which no crate here has ([ADR 0035](0035-no-flux-scenarios-and-mutation-hold-the-rules.md)),
  so it counts the domain as an effect crate.
- `crates/harness` holds what is known of each harness, its session files
  among it; `crates/host` runs git and the other programs. Neither depends
  on the other.
- `crates/factorium` holds `App`, the one entry every command goes through
  ([ADR 0032](0032-tests-only-at-the-outermost-layer.md)), and the binary,
  whose `crates/factorium/src/main.rs` is the process edge ([ADR 0002](0002-binary-is-the-process-edge.md)).

## Decision

- The split stays, and `agent-cli.toml` declares the departure from `crates`.
- The effects live in `harness`, `host` and `factorium`; the domain stays
  free of them.

Considered, and not taken:

- Fold `harness` into `host`: two unrelated subjects in one crate, and
  doctor would still count two effect crates, the domain the second.
- Mark the domain `[package.metadata.flux]`: it would claim a check that
  nothing runs.

## Consequences

- The departure silences the whole rule: doctor no longer reports
  `crates/factorium/src/main.rs` either, whose shape ADR 0002 decides, nor a further effect crate.
- If factorium adopts Flux, or doctor learns of a pure crate without it,
  this is decided again.
