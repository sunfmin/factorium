# 63. A line move past its bound goes ahead of workers' commands queued before it

Status: accepted. Says why the first rank of [ADR 0010](0010-admission-and-the-heavy-queue.md)'s order holds

## Context

Every heavy command waiting for `host` but an urgent issue's or a landing's
gate shares one rank: shortest declared hold first, oldest first. A cut
and a worker's `worker exclusive` declare none, so a cut queued after a
worker's command starts after it.

Yet workers' commands start after cuts
queued later than them every day. Measured over the 24 hours to
2026-12-07 on factorium's host, from the heavy queue's queue and start
events: 511 worker commands started after a cut queued later than them,
and each of these cuts had started past its bound (89 of the 288 cuts that
day, 74 of them asked already past it). A cut within its bound overtook
none. The queue keeps an entry's first place when its asker asks again
under new rules, so the measure counts from the first ask.

## Decision

- Kept: a line move (promotion, cut) past its bound goes ahead of every
  worker's and program's waiting command, however long they have waited.
  Its bound is what the line promises every landing: promoted within
  `promotion_bound`, cut within `cut_bound`. Workers' commands queue
  without pause, so a move that only waited its turn could miss its bound
  without limit; a worker's command it passes waits one run more.
- Within its bound a line move keeps its own place in the order: it
  passes no worker's command queued before it.

Turned down: no rank for a late move, which lets a busy host hold a
release back without limit; and a bound on how long a command may wait
behind late moves, as ADR 0060 gives landings' gates: late moves come one
per checkout and bound, not without end as stacked landings do.

## Consequences

- On a busy day, a worker's command waits behind most late cuts asked
  while it waits.
- A cut asked already past its bound goes first at once, so a bound
  reached while the checkout was busy costs the waiting workers, not the
  release.
