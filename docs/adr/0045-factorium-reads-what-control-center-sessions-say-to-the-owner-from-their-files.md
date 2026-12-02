# 45. factorium reads what control-center sessions say to the owner from their files

Status: accepted; supersedes [ADR 0044](0044-a-control-center-terminal-session-tells-the-owner-on-feishu-through-factorium.md)

## Context

What a control-center terminal session said to the owner reached Feishu
through control's hooks calling `owner tell`
([ADR 0044](0044-a-control-center-terminal-session-tells-the-owner-on-feishu-through-factorium.md)).
On 2026-12-02 that path failed twice: hooks added mid-session were not
loaded by the session already running, and its rule for skipping the owner
chat's own turns had to be fixed.

The owner asked for a way without hooks,
and chose that factorium read the sessions' files itself, as the owner chat
already reads its own session's
([ADR 0042](0042-the-owner-s-unquoted-messages-are-answered-by-a-session-in-his-control-center.md)),
so that control needs no hook and one reader of a session's file serves both.

## Decision

- While `feishu_owner` and `owner_chat_dir` are set, each tick reads what
  the Claude Code session files of the sessions run in `owner_chat_dir`
  gained since it last read them; a subagent's lines are not read.
- A turn that ended is told the owner, as the bot, as a **tell**: its final
  message's text (read as the owner chat reads its own turn's end), in parts
  split as the owner chat's replies are, once per turn, keyed by its
  session and that message's id.
- A question the session asks (AskUserQuestion) is told as soon as it is in
  the file, its questions and options, marked a question, once per call.
- A turn the owner chat typed itself, the prompt it gave its terminal last,
  is not told: its answer is replied already. A turn interrupted tells
  nothing.
- How far each file is read is kept in the data directory, from the first
  tick that reads them: what was written before is never sent, and while
  either setting is unset the marks are dropped, so a later start sends no
  backlog.
- A tell is a notice: doctor's `notices` counts it in `sent`, and one
  failing past `notice_bound` is a finding. The owner's reply quoting one
  goes to the owner chat, its prompt opening with「回复你在终端里说的：」and
  the quoted text; with no owner chat, the bot replies where to answer.
- `owner tell` is removed: one path stays.

## Consequences

- Control keeps no hook; a session started before a change is read as any.
- A tell reaches the owner within a tick of its line being written.
- Only Claude Code sessions are read, as only they run there.
