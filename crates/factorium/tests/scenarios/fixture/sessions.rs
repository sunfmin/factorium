//! Sessions as their harnesses write them: the files a harness's own
//! stand-in writes where its reader looks, saying whether its turn is open.

use std::path::PathBuf;

use factorium::host::Host;
use factorium_harness::{Harness, Home};
use serde_json::Value;

use super::World;

/// Writes the session files a harness's stand-in describes for `cwd`, in
/// the home the app recorded for it ([`World::recorded_home`]).
pub fn write_session(w: &World, h: Harness, cwd: &str, open: bool, at: u64) {
    // The brief its session was handed: the watch's, in its home; a worker's,
    // named as its worktree.
    let path = std::path::Path::new(cwd);
    let brief = if path == w.data().watch() {
        w.data().watch_brief()
    } else {
        w.data().brief(&path.file_name().unwrap().to_string_lossy())
    };
    write_session_in(w, h, cwd, &brief.to_string_lossy(), open, at);
}

/// The stand-in session of `h` run in `dir` and handed `brief`: in the home
/// the app recorded for it ([`World::recorded_home`]).
pub fn write_session_in(w: &World, h: Harness, dir: &str, brief: &str, open: bool, at: u64) {
    h.write_session(&Home::recorded(w.recorded_home(h, brief)), dir, brief, open, at).unwrap();
}

impl World {
    /// The home the app recorded at the start of the session of `h` handed
    /// `brief` (a worker's, or the watch's), read from its start record as
    /// it holds it. A session the app never started (another worktree's) is
    /// in the home of the latest started of `h` ([`World::kept_home`]).
    pub fn recorded_home(&self, h: Harness, brief: &str) -> PathBuf {
        let started = self.started_homes(h);
        let own = started.iter().rev().find(|(b, _)| b == brief).map(|(_, home)| home.clone());
        own.unwrap_or_else(|| self.kept_home(h.key()))
    }

    /// The home the app recorded for the latest session of the engine `key`
    /// it started; with none started, the one `Harness::home` gives a
    /// session on no account.
    pub fn kept_home(&self, key: &str) -> PathBuf {
        let h = Harness::read(key).unwrap();
        let latest = self.started_homes(h).pop().map(|(_, home)| home);
        latest.unwrap_or_else(|| h.home(&self.host.home(), None, &self.data().kept(key)).path().into())
    }

    /// Each session of `h` the app started, oldest first, as its start
    /// record holds it: the brief it was handed, and its home.
    fn started_homes(&self, h: Harness) -> Vec<(String, PathBuf)> {
        let watch_brief = self.data().watch_brief().to_string_lossy().into_owned();
        let db = self.sql();
        let mut q = db
            .prepare("SELECT kind, data FROM events WHERE kind IN ('WorkerStarted', 'WatchStarted') ORDER BY rowid")
            .unwrap();
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
        let mut started = Vec::new();
        for row in rows {
            let (kind, data) = row.unwrap();
            let st: Value = serde_json::from_str(&data).unwrap();
            let Some(home) = st["home"].as_str().filter(|_| st["harness"] == h.key()) else { continue };
            let brief = if kind == "WatchStarted" { watch_brief.clone() } else { st["brief"].as_str().unwrap().into() };
            started.push((brief, PathBuf::from(home)));
        }
        started
    }

    /// The Claude Code session run in `cwd` writes its turn, `open` or
    /// closed, at `at` (seconds).
    pub fn claude_session(&self, cwd: &str, open: bool, at: u64) {
        write_session(self, Harness::ClaudeCode, cwd, open, at);
    }

    /// The watch's session writes its turn: open, or closed.
    pub fn watch_session(&self, open: bool) {
        let home = self.data().watch();
        self.claude_session(&home.to_string_lossy(), open, (self.app_now() / 1000) as u64);
    }

    /// The agent in terminal `handle` writes each prompt it takes to the
    /// session `file`, and Orca sees none of its turns start: only that file
    /// tells a prompt taken.
    pub fn records_unseen(&self, handle: &str, file: std::path::PathBuf) {
        let mut t = self.host.orca.terminals.lock().unwrap();
        let term = t.get_mut(handle).unwrap();
        (term.records, term.unobserved) = (Some(file), true);
    }

    /// Its Claude Code session is in a turn (`busy`) or not, which its
    /// session file says; `unobserved` as for [`super::Terminal`].
    pub fn set_busy(&self, handle: &str, busy: bool, unobserved: bool) {
        let cwd = {
            let mut t = self.host.orca.terminals.lock().unwrap();
            let term = t.get_mut(handle).unwrap();
            (term.busy, term.unobserved) = (busy, unobserved);
            term.worktree.to_string_lossy().into_owned()
        };
        self.claude_session(&cwd, busy, (self.app_now() / 1000) as u64);
    }
}
