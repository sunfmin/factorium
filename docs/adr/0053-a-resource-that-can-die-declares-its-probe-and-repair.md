# 53. A resource that can die declares its probe and its repair

Status: accepted. Adds to [ADR 0011](0011-resources-queue-shortest-hold-first.md)

## Context

On 2026-12-04 the host's Docker, a colima VM, died twice while `colima
list` still said `Running`. Its hostagent's process outlived the VM's,
so nothing in colima's own answer changed. Both times the first sign was
a red: a worker's runs, then a landing's gate in a sample that needs
Postgres. The second time the VM's process exited at 21:31 and the watch
restarted it at 22:49, 78 minutes later.

A gate red for a dead Docker blames the landing for the host. The queue
already holds an entry for what it asks (a full resource); a resource
that is not there is held the same way.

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
  while no running entry holds it; a restart of the daemon waits for it to
  end. Held, it waits for the holder: the holder may be using it, and only
  the watch can judge that.
- doctor names a down resource from its first tick down: since when, what
  its probe said, its repair's state, how many wait. The finding goes when
  a tick's probe finds it up.

## Consequences

- A gate that names a resource with a probe is never run while it is down:
  it waits, and its limit starts once it holds the resource (ADR 0011).
- A repair that ran and left it down is the watch's: no second repair in
  the episode, so a broken repair does not loop.
- A worker's command that uses Docker without asking for it
  (`worker exclusive --resource docker`) is not held; only what asks is.
