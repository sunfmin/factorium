# 11. Each resource has one queue, shortest declared hold first

Status: accepted

## Context

Some things one worker uses at a time: a phone, a build host. Ordering
their users by hand-made `issue block` chains between issues guessed how
long each issue takes, which nobody knows before it starts. A holder
knows how long it holds when it asks.

## Decision

- A resource is a name and a capacity rule, with one queue each, the rule
  of `crates/domain/src/heavy/queue.rs`: the shortest declared hold first — a hold's `--for`; a command declares none and is read as `hold_default` — oldest first among equals; one waiting past `starve_bound` goes ahead of all that have not, oldest first, so a long one never starves.
  The order is the resource queue's, never the issue's.
- A named resource is declared in the host's settings (`settings
  --resource <name> --slots <n>`), never in a checkout's `factorium.toml`:
  a phone serves every checkout on the host. `slots = n`: n holders at most (1 is a mutex).
  The resource `host` is never declared; its rule is the room the host's
  readings allow (ADR 0010). A new kind of lock is a new rule and nothing
  else.
- A command asking for several is granted all at once or not at all: one waiting for a resource whose slots are all held is passed over in every queue, as a stale one is, so it holds none up and never holds one while it waits for another.
- A worker's hold across commands (`worker hold`) waits as a command does; with `--between 22:00-07:00` (the host's local time, every day) it is passed over outside its window, joining the line only inside it, its starve bound counted from the window's opening; granted, it outlives its waiter until `worker release <name>` or its worker ends, and the worker's own commands asking for what it holds run inside it, taking no slot of their own.
- A hold released or given back while its worker's commands run inside it keeps its slot, starts none anew inside, and ends with the last of them: `slots = n` holds throughout.
- A repo's gate and its idle run may each name the resources it holds besides `host` (`resources` of `factorium.toml`'s `[gate]` and `[idle]`): a device one run may use at a time. Stacked landings' gates then take it in turn through the queue, each limit starting once it holds it, so none is ended while it waits; a lock of the repo's own, which the queue cannot see, would count that wait. The name is the host's settings': one they do not declare makes the run red, naming the fix. The daemon's idle run ends once another waits for one it holds.
- A hold is never cut short, whatever the hold bound; past its declared until it is a finding for the watch, as a silent worker is.

## Consequences

- A named resource is given back by one path: its command ends,
  `release`, or its holder is gone, which the next tick gives back.
- What doctor's `resources` and `workers` show of each resource is their
  `--help`'s.
- Promotion, cut, the issue claim and the accounts' windows are not
  resources; each becomes a rule when a second need shows.
