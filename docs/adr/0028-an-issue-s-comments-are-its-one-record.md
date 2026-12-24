# 28. An issue's comments are its one record, and reach its worker at once

Status: accepted

## Context

What the owner, a worker, the watch and factorium say about an issue was
scattered: escalations, tells and restarts each in their own place, the
next worker briefed with none of it. Word for a live worker is no use an
hour later; stopping its turn to give it loses the work of that turn.

## Decision

- An issue's comments are the one record of what is said about it, each
  with who wrote it (`owner`, `worker <id>`, `watch`, `factorium`) and when.
  A worker's `escalate`, and the text of `watch tell` and `watch restart`,
  become comments when they are typed, delivered or not.
- The owner's comment keeps the agent conversation its command ran in, read from its environment; `by` stays `owner`. None kept is read as a person's.
- `issue comment` records the comment and reaches the live worker on the issue at once, through its outbox (ADR 0027), never stopping its running turn.
- Each reaches the worker at most once: the line `tell` or `restart` types is its delivery, nothing types it again, and a worker's own escalation is typed back at no one. Comments factorium writes itself (start-over's) are typed at no one.
  One exception: a comment still queued when `worker done` is refused is shown in that refusal, and factorium never types it again; its harness, which holds it already, may still give it to the session once the turn ends.
- The next brief carries every comment.
- `issue comment --unless-landing` is for a caller that files a new issue when this one can take no more work. It is refused, recording no comment, when the issue is landing or finishing (`landing`), closed (`closed`) or waiting for a person (`waiting_for_human`), and taken when it is ready, working or parked.
  Refusing every comment on a landing issue would take away the records
  people add there; a caller reading the status first leaves a gap between
  the read and the write.
- A comment for a live worker is first owed to it on the worker's own stream, where `done` is decided too, then recorded on the issue: so either the comment is first and `done` is refused, or `done` is first and `--unless-landing` is refused.
  The worker's stream keeps the text until it is seen, so a `done` between
  the two writes shows it. The issue's own decision holds that the worker
  is still the one the comment was owed to, so one made as a worker starts
  is owed to it or in its brief.

Source: the owner, Felix, 2026-12-09, asked 「如果当前有 work 正在工作的话，我们是不是应该只是当做当前 work 的一个评论评论上去，而不是每次都新建一个 issue？」 and answered 「是，都同意」 to: `done` is refused while a comment is unseen, and an issue already landing takes no joined review.

## Consequences

- Comments made before authors and times were kept read as the owner's
  (start-over's as factorium's), with no time.
