# factorium

factorium runs AI coding agents on one machine while nobody watches. It
takes issues from a local tracker, gives each to a worker in its own
worktree, lands what passes the repo's gate onto a proving branch, promotes
that branch to the base once the slow gate passes, cuts versions, and keeps
the machine healthy. A resident watch agent deals with everything that goes
wrong.

- Its decisions and why: [docs/adr/](docs/adr/)
- It succeeds afkconvoy; what it left behind: [ADR 0037](docs/adr/0037-factorium-takes-from-afkconvoy-only-what-one-host-uses.md)

## Install

```sh
brew install sunfmin/tap/factorium
```

factorium cuts its own versions (`factorium.toml`, `packaging/release.sh`):
it builds them universal, and sunfmin/homebrew-tap's release workflow signs
them with Developer ID, notarizes and publishes them
([ADR 4](docs/adr/0004-cuts-are-signed-and-notarized-by-the-taps-workflow.md)).

The daemon runs as a launchd agent, restarted when it exits, using the
installing shell's PATH (git, backend, stablehand, engines). Use `--session
login` (`gui/<uid>`) when it needs the login keychain (a GitHub login `gh`
keeps there), at the price of stopping at logout; `--session background`
(`user/<uid>`, the default on a first install) runs with no desktop login.
Without `--session`, install keeps the session already installed.

For `background` only, launchd does not load it after a reboot: a boot loads
no Background agent from ~/Library/LaunchAgents, and only root's jobs run
before a login. So the first `factorium` command run after the boot loads it,
unless `factorium stop` stopped it. `login` loads at desktop login.

```sh
factorium service install [--session login|background] # write and load the plist
factorium service show [--session login|background] # show what install would write
factorium stop # unload it; `service install` starts it again
factorium service remove # unload it and delete the file
```

Logs go to `$XDG_DATA_HOME/factorium/daemon.log`. Missing programs at start
and consecutive tick failures (`tick_failures_max`) are `doctor` findings.

## Use

```sh
factorium checkout add web ~/src/web --base main --proving proving
stablehand command set 'claude-code=claude --dangerously-skip-permissions'   # engine commands & order (`stablehand order set`)
factorium issue add web "Fix the login" --body-file body.md   # - reads stdin
factorium run          # daemon in the foreground (the service runs it)
factorium doctor       # what needs you
factorium settings feishu_owner ou_xxx       # Feishu alerts via lark-cli (ADR 0040, 0041)
factorium settings owner_chat_dir ~/control  # unquoted Feishu replies (ADR 0042)
factorium spent web 198..222 --since 2026-11-25T00:00:00Z   # where time went
factorium spent --since 24h   # landing speed per checkout
factorium changes --follow    # stream commits
```

A repo declares its gate and cut (`factorium help factorium-toml`):

```toml
# factorium.toml
[gate]
fast = "cargo test"
slow = "./slow.sh"

[cut]
steps = ["./bump.sh $FACTORIUM_VERSION"]
```

How many workers one checkout runs at once is the host's, not `factorium.toml`'s:
the setting `workers_per_checkout` (`factorium settings workers_per_checkout <n>`,
default 6, [ADR 0016](docs/adr/0016-a-checkout-runs-at-most-workers-per-checkout.md)).

## Develop

`./gate.sh`: fmt, clippy for this host and for x86_64 Linux (off Linux it needs zig at the version `linux-cc.sh` pins, [ADR 0038](docs/adr/0038-the-gate-checks-linux-too.md)), the per-crate lines against their targets (shown, not held, [ADR 0031](docs/adr/0031-a-crate-s-line-target-is-a-trend-not-a-gate.md)), and the tests under `slimfit check`, which runs them once, instrumented,
against `.slimfit/baseline.json` (no failures, no more uncovered lines, tests
no slower than the baseline allows; [ADR 0032](docs/adr/0032-tests-only-at-the-outermost-layer.md)).

`./slow.sh`: the slow gate, before a promotion: the release build and the models.
The loop for a worker on factorium, mutation testing among it, is `slimfit --help`'s.
