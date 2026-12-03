//! Sessions as their harnesses write them: the files a harness's own
//! stand-in writes where its reader looks, saying whether its turn is open.

use std::path::PathBuf;

use factorium::host::Host;
use factorium_harness::{Harness, Home};
use serde_json::Value;

use super::{Run, World};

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
        let started = self.started().into_iter().filter(|s| s.harness == h);
        let own = started.filter(|s| s.brief == brief).filter_map(|s| s.home).next_back();
        own.unwrap_or_else(|| self.kept_home(h.key()))
    }

    /// The home the app recorded for the latest session of the engine `key`
    /// it started; with none started, the one `Harness::home` gives a
    /// session on no account.
    pub fn kept_home(&self, key: &str) -> PathBuf {
        let h = Harness::read(key).unwrap();
        let latest = self.started().into_iter().filter(|s| s.harness == h).filter_map(|s| s.home).next_back();
        latest.unwrap_or_else(|| h.home(&self.host.home(), None, &self.data().kept(key)).path().into())
    }

    /// Each session the app started, oldest first, as its start record
    /// holds it.
    fn started(&self) -> Vec<Started> {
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
            let brief = if kind == "WatchStarted" { watch_brief.clone() } else { st["brief"].as_str().unwrap().into() };
            started.push(Started {
                harness: Harness::read(st["harness"].as_str().unwrap()).unwrap(),
                home: st["home"].as_str().map(PathBuf::from),
                brief,
                terminal: st["terminal"].as_str().unwrap_or_default().into(),
            });
        }
        started
    }

    /// The session the agent in terminal `handle` runs, as the app recorded
    /// it at its start: kept on the terminal from the first time it is read.
    pub fn run_of(&self, handle: &str) -> Run {
        if let Some(run) = self.terminal(handle).run {
            return run;
        }
        let st = self.started().into_iter().rfind(|s| s.terminal == handle);
        let st = st.unwrap_or_else(|| panic!("terminal {handle}: no session the app started runs in it"));
        let home = st.home.unwrap_or_else(|| self.kept_home(st.harness.key()));
        let mut t = self.host.orca.terminals.lock().unwrap();
        let term = t.get_mut(handle).unwrap();
        let cwd = term.worktree.to_string_lossy().into_owned();
        term.run.insert(Run { harness: st.harness, home, cwd, brief: st.brief }).clone()
    }

    /// The Claude Code session run in `cwd` writes its turn, `open` or
    /// closed, at `at` (seconds).
    pub fn claude_session(&self, cwd: &str, open: bool, at: u64) {
        write_session(self, Harness::ClaudeCode, cwd, open, at);
    }

    /// The watch's session writes its turn, open or closed, by its
    /// harness's stand-in: the latest watch the app started, else Claude
    /// Code's.
    pub fn watch_session(&self, open: bool) {
        let watch = self.started().into_iter().filter(|s| s.brief == self.data().watch_brief().to_string_lossy());
        let h = watch.map(|s| s.harness).next_back().unwrap_or(Harness::ClaudeCode);
        let home = self.data().watch();
        write_session(self, h, &home.to_string_lossy(), open, (self.app_now() / 1000) as u64);
    }

    /// The agent in terminal `handle` writes each prompt it takes to its
    /// session, and Orca sees none of its turns start: only that file
    /// tells a prompt taken.
    pub fn takes_unseen(&self, handle: &str) {
        self.run_of(handle);
        let mut t = self.host.orca.terminals.lock().unwrap();
        let term = t.get_mut(handle).unwrap();
        (term.takes, term.unobserved) = (true, true);
    }

    /// The session in terminal `handle` took `said` as its prompt at `at`
    /// (epoch seconds), in a turn that ended then, written by its harness's
    /// stand-in. Whether its harness's files say what it took.
    pub fn took(&self, handle: &str, said: &str, at: u64) -> bool {
        self.run_of(handle).took(said, at)
    }

    /// Its session is in a turn (`busy`) or not, which its harness's
    /// session file says; `unobserved` as for [`super::Terminal`].
    pub fn set_busy(&self, handle: &str, busy: bool, unobserved: bool) {
        let run = self.run_of(handle);
        {
            let mut t = self.host.orca.terminals.lock().unwrap();
            let term = t.get_mut(handle).unwrap();
            (term.busy, term.unobserved) = (busy, unobserved);
        }
        run.write(busy, (self.app_now() / 1000) as u64);
    }
}

/// A session the app started, as its start record holds it.
struct Started {
    harness: Harness,
    home: Option<PathBuf>,
    brief: String,
    terminal: String,
}
