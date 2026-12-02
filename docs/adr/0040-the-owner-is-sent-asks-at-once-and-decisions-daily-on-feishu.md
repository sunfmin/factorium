# 40. The owner is sent asks at once and decisions daily, on Feishu

Status: accepted

## Context

The owner learned of asks and decisions only from `factorium doctor`. On
2026-12-02 its `asks` held 5 issues waiting 132 to 226 hours (`factorium
doctor | jq '.asks'`), its `decided` 1011 unread records; records came at
16 to 185 a day that week.

The owner, that day: 「这些事情不能挡在那里，AI 要默认选出来……并把消息通知给人。人在回复消息之后，AI 再根据人的新决定来重新修改。」,
and 「你只做飞书」. He approved the word Notice (ADR 0007).

Measured: `lark-cli im +messages-send --as bot` delivered card JSON 2.0
cards with callback buttons and forms; `lark-cli api PATCH
/open-apis/im/v1/messages/<id>` replaced them. Of 519 records, 477 listed
labeled options (`A) … B) …`).

## Decision

- A notice is an ask (an issue waiting for a person), a human item (the
  owner's part of a watch report), or a part of the daily digest of the
  Decided records since the last. Asks and human items go at once;
  records only at `digest_at`, as at once they would bury the asks.
- Feishu is the one channel (ADR 0037), through `lark-cli` on PATH, no
  SDK. Its lines are one module of the daemon: a child that dies is a
  finding, a service of its own would die unheard.
- `feishu_owner` turns it on; unset, doctor's `notices` says so.
- What was sent is kept in the database (ADR 0025) by key, also the
  idempotency key: a restart sends nothing twice. A send failing past
  `notice_bound` is a finding.
- Answers come from buttons and forms, each carrying its act and the
  issue or record it answers, so nothing maps a message back. Labeled
  options are buttons; the one `Chose:` names is marked.
- An ask's card is replaced, at each change of its issue's standing, by a
  grey one: what was done, by whom, when, and collapsed beneath, the ask
  and the acts its issue takes now.

## Consequences

- The owner hears of an ask within a tick, wherever he is.
- The acts are carried, not done: receiving them is another change.
- A collapsed panel holds no form: its text answer is an input.
- A digest card of the last week is replaced at each overrule of a
  record on it (`decided --overrule`), that record marked; older ones stay.
