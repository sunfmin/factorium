# 10. Admission and the heavy queue read the host, not a number

Status: accepted; what holds admission is [ADR 0058](0058-admission-holds-a-start-only-on-what-it-takes.md)'s, and what starts beside what runs [ADR 0059](0059-the-heavy-queue-starts-by-learned-cost.md)'s, and how long a landing's gate goes first [ADR 0060](0060-no-command-waits-behind-landings-past-five-minutes.md)'s

## Context

How many workers a host can carry depends on what they run: one building
a large crate takes the machine, ten reading code take little. A
concurrency number is wrong both ways. The load that hurts comes from
heavy commands (builds, test suites, gates), and a time a gate compares
(slimfit's test time) is only true if every gate is measured alike.

## Decision

- Admission is whether one more worker may start now, from the host's readings alone:
  which of them is ADR 0058's.
  The accounts' windows hold a start too.
  No concurrency number.
- The resource `host` is the heavy queue: every gate run, a worker's
  `worker exclusive` (but a `brew upgrade` of nothing newer), a program's `heavy run`. It starts each when the
  host has room (CPU, memory, disk) for its cost (ADR 0059); it never starves the oldest (alone, it waits for `memory_used_max_mib` at most `queue_wait_bound`: ADR 0056), and ends one that holds others up past the hold bound, an urgent issue's too; a worker's `worker hold` never (ADR 0011).
- A run is ended whole, by one path whoever ends it: each step in a
  session of its own, TERM then KILL; an unqueued run's waiter answers `unqueued`.
- Gates first: a gate and a worker's `worker exclusive` run at
  factorium's own priority; heavy work whose time no gate compares runs
  at background priority, its whole process tree: a nice of 10, not Darwin's background band (efficiency cores and throttled disk even when idle), so the CPU goes to a gate before it when they compete, and the run has every core and full disk when the host has room.
- A line move past its bound ([ADR 0063](0063-a-late-line-move-goes-first.md)) goes ahead of workers' and programs' waiting entries, taking the next free slot; a running entry is never cut short for it. Behind it, an urgent issue's ([ADR 0015](0015-an-urgent-issue-halts-the-host.md)). Then a landing's fast gate, oldest first, as many per checkout as it stacks ([ADR 0019](0019-stacked-landing-gates.md)), no cap; but a worker's or program's entry that has waited `landing_first_bound` goes oldest first with them ([ADR 0060](0060-no-command-waits-behind-landings-past-five-minutes.md)).
- The rules are the running daemon's: an entry waiting under replaced rules is passed over until its asker asks again under the daemon's, so it holds none up.
  An entry that leaves unstarted keeps its place for `heavy_keep`: the same worker (or program) asking the same command again within it takes that place, not the back.

## Consequences

- The queue holds the busy share near the limit, and the load it holds
  back shows only in its wait.
- A daemon restart or a client that asks again loses no turn.
