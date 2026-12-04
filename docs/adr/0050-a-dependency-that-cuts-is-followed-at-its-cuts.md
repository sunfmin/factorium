# 50. A dependency that cuts is followed at its cuts

Status: accepted

## Context

A checkout that pins another checkout by git rev gets one issue to bump
the pin once that one moves past it. It was moved to the dependency's base
tip, so every landing of a library filed a round of bumps across all its
dependents: two landings of one library half an hour apart cost a worker
in each of five dependents twice over, and the dependents ran on code the
library never released.

The owner's rule: "a library that factorium releases is followed at its
releases, not at every landing."

## Decision

- A dependency whose `factorium.toml` at its base tip declares `[cut]` is
  bumped to the commit of its latest cut, as its line recorded it; before
  its first cut, not at all. The issue is titled "Bump <dep> to its cut
  <version> (<commit>)".
- A dependency that declares no `[cut]` is bumped to its base tip, as
  before: it has no releases to follow, and never bumping it would leave
  its dependents pinned for good with nothing saying so.
- No bump while the pin is that commit, or not behind it.
- One open bump per dependency, of either title: a base-tip bump filed
  before this stops a cut bump beside it.
- The choice of target is the domain's (`bump::target`); the daemon reads
  the pins, the declaration, the line and git.

## Consequences

- A library's landings reach its dependents only once it is cut; the cut
  bound sets how long that takes.
- A library that stops declaring `[cut]` is followed at its base tip again
  from the next tick.
