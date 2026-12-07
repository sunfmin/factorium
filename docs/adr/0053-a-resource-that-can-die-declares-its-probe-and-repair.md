# 53. A resource that can die declares its probe and its repair

Status: accepted. Adds to [ADR 0011](0011-resources-queue-shortest-hold-first.md)

## Context

On 2026-12-04 the host's Docker, a colima VM, died twice while `colima
list` still said `Running`. Its hostagent's process outlived the VM's,
so nothing in colima's own answer changed. Both times the first sign was
a red, a worker's, then a landing's gate. The second time the watch
restarted it 78 minutes after the VM's process exited.

A gate red for a dead Docker blames the landing for the host. The queue
already holds an entry for a full resource; one not there is held alike.

## Decision

- A named resource may declare a `probe`, a shell line exit 0 while it is
  up, and a `repair`, a shell line that brings it back (`settings
  --resource docker --slots 8 --probe 'docker info' --repair 'colima stop
  --force; colima start'`). They live with its slots in the host's
  settings.
- Each tick runs every probe before the lines ask for their gates, each
  within a bound (`settings --help`). One failing makes its resource down; the heavy queue keeps
  the resources down and passes over every waiting entry that asks for
  one (`waits for docker, which is down: …`), as it passes over one
  waiting for a full resource. Entries already running are left alone.
- A down resource's repair runs beside the ticks, once in a down episode,
  after 3 failed probes in a row (one a tick; a pass starts the count
  again; the down record keeps it across a restart), while no running
  entry holds it: the holder may be using it, and only the watch can judge
  that. A restart of the daemon waits for the repair to end.
- doctor names a down resource from its first tick down: since when, what
  its probe said, its repair's state (with how many of the 3 probes have
  failed), how many wait, until a tick's probe finds it up.

### Three failed probes before a repair

On 2026-12-07 `docker` was repaired 14 times, 13 on the first
failed probe, each for "it ran past 10 s", while the host's load was often
over 50 on 18 cores. One timeout does not tell a dead VM from a busy host;
both happen (the 14th went from "it ran past 10 s" at 21:33 to "Cannot
connect to the Docker daemon" at 21:46).

A repair of a Docker only slow ends every container on the host: four red
gates of another repo that day ended within a minute of one. So a timeout
and a refused connection count alike (telling them apart would make
factorium read a probe's exit), and the probe's limit stays (a longer one
makes each tick wait longer on a dead Docker), at the cost of two ticks
more before a dead VM's repair.

## Consequences

- A gate that names a resource with a probe is never run while it is down:
  it waits, and its limit starts once it holds the resource (ADR 0011).
- A repair that ran and left it down is the watch's: no second repair in
  the episode, so a broken repair does not loop.
- A worker's command that uses Docker without asking for it
  (`worker exclusive --resource docker`) is not held; only what asks is.
