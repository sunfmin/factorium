# 53. A resource that can die declares its probe and its repair

Status: accepted. Adds to [ADR 0011](0011-resources-queue-shortest-hold-first.md)

## Context

On 2026-12-04 the host's Docker, a colima VM, died twice while `colima
list` still said `Running`. Both times the first sign was a red, a
worker's, then a landing's gate, which blames the landing for the host.
The queue already holds an entry for a full resource; one not there is
held alike.

## Decision

- A named resource may declare a `probe`, a shell line exit 0 while it is
  up, and a `repair`, one that brings it back (`settings --resource`).
- Each tick runs every probe before the lines ask for their gates. One
  failing makes its resource down: the heavy queue passes over every
  waiting entry that asks for it, as for a full one. Entries already
  running are left alone.
- A down resource's repair runs beside the ticks, once in a down episode,
  after 3 failed probes in a row (a pass starts the count again; the down
  record keeps it across a restart), while an entry waiting in the queue
  asks for it, its daily window open, and no running entry holds it: the
  holder may be using it, and only the watch can judge that.
- doctor names a down resource while an entry so asks for it or holds it.
  Else it stays down quietly, its probes still run and counted, so the
  next to ask waits for no new count.
- factorium never stops a resource that is up: that is the owner's, by
  hand (`colima stop`).

### Three failed probes before a repair

On 2026-12-07 `docker` was repaired 14 times, 13 on the first failed
probe, each for "it ran past 10 s", on a loaded host. One timeout does not
tell a dead VM from a busy host, and a repair of a Docker only slow ends
every container: four red gates that day. A timeout and a refused
connection count alike (else factorium would read a probe's exit), and
the probe's limit stays (a longer one slows each tick on a dead Docker).

### Only while an entry waits for it

The owner wants colima's VM (up to 12 GB) off while nothing needs it; a
repair whenever it was down started it again. The need is an entry
waiting, which the queue already knows, not a checkout with open issues
whose gate names it, nor a setting per resource. A start takes under a
minute, which a waiting gate does not count in its limit.

## Consequences

- A gate that names a resource with a probe never runs while it is down:
  its limit starts once it holds the resource (ADR 0011).
- A repair that ran and left it down is the watch's: no second one in the
  episode, so a broken repair does not loop.
- A command that uses such a resource must ask for it (`worker exclusive
  --resource docker`): nothing else starts it, or holds the command while
  it is down.
