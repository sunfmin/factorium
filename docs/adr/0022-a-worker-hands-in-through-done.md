# 22. A worker hands in through `done`, and its landing's gate is its one full gate

Status: accepted

## Context

A worker's own run of the whole gate is on a base proving has usually
moved past by the time it lands, so it proves nothing the landing's run
does not prove again, and costs the host as much. A worker learns what
happened only from what reaches its session's prompt.

## Decision

- Text is typed at a session only once its harness's own screen is up there: typed at a shell, a line is a command it runs.
  A question the harness opens on its own mid-session is dismissed first
  with the harness's own key.
- The worker runs its gate's cheap whole-repo steps (`./lines.sh`, fmt,
  clippy, `truefit contract`, `docfit check`) and its crates' tests,
  through `worker exclusive`, the rest left to its landing, the one full
  gate, on the merge ([ADR 0012](0012-the-line-gate-landing-promotion-cut.md)); then `worker done` (`worker gate`
  optional). Work that changes no code ends with `worker done
  --no-landing "<evidence>"`, and no gate runs.
- What it wants kept it records with `worker comment`, a comment on its issue that changes nothing else and goes to no one; decisions go to the watch (`worker escalate`).
  A follow-up it files with `worker file`; it changes no other issue.
- `worker done`, with or without `--no-landing`, is refused (`unseen_comments`) while a comment for the worker is one it has not seen; the refusal holds their texts, and what it showed counts as seen, so `done` again is taken.
  Before this a comment queued behind the turn that ran `done` was lost on
  a green landing. The worker's own comments and those factorium only
  records never count. How a comment and a `done` at the same moment are
  ordered is [ADR 0028](0028-an-issue-s-comments-are-its-one-record.md)'s.
- Red: the worker is told why and goes on; red twice in a row goes to the
  watch, never to a second worker in a new worktree. A red that does not reach the session's prompt goes to the watch
  at once.
- A branch that does not merge onto the proving tip is not the second red when the red before was one onto an older tip, which the branch now holds: proving moved since the worker merged what it was told.
  It is told as for a first red, with what landed since that tip and the
  files that conflict. `moved_reds_max` bounds how many in a row are let off.
  Before this, in one day eight watch rounds only said "merge the new tip"
  (commit 2d19b762).
