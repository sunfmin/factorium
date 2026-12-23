//! The heavy-command queue as the app uses it, and the one way to run a
//! heavy command: queue it, wait for its turn (the CLI), ask once (the
//! daemon, which asks again next tick) or ask and run beside the daemon's
//! ticks (idle work, and a line's promotion gate and cut), run its steps noting each one's session, end
//! it if it holds others up past the hold bound, and take it off the queue.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use factorium_domain::heavy::{
    Ask, Asker, Begin, End, EndHeavy, Ends, Enqueue, EnqueueHeavy, Entry, Heavy, HeavyEvent, HostLoad, LineJob, Loads,
    NoteRules, NoteRun, Outcome, Queue, Reading, Rules, Runs, StartHeavy, Used, Window, cost, queue_id, short,
};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::worker::{Status, Workers};
use factorium_domain::{memguard, tracker, watch::Found};
use factorium_host::{PLACE, Priority, Ran, Scratch, TMPDIR, TerminalRun, run};
use factum::Uuid;
use serde::{Deserialize, Serialize};

use crate::beside::{Task, Work};
use crate::tmp::{Measure, Measured};
use crate::{Answer, App, Refusal};

/// How often a waiting command asks for its turn, and a running one whether
/// it holds others up past the bound.
/// On the app's clock: a scenario moves it.
const POLL: u64 = 500;

/// How long a tick waits for the first session of the run it started: mostly some 10 ms, but a
/// measured run reads the shared temporary directory first ([`Measure::start`]), which held
/// ticks for up to 979 s on 2026-12-14. Real time, as that read is.
const FIRST_SESSION: Duration = Duration::from_secs(1);

/// A heavy command: its steps run in `dir` one after another, each under `limit`, until one fails.
/// Idle work's `limit` is the whole run's, on the app's clock. Its kind's constructor picks
/// its priority (docs/adr/0010-admission-and-the-heavy-queue.md), limit and env.
pub(crate) struct Job<'a> {
    what: String,
    /// The command its cost is learned as: the same in the same checkout.
    costs_as: String,
    asker: Asker,
    dir: &'a Path,
    steps: &'a [String],
    env: Vec<(String, String)>,
    limit: Duration,
    /// `limit` is the whole run's, on the app's awake clock: idle work's, and a cut's wait.
    whole: bool,
    priority: Priority,
    /// The resources it asks for, all at once (none: the host).
    resources: Vec<String>,
    /// Run by hand: short, it passes the line ([`Queue::passes`]).
    by_hand: bool,
    /// The directory its run is kept in, to outlive a swap ([`App::rejoin`]).
    kept: Option<PathBuf>,
}

/// How a command run by hand runs: at background priority, and the
/// resources it asks for, all at once (none: the host, as every heavy
/// command before resources).
#[derive(Clone, Debug, Default)]
pub struct Exclusive {
    pub background: bool,
    pub resources: Vec<String>,
}

impl<'a> Job<'a> {
    /// A gate's `steps` in `dir` for `asker` (a line move, a landing or a worker's gate), labelled
    /// `what`, each within `limit` s from its start, holding `resources` (none: the host): what a
    /// gate compares, at normal priority.
    pub(crate) fn gate(
        asker: Asker,
        what: String,
        dir: &'a Path,
        steps: &'a [String],
        limit: u64,
        resources: Vec<String>,
    ) -> Self {
        Job { resources, ..Job::new(asker, what, dir, steps, Duration::from_secs(limit), Priority::Normal) }
    }
    /// The cut of `checkout`, due by `bound_at`: its `steps` of `version` in its clone `dir`, each
    /// within `limit` s, in the background.
    pub(crate) fn cut(
        checkout: &str,
        bound_at: Option<i64>,
        dir: &'a Path,
        steps: &'a [String],
        version: &str,
        limit: u64,
    ) -> Self {
        let env = vec![("FACTORIUM_VERSION".to_string(), version.to_string())];
        let asker = Asker::Line { checkout: checkout.into(), job: LineJob::Cut, bound_at };
        let what = LineJob::Cut.label(checkout);
        Job { env, ..Job::new(asker, what, dir, steps, Duration::from_secs(limit), Priority::Background) }
    }
    /// The wait of a cut for its release, its job otherwise `cut`'s: off the queue
    /// ([`App::start_steps`]), its limit on the app's clock; `kept` in that directory, the daemon's.
    pub(crate) fn release(cut: Self, kept: Option<PathBuf>) -> Self {
        Job { whole: true, kept, ..cut }
    }
    /// A command run by hand for `asker` (`worker exclusive`, `heavy run`), its cost learned as
    /// `costs_as`, within four hold bounds of `hold_ms`, a minute at least: at a gate's priority,
    /// or `background` for work whose time no gate compares.
    pub(crate) fn exclusive(asker: Asker, steps: &'a [String], dir: &'a Path, hold_ms: i64, how: Exclusive) -> Self {
        let limit = 4 * Duration::from_millis(hold_ms.max(60_000) as u64);
        let priority = if how.background { Priority::Background } else { Priority::Normal };
        let job = Job::new(asker, steps[0].clone(), dir, steps, limit, priority);
        Job { resources: how.resources, by_hand: true, ..job }
    }
    /// `worker`'s hold of `resources` across commands, for `hold_for` ms, starting inside `window`:
    /// it runs no step.
    pub(crate) fn hold(
        worker: Uuid,
        resources: Vec<String>,
        hold_for: i64,
        window: Option<Window>,
        dir: &'a Path,
    ) -> Self {
        let what = format!("hold of {}", resources.join(" and "));
        let asker = Asker::Hold { worker, hold_for, window };
        Job { resources, ..Job::new(asker, what, dir, &[], Duration::ZERO, Priority::Normal) }
    }
    /// `checkout`'s idle work: its `steps` in its clone `dir`, all within `limit` s on the app's
    /// clock, holding `resources` (none: the host), in the background.
    pub(crate) fn idle(checkout: &str, dir: &'a Path, steps: &'a [String], limit: u64, resources: Vec<String>) -> Self {
        let (asker, what) = (Asker::Idle { checkout: checkout.into() }, factorium_domain::idle::job(checkout));
        Job {
            whole: true,
            resources,
            ..Job::new(asker, what, dir, steps, Duration::from_secs(limit), Priority::Background)
        }
    }
    /// The job, its cost learned as the command `costs_as`.
    pub(crate) fn costs_as(self, costs_as: String) -> Self {
        Job { costs_as, ..self }
    }
    fn new(
        asker: Asker,
        what: String,
        dir: &'a Path,
        steps: &'a [String],
        limit: Duration,
        priority: Priority,
    ) -> Self {
        let (env, resources, whole, by_hand, kept) = (Vec::new(), Vec::new(), false, false, None);
        Job { costs_as: what.clone(), what, asker, dir, steps, env, limit, whole, priority, resources, by_hand, kept }
    }
}

/// How a job takes its turn.
pub(crate) enum Turn {
    /// Waits for it: a CLI command.
    Wait,
    /// Asks once and, let start, runs beside the daemon's ticks ([`App::beside`]), returning the
    /// running turn to its owner. With
    /// a `key`, it keeps its place under it until a tick's [`App::asking_once`] does not ask
    /// again: a line's move, overdue idle work. Without one, refused, it leaves the queue: idle work
    /// of an idle host. One that
    /// `yields` gives way.
    Beside { key: Option<String>, yields: bool },
}

/// What a turn answers: the job's steps ran, as a waited turn always answers; or, beside the
/// ticks, not its turn yet, or started, its end read by a later tick's [`App::beside`].
pub(crate) enum Took<T> {
    Ran(T),
    Waits,
    Beside(Box<Running>),
}

impl<T> Took<T> {
    /// What a waited turn ran.
    pub(crate) fn waited(self) -> T {
        match self {
            Took::Ran(t) => t,
            Took::Waits | Took::Beside(_) => panic!("a waited turn runs"),
        }
    }
}

/// What a run beside the ticks is for, opaque to the queue: its own module's, what is left to do
/// once its steps end, read back as its type by [`App::beside`].
pub(crate) trait OnEnded: std::any::Any + Send {
    /// The work dir it runs in.
    fn dir(&self) -> &Path;
    /// A landing holds a restart until collected. Idle work gives way.
    fn landing(&self) -> Option<(&str, u64)> {
        None
    }
}

/// A job's steps as they ran, up to the first that failed, the host's readings at its start
/// and its end, and when it started, on the app's clock.
#[derive(Clone, Default)]
pub(crate) struct Done {
    pub rans: Vec<Ran>,
    pub load: Loads,
    pub started_at: Option<i64>,
}

/// A run beside the ticks and what it is for, kept as one.
pub(crate) struct Beside(pub(crate) Running, pub(crate) Box<dyn OnEnded>);

impl Beside {
    /// What it is for, if it is an `F`.
    pub(crate) fn of<F: OnEnded>(&self) -> Option<&F> {
        (&*self.1 as &dyn std::any::Any).downcast_ref()
    }
}

/// A job's steps running on a thread of their own, as entry `id`: beside
/// the ticks; ended once it must, `why`.
pub(crate) struct Running {
    id: Uuid,
    yields: bool,
    hold_ms: i64,
    why: Option<Ends>,
    pub(crate) steps: StepsRun,
}

/// A job's steps on a thread of their own, within `deadline` on the app's awake clock, ended once `stop`.
/// By itself, a job off the queue, a cut's wait for its release: it uses nothing of the host and
/// holds no one up, so no hold bound ends it.
pub(crate) struct StepsRun {
    deadline: Option<i64>,
    stop: Arc<AtomicBool>,
    sessions: tokio::sync::mpsc::UnboundedReceiver<u32>,
    pub(crate) run: Task<(Vec<Ran>, Option<Measured>)>,
    kept: Option<PathBuf>,
}

impl StepsRun {
    /// Whether it runs on through a swap, for the next daemon to [`App::rejoin`]: kept, and begun.
    pub(crate) fn outlives(&self) -> bool {
        self.kept.as_deref().is_some_and(|k| KeptRun::of(k).is_some())
    }
}

/// A run kept in a directory, as the binary this process may exec finds it: the process that
/// started it, its session and when that began, since when it runs (ms), and its `TMPDIR`.
#[derive(Serialize, Deserialize)]
struct KeptRun {
    pid: u32,
    session: u32,
    began: Option<i64>,
    since: i64,
    tmp: PathBuf,
}

impl KeptRun {
    /// Its file in its directory, there once it began.
    const FILE: &str = "run.json";

    fn of(kept: &Path) -> Option<KeptRun> {
        serde_json::from_slice(&std::fs::read(kept.join(Self::FILE)).ok()?).ok()
    }

    /// Written whole, or not at all: the run then holds a swap, as none could find it.
    fn write(&self, kept: &Path) {
        let part = kept.join("run.part");
        let wrote = std::fs::write(&part, serde_json::to_vec(self).unwrap_or_default());
        if let Err(e) = wrote.and_then(|()| std::fs::rename(&part, kept.join(Self::FILE))) {
            eprintln!("keep the run in {}: {e}", kept.display());
        }
    }
}

/// The backend session group for a job that runs through `<backend> terminal run`
/// (ADR 0070). Line and idle jobs use their checkout's group. The owner's
/// heavy runs share the host group. Workers run commands locally.
fn terminal_group(asker: &Asker) -> Option<String> {
    match asker {
        Asker::Line { checkout, .. } | Asker::Landing { checkout, .. } | Asker::Idle { checkout } => {
            Some(format!("factorium:{checkout}"))
        }
        Asker::Program => Some("factorium".into()),
        Asker::Worker { .. } | Asker::Hold { .. } => None,
    }
}

/// How `rans`, a run's steps up to the first that failed, ran; none: no step
/// ran (a hold).
fn outcome(rans: &[Ran]) -> Option<Outcome> {
    let last = rans.last()?;
    Some(if last.timed_out {
        Outcome::TimedOut
    } else if rans.iter().all(|r| r.ok) {
        Outcome::Green
    } else {
        Outcome::Red
    })
}

/// What `rans`, a run's steps, took; none: no step ran, or one was not measured.
fn used(rans: &[Ran]) -> Option<Used> {
    let cpu_ms = rans.iter().map(|r| r.cpu_ms).sum::<Option<u64>>()?;
    (!rans.is_empty()).then(|| Used { cpu_ms, took_ms: rans.iter().map(|r| r.took_ms).sum() })
}

impl App {
    /// Runs the owner's command through the queue, holding the resources it names all at once.
    pub async fn heavy_run_as(&self, dir: &Path, cmd: &str, how: Exclusive) -> Answer {
        self.exclusive(Asker::Program, dir, cmd, how).await
    }

    /// The queue's depth: how many entries run and how many wait, each entry, oldest first, and
    /// the places kept for entries that left unstarted.
    pub async fn heavy_depth(&self) -> Answer {
        let (q, s) = (self.state::<Heavy>(queue_id()).await?, self.settings().await?);
        let resources = q.resources(self.now(), s.order(), &s.resources);
        let (running, waiting) = (q.running().count(), q.waiting().count());
        Ok(serde_json::json!({
            "running": running, "waiting": waiting, "entries": q.entries, "kept": q.left, "resources": resources
        }))
    }

    /// Runs `cmd` in `dir` by hand for `asker` (a worker's command, or a program's), waiting for
    /// its turn, all its resources at once: within four hold bounds, at a gate's priority or
    /// `background`'s. Answers how it ran. A resource the host's settings do not declare is refused.
    pub(crate) async fn exclusive(&self, asker: Asker, dir: &Path, cmd: &str, how: Exclusive) -> Answer {
        let settings = self.settings().await?;
        settings.slots(&how.resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        let (hold_ms, steps) = (settings.ms(Time::HoldBound), [cmd.to_string()]);
        // The same command costs alike in every worktree of a checkout; asked by no worker, in its directory.
        let place = match asker.worker() {
            Some(w) => self.state::<Workers>(w).await?.started.map(|s| s.checkout),
            None => None,
        };
        let costs_as = format!("{cmd} in {}", place.unwrap_or_else(|| dir.display().to_string()));
        let job = Job::exclusive(asker, &steps, dir, hold_ms, how).costs_as(costs_as);
        let Done { mut rans, load, .. } = self.heavy(job, Turn::Wait, &settings).await?.waited();
        let ran = rans.pop().expect("one step");
        Ok(
            serde_json::json!({ "ok": ran.ok, "code": ran.code, "took_ms": ran.took_ms, "tail": ran.tail, "load": load }),
        )
    }

    /// `worker hold`: waits until `worker` holds `resources`, all at once, for `hold_for` ms by
    /// its declaration, starting only inside the daily window `between` names (the minutes of
    /// the host's local day it opens and closes at), and answers the hold. It stays held after
    /// this answers, until `worker release` or its worker ends. Refused: a resource not
    /// declared, or `host`.
    pub async fn worker_hold(
        &self,
        worker: Uuid,
        resources: &[String],
        hold_for: i64,
        between: Option<(u32, u32)>,
    ) -> Answer {
        if resources.iter().any(|r| r == factorium_domain::heavy::HOST) {
            let why = "`host` is held by a heavy command alone (`worker exclusive`): hold a named resource";
            return Err(Refusal::new("host_hold", why));
        }
        let settings = self.settings().await?;
        settings.slots(resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        let dir = std::env::temp_dir();
        let offset = self.host.offset_min(self.now());
        let window = between.map(|(from, to)| Window { from, to, offset });
        let job = Job::hold(worker, resources.to_vec(), hold_for, window, &dir);
        self.heavy(job, Turn::Wait, &settings).await?;
        let q = self.state::<Heavy>(queue_id()).await?;
        let mine =
            q.running().find(|e| e.is_hold() && e.ask.asker.worker() == Some(worker) && e.ask.resources == resources);
        let held = mine.map(factorium_domain::heavy::Holding::from);
        Ok(serde_json::json!({ "resources": resources, "held": held }))
    }

    /// `worker release`: gives back `worker`'s holds of `name`; refused if it holds none. One
    /// its own commands still run inside is releasing: it ends when the last of them ends, and
    /// the answer's `waits_for` names them.
    pub async fn worker_release(&self, worker: Uuid, name: &str) -> Answer {
        let q = self.state::<Heavy>(queue_id()).await?;
        let mine: Vec<_> =
            q.running().filter(|e| e.is_hold() && e.ask.asker.worker() == Some(worker) && e.asks_for(name)).collect();
        if mine.is_empty() {
            return Err(Refusal::new("not_held", format!("you hold no {name}")));
        }
        for e in &mine {
            self.end_heavy(End { id: e.ask.id, ..End::default() }).await?;
        }
        let released: Vec<_> = mine.iter().map(|e| e.ask.id).collect();
        let waits_for: Vec<_> =
            mine.iter().flat_map(|h| q.inside(h)).map(factorium_domain::heavy::Holding::from).collect();
        Ok(serde_json::json!({ "released": name, "entries": released, "waits_for": waits_for }))
    }

    /// Runs `job` when its turn comes: how each step ran, up to the first that failed. A
    /// [`Turn::Beside`] hands the run to its caller for a later tick to collect.
    pub(crate) async fn heavy(&self, job: Job<'_>, turn: Turn, settings: &Settings) -> Answer<Took<Done>> {
        // A waiter's own binary, noted before it waits: refused as stale, it finds what to exec (factorium#193).
        let _ = matches!(turn, Turn::Wait).then(|| self.exe());
        // `queued`: its entry was queued before this ask, so one the queue
        // no longer holds was unqueued.
        let (id, mut queued) = match &turn {
            Turn::Beside { key: None, .. } => (Uuid::now_v7(), false),
            // A waiter that execs the installed binary keeps its place.
            Turn::Wait => match std::env::var(PLACE).ok().and_then(|p| p.parse().ok()) {
                Some(place) => (place, true),
                None => (Uuid::now_v7(), false),
            },
            Turn::Beside { key: Some(key), .. } => {
                let id = factorium_domain::id(&format!("heavy:{key}"));
                self.memory.lock().unwrap().asked.insert(id);
                (id, false)
            }
        };
        loop {
            let took = match self.take_turn(id, &job, std::mem::replace(&mut queued, true)).await {
                Err(r) if r.code == "stale" => match &turn {
                    Turn::Wait => {
                        let r = self.as_installed(id, r);
                        self.end_heavy(End { id, keeps: true, ..End::default() }).await?;
                        return Err(r);
                    }
                    // The daemon execs the installed binary after this tick.
                    Turn::Beside { .. } => false,
                },
                took => took?,
            };
            match (took, &turn) {
                (true, _) => break,
                (false, Turn::Wait) => self.clock.sleep(POLL).await,
                (false, Turn::Beside { key: Some(_), .. }) => {
                    self.memory.lock().unwrap().queued.insert(id);
                    return Ok(Took::Waits);
                }
                (false, Turn::Beside { key: None, .. }) => {
                    return self.end_heavy(End { id, ..End::default() }).await.map(|_| Took::Waits);
                }
            }
        }
        if let Turn::Beside { yields, .. } = turn {
            let mut run = self.run_steps(id, &job, yields, settings);
            // Started, it is the tick's [`App::beside`]'s: no tick's asks end it.
            self.memory.lock().unwrap().queued.remove(&id);
            // Its first session noted before this answers: an unqueue from then on ends it. One
            // that starts later than [`FIRST_SESSION`] is noted by a later tick's [`App::look_at`].
            if let Ok(Some(session)) = tokio::time::timeout(FIRST_SESSION, run.steps.sessions.recv()).await {
                self.note_run(id, session).await?;
            }
            return Ok(Took::Beside(Box::new(run)));
        }
        if job.asker.hold_for().is_some() {
            // Granted: it is held until released, or its worker ends.
            return Ok(Took::Ran(Done::default()));
        }
        let (ran, measured) = self.run_held(id, &job, settings).await.unwrap_or_else(|e| (Err(e), None));
        self.memory.lock().unwrap().queued.remove(&id);
        self.ended(id, ran, measured).await.map(Took::Ran)
    }

    /// One tick's asks of the queue: `asks` asks with a keyed [`Turn::Beside`], and
    /// then the daemon's waiting jobs it did not ask for again leave the
    /// queue, as what they were for is no longer due. A failed `asks` keeps
    /// its asks for the next tick's scope.
    pub(crate) async fn asking_once<T>(&self, asks: impl Future<Output = Answer<T>>) -> Answer<T> {
        let done = asks.await?;
        let gone: Vec<Uuid> = {
            let mut m = self.memory.lock().unwrap();
            let asked = std::mem::take(&mut m.asked);
            let gone = m.queued.difference(&asked).copied().collect();
            m.queued.retain(|id| asked.contains(id));
            gone
        };
        for id in gone {
            self.end_heavy(End { id, ..End::default() }).await?;
        }
        Ok(done)
    }

    /// The entries waiting in the queue whose asker `keeps` picks, kept as asked this tick: those
    /// of what this tick does not judge, a checkout's line while it fetches, its stack while a
    /// merge or a push of it runs. Ended there and asked fresh the next tick, each would go to the
    /// back of the queue: two checkouts' overdue moves each stood behind the other's, older and
    /// unasked that tick, and nothing started for 25 min on 2026-12-13. The next tick that judges
    /// them asks for them again, or ends them.
    pub(crate) async fn still_asked(&self, keeps: impl Fn(&Asker) -> bool) -> Answer<()> {
        let q = self.state::<Heavy>(queue_id()).await?;
        let ids: Vec<Uuid> = q.waiting().filter(|e| keeps(&e.ask.asker)).map(|e| e.ask.id).collect();
        self.memory.lock().unwrap().asked.extend(ids);
        Ok(())
    }

    /// `checkout`'s line job `job` waiting in the queue for another process, its waiter alive:
    /// who asks, and its pid. Between ticks the daemon's waiting move holds no lock, only its entry
    /// and its work dir, which a cut by hand once made a branch beside and failed on. This
    /// process's own entries are its to ask again, the place a waiter that execed the installed
    /// binary keeps among them.
    pub(crate) async fn waits_elsewhere(&self, checkout: &str, job: LineJob) -> Answer<Option<String>> {
        let q = self.state::<Heavy>(queue_id()).await?;
        let mut ours = self.memory.lock().unwrap().queued.clone();
        ours.extend(std::env::var(PLACE).ok().and_then(|p| p.parse::<Uuid>().ok()));
        let theirs = q.waiting().find(|e| {
            e.ask.asker.line() == Some((checkout, job)) && !ours.contains(&e.ask.id) && self.host.alive(e.ask.pid)
        });
        Ok(theirs.map(|e| format!("{}, pid {}", e.ask.asker.shown(), e.ask.pid)))
    }

    /// The daemon starts, or execs a new binary as the same pid: this pid's
    /// waiting entries were queued by the process it replaces, whose memory
    /// went with it. Taken as its own, the first tick's
    /// [`App::asking_once`] ends those it no longer asks for.
    pub(crate) async fn adopt_queued(&self) -> Answer<()> {
        let pid = std::process::id();
        let q = self.state::<Heavy>(queue_id()).await?;
        let mine = q.entries.iter().filter(|e| e.ask.pid == pid && e.started_at.is_none()).map(|e| e.ask.id);
        self.memory.lock().unwrap().queued.extend(mine);
        Ok(())
    }

    /// A waiter whose rules the queue no longer takes (refused as `stale`)
    /// execs the binary Homebrew links now, as the same pid, keeping its
    /// entry `id`; answers why not if it cannot.
    fn as_installed(&self, id: Uuid, stale: Refusal) -> Refusal {
        let _ = self.linked();
        let Some(link) = self.swapped(true) else { return stale };
        let e = crate::host::procs::exec(&link, std::env::args_os().skip(1), (PLACE, &id.to_string()));
        Refusal::new("stale", format!("{}; and exec {}: {e}", stale.message, link.display()))
    }

    /// The jobs beside the ticks for an `F` that `pick` picks, once each ended, off the queue: what
    /// each is for, and how its steps ran or why it was ended before. Those that run on are kept.
    /// `busy`: one that yields gives way.
    pub(crate) async fn beside<F: OnEnded>(
        &self,
        pick: impl Fn(&F) -> bool,
        busy: bool,
    ) -> Answer<Vec<(F, Result<Done, Ends>)>> {
        let picked = self.beside_take::<Beside>(|b| b.of::<F>().is_some_and(&pick));
        let (mut ended, mut picked) = (Vec::new(), picked.into_iter());
        while let Some(mut b) = picked.next() {
            let ready = self.ready(&mut b.0, busy).await;
            if !matches!(ready, Ok(true)) {
                self.beside_add(Work::Heavy(b));
                if let Err(e) = ready {
                    picked.for_each(|b| self.beside_add(Work::Heavy(b)));
                    return Err(e);
                }
                continue;
            }
            let Beside(run, of) = b;
            let any: Box<dyn std::any::Any + Send> = of;
            match self.collect_turn(run).await {
                Ok(done) => ended.push((*any.downcast::<F>().expect("picked by type"), done)),
                Err(e) => {
                    picked.for_each(|b| self.beside_add(Work::Heavy(b)));
                    return Err(e);
                }
            }
        }
        Ok(ended)
    }

    /// Whether a job beside the ticks for an `F` that `pick` picks is kept, ended or not.
    pub(crate) fn beside_runs<F: OnEnded>(&self, pick: impl Fn(&F) -> bool) -> bool {
        self.beside_any::<Beside>(|b| b.of::<F>().is_some_and(&pick))
    }

    /// A tick checks even a turn that still runs, to note sessions and end it when unqueued.
    pub(crate) async fn ready(&self, r: &mut Running, busy: bool) -> Answer<bool> {
        self.look_at(r, busy).await?;
        Ok(r.why.is_some() || r.steps.run.is_ended())
    }

    /// Takes a completed or interrupted turn off the queue.
    pub(crate) async fn collect_turn(&self, r: Running) -> Answer<Result<Done, Ends>> {
        let (id, why) = (r.id, r.why);
        let (rans, measured) = self.ran(r).await;
        let done = self.ended(id, rans, measured).await?;
        Ok(match why {
            Some(w @ (Ends::Unqueued | Ends::Halted)) => Err(w),
            Some(w @ Ends::GaveWay) if done.rans.iter().any(|r| !r.ok) => Err(w),
            _ => Ok(done),
        })
    }

    pub(crate) async fn stop_turn(&self, mut r: Running) {
        let _ = self.look_at(&mut r, true).await;
        r.steps.stop.store(true, Ordering::Relaxed);
        let _ = self.collect_turn(r).await;
    }

    /// Before shutdown or exec, stop every heavy turn, including those owned by flights; not a
    /// cut's wait that outlives an exec ([`App::stop_releases`]).
    pub(crate) async fn stop_turns(&self) {
        for Beside(run, _) in self.beside_take::<Beside>(|_| true) {
            self.stop_turn(run).await;
        }
        self.stop_flights(|f| !f.outlives()).await;
    }

    /// Takes the jobs beside the ticks for an `F` that `pick` picks off the queue, as an unqueue
    /// does: the next tick's [`App::beside`] ends each, every process it started with it.
    pub(crate) async fn unqueue_beside<F: OnEnded>(&self, pick: impl Fn(&F) -> bool) -> Answer<()> {
        for id in self.beside_find::<Beside, _>(|b| b.of::<F>().is_some_and(&pick).then_some(b.0.id)) {
            self.end_heavy(End { id, ..End::default() }).await?;
        }
        Ok(())
    }

    /// Gives back each named resource whose holder is gone: a command's
    /// whose waiter died, as `alive` says of its pid, or a hold's whose
    /// worker ended. On record, a finding for doctor.
    pub(crate) async fn give_back(&self, q: &Queue, alive: impl Fn(u32) -> bool) -> Answer<()> {
        for (id, why) in self.gone_holders(q, alive).await? {
            if let Some(e) = q.running().find(|e| e.ask.id == id) {
                self.end_gone(e, why, false).await?;
            }
        }
        Ok(())
    }

    /// Takes `e`, whose holder is gone as `why` says, off the queue, its place kept if it `keeps`
    /// and never started. What a started command still runs is ended first: what it holds is free
    /// only once nothing it started runs.
    async fn end_gone(&self, e: &Entry, why: &str, keeps: bool) -> Answer<()> {
        let mut gone = e.started_at.is_some().then(|| why.to_string());
        if let Some(session) = e.session {
            let began = e.session_began;
            let end = tokio::task::spawn_blocking(move || factorium_host::end_left(session, began));
            end.await.map_err(|e| Refusal::new("internal", e.to_string()))?;
            gone = Some(format!("{why}; its command, if it still ran, was ended with every process it started"));
        }
        self.end_heavy(End { id: e.ask.id, keeps, gone, ..End::default() }).await.map(drop)
    }

    /// Each running entry of `q` holding a named resource whose holder is gone, and why: a
    /// command's waiter died, as `alive` says of its pid (a hold's answered long since), or its
    /// worker ended.
    pub(crate) async fn gone_holders(
        &self,
        q: &Queue,
        alive: impl Fn(u32) -> bool,
    ) -> Answer<Vec<(Uuid, &'static str)>> {
        let mut gone = Vec::new();
        for e in q.running().filter(|e| e.asks().iter().any(|r| *r != factorium_domain::heavy::HOST)) {
            if !e.is_hold() && !alive(e.ask.pid) {
                gone.push((e.ask.id, "its waiter died"));
            } else if let Some(w) = e.ask.asker.worker()
                && self.worker_ended(w).await?
            {
                gone.push((e.ask.id, "its worker ended"));
            }
        }
        Ok(gone)
    }

    /// Those of `workers` that have ended.
    pub(crate) async fn ended_of(&self, workers: impl Iterator<Item = Uuid>) -> Answer<Vec<Uuid>> {
        let mut ended = Vec::new();
        for w in workers {
            if !ended.contains(&w) && self.worker_ended(w).await? {
                ended.push(w);
            }
        }
        Ok(ended)
    }

    /// Whether worker `w` has ended.
    async fn worker_ended(&self, w: Uuid) -> Answer<bool> {
        Ok(self.state::<Workers>(w).await?.status == Status::Ended)
    }

    /// Ends heavy entry `end.id` (an [`EndHeavy`]), a started one with the host's reading now, as
    /// the queue reads it ([`crate::load::Load::queue`]): answers its readings, at its start as the
    /// queue held them and at its end; none for one that never started.
    pub(crate) async fn end_heavy(&self, end: End) -> Answer<Loads> {
        let q = self.state::<Heavy>(queue_id()).await?;
        let started = q.running().find(|e| e.ask.id == end.id).map(|e| e.load);
        let load = started.map(|_| HostLoad::from(&crate::load::Load::queue(&*self.host)));
        self.submit::<EndHeavy>(End { load, ..end }).await?;
        Ok(started.map_or_else(Loads::default, |s| Loads { end_load: load, ..s }))
    }

    /// Ends the started `id`, whose steps ran as `rans` and left `measured`: answers them, with
    /// its readings. Red, its last step's tail names each kill the host's memory guard made as it ran.
    async fn ended(&self, id: Uuid, mut rans: Answer<Vec<Ran>>, measured: Option<Measured>) -> Answer<Done> {
        let outcome = rans.as_deref().ok().and_then(outcome);
        let q = self.state::<Heavy>(queue_id()).await?;
        let started_at = q.running().find(|e| e.ask.id == id).and_then(|e| e.started_at);
        if let (Some(Outcome::Red | Outcome::TimedOut), Some(from), Ok(rans)) = (outcome, started_at, &mut rans)
            && let Some(last) = rans.last_mut()
        {
            let now = self.now();
            let kills = self.host.memguard().kills(from, now, self.host.offset_min(now));
            last.tail.push_str(&factorium_domain::memguard::said(&kills));
        }
        let load =
            self.end_heavy(End { id, outcome, used: rans.as_deref().ok().and_then(used), ..End::default() }).await?;
        self.tmp_after(measured).await?;
        rans.map(|rans| Done { rans, load, started_at })
    }

    /// Records that the rules this app asks under are the queue's: the daemon's, as it starts.
    pub(crate) async fn note_rules(&self) -> Answer<()> {
        self.submit::<NoteRules>(Rules { version: self.rules.clone() }).await
    }

    /// Queues `id` if it is not, and asks once to start it: in the place its
    /// asker's entry for the same command had, if that left unstarted within
    /// the keep bound. Entries of processes that died leave first, what they
    /// ran ended, their places kept for their askers. One `queued` before that
    /// the queue no longer holds was unqueued: refused as `unqueued`, not
    /// queued again.
    async fn take_turn(&self, id: Uuid, job: &Job<'_>, queued: bool) -> Answer<bool> {
        let q = self.state::<Heavy>(queue_id()).await?;
        let pid = std::process::id();
        // A granted hold outlives its waiter: only its release or its worker's end gives it back.
        let dead = |e: &&Entry| {
            e.ask.id != id
                && e.ask.pid != pid
                && !(e.is_hold() && e.started_at.is_some())
                && !self.host.alive(e.ask.pid)
        };
        for e in q.entries.iter().filter(dead) {
            self.end_gone(e, "its waiter died", true).await?;
        }
        if !q.holds(id) && queued {
            return Err(Refusal::new("unqueued", format!("`{}` was unqueued while it waited: it never ran", job.what)));
        }
        let settings = self.settings().await?;
        // Queued, or asked again under these rules (heavy.queue does nothing if it is so
        // queued): a binary that execed in its place keeps its entry.
        let slots = settings.slots(&job.resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        // Its issue's mark as it is now, at every ask: an edit reaches an entry that waits.
        let urgent = match job.asker.of() {
            Some(w) => self.urgent_worker(w).await?,
            None => false,
        };
        // Learned once, as it is queued: an entry keeps the cost, and whether it is short, it came with.
        let used = if q.holds(id) { Vec::new() } else { self.rows(tracker::used_by(&job.costs_as)).await? };
        let (cost, short) = (cost(&used), job.by_hand && short(&used));
        let ask = Ask {
            id,
            what: job.what.clone(),
            pid,
            asker: job.asker.clone(),
            rules: self.rules.clone(),
            resources: job.resources.clone(),
            slots,
            urgent,
            costs_as: Some(job.costs_as.clone()),
            cost,
            short,
        };
        self.submit::<EnqueueHeavy>(Enqueue { ask, keep: settings.ms(Time::HeavyKeep) }).await?;
        let (at, rules) = (self.queue_reading(settings), self.rules.clone());
        // Held, the ask records only a change of the kind of reason it waits for.
        let events = self.decide::<StartHeavy>(Begin { id, at, rules }).await?;
        Ok(events.iter().any(|e| matches!(tracker::decode(e), Ok(HeavyEvent::HeavyStarted { .. }))))
    }

    /// Notes that the started `id`'s step runs in `session`, and when that began.
    async fn note_run(&self, id: Uuid, session: u32) -> Answer<()> {
        let began = factorium_host::procs::began(session);
        self.submit::<NoteRun>(Runs { id, session, began }).await
    }

    /// The host's reading as the queue is asked with it, under `settings`.
    fn queue_reading(&self, settings: Settings) -> Reading {
        // Stamped before the host is read: a start after it is not in it.
        let at = self.now();
        Reading { host: crate::load::Load::queue(&*self.host), at, settings }
    }

    /// Runs the started `id`'s steps, noting the session each runs in, and
    /// ending the one running once it holds others up past the hold bound.
    /// Taken off the queue (an unqueue, which ends that session), it ends
    /// too, refused as `unqueued`; ended still queued, it was held.
    async fn run_held(
        &self,
        id: Uuid,
        job: &Job<'_>,
        settings: &Settings,
    ) -> Answer<(Answer<Vec<Ran>>, Option<Measured>)> {
        let mut r = self.run_steps(id, job, false, settings);
        loop {
            tokio::select! {
                session = r.steps.sessions.recv() => match session {
                    Some(session) => self.note_run(id, session).await?,
                    None => break,
                },
                _ = self.clock.sleep(POLL) => self.look_at(&mut r, false).await?,
            }
        }
        let (rans, measured) = self.ran(r).await;
        let rans = match rans {
            Ok(rans) if !self.state::<Heavy>(queue_id()).await?.holds(id) => {
                let why = format!("`{}` was unqueued: it and every process it started were ended", job.what);
                let tail = rans.last().map_or("", |r| r.tail.as_str());
                Err(Refusal::new("unqueued", format!("{why}\n{tail}")))
            }
            rans => rans,
        };
        Ok((rans, measured))
    }

    /// Starts `job`'s steps as the started entry `id`, one after another until one fails, each
    /// within the job's limit or, idle work's, all within it on the app's clock. One that `yields` gives way.
    fn run_steps(&self, id: Uuid, job: &Job<'_>, yields: bool, settings: &Settings) -> Running {
        let steps = self.start_steps(job, settings, true);
        Running { id, yields, hold_ms: settings.ms(Time::HoldBound), why: None, steps }
    }

    /// How the steps of `off`, off the queue, ran, once they ended.
    pub(crate) async fn off_queue_ran(&self, off: StepsRun) -> Vec<Ran> {
        let StepsRun { deadline, run, kept, .. } = off;
        let mut rans = run.result().await.map_or_else(|e| vec![Ran::failed(e.to_string())], |(rans, _)| rans);
        self.past_deadline(&mut rans, deadline);
        if let Some(kept) = kept {
            let _ = std::fs::remove_dir_all(kept);
        }
        rans
    }

    /// The run kept in `kept`, which the binary this process ran before started through `backend`,
    /// as this one's: since when it runs, and the rest of its `limit` s. None: it is no run of this process.
    pub(crate) fn rejoin(&self, kept: &Path, backend: &str, limit: u64) -> Option<(i64, StepsRun)> {
        let KeptRun { session, since, tmp, .. } = KeptRun::of(kept).filter(|r| r.pid == std::process::id())?;
        // Taken before the tick's sweep looks at it.
        let own = Scratch::taken(tmp);
        // The awake clock starts with the process: what ran before is read off the wall's.
        let deadline = self.awake().saturating_add(since + limit as i64 * 1000 - self.now());
        let (stop, (_, sessions)) = (Arc::new(AtomicBool::new(false)), tokio::sync::mpsc::unbounded_channel());
        let (ended, clock, host) = (stop.clone(), self.clock.clone(), self.host.clone());
        let (dir, backend) = (kept.to_path_buf(), backend.to_owned());
        let run = Task::blocking(move || {
            let stop = || ended.load(Ordering::Relaxed) || clock.awake() >= deadline;
            let ran = host.backend(&backend).terminal_rejoined(&dir, session, &stop);
            drop(own);
            (vec![ran], None)
        });
        Some((since, StepsRun { deadline: Some(deadline), stop, sessions, run, kept: Some(kept.to_path_buf()) }))
    }

    /// The process that started the run kept in `kept`, if one is.
    pub(crate) fn kept_by(&self, kept: &Path) -> Option<u32> {
        KeptRun::of(kept).map(|r| r.pid)
    }

    /// Ends what the run kept in `kept` left running, no daemon's any more, and forgets it.
    pub(crate) async fn end_kept(&self, kept: &Path) {
        if let Some(r) = KeptRun::of(kept) {
            let end = tokio::task::spawn_blocking(move || factorium_host::end_left(r.session, r.began));
            let _ = end.await.inspect_err(|e| eprintln!("end {}: {e}", kept.display()));
        }
        let _ = std::fs::remove_dir_all(kept);
    }

    /// Ends `off`, every process it started with it.
    pub(crate) async fn stop_off_queue(&self, off: StepsRun) {
        off.stop.store(true, Ordering::Relaxed);
        self.off_queue_ran(off).await;
    }

    /// The last of `rans`, failed past `deadline`, ran out of its time.
    fn past_deadline(&self, rans: &mut [Ran], deadline: Option<i64>) {
        if let Some(last) = rans.last_mut().filter(|l| !l.ok) {
            last.timed_out |= deadline.is_some_and(|d| self.awake() >= d);
        }
    }

    /// Starts `job`'s steps on a thread of their own, with one `TMPDIR` of the run's own for them
    /// all, gone before this answers (ADR 0078); what they leave in the shared temporary
    /// directory read if `measured`.
    pub(crate) fn start_steps(&self, job: &Job<'_>, settings: &Settings, measured: bool) -> StepsRun {
        let deadline = job.whole.then(|| self.awake().saturating_add(job.limit.as_millis() as i64));
        let (stop, (session, sessions)) = (Arc::new(AtomicBool::new(false)), tokio::sync::mpsc::unbounded_channel());
        let (dir, steps, mut env, priority) =
            (job.dir.to_path_buf(), job.steps.to_vec(), job.env.clone(), job.priority);
        let (ended, clock, limit) = (stop.clone(), self.clock.clone(), deadline.map_or(job.limit, |_| Duration::MAX));
        let via = terminal_group(&job.asker).map(|group| (settings.backend().to_owned(), group, job.what.clone()));
        let (host, asker, what) = (self.host.clone(), job.asker.clone(), job.what.clone());
        let (tmp, kept) = (self.data().tmp(), job.kept.clone());
        let keeps = kept.clone();
        let run = Task::blocking(move || {
            let own = match Scratch::new(&tmp) {
                Ok(own) => own,
                Err(e) => return (vec![Ran::failed(format!("no TMPDIR made in {}: {e}", tmp.display()))], None),
            };
            env.push((TMPDIR.into(), own.path().to_string_lossy().into_owned()));
            let measure = measured.then(|| Measure::start(&*host, &asker, &what, &dir)).flatten();
            let stop = || ended.load(Ordering::Relaxed) || deadline.is_some_and(|d| clock.awake() >= d);
            let started = |s| {
                if let Some(kept) = &keeps {
                    let (pid, began) = (std::process::id(), factorium_host::procs::began(s));
                    let tmp = own.path().to_path_buf();
                    KeptRun { pid, session: s, began, since: clock.now(), tmp }.write(kept);
                }
                session.send(s).unwrap_or(())
            };
            let mut rans = Vec::<Ran>::new();
            while rans.len() < steps.len() && rans.last().is_none_or(|r| r.ok) {
                let step = &steps[rans.len()];
                let ran = match &via {
                    Some((backend, group, title)) => {
                        let timeout_secs = match deadline {
                            Some(d) => ((d - clock.awake()).max(0) as u64).div_ceil(1000),
                            None => limit.as_millis().div_ceil(1000) as u64,
                        };
                        let spec = TerminalRun {
                            dir: &dir,
                            title,
                            group,
                            command: step,
                            env: &env,
                            limit,
                            timeout_secs,
                            priority,
                            kept: keeps.as_deref(),
                        };
                        host.backend(backend).terminal_run(spec, &started, &stop)
                    }
                    None => run(&dir, step, &env, limit, priority, &started, &stop),
                };
                rans.push(ran);
            }
            drop(own);
            (rans, measure.map(|m| m.end(&*host, clock.now())))
        });
        StepsRun { deadline, stop, sessions, run, kept }
    }

    /// Notes the sessions `r`'s steps started in, and ends the one running
    /// once `r` must end: unqueued, held past the hold bound, or giving way.
    async fn look_at(&self, r: &mut Running, busy: bool) -> Answer<()> {
        while let Ok(session) = r.steps.sessions.try_recv() {
            self.note_run(r.id, session).await?;
        }
        let q = self.state::<Heavy>(queue_id()).await?;
        // The host's room, as a start reads it: an urgent entry with room starts, and cuts nothing short.
        let at = self.queue_reading(self.settings().await?);
        let ends = q.ends(r.id, self.now(), r.hold_ms, r.yields, &at);
        let ends = ends.or((r.yields && busy).then_some(Ends::GaveWay));
        // Steps that ended on their own keep how they ran: the halt cuts nothing that ended.
        let ends = ends.filter(|e| *e != Ends::Halted || !r.steps.run.is_ended());
        r.why = r.why.or(ends);
        r.steps.stop.store(r.why.is_some(), Ordering::Relaxed);
        Ok(())
    }

    /// How `r`'s steps ran, once they ended: ended held, the last one's tail
    /// says so; past its deadline, it `timed_out`.
    async fn ran(&self, r: Running) -> (Answer<Vec<Ran>>, Option<Measured>) {
        let (mut rans, measured) = match r.steps.run.result().await {
            Ok(ended) => ended,
            Err(e) => return (Err(Refusal::new("internal", e.to_string())), None),
        };
        let ended = match r.why {
            Some(Ends::Held) => format!("{} of {}s", Ends::Held, r.hold_ms / 1000),
            Some(Ends::Halted) => Ends::Halted.to_string(),
            _ => {
                self.past_deadline(&mut rans, r.steps.deadline);
                return (Ok(rans), measured);
            }
        };
        if let Some(last) = rans.last_mut().filter(|l| !l.ok) {
            last.tail = format!("{}\nended: {ended}", last.tail);
        }
        (Ok(rans), measured)
    }
}

impl App {
    /// The halt comes first. Resource findings follow stalls in the watch's order.
    pub(crate) async fn heavy_findings(
        &self,
        load: &crate::load::Load,
        s: &Settings,
        f: &mut Vec<Found>,
    ) -> Answer<Vec<Found>> {
        let queue = &load.queue;
        let gone = self.gone_holders(queue, |pid| load.alive(pid)).await?;
        let holders_gone = gone.into_iter().map(|(id, why)| (id, why.into())).collect();
        let given_back_ended = self.ended_of(queue.given_back.iter().filter_map(|g| g.worker)).await?;
        let seen = factorium_domain::heavy::Seen { queue, holders_gone, given_back_ended };
        seen.halt(f);
        let mut resources = Vec::new();
        seen.resources(s, self.now(), &mut resources);
        Ok(resources)
    }

    /// The guard's run of kills is one finding however many (ADR 0074).
    pub(crate) fn memguard_finding(&self, queue: &Queue, s: &Settings) -> Option<Found> {
        let now = self.now();
        let kills = self.host.memguard().kills(now - memguard::RUN_READ, now, self.host.offset_min(now));
        memguard::finding(&kills, now, s.get(factorium_domain::settings::Setting::MemoryUsedMaxMib), queue)
    }
}
