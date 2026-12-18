# 82. A shared sccache server keeps a durable TMPDIR

Status: accepted

## Context

`run-tmp.sh` exports a per-run `TMPDIR` (`factorium.XXXXXX`) and deletes it on
exit (ADR 0073). Under ADR 0078, the outer `TMPDIR` factorium passes to each
gate, idle run, and worker session is also removed when the run or worktree
ends.

An `sccache` server started cold during a run inherits its first client's
`TMPDIR` and outlives that run. Once that directory disappears, every later
compile through that server exits 254 (`Failed to create temp dir`, OS error 2).

## Decision

- `run-tmp.sh` reads Cargo's wrapper: `RUSTC_WRAPPER` when set (including empty
  `""`), else `cargo -Z unstable-options config get build.rustc-wrapper
  --format json-value`.
- When its basename is `sccache` or `rustc-sccache`, `run-tmp.sh` exports
  `FACTORIUM_CACHE_TMPDIR="${FACTORIUM_CACHE_TMPDIR:-/tmp}"`,
  `FACTORIUM_CACHE_WRAPPER`, and `RUSTC_WRAPPER="$PWD/cache-rustc.sh"`.
- `cache-rustc.sh` runs `FACTORIUM_CACHE_WRAPPER` with `TMPDIR` set to
  `FACTORIUM_CACHE_TMPDIR`.
- Nested `run-tmp.sh` calls (`checks.sh` in `gate.sh`) keep `cache-rustc.sh`;
  other processes keep the per-run `TMPDIR`.

## Consequences

- Cold and warm `sccache` servers stay usable after both `run-tmp.sh` and
  ADR 0078 remove their directories, sharing cache hits with direct wrapper
  calls.
- Explicit empty `RUSTC_WRAPPER=""` and other wrappers stay untouched;
  `cache-rustc.sh` is not named `sccache`, so `cc-rs` leaves `linux-cc.sh`
  unwrapped.

## Rejected

- Pre-starting `sccache` before `run-tmp.sh`: misses idle-timeout restarts; on
  `sccache 0.18.0` with a private socket, `--show-stats` did not start a cold
  server and a second `--start-server` bound a new listener on the warm socket.
- Passing `run-tmp.sh`'s outer `TMPDIR`: exits 254 once ADR 0078 removes it.

## Measurement

On `sccache 0.18.0` (2026-12-18), removing `factorium.XXXXXX` or the outer
per-run `TMPDIR` made the second compile exit 254. With `cache-rustc.sh` using
`/tmp`, the cold-then-outside sequence below runs in ~0.5 s with 3 requests,
1 hit, and 2 misses. Measure in `sh -eu` from the repo:

```sh
d=$(mktemp -d /tmp/cache.XXXXXX)
export SCCACHE_SERVER_UDS="$d/s" SCCACHE_DIR="$d/c"
trap 'sccache --stop-server >/dev/null 2>&1 || true; rm -rf "$d"' EXIT
r=$(rustup which rustc)
w=$(cargo -Z unstable-options config get build.rustc-wrapper --format json-value | jq -r .)
mkdir "$d/outer"
echo 'pub fn f() {}' > "$d/a.rs"
(export TMPDIR="$d/outer"; unset RUSTC_WRAPPER FACTORIUM_CACHE_TMPDIR; . ./run-tmp.sh; "$RUSTC_WRAPPER" "$r" --crate-name a --crate-type lib --emit=dep-info,link --out-dir "$d" "$d/a.rs")
rm -rf "$d/outer"
"$w" "$r" --crate-name a --crate-type lib --emit=dep-info,link --out-dir "$d" "$d/a.rs"
echo 'pub fn g() {}' >> "$d/a.rs"
"$w" "$r" --crate-name a --crate-type lib --emit=dep-info,link --out-dir "$d" "$d/a.rs"
sccache --show-stats
```
