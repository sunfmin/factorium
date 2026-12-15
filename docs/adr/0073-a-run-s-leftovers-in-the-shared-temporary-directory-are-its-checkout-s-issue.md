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
- A new entry is charged to a run only when its name ties it to the run's
  checkout: the checkout's name with a `-`, `.` or `_` after it, the longest
  listed name that fits, or a prefix the checkout declares (`tmp_prefixes` in its
  factorium.toml). One tied to no run is no checkout's finding.
- What a run left is recorded (the stream `tmp`), a quiet doctor finding
  `tmp:<checkout>` for two days after, and filed on its checkout: one open issue
  of a fixed title, each later run that leaves some a comment on it, as
  frictionfit's reports are.
- While the disk is under its floor, doctor's disk line in `unstarted` names the
  largest growth measured in those two days: checkout, prefix, entries, bytes.
- factorium removes nothing there. A sweep on a timer hides the bug and races
  running tests; the leak belongs to the repo that makes it.

## Consequences

- The directory keeps no maker, and every session of the user writes there.
  Charged with every new entry, a run was blamed for others': on 2026-12-15
  slimfit's and pstack-cli's gates for a bizkernel landing's `sccache*`, another
  for `x`, which some session's `> /tmp/x` wrote.
- A repo that names its entries otherwise (bizkernel's `bk-`) declares it. An
  undeclared leak is missed, rather than another's blamed.
- A tied entry named `<…>.<pid>.<random>` whose pid still runs is in progress,
  not left.
- Another worker's scratch directory may be named as the gate names its own:
  `bk-72pg.*`, a Postgres running in it. So an entry held as the run ends (it,
  or a file under it, open or a working directory, as `lsof` lists them) by a
  process that ran before the run started, or descends from one that did, is
  not the run's. A daemon the run left behind descends from none, its parent
  gone: what it holds stays the run's.
- Where `lsof` does not answer, unknown is not "nobody": nothing is charged,
  and a finding, `tmp:unjudged:<checkout>`, says why.
- What another session of the same checkout left, or uses without holding it at
  that moment, is still charged: the issue's worker tells.
- A worker's own `worker exclusive` runs and a cut are not measured.
