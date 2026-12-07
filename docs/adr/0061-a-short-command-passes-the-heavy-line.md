# 61. A short command run by hand passes the heavy line

Status: accepted. Adds to [ADR 0059](0059-the-heavy-queue-starts-by-learned-cost.md)

## Context

Workers run nearly every check through `worker exclusive`, short ones
too. Over the 24 hours to 2026-12-07, 1953 such commands ran here, the
median for 11 s, the 90th percentile for 93 s, after a median wait of
376 s. A command of seconds waited minutes for its turn. Dropping the
queue was turned down: big builds would then starve gates of cores, as
[ADR 0051](0051-past-the-load-bound-nothing-starts-not-even-alone.md)'s
red gates showed. Leaving it to workers was turned down too: they wrap
11 s clippy runs in it today.

## Decision

- A command run by hand (`worker exclusive`, `heavy run`) asking for the
  host alone is short when its last 5 measured runs, the same command in
  the same checkout as its cost is learned
  ([ADR 0059](0059-the-heavy-queue-starts-by-learned-cost.md)), took under
  30 s at their 90th percentile (nearest rank: of 5, the longest). It is
  learned once, as it is queued.
- A short command starts at once: no line, no CPU room. Memory and disk
  still hold it, as they hold a worker's start
  ([ADR 0058](0058-admission-holds-a-start-only-on-what-it-takes.md));
  held so, it waits its turn as any other.
- It is still a heavy run: queued, recorded with what it took (so its
  history stays fresh) and counted in what starts beside it. Its run is
  marked `bypassed`, and `issue show --steps` shows it.
- With fewer than 5 runs, a longer 90th percentile, a named resource or a
  gate, it queues as before.

Backtested on the same 24 hours (each run judged by the 5 before it of
its command and checkout): 30 s and 5 runs pass 11% of the commands run
by hand, 23.5 of their 210 queued hours, and those passed ran 5 s at the
median and 16 s at the 90th percentile. 60 s passed 14% but ran to 39 s
at the 90th percentile; 15 s passed 9%.

What it does since, over the last 6 hours (`runs`, `bypassed`, `queued_h`):

```sh
sqlite3 -readonly ~/.local/share/factorium/factorium.db "select count(*), sum(json_extract(row, '$.bypassed') is 1), round(sum(json_extract(row, '$.started_at') - json_extract(row, '$.asked_at')) / 3.6e6, 1) from \"rows:tracker:heavy_runs\" where json_extract(row, '$.ended_at') > (unixepoch() - 6 * 3600) * 1000 and json_extract(row, '$.hold') is not 1 and json_extract(row, '$.lands') is not 1 and json_extract(row, '$.what') not like '% gate of %' and json_extract(row, '$.what') not like 'cut of %' and json_extract(row, '$.started_at') is not null"
```

## Consequences

- Short commands can push the CPU past `cpu_busy_max` for their seconds;
  what they cost counts against the next start until a reading shows it.
- A command that grows past 30 s passes that once: of 5 runs the 90th
  percentile is the longest, so its next ask queues.
- An urgent issue's halt can still cut a short command short.
