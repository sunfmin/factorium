# 74. The memory guard's run of kills is one finding

Status: accepted. Amends [ADR 0065](0065-a-process-the-memory-guard-names-again-is-one-episode.md)

## Context

ADR 0065 made each process the guard killed a finding of its own. On
2026-12-15, from 02:58 to 06:27, the guard killed 17 of factorium's
processes (rustc, xctest, swift-frontend, the colima VM), each a new pid, so
each a finding, an episode and a watch round: 17 rounds whose fix was the
same, the cause unchanged throughout (the host at the guard's 61440 MB from
81 claude sessions and a runaway fseventsd), and nothing the watch could do.

## Decision

ADR 0065 made one process the guard names again one episode: the case of
XProtect, whose kill never took. This is the other case: different pids and
programs, each killed for real, from one host-wide cause, the host near the
guard's bound. So the finding is keyed by the cause, not the process; the
processes are its list.

- doctor reads the guard's kills of the last 24 h (`memguard::RUN_READ`) and
  keeps the run that stands: its last kill within the last hour, each other
  within an hour of the one after it. The run is one finding: its first kill,
  its count, how many in the last hour, each process it killed (one line per
  process, as ADR 0065 has it), the last kill's command, and the heavy
  commands that ran then and run still.
- It is the owner's (`Found::owner`): one round, none again while it stands.
  Its key names what is worth another round, so a change of it opens a new
  episode: `memguard:kills:<kinds>[:rate<2^n>x][:bound<N>]`, the kinds of
  process killed so far (each kill's program), how often the rate doubled (the most
  kills in an hour of the run over those of its first hour), and
  `memory_used_max_mib` once given.
- It is quiet while it touches no heavy command and names no factorium
  process. An open episode takes its finding's quiet as it is now: a run
  that turns loud is due its round at the next look.

## Consequences

- The 17 rounds of 2026-12-15 would have been one per kind: about 5.
- A run longer than the 24 h read loses its oldest kills from the finding;
  a kind seen only there leaves the key, and the change opens a round.
- A red still names each kill of its own run (ADR 0056), and doctor still
  shows every kill of the run, now in one finding.
