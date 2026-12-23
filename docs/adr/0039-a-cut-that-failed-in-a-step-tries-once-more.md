# 39. A cut that failed in a step tries once more

Status: accepted, amended by
[ADR 0084](0084-a-cut-whose-release-host-had-no-room-is-tried-until-it-is-made.md):
a step that says its release host had no room is tried for longer

## Context

A cut's steps may run on hosts factorium does not own. `packaging/release.sh`
waits for the tap's release job, which needs a GitHub macOS runner. On
2026-12-01 two cuts in 12 hours failed only because GitHub gave that job
no runner: it ran no step and was cancelled after 15 minutes ("Due to
capacity constraints, jobs targeting macOS arm64 runners may experience
longer queue times"). Each time a cut by hand minutes later went through.
A failed cut waits for a promotion of a newer commit (ADR 0012), so each
of these became a watch round and a cut by hand.

## Decision

- A cut that failed in a step, before its tag, is due once more after
  the setting `cut_retry` (default 15 minutes; 0 tries no more), however
  busy the checkout is. It runs as any cut does: in the heavy queue, under
  the checkout's cut lock.
- While its retry is owed, a failed cut is no finding. If the retry fails
  too, it is a finding that names both tries' why.
- A failure after the tag (install, proof) is not retried: each tick
  already reads it back (ADR 0012).
- A retry is the next cut from the same base commit, whatever its version,
  so a step that pushed its own tag earns no second retry.
- The retry is factorium's, whatever the step and why it failed, but for one
  that found no room (ADR 0084). In the cut's
  `wait`, `packaging/release.sh` also dispatches again a run that got no
  runner (ADR 0004), which saves the build and the wait for `cut_retry`.

## Consequences

- A cut the runner capacity failed is made about 15 minutes later, with
  no finding. Its record says `retried`, the first try's why.
- A failing step costs a second run before it is a finding: one more
  release job, and the finding comes `cut_retry` later.
