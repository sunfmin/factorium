# 60. No worker's command waits behind landings' gates past five minutes

Status: accepted. Bounds the landing-first rule of [ADR 0010](0010-admission-and-the-heavy-queue.md)

## Context

A landing's fast gate went ahead of every worker's and program's waiting
heavy command, with no bound: `starve_bound` (4 h) moved one only ahead of
other commands, never of a landing's gate. And since [ADR 0019](0019-stacked-landing-gates.md)
a checkout stacks its landings with no cap, so their gates come without end.
Measured over the 24 hours to 2026-12-07 on factorium's host, from the heavy queue's queued and started times: 1330 of 1866
worker commands (71%) were overtaken by at least one landing's gate queued
after them, 4563 such pairs.

## Decision

- A landing's gate still goes ahead of workers' and programs' commands
  waiting for `host`, until one has waited `landing_first_bound` (300 s by
  default). Then that one goes oldest first with the landings' gates: ahead
  of each queued after it, behind each queued before it.
- It stays behind a line move past its bound and an urgent issue's entry.
- `landing_first_bound` is a setting of its own; `starve_bound` is kept,
  unchanged, for the shortest-hold-first order of named resources
  ([ADR 0011](0011-resources-queue-shortest-hold-first.md)), whose holds run
  for hours and would lose that order at five minutes.
- Doctor says of a command behind a landing's gate `a landing's gate, until
  it has waited 5 min`, and of a landing's gate behind such a command
  `waiting past the landing-first bound`.

Turned down: strict oldest first, which delays work already done behind
work not yet done; and landings first without a bound, as before.

## Consequences

- A landing waits at most the bound for each older command, then for the
  commands that waited past it.
- Set the bound very high to have landings first as before.
