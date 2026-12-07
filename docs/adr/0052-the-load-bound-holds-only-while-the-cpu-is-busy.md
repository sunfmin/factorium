# 52. The load bound holds only while the CPU is busy

Status: accepted. Replaces the rule of [ADR 0051](0051-past-the-load-bound-nothing-starts-not-even-alone.md)'s load bound; for the heavy queue alone since [ADR 0058](0058-admission-holds-a-start-only-on-what-it-takes.md)

## Context

ADR 0051 holds every start while the last minute's load average is past
`load_max` (100% of the cores). macOS counts in that load threads that
wait on no core: on I/O, in kernel waits. On a host shared with other
users' sessions and daemons, an 18-core host read a load of 26-33 with the
CPU 73-87% idle and no heavy command running. The queue started nothing
for minutes at a time; the heavy queue held most of each checkout's issue
time (14 of 34 hours on one, 7.2 of 8.9 on another) against 2.4 and 0.2
hours of commands run.

A thread waiting for a core leaves no core idle. With half the CPU idle,
a load past the cores is not waiting for one, and crowds no gate's time.

## Decision

- The load bound holds a start only while the CPU is also busier than
  half of `cpu_busy_max`, the mark at which the queue's settle shortens
  (`heavy_settle_idle`, ADR 0010). Admission, the queue beside what runs,
  and the oldest with nothing running (`calm`) all read it so.
- Starts stay one per settled reading (ADR 0010): no load that falls
  starts the queue all at once beyond that.
- The model (`models/HeavyQueue.tla`) is unchanged: it reads `calm` and
  `room` as given.

## Consequences

- On an idle CPU the queue starts as on any idle reading, whatever the
  load average says; the case ADR 0051 met (load 33-62 with the CPU
  32-73% busy) is still held where the CPU is past half of `cpu_busy_max`.
- A load past the bound with the CPU at most half busy shows in a held
  start's reason no more; the entry's `start_load` keeps both readings.
