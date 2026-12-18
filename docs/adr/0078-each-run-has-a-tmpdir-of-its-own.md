# 78. Each run has a TMPDIR of its own

Status: accepted

## Context

On 2026-12-16 the user's own `$TMPDIR`, where ADR 0073 had sent the repos,
held 1,016,794 entries, 820,077 of them `TemporaryDirectory.*`: SwiftPM leaves
five or six at each `swift build`.

Reading it once took 35 s, and tools read
it: `dsymutil` reads each directory above its output, so each link did. A
promotion passed its 1500 s limit (its greens: 705 to 1000 s); one test took
47 s there, 12 s in an empty `TMPDIR`; three of factorium's scenarios 675 s
and 3.8 s. Sweeping it was no cure: cut by hand to 135,643 entries, the
promotion passed its limit again; with its tests' directories under `~/.cache`
its 11 slow tests took 66 s.

## Decision

- Each run the heavy queue starts (a gate, a cut's steps, idle work, `worker
  exclusive`, `heavy run`), and a cut's wait, has a new, empty `TMPDIR`, which
  factorium removes once the run has ended, however it ended. It holds for
  every tool that leaves something; a sweep in each checkout is a copy in each
  and misses a run killed, and a daily one lets a day's 200,000 gather.
- It is `tmp/<pid>-<n>` in the data directory, as what counts is that no
  directory above it is crowded (none has over 100 entries), so never inside
  the user's `$TMPDIR` or `/private/tmp`; and the path is shorter than the user's own, as a Unix socket's
  holds 104 bytes on macOS.
- Its maker holds a `flock` on it. The daemon's tick removes one nobody holds:
  its maker was killed. The pid is for a reader; a pid comes back.
- A worker's session has one too, `tmp/<checkout>-<n>-<attempt>`, removed by
  the tick once the worker has ended and its worktree is gone.

## Consequences

- Nothing in `$TMPDIR` lasts from one run to the next. In the scripts of every
  checkout listed on 2026-12-16, no build kept files there. A server left
  running does: `sccache`'s, its `TMPDIR` removed, fails every compile (`Failed
  to create temp dir`). bizkernel starts it with `/tmp`; bizkernel-moonbit,
  which did not, is to.
- A process a run leaves running keeps running, its `TMPDIR` gone.
- The checks of `[gate.needs]`, probes and repairs keep the daemon's `TMPDIR`:
  they take seconds and build nothing.
- Runs at once share no lock a tool keeps in `TMPDIR`: SwiftPM's, on a scratch
  path and on its caches, `xcodebuild`'s for packages, `uv`'s. Two `swift build`s
  of one scratch path, a `TMPDIR` each: one failed in 2 of 3 tries. Two resolves
  into one empty cache: all passed, the cache skipped with a warning.
- It is left so: no checkout was found, by grep and by the locks' names, whose
  runs need that lock. A path two runs build in takes a lock of its checkout's.

## Rejected

No setting parts SwiftPM's locks from swift-driver's leftovers.

- One swept `TMPDIR` for all: the crowd again, a sweep that guesses what is in
  use. To take up once a lost lock breaks a checkout's build.
- Wrappers of `swift`, `xcrun` and `xcodebuild` on `PATH`: they miss
  absolute paths, and share the leftovers.
- Links to known locks: two first uses at once make two.
