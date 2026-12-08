# 55. The owner is sent what is new in lightbox daily, and a review awaited at once

Status: accepted; amended 2026-12-08, what is new in place of what waits for a verdict

## Context

The owner, control session, 2026-12-06: 「我需要这样一个工具，它能提醒我记录需要跟进哪些事情。需要去确认和检查的一些事情。它是包含所有项目。」
lightbox became that place; it sends no notice, factorium pushes through
its one channel (lightbox's ADR 0011; here ADRs 0037, 0040). Pictures come
too often for an ask or a card each: 81 batches in a day and a half.

The daily card first counted what waited for a verdict, which lightbox
drops. The owner, control session, 2026-12-08: 「我去看的时候不会去点这个页面，这个页面过不过，这个判断很难去下。」「他看过很多遍，又没什么修改意见，那基本上就是过了。所以通过这个流程要改。」
Of 3246 images none was ever passed; lightbox works out each one's
alignment (对齐度) from looks and comments instead. Counting those unseen
would send hundreds a day and say nothing. To the rule below: 「都按推荐。」

## Decision

- The **inbox card** goes once a day with the digest, at `digest_at`: from
  `lightbox inbox`, a line for each project with something new, each part
  only when there is some:
  `你提的意见改好了 3 处 · 已对齐的画面变了 2 处 · 1 条文字等你选`
  (`alignment.acted`, comments acted on, and `alignment.changed`, aligned
  pictures changed, neither looked at since; `pending.text`).
- With nothing new in any project, no inbox card is sent. A picture not yet
  looked at is not new; nor is a review awaited, sent as a look.
- No picture and no `127.0.0.1` link, which a phone cannot open: the card
  says to go back to the computer and run `lightbox open`.
- A **look**: a review an agent waits on (`lightbox review`; `awaited`) is
  sent at once, its own card, once by its key (ADR 0046), the review's id.
- `inbox_quiet` and Monday's line for quiet projects are both gone: they
  told how long pictures waited for a verdict.
- `pending`'s picture counts, `cards` and the project's `since` are not
  read: lightbox may drop them.
- A lightbox missing or unreadable sends no inbox card nor look that pass;
  the day's card is not sent later. doctor's `notices.inbox` says why. It
  is no finding and fails no tick.
- doctor's `reviews`: each project with something new or a review awaited,
  and when the next inbox card is due.

## Consequences

- An agent blocked on the owner's verdict reaches him within a tick;
  what is new, once a day.
- Scenarios: `crates/factorium/tests/scenarios/inbox.rs`; lightbox is a
  stand-in of truefit's (`truefit.toml`, `lightbox`).
- Undo: drop the two notices and doctor's `reviews`.
