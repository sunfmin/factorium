# 87. A push refused for good is a finding, and is tried less often

Status: accepted. Amends [ADR 0023](0023-off-the-path-everything-goes-to-the-watch.md)

## Context

GitHub refused the landing's push of a repo its owner had archived, from
2026-12-25 on: 2,841 times in 41 hours. Each refusal was only a `retry` in the
daemon's log, and the landing was stacked, and pushed, again. Each try moved
the stack, so the line never counted as stopped, and doctor said nothing. A
promotion's push had the same gap. A cut's tag had not: refused, it fails the
cut, a finding at once.

## Decision

- The line records each refused push of its landings and of its promotion,
  each apart: how many in a row, since when, and git's words of the last. One
  that goes through ends them.
- **They are a finding** (`push:<checkout>:landing`, `:promotion`) once a push
  was tried again and they have lasted past `stall_bound`, the bound of a
  landing on a line that does not move. It stands in for the finding of the
  landing or the promotion that waits behind it.
- **An archived repo is a finding at the first refusal**, told by GitHub's
  words.
- **The next push waits longer after each**: none after the first, then 1, 2
  and 5 minutes, then 15; after an archived repo's, 15 at once. Until then no
  landing is stacked and no promotion starts. `factorium promote` tries now.
- Any words count on: git names other commits each time, and a refusal whose
  words change is no less lasting.

Not chosen: a bound counted in tries, which a wait between them would stretch;
a setting of its own, as `stall_bound` already says how long a line may stand;
or never trying an archived repo again, which would need a word from a person
once it is not archived any more.

## Consequences

- After the cause is mended, a landing may wait up to 15 minutes.
- Where GitHub words an archived repo otherwise, it is a finding past the
  bound, as any other.
