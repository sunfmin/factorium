# 14. Idle work runs only on an idle host, and files one issue, its tasks a list

Status: accepted

## Context

Some checks are too slow for any gate, and the fits (slimfit, truefit,
docfit) find work nobody filed. Beside workers, either takes room
their gates need. Filed an issue each, tasks each pay for a worktree, gates
and a landing: in the 14 days to 2026-12-08, 893 landed, a median of 6 a
checkout on a day with any, 25 at most, about 670 hours in all; 36 waited.

## Decision

- A checkout's `[idle]` steps run in a work dir ([ADR 0017](0017-the-line-s-jobs-run-in-work-dirs.md)) at the base's tip while the host is idle, at most once per `every` (from the last run's start) and within `limit` for all the steps.
  It takes a heavy slot after the lines' moves and the tick's start, so it never goes ahead of a promotion, a cut, a worker's start or a waiting heavy command; the first tick that finds the host busy ends it, unrecorded.
- Its tasks line runs after the steps. A checkout has at most one open issue of idle tasks, listing all a run printed: rewritten by each run until a worker starts it, then left be.
  One for all, not one a fit or a file: they share the gate and landing, which is what is saved. The owner: 「我们现在开票分得太细的这个毛病。」, then 「按推荐」.
- Its worker lands the tasks together, a commit each. From the tasks window's close, which its brief gives, it begins no other task and hands in what is done; the next run finds the rest.
- A task a worker left with a why is not listed again, told by its kind, files and summary without its numbers; nor is one whose landing the tip read does not hold yet.
- Once a checkout's last run started more than `every` plus `tasks_bound` ago, its tasks line runs without an idle host, alone, at background priority.
  Without room it waits, its place kept.
- Its issues start only at night: within `tasks_window` (`00:00-08:00`, host time), after the other ready ones, and so does the tasks line run past `every` plus `tasks_bound`.
  Outside it they stay ready, held, no finding; one urgent, one an issue not held waits for, or one started is not held.
  Why: one evening 60 of 120 landings were idle work's, the host full. The owner: 「按你的建议，自动整理的票挪到夜里跑」.
- By hand, `factorium idle <checkout>` runs it now: a tick that finds the host busy does not end it, and `unqueue` ends it whole.
  It files by the same rule, so it never files a second open issue of idle tasks.
  It is refused when the base declares no `[idle]`, and while idle work of any checkout runs or waits on the host, naming that entry and `factorium unqueue <id>`.
- Every host with a checkout of the repo would file the same tasks: `checkout edit --no-idle` turns it off on one host.

## Consequences

- A worker that wants room waits at most a tick for idle work.
- A red run is a doctor finding until a later run is green; an answer of no tasks is red. A red run is retried on the next idle host once the base moves past its tip, without waiting for `every`.
