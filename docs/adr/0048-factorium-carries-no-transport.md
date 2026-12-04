# 48. factorium carries no transport

Status: accepted

## Context

`issue move --to <ssh target>` handed one issue to another host's
factorium by running `ssh` itself: it listed the other host's checkouts
and read its origin over ssh, then ran `issue add` there. It was the only
place factorium ran `ssh`. Because of it factorium kept an ssh stand-in in
its scenarios, whose contract against the real program needs passwordless
ssh to localhost; this host has none, so that contract's check waited for
the owner forever.

How the owner reaches another host is not factorium's business. The owner
asked for no ssh inside factorium. The tech lead's decision, for the owner:
"the pipe gives up 'check there before changing anything here'; a refused
take now leaves the issue here waiting for a person with its work on
origin, which `issue ready` undoes."

## Decision

- A move is three commands joined by a pipe the owner chooses:
  `issue move <checkout> <n> | ssh other factorium issue take | issue moved
  <checkout> <n>`. `ssh other` is one pipe; a file carried by hand is
  another. factorium runs no program to reach another host.
- `issue move` stops the issue here (waiting for a person, its worktree
  kept), pushes its work to origin's `factorium/move/<checkout>-<n>`, and
  prints the issue as one JSON object. It changes nothing else here.
- `issue take` is every check the other host's side made: it refuses an
  issue whose checkout it lacks or whose origin is another repo, and
  files nothing then. It is idempotent by source: the issue it filed keeps
  where it came from, and a second take of it answers that issue.
- `issue moved` reads take's answer and closes the issue here. Empty
  stdin, a refusal, or an answer for another issue changes nothing.

## Consequences

- No check runs on the other host before this one changes: a take
  refused leaves the issue waiting for a person here, its work on origin.
  Every such state is one a person resumes with `issue ready`, or ends by
  running the pipe again, which files it there once.
- factorium has no ssh stand-in and no contract that needs ssh.
- A new transport (a file, a chat message, a tunnel) needs no change in
  factorium: anything that carries stdout to stdin carries a move.
