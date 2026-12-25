//! Pluggable workspace and terminal backend CLI (ADR 0070): `factorium-orca`,
//! `factorium-rex`, or any program on PATH implementing the backend contract.
//! What the backend's answers mean is read here and nowhere else.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::procs;
use crate::shell::{Priority, Programs, Ran, SessionRan, end, signal_said, tail};

/// A terminal as the backend reports it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// It runs; its screen as rendered.
    Running(Vec<String>),
    /// Its program ended, or the backend no longer knows it.
    Exited,
    /// The backend gave no answer to tell; why. Nothing is known of the terminal.
    Unreadable(String),
}

/// Whether a line typed at an agent reached it, as the backend watched it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// It started a turn: the agent reads it now.
    Submitted,
    /// No turn started while the backend watched: the agent holds it, if at
    /// all, until its running turn ends.
    Queued,
}

/// A worktree as the backend lists it: where it is, the name it shows, the
/// comment it keeps, and the identity of this one of the worktrees ever at
/// its path (its path, if the backend gave none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub path: PathBuf,
    pub name: String,
    pub comment: String,
    pub identity: String,
}

/// How long a terminal's screen is given to be read: past it, nothing is
/// known of the terminal, and the tick that asked goes on.
pub const READ_WAIT: Duration = Duration::from_secs(5);

/// Default backend binary on PATH when `backend` is unset or empty.
pub use factorium_domain::settings::DEFAULT_BACKEND;

/// The backend of a session, worktree or work dir that records none: it was
/// opened before backends were recorded, when `factorium-orca` opened everything.
const UNRECORDED_BACKEND: &str = "factorium-orca";

/// The backend that opened what records `recorded` as its backend: that one,
/// or, when it records none (or an empty one), [`UNRECORDED_BACKEND`],
/// whatever the `backend` setting is now.
pub fn opened_on(recorded: Option<&str>) -> &str {
    recorded.filter(|s| !s.trim().is_empty()).unwrap_or(UNRECORDED_BACKEND)
}

/// Grace above `--timeout` before the caller ends `<backend> terminal run`,
/// letting the backend capture output and print its JSON summary on timeout.
const TERMINAL_RUN_GRACE: Duration = Duration::from_secs(5);

/// The most characters a backend takes as a terminal's `--title`: Rex refuses a longer one
/// (`label must be at most 128 characters`).
pub const TITLE_MAX: usize = 128;

/// `title` as a backend takes it: whole when it fits [`TITLE_MAX`], otherwise its start (a
/// command's program and the start of its arguments) and an ellipsis. Only the label is cut:
/// what runs, and what the owner reads of it elsewhere, stays whole.
pub fn label(title: &str) -> std::borrow::Cow<'_, str> {
    if title.chars().count() <= TITLE_MAX {
        return title.into();
    }
    let kept: String = title.chars().take(TITLE_MAX - 1).collect();
    format!("{}…", kept.trim_end()).into()
}

/// What a worktree's removal does with its uncommitted changes (ADR 0070).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changes {
    /// They hold it: the backend refuses to remove it, naming them (a worker's tree).
    Keep,
    /// They go with it (`--force`): a tree whose job is over (a line's work dir).
    Discard,
}

/// Whether `said` is a backend's `usage` refusal of `--force`: one that takes none.
fn takes_no_force(said: &crate::shell::Said) -> bool {
    let Ok(answer) = serde_json::from_str::<Value>(&said.out) else { return false };
    let faults = answer["faults"].as_array().map(Vec::as_slice).unwrap_or_default();
    !said.ok
        && faults.iter().any(|f| f["code"] == "usage" && f["message"].as_str().is_some_and(|m| m.contains("--force")))
}

/// Parameters for [`Backend::terminal_run`].
pub struct TerminalRun<'a> {
    pub dir: &'a Path,
    pub title: &'a str,
    pub group: &'a str,
    pub command: &'a str,
    pub env: &'a [(String, String)],
    /// Caller-side wall-clock limit (`Duration::MAX` when enforced via `stop`).
    pub limit: Duration,
    /// Timeout seconds passed to `--timeout <secs>`.
    pub timeout_secs: u64,
    pub priority: Priority,
    /// Where the run is kept, to outlive this program ([`Programs::run_kept`]).
    pub kept: Option<&'a Path>,
}

/// The file the shell of a run writes its pid to before the run's command, in that shell's place
/// or below it: the run is in the session of the backend's terminal, not in its program's.
struct Shell(PathBuf);

impl Shell {
    /// A kept run's, in its directory.
    fn kept(kept: &Path) -> Shell {
        Shell(kept.join("shell"))
    }

    /// The session the run is in, once its shell began; none when the pid is another's since: one
    /// that started, or whose host did, after the file was written (`ps` tells whole seconds).
    fn session(&self) -> Option<u32> {
        let pid: u32 = std::fs::read_to_string(&self.0).ok()?.trim().parse().ok()?;
        let wrote = std::fs::metadata(&self.0).ok()?.modified().ok()?;
        let wrote = wrote.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
        let began = procs::began(pid).or_else(|| procs::began(1))?;
        // Its shell gone, what is left is in the session it led.
        (began <= wrote + 1).then(|| procs::session_of(pid).unwrap_or(pid))
    }

    /// Ends every process the run left in its terminal's session: closing the terminal reaches
    /// none that ignores SIGHUP in a process group of its own.
    fn end(&self) {
        if let Some(session) = self.session() {
            end(session);
        }
    }
}

/// Ends what is left of the run kept in `kept` ([`Programs::run_kept`]) that no program waits for
/// any more: its backend program's session, whose leader started at `began`, and its terminal's.
pub fn end_kept(kept: &Path, session: u32, began: Option<i64>) {
    crate::shell::end_left(session, began);
    Shell::kept(kept).end();
}

/// A workspace and terminal backend reached through [`Programs`].
pub struct Backend<'a> {
    programs: &'a dyn Programs,
    bin: String,
}

impl<'a> Backend<'a> {
    /// Creates a client for backend program `bin`.
    pub fn new(programs: &'a dyn Programs, bin: impl Into<String>) -> Backend<'a> {
        let bin = bin.into();
        let bin = if bin.trim().is_empty() { DEFAULT_BACKEND.to_string() } else { bin };
        Backend { programs, bin }
    }

    fn call(&self, args: &[&str], timed: bool) -> Result<Value, String> {
        let said = if timed {
            let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
            self.programs
                .run_within(&self.bin, args, READ_WAIT)
                .ok_or_else(|| format!("{} {what}: timed out after {}s", self.bin, READ_WAIT.as_secs()))?
        } else {
            self.programs.run(&self.bin, args)
        };
        self.read(args, said)
    }

    /// The backend's answer `said` to `args`: its JSON object, or why it refused.
    fn read(&self, args: &[&str], said: crate::shell::Said) -> Result<Value, String> {
        let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        let Ok(answer) = serde_json::from_str::<Value>(&said.out) else {
            let err = said.err.trim();
            return Err(format!("{} {what}: {}", self.bin, if err.is_empty() { "unreadable answer" } else { err }));
        };
        if !said.ok || answer.get("error").is_some() {
            let msg = answer["error"].as_str().unwrap_or("failed");
            return Err(format!("{} {what}: {msg}", self.bin));
        }
        Ok(answer)
    }

    /// Creates a worktree of `repo` named `name` on branch `branch` at `sha`.
    pub fn worktree(&self, repo: &Path, name: &str, branch: &str, sha: &str, comment: &str) -> Result<PathBuf, String> {
        let repo_s = repo.to_string_lossy();
        let args = [
            "worktree",
            "create",
            "--repo",
            &repo_s,
            "--name",
            name,
            "--branch",
            branch,
            "--rev",
            sha,
            "--comment",
            comment,
        ];
        let answer = self.call(&args, false)?;
        answer["path"]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .ok_or_else(|| format!("{} worktree create returned no usable path: {answer}", self.bin))
    }

    fn worktree_op(&self, sub: &str, worktree: &Path, extra: &[&str]) -> Result<(), String> {
        let path_s = worktree.to_string_lossy();
        let mut args = vec!["worktree", sub, "--path", &path_s];
        args.extend_from_slice(extra);
        self.call(&args, false).map(drop)
    }

    /// Closes every terminal in `worktree`.
    pub fn clear(&self, worktree: &Path) -> Result<(), String> {
        self.worktree_op("clear", worktree, &[])
    }

    /// Every worktree managed by this backend.
    pub fn worktrees(&self) -> Result<Vec<Listed>, String> {
        Ok(self
            .list("worktree")?
            .iter()
            .map(|w| {
                let path_str = text(&w["path"]);
                let identity = w["identity"].as_str().map(str::to_string).unwrap_or_else(|| path_str.clone());
                Listed { identity, path: PathBuf::from(path_str), name: text(&w["name"]), comment: text(&w["comment"]) }
            })
            .collect())
    }

    /// The rows `<noun> list` answers.
    fn list(&self, noun: &str) -> Result<Vec<Value>, String> {
        let mut answer = self.call(&[noun, "list"], false)?;
        match answer[format!("{noun}s")].take() {
            Value::Array(rows) => Ok(rows),
            _ => Err(format!("{} {noun} list gave no rows: {answer}", self.bin)),
        }
    }

    /// Updates the display name of `worktree`.
    pub fn show_as(&self, worktree: &Path, name: &str) -> Result<(), String> {
        self.worktree_op("set", worktree, &["--name", name])
    }

    /// Updates the comment of `worktree`.
    pub fn comment(&self, worktree: &Path, comment: &str) -> Result<(), String> {
        self.worktree_op("set", worktree, &["--comment", comment])
    }

    /// Removes `worktree` and its terminals. With [`Changes::Keep`] a worktree
    /// holding uncommitted changes is refused and kept, if the backend refuses
    /// one so; with [`Changes::Discard`] it goes with them (`--force`). A
    /// backend that takes no `--force` (its `usage` refusal naming it) is asked
    /// again without it: it discards or keeps as its remove does.
    pub fn remove(&self, worktree: &Path, changes: Changes) -> Result<(), String> {
        let path_s = worktree.to_string_lossy();
        let kept = ["worktree", "remove", "--path", &path_s];
        if changes == Changes::Keep {
            return self.call(&kept, false).map(|_| ());
        }
        let forced = [&kept[..], &["--force"]].concat();
        let said = self.programs.run(&self.bin, &forced);
        if takes_no_force(&said) {
            return self.call(&kept, false).map(|_| ());
        }
        self.read(&forced, said).map(|_| ())
    }

    /// Removes a worktree by its listed identity (its path, or the identity
    /// the backend listed); the backend answers either through `--path`.
    pub fn remove_listed(&self, identity: &str, changes: Changes) -> Result<(), String> {
        self.remove(Path::new(identity), changes)
    }

    /// Opens a terminal in `worktree` running `line`, optionally placed in session `group`.
    pub fn open(&self, worktree: &Path, title: &str, line: &str, group: Option<&str>) -> Result<String, String> {
        let (dir_s, title) = (worktree.to_string_lossy(), label(title));
        let mut args = vec!["terminal", "open", "--dir", &dir_s, "--title", &title, "--command", line];
        if let Some(g) = group {
            args.extend(["--group", g]);
        }
        let answer = self.call(&args, false)?;
        answer["handle"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{} terminal open gave no handle: {answer}", self.bin))
    }

    /// Waits up to 60s for `terminal`'s program to be ready.
    pub fn ready(&self, terminal: &str) -> Result<(), String> {
        self.call(&["terminal", "ready", "--handle", terminal, "--timeout", "60"], false).map(|_| ())
    }

    /// Types `text` and Enter into `terminal`.
    pub fn send(&self, terminal: &str, text: &str) -> Result<(), String> {
        self.call(&["terminal", "send", "--handle", terminal, "--text", text], false).map(|_| ())
    }

    /// Types raw `key` without Enter into `terminal` and settles briefly.
    pub fn press(&self, terminal: &str, key: &str) -> Result<(), String> {
        self.call(&["terminal", "press", "--handle", terminal, "--key", key], false).map(|_| ())
    }

    /// Delivers `text` (and Enter) to `terminal`, optionally interrupting first.
    pub fn deliver(&self, terminal: &str, text: &str, interrupt: Option<&str>) -> Result<Delivery, String> {
        let mut args = vec!["terminal", "deliver", "--handle", terminal, "--text", text];
        if let Some(key) = interrupt {
            args.extend(["--interrupt", key]);
        }
        let answer = self.call(&args, false)?;
        match answer["delivery"].as_str() {
            Some("submitted") => Ok(Delivery::Submitted),
            Some("queued") => Ok(Delivery::Queued),
            other => Err(format!("{} terminal deliver gave unknown delivery: {other:?}", self.bin)),
        }
    }

    /// Reads `terminal`'s rendered screen (within [`READ_WAIT`]).
    pub fn screen(&self, terminal: &str) -> Term {
        let answer = match self.call(&["terminal", "screen", "--handle", terminal, "--lines", "200"], true) {
            Ok(v) => v,
            Err(why) => return Term::Unreadable(why),
        };
        match answer["status"].as_str() {
            Some("exited") => Term::Exited,
            Some("running") => match answer["lines"].as_array() {
                Some(rows) => Term::Running(rows.iter().map(text).collect()),
                None => Term::Unreadable(format!("{} terminal screen gave no lines: {answer}", self.bin)),
            },
            _ => Term::Unreadable(format!("{} terminal screen gave unknown status: {answer}", self.bin)),
        }
    }

    /// Lists live terminals as `(handle, title)`.
    pub fn terminals(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self.list("terminal")?.iter().map(|t| (text(&t["handle"]), text(&t["title"]))).collect())
    }

    /// Closes `terminal`.
    pub fn close(&self, terminal: &str) -> Result<(), String> {
        self.call(&["terminal", "close", "--handle", terminal], false).map(|_| ())
    }

    /// Runs `spec.command` in `spec.dir` through `<backend> terminal run` (ADR 0070)
    /// in its own session so `started`, `stop`, and `end(session)` work identically
    /// to [`crate::shell::run`]. `started` is told that session, then, but of a kept run, its
    /// terminal's, which the command runs in: ending that one ends the run. One that did not end
    /// green leaves no process there.
    pub fn terminal_run(&self, spec: TerminalRun<'_>, started: &dyn Fn(u32), stop: &dyn Fn() -> bool) -> Ran {
        let shell = spec.kept.map_or_else(
            || {
                let name = format!("factorium-run-{}-{:?}", std::process::id(), std::time::Instant::now());
                Shell(std::env::temp_dir().join(name))
            },
            Shell::kept,
        );
        let _ = std::fs::remove_file(&shell.0);
        let (dir_s, title, wrapped, timeout_s) = (
            spec.dir.to_string_lossy(),
            label(spec.title),
            format!(
                "echo $$ >{}; {}",
                quote(&shell.0.to_string_lossy()),
                wrap_command(spec.command, spec.env, spec.priority)
            ),
            spec.timeout_secs.max(1).to_string(),
        );
        let args = [
            "terminal",
            "run",
            "--dir",
            &dir_s,
            "--title",
            &title,
            "--group",
            spec.group,
            "--timeout",
            &timeout_s,
            "--command",
            &wrapped,
        ];
        let limit = spec.limit.saturating_add(TERMINAL_RUN_GRACE);
        let ran = match spec.kept {
            Some(kept) => self.programs.run_kept(&self.bin, &args, kept, limit, started, stop),
            None => {
                let told = std::cell::Cell::new(false);
                let stop = || {
                    if !told.get()
                        && let Some(session) = shell.session()
                    {
                        told.set(true);
                        started(session);
                    }
                    stop()
                };
                self.programs.run_session(&self.bin, &args, limit, started, &stop)
            }
        };
        self.ended(ran, &shell)
    }

    /// How a kept [`Backend::terminal_run`] ran, waited for by the program that took the place of
    /// the one that started it: its files in `kept`, its session `session`.
    pub fn terminal_rejoined(&self, kept: &Path, session: u32, stop: &dyn Fn() -> bool) -> Ran {
        self.ended(crate::shell::rejoin(kept, session, Duration::MAX, stop), &Shell::kept(kept))
    }

    /// How `run` ran, once nothing of it is left in the session of `shell`'s terminal, unless it
    /// ended green.
    fn ended(&self, run: SessionRan, shell: &Shell) -> Ran {
        let ran = self.parse_terminal_run(run);
        if !ran.ok {
            shell.end();
        }
        let _ = std::fs::remove_file(&shell.0);
        ran
    }

    fn parse_terminal_run(&self, run: SessionRan) -> Ran {
        let mk = |ok, code, said: String, timed_out, ended| Ran {
            ok,
            code,
            tail: tail(&said),
            said,
            took_ms: run.took_ms,
            cpu_ms: None,
            timed_out,
            ended,
        };
        let err = |code, detail: &str, timed_out| {
            mk(false, code, format!("{} terminal run: {detail}", self.bin), timed_out, None)
        };
        if let Some(why) = run.spawn_err {
            return err(None, &why, false);
        }
        if let Ok(a) = serde_json::from_str::<Value>(&run.said.out) {
            if let (Some(to), Some(out)) = (a["timed_out"].as_bool(), a["output"].as_str()) {
                let code = a["exit_code"].as_i64().and_then(|c| i32::try_from(c).ok());
                let sig = a["signal"].as_i64().and_then(|s| i32::try_from(s).ok());
                let to = to || run.timed_out;
                let ended = if to {
                    None
                } else if run.ended {
                    Some("stopped".into())
                } else if let Some(s) = sig {
                    Some(signal_said(s))
                } else if code.is_none() {
                    Some("ended by a signal or with no exit code".into())
                } else {
                    None
                };
                return mk(!run.ended && !to && code == Some(0), code, out.into(), to, ended);
            }
            if let Some(msg) = a["error"].as_str() {
                return err(run.code, msg, run.timed_out);
            }
        }
        let raw = || if !run.said.out.is_empty() { run.said.out.clone() } else { run.said.err.clone() };
        if run.timed_out {
            return mk(false, run.code, raw(), true, None);
        }
        // Ended before the backend printed a JSON summary: keep what is known of the end.
        if run.ended {
            return mk(false, run.code, raw(), false, Some("stopped".into()));
        }
        if let Some(sig) = run.signal {
            return mk(false, run.code, raw(), false, Some(signal_said(sig)));
        }
        if run.code.is_none() && run.said.out.trim().is_empty() && run.said.err.trim().is_empty() {
            return mk(false, None, String::new(), false, Some("the backend's run went away with no answer".into()));
        }
        // Unreadable or non-JSON exit (e.g. older backend lacking `terminal run` or
        // crash): surface a clear error instead of silently bypassing the backend.
        let detail = [run.said.err.trim(), run.said.out.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("unreadable answer");
        err(run.code, detail, false)
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// `s` as one word of `sh`.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Wraps `line` with `env` variables and `nice -n 10` for `Priority::Background`
/// so both take effect inside remote backend terminals (such as Rex server).
fn wrap_command(line: &str, env: &[(String, String)], priority: Priority) -> String {
    if env.is_empty() && priority == Priority::Normal {
        return line.to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    if !env.is_empty() {
        // In place of the terminal's shell: what ends the command ends it as if no `env` ran.
        parts.extend(["exec".into(), "env".into()]);
        parts.extend(env.iter().map(|(k, v)| quote(&format!("{k}={v}"))));
    }
    if priority == Priority::Background {
        parts.extend(["nice".into(), "-n".into(), "10".into()]);
    }
    parts.extend(["sh".into(), "-c".into(), quote(line)]);
    parts.join(" ")
}
