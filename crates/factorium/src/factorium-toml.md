How a repo says what gates it, cuts it and runs while the host is idle: every key of `factorium.toml`, the file at its root.

```toml
cache = ["node_modules"]
tmp_prefixes = ["wb-"]

[gate]
fast = "./gate.sh"
fast_limit = 900
slow = "./slow.sh"
slow_limit = 1800
regenerated = [".slimfit/baseline.json", ".truefit/models/*.json"]
resources = ["web-mac"]

[gate.left_out]
truefit = "no real system to tie to yet"

[gate.needs]
ffmpeg = "ffmpeg -hide_banner -filters | grep -q ' drawtext ' || { echo 'brew install ffmpeg-full' >&2; exit 1; }"

[cut]
steps = ["./release.sh build $FACTORIUM_VERSION"]
wait = "./release.sh publish $FACTORIUM_VERSION"
formula = "me/tap/web"
limit = 1800

[idle]
steps = ["./soak.sh"]
tasks = "slimfit --version && slimfit next --all"
every = 86400
limit = 7200
resources = ["web-mac"]
```

Every table and key is optional, but `steps` in a `[cut]`; a repo without the file has every default. A key not listed here, or a value of another type, is an error naming it: `factorium checkout show <checkout>` reads the file at the base as last fetched, and answers that error.

A command is one string, a shell line run by `sh -c` at the root of a tree checked out for it; to run several, join them with `&&` or call a script. A limit is a whole number of seconds, counted from the command's start, not while it waits in the heavy queue; past it the command is ended and is red. It is wall-clock time, never stretched for a loaded host: set it well over the slowest green run measured under load. A command is also ended once it has run while another waited for the host longer than the setting `hold_bound`, {const:HOLD_BOUND} s by default, whatever its limit: keep a limit within that; a gate ended this way (or by `unqueue`, a stop, a signal, or a backend run that went away with no answer) is not recorded as a red of its tree and is asked for again, up to a bound, past which it is a finding naming how the runs ended. `[cut]`'s `wait` alone is in no queue, and only its limit ends it.

However it is ended (its limit, `hold_bound`, an urgent issue's command cutting it short, an unqueue), a command runs as the leader of a session of its own, and every process of that session, the shell and all it started, is sent TERM at once, then KILL {const:GRACE_S} s later to each one left: only those, never a process outside it. So a script's `trap … EXIT` (or `TERM`) runs while its children are ended beside it, and has {const:GRACE_S} s: a cleanup there is quick and waits on no child. A process that starts a session of its own (`setsid`, a daemon) is not in the run's, and is not ended. Then the run's `TMPDIR` is removed (below).

What a command prints, stdout and stderr together, is read whole: no size, line or width is cut. An answer's `tail` is its last {const:TAIL_LINES} lines. A gate's whole output, green or red, is also kept in a file, `gates/<checkout>/<ms>-<fast or slow>-<commit>.log` beside the store, the newest {const:OUTPUTS_KEPT} runs of each checkout; a red's message ends with its path.

The tree a command runs in, like a worker's worktree, has no git submodule checked out: factorium runs no `git submodule`. A repo that needs one runs `git submodule update --init` in the command itself, before what reads it.

A command inherits the environment of whoever runs it. The daemon runs the landings' gates, and its promotions, cuts and idle work, with the `PATH` `factorium service install` was run with, and without `FACTORIUM_WORKER`, which a worker's session has: so under `factorium worker gate` a step may run only the factorium commands a worker may (`factorium worker --help`), where the landing's gate is not held to them.

A landing's gate has `{const:MERGED_ONTO}` in its environment: the full hash of the commit its branch was merged onto, the merge of the landing below it, or proving's tip for the lowest. A checkout's landings are gated at once, each on the one below, before proving moves to any, so `origin/<proving>` may be older than that commit: a check of what this one change adds (its lines, its files) takes it from `{const:MERGED_ONTO}` to `HEAD`. A landing merged again, as the one below it landed or fell, has its gate told the new commit. No other command has it: neither a promotion's gate, which holds no one change, nor `factorium worker gate`, a cut or idle work; there, take the change from where it left proving.

A command's `TMPDIR` is a directory of its run's own (all `steps` of one `[cut]` or `[idle]` share it, with the tasks line; `wait` has another): new and empty, on a short path (a Unix socket's holds 104 bytes on macOS), in `tmp` beside the store, so neither the user's own `$TMPDIR` nor `/private/tmp`. factorium removes it with all it holds once the run has ended, green, red or ended by a limit. So make temporary files under `$TMPDIR` and count on nothing there from an earlier run: what a build keeps between runs goes in `cache`, or under `~/.cache`. A server a command starts and leaves running for later runs (`sccache`'s) loses its `TMPDIR` with the run: start it with one that stays. The same holds for `factorium worker gate`, `worker exclusive` and `heavy run`; a worker's session has one too, removed with its worktree.

So two runs at once share no lock a tool keeps in `$TMPDIR` (SwiftPM's on its scratch path, `xcodebuild`'s for packages, `uv`'s), and neither waits for the other. A path outside the worktree that two runs may build in (one under `~/.cache`, say) needs a lock of the checkout's own, beside that path, held while it builds there. On macOS, Foundation's `FileManager.temporaryDirectory` and `NSTemporaryDirectory()` ignore `TMPDIR` and answer the user's own directory: a test that looks there for what a tool made in `$TMPDIR` looks in the wrong place; read the variable instead.

Each is read from the commit it is about: the gate from the tree it gates (so a landing that changes `fast` is gated by its own), `regenerated` from what a branch is merged onto, `[cut]` and `[idle]` from the base's tip.

- `cache` (a list of directories, none by default): build caches kept from one landing, promotion, cut or idle run to the next, each of which runs in a tree of its own; `target` is always kept. Each is relative to the root; an absolute one, or one holding `..`, is ignored. It belongs to no table: write it above the first `[table]`.
- `tmp_prefixes` (a list of strings, none by default): what the names of the entries its gates and idle work make in the host's shared temporary directory start with, where that is not the checkout's name and a `-`, `.` or `_`. A new entry there is charged to a run only by one of these (`factorium doctor --help`); an empty one is ignored. Declare one no other repo's entries start with. It belongs to no table, as `cache`.

## `[gate]`

- `fast` (a command, `{const:FAST}` by default, which checks nothing): the fast gate. It runs on every landing, on the branch merged with proving, and by `factorium worker gate`.
- `fast_limit` (seconds, {const:FAST_LIMIT} by default): the limit of `fast`.
- `slow` (a command, none by default): only what `fast` lacks (a release build, a long suite), run before a promotion moves the base. Never call the fast gate in it: a promotion runs `fast` first by itself when no green landing gated the tip. With nothing slow, leave it out.
- `slow_limit` (seconds, {const:SLOW_LIMIT} by default): the limit of a promotion's gate when there is a `slow`, for `fast` and `slow` together when it runs both.

Which of them a check belongs in follows from its time, measured under load: in `fast` while `fast` stays within `fast_limit`, as every landing waits on it; in `slow` while `fast` and `slow` together stay within `slow_limit` and `hold_bound` both ({const:HOLD_BOUND} s by default: a promotion's gate is ended there while another waits for the host, so that, not {const:SLOW_LIMIT}, is what a slow stage may count on); past that, a step of `[idle]`, which holds no landing or promotion back.
- `regenerated` (a list of paths, none by default): the records the gate itself rewrites (a baseline, a generated file), each a git glob from the root: `*` stays within a directory, `**/` crosses them. It may match nothing yet. A landing whose only conflicts are in them is not red: it takes proving's copy of each, with the branch's entries in any top-level JSON array whose key starts with `kept` added, and lands them as its gate left them. Name no file written by hand: the branch's side of it would be lost.
- `resources` (a list of names, none by default): the host's named resources each gate holds besides the host itself, such as a device one run uses at a time. Each is declared on the host first (`factorium settings --resource <name> --slots <n>`); a gate naming one the host lacks is red.
- `left_out` (a table, `[gate.left_out]`, empty by default): each fit whose config is at the root and that the gate leaves out on purpose, `<fit> = "<why>"`, the fit one of {const:FITS}. A fit configured, not called by the gate and not here is a finding of `factorium doctor`; a gate that makes truefit's older `truefit contract` and not `truefit check` calls it, and doctor names that quietly (`factorium checkout show --help`).
- `needs` (a table, `[gate.needs]`, empty by default): what the gate needs of the host that its tree does not bring (a program, a version of it, a licence), `<name> = "<check>"`, the check a command that exits 0 where the host has it and otherwise says how to fix it: its last {const:SAID_LINES} lines are what `factorium doctor` shows. Before each gate, landing's or promotion's, every check runs at the root of the gate's tree, outside the heavy queue, so make it take seconds: past {const:CHECK_LIMIT_S} s it is ended and has failed. One that fails is the host's lack, not a red: the gate is not run, its landing or promotion waits, doctor names it with what the check said (`need:<checkout>:<name>`, a finding for the watch), and it is checked again about every {const:RECHECK_S} s until it passes, when the gate starts. Run by hand (`factorium worker gate`, `factorium promote`) the gate is refused instead, `host_lacks`. A device one run uses at a time is one of `resources`, not a need. `[cut]` and `[idle]` check none of them.

## `[cut]`

How a version is made from the base; without this table the repo is never cut. Versions are origin's tags: the highest `v<major>.<minor>.<patch>` with its patch number plus one, `v0.1.0` first; for a new minor or major, push its tag by hand, and the next cut goes on from it. Once every step passes, factorium tags the commit the steps leave checked out and pushes the tag, so a step that writes the version into a file commits it, and no step needs to tag; a step that does push the version's tag must put it on that same commit, and take it back if it fails. A base the highest tag is already on, or past (another cut's), is not cut again as an older version: its cut runs no step and installs that version. A version whose tag is found on origin on another commit than the cut's, as another host cut it meanwhile, is left to that host, no failed cut. Where the version found tagged has no `formula` in Homebrew yet, it is asked for once a minute and installed once it is there; only past `formula_bound` (a setting) is it a finding. A tag taken back leaves the version to be cut here.

A checkout whose root `Cargo.toml` pins another checkout by git `rev` is filed one issue to move the pin when it falls behind: to that one's latest cut where it declares `[cut]` (nothing before its first), else to its base's tip. So with a `[cut]`, a library's landings reach its dependents only once they are cut.

- `steps` (a list of commands, required): run in order, the version (`v0.1.1`) in the environment as `FACTORIUM_VERSION`. The first red one fails the cut, which is tried once more `cut_retry` (a setting) later and is a finding if that fails too. One that exits {const:NO_ROOM} (`EX_TEMPFAIL`), and so `wait`, says that nothing is wrong with the repo: the host that makes the release had no room (GitHub gave its job no runner). That cut is tried again 15, 30, then every 60 min, whole, from its first step, for as long as it takes, and is a finding only past `cut_room_bound` (a setting). Exit so for that alone, once the script's own tries are over, its tag taken back first.
- `wait` (a command, none by default): run once every step passed, in the same tree with the same `FACTORIUM_VERSION`, for the part of a cut that only waits for a release made elsewhere: it pushes the version's tag, starts the remote run and waits for it. It is not in the heavy queue: it holds neither the host nor anyone up, and `hold_bound` does not count it, so do no work of the host's in it (build in `steps`). Once it passes, factorium tags as after the steps: the tag `wait` pushed, on the commit the steps left, is kept as it is, and one on another commit is no tag of this cut's (left to the host that cut it, or the cut failed). Red, it fails the cut as a step does, and takes its tag back first. Ended by its limit with its tag still on origin, the cut has not failed: the version is waited for as one another host tagged, until `formula_bound`. A daemon that swaps to a newer factorium leaves it running, and the new one goes on with the cut. One that stops ends it, with {const:GRACE_S} s to exit, and the next one finds the tag the same way, or, without one, cuts again. So on TERM leave the tag and the remote run, or take back both.
- `formula` (a string, none by default): the Homebrew formula the steps publish, as `brew` names it (`me/tap/web`), installed or upgraded on this host to the version once it is tagged. An install that finds a newer version of it in its place (another cut's, installed first) is superseded: the cut is made, its answer names that version as `superseded`, and it is no failure. Without it (an app, a library) the cut ends at the tag, and nothing is installed. Once it is installed, factorium runs `rolesmith source update && rolesmith sync --global`, so the tap's agent tools reach this host's global agent file.
- `limit` (seconds, {const:SLOW_LIMIT} by default): the limit of each step, and of `wait`, counted from its own start.

## `[idle]`

Work run on the base's tip only while the host is idle; without this table there is none. When it runs, and what its tasks line prints, is `factorium idle --help`.

- `steps` (a list of commands, none by default): commands too slow for any gate (a soak), run in order; the first red one ends the run, red. Nothing `tasks` needs goes here: an overdue run skips the steps.
- `tasks` (a command, none by default): the tasks line, run after the steps, or alone in a fresh clone when overdue, so it does itself what it needs (installs packages, runs a scan it reads); its printed tasks are filed as one issue, a list. Tasks of several tools are one line joined with `&&`.
- `every` (seconds, {const:EVERY} by default): at most one run per this, from the last run's start.
- `limit` (seconds, {const:SLOW_LIMIT} by default): the limit of the steps and the tasks line together.
- `resources` (a list of names, none by default): the host's named resources the run holds besides the host itself, the tasks line run alone too, as `[gate]`'s `resources`; a run naming one the host lacks is red. While one is held or down the daemon starts no such run and asks again each tick, keeping it no place in the queue, and other checkouts' idle work goes on; `factorium idle` waits in the queue. The daemon's run on an idle host ends, unrecorded, once another waits for a resource it holds.
