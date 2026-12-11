# 57. A checkout's cap holds no issue its parked workers wait for

Status: accepted. Adds to [ADR 0016](0016-a-checkout-runs-at-most-workers-per-checkout.md)

## Context

A worker whose issue is blocked on another issue is parked behind it
([ADR 0020](0020-an-issue-waits-with-a-why.md)) and stays live: it counts
toward its checkout's `workers_per_checkout`. On 2026-12-07 agent-cli ran 6
live workers of a cap of 6, one parked behind a ready issue of agent-cli
that fixed a gate red on every other landing. The cap held that issue for
74 minutes, until the watch raised the cap: with enough workers parked
behind one ready issue, it never starts.

## Decision

- The cap holds no ready issue that a live worker of its own checkout
  waits for. Past the cap goes only that issue; its worker counts as live.
- Parked workers still count toward the cap: a parked worker runs nothing,
  but takes its place again when it resumes, so leaving them out would let
  issues nothing waits for fill the places they come back to.
- In the order of the ready issues, after the fewest live workers in its
  checkout, one a live worker of its checkout waits for starts before one
  nothing waits for.

## Consequences

- A checkout runs past its cap by at most the issues its parked workers
  wait for, each until it starts and frees them.
- doctor's `capped` never names such an issue; its `live` counts the
  parked workers, as the setting's `what` says.
