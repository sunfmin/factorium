//! The heavy-command queue as the app uses it, and the one way to run a
//! heavy command: queue it, wait for its turn (the CLI), ask once (the
//! daemon, which asks again next tick) or ask and run beside the daemon's
//! ticks (idle work, and a line's promotion gate and cut), run its steps noting each one's session, end
//! it if it holds others up past the hold bound, and take it off the queue.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use factorium_domain::admission;
use factorium_domain::heavy::{
    Ask, Begin, End, EndHeavy, Ends, Enqueue, EnqueueHeavy, Entry, Heavy, HeavyEvent, HostLoad, Loads, NoteRules,
    NoteRun, Outcome, Queue, Reading, Rules, Runs, StartHeavy, Used, Window, cost, queue_id, short,
};
use factorium_domain::settings::Time;
use factorium_domain::tracker;
use factorium_domain::worker::{Status, Workers};
use factorium_host::{PLACE, Priority, Ran, run};
use factum::Uuid;

use crate::beside::{Task, Work};
use crate::{Answer, App, Refusal};

/// How often a waiting command asks for its turn, and a running one whether
/// it holds others up past the bound.
/// On the app's clock: a scenario moves it.
const POLL: u64 = 500;

/// A heavy command: its steps run in `dir` one after another, each under `limit`, until one fails.
/// Idle work's `limit` is the whole run's, on the app's clock. Its kind's constructor picks
/// its priority (docs/adr/0010-admission-and-the-heavy-queue.md), limit and env.
pub(crate) struct Job<'a> {
    what: String,
    /// The command its cost is learned as: the same in the same checkout.
    costs_as: String,
    worker: Option<Uuid>,
    /// Asked by a program of the owner's that is not a worker.
    program: bool,
    /// When the line move it is for passes its bound, ms: past then, it
    /// goes ahead of workers' waiting entries.
    bound_at: Option<i64>,
    dir: &'a Path,
    steps: &'a [String],
    env: Vec<(String, String)>,
    limit: Duration,
    /// `limit` is the whole run's, on the app's clock: idle work's.
    whole: bool,
    priority: Priority,
    /// The resources it asks for, all at once (none: the host).
    resources: Vec<String>,
    /// A worker's hold across commands, `hold_for` ms by its declaration:
    /// granted, it runs nothing and stays held after its waiter answers.
    hold_for: Option<i64>,
    /// The daily window a hold starts in.
    window: Option<Window>,
    /// The worker whose landing this gate is.
    lands: Option<Uuid>,
    /// Run by hand: short, it passes the line ([`Queue::passes`]).
    by_hand: bool,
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
    /// A gate's `steps` in `dir`, each within `limit` s from its start, holding `resources` (none:
    /// the host): what a gate compares, at normal priority.
    pub(crate) fn gate(what: String, dir: &'a Path, steps: &'a [String], limit: u64, resources: Vec<String>) -> Self {
        Job { resources, ..Job::new(what, dir, steps, Duration::from_secs(limit), Priority::Normal) }
    }
    /// A cut's `steps` of `version` in its clone `dir`, each within `limit` s: in the background.
    pub(crate) fn cut(what: String, dir: &'a Path, steps: &'a [String], version: &str, limit: u64) -> Self {
        let env = vec![("FACTORIUM_VERSION".to_string(), version.to_string())];
        Job { env, ..Job::new(what, dir, steps, Duration::from_secs(limit), Priority::Background) }
    }
    /// A command run by hand (`worker exclusive`), within four hold bounds of `hold_ms`, a minute
    /// at least: at a gate's priority, or `background` for work whose time no gate compares.
    pub(crate) fn exclusive(what: String, dir: &'a Path, steps: &'a [String], hold_ms: i64, how: Exclusive) -> Self {
        let limit = 4 * Duration::from_millis(hold_ms.max(60_000) as u64);
        let priority = if how.background { Priority::Background } else { Priority::Normal };
        Job { resources: how.resources, by_hand: true, ..Job::new(what, dir, steps, limit, priority) }
    }
    /// A worker's hold of `resources` across commands, for `hold_for` ms: it runs no step.
    pub(crate) fn hold(resources: Vec<String>, hold_for: i64, window: Option<Window>, dir: &'a Path) -> Self {
        let what = format!("hold of {}", resources.join(" and "));
        let job = Job::new(what, dir, &[], Duration::ZERO, Priority::Normal);
        Job { resources, hold_for: Some(hold_for), window, ..job }
    }
    /// Idle work's `steps` in its clone `dir`, all within `limit` s on the app's clock: in the background.
    pub(crate) fn idle(what: String, dir: &'a Path, steps: &'a [String], limit: u64) -> Self {
        Job { whole: true, ..Job::new(what, dir, steps, Duration::from_secs(limit), Priority::Background) }
    }
    /// The job of a program of the owner's that is not a worker: it yields as a worker's does.
    pub(crate) fn of_program(self) -> Self {
        Job { program: true, ..self }
    }
    /// The job, its cost learned as the command `costs_as`.
    pub(crate) fn costs_as(self, costs_as: String) -> Self {
        Job { costs_as, ..self }
    }
    /// The fast gate of `worker`'s landing: no entry of the worker's own.
    pub(crate) fn landing(self, worker: Option<Uuid>) -> Self {
        Job { lands: worker, ..self }
    }
    /// The job for `worker`, or for a line move due by `bound_at`.
    pub(crate) fn of(self, worker: Option<Uuid>, bound_at: Option<i64>) -> Self {
        Job { worker, bound_at, ..self }
    }
    fn new(what: String, dir: &'a Path, steps: &'a [String], limit: Duration, priority: Priority) -> Self {
        let env = Vec::new();
        let (worker, bound_at, resources, hold_for, window, lands) = (None, None, Vec::new(), None, None, None);
        let (program, whole, by_hand) = (false, false, false);
        Job {
            costs_as: what.clone(),
            what,
            worker,
            program,
            bound_at,
            dir,
            steps,
            env,
            limit,
            whole,
            priority,
            resources,
            hold_for,
            window,
            lands,
            by_hand,
        }
    }
}

/// Who runs a command by hand: a worker (`worker exclusive`; `None` outside a worker's session),
/// or a program of the owner's that is not a worker (`heavy run`), whose entry yields as a worker's.
pub(crate) enum Asker {
    Worker(Option<Uuid>),
    Program,
}

/// How a job takes its turn.
pub(crate) enum Turn {
    /// Waits for it: a CLI command.
    Wait,
    /// Asks once and, let start, runs beside the daemon's ticks ([`App::beside`]), kept with what
    /// it is `for` as one: the daemon's one way, so no tick waits for a run (factorium#231). With
    /// a `key`, it keeps its place under it until a tick's [`App::asking_once`] does not ask
    /// again: a line's move. Without one, refused, it leaves the queue: idle work. One that
    /// `yields` gives way.
    Beside { key: Option<String>, yields: bool, of: Box<dyn OnEnded> },
}

/// What a turn answers: the job's steps ran, as a waited turn always answers; or, beside the
/// ticks, not its turn yet, or started, its end read by a later tick's [`App::beside`].
pub(crate) enum Took<T> {
    Ran(T),
    Waits,
    Beside,
}

impl<T> Took<T> {
    /// What a waited turn ran.
    pub(crate) fn waited(self) -> T {
        match self {
            Took::Ran(t) => t,
            Took::Waits | Took::Beside => panic!("a waited turn runs"),
        }
    }
}

/// What a run beside the ticks is for, opaque to the queue: its own module's, what is left to do
/// once its steps end, read back as its type by [`App::beside`].
pub(crate) trait OnEnded: std::any::Any + Send {
    /// The work dir it runs in.
    fn dir(&self) -> &Path;
    /// Whether it moves a line: a restart waits until a tick collected it ([`crate::beside`]).
    fn moves_line(&self) -> bool {
        true
    }
}

/// A job's steps as they ran, up to the first that failed, the host's readings at its start
/// and its end, and when it started, on the app's clock.
#[derive(Default)]
pub(crate) struct Done {
    pub rans: Vec<Ran>,
    pub load: Loads,
    pub started_at: Option<i64>,
}

/// A run beside the ticks and what it is for, kept as one.
pub(crate) struct Beside(pub(crate) Running, pub(crate) Box<dyn OnEnded>);

impl Beside {
    /// What it is for, if it is an `F`.
    fn of<F: OnEnded>(&self) -> Option<&F> {
        (&*self.1 as &dyn std::any::Any).downcast_ref()
    }
}

/// A job's steps running on a thread of their own, as entry `id`: beside
/// the ticks, within `deadline` on the app's clock; ended once it must, `why`.
pub(crate) struct Running {
    id: Uuid,
    yields: bool,
    deadline: Option<i64>,
    hold_ms: i64,
    why: Option<Ends>,
    stop: Arc<AtomicBool>,
    sessions: tokio::sync::mpsc::UnboundedReceiver<u32>,
    pub(crate) run: Task<Vec<Ran>>,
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
    /// Runs a program of the owner's command `cmd` in `dir` through the queue, as a worker's
    /// `worker exclusive` runs: at a gate's priority, or `background`'s.
    pub async fn heavy_run(&self, dir: &Path, cmd: &str, background: bool) -> Answer {
        self.heavy_run_as(dir, cmd, Exclusive { background, ..Exclusive::default() }).await
    }

    /// [`App::heavy_run`] as `how` says: holding the resources it names, all at once.
    pub async fn heavy_run_as(&self, dir: &Path, cmd: &str, how: Exclusive) -> Answer {
        self.exclusive(Asker::Program, dir, cmd, how).await
    }

    /// The queue's depth: how many entries run and how many wait, each entry, oldest first, and
    /// the places kept for entries that left unstarted.
    pub async fn heavy_depth(&self) -> Answer {
        let (q, order) = (self.state::<Heavy>(queue_id()).await?, self.settings().await?.order());
        let (running, waiting, resources) = (q.running().count(), q.waiting().count(), q.resources(self.now(), order));
        Ok(serde_json::json!({
            "running": running, "waiting": waiting, "entries": q.entries, "kept": q.left, "resources": resources
        }))
    }

    /// Runs `cmd` in `dir` by hand for `asker`, waiting for its turn, all its resources at once:
    /// within four hold bounds, at a gate's priority or `background`'s. Answers how it ran. A
    /// resource the host's settings do not declare is refused.
    pub(crate) async fn exclusive(&self, asker: Asker, dir: &Path, cmd: &str, how: Exclusive) -> Answer {
        let settings = self.settings().await?;
        settings.slots(&how.resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        let (hold_ms, steps) = (settings.ms(Time::HoldBound), [cmd.to_string()]);
        // The same command costs alike in every worktree of a checkout; asked by no worker, in its directory.
        let place = match asker {
            Asker::Worker(Some(w)) => self.state::<Workers>(w).await?.started.map(|s| s.checkout),
            Asker::Worker(None) | Asker::Program => None,
        };
        let costs_as = format!("{cmd} in {}", place.unwrap_or_else(|| dir.display().to_string()));
        let job = Job::exclusive(cmd.into(), dir, &steps, hold_ms, how).costs_as(costs_as);
        let job = match asker {
            Asker::Worker(worker) => job.of(worker, None),
            Asker::Program => job.of_program(),
        };
        let Done { mut rans, load, .. } = self.heavy(job, Turn::Wait).await?.waited();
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
        self.settings().await?.slots(resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        let dir = std::env::temp_dir();
        let offset = self.clock.offset_min(self.now());
        let window = between.map(|(from, to)| Window { from, to, offset });
        let job = Job::hold(resources.to_vec(), hold_for, window, &dir).of(Some(worker), None);
        self.heavy(job, Turn::Wait).await?;
        let q = self.state::<Heavy>(queue_id()).await?;
        let mine = q.running().find(|e| e.is_hold() && e.ask.worker == Some(worker) && e.ask.resources == resources);
        let held = mine.map(factorium_domain::heavy::Holding::from);
        Ok(serde_json::json!({ "resources": resources, "held": held }))
    }

    /// `worker release`: gives back `worker`'s holds of `name`; refused if it holds none. One
    /// its own commands still run inside is releasing: it ends when the last of them ends, and
    /// the answer's `waits_for` names them.
    pub async fn worker_release(&self, worker: Uuid, name: &str) -> Answer {
        let q = self.state::<Heavy>(queue_id()).await?;
        let mine: Vec<_> =
            q.running().filter(|e| e.is_hold() && e.ask.worker == Some(worker) && e.asks_for(name)).collect();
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
    /// [`Turn::Beside`] answers no runs: a tick's [`App::beside`] answers how it ran, with what it
    /// is for.
    pub(crate) async fn heavy(&self, job: Job<'_>, turn: Turn) -> Answer<Took<Done>> {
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
        if let Turn::Beside { yields, of, .. } = turn {
            let mut run = self.run_steps(id, &job, yields).await?;
            // Started, it is the tick's [`App::beside`]'s: no tick's asks end it.
            self.memory.lock().unwrap().queued.remove(&id);
            // Its first session noted before this answers: an unqueue from then on ends it.
            if let Some(session) = run.sessions.recv().await {
                self.submit::<NoteRun>(Runs { id, session }).await?;
            }
            self.beside_add(Work::Heavy(Beside(run, of)));
            return Ok(Took::Beside);
        }
        if job.hold_for.is_some() {
            // Granted: it is held until released, or its worker ends.
            return Ok(Took::Ran(Done::default()));
        }
        let ran = self.run_held(id, &job).await;
        self.memory.lock().unwrap().queued.remove(&id);
        self.ended(id, ran).await.map(Took::Ran)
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
        use std::os::unix::process::CommandExt;
        let _ = self.linked();
        let Some(link) = self.swapped(true) else { return stale };
        let e = std::process::Command::new(&link).args(std::env::args_os().skip(1)).env(PLACE, id.to_string()).exec();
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
        let ended = self.beside_where(|b| b.of::<F>().is_some_and(&pick), busy, false).await?;
        let any = |of: Box<dyn OnEnded>| -> Box<dyn std::any::Any> { of };
        Ok(ended.into_iter().filter_map(|(of, e)| any(of).downcast::<F>().ok().map(|f| (*f, e))).collect())
    }

    /// Whether a job beside the ticks for an `F` that `pick` picks is kept, ended or not.
    pub(crate) fn beside_runs<F: OnEnded>(&self, pick: impl Fn(&F) -> bool) -> bool {
        self.beside_any::<Beside>(|b| b.of::<F>().is_some_and(&pick))
    }

    /// [`App::beside`] of what `pick` picks; `end`: the daemon stops or is replaced, and none may
    /// outlive it.
    pub(crate) async fn beside_where(
        &self,
        pick: impl Fn(&Beside) -> bool,
        busy: bool,
        end: bool,
    ) -> Answer<Vec<(Box<dyn OnEnded>, Result<Done, Ends>)>> {
        let picked = self.beside_take::<Beside>(pick);
        let (mut ended, mut failed, mut picked) = (Vec::new(), None, picked.into_iter());
        while let Some(mut b) = picked.next() {
            let looked = self.look_at(&mut b.0, busy || end).await;
            b.0.stop.fetch_or(end, Ordering::Relaxed);
            if !end && (looked.is_err() || (b.0.why.is_none() && !b.0.run.is_ended())) {
                self.beside_add(Work::Heavy(b));
                failed = failed.or(looked.err());
                continue;
            }
            let Beside(r, of) = b;
            let (id, why, rans) = (r.id, r.why, self.ran(r).await);
            // Failing, those not yet looked at are kept for the next tick.
            let done = match self.ended(id, rans).await {
                Ok(done) => done,
                Err(e) => {
                    picked.for_each(|b| self.beside_add(Work::Heavy(b)));
                    return Err(e);
                }
            };
            ended.push((
                of,
                match why {
                    Some(w @ (Ends::Unqueued | Ends::Halted)) => Err(w),
                    Some(w @ Ends::GaveWay) if done.rans.iter().any(|r| !r.ok) => Err(w),
                    _ => Ok(done),
                },
            ));
        }
        failed.map_or(Ok(ended), Err)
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
    /// worker ended. On record, a finding for doctor (factorium#284).
    pub(crate) async fn give_back(&self, q: &Queue, alive: impl Fn(u32) -> bool) -> Answer<()> {
        for (id, why) in self.gone_holders(q, alive).await? {
            self.end_heavy(End { id, gone: Some(why.into()), ..End::default() }).await?;
        }
        Ok(())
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
            } else if let Some(w) = e.ask.worker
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

    /// Ends the started `id`, whose steps ran as `rans`: answers them, with its readings. Red,
    /// its last step's tail names each kill the host's memory guard made as it ran.
    async fn ended(&self, id: Uuid, mut rans: Answer<Vec<Ran>>) -> Answer<Done> {
        let outcome = rans.as_deref().ok().and_then(outcome);
        let q = self.state::<Heavy>(queue_id()).await?;
        let started_at = q.running().find(|e| e.ask.id == id).and_then(|e| e.started_at);
        if let (Some(Outcome::Red | Outcome::TimedOut), Some(from), Ok(rans)) = (outcome, started_at, &mut rans)
            && let Some(last) = rans.last_mut()
        {
            let now = self.now();
            let kills = self.host.memguard().kills(from, now, self.clock.offset_min(now));
            last.tail.push_str(&factorium_domain::memguard::said(&kills));
        }
        let load =
            self.end_heavy(End { id, outcome, used: rans.as_deref().ok().and_then(used), ..End::default() }).await?;
        rans.map(|rans| Done { rans, load, started_at })
    }

    /// Records that the rules this app asks under are the queue's: the daemon's, as it starts.
    pub(crate) async fn note_rules(&self) -> Answer<()> {
        self.submit::<NoteRules>(Rules { version: self.rules.clone() }).await
    }

    /// Queues `id` if it is not, and asks once to start it: in the place its
    /// asker's entry for the same command had, if that left unstarted within
    /// the keep bound. Entries of processes that died are forgotten first,
    /// their places kept for their askers. One `queued` before that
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
            let gone = e.started_at.is_some().then(|| "its waiter died".to_string());
            self.end_heavy(End { id: e.ask.id, keeps: true, gone, ..End::default() }).await?;
        }
        if !q.holds(id) && queued {
            return Err(Refusal::new("unqueued", format!("`{}` was unqueued while it waited: it never ran", job.what)));
        }
        let settings = self.settings().await?;
        // Queued, or asked again under these rules (heavy.queue does nothing if it is so
        // queued): a binary that execed in its place keeps its entry.
        let slots = settings.slots(&job.resources).map_err(|m| Refusal::new("unknown_resource", m))?;
        // Its issue's mark as it is now, at every ask: an edit reaches an entry that waits.
        let urgent = match job.worker.or(job.lands) {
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
            worker: job.worker,
            program: job.program,
            bound_at: job.bound_at,
            rules: self.rules.clone(),
            resources: job.resources.clone(),
            slots,
            hold_for: job.hold_for,
            window: job.window,
            lands: job.lands,
            urgent,
            costs_as: Some(job.costs_as.clone()),
            cost,
            short,
        };
        self.submit::<EnqueueHeavy>(Enqueue { ask, keep: settings.ms(Time::HeavyKeep) }).await?;
        let (reading, since) = self.queue_reading();
        let (room, calm) = (admission::room(&reading, &settings), admission::calm(&reading, &settings));
        let unheld = admission::admit(&reading, &settings).is_ok();
        let (rules, order, wait) = (self.rules.clone(), settings.order(), settings.ms(Time::QueueWaitBound));
        let at = Reading { since, wait, order };
        let load = Some(HostLoad::from(&reading));
        // Held, the ask records only a change of the kind of reason it waits for.
        let events = self.decide::<StartHeavy>(Begin { id, room, calm, at, rules, load, unheld }).await?;
        Ok(events.iter().any(|e| matches!(tracker::decode(e), Ok(HeavyEvent::HeavyStarted { .. }))))
    }

    /// The host's reading as the queue reads it, and when the window its CPU share is over began.
    fn queue_reading(&self) -> (admission::Reading, i64) {
        // Stamped before the host is read: a start after it is not in it.
        let read_at = self.now();
        let reading = crate::load::Load::queue(&*self.host);
        (reading, read_at - reading.cpu_over_ms)
    }

    /// Runs the started `id`'s steps, noting the session each runs in, and
    /// ending the one running once it holds others up past the hold bound.
    /// Taken off the queue (an unqueue, which ends that session), it ends
    /// too, refused as `unqueued`; ended still queued, it was held.
    async fn run_held(&self, id: Uuid, job: &Job<'_>) -> Answer<Vec<Ran>> {
        let mut r = self.run_steps(id, job, false).await?;
        loop {
            tokio::select! {
                session = r.sessions.recv() => match session {
                    Some(session) => self.submit::<NoteRun>(Runs { id, session }).await?,
                    None => break,
                },
                _ = self.clock.sleep(POLL) => self.look_at(&mut r, false).await?,
            }
        }
        let rans = self.ran(r).await?;
        if !self.state::<Heavy>(queue_id()).await?.holds(id) {
            let why = format!("`{}` was unqueued: it and every process it started were ended", job.what);
            let tail = rans.last().map_or("", |r| r.tail.as_str());
            return Err(Refusal::new("unqueued", format!("{why}\n{tail}")));
        }
        Ok(rans)
    }

    /// Starts `job`'s steps as the started entry `id`, one after another until one fails, each
    /// within the job's limit or, idle work's, all within it on the app's clock. One that `yields` gives way.
    async fn run_steps(&self, id: Uuid, job: &Job<'_>, yields: bool) -> Answer<Running> {
        let hold_ms = self.settings().await?.ms(Time::HoldBound);
        let deadline = job.whole.then(|| self.now().saturating_add(job.limit.as_millis() as i64));
        let (stop, (session, sessions)) = (Arc::new(AtomicBool::new(false)), tokio::sync::mpsc::unbounded_channel());
        let (dir, steps, env, priority) = (job.dir.to_path_buf(), job.steps.to_vec(), job.env.clone(), job.priority);
        let (ended, clock, limit) = (stop.clone(), self.clock.clone(), deadline.map_or(job.limit, |_| Duration::MAX));
        let run = Task::blocking(move || {
            let stop = || ended.load(Ordering::Relaxed) || deadline.is_some_and(|d| clock.now() >= d);
            let (started, mut rans) = (|s| session.send(s).unwrap_or(()), Vec::<Ran>::new());
            while rans.len() < steps.len() && rans.last().is_none_or(|r| r.ok) {
                rans.push(run(&dir, &steps[rans.len()], &env, limit, priority, &started, &stop));
            }
            rans
        });
        Ok(Running { id, yields, deadline, hold_ms, why: None, stop, sessions, run })
    }

    /// Notes the sessions `r`'s steps started in, and ends the one running
    /// once `r` must end: unqueued, held past the hold bound, or giving way.
    async fn look_at(&self, r: &mut Running, busy: bool) -> Answer<()> {
        while let Ok(session) = r.sessions.try_recv() {
            self.submit::<NoteRun>(Runs { id: r.id, session }).await?;
        }
        let q = self.state::<Heavy>(queue_id()).await?;
        // The host's room, as a start reads it: an urgent entry with room starts, and cuts nothing short.
        let settings = self.settings().await?;
        let (reading, since) = self.queue_reading();
        let ends = q.ends(r.id, self.now(), r.hold_ms, r.yields, admission::room(&reading, &settings), since);
        let ends = ends.or((r.yields && busy).then_some(Ends::GaveWay));
        // Steps that ended on their own keep how they ran: the halt cuts nothing that ended.
        let ends = ends.filter(|e| *e != Ends::Halted || !r.run.is_ended());
        r.why = r.why.or(ends);
        r.stop.store(r.why.is_some(), Ordering::Relaxed);
        Ok(())
    }

    /// How `r`'s steps ran, once they ended: ended held, the last one's tail
    /// says so; past its deadline, it `timed_out`.
    async fn ran(&self, r: Running) -> Answer<Vec<Ran>> {
        let mut rans = r.run.result().await.map_err(|e| Refusal::new("internal", e.to_string()))?;
        if let Some(last) = rans.last_mut().filter(|l| !l.ok) {
            if r.why == Some(Ends::Held) {
                last.tail = format!("{}\nended: {} of {}s", last.tail, Ends::Held, r.hold_ms / 1000);
            } else if r.why == Some(Ends::Halted) {
                last.tail = format!("{}\nended: {}", last.tail, Ends::Halted);
            } else if r.deadline.is_some_and(|d| self.now() >= d) {
                last.timed_out = true;
            }
        }
        Ok(rans)
    }
}
