# 65. A process the memory guard names again is one episode

Status: accepted. Amends [ADR 0056](0056-a-red-names-the-host-s-memory-guard-s-kills.md); amended by [ADR 0074](0074-the-memory-guard-s-run-of-kills-is-one-finding.md)

## Context

ADR 0056 made each of the guard's kills a doctor finding keyed by its time
and pid. On 2026-12-07 the guard named one process, macOS's
XProtectRemediatorPirrit, every 10 s for 8.5 min, about 50 lines, while it
grew from 2151 MB to 5288 MB: macOS shields XProtect, so the kill never
took, and the guard named it again at each pass. Each line was a finding,
an episode and a watch round, each with no heavy command touched and
nothing for the watch to do.

## Decision

- The guard's kills are read per process: one per pid and program
  (`memguard::processes`). Its finding is keyed `memguard:<pid>:<program>`,
  the same while the guard names it, and says its first kill, and, named
  again, how often, until when, the size it reached, and that the guard's
  kill did not take. A red's tail says the same, one line per process.
- A process whose kill touches no heavy command and whose command names no
  factorium is a quiet finding: doctor shows it, the watch keeps its
  episode, and it starts no round. A kill of a heavy command's process
  starts a round, as before.

## Consequences

- The log names no process start, so a pid the host gives again to the
  same program within the hour doctor shows reads as the same process.
- A guard kill outside factorium no longer reaches the watch; it stands an
  hour in doctor, where the owner sees it.
