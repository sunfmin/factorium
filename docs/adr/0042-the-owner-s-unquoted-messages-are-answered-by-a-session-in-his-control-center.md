# 42. The owner's unquoted messages are answered by a session in his control center

Status: accepted

## Context

ADR 0041 applies the owner's Feishu messages quoting a card; one quoting
none only got 「引用一张卡片回复，我才知道是哪件事」. Asked where such a message
runs, he chose 「B 控制中心」, "one Feishu chat continuing one session; its
reply goes back to Feishu" (control's ADR 0008, 2026-12-02). An unquoted
message names its `chat_id` and no time it was sent; his sessions in that
directory run with `permissionMode: bypassPermissions` (measured).

A turn first ran headless (`claude -p`), out of his sight: 「这个 session 我这里
现在打开的是看不到的是吗」, then 「我觉得应该把那个 session 都用 orca 打开成一个
tab」 (2026-12-02). A tab only resuming it to watch goes stale each turn.

## Decision

- While `owner_chat_dir` is set, his message quoting no card gets a
  reaction (`OnIt`) at once and waits, in the database, for its chat's next
  turn; unset, the bot's reply stays.
- Each chat runs in an interactive Claude Code session in an Orca terminal
  of its own in that directory, titled `飞书 · <dir name>`, on the account
  stablehand picks (ADR 0009), with every setting source, as his own
  sessions there run. The tab is where the chat runs.
- Its session is named from its start: the kept id resumed (`--resume`),
  else a fresh id (`--session-id`). A terminal gone is opened again so at
  the next message; `/new` is answered at once, closes it, and the next
  message opens a fresh session.
- A turn's prompt, every message waiting, is typed through the session's
  outbox (ADR 0027) once no turn runs in it: a turn he types in the tab is
  his, replied nowhere, and a Feishu prompt waits for its end.
- The turn's end and answer (the text of its final message, not the
  interim lines the session says while it works) are read from its session
  file; the answer is replied to the last message
  given, markdown, split below 30 KB, each part sent once and tried again
  as every notice is ([ADR 0046](0046-every-message-to-the-owner-is-sent-once-by-key-and-tried-again.md)). A turn past `owner_chat_bound` is
  interrupted, its terminal left open, and he is told what it had said; one
  that fails is told him and is doctor's finding `owner_chat` until a turn
  goes well.
- Each turn's time and tokens are read from the session file (ADR 0029);
  doctor's `owner_chat` answers the last day's sum and each chat's session
  and terminal.

## Consequences

- He talks to his control center from his phone and sees, and can type in,
  the same session in Orca; it remembers the conversation.
- It runs with no permission prompts: what his own sessions there may do.
- A turn's end is heard at the next tick; a daemon restart loses no turn.
- Scenarios: `crates/factorium/tests/scenarios/owner_chat.rs`.
