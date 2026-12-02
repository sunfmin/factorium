# 44. A control-center terminal session tells the owner on Feishu, through factorium

Status: superseded by [ADR 0045](0045-factorium-reads-what-control-center-sessions-say-to-the-owner-from-their-files.md)

## Context

The owner talks to his control center (`~/Developments/control`) in
terminal sessions he is often away from. What they said to him, their
replies and the questions they ask (Claude Code's AskUserQuestion), stayed
in the terminal: Feishu got only asks, human items and the digest
([ADR 0040](0040-the-owner-is-sent-asks-at-once-and-decisions-daily-on-feishu.md)).
On 2026-12-02 a control session asked him a question in the terminal and he
said「你刚才给我发的这个问题，在飞书里面看不到啊」; asked what more should
reach Feishu, he chose「控制中心终端里的回复」, not landings, full watch
reports or files (control's ADR 0008).

factorium is the one sender on Feishu; control must not grow a second one.
The owner chat's sessions
([ADR 0042](0042-the-owner-s-unquoted-messages-are-answered-by-a-session-in-his-control-center.md))
run in the same directory and their answers are replied on Feishu already.

## Decision

- `owner tell --session <id> [--question]` reads markdown on stdin and
  queues it as a **tell**, a notice of its own, in parts split as the
  owner chat's replies are. It answers at once and never waits on Feishu:
  the daemon's next tick sends each part as a card, as the bot, once, kept
  in the notice log as every notice is.
- `--question` marks the card a question and says he can answer in the
  terminal or by replying to it on Feishu.
- It queues nothing, says why and exits 0 (a hook must never fail its
  session) while `feishu_owner` is unset, for empty text, and when `<id>`
  is an owner chat's session with a turn of the owner chat running, whose
  answer is replied. A turn the owner typed in that session's terminal is
  replied by no one, so its tell is queued as any session's.
- A tell is a notice: doctor's `notices` counts it in `sent`, and one
  failing past `notice_bound` is a finding.
- The owner's reply quoting a tell goes to the owner chat as an unquoted
  message does, its prompt opening with「回复你在终端里说的：」and the quoted
  text: the terminal session may not be one factorium can type into, or may
  have ended, while the owner chat always runs. With no owner chat, the bot
  replies where to answer instead.
- Control's side, Stop and PreToolUse(AskUserQuestion) hooks calling the
  command, is control's.

## Consequences

- What a control session says to the owner reaches him on Feishu within a
  tick, and a hook's turn waits only on a database write.
- A reply to a tell lands in the owner chat's session, not in the terminal
  session that told it.
