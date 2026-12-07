# 59. The heavy queue starts commands by the CPU each is learned to take

Status: accepted. Replaces the settle of [ADR 0010](0010-admission-and-the-heavy-queue.md), and [ADR 0051](0051-past-the-load-bound-nothing-starts-not-even-alone.md) and [ADR 0052](0052-the-load-bound-holds-only-while-the-cpu-is-busy.md)

## Context

A start shows in the CPU reading only after a while, so the queue started
one command per settled reading: 30 s after the last start, or 5 s on an
idle CPU. How many ran at once followed that rate, not the CPU. Over 24
hours on 18 cores, 2.67 ran at once while 11.3 waited, with the CPU mostly
40-50% busy; the settle held the head of the line 39% of the time, the CPU
28%, the load average 20%.

## Decision

- Each heavy command has a cost in cores: the CPU time of its last 5
  measured runs over their time, the same command in the same checkout (a
  program's, in the same directory). With no run to learn from, it is 4.
- A run's CPU time is what the kernel counts for its shell and every
  process waited for under it. What launchd starts for it (a simulator) is
  not in it, only in the reading. A run ended early is not measured.
- The first of the line starts beside what runs while the CPU read, the
  cost of each command started since that reading and its own cost stay at
  or under `cpu_busy_max` (90%). Then the next may, at once, in line order.
- The CPU is read over 5 s, not a minute. A reading is taken after a start
  once its whole window is: until then that start counts its whole cost.
- Memory and disk hold a start as before. With nothing running the first
  starts whatever the CPU; only `memory_used_max_mib` holds it, for
  `queue_wait_bound` at most ([ADR 0056](0056-a-red-names-the-host-s-memory-guard-s-kills.md)).
- The load average holds nothing. The CPU at its bound already stops
  starts, and the load past it here is the same work: runnable threads and
  quick spawning, with 1-2 threads in uninterruptible waits. It is still
  kept with each run's readings.

Turned down: keeping the settle; a 1-2 s window read again at each start,
which still lags a build's ramp; and no guard, which ran nine builds to 92%.

## Consequences

- An urgent command has no room when its cost does not fit, and the halt
  ([ADR 0015](0015-an-urgent-issue-halts-the-host.md)) cuts others short for it then.
- A command that costs more than the bound leaves waits for the CPU to
  empty, and the line waits behind it: no later one passes it.
- A cost is a mean: commands that peak together can pass the bound for a
  while, and nothing more starts until they fall back.
- Reasons kept as `settle` and `load` are read as `room` and `cpu`.
