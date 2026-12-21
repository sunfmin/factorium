//! A role directory checked before a worker starts with it (factorium#277):
//! what rolesmith says it needs of this host is there, a program it lacks
//! installed first. What is still lacking is kept on the daemon for doctor,
//! so the watch is handed it, and the role's issues wait.
//!
//! The check runs beside the ticks, never in one: `rolesmith doctor` took
//! 10-36 s on a loaded host (2026-12-07). A start reads what the last check
//! found and, where one is due, starts it; the next tick collects what it
//! found ([`App::roles_checked`]).

use std::path::Path;
use std::time::SystemTime;

use factorium_domain::daemon::{Daemons, NoteGlobalSync, NoteRole, RoleChecked, daemon_id};
use factorium_domain::needs::Lacking;
use factorium_host::rolesmith::{RECORD, Rolesmith};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::{Answer, App};

/// What a role's check reads of the host, by the times they last changed: its record, and
/// each directory the host finds programs in ([`factorium_host::Host::path`]), where an install or a removal
/// of a program shows.
pub(crate) type Stamp = Vec<Option<SystemTime>>;

/// How long a role found ready is trusted before it is checked again, though nothing it reads
/// changed: an optokens Secret taken away shows only to a check.
const RECHECK_MS: i64 = 15 * 60_000;

/// How long after a failed `rolesmith sync --global` the daemon waits before retrying it beside
/// the ticks: short enough to clear transient sleep/network failures and watch-mended hosts
/// before another watch round, without hammering on every tick.
const GLOBAL_SYNC_RETRY_MS: i64 = 5 * 60_000;

/// A retry of `rolesmith source update && rolesmith sync --global`, running beside the ticks.
pub(crate) struct GlobalSyncing(pub(crate) Task<Result<(), String>>);

/// A role directory's check, running beside the ticks: the directory, when it began and on
/// what stamp, and what it finds lacking.
pub(crate) struct RoleCheck {
    dir: String,
    at: i64,
    stamp: Stamp,
    pub(crate) task: Task<Option<Lacking>>,
}

fn changed(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Checks `dir`, installs a program it lacks, unless an install already left the same lack
/// (`before`), and checks again: what it lacks after.
fn check(rolesmith: &Rolesmith, dir: &str, before: Option<&Lacking>) -> Option<Lacking> {
    let mut lacking = rolesmith.doctor(dir);
    if lacking.as_ref().is_some_and(|l| l.to_install(before)) {
        let failed = rolesmith.install(dir).err();
        lacking = rolesmith.doctor(dir).map(|after| match failed {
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
    /// Whether a worker may start with role `dir` now: its last check found it ready, on the
    /// stamp it reads now. A check due (none kept on this stamp, or past [`RECHECK_MS`]) is
    /// started beside the ticks, never run here; a role found ready still starts while it runs.
    /// A directory without `rolesmith.toml` needs nothing.
    pub(crate) async fn role_ready(&self, dir: &str) -> Answer<bool> {
        let Some(record) = changed(&Path::new(dir).join(RECORD)) else { return Ok(true) };
        let stamp: Stamp = std::iter::once(Some(record)).chain(self.host.path().iter().map(|p| changed(p))).collect();
        let ready_at = self.memory.lock().unwrap().roles.get(dir).filter(|(_, s)| *s == stamp).map(|(at, _)| *at);
        let due = ready_at.is_none_or(|at| self.now() - at >= RECHECK_MS);
        if due && !self.beside_any::<RoleCheck>(|c| c.dir == dir) {
            let before = self.state::<Daemons>(daemon_id()).await?.roles.remove(dir);
            let (host, d) = (self.host.clone(), dir.to_string());
            let task = Task::blocking(move || check(&Rolesmith(host.programs()), &d, before.as_ref()));
            self.beside_add(Work::RoleCheck(RoleCheck { dir: dir.into(), at: self.now(), stamp, task }));
        }
        Ok(ready_at.is_some())
    }

    /// The role checks that ended: what each found kept as its verdict, and on the daemon for
    /// doctor (nothing lacking clears what was). Before the start that reads them.
    pub(crate) async fn roles_checked(&self) -> Answer<()> {
        for RoleCheck { dir, at, stamp, task } in self.beside_collect::<RoleCheck>(|_| true) {
            let lacking = task.result().await.unwrap_or_else(|e| {
                Some(Lacking { lacks: Vec::new(), failed: Some(format!("its check panicked: {e}")) })
            });
            {
                let roles = &mut self.memory.lock().unwrap().roles;
                match lacking {
                    None => _ = roles.insert(dir.clone(), (at, stamp)),
                    Some(_) => _ = roles.remove(&dir),
                }
            }
            self.submit::<NoteRole>(RoleChecked { dir, lacking }).await?;
        }
        Ok(())
    }

    /// Retries a failed `rolesmith source update && rolesmith sync --global` beside the ticks:
    /// one that ended is recorded via [`NoteGlobalSync`] and answers what it did; else, while
    /// `rolesmith:global` is open and past [`GLOBAL_SYNC_RETRY_MS`] since the last try, starts
    /// one beside the ticks (never overlapping an in-flight retry or a swap drain).
    pub(crate) async fn retry_global_sync(&self) -> Answer<Option<Value>> {
        if let Some(GlobalSyncing(ended)) = self.beside_collect::<GlobalSyncing>(|_| true).pop() {
            let said = ended.result().await.unwrap_or_else(|e| Err(format!("rolesmith panicked: {e}")));
            let failed = said.err();
            self.submit::<NoteGlobalSync>(failed.clone()).await?;
            self.memory.lock().unwrap().global_sync_at = failed.as_ref().map(|_| self.now());
            return Ok(Some(json!({ "synced": failed.is_none(), "failed": failed })));
        }
        if self.beside_any::<GlobalSyncing>(|_| true) || self.draining() {
            return Ok(None);
        }
        if self.state::<Daemons>(daemon_id()).await?.global_sync.is_none() {
            self.memory.lock().unwrap().global_sync_at = None;
            return Ok(None);
        }
        if self.memory.lock().unwrap().global_sync_at.is_some_and(|at| self.now() - at < GLOBAL_SYNC_RETRY_MS) {
            return Ok(None);
        }
        let host = self.host.clone();
        self.beside_add(Work::GlobalSync(GlobalSyncing(Task::blocking(move || {
            Rolesmith(host.programs()).sync_global()
        }))));
        Ok(Some(json!({ "syncing": true })))
    }
}
