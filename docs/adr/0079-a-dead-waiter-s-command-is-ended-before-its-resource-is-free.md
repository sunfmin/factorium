# 79. A dead waiter's command is ended before what it held is free

Status: accepted

## Context

A heavy command runs in a session of its own, so it outlives its waiter. A
waiter killed on 2026-12-17 had its resource given back while its command
still drew on it: another run could have started beside it, and its load was
charged to nobody. Nobody waits for such a session, so its number may be
another's by the time its waiter is found dead.

## Decision

- Whoever finds a started entry's holder gone, the tick or another's ask,
  ends what the entry's session still runs, by the one path of ADR 0010, and
  only then takes it off the queue.
- The session is noted with when its leader started. A leader that started at
  another time is another's: that session is left alone.
- Its leader gone, what is left in the session is the run's: the system gives
  no process a number a live session has. Unless the host started since.
- A line job runs in the session of the backend's terminal (ADR 0070), whose
  closing spares a process that ignores SIGHUP in a group of its own. The
  terminal's shell writes its pid to a file, that session is the one noted,
  and whatever a run that did not end green left there is ended before its
  work dir goes.
- A hold has no command: it is given back as it is.

## Consequences

- Killing the waiter ends its command; `unqueue` is the way to stop one.
- Not told apart: a run that ended whole, and whose number then went to a
  session that lost its own leader too, before anyone found the waiter dead.
  Leaving every leaderless session alone instead would free a resource its
  command's children still use.
