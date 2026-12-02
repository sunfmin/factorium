# 42. The owner's unquoted messages are answered by a session in his control center

Status: accepted

## Context

ADR 0041 hears the owner's messages on Feishu and applies those quoting a
card; one quoting none only got the bot's「引用一张卡片回复，我才知道是哪件事」.
The owner talks to his control center, a tech-lead session in a directory
of its own, and wants it to answer those (control's
[ADR 0008](https://github.com/sunfmin/control/blob/master/docs/adr/0008-felix-is-reached-and-answers-on-feishu.md)):
asked where such a message runs, he chose 「B 控制中心」, "one Feishu chat
continuing one session; its reply goes back to Feishu" (2026-12-02).

Measured 2026-12-02: an unquoted message arrives as one line of
`im.message.receive_v1` naming its `chat_id` and no time it was sent; the
bot may put a reaction on it; his own sessions in that directory run with
`permissionMode: bypassPermissions` (the last five sessions' files).

## Decision

- While `owner_chat_dir` is set, the owner's message that quotes no card
  gets a reaction (`OnIt`) at once and waits, in the database (ADR 0025),
  for its chat's next turn; unset, the bot's reply stays.
- A chat runs one turn at a time, beside the ticks: one headless Claude
  Code turn (`claude -p --output-format stream-json --verbose`) in that
  directory, on the account stablehand picks for Claude Code (ADR 0009),
  by stablehand's command for it, with every setting source, tool and
  server, as his own sessions there run. Its prompt is every message
  waiting, in order, each with its time when there are several.
- A chat resumes the session its last turn ran in (`--resume`), the id
  kept in the database, until he says `/new`: answered at once, and the
  next turn starts a fresh session.
- The turn's answer is replied to the last message it was given, as
  markdown, split below Feishu's 30 KB a post. A turn past
  `owner_chat_bound` is ended and he is told with what it had said; one
  that fails, or whose answer is not replied, is told him and is doctor's
  finding `owner_chat` until a turn goes well.
- Each turn's time and tokens are kept as it ends, read from its result
  as ADR 0029 reads a headless ask's; doctor's `owner_chat` answers the
  last day's sum. The daemon does not restart under a turn; a turn left by
  a daemon that stopped is told him as failed.

## Consequences

- The owner talks to his control center from his phone; the session is
  the same one turn after turn, so it remembers the conversation, and the
  harness compacts a long one.
- A turn runs with no permission prompts in that directory: what it may
  do is what his own sessions there may.
- Scenarios: `crates/factorium/tests/scenarios/owner_chat.rs`.
