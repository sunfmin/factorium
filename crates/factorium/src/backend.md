What factorium asks of its backend, the program the setting `backend` names: every call it makes, each flag it passes and each field it reads of the answer.

A backend makes the git worktrees and terminals factorium's sessions and jobs run in. `factorium-rex` and `factorium-orca` are two; any program on the daemon's `PATH` that takes the calls below is another. A worker, a worktree or the watch stays on the backend that opened it when the setting changes. How one of them does what is asked is its own help's (`factorium-rex help all`).

An answer is one JSON object on stdout, exit 0; fields factorium does not name here are ignored. A refusal is an object holding `error`, a text, or any other exit: factorium tells it as `<backend> <noun> <verb>: <error>`, under its own refusal code `backend`; where stdout is no JSON, stderr is the why. Of the refusal's `faults`, `[{"code", "message"}]`, it reads only the one told under `worktree remove`. A call whose answer is said to be nothing needs an object all the same, `{"ok": true}`.

Every flag is passed as here, in this order, each value an argument of its own; what stands in `[…]` is passed only at times. No call but `terminal screen` and `terminal run` is timed by factorium: the backend must end by itself.

## Worktrees

- `worktree create --repo <repo> --name <name> --branch <branch> --rev <commit> --comment <comment>`: makes a worktree of the repo at `<repo>`, on a new branch at a commit. Answers `path`, a directory that exists.
- `worktree list`: answers `worktrees`, each `path`, `name`, `comment` and, optional, `identity`, what tells this worktree from a later one at the same path; `path` is taken for it where it is missing.
- `worktree set --path <worktree> --name <name>`: changes the name it shows. Answers nothing.
- `worktree set --path <worktree> --comment <comment>`: changes the comment it keeps. Never both flags in one call. Answers nothing.
- `worktree clear --path <worktree>`: closes every terminal in it. Answers nothing.
- `worktree remove --path <worktree> [--force]`: removes it and its terminals. `<worktree>` is its path, or the `identity` it was listed with. Without `--force` one holding uncommitted changes is to be refused and kept; with it they go too, as for a landing's or a cut's work dir. A backend that refuses `--force` with a fault whose `code` is `usage` and whose `message` names `--force` is asked again without it. Answers nothing.

## Terminals

- `terminal open --dir <dir> --title <title> --command <line> --group <group>`: opens a terminal in `<dir>` running a shell line, and leaves it running. Answers `handle`, a text, which every later call names it by.
- `terminal ready --handle <handle> --timeout 60`: waits, that many seconds at most, until its program can be typed at. Answers nothing.
- `terminal send --handle <handle> --text <text>`: types the text, then Enter. Answers nothing.
- `terminal press --handle <handle> --key <key>`: types the key's raw bytes (`\u001b` for Escape), no Enter. Answers nothing.
- `terminal deliver --handle <handle> --text <text> [--interrupt <key>]`: types the key first, if given, then the text and Enter, and watches whether a turn starts. Answers `delivery`: `submitted` (one started) or `queued` (none seen; factorium then looks in the session's own file).
- `terminal screen --handle <handle> --lines 200`: answers `status`: `running`, with `lines`, the last lines of the screen as rendered, a text each; or `exited`, its program ended or the handle is not known. No answer in {const:SCREEN_WAIT_S} s, a refusal or another `status` says nothing of the terminal, which is not taken for ended.
- `terminal list`: answers `terminals`, each `handle` and `title`: the live ones `terminal open` opened, none of `terminal run`'s.
- `terminal close --handle <handle>`: closes it. Its answer is not relied on: it is closed once `terminal list` no longer holds it. Answers nothing.
- `terminal run --dir <dir> --title <title> --group <group> --timeout <seconds> --command <line>`: runs a line to its end, in a terminal the owner can watch: a landing's gate, a promotion, a cut, idle work, `factorium heavy run`. Answers `exit_code` (the line's own, a whole number; `null` when a signal or the timeout ended it), `timed_out` (a boolean) and `output`, a text, what it printed. A line that fails is an answer, not a refusal.

`<title>` is at most {const:TITLE_MAX} characters, a longer one cut and ended by `…`. `<group>` is `factorium:<checkout>` for a checkout's workers and jobs, `factorium` for the watch, the owner's chat and `factorium heavy run`.

The `<line>` of `terminal run` is not the declared command alone: it first writes its shell's pid (`$$`) to a file, then sets the job's environment, so a backend passes it whole to a shell. A backend program still running 5 s past a step's `--timeout`, or when its job is stopped or out of time, is itself ended, TERM and then KILL to its session; on TERM it is to end what it runs. What is left in the session of the line's shell factorium ends too, unless the line exited 0.
