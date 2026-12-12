#!/bin/sh
# The checks ./gate.sh runs before the tests: the crates' lines (shown, not
# held), fmt, clippy for this host and for Linux (docs/adr/0031,
# docs/adr/0032, docs/adr/0038).
set -eu
cd "$(dirname "$0")"

# Prefer rustup's shims over a system/Homebrew cargo earlier on PATH so
# rust-toolchain.toml is honored without overriding test stubs on PATH.
PATH="$PATH:${HOME:-}/.cargo/bin"
case "$(command -v cargo 2>/dev/null || true)" in
/opt/homebrew/* | /usr/local/* | /usr/bin/*)
    if rustup_bin=$(command -v rustup 2>/dev/null); then
        rustup_dir=$(dirname "$rustup_bin")
        [ -x "$rustup_dir/cargo" ] && PATH="$rustup_dir:$PATH"
    fi
    ;;
esac
export PATH

tmp=$(mktemp -d "${TMPDIR:-/tmp}/factorium-checks.XXXXXX")
pids=""
cleanup() { rm -rf "$tmp"; }
abort() {
    for p in $pids; do kill "$p" 2>/dev/null || true; done
    rm -rf "$tmp"
    exit 130
}
trap cleanup EXIT
trap abort INT TERM

# Each crate's source lines against its target: a trend and a source of
# idle tasks, never a gate (docs/adr/0031-a-crate-s-line-target-is-a-trend-not-a-gate.md).
# The domain is tested only from the outermost layer (docs/adr/0032; its
# `[lib] test = false`): a test there is never built, yet reads as one that
# holds the code. Its rules are tested as scenarios, like
# crates/factorium/tests/scenarios/order.rs.
(
    ./lines.sh
    if grep -rnE '#\[(cfg\(test\)|test)\]' crates/domain; then
        echo "checks.sh: a test in crates/domain never runs; move it to crates/factorium/tests/scenarios" >&2
        exit 1
    fi
    cargo fmt --all --check
    # Where cargo-mutants is installed, flag exclusions left behind by a
    # rename or deletion. List only, without excluding the rules we check.
    if [ -f .cargo/mutants.toml ] && command -v cargo-mutants >/dev/null; then
        cargo mutants --workspace --list --no-config >"$tmp/mutants"
        sed -n "s/^[[:space:]]*'\(.*\)',[[:space:]]*$/\1/p" .cargo/mutants.toml |
        while IFS= read -r pattern; do
            if ! grep -Eq -- "$pattern" "$tmp/mutants"; then
                echo "checks.sh: no mutant matches $pattern" >&2
                exit 1
            fi
        done
    fi
) >"$tmp/1.out" 2>"$tmp/1.err" &
p1=$!; pids="$pids $p1"

cargo clippy --workspace --all-targets --quiet -- -D warnings >"$tmp/2.out" 2>"$tmp/2.err" &
p2=$!; pids="$pids $p2"

# Clippy for Linux too, where libc's types differ from macOS's (dev_t is u64
# there, i32 here), so a Linux-only error stops at the landing
# (docs/adr/0038, with its cost). On x86_64 Linux the line above was it
# already; elsewhere libsqlite3-sys's C is compiled by ./linux-cc.sh, zig's
# cc. Its artifacts sit in target/linux so host and Linux clippy run in
# parallel without contending on target/debug/.cargo-lock.
p3=""
linux=x86_64-unknown-linux-gnu
if [ "$(rustc -vV | sed -n 's/^host: //p')" != "$linux" ]; then
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/linux" \
    CC_x86_64_unknown_linux_gnu="$PWD/linux-cc.sh" \
        cargo clippy --workspace --all-targets --quiet --target "$linux" -- -D warnings \
        >"$tmp/3.out" 2>"$tmp/3.err" &
    p3=$!; pids="$pids $p3"
fi

rc=0
wait "$p1" || rc=$?
wait "$p2" || rc=$?
if [ -n "$p3" ]; then wait "$p3" || rc=$?; fi
for i in 1 2 3; do
    if [ -s "$tmp/$i.out" ]; then cat "$tmp/$i.out"; fi
    if [ -s "$tmp/$i.err" ]; then cat "$tmp/$i.err" >&2; fi
done
exit "$rc"
