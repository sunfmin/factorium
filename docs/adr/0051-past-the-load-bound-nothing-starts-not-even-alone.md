# 51. Past the load bound nothing starts, not even alone

Status: accepted; for the heavy queue alone since [ADR 0058](0058-admission-holds-a-start-only-on-what-it-takes.md)

## Context

Admission and the heavy queue read the CPU's busy share (ADR 0010). It
stops at 100%, and what runs outside the queue's slots it reads only as
busy. On one afternoon gates went red on timing checks their changes did
not touch at load averages of 33-62 on 18 cores, while the busy share read
32-73%: iOS simulator boots, which launchd starts outside every entry's
process tree, and workers' own commands. Three of five red gates were
started with nothing else in the queue, by the rule that the oldest starts
at once then, with no reading at all.

## Decision

- The host's reading holds the last minute's load average, in percent of
  the cores. Past `load_max` (100) neither admission nor the queue starts
  anything; admission's reading leaves out the cores its started slots
  hold, as it does their busy share.
- With nothing holding `host`, the first of the line starts on a reading
  under `load_max`, room or not, or once the oldest waiting has waited
  `queue_wait_bound`, however recent the first (a line move past its
  bound): a load the queue cannot end (a simulator left booted) holds the
  line no longer.
- `load_max` stays 100. On 2026-12-04 the host idle read 26-28% (busy
  15-38%); gates went red at 183-345%. The 138-214% read at 16-29% busy
  that evening was the tail of a gate that had ended at 281%: the
  average decays over minutes, so it holds the line that long after a
  heavy run, `queue_wait_bound` at most with nothing running.
- The model (`models/HeavyQueue.tla`, `Calm`, `AtOnce`, `OutWaited`) holds them.

## Consequences

- A gate's time is no longer measured beside a host three times over its
  cores, unless a load outside factorium outlasts `queue_wait_bound`.
- A test of the queue on the real host lifts `load_max`: the host's load is
  not what it checks.
- Each heavy entry keeps the host's reading (`load`, `cpu_busy`) at its
  start and at its end, and a start past `load_max` by `queue_wait_bound`
  is marked `waited_out`: whether a gate started or ran past the bound is
  read from factorium's own records, shown with the entry and with the
  gate's result.
