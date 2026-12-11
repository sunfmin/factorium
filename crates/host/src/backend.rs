//! Pluggable workspace and terminal backend CLI (ADR 0070): `factorium-orca`,
//! `factorium-rex`, or any program on PATH implementing the backend contract.
//! Setting the backend to `"orca"` falls back to calling `orca` directly.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::orca::{Delivery, Listed, Orca, READ_WAIT, Term};
use crate::shell::{Priority, Programs, Ran, SessionRan, tail};

/// Default backend binary on PATH when `backend` is unset or empty.
pub const DEFAULT_BACKEND: &str = "factorium-rex";

/// The backend of a session, worktree or work dir that records none: it was
/// opened before backends were recorded, and then everything opened on Orca.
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

    /// The backend program name.
    pub fn bin(&self) -> &str {
        &self.bin
    }

    fn direct_orca(&self) -> Option<Orca<'a>> {
        (self.bin == "orca").then_some(Orca(self.programs))
    }

    fn call(&self, args: &[&str], timed: bool) -> Result<Value, String> {
        let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        let said = if timed {
            self.programs
                .run_within(&self.bin, args, READ_WAIT)
                .ok_or_else(|| format!("{} {what}: timed out after {}s", self.bin, READ_WAIT.as_secs()))?
        } else {
            self.programs.run(&self.bin, args)
        };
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
        if let Some(o) = self.direct_orca() {
            return o.worktree(repo, name, branch, sha, comment);
        }
        let repo_s = repo.to_string_lossy();
        let answer = self.call(
            &[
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
            ],
            false,
        )?;
        answer["path"]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .ok_or_else(|| format!("{} worktree create returned no usable path: {answer}", self.bin))
    }

    /// Closes every terminal in `worktree`.
    pub fn clear(&self, worktree: &Path) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.clear(worktree);
        }
        let path_s = worktree.to_string_lossy();
        self.call(&["worktree", "clear", "--path", &path_s], false).map(|_| ())
    }

    /// Every worktree managed by this backend.
    pub fn worktrees(&self) -> Result<Vec<Listed>, String> {
        if let Some(o) = self.direct_orca() {
            return o.worktrees();
        }
        let answer = self.call(&["worktree", "list"], false)?;
        let rows = answer["worktrees"]
            .as_array()
            .ok_or_else(|| format!("{} worktree list gave no rows: {answer}", self.bin))?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Ok(rows
            .iter()
            .map(|w| {
                let path_str = text(&w["path"]);
                let identity = w["identity"].as_str().map(str::to_string).unwrap_or_else(|| path_str.clone());
                Listed { identity, path: PathBuf::from(path_str), name: text(&w["name"]), comment: text(&w["comment"]) }
            })
            .collect())
    }

    /// Updates the display name of `worktree`.
    pub fn show_as(&self, worktree: &Path, name: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.show_as(worktree, name);
        }
        let path_s = worktree.to_string_lossy();
        self.call(&["worktree", "set", "--path", &path_s, "--name", name], false).map(|_| ())
    }

    /// Updates the comment of `worktree`.
    pub fn comment(&self, worktree: &Path, comment: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.comment(worktree, comment);
        }
        let path_s = worktree.to_string_lossy();
        self.call(&["worktree", "set", "--path", &path_s, "--comment", comment], false).map(|_| ())
    }

    /// Removes `worktree` and its terminals.
    pub fn remove(&self, worktree: &Path) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.remove(worktree);
        }
        let path_s = worktree.to_string_lossy();
        self.call(&["worktree", "remove", "--path", &path_s], false).map(|_| ())
    }

    /// Removes a worktree by its listed identity (path for pluggable backends).
    pub fn remove_listed(&self, identity: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.remove_listed(identity);
        }
        self.remove(Path::new(identity))
    }

    /// Opens a terminal in `worktree` running `line`, optionally placed in session `group`.
    pub fn open(&self, worktree: &Path, title: &str, line: &str, group: Option<&str>) -> Result<String, String> {
        if let Some(o) = self.direct_orca() {
            return o.open(worktree, title, line);
        }
        let dir_s = worktree.to_string_lossy();
        let mut args = vec!["terminal", "open", "--dir", &dir_s, "--title", title, "--command", line];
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
        if let Some(o) = self.direct_orca() {
            return o.ready(terminal);
        }
        self.call(&["terminal", "ready", "--handle", terminal, "--timeout", "60"], false).map(|_| ())
    }

    /// Types `text` and Enter into `terminal`.
    pub fn send(&self, terminal: &str, text: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.send(terminal, text);
        }
        self.call(&["terminal", "send", "--handle", terminal, "--text", text], false).map(|_| ())
    }

    /// Types raw `key` without Enter into `terminal` and settles briefly.
    pub fn press(&self, terminal: &str, key: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.press(terminal, key);
        }
        self.call(&["terminal", "press", "--handle", terminal, "--key", key], false).map(|_| ())
    }

    /// Delivers `text` (and Enter) to `terminal`, optionally interrupting first.
    pub fn deliver(&self, terminal: &str, text: &str, interrupt: Option<&str>) -> Result<Delivery, String> {
        if let Some(o) = self.direct_orca() {
            return o.deliver(terminal, text, interrupt);
        }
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
        if let Some(o) = self.direct_orca() {
            return o.screen(terminal);
        }
        let answer = match self.call(&["terminal", "screen", "--handle", terminal, "--lines", "200"], true) {
            Ok(v) => v,
            Err(why) => return Term::Unreadable(why),
        };
        match answer["status"].as_str() {
            Some("exited") => Term::Exited,
            Some("running") => match answer["lines"].as_array() {
                Some(rows) => Term::Running(rows.iter().map(|l| l.as_str().unwrap_or_default().to_string()).collect()),
                None => Term::Unreadable(format!("{} terminal screen gave no lines: {answer}", self.bin)),
            },
            _ => Term::Unreadable(format!("{} terminal screen gave unknown status: {answer}", self.bin)),
        }
    }

    /// Lists live terminals as `(handle, title)`.
    pub fn terminals(&self) -> Result<Vec<(String, String)>, String> {
        if let Some(o) = self.direct_orca() {
            return o.terminals();
        }
        let answer = self.call(&["terminal", "list"], false)?;
        let rows = answer["terminals"]
            .as_array()
            .ok_or_else(|| format!("{} terminal list gave no rows: {answer}", self.bin))?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Ok(rows.iter().map(|t| (text(&t["handle"]), text(&t["title"]))).collect())
    }

    /// Closes `terminal`.
    pub fn close(&self, terminal: &str) -> Result<(), String> {
        if let Some(o) = self.direct_orca() {
            return o.close(terminal);
        }
        self.call(&["terminal", "close", "--handle", terminal], false).map(|_| ())
    }

    /// Runs `spec.command` in `spec.dir` through `<backend> terminal run` (ADR 0070)
    /// in its own session so `started`, `stop`, and `end(session)` work identically
    /// to [`crate::shell::run`]. Direct legacy `"orca"` falls back to local `shell::run`.
    pub fn terminal_run(&self, spec: TerminalRun<'_>, started: &dyn Fn(u32), stop: &dyn Fn() -> bool) -> Ran {
        if self.direct_orca().is_some() {
            return crate::shell::run(spec.dir, spec.command, spec.env, spec.limit, spec.priority, started, stop);
        }
        let (dir_s, wrapped, timeout_s) = (
            spec.dir.to_string_lossy(),
            wrap_command(spec.command, spec.env, spec.priority),
            spec.timeout_secs.max(1).to_string(),
        );
        let args = [
            "terminal",
            "run",
            "--dir",
            &dir_s,
            "--title",
            spec.title,
            "--group",
            spec.group,
            "--timeout",
            &timeout_s,
            "--command",
            &wrapped,
        ];
        let limit = spec.limit.saturating_add(TERMINAL_RUN_GRACE);
        self.parse_terminal_run(self.programs.run_session(&self.bin, &args, limit, started, stop))
    }

    fn parse_terminal_run(&self, run: SessionRan) -> Ran {
        let mk = |ok, code, said: String, timed_out| Ran {
            ok,
            code,
            tail: tail(&said),
            said,
            took_ms: run.took_ms,
            cpu_ms: None,
            timed_out,
        };
        let err =
            |code, detail: &str, timed_out| mk(false, code, format!("{} terminal run: {detail}", self.bin), timed_out);
        if let Some(why) = run.spawn_err {
            return err(None, &why, false);
        }
        if let Ok(a) = serde_json::from_str::<Value>(&run.said.out) {
            if let (Some(to), Some(out)) = (a["timed_out"].as_bool(), a["output"].as_str()) {
                let code = a["exit_code"].as_i64().and_then(|c| i32::try_from(c).ok());
                let to = to || run.timed_out;
                return mk(!run.ended && !to && code == Some(0), code, out.into(), to);
            }
            if let Some(msg) = a["error"].as_str() {
                return err(run.code, msg, run.timed_out);
            }
        }
        // Ended by factorium (`stop()`, `unqueue`, `hold_bound`, `deadline`) before
        // the backend printed a JSON summary: record cancellation cleanly.
        if run.ended || (run.code.is_none() && run.said.out.trim().is_empty() && run.said.err.trim().is_empty()) {
            let said = if !run.said.out.is_empty() { run.said.out } else { run.said.err };
            return mk(false, run.code, said, run.timed_out);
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

/// Wraps `line` with `env` variables and `nice -n 10` for `Priority::Background`
/// so both take effect inside remote backend terminals (such as Rex server).
fn wrap_command(line: &str, env: &[(String, String)], priority: Priority) -> String {
    if env.is_empty() && priority == Priority::Normal {
        return line.to_string();
    }
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut parts: Vec<String> = Vec::new();
    if !env.is_empty() {
        parts.push("env".into());
        parts.extend(env.iter().map(|(k, v)| quote(&format!("{k}={v}"))));
    }
    if priority == Priority::Background {
        parts.extend(["nice".into(), "-n".into(), "10".into()]);
    }
    parts.extend(["sh".into(), "-c".into(), quote(line)]);
    parts.join(" ")
}
