# 84. A cut whose release host had no room is tried until it is made

Status: accepted. Amends [ADR 0039](0039-a-cut-that-failed-in-a-step-tries-once-more.md)

## Context

ADR 0039 tries a cut that failed in a step once more. From 2026-12-23 on,
GitHub often gave the tap's release job no Mac for hours, coming and going.
The cuts of five repos each failed twice, and each became a round of the
watch's, with nothing to mend in the repo. All the watch did was cut again.
Past `rounds_max` rounds such a cut went to the owner, who can do nothing
about it either.

## Decision

- **The script says so.** A `[cut]` step or `wait` that exits 75
  (`EX_TEMPFAIL`) says that its release host had no room, and that nothing is
  wrong with the repo. A script that never exits so behaves as before.
- **Such a cut is tried again for as long as it takes**, at a growing
  distance, then hourly. It is no finding until the setting `cut_room_bound`
  has passed since the first such try. The finding says how many tries there
  were and since when, and the tries go on past it.
- **Between tries it is only a time on the line's record.** It holds no
  queue, work dir or lock, and no swap of the daemon. Doctor lists it in
  `cuts_waiting`.
- **It is not the retry of ADR 0039.** Any other failure of a step, before or
  after one with no room, still has its one retry, and is then a finding.
- A newer promotion is cut at once, as before. The count and its start go on
  through it, or a busy checkout would never reach the bound.

Not chosen: telling the shortage from the words a script prints, which are
GitHub's to change; a longer wait inside one try, which holds the checkout's
cut lock and ends at the script's limit all the same; or counting the bound
from the promotion, as `cut_bound` may already have used it up.

## Consequences

- A release script gains this only once it exits 75 for that case alone. One
  that did so for a fault of the repo's would hide it for the bound.
- Each try runs the steps again, so a long shortage costs a build an hour.
