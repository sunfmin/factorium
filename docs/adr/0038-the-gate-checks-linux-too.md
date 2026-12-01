# 38. The gate checks Linux too

Status: accepted

## Context

The fast gate ran clippy only for this host's target, macOS. libc's types
differ between the two: `dev_t` is i32 on macOS and u64 on Linux, so a
`u64::try_from(st.st_dev)` is clean on macOS and a `useless_conversion`
error on Linux. That error passed every landing for days. Only the GitHub
`gate` workflow, on ubuntu, saw it, and that workflow stayed red with no
one watching it. A check that can fail only where no one looks does not
hold anything.

## Decision

- `checks.sh` runs clippy a second time, `--target x86_64-unknown-linux-gnu`,
  with the same `--workspace --all-targets -- -D warnings`. On an x86_64
  Linux host the clippy line before it already checked that target, so
  the step is skipped there and needs no zig.
- `rust-toolchain.toml` lists the target, so rustup installs it wherever
  that file is read.
- Off Linux, libsqlite3-sys's build script needs a C compiler for Linux.
  `linux-cc.sh` is that compiler: zig's `cc`, minus the
  `--target=x86_64-unknown-linux-gnu` cc-rs adds, which zig rejects.
  The step sets `CC_x86_64_unknown_linux_gnu` to it itself. Nothing
  depends on the host's shell.
- zig's version is pinned once, in `linux-cc.sh`, which refuses any other
  version and says how to install it. `factorium.toml` has no place to
  declare a gate's tools (ADR 0037).
- The Linux build goes in `target/x86_64-unknown-linux-gnu`, next to the
  host's build in the same `target/`. It does not take the host's build's
  place.

## Consequences

- A Linux-only clippy error fails the landing and names its file.
- Its cost, measured on this host (arm64 macOS) on 2026-12-02 with
  `factorium worker exclusive` from an empty `target/`:
  host clippy 21s, then Linux clippy 17s cold and 0s warm. This is the
  order the gate uses, so in the cold Linux run the host's build was
  already warm. The host clippy
  run again afterwards took 0s, so its build was still there. To measure:
  `CC_x86_64_unknown_linux_gnu=$PWD/linux-cc.sh cargo clippy --workspace
  --all-targets --quiet --target x86_64-unknown-linux-gnu -- -D warnings`,
  timed after `rm -rf target/x86_64-unknown-linux-gnu` for cold, and timed
  again for warm.
- Clippy is all the step runs. Linux tests and a Linux build still run
  only on the GitHub runner.
