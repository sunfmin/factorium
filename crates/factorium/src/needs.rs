//! A role directory checked before a worker starts with it (factorium#277):
//! what rolesmith says it needs of this host is there, a program it lacks
//! installed first. What is still lacking is kept on the daemon for doctor,
//! so the watch is handed it, and the role's issues wait.
//!
//! The check runs beside the ticks, never in one: `rolesmith doctor` took
//! 10-36 s on a loaded host (2026-12-07). A start reads the verdict kept
//! of the last check ([`needs::ask`]) and, where one is due, starts it; the
//! next tick collects what it found ([`App::roles_checked`]).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use factorium_domain::daemon::{Daemons, NoteRole, RoleChecked, daemon_id};
use factorium_domain::needs::{self, Lacking, Verdict};
use factorium_host::Programs;

use crate::beside::{Task, Work};
use crate::{Answer, App};

/// What a role's check reads of the host, by the times they last changed: its record, and
/// each directory the host finds programs in ([`factorium_host::Host::path`]), where an install or a removal
/// of a program shows.
pub(crate) type Stamp = Vec<Option<SystemTime>>;

/// A role directory's check, running beside the ticks: the directory, when it began and on
/// what stamp, and what it finds lacking.
pub(crate) struct RoleCheck {
    dir: String,
    at: i64,
    stamp: Stamp,
    pub(crate) task: Task<Option<Lacking>>,
}

fn stamp(dir: &str, path: &[PathBuf]) -> Stamp {
    let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    std::iter::once(changed(&Path::new(dir).join(needs::RECORD))).chain(path.iter().map(|p| changed(p))).collect()
}

/// `rolesmith doctor --project <dir>`, and a program it lacks installed (`rolesmith tool
/// install --project <dir>`), unless an install already left the same lack (`before`), and
/// checked again: what it lacks after.
fn check(programs: &dyn Programs, dir: &str, before: Option<&Lacking>) -> Option<Lacking> {
    let doctor = || {
        let said = programs.run("rolesmith", &["doctor", "--project", dir, "--json"]);
        needs::read_doctor(said.ok, &said.out, &said.err)
    };
    let mut lacking = doctor();
    if lacking.as_ref().is_some_and(|l| l.to_install(before)) {
        let said = programs.run("rolesmith", &["tool", "install", "--project", dir, "--json"]);
        let answer: serde_json::Value = serde_json::from_str(said.out.trim()).unwrap_or_default();
        let failed = (!said.ok).then(|| needs::refusal(&answer["error"], &said.err));
        lacking = doctor().map(|after| match failed {
            Some(why) => Lacking { failed: Some(format!("`rolesmith tool install` failed: {why}")), ..after },
            None => after,
        });
    } else if let (Some(now), Some(b)) = (lacking.as_mut(), before) {
        // Not installed again: why the last install failed still stands.
        if now.lacks == b.lacks && now.failed.is_none() {
            now.failed.clone_from(&b.failed);
        }
    }
    lacking
}

impl App {
    /// Whether a worker may start with role `dir` now, as the verdict kept of its last check
    /// says ([`needs::ask`]); a check due is started beside the ticks, never run here. A
    /// directory without `rolesmith.toml` needs nothing.
    pub(crate) async fn role_ready(&self, dir: &str) -> Answer<bool> {
        if !Path::new(dir).join(needs::RECORD).is_file() {
            return Ok(true);
        }
        let stamp = stamp(dir, &self.host.path());
        let kept = self.memory.lock().unwrap().roles.get(dir).cloned();
        let (ready, due) = needs::ask(kept.as_ref(), &stamp, self.now());
        if due && !self.beside_any::<RoleCheck>(|c| c.dir == dir) {
            let before = self.state::<Daemons>(daemon_id()).await?.roles.remove(dir);
            let (host, d) = (self.host.clone(), dir.to_string());
            let task = Task::blocking(move || check(host.programs(), &d, before.as_ref()));
            self.beside_add(Work::RoleCheck(RoleCheck { dir: dir.into(), at: self.now(), stamp, task }));
        }
        Ok(ready)
    }

    /// The role checks that ended: what each found kept as its verdict, and on the daemon for
    /// doctor (nothing lacking clears what was). Before the start that reads them.
    pub(crate) async fn roles_checked(&self) -> Answer<()> {
        for RoleCheck { dir, at, stamp, task } in self.beside_collect::<RoleCheck>(|_| true) {
            let lacking = task.result().await.unwrap_or_else(|e| {
                Some(Lacking { lacks: Vec::new(), failed: Some(format!("its check panicked: {e}")) })
            });
            let verdict = Verdict { at, stamp, ready: lacking.is_none() };
            self.memory.lock().unwrap().roles.insert(dir.clone(), verdict);
            self.submit::<NoteRole>(RoleChecked { dir, lacking }).await?;
        }
        Ok(())
    }
}
