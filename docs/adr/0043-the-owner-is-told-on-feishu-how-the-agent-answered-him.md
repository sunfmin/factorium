# 43. The owner is told on Feishu how the agent answered him

Status: accepted

## Context

[ADR 0041](0041-the-owner-s-answers-on-feishu-are-heard-by-listeners-the-daemon-keeps.md)
applies the owner's answers on Feishu and tells him once what was done: a
quoted reply gets the bot's「已收到：已转给 web#3；web#3 继续做」, a tap its
settled card. What the worker that takes his answer then does reached him
only through `factorium doctor` or `issue show`; nothing told him which
worker was on it, or why none was. The owner, 2026-12-02:
「我觉得每次回复之后，都得在飞书上给我一个回复，Agent 是怎么回复的？要给我一个确认」,
and in the same session 「不知道在哪里在跑」.

Three readings were weighed: only the issue's end; who took it, its
worker's first comment and its end, with a line when none takes it; or
every comment and step. The first leaves him blind for the hours a worker
runs; the last floods the chat ADR 0040 keeps for asks.

## Decision

- Each answer that acted on an issue is followed on it: a ready, a
  comment, the issue a refile filed, and the one `decided --overrule`
  commented on or filed; a tap or a quoted reply alike. A close is not:
  it leaves no worker. Owner chat turns (ADR 0042) answer with their
  session's reply and are not followed.
- The follow is kept in the database (ADR 0025): the issue, the message
  answered (his, or the tapped card's), and how many events the issue had
  once the answer was applied. Each tick reads what came after, so a
  restart resumes it.
- Replies go to the message answered, each at most once, its key the
  idempotency key, kept as a notice's is:
  - **taken**: the worker that started on it (or held it as he answered),
    its engine, account and model;
  - **its answer**: the first comment a worker wrote after his answer,
    shortened, with `issue show <checkout> <n>` to read all;
  - **its end**, whichever comes first, ending the follow: landed (the
    commit and its subject), closed (its reason), or waiting for him
    again (one line pointing to the new ask's card, which ADR 0040 sends);
  - **not taken**: no worker started on it `follow_bound` after the
    answer (default 30 min): its status and the waits not met, once.
- Replies go in that order; one that fails holds the later ones of its
  follow and is tried each tick; past `notice_bound` it is doctor's
  finding, as a notice's is. doctor's `notices` counts the cards (`sent`),
  and the follows open and their replies (`follows`).

## Consequences

- After an answer the owner learns on Feishu who runs it, what it said,
  and how it ended, without opening doctor.
- Comments after the first, and the steps between, stay doctor's and
  `issue show`'s: a follow is three or four lines at most.
