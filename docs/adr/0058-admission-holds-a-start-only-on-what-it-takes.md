# 58. Admission holds a worker's start only on what the start takes

Status: accepted. Replaces what [ADR 0010](0010-admission-and-the-heavy-queue.md), [0051](0051-past-the-load-bound-nothing-starts-not-even-alone.md) and [0052](0052-the-load-bound-holds-only-while-the-cpu-is-busy.md) say of admission; the heavy queue's bounds are [ADR 0059](0059-the-heavy-queue-starts-by-learned-cost.md)'s

## Context

Admission held a worker's start on the CPU's busy share, the load average,
the workers' share of the CPU and a heavy command waiting its turn past
`queue_wait_bound`. A worker's start uses none of these: its session reads
and writes code, and its heavy commands go through the heavy queue, which
bounds them itself.

Over the 24 hours to 2026-12-07 09:57, admission was held for 18.4: 12.2 by
the queue's wait, 4.6 by the load, 1.5 by the CPU. A median of about 40
issues stood ready meanwhile, with the CPU mostly 40-50% busy. A slow queue
had become half a day of no starts.

## Decision

- Admission holds a worker's start only on the host's memory
  (`memory_free_min`, `memory_used_max_mib`) and disk (`disk_floor_gib`).
  Beside it, `workers_per_checkout` bounds each checkout
  ([ADR 0016](0016-a-checkout-runs-at-most-workers-per-checkout.md)).
- Heavy commands queue, workers do not: the queue's wait, the CPU and the
  load hold no worker's start. The setting `workers_cpu_share` is gone.
- An urgent issue's start is held by the same floors as any other; urgent,
  it goes first ([ADR 0015](0015-an-urgent-issue-halts-the-host.md)).

Keeping the holds, or only the CPU's and the load's, was turned down: a
worker's CPU shows only through its heavy commands, which the queue bounds.

## Consequences

- More workers may wait in the heavy queue at once; what they do between
  heavy commands goes on.
- One worker that takes too much outside the queue is still found hot
  (`worker_cpu_share`).
- doctor's `unstarted` names memory, disk or the kit, never the queue, the
  CPU or the load; its `reading` is the host's, with nothing left out.
