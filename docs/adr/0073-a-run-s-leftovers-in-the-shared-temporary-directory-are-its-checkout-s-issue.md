# 73. A run's leftovers in the shared temporary directory are its checkout's issue

Status: accepted

## Context

On 2026-12-14 the host's disk filled (13.1 GiB free of 2 TB) and doctor said
only `unstarted: disk: 13.1 GiB free, under the floor of 20 GiB`: every
worker stopped, and nothing said why. Gates and idle runs had left 13,767
`tide-xcode-project.*` directories in `/private/tmp` within two days, about
54–63 MiB each, and some 42,000 small ones of two other checkouts; free space
went from 24.8 GB to 12.5 GB in about an hour after a cleanup, as
measured on the host that day.

## Decision

- Each gate, landing gate and idle step the heavy queue runs is measured: the
  run user's entries in `/private/tmp` (`/tmp` off macOS) are read as its steps
  start, their names only, and as it ends; the new ones still there, each sized
  with everything under it, are what it left, grouped by their names' prefixes.
- What a run left is recorded (the stream `tmp`), a quiet doctor finding
  `tmp:<checkout>` for two days after, and filed on its checkout: one open issue
  of a fixed title, each later run that leaves some a comment on it, as
  frictionfit's reports are.
- While the disk is under its floor, doctor's disk line in `unstarted` names the
  largest growth measured in those two days: checkout, prefix, entries, bytes.
- factorium removes nothing there. A sweep on a timer hides the bug and races
  running tests; the leak belongs to the repo that makes it.

## Consequences

- A run beside others could be charged with what any of them made while it ran.
  Such charges were seen on 2026-12-15: tide-cli's gate was charged with
  `tide-xcode-hostbuild.<pid>.*` of four tide-xcode gates still running, so
  two kinds of entry are not a run's: one named `<…>.<pid>.<random>` whose pid
  still runs, in progress, not left; and one named for another listed checkout
  (`<checkout>-`, `.` or `_`, the longest listed name), which that checkout's
  own runs answer for.
- Neither tells another worker's scratch directory named as the gate names its
  own: on 2026-12-15 bizkernel's gate was charged with `bk-72pg.*`, a Postgres
  running in it, of a worker's `worker exclusive` command still going. So an
  entry held as the run ends (it, or a file under it, open or a working
  directory, as `lsof` lists them) by a process that ran before the run
  started, or descends from one that did, is not the run's. A job the run
  left behind descends from none, its parent gone: what it holds stays the run's.
- Nor is one held by a process whose session's leader lives, as a Postgres
  `pg_ctl` started: slimfit's gate was charged with a later bizkernel gate's
  `bk-gate.*`. The price: such a daemon of the run's own excuses its entry too.
- Where `lsof` takes over two minutes, nothing is charged.
- What any other process of the user left, or uses without holding it at that
  moment, is still charged: the issue's worker tells, and closes one that is
  not its checkout's.
- A worker's own `worker exclusive` runs and a cut are not measured.
