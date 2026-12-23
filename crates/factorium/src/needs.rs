//! A role directory checked before a worker starts with it (factorium#277):
//! what rolesmith says it needs of this host is there, a program it lacks
//! installed first. What is still lacking is kept on the daemon for doctor,
//! so the watch is handed it, and the role's issues wait.
//!
//! The check runs beside the ticks, never in one: `rolesmith doctor` took
//! 10-36 s on a loaded host (2026-12-07). A start reads what the last check
//! found and, where one is due, starts it; the next tick collects what it
//! found ([`App::roles_checked`]).
//!
//! Gates wait for their own checks (ADR 0075). A lack holds the gate
//! and goes to doctor. A down resource may also have a repair.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{
    CHECK_LIMIT_S, Daemons, GateLack, GateLacks, Lacking, NoteGateLacks, NoteGlobalSync, NoteRole, RECHECK_S,
    RoleChecked, SAID_LINES, daemon_id,
};
use factorium_host::rolesmith::{RECORD, Rolesmith};
use factorium_host::{Host, Priority, Ran};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::{Answer, App, Refusal};

/// What the daemon can reuse between ticks without blocking on checks.
#[derive(Default)]
pub(crate) struct Checks {
    roles: BTreeMap<String, (i64, Stamp)>,
    gates: BTreeMap<Tree, Checked>,
    global_sync_at: Option<i64>,
}

/// What a role's check reads of the host, by the times they last changed: its record, and
/// each directory the host finds programs in ([`factorium_host::Host::path`]), where an install or a removal
/// of a program shows.
type Stamp = Vec<Option<SystemTime>>;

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

/// `rolesmith source update && rolesmith sync --global`, past an install that has a program it
/// needs missing. Blocks.
pub(crate) fn sync_global(host: &dyn Host) -> Result<(), String> {
    host.brew().past_installs(|| Rolesmith(host.programs()).sync_global(), |synced| synced.clone().err())
}

/// Checks `dir`, installs a program it lacks, unless an install already left the same lack
/// (`before`), and checks again: what it lacks after. A check waits out another's install.
fn check_role(host: &dyn Host, dir: &str, before: Option<&Lacking>) -> Option<Lacking> {
    let rolesmith = Rolesmith(host.programs());
    let doctor = || host.brew().past_installs(|| rolesmith.doctor(dir), |l| l.as_ref().map(Lacking::what));
    let mut lacking = doctor();
    if lacking.as_ref().is_some_and(|l| l.to_install(before)) {
        let failed = rolesmith.install(dir).err();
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
    /// Whether a worker may start with role `dir` now: its last check found it ready, on the
    /// stamp it reads now. A check due (none kept on this stamp, or past [`RECHECK_MS`]) is
    /// started beside the ticks, never run here; a role found ready still starts while it runs.
    /// A directory without `rolesmith.toml` needs nothing.
    pub(crate) async fn role_ready(&self, dir: &str) -> Answer<bool> {
        let Some(record) = changed(&Path::new(dir).join(RECORD)) else { return Ok(true) };
        let stamp: Stamp = std::iter::once(Some(record)).chain(self.host.path().iter().map(|p| changed(p))).collect();
        let ready_at = self.memory.lock().unwrap().needs.roles.get(dir).filter(|(_, s)| *s == stamp).map(|(at, _)| *at);
        let due = ready_at.is_none_or(|at| self.now() - at >= RECHECK_MS);
        if due && !self.beside_any::<RoleCheck>(|c| c.dir == dir) {
            let before = self.state::<Daemons>(daemon_id()).await?.roles.remove(dir);
            let (host, d) = (self.host.clone(), dir.to_string());
            let task = Task::blocking(move || check_role(host.as_ref(), &d, before.as_ref()));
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
                let roles = &mut self.memory.lock().unwrap().needs.roles;
                match lacking {
                    None => _ = roles.insert(dir.clone(), (at, stamp)),
                    Some(_) => _ = roles.remove(&dir),
                }
            }
            self.submit::<NoteRole>(RoleChecked { dir, lacking }).await?;
        }
        Ok(())
    }

    /// A cut, promotion and retry all reset the same retry interval on failure.
    pub(crate) async fn record_global_sync(&self, result: Result<(), String>) -> Answer<Option<String>> {
        let failed = result.err();
        self.submit::<NoteGlobalSync>(failed.clone()).await?;
        self.memory.lock().unwrap().needs.global_sync_at = failed.as_ref().map(|_| self.now());
        Ok(failed)
    }

    /// Retries a failed `rolesmith source update && rolesmith sync --global` beside the ticks:
    /// one that ended is recorded via [`NoteGlobalSync`] and answers what it did; else, while
    /// `rolesmith:global` is open and past [`GLOBAL_SYNC_RETRY_MS`] since the last try, starts
    /// one beside the ticks (never overlapping an in-flight retry or a swap drain).
    pub(crate) async fn retry_global_sync(&self) -> Answer<Option<Value>> {
        if let Some(GlobalSyncing(ended)) = self.beside_collect::<GlobalSyncing>(|_| true).pop() {
            let said = ended.result().await.unwrap_or_else(|e| Err(format!("rolesmith panicked: {e}")));
            let failed = self.record_global_sync(said).await?;
            return Ok(Some(json!({ "synced": failed.is_none(), "failed": failed })));
        }
        if self.beside_any::<GlobalSyncing>(|_| true) || self.draining() {
            return Ok(None);
        }
        if self.state::<Daemons>(daemon_id()).await?.global_sync.is_none() {
            self.memory.lock().unwrap().needs.global_sync_at = None;
            return Ok(None);
        }
        if self.memory.lock().unwrap().needs.global_sync_at.is_some_and(|at| self.now() - at < GLOBAL_SYNC_RETRY_MS) {
            return Ok(None);
        }
        let host = self.host.clone();
        self.beside_add(Work::GlobalSync(GlobalSyncing(Task::blocking(move || sync_global(host.as_ref())))));
        Ok(Some(json!({ "syncing": true })))
    }
}

/// A checkout and the tree its gate runs on: the checks are that tree's own.
type Tree = (String, String);

/// What the checks of a tree last found.
#[derive(Default)]
struct Checked {
    /// When a gate last asked.
    asked: i64,
    /// When the last checks that ended began, and what they found lacking: none before the first.
    found: Option<(i64, Vec<GateLack>)>,
}

/// The checks of a tree running beside the ticks, and when they began.
pub(crate) struct GateCheck {
    of: Tree,
    at: i64,
    pub(crate) task: Task<Vec<GateLack>>,
}

/// Runs each check of `needs` in `dir`, past an install that has its program missing: those that
/// fail, with what each said. Blocks.
fn check_gate(host: &dyn Host, dir: &Path, needs: &BTreeMap<String, String>) -> Vec<GateLack> {
    let limit = Duration::from_secs(CHECK_LIMIT_S);
    let fault = |ran: &Ran| (!ran.ok && !ran.timed_out).then(|| ran.said.clone());
    let check = |line: &String| host.brew().past_installs(|| shell(dir, line.clone(), limit)(), fault);
    let ran = needs.iter().map(|(name, line)| (name, check(line)));
    ran.filter(|(_, ran)| !ran.ok).map(|(name, ran)| GateLack { name: name.clone(), said: said(&ran, limit) }).collect()
}

/// What checks that did not end say.
fn panicked(e: tokio::task::JoinError) -> Vec<GateLack> {
    vec![GateLack { name: "the checks".into(), said: format!("they panicked: {e}") }]
}

impl App {
    /// Whether the host has each of `needs`, of the gate of `checkout` on `tree` in `dir`. Asked
    /// `by_hand`, they are checked now, and a lack is refused; by the daemon, it is what the last
    /// checks found, and those due are started beside the ticks.
    pub(crate) async fn gate_needs_met(
        &self,
        checkout: &str,
        tree: &str,
        dir: &Path,
        needs: &BTreeMap<String, String>,
        by_hand: bool,
    ) -> Answer<bool> {
        if needs.is_empty() {
            return Ok(true);
        }
        let run = || {
            let (host, dir, needs) = (self.host.clone(), dir.to_path_buf(), needs.clone());
            Task::blocking(move || check_gate(host.as_ref(), &dir, &needs))
        };
        if by_hand {
            let lacks = run().result().await.unwrap_or_else(panicked);
            if lacks.is_empty() {
                return Ok(true);
            }
            let each: Vec<_> = lacks.iter().map(|l| format!("`{}`: {}", l.name, l.said)).collect();
            let why = format!(
                "the gate did not run, and nothing is red: this host lacks what {checkout}'s [gate.needs] names: {}",
                each.join("; ")
            );
            return Err(Refusal::new("host_lacks", why));
        }
        let (now, of) = (self.now(), (checkout.to_string(), tree.to_string()));
        let mut found = None;
        for GateCheck { at, task, .. } in self.beside_collect::<GateCheck>(|c| c.of == of) {
            found = Some((at, task.result().await.unwrap_or_else(panicked)));
        }
        let (met, due) = {
            let mut m = self.memory.lock().unwrap();
            let checked = m.needs.gates.entry(of.clone()).or_default();
            checked.asked = now;
            if found.is_some() {
                checked.found = found;
            }
            let last = checked.found.as_ref();
            (last.is_some_and(|(_, l)| l.is_empty()), last.is_none_or(|(at, _)| now - at >= RECHECK_S * 1000))
        };
        if due && !self.beside_any::<GateCheck>(|c| c.of == of) {
            self.beside_add(Work::GateCheck(GateCheck { of, at: now, task: run() }));
        }
        Ok(met)
    }

    /// After the lines asked for their gates: forgets the trees no gate asks for any more, and
    /// keeps on the daemon, for doctor, what the host lacks of each of `checkouts`' gates that
    /// wait. One whose checks have not ended yet, or of a daemon just started, keeps what was known.
    pub(crate) async fn note_gate_lacks(&self, checkouts: &[Checkout]) -> Answer<()> {
        let (now, kept_ms) = (self.now(), RECHECK_S * 1000);
        let daemon = self.state::<Daemons>(daemon_id()).await?;
        let mut lacks = GateLacks::new();
        let asked: BTreeSet<Tree> = {
            let gates = &mut self.memory.lock().unwrap().needs.gates;
            gates.retain(|_, c| now - c.asked < kept_ms);
            for Checkout { name, .. } in checkouts {
                let mut asked = gates.iter().filter(|((c, _), _)| c == name).map(|(_, c)| &c.found).peekable();
                let starts = asked.peek().is_none() && now - daemon.started_at < kept_ms;
                let known: Vec<_> = asked.clone().flatten().collect();
                let mut of: Vec<GateLack> = Vec::new();
                if starts || (asked.peek().is_some() && known.is_empty()) {
                    of = daemon.gate_lacks.get(name).cloned().unwrap_or_default();
                }
                for l in known.into_iter().flat_map(|(_, l)| l) {
                    if of.iter().all(|o| o.name != l.name) {
                        of.push(l.clone());
                    }
                }
                if !of.is_empty() {
                    lacks.insert(name.clone(), of);
                }
            }
            gates.keys().cloned().collect()
        };
        // Checks of a tree forgotten are nobody's: what they found is dropped.
        self.beside_collect::<GateCheck>(|c| !asked.contains(&c.of));
        self.submit::<NoteGateLacks>(lacks).await?;
        Ok(())
    }

    /// The tick's probes: each declared resource with a probe is probed (but one whose repair
    /// runs), the resources down recorded on the heavy queue, a repair that ended collected, and
    /// one started for each down resource that has had none in this episode, enough failed probes
    /// in a row, is wanted back (an entry waiting for it, or down past `down_bound`) and has no holder.
    /// Answers what changed: down, up, repairing, repaired.
    pub(crate) async fn probe_resources(&self, settings: &factorium_domain::settings::Settings) -> Answer<Vec<Value>> {
        use factorium_domain::heavy::{self, Down, Downs, NoteDown, Repair};
        use factorium_domain::settings::Time;

        let q = self.state::<heavy::Heavy>(heavy::queue_id()).await?;
        let (mut down, mut did, now, home) = (q.down.clone(), Vec::new(), self.now(), self.host.home());
        for Repairing(name, task) in self.beside_collect::<Repairing>(|_| true) {
            let ended = match task.result().await {
                Ok(ran) => (ran.ok, said(&ran, REPAIR_LIMIT)),
                Err(e) => (false, format!("it panicked: {e}")),
            };
            did.push(json!({ "repaired": name, "ok": ended.0, "said": ended.1 }));
            if let Some(d) = down.get_mut(&name) {
                d.repair = Some(Repair { at: d.repair.as_ref().map_or(now, |r| r.at), ended: Some(ended) });
            }
        }
        down.retain(|name, _| settings.resources.get(name).is_some_and(|r| r.probe.is_some()));
        for (name, r) in &settings.resources {
            let Some(probe) = r.probe.clone() else { continue };
            if self.beside_any::<Repairing>(|k| &k.0 == name) {
                continue;
            }
            let ran = tokio::task::spawn_blocking(shell(&home, probe, PROBE_LIMIT)).await;
            let why = match ran {
                Ok(ran) if ran.ok => None,
                Ok(ran) => Some(said(&ran, PROBE_LIMIT)),
                Err(e) => Some(format!("its probe panicked: {e}")),
            };
            match (why, down.get_mut(name)) {
                (None, Some(_)) => {
                    down.remove(name);
                    did.push(json!({ "up": name }));
                }
                (None, None) => {}
                (Some(why), Some(d)) => d.failed_again(why),
                (Some(why), None) => {
                    did.push(json!({ "down": name, "why": why }));
                    down.insert(name.clone(), Down::new(now, why));
                }
            }
        }
        let bound = settings.ms(Time::DownBound);
        let needed = |name: &str, d: &Down| q.wanted(name, d, now, bound) && q.holders(name).next().is_none();
        let due = |name: &str, d: &Down| d.repair.is_none() && d.repair_due() && needed(name, d);
        for (name, d) in down.iter_mut().filter(|(name, d)| due(name, d)) {
            let Some(repair) = settings.resources.get(name).and_then(|r| r.repair.clone()) else { continue };
            self.beside_add(Work::Repair(Repairing(name.clone(), Task::blocking(shell(&home, repair, REPAIR_LIMIT)))));
            d.repair = Some(Repair { at: now, ended: None });
            did.push(json!({ "repairing": name }));
        }
        self.submit::<NoteDown>(Downs { down }).await?;
        Ok(did)
    }
}

/// How long a probe runs before it counts as failed: a hung daemon answers no sooner.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// How long a repair runs before it is ended: a VM's restart took 18 s and 44 s (2026-12-04).
const REPAIR_LIMIT: Duration = Duration::from_secs(600);

/// A down resource's repair, running beside the ticks: the resource, and how it ran.
pub(crate) struct Repairing(pub(crate) String, pub(crate) Task<Ran>);

/// What a probe, a repair or a gate need's check said, as a finding quotes it: its last lines.
fn said(ran: &Ran, limit: Duration) -> String {
    let lines: Vec<&str> = ran.said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let last = lines[lines.len().saturating_sub(SAID_LINES)..].join(" / ");
    match (ran.timed_out, ran.code) {
        (true, _) => format!("it ran past {} s: {last}", limit.as_secs()),
        (false, Some(code)) => format!("exit {code}: {last}"),
        (false, None) => format!("ended by a signal: {last}"),
    }
}

/// `line` run by the shell in `dir`, ended past `limit`: to run on a blocking thread.
fn shell(dir: &Path, line: String, limit: Duration) -> impl FnOnce() -> Ran + Send + 'static {
    let dir = dir.to_path_buf();
    move || factorium_host::run(&dir, &line, &[], limit, Priority::Normal, &|_| {}, &|| false)
}
