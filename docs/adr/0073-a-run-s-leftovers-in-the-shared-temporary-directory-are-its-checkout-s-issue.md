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
  `tide-xcode-hostbuild.<pid>.*` of four tide-xcode gates still running, and
  slimfit's with `bk-gate.*` of a bizkernel gate still running, its Postgres in
  it. So three kinds of entry are not a run's, each of the next three.
- One named `<…>.<pid>.<random>` whose pid still runs: in progress, not left.
- One a process of the run user still holds, a file open under it or its
  working directory in it, whatever its name: in progress too. `lsof` lists
  them once as the run ends, only when an entry is new; where it
  cannot tell within two minutes, nothing is charged: a leak shows again at the
  next run.
- One named for another listed checkout (`<checkout>-`, `.` or `_`, the longest
  listed name), which that checkout's own runs answer for.
- A process a run itself leaves behind, still holding its entry as the run
  ends, excuses that entry too: `lsof` does not say whose run started it.
- What any other process of the user left is still charged: the issue's
  worker tells, and closes one that is not its checkout's.
- A worker's own `worker exclusive` runs and a cut are not measured.
