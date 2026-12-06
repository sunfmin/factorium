# 54. The installed Flux is followed at its rev

Status: accepted. Adds to [ADR 0050](0050-a-dependency-that-cuts-is-followed-at-its-cuts.md)

## Context

On 2026-12-06 at 19:36 the host's Homebrew flux-toolchain moved from
2026.11.29 to 2026.12.06, built from another Flux commit. The verify step
of agent-cli's skeleton refuses a tree whose flux-rs.git pins differ from
the rev the installed toolchain was built from, so from then on every
landing in the 14 Rust checkouts pinning Flux went red. Nothing filed the
bumps: ADR 0050 follows only a dependency that is a checkout, and Flux is
none. flux-toolchain has no `[cut]` either: its daily build takes Flux's
newest nightly, so the rev moves whenever Flux publishes one. The watch
filed the 13 bumps by hand, after the first red.

## Decision

- The Flux a checkout must pin is the one the host has installed: the
  `"flux"` commit in `share/flux-toolchain/inputs.json` of the keg
  Homebrew links `sunfmin/tap/flux-toolchain` to, where verify reads it.
  Its version is that keg's.
- A checkout whose proving tip's `Cargo.toml` pins
  `github.com/flux-rs/flux` at another rev gets one issue, "Bump Flux to
  <short rev>, the rev flux-toolchain <version> is built from", on the tick
  that sees the install, before a landing finds the change by going red.
- As ADR 0050: one open bump of Flux per checkout (any title starting
  "Bump Flux to "), none while every Flux pin is that rev. An open bump
  naming another rev is retargeted, its title and body rewritten (a live
  worker on it is told), not doubled.
- The decision is the domain's (`bump::flux`); the daemon reads the pins,
  the keg and the open issues. No toolchain installed, nothing is filed.

## Consequences

- A Flux nightly reaches every checkout pinning Flux as one issue each,
  as soon as the host installs it, whether or not a landing is waiting.
- The rev followed is this host's install: a host that upgrades the
  toolchain late files late, as its verify also goes red late.
