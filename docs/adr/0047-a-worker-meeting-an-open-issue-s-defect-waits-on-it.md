# 47. A worker that meets an open issue's defect waits on it

Status: accepted

## Context

The source, as the owner was shown it: one upstream defect was filed five
times on one checkout within 4.5 minutes, by workers of five other
checkouts. Each had bumped its pin of the same library to the same commit,
met the same cargo errors, and filed with `worker file`. One worker landed
the fix in about 6 minutes; another landed a second copy of it; one landed
nothing new after merging proving; two were closed as duplicates. About 42
worker-minutes went to a 6-minute fix, and two landings raced the same
files.

Nothing at filing told a worker that an open issue for the same thing
existed: `worker file` answered with no open issue of the target checkout,
and the skill that files issues read open issues only to find blocks. A
rule in a skill's prose is missed by the worker that needs it most, the one
in a hurry to get back to its own issue.

## Decision

- `worker file` and `issue add` look before they file. The issues that
  count are the target checkout's open issues that a worker filed (`worker
  file`, read from the issue's first comment) within `duplicate_window`, a
  setting, 6 hours by default (0: none count). An issue filed from the
  filer's own issue, by this worker or an earlier attempt of it, does not
  count: a series of follow-ups is deliberate.
- While any count, the filing is refused `maybe_duplicate`, listing each:
  number, title, when it was filed and from which issue, and its first
  lines. No text is matched: the listing is short, and the worker that
  reads it judges sameness better than a matcher would.
- A worker answers it one of two ways:
  - **The same defect**: `--same-as N` files nothing. Its issue waits for
    that one ([ADR 0020](0020-an-issue-waits-with-a-why.md)), its worker
    parked once idle, and what it saw (its title and body) is added to that
    issue as its comment, "also seen at <its issue>: …", so the worker of
    that issue and the next one's brief carry it.
  - **A different one**: `--distinct-from "N: why"` for each listed issue,
    each with a why; it files as before, and the whys are kept on the new
    issue as one comment.
- `issue add` (a person, or the control center) has no issue to wait with:
  its answer is a comment on the listed issue (`issue comment`), or
  `--distinct-from` as above.
- The window is wide enough for one dependency moving under several
  checkouts on one afternoon (the source's five filings came within 4.5
  minutes; bumps of one library across checkouts come within hours), and
  short enough that a busy checkout's listing stays a few lines. Issues
  naming the same base commit are not matched apart: within the window the
  listing already holds them.

## Consequences

- The second worker to meet a defect spends one refused command and a
  wait, not an attempt; the first issue's worker learns where else it
  shows.
- A worker filing a different defect on a checkout other workers filed on
  lately writes one line of why per listed issue.
- The skill that files issues needs no change: the command it runs answers
  the listing and both fixes.
