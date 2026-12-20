# 83. A stdin reader a worker waits on is ended, not sent to the watch

Status: accepted

## Context

An engine's background shell may have a stdin that never closes (Claude
Code's is a socket). A command that names no file there, a `cat > x` or a
`python3 -`, waits for good, and all after it in the shell with it. Four
workers in two days each took a watch round, whose remedy was to end that
one process: the rest of the command ran, and the worker went on.

## Decision

- A stuck worker (ADR 0023) whose every background tree is one line of
  processes down to a stdin reader has the daemon end that reader, and is told.
- A reader is a `cat`, `tail`, `grep` or `python -` that names no file, its
  stdin a pipe or a socket whose other end is open. At its end, `python -`
  runs the script it read: that is left to the watch, as any other process is.
- A tree is freed once: unmoved `stall_bound` later, or stuck on a reader
  again, it goes to the watch.

## Consequences

- Only macOS says whether the other end is open; elsewhere the watch sees to each.
- Starting background commands with stdin closed would end the cause, but the
  shell is each engine's, not factorium's.
