# 55. The owner is sent what waits in lightbox daily, and a review awaited at once

Status: accepted

## Context

The owner, control session, 2026-12-06: 「我需要这样一个工具，它能提醒我记录需要跟进哪些事情。需要去确认和检查的一些事情。它是包含所有项目。」
lightbox became that place, his one acceptance desk across projects; it
sends no notice, factorium pushes through its one channel (lightbox's own
ADR 0011; here ADRs 0037, 0040).

An ask was the only way another tool could reach him, and asks are kept
for what costs money or needs his own hands, refused as duplicates, and
settled only by his `ready` or `close`. Pictures come too often for one
card each: lightbox's store took 81 batches in a day and a half
(2026-12-05 14:42 UTC to 2026-12-06 morning, by `lightbox db export`,
batches per project), and on 2026-12-07 `lightbox inbox` answered six
projects waiting, 23 to 2087 pictures each (`lightbox inbox | jq -c
'.inbox[] | {project, pending: (.pending.new+.pending.changed+.pending.unjudged),
since: (.since|todate)}'`).

## Decision

- A fifth kind of notice, the **inbox card**: what `lightbox inbox`
  (lightbox on PATH) answers, sent once a day with the digest of Decided
  records, at `digest_at`. A line a project: how much waits and for how
  long. No picture and no `127.0.0.1` link, which a phone cannot
  open: it says to go back to the computer and run `lightbox open`.
  Text items (lightbox's ADR 0013: expectations an agent wrote, to accept
  or ignore; `pending.text`, none from an older lightbox) are counted
  apart from the pictures, `N 张 · M 条文字`, each only when some wait.
- What there is to look at is told by `lightbox inbox`'s `cards` (0.1.47
  on), `N 组`, a flow or screen each; 3022 pictures were 77 cards on
  2026-12-07; an older lightbox, by its pictures, `N 张`. doctor:
  `to_look`. Nothing to look at nor awaited: no line.
- A **look**: a review an agent waits on (`lightbox review`, listed under
  the project's `awaited`) is sent at once, its own card, once by its key
  (ADR 0046), the review's id.
- A project quiet past `inbox_quiet` (14 days; its pictures waited that
  long, no agent waiting on it) leaves the daily lines; Monday's card
  gives it one line, `<project> 项目 N 张未看`.
- A lightbox missing, or answering what factorium cannot read, sends no
  inbox card nor look that pass; the day's card is not sent later.
  doctor's `notices.inbox` says why. It is no finding and fails no tick.
- doctor's `reviews` shows what `lightbox inbox` answers now, each project
  quiet or not, and when the next inbox card and the next Monday's are due.

## Consequences

- An agent blocked on the owner's verdict reaches him within a tick;
  the backlog, once a day.
- A quiet project still counts in doctor; Feishu names it weekly only.
- Scenarios: `crates/factorium/tests/scenarios/inbox.rs`; lightbox is a
  stand-in of truefit's (`truefit.toml`, `lightbox`).
- Undo: drop the two notices and doctor's `reviews`; the other notices
  stay as they are.
