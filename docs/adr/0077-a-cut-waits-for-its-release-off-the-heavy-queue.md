# 77. A cut waits for its release off the heavy queue

Status: accepted

## Context

A cut's steps run as one heavy job. On 2026-12-16 GitHub was short of macOS
runners: dockhand's cut, its build long done, waited for the tap's release
run, used nothing of the host, held everything queued behind it, and was
ended by `hold_bound` (1800 s) before its own limit (2700 s). Its tag and its
queued run stayed on.

## Decision

- A cut may declare a `wait`, one command run once its steps pass, in their
  work dir, for the part that only waits for a release made elsewhere.
- The wait is in no queue: it holds no resource and no one up, so
  `hold_bound` does not count it. The cut's `limit`, from the wait's start,
  bounds it.
- The steps stay in the queue, under the hold bound: a cut that hangs while
  it uses the host is still ended.
- A wait ended by its limit with the version's tag still on origin is no
  failed cut: its release may yet be made. The version is left as one
  another host tagged (ADR 0076), asked for across ticks, a finding past
  `formula_bound`. With no tag there, the cut failed in a step (ADR 0039).
- A daemon that stops ends the wait, as nothing else could: the next tick
  finds the tag and waits for it the same way, or cuts again.
- A daemon that swaps to a newer binary (ADR 0030) leaves the wait running, and
  is not held by it: what the wait prints and how it ends go to files, and the
  new one, the same pid, takes it over at its first tick, its limit counted
  from its start. A cut by hand in between is refused.

Not chosen: leaving the hold bound off a whole cut, as a build that hangs
would hold the host for good; or factorium itself watching the remote run, as
only the repo's script knows how its release is made and when to ask again.
Nor ending the wait at a swap, as at a stop: the next tick would install the
version tagged, and what the `wait` line runs after its release would be lost;
run again, the line would ask for a second release.

## Consequences

- A repo gains this only once it splits its script in two: the build in
  `steps`, the tag, the dispatch and its wait in `wait`.
- A factorium older than `wait` refuses the key: a repo declares it only
  once every host that reads it runs a version that knows it, factorium's
  own repo too.
- A cut's checkout lock is held while it waits, as while its steps ran. A
  daemon's swap is held by a cut's steps and its finish, not by its wait.
- A daemon that died, or a swap to a binary older than this rule, takes over
  no wait: the tag says what is due, as after a stop.
