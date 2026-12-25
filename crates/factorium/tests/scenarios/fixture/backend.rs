//! The workspace and terminal backend as the scenarios and truefit's `standin fake` run it: it
//! answers the backend contract (ADR 0070) host's `Backend` calls (crates/host/src/backend.rs),
//! one JSON object on stdout or `{"error": …}`, from the world a scenario sets; held to the
//! host's real backend by truefit's `backend` and `backend-claude` stand-ins (`truefit.toml`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use factorium::host::{Clock, Said};
use serde_json::{Value, json};

use super::{FakeHost, StandIn, flag, git_of};

/// A terminal the stand-in backend keeps: what started it, what was typed at it, and what it
/// shows.
#[derive(Clone, Debug, Default)]
pub struct Terminal {
    pub worktree: PathBuf,
    pub title: String,
    pub line: String,
    pub sent: Vec<String>,
    pub screen: Vec<String>,
    pub alive: bool,
    /// Its agent is in a turn that does not end (a hung call): a line typed
    /// with Enter queues behind it, and only Escape stops it.
    pub busy: bool,
    /// The backend does not see its agent's turns start (one that ends within a
    /// second, or starts right after an interrupt).
    pub unobserved: bool,
    /// Closed through the backend: it is listed no more.
    pub closed: bool,
    /// Its harness opened a dialog of its own: a line typed with Enter
    /// answers it and starts no turn; Escape dismisses it, back to its prompt.
    pub dialog: bool,
    /// How long the backend takes to read its screen (daemon.log, 2026-11-26: one slow
    /// answer held a tick 55 s); reads of other terminals are not held up by it.
    pub reads_take: Option<std::time::Duration>,
    /// The session its agent runs, as the app recorded it at its start
    /// (read by [`crate::fixture::World::run_of`] once a scenario first
    /// moves it): what its busy and idle, and each prompt it takes, are
    /// written to, by its harness's own stand-in.
    pub run: Option<Run>,
    /// Its agent writes each prompt it takes with Enter, idle and with no
    /// dialog up, to its session: a turn that took it and ended then.
    pub takes: bool,
}

/// The session a terminal's agent runs: its harness, the home the app
/// recorded for it at its start, and where it started, runs and its brief.
#[derive(Clone, Debug)]
pub struct Run {
    pub harness: factorium_harness::Harness,
    pub home: PathBuf,
    pub handed: factorium_harness::Handed,
}

impl Run {
    fn home(&self) -> factorium_harness::Home {
        factorium_harness::Home::recorded(&self.home)
    }

    /// Its turn is `open` or ended, at `at` (epoch seconds).
    pub fn write(&self, open: bool, at: u64) {
        self.harness.write_session(&self.home(), &self.handed, open, at).unwrap();
    }

    /// It took `said` as its user's prompt at `at` (epoch seconds), in a turn
    /// that ended then. Whether its harness's files say so.
    pub fn took(&self, said: &str, at: u64) -> bool {
        self.harness.write_took(&self.home(), &self.handed, said, at).unwrap()
    }
}

/// A terminal's screen at its shell's prompt, as zsh draws it.
pub const SHELL: &str = "felix@macnoMac-Studio web-1-1 % ";
/// The Escape key, as the backend is given it to type.
pub const ESCAPE: &str = "\x1b";
/// A terminal's screen with its harness up: its prompt, and a footer with
/// the words a harness that names some shows once up (Kimi Code's).
pub const UP: &str = "› Ask anything · ? for shortcuts · context: 0% (0/1M)";

/// What runs while the backend is asked something, given the terminal's handle, the text
/// typed, or the worktree's path.
type Hook = Box<dyn FnMut(&str) + Send>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BackendCall {
    Close,
    Create,
    Open,
    Send,
    Remove,
    Name,
}

/// The failures the stand-in backend answers when asked (truefit.toml's backend
/// `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as the real one refuses:
/// `send-refused`, a terminal it will not type at (as one closed); `remove-refused`, a
/// worktree it will not remove (as one holding a file it may not delete);
/// `refused-after-key`, a terminal whose program the key typed at it ends, so the text
/// after is refused.
pub const BACKEND_FAULTS: [&str; 3] = ["send-refused", "remove-refused", "refused-after-key"];

/// The backend as `<backend> worktree|terminal …` answers.
#[derive(Default)]
pub struct FakeBackend {
    pub terminals: Mutex<BTreeMap<String, Terminal>>,
    /// Every worktree path it was asked to remove, oldest first.
    pub removed: Mutex<Vec<PathBuf>>,
    /// The worktrees it made and holds, by path: the name it shows and the comment it keeps.
    pub made: Mutex<BTreeMap<PathBuf, (String, String)>>,
    /// The repo of each worktree it made, by path, kept once its directory is gone.
    repos: Mutex<BTreeMap<PathBuf, PathBuf>>,
    /// It refuses to open terminals while set.
    pub refuse_open: Mutex<bool>,
    /// Terminals open at their shell's prompt while set, their harness not
    /// up; else at the harness's own screen.
    pub opens_at_shell: Mutex<bool>,
    /// It refuses to type at terminals while set ([`FakeBackend::fault`]).
    refuse_send: Mutex<bool>,
    /// While set, a terminal's program ends at the key typed at it, and the text after is
    /// refused ([`FakeBackend::fault`]).
    key_ends: Mutex<bool>,
    /// While set, it prints no answer, only this on stderr (it cannot reach its terminals).
    pub down: Mutex<Option<String>>,
    /// It refuses to remove worktrees while set ([`FakeBackend::fault`]).
    refuse_rm: Mutex<bool>,
    /// It refuses to name a worktree (`worktree set --name`) while set.
    pub refuse_name: Mutex<bool>,
    /// It refuses to close a terminal while set, a worktree's all among them.
    pub refuse_close: Mutex<bool>,
    /// While set, it answers a terminal's close, or a worktree's, and leaves it as it was.
    pub ignore_close: Mutex<bool>,
    /// One hook per operation. An open and the delivery it prompts can both be held.
    during: Mutex<BTreeMap<BackendCall, Hook>>,
    /// While set, a delivery that starts no turn (to a busy agent, one the backend does not
    /// see, or one in a dialog) takes this many ms before it answers, as a real one watches its
    /// whole window for a turn that does not start; deliveries to other terminals are not
    /// held up by it.
    pub window_ms: Mutex<Option<u64>>,
    /// While set, such a delivery waits until it is cleared ([`FakeBackend::hold_typing`]):
    /// the window held open for as long as a test needs, however slow the host.
    typing_held: Mutex<bool>,
    typing_released: Condvar,
    /// While set, a `terminal run` told to stop does not end until it is cleared
    /// ([`FakeBackend::hold_ends`]): the directories of those told.
    ends_held: Mutex<Option<Vec<PathBuf>>>,
    ends_released: Condvar,
    /// How many times it was asked to list its worktrees (`worktree list`).
    pub lists: std::sync::atomic::AtomicUsize,
    /// Queued answers for upcoming `terminal run` calls whose `--title` contains the filter
    /// substring (empty matches any), popped FIFO before running the command.
    pub run_returns: Mutex<std::collections::VecDeque<(String, factorium::host::SessionRan)>>,
}

/// Typing held by [`FakeBackend::hold_typing`], until this is dropped.
pub struct TypingHeld<'a>(&'a FakeBackend);

impl Drop for TypingHeld<'_> {
    fn drop(&mut self) {
        *self.0.typing_held.lock().unwrap() = false;
        self.0.typing_released.notify_all();
    }
}

/// Ends of runs held by [`FakeBackend::hold_ends`], until this is dropped.
pub struct EndsHeld<'a>(&'a FakeBackend);

impl EndsHeld<'_> {
    /// Where each run told to stop runs.
    pub fn told(&self) -> Vec<PathBuf> {
        self.0.ends_held.lock().unwrap().clone().unwrap_or_default()
    }
}

impl Drop for EndsHeld<'_> {
    fn drop(&mut self) {
        *self.0.ends_held.lock().unwrap() = None;
        self.0.ends_released.notify_all();
    }
}

/// An answer printed on stdout.
fn said(ok: bool, out: Value) -> Said {
    Said { ok, out: out.to_string(), err: String::new() }
}

/// A refusal, as the contract prints one.
fn refused(why: impl Into<String>) -> Said {
    said(false, json!({ "error": why.into() }))
}

fn done() -> Said {
    said(true, json!({ "ok": true }))
}

impl FakeBackend {
    /// Run before each call, with the handle (close), directory (open, remove), name (create, name)
    /// or text (send or deliver). Take it out first so a nested call can run.
    pub fn on(&self, call: BackendCall, hook: impl FnMut(&str) + Send + 'static) {
        self.during.lock().unwrap().insert(call, Box::new(hook));
    }

    pub fn off(&self, call: BackendCall) {
        self.during.lock().unwrap().remove(&call);
    }

    fn during(&self, call: BackendCall, arg: &str) {
        let taken = self.during.lock().unwrap().remove(&call);
        if let Some(mut run) = taken {
            run(arg);
            self.during.lock().unwrap().insert(call, run);
        }
    }

    /// Sets, or clears, the failure `name` (one of [`BACKEND_FAULTS`]).
    pub fn fault(&self, name: &str, on: bool) {
        let flag = match name {
            "send-refused" => &self.refuse_send,
            "remove-refused" => &self.refuse_rm,
            "refused-after-key" => &self.key_ends,
            _ => panic!("no backend fault {name}: {BACKEND_FAULTS:?}"),
        };
        *flag.lock().unwrap() = on;
    }

    /// Holds every delivery that starts no turn until the guard it answers is dropped: a test
    /// that fails while it holds releases it as it unwinds, and ends rather than hangs.
    pub fn hold_typing(&self) -> TypingHeld<'_> {
        *self.typing_held.lock().unwrap() = true;
        TypingHeld(self)
    }

    /// Holds the end of every `terminal run` told to stop, as processes slow to exit do, until the
    /// guard it answers is dropped.
    pub fn hold_ends(&self) -> EndsHeld<'_> {
        *self.ends_held.lock().unwrap() = Some(Vec::new());
        EndsHeld(self)
    }

    /// How long `<backend> <args>` takes, if it is a slow screen read.
    pub(super) fn read_takes(&self, args: &[&str]) -> Option<std::time::Duration> {
        if args.get(..2) != Some(&["terminal", "screen"]) {
            return None;
        }
        self.terminals.lock().unwrap().get(flag(args, "--handle"))?.reads_take
    }

    pub(super) fn answer(&self, root: &Path, args: &[&str], clock: &dyn Clock) -> Said {
        if let Some(why) = &*self.down.lock().unwrap() {
            return Said { ok: false, out: String::new(), err: why.clone() };
        }
        let path = || PathBuf::from(flag(args, "--path"));
        match args.get(..2).unwrap_or_default() {
            ["worktree", "create"] => {
                self.during(BackendCall::Create, flag(args, "--name"));
                self.create(root, args)
            }
            ["worktree", "list"] => {
                self.lists.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let made = self.made.lock().unwrap();
                let rows: Vec<Value> = made
                    .iter()
                    .filter(|(p, _)| p.exists())
                    .map(|(p, (name, comment))| json!({ "path": p, "name": name, "comment": comment }))
                    .collect();
                said(true, json!({ "worktrees": rows }))
            }
            ["worktree", "set"] => {
                if args.contains(&"--name") {
                    self.during(BackendCall::Name, flag(args, "--path"));
                    if *self.refuse_name.lock().unwrap() {
                        return refused(format!("{}: no such worktree", flag(args, "--path")));
                    }
                }
                if let Some((name, comment)) = self.made.lock().unwrap().get_mut(&path()) {
                    if args.contains(&"--name") {
                        *name = flag(args, "--name").into();
                    }
                    if args.contains(&"--comment") {
                        *comment = flag(args, "--comment").into();
                    }
                }
                done()
            }
            ["worktree", "remove"] => {
                self.during(BackendCall::Remove, flag(args, "--path"));
                self.remove(root, &path(), args.contains(&"--force"))
            }
            ["worktree", "clear"] => self.clear(&path()),
            ["terminal", "open"] => {
                self.during(BackendCall::Open, flag(args, "--dir"));
                if let Some(refused_title) = title_refused(args) {
                    return refused_title;
                }
                if *self.refuse_open.lock().unwrap() {
                    return refused("terminal open refused");
                }
                let mut t = self.terminals.lock().unwrap();
                let handle = format!("term-{}", t.keys().filter(|k| k.starts_with("term-")).count() + 1);
                let screen = if *self.opens_at_shell.lock().unwrap() { SHELL } else { UP };
                let term = Terminal {
                    worktree: PathBuf::from(flag(args, "--dir")),
                    title: flag(args, "--title").into(),
                    line: flag(args, "--command").into(),
                    alive: true,
                    screen: vec![screen.into()],
                    ..Default::default()
                };
                t.insert(handle.clone(), term);
                said(true, json!({ "handle": handle }))
            }
            ["terminal", "ready"] => match self.terminals.lock().unwrap().get(flag(args, "--handle")) {
                Some(t) if t.alive => done(),
                _ => refused("terminal exited while waiting"),
            },
            ["terminal", "send"] => {
                self.during(BackendCall::Send, flag(args, "--text"));
                self.typed(flag(args, "--handle"), flag(args, "--text"), true, clock.now())
                    .map_or_else(refused, |_| done())
            }
            ["terminal", "press"] => self
                .typed(flag(args, "--handle"), flag(args, "--key"), false, clock.now())
                .map_or_else(refused, |_| done()),
            ["terminal", "deliver"] => self.deliver(args, clock),
            ["terminal", "screen"] => {
                if let Some(takes) = self.read_takes(args) {
                    std::thread::sleep(takes);
                }
                match self.terminals.lock().unwrap().get(flag(args, "--handle")) {
                    Some(t) if t.alive => said(true, json!({ "status": "running", "lines": t.screen })),
                    _ => said(true, json!({ "status": "exited" })),
                }
            }
            ["terminal", "list"] => {
                let t = self.terminals.lock().unwrap();
                let open = t.iter().filter(|(_, t)| !t.closed);
                said(
                    true,
                    json!({ "terminals": open.map(|(h, t)| json!({ "handle": h, "title": t.title })).collect::<Vec<_>>() }),
                )
            }
            ["terminal", "close"] => {
                let handle = flag(args, "--handle");
                self.during(BackendCall::Close, handle);
                if *self.refuse_close.lock().unwrap() {
                    return refused("terminal close refused");
                }
                if !*self.ignore_close.lock().unwrap()
                    && let Some(t) = self.terminals.lock().unwrap().get_mut(handle)
                {
                    (t.alive, t.closed) = (false, true);
                }
                done()
            }
            _ => refused(format!("unexpected backend args: {args:?}")),
        }
    }

    /// A worktree of `--repo` on a new `--branch` at `--rev`, at `worktrees/<the name made a
    /// slug>`: refused, as git refuses, where that path or the branch is taken.
    fn create(&self, root: &Path, args: &[&str]) -> Said {
        let (repo, name) = (PathBuf::from(flag(args, "--repo")), flag(args, "--name"));
        let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
        let path = root.join("worktrees").join(slug);
        let add =
            ["worktree", "add", "--quiet", "-b", flag(args, "--branch"), &path.to_string_lossy(), flag(args, "--rev")];
        if let Err(e) = git_of(root, &repo, &add) {
            return refused(format!("git worktree add failed: {e}"));
        }
        self.made.lock().unwrap().insert(path.clone(), (name.into(), flag(args, "--comment").into()));
        self.repos.lock().unwrap().insert(path.clone(), repo);
        said(true, json!({ "path": path }))
    }

    /// The worktree at `path` removed, its terminals closed: its directory deleted, whatever
    /// it holds, and git's record of it dropped. One gone from disk only has its record dropped.
    fn remove(&self, root: &Path, path: &Path, force: bool) -> Said {
        self.removed.lock().unwrap().push(path.to_path_buf());
        if *self.refuse_rm.lock().unwrap() {
            return refused(format!("remove {}: Permission denied", path.display()));
        }
        // As factorium-rex: a worktree holding uncommitted changes is refused, naming them,
        // unless `--force`.
        let changed = (!force && path.is_dir())
            .then(|| git_of(root, path, &["status", "--porcelain"]).ok())
            .flatten()
            .filter(|s| !s.trim().is_empty());
        if let Some(changed) = changed {
            let files: Vec<&str> = changed.lines().filter_map(|l| l.split_whitespace().last()).collect();
            return refused(format!(
                "{} has uncommitted changes ({}); --force removes it anyway",
                path.display(),
                files.join(", ")
            ));
        }
        // Its terminals closed as `clear` closes them, but one refused or ignored holds no removal.
        let _ = self.clear(path);
        let repo = self.repos.lock().unwrap().get(path).cloned().or_else(|| {
            let top = git_of(root, path, &["rev-parse", "--show-toplevel"]).ok()?;
            let common = git_of(root, path, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok()?;
            (Path::new(top.trim()) == path.canonicalize().ok()?).then(|| PathBuf::from(common.trim()))
        });
        if path.exists()
            && let Err(e) = std::fs::remove_dir_all(path)
        {
            return refused(format!("remove {}: {e}", path.display()));
        }
        // As factorium-rex: git's record of this one alone (none, if it is dropped already), no `prune`.
        if let Some(repo) = repo {
            let _ = git_of(root, &repo, &["worktree", "remove", "--force", &path.to_string_lossy()]);
        }
        self.made.lock().unwrap().remove(path);
        self.repos.lock().unwrap().remove(path);
        done()
    }

    /// Every terminal in `path` closed.
    fn clear(&self, path: &Path) -> Said {
        let mut t = self.terminals.lock().unwrap();
        let mut inside = t.values_mut().filter(|t| t.worktree.starts_with(path) && !t.closed).peekable();
        if inside.peek().is_some() && *self.refuse_close.lock().unwrap() {
            return refused("terminal close refused");
        }
        if !*self.ignore_close.lock().unwrap() {
            inside.for_each(|t| (t.alive, t.closed) = (false, true));
        }
        done()
    }

    /// Types `text` at `handle`, with Enter or not: whether the agent took it as its prompt.
    fn typed(&self, handle: &str, text: &str, enter: bool, now_ms: i64) -> Result<(), String> {
        let mut t = self.terminals.lock().unwrap();
        let term = t.get_mut(handle).filter(|t| t.alive).ok_or_else(|| format!("no open terminal {handle}"))?;
        if *self.refuse_send.lock().unwrap() {
            return Err(format!("terminal {handle} is not writable"));
        }
        term.sent.push(text.into());
        if !enter && text == ESCAPE {
            term.busy = false;
            term.alive = !*self.key_ends.lock().unwrap();
            if term.dialog {
                (term.dialog, term.screen) = (false, vec![UP.into()]);
            }
        }
        if let Some(run) = term.run.as_ref().filter(|_| term.takes && enter && !term.busy && !term.dialog) {
            run.took(text, (now_ms / 1000) as u64);
        }
        Ok(())
    }

    /// `--interrupt` typed first, if given, then `--text` with Enter: `submitted` when the
    /// agent starts a turn on it, else `queued`, once the window it is watched for passes.
    fn deliver(&self, args: &[&str], clock: &dyn Clock) -> Said {
        let (handle, text) = (flag(args, "--handle"), flag(args, "--text"));
        if args.contains(&"--interrupt")
            && let Err(e) = self.typed(handle, flag(args, "--interrupt"), false, clock.now())
        {
            return refused(e);
        }
        self.during(BackendCall::Send, text);
        // Outside every lock: one terminal's window holds no other's typing.
        let no_turn = self.terminals.lock().unwrap().get(handle).is_some_and(|t| t.busy || t.unobserved || t.dialog);
        if no_turn {
            let window = *self.window_ms.lock().unwrap();
            if let Some(takes) = window {
                clock.wait(takes);
            }
            let held = self.typing_held.lock().unwrap();
            drop(self.typing_released.wait_while(held, |held| *held).unwrap());
        }
        if let Err(e) = self.typed(handle, text, true, clock.now()) {
            return refused(e);
        }
        let delivery = if no_turn { "queued" } else { "submitted" };
        said(true, json!({ "delivery": delivery }))
    }
}

impl StandIn for FakeBackend {
    fn set_fault(&self, name: &str, on: bool) {
        self.fault(name, on);
    }

    fn run(&self, host: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        self.answer(&host.root, args, &*host.clock)
    }

    fn takes(&self, args: &[&str]) -> Option<std::time::Duration> {
        self.read_takes(args)
    }

    fn kept(&self, args: &[&str]) -> Option<Vec<String>> {
        let refused = self.down.lock().unwrap().is_some() || title_refused(args).is_some();
        (args.get(..2) == Some(&["terminal", "run"]) && !refused)
            .then(|| ["-c", RUNS, "sh", flag(args, "--dir"), flag(args, "--command")].map(String::from).to_vec())
    }

    fn session(
        &self,
        args: &[&str],
        limit: std::time::Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> Option<factorium::host::SessionRan> {
        if args.get(..2) != Some(&["terminal", "run"]) {
            return None;
        }
        {
            let title = flag(args, "--title");
            let mut q = self.run_returns.lock().unwrap();
            if let Some(i) = q.iter().position(|(want, _)| title.contains(want.as_str())) {
                return Some(q.remove(i).unwrap().1);
            }
        }
        if let Some(why) = self.down.lock().unwrap().clone() {
            return Some(factorium::host::SessionRan {
                said: said(false, json!({ "error": why })),
                code: Some(1),
                ..Default::default()
            });
        }
        if let Some(why) = title_refused(args) {
            return Some(factorium::host::SessionRan { said: why, code: Some(1), ..Default::default() });
        }
        let dir = Path::new(flag(args, "--dir"));
        let command = flag(args, "--command");
        let run_limit = if limit == std::time::Duration::MAX {
            std::time::Duration::MAX
        } else if args.contains(&"--timeout") {
            flag(args, "--timeout").parse::<u64>().map(std::time::Duration::from_secs).map_or(limit, |t| t.min(limit))
        } else {
            limit
        };
        let ran = factorium::host::run(dir, command, &[], run_limit, factorium::host::Priority::Normal, started, stop);
        let stopped = stop();
        if stopped {
            let mut held = self.ends_held.lock().unwrap();
            if let Some(told) = &mut *held {
                told.push(dir.to_path_buf());
            }
            drop(self.ends_released.wait_while(held, |h| h.is_some()).unwrap());
        }
        let ended = stopped && !ran.timed_out;
        let answer = json!({
            "exit_code": ran.code,
            "timed_out": ran.timed_out,
            "output": ran.said,
        });
        Some(factorium::host::SessionRan {
            said: said(true, answer),
            code: Some(0),
            signal: None,
            took_ms: ran.took_ms,
            timed_out: ran.timed_out,
            ended,
            spawn_err: None,
        })
    }
}

/// `terminal run` as a program of its own: the line `$2` in `$1`, and the answer of ADR 0070.
const RUNS: &str = r#"cd "$1" || exit; out=$(sh -c "$2" 2>&1); c=$?
out=$(printf %s "$out" | tr -d '\\"' | tr '\n\t' '  ')
printf '{"exit_code":%s,"timed_out":false,"output":"%s"}' "$c" "$out""#;

/// Rex's refusal of a terminal whose `--title` is longer than it takes; none: it fits.
fn title_refused(args: &[&str]) -> Option<Said> {
    let max = factorium::host::TITLE_MAX;
    (flag(args, "--title").chars().count() > max)
        .then(|| refused(format!("label must be at most {max} characters")))
}
