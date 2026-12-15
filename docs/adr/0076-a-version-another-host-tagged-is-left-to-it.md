# 76. A version another host tagged is left to it

Status: accepted

## Context

Two hosts may cut one checkout: each numbers its version from origin's tags,
so both can start the same one. On 2026-12-15 both cut v0.1.365. The other
host's tag was on origin 25 minutes before its formula was in the tap, as
its first release run failed and its second took 9 minutes. This host's cut
failed at the tag, then its retry found the tag, waited 90 s for the formula
and failed again: a finding, with nothing wrong in the repo.

## Decision

- A version's tag on origin, on a commit this cut did not make, is another
  host's cut under way. This host leaves the version to it, whether it finds
  the tag before its steps, in a step that failed, or as it pushes its own.
  It is no failed cut, and earns no retry.
- A version left is waited for across ticks: each asks Homebrew once, at
  most once a minute, holding neither the heavy queue nor a work dir, and
  installs the version once it is there. A wait inside one try would hold
  the checkout's cut lock, and a daemon's swap, for as long as a release takes.
- It is a finding only past the setting `formula_bound`, from when this host
  first saw the tag. The default, 90 minutes, is longer than a release run
  and its repeat at their limits (two runs of 1700 s and `cut_retry` between).
- factorium never pushes a tag it found: a release that fails takes its tag
  back, and a tag put back would stop that host's next try. Once the tag is
  gone, the version is nobody's, and the next tick cuts it here.

## Consequences

- A host whose own cut died after its tag waits the same way: the tag does
  not say who made it.
- A refused install of a version found tagged is also tried again each
  minute, and is a finding, naming the refusal, only past the bound.
