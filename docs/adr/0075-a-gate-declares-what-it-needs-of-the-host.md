# 75. A gate declares what it needs of the host

Status: accepted. Beside [ADR 0053](0053-a-resource-that-can-die-declares-its-probe-and-repair.md)

## Context

A gate may need of the host what no tree brings: pstack-cli's needs an
ffmpeg with the `drawtext` filter, which Homebrew's `ffmpeg` lacks and
`ffmpeg-full` has. On a host without it every landing of the checkout was
red inside the gate: each worker was sent back to mend a change with nothing
wrong in it, and nothing said what the host lacked. The repo could say it
only in a comment.

## Decision

- `[gate.needs]` in `factorium.toml` names each need and the command that
  checks it: exit 0 where the host has it, else it says how to fix it. The
  repo knows what its gate needs, so the repo declares it.
- Before a gate, each check runs in the gate's tree. One that fails is the
  host's lack: the gate does not run, so nothing is red and no worker is
  told. Its landing or promotion waits, as for a resource that is down, and
  is checked again until the host has it.
- doctor names each lack with what its check said, for the watch, and names
  no stall of that checkout beside it.
- The checks run beside the ticks, outside the heavy queue: they take
  seconds, and a gate that cannot run should hold no place in the line.
- Run by hand (`worker gate`, `promote`) the gate is refused, `host_lacks`:
  the caller is there to read it.

### Not a resource with a probe

A resource (ADR 0053) is the host's, declared by its owner, with slots and a
repair factorium runs. A need is the repo's, holds nothing, and is mended by
an install, which factorium does not run for a repo: the watch judges it.

### Not the landing sent back

Sending the landing back with another reason would still ask a worker to act
on what its change cannot mend, and each landing after it would meet the same.

## Consequences

- A check that is itself wrong holds its checkout's landings until the watch
  sees the finding, which says so.
- A need met when checked and lost while the gate runs is still a red.
- A repo that declares no needs is gated as before.
