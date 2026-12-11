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

./checks.sh

# The release script parses, and its cut runs against fakes (docs/adr/0004):
# cheap, so a change to it is held at its landing.
sh -n packaging/release.sh
sh packaging/release-test.sh

# The tests run once, instrumented, under slimfit (docs/adr/0032). What
# `slimfit check` holds is slimfit's, test time among it (`test_seconds`,
# the tests' CPU time): `slimfit check --help`, `slimfit help mutants-scope`.
slimfit check

# Each stand-in of the scenario world answers its contract's cases
# (truefit.toml): the stand-ins alone, never the real programs.
truefit contract

# Each model truefit.toml declares has its states recorded (models/margin.sh
# --names), and each model whose spec or config the landing changes stays
# within half again its record (--landing; checked against a fake truefit by
# models/margin-test.sh): a landing that changes no model runs none, the
# models whole are ./slow.sh's.
models/margin.sh --names
sh models/margin-test.sh
models/margin.sh --landing

# Each document in its one home, within its budget, and no tracked file
# citing this host's tracker anew (docfit.toml; `docfit check --help`).
docfit check
