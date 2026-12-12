#!/bin/sh
# The fast gate (factorium.toml's `[gate] fast`): what every landing needs, run on its merge
# with proving. The release build and the models whole are the slow gate's
# (./slow.sh), before a promotion moves the base.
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

# Run independent non-slimfit checks in parallel; keep `slimfit check` alone
# afterwards so no concurrent compile perturbs its CPU/wall measurement.
tmp=$(mktemp -d "${TMPDIR:-/tmp}/factorium-gate.XXXXXX")
pids=""
cleanup() { rm -rf "$tmp"; }
abort() {
    for p in $pids; do kill "$p" 2>/dev/null || true; done
    rm -rf "$tmp"
    exit 130
}
trap cleanup EXIT
trap abort INT TERM

# Check the code, then build the stand-in once for the contract cases.
# truefit checks those cases and the promises against the test list.
(
    ./checks.sh
    cargo build --quiet -p factorium --example standin
    truefit_said=$(truefit --version 2>&1) || truefit_said="no truefit: $truefit_said"
    truefit_has=$(printf '%s\n' "$truefit_said" | sed -n 's/^truefit \([0-9]*\.[0-9]*\.[0-9]*\).*/\1/p')
    if [ "$(printf '%s\n' 0.1.44 "$truefit_has" | sort -t. -k1,1n -k2,2n -k3,3n | sed -n 1p)" != 0.1.44 ]; then
        echo "gate: \`truefit check\` needs truefit 0.1.44 or newer, and this is: $truefit_said. Upgrade it: brew upgrade sunfmin/tap/truefit (or brew install sunfmin/tap/truefit); a CI that installs it from a pinned tap commit (TAP_REV in .github/workflows/gate.yml) moves that commit to one that has it." >&2
        exit 1
    fi
    FACTORIUM_STANDIN_PREBUILT=1 truefit check
) >"$tmp/1.out" 2>"$tmp/1.err" &
p1=$!; pids="$pids $p1"

# The release script parses, and its cut runs against fakes (docs/adr/0004):
# cheap, so a change to it is held at its landing.
(
    sh -n packaging/release.sh
    sh packaging/release-test.sh
) >"$tmp/2.out" 2>"$tmp/2.err" &
p2=$!; pids="$pids $p2"

# Each model truefit.toml declares has its states recorded (models/margin.sh
# --names), and each model whose spec or config the landing changes stays
# within half again its record (--landing; checked against a fake truefit by
# models/margin-test.sh): a landing that changes no model runs none, the
# models whole are ./slow.sh's.
(
    models/margin.sh --names
    sh models/margin-test.sh
    models/margin.sh --landing
) >"$tmp/3.out" 2>"$tmp/3.err" &
p3=$!; pids="$pids $p3"

# Each document in its one home, within its budget, and no tracked file
# citing this host's tracker anew (docfit.toml; `docfit check --help`).
docfit check >"$tmp/4.out" 2>"$tmp/4.err" &
p4=$!; pids="$pids $p4"

rc=0
wait "$p1" || rc=$?
wait "$p2" || rc=$?
wait "$p3" || rc=$?
wait "$p4" || rc=$?
for i in 1 2 3 4; do
    if [ -s "$tmp/$i.out" ]; then cat "$tmp/$i.out"; fi
    if [ -s "$tmp/$i.err" ]; then cat "$tmp/$i.err" >&2; fi
done
if [ "$rc" -ne 0 ]; then
    exit "$rc"
fi

# The tests run once, instrumented, under slimfit (docs/adr/0032). What
# `slimfit check` holds is slimfit's, test time among it (`test_seconds`,
# the tests' CPU time): `slimfit check --help`, `slimfit help mutants-scope`.
# On red, each failing test's output (nextest's status line to the next
# one's) goes to the gate's log: the test log is in the gate's work dir,
# which a promotion removes, so its panic would say which wait failed nowhere.
slimfit check || {
    rc=$?
    awk '/^ *[A-Z][A-Z0-9 ]* \[ *[0-9.]+s\]/ { on = $1 != "PASS" && $1 != "SLOW" && $1 != "SKIP" }
        /^─|^  Cancelling/ { on = 0 }
        on' .slimfit/out/rust/test.log >&2 2>/dev/null || true
    exit "$rc"
}
