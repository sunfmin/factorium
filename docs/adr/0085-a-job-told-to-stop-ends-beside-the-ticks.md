# 85. A job told to stop ends beside the ticks

Status: accepted

## Context

A red landing's stacked gates were ended inside the next tick, which waited
until their processes were gone, one gate after another: most of a slow tick,
while nothing else on the host was looked at.

## Decision

- A tick tells each heavy job beside it that must end to stop, all in that
  tick, and waits for none. A later tick collects each once its processes
  are gone.
- Until then its work dir and cache slot are its own: the sweep leaves
  them, and a landing stacked again takes another slot.
- A tree whose gate still ends is not gated again until that gate is
  collected, as both would be one entry of the heavy queue.
- A daemon that stops or restarts still waits for the jobs it ends.

## Consequences

- Idle work that gives way frees its place a tick later than its end.
- For as long as gates take to end, the disk holds their work dirs beside
  those of the landings stacked again.
