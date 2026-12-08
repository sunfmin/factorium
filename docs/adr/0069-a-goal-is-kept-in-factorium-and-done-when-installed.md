# 69. A goal is kept in factorium, and done when it is installed

Status: accepted

## Context

factorium knew issues, not what the owner asked for. One wish of
2026-12-08, lightbox's desk redesigned, was 13 issues over four checkouts;
each question on its progress was answered by reading every issue and its
waits by hand, out of date at the next landing.

The owner, that day: 「我在想开票和分任务。和项目管理。是不是应该做一个单独的 CLI？还是都做到 factorium 里面好。」
To keeping it here, with the one thing it lacks: 「按推荐，把「目标」开成一张票」

## Decision

- A **goal** is one thing the owner asked for: a name, their words, and its
  issues, of any checkouts. An issue is of one goal or none.
- It is in factorium, not a tool of its own: whether an issue can start,
  what it waits for and how far it is are made here, and a second tool
  would copy them.
- Only that is kept. How far it is, what does not move and when it will be
  done are read from the issues at each ask.
- It is done when the owner can use it: every issue closed, every landing
  of a checkout with a `[cut]` in an installed cut. Not at the last
  landing: they ask to know when they can use it.
- A worker filing from a goal's issue says whether the new one is part of
  it. Neither always nor never: only the worker knows whether it is work
  left over or a defect met on the way.
- One that does not move is a finding. The watch gets its rounds; then the
  owner is told, once. What only a person can clear starts no round.
- Its time is a range: the longest line of waits left, each issue at its
  checkout's last landings, from worker's start to landing, lower quartile
  to ninth tenth. Fewer than five give no time.
- No priority, sprint, board or assignee: a goal changes nothing of what
  starts when.

Considered, and not taken, for the time:

- The middle half of the landings: most lines of waits that had landed took
  longer, as what others wait for is larger than most issues.
- Counting from when an issue could start: hardly better, for a second
  history to read.

## Consequences

- The time is a rough one: the pace knows nothing of what an issue asks,
  nor of issues filed later. `goal show --help` says how it did.
- The help is the one manual: no skill is written for goals.
- To undo: done at the last landing is one match in `App::stand`; a default
  for the worker's choice is one in `App::shared`.
