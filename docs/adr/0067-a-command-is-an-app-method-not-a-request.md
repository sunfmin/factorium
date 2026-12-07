# 67. A command is a method of `App`, not a `Request`

Status: accepted

## Context

agent-cli's `handle` rule (`agent-cli help handle`) wants each command to be
a variant of a serde `Request` in a pure crate, answered by one function
`handle(Request) -> Answer` in the effect crate. What that buys is a second
transport: a server takes the same JSON the command line parses to.

factorium has the one entry the rule is after, in another shape:

- `crates/factorium/src/cli.rs` parses a command into a clap type and turns
  it into its one `App` call ([ADR 0002](0002-binary-is-the-process-edge.md)).
- The scenarios call the same `App` methods, with typed arguments
  ([ADR 0032](0032-tests-only-at-the-outermost-layer.md)).
- It has no server and serves one host. An issue that goes to another host
  goes through a pipe the owner chooses ([ADR 0048](0048-factorium-carries-no-transport.md)).

## Decision

- Commands stay methods of `App`, and `agent-cli.toml` declares the
  departure from `handle`.

Considered, and not taken:

- A `Request` in `crates/domain`, with `handle` matching on it: each command
  is then declared in the clap type or its `Request`, in the match and in
  `App`, for JSON that nothing sends. `agent-cli doctor` would still not see
  it: it knows a pure crate only by `[package.metadata.flux]`, which no crate
  here has ([ADR 0035](0035-no-flux-scenarios-and-mutation-hold-the-rules.md)).
- `handle` in place of `App`'s methods: every scenario is rewritten to build
  a `Request`, and tests nothing it does not test now.

## Consequences

- A new command is its clap type, its arm in `Top::answer` and its `App` method.
- No command can be sent to factorium as JSON. If factorium is to be served
  (agent-cli's `serve`), this is decided again: a server needs the `Request`.
