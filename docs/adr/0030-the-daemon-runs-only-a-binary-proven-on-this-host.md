# 30. The daemon runs only a binary proven on this host's database

Status: accepted

## Context

Nobody restarts the daemon by hand: a cut installs a new formula, and the
daemon must move to it by itself. A binary that cannot read the store
would fail every tick, and a newer one may write an
event an older daemon cannot read.

## Decision

- A daemon Homebrew installed notes its formula's link at start; once the link names another version, it execs the link between ticks, as the same pid, once that binary is proven to open this host's database.
- The proof answers `doctor` on a copy (SQLite's `VACUUM INTO`), never the
  live file. Each binary is proven once on the host, processes taking turns
  on its lock; a tick only starts it, beside the ticks, and swaps once it
  passed. A cut proves its install right after it; one that fails is a
  failed cut.
- Work beside the ticks a restart waits for (a line move, the upgrade, a send) holds the swap. Held past `swap_hold_max`, none starts; what runs ends, and the daemon swaps. A newer version linked meanwhile keeps the count and the drain; only a swap, or none left to swap to, ends them. A cut holding it holds no landing: it may wait on a remote runner. Doctor names a held swap (`daemon:swap-held:<version>`), its versions and what holds it.
- A daemon of an older version whose store holds a newer event fails its ticks; a failed tick still starts that proof and swaps once it passed.
- A tracker a newer version built is left to it: the daemon's ticks fail `newer_version` until it swaps. Once nothing takes over (the link's proof failed, or the daemon went back from it), the daemon rebuilds the tracker as its own version.
- Which host installs: a host one of whose checkouts declares the cut of the daemon's own formula (its base, as last fetched, names it in `[cut]`) installs it at that cut, and only then.
- Every other host upgrades from the tap each `upgrade_every`, while no
  line move runs; a failure is a finding (`daemon:upgrade`), as a link
  whose proof failed is (`daemon:refused:<version>`).
- An install or upgrade keeps the keg before (`HOMEBREW_NO_INSTALL_CLEANUP`).
  A link the daemon refuses is put back on the keg it runs (opt, PATH's
  links, Homebrew's linked record), so every `factorium` on PATH reads the
  store; the refusal names what it put back, and stands while the link
  names that version. A Homebrew binary's first good tick, once the link
  names its keg, removes the formula's kegs of versions before it (a newer
  one refused stays); a cut whose formula has no factorium to prove removes
  them at once.
- A binary's first good tick keeps a copy of it (`binary/<version>/bin/`).
  A linked binary whose ticks fail `tick_failures_max` in a row before its
  first good one execs the kept copy, reading no database to decide it;
  that one records the rollback, a finding, and swaps to no link naming
  the version it left.

## Consequences

- No session stops the daemon: the guard refuses `stop` (ADR 0026).
- Scenarios: `crates/factorium/tests/scenarios/upgrade.rs`.
