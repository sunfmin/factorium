# 56. A red names the host's memory guard's kills

Status: accepted. Adds to [ADR 0051](0051-past-the-load-bound-nothing-starts-not-even-alone.md); amended by [ADR 0065](0065-a-process-the-memory-guard-names-again-is-one-episode.md)

## Context

The host runs a memory guard of its own, a root job outside factorium
(orca-studio.memguard): every 10 s, once the memory used passes its bound
(61440 MB of 64 GiB), it kills the largest process and says so through
`logger`, a line naming 杀掉.

On 2026-12-06 it killed 16 of factorium's
processes in 10 h: swift-frontend in landings' gates, rustc in a gate and
a worker's `slimfit check`, the colima VM. Each was a red, a round or a
watch round, and nothing said what had killed it: "exits nonzero with no
diagnostic", "signal: 15". At the 23:14 kill the guard counted 63540 MB
used while `kern.memorystatus_level` read 72% free, so admission's
`memory_free_min` saw room.

## Decision

- A heavy run that ends red or past its limit (a gate, a `worker
  exclusive`, idle work, a promotion, a cut) reads the host's log for the
  guard's kills between its start and its end (`log show --predicate`),
  and its last step's tail names each: the time, the pid, the process and
  its size, the host's use. Every red read from that tail says it.
- doctor shows each kill of the last hour as a finding, keyed by its time
  and pid: what was killed, its command line (which names its worktree),
  and the heavy commands that ran then and run still. The watch sees it at
  its next look.
- `memory_used_max_mib` bounds the memory used, as the host reads it (all
  but the free pages, top's `PhysMem used`). Past it, admission starts no
  worker and the queue starts nothing, not even alone, until the oldest
  has waited `queue_wait_bound`. It is 0, off, by
  default: the guard's script is root's and unreadable here, so its
  measure and the margin under it are the owner's to give.

## Consequences

- A host with no such guard, or no `log` (Linux), reads none; a red costs
  one `log show` (about 1.5 s), doctor one more.
- A read of the log that fails (`log show` refused the log store, as for a
  user not in admin: it exits 77) is no answer of no kills: the red says
  the kills could not be read and why, and doctor has one finding
  (`memguard:unread`) while it lasts. Access to the log is the owner's to
  give; factorium does not get round the refusal.
- Until the owner turns the bound on, the guard still kills; each kill is
  named once in its red and stands an hour in doctor.
- If the guard's measure is not top's, the bound is set by what the host
  reads, and the reading changes in a change of its own.
