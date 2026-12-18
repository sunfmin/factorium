# 80. A cut only a person can mend is held for their issue

Status: accepted

## Context

Some cuts fail in a way only the owner can mend: calcgrid's needs a
Developer ID certificate this host lacks, and zhiyuanwiki's needs a licensed
database that is not on it. On 2026-12-17 both were left to him on an issue,
yet each promotion owed the cut again. It failed twice, and the failure was a
finding that started a watch round with nothing to do. Some 30 rounds went
that way. `factorium hold` held the landings too, and those still worked.

## Decision

- `factorium hold <checkout> --cuts --by <issue> --why <why>` holds a
  checkout's cuts for an issue that waits for a person. It is refused for an
  issue that does not.
- While they are held, a cut is still owed and its landings and promotions
  go on. No cut of it starts by itself, and a cut by hand still tries. A failed
  or overdue cut is no finding, so it starts no round. Doctor lists the hold
  with the issue and why. An issue waiting for that checkout's cut, and a goal
  that does not move for it, name the issue.
- Once that issue is readied, closed or gone, the next tick releases the
  hold, and the cut is owed again, a failed one too. `--cuts --release`
  releases it at once.

Not chosen: silencing a finding by its key, which hides what nobody will
think to show again; or leaving it at `rounds_max` rounds a promotion, which
spends a round of the watch's on each landing.

## Consequences

- The hold ends by itself with the issue, so it is not forgotten. It is
  shown until then.
- A hold the watch makes for an issue that turns out to be the repo's to fix
  ends as soon as that issue is readied.
