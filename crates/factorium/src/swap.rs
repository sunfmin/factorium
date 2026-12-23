//! The binary this process runs, and the one Homebrew links now, which the
//! daemon (between ticks) and a waiter refused as stale exec in its place,
//! once that binary is proven to open this host's database (factorium#141);
//! the binary kept to go back to, and the rollback to it when a new
//! binary's ticks all fail (factorium#143).
use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{
    self, HeldSwap, NoteRollback, NoteSwap, NoteSwapHeld, NoteUpgrade, Refused, RolledBack, Swap,
};
use factorium_domain::heavy::NoteSwapDrain;
use factorium_domain::settings::{Setting, Settings, Time};
use factorium_domain::tracker::TRACKER;
use factum::codes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::beside::{Task, Work};

/// What a binary whose ticks all failed hands the kept one it execs: the
/// rollback to record once that one ticks well, the binary not to swap
/// to again, and the link to watch for a newer one.
#[derive(Serialize, Deserialize)]
struct Handoff {
    rolled_back: RolledBack,
    refused: PathBuf,
    link: PathBuf,
}

/// The keg or formula directory of a binary placed as `<dir>/bin/<name>`.
fn keg_of(binary: &Path) -> Option<&Path> {
    binary.parent()?.parent()
}

/// The version (or formula) directory name of a binary placed as `<name>/bin/<bin>`.
fn version_of(binary: &Path) -> String {
    keg_of(binary).and_then(Path::file_name).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The upgrade of due formulae from the tap, running beside the ticks: what brew
/// said, or why it failed.
pub(crate) struct Upgrading(pub(crate) Task<Result<String, String>>);

/// What this process keeps in memory of its binary and its swap to another: this module's alone.
#[derive(Default)]
pub(crate) struct Swapping {
    /// The binary this process runs, and the Homebrew link to its formula.
    running: Option<(PathBuf, PathBuf)>,
    /// The binary this process runs (canonical), noted before an upgrade could move what its path names.
    exe: Option<PathBuf>,
    /// The binary a rollback went back from: a link that names it is not swapped to.
    refused: Option<PathBuf>,
    /// Whether a tick of this process went well; how many failed before one did.
    proven: bool,
    failed: u64,
    /// The kept binary to exec in place of this one, whose ticks all failed.
    fallback: Option<PathBuf>,
    /// The linked binary not swapped to, as its proof failed, or none, and the version linked;
    /// for the tick to record.
    refusal: Option<Swap>,
    /// The newest linked binary proven (canonical), its swap held, and since when a swap to it or
    /// to one linked before it is (ms).
    held: Option<(PathBuf, i64)>,
    /// Whether that swap was held past `swap_hold_max`: no new work a restart waits for starts.
    draining: bool,
    /// Draining with no cut holding the swap ([`HeldSwap::holds_landings`]): no landing is stacked.
    holds_landings: bool,
}

impl crate::App {
    /// This process runs the binary `me` (canonical): if Homebrew installed
    /// it, [`crate::App::swapped`] asks whether its link names another
    /// version; if it is the kept binary a rollback execs, the link is the
    /// one the rollback handed it.
    pub fn runs_as(&self, me: &Path) {
        let handoff = self.is_kept(me).then(|| self.handoff()).flatten();
        let link = self.host.brew().link_of(me).or(handoff.as_ref().map(|h| h.link.clone()));
        let mut m = self.memory.lock().unwrap();
        m.swap.running = link.map(|l| (me.to_path_buf(), l));
        m.swap.refused = handoff.map(|h| h.refused);
    }

    /// The Homebrew link to this process's own binary, if Homebrew installed it.
    pub(crate) fn linked(&self) -> Option<PathBuf> {
        let unknown = self.memory.lock().unwrap().swap.running.is_none();
        if let Some(me) = unknown.then(|| self.exe()).flatten() {
            self.runs_as(&me);
        }
        self.memory.lock().unwrap().swap.running.clone().map(|(_, link)| link)
    }

    /// The binary this process runs, canonical: as first asked, so a cut's upgrade since (which
    /// moves the link it ran by, or removes its keg) does not make it name another, or none.
    pub(crate) fn exe(&self) -> Option<PathBuf> {
        let mut m = self.memory.lock().unwrap();
        m.swap.exe = m.swap.exe.take().or_else(|| std::env::current_exe().and_then(|e| e.canonicalize()).ok());
        m.swap.exe.clone()
    }

    /// This process was started from the binary `exe` (canonical): a scenario's, as [`Self::exe`] notes it.
    pub fn started_from(&self, exe: &Path) {
        self.memory.lock().unwrap().swap.exe = Some(exe.to_path_buf());
    }

    /// The link to exec in place of this binary: Homebrew links a version other
    /// than the one running (a cut, or by hand) and than the one a rollback
    /// went back from, and that version opens this host's database;
    /// mid-upgrade, it resolves to nothing. `wait`: for that version's proof
    /// (a waiter refused as stale); else (the daemon's tick) a proof not yet
    /// made is only started, beside the ticks, and a later tick swaps.
    pub(crate) fn swapped(&self, wait: bool) -> Option<PathBuf> {
        let (me, link, refused) = {
            let m = self.memory.lock().unwrap();
            let (me, link) = m.swap.running.clone()?;
            (me, link, m.swap.refused.clone())
        };
        let to = link.canonicalize().ok()?;
        let (same, dir) = (to == me || Some(&to) == refused.as_ref(), self.data().proofs());
        let proven = match (same, wait) {
            (true, _) => Some(Ok(())),
            (false, true) => Some(self.proofs.prove(&self.db, &to, &dir)),
            (false, false) => self.proofs.started(&self.db, &to, &dir),
        };
        // Known once its proof ended: what the tick records of it (doctor's refusal, docs/adr/0030).
        if let Some(p) = &proven {
            let links = version_of(&to);
            let refused = p.clone().err().map(|why| Refused { version: links.clone(), why, back: None });
            self.memory.lock().unwrap().swap.refusal = Some(Swap { refused, links });
        }
        proven?.ok().filter(|()| !same).map(|()| link)
    }

    /// A good tick's swap: the linked binary to exec now, once proven and nothing beside the
    /// ticks holds the restart back. One held is recorded, with since when and what holds it
    /// (doctor's held swap); held past `swap_hold_max`, the daemon drains ([`Self::draining`]),
    /// so what holds it ends and a later tick swaps. Nothing running is ended. A newer version
    /// linked meanwhile, its proof running or passed, keeps the hold's count: only a swap, or no
    /// version left to swap to, ends it. Before returning, record the proof outcome and try
    /// to restore the running keg on a refusal. A failed tick can still ask for a proven
    /// binary without writing to a store it may be unable to read.
    pub(crate) async fn swap_now(&self, settings: &Settings) -> crate::Answer<Option<PathBuf>> {
        let link = self.swapped(false);
        let unproven = link.is_none() && self.hands_over();
        let mut by = if link.is_some() || unproven { self.restart_holders() } else { Vec::new() };
        if unproven {
            by.push("the proof of the version linked since".into());
        }
        let cut = self.cut_holds();
        let to = link.as_ref().and_then(|l| l.canonicalize().ok());
        let now = self.now();
        let held = {
            let mut m = self.memory.lock().unwrap();
            let was = m.swap.held.take().filter(|_| !by.is_empty());
            m.swap.held = match to.filter(|_| !by.is_empty()) {
                Some(to) => Some((to, was.map_or(now, |(_, since)| since))),
                None => was,
            };
            let runs = m.swap.running.as_ref().map(|(me, _)| version_of(me)).unwrap_or_default();
            let held = m.swap.held.as_ref().map(|(to, since)| HeldSwap {
                runs,
                links: version_of(to),
                since: *since,
                by,
                cut,
            });
            m.swap.draining = held.as_ref().is_some_and(|h| h.drains(now, settings));
            m.swap.holds_landings = held.as_ref().is_some_and(|h| h.holds_landings(now, settings));
            held
        };
        let link = link.filter(|_| held.is_none());
        // Every asker reads it in the queue: a landing's gate that waits starts after the swap, and
        // holds up nothing behind it meanwhile.
        let drains = held.as_ref().filter(|h| h.holds_landings(now, settings)).map(|h| h.links.clone());
        self.submit::<NoteSwapDrain>(drains).await?;
        self.submit::<NoteSwapHeld>(held).await?;
        self.note_refusal().await?;
        Ok(link)
    }

    /// Whether the daemon drains for a swap held past `swap_hold_max` ([`Self::swap_now`]): it
    /// starts no new work a restart waits for (a line move, the upgrade, a send, a listing of
    /// the owner's chat), and lets what runs end.
    pub(crate) fn draining(&self) -> bool {
        self.memory.lock().unwrap().swap.draining
    }

    /// Whether, draining, it stacks no landing ([`HeldSwap::holds_landings`]).
    pub(crate) fn holds_landings(&self) -> bool {
        self.memory.lock().unwrap().swap.holds_landings
    }

    /// Catches the tracker up with the log, for the daemon. One a newer
    /// binary built is refused `newer_version` while the daemon may still
    /// swap to the linked binary; once nothing takes over, it is rebuilt as
    /// this code builds it (docs/adr/0030).
    pub(crate) async fn settle(&self) -> crate::Answer<()> {
        match self.engine.settle().await {
            Err(factum::Error::Rejected(r)) if r.code == codes::NEWER_VERSION && !self.hands_over() => {
                self.engine.rebuild(TRACKER).await?;
                Ok(self.engine.settle().await?)
            }
            settled => Ok(settled?),
        }
    }

    /// Whether the daemon may yet swap to the linked binary: another than
    /// this one and than the one a rollback left, its proof not failed.
    /// Mid-upgrade, when the link resolves to nothing, it may.
    fn hands_over(&self) -> bool {
        let (running, refused) = {
            let m = self.memory.lock().unwrap();
            (m.swap.running.clone(), m.swap.refused.clone())
        };
        running.is_some_and(|(me, link)| {
            link.canonicalize().map_or(true, |to| {
                to != me && Some(&to) != refused.as_ref() && !matches!(self.proofs.of(&to), Some(Err(_)))
            })
        })
    }

    /// Records the linked binary the daemon does not swap to, as its proof
    /// failed, or that none is, as [`Self::swapped`] last found it. A
    /// refused one is linked back to the keg the daemon runs,
    /// so every `factorium` on PATH runs what reads the store.
    async fn note_refusal(&self) -> crate::Answer<()> {
        let (mut swap, me) = {
            let mut m = self.memory.lock().unwrap();
            let Some(swap) = m.swap.refusal.take() else { return Ok(()) };
            (swap, m.swap.running.as_ref().map(|(me, _)| me.clone()))
        };
        let runs = me.as_deref().map(version_of).unwrap_or_default();
        let keg = me.filter(|me| !self.is_kept(me)).and_then(|me| keg_of(&me).map(Path::to_path_buf));
        if let (Some(r), Some(keg)) = (swap.refused.as_mut(), keg) {
            let host = self.host.clone();
            let back = tokio::task::spawn_blocking(move || host.brew().link_back(&keg)).await;
            match back.unwrap_or_else(|e| Err(format!("linking back panicked: {e}"))) {
                Ok(()) => r.back = Some(runs.clone()),
                Err(e) => r.why = format!("{}\nputting factorium {runs} back on PATH failed: {e}", r.why),
            }
        }
        self.submit::<NoteSwap>(swap).await
    }

    /// Removes the kegs of versions before `keg`, once the link names it: kept by the install
    /// that brought it, to link back to, no longer needed ([`factorium_host::Brew::prune`]).
    async fn prune(&self, keg: Option<PathBuf>) {
        let host = self.host.clone();
        let pruned = tokio::task::spawn_blocking(move || keg.map_or(Ok(()), |k| host.brew().prune(&k))).await;
        if let Ok(Err(e)) = pruned {
            eprintln!("removing the kegs before: {e}");
        }
    }

    /// The kept binary to exec in place of this one, once its ticks all failed.
    pub fn fallback(&self) -> Option<PathBuf> {
        self.memory.lock().unwrap().swap.fallback.clone()
    }

    /// A tick's outcome, for the binary that ran it (one Homebrew installed,
    /// or kept). Its first good tick keeps it to go back to, and records the
    /// rollback that brought it here, or ends the last one. Its failing ticks
    /// before any went well, `tick_failures_max` of them, go back to the kept
    /// binary: read from no database, which this binary may not read.
    pub(crate) async fn proving(&self, error: Option<&str>) {
        let ((me, link), failed) = {
            let mut m = self.memory.lock().unwrap();
            let Some(running) = m.swap.running.clone() else { return };
            if m.swap.proven {
                return;
            }
            m.swap.proven = error.is_none();
            m.swap.failed += u64::from(!m.swap.proven);
            (running, m.swap.failed)
        };
        let Some(error) = error else {
            let _ = self.keep(&me).inspect_err(|e| eprintln!("keep {}: {e}", me.display()));
            if !self.is_kept(&me) {
                self.prune(keg_of(&me).map(Path::to_path_buf)).await;
            }
            // The kept binary runs only as a rollback execs it, handed the rollback to record.
            let rolled_back = self.is_kept(&me).then(|| self.handoff().map(|h| h.rolled_back)).flatten();
            let back = rolled_back.is_some();
            let recorded = self.submit::<NoteRollback>(rolled_back).await;
            if recorded.inspect_err(|e| eprintln!("rollback: {e}")).is_ok() && back {
                let _ = std::fs::remove_file(self.data().rollback());
            }
            return;
        };
        let max = self.settings().await.unwrap_or_else(|_| Settings::default()).get(Setting::TickFailuresMax);
        let Some(kept) = self.kept_binary().filter(|k| failed >= max && version_of(k) != version_of(&me)) else {
            return;
        };
        let rolled_back = RolledBack { from: version_of(&me), to: version_of(&kept), error: error.into() };
        let handoff = Handoff { rolled_back, refused: me, link };
        let wrote = std::fs::write(self.data().rollback(), serde_json::to_vec(&handoff).unwrap_or_default());
        if wrote.inspect_err(|e| eprintln!("rollback: {e}")).is_ok() {
            self.memory.lock().unwrap().swap.fallback = Some(kept);
        }
    }

    /// Keeps a copy of `me` to go back to, in place of the one kept before.
    fn keep(&self, me: &Path) -> std::io::Result<()> {
        let dir = self.data().binary();
        let to = dir.join(version_of(me)).join("bin").join(me.file_name().unwrap_or_default());
        if to.exists() {
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
        let part = to.with_extension("part");
        std::fs::copy(me, &part)?;
        std::fs::rename(part, to)
    }

    /// The kept binary, if one is.
    fn kept_binary(&self) -> Option<PathBuf> {
        let version = std::fs::read_dir(self.data().binary()).ok()?.flatten().next()?.path().join("bin");
        let binary = std::fs::read_dir(version).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_none());
        binary.and_then(|b| b.canonicalize().ok())
    }

    fn is_kept(&self, me: &Path) -> bool {
        self.data().binary().canonicalize().is_ok_and(|d| me.starts_with(d))
    }

    fn handoff(&self) -> Option<Handoff> {
        serde_json::from_slice(&std::fs::read(self.data().rollback()).ok()?).ok()
    }

    /// Whether the binary `bin` opens this host's database, proven once per
    /// binary (as [`crate::App::swapped`] asks), off the runtime's threads:
    /// borrowing nothing of the app, so it may run beside the ticks.
    pub(crate) fn proves(&self, bin: &Path) -> impl Future<Output = Result<(), String>> + Send + 'static + use<> {
        let (prove, bin) = (self.prover(), bin.to_path_buf());
        async move {
            let proven = tokio::task::spawn_blocking(move || prove(&bin));
            proven.await.unwrap_or_else(|e| Err(format!("proving panicked: {e}")))
        }
    }

    /// [`App::proves`], as a call that blocks: borrowing nothing of the app, for a thread beside
    /// the ticks.
    pub(crate) fn prover(&self) -> impl Fn(&Path) -> Result<(), String> + Send + 'static + use<> {
        let (proofs, db, dir) = (self.proofs.clone(), self.db.clone(), self.data().proofs());
        move |bin| {
            let bin = bin.canonicalize().map_err(|e| format!("cannot find {}: {e}", bin.display()))?;
            proofs.prove(&db, &bin, &dir)
        }
    }

    /// The tick's upgrade from the tap (factorium#269): one that ended is recorded, and
    /// answers what it did; else one due is started beside the ticks.
    pub(crate) async fn upgrade_from_tap(
        &self,
        checkouts: &[Checkout],
        settings: &Settings,
    ) -> crate::Answer<Option<Value>> {
        if let Some(Upgrading(ended)) = self.beside_collect::<Upgrading>(|_| true).pop() {
            let said = ended.result().await.unwrap_or_else(|e| Err(format!("brew panicked: {e}")));
            let failed = said.err();
            self.submit::<NoteUpgrade>(failed.clone()).await?;
            return Ok(Some(json!({ "upgraded": failed.is_none(), "failed": failed })));
        }
        if self.beside_any::<Upgrading>(|_| true) || self.draining() {
            return Ok(None);
        }
        let last = self.state::<daemon::Daemons>(daemon::daemon_id()).await?.upgrade;
        let stale = last.as_ref().is_some_and(|u| u.failed.is_some());
        let Some((formula, link)) = self.own_formula() else {
            return self.clear_upgrade_failure(stale).await;
        };
        let gone = !link.exists();
        let waiting = self.moves_run() || last.is_some_and(|u| self.now() - u.at < settings.ms(Time::UpgradeEvery));
        if !gone && !stale && waiting {
            return Ok(None);
        }
        let own_due = gone || !self.cuts(checkouts, &formula);
        let backend = settings.backend();
        let backend_due =
            !gone && backend != formula && !self.cuts(checkouts, backend) && self.host.brew().installed(backend);
        if !own_due && !backend_due {
            return self.clear_upgrade_failure(stale).await;
        }
        if !gone && waiting {
            return Ok(None);
        }
        let mut due = Vec::new();
        if own_due {
            due.push(formula.clone());
        }
        if backend_due {
            due.push(backend.to_string());
        }
        let host = self.host.clone();
        let (f, missing) = (formula, link.to_string_lossy().into_owned());
        let shown = missing.clone();
        let formulae = due.clone();
        let upgrade = move || {
            let names: Vec<&str> = formulae.iter().map(String::as_str).collect();
            let said = host.brew().upgrade_newest(&names);
            said.map_err(|e| if gone { format!("{shown} was gone, and installing {f} again failed: {e}") } else { e })
        };
        self.beside_add(Work::Upgrade(Upgrading(Task::blocking(upgrade))));
        let mut out = json!({ "upgrading": due[0] });
        if let Some(extra) = due.get(1) {
            out["backend"] = json!(extra);
        }
        if gone {
            out["missing"] = json!(missing);
        }
        Ok(Some(out))
    }

    async fn clear_upgrade_failure(&self, stale: bool) -> crate::Answer<Option<Value>> {
        if stale {
            self.submit::<NoteUpgrade>(None::<String>).await?;
        }
        Ok(None)
    }

    fn own_formula(&self) -> Option<(String, PathBuf)> {
        let link = self.memory.lock().unwrap().swap.running.clone()?.1;
        let name = version_of(&link);
        (!name.is_empty()).then_some((name, link))
    }

    fn cuts(&self, checkouts: &[Checkout], formula: &str) -> bool {
        checkouts.iter().any(|c| {
            let git = self.host.git(&c.path);
            let declared = git.sha(&c.fetched_base()).ok().and_then(|tip| crate::declared_at(&git, &tip).ok());
            let cut = declared.and_then(|d| d.cut).and_then(|cut| cut.formula);
            cut.is_some_and(|f| f.rsplit('/').next() == Some(formula))
        })
    }
}
