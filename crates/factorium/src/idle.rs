//! Idle work as the daemon runs it: a checkout's `[idle]` steps on its base
//! tip, in their own clone, as a heavy command that starts only while the
//! host is idle and the queue holds nothing else. It runs beside the ticks
//! through the heavy queue ([`Turn::Beside`]), which notes its sessions,
//! ends it when it is unqueued, and gives way for it when the host is no
//! longer idle — a worker at work, anything else queued — unrecorded, so the
//! next idle window runs it again. What is idle work's own is here: what is
//! due, its clone, the tasks a run's `tasks` line prints, listed in the
//! checkout's one issue of them before it is recorded, and the record. Tasks overdue by `tasks_bound` run
//! without an idle host, and only them, within the tasks window (ADR 0014):
//! such a run yields to nothing, and keeps its place in the queue while it
//! waits. A run's work dir is made and ended beside the ticks ([`Preparing`]),
//! made once however many ticks it waits.
//! `factorium idle` runs it all now, in its own process, waiting its turn:
//! it too yields to nothing, and is recorded and files its tasks the same way.

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::Failed;
use factorium_domain::heavy::{self, Heavy, queue_id};
use factorium_domain::idle::{self, Idles, Late, List, Plan, RecordIdle, Run, idle_id};
use factorium_domain::issue::{Claimant, Edit, Open};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::tracker::{self, WorkerRow};
use factorium_host::Ran;
use factum::Value;
use serde_json::json;

use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::heavy::{Beside, Job, OnEnded, Took, Turn};
use crate::life::Starting;
use crate::load::Load;
use crate::{Answer, App, LineDir, Refusal, fail};

/// What became of the tasks a run found: the issue it filed, or the one
/// whose list it rewrote, and those it closed.
#[derive(Default)]
struct Filed {
    filed: Option<u64>,
    relisted: Option<u64>,
    closed: Vec<u64>,
}

/// Idle work whose work dir is made, of one checkout: the host runs one at a time.
pub(crate) struct Running {
    pub(crate) checkout: String,
    /// Its base's tip as its work dir was made at it.
    tip: String,
    /// Its overdue tasks alone, asked for without an idle host.
    overdue: bool,
    /// When it started, or last asked to.
    at: i64,
    /// Its work dir.
    pub(crate) dir: std::path::PathBuf,
    pub(crate) backend: String,
    /// Its steps, and their limit in all, s.
    steps: Vec<String>,
    limit: u64,
    /// What it asks the heavy queue for.
    holds: Vec<String>,
    /// Where its `tasks` line prints, if it has one.
    tasks: Option<std::path::PathBuf>,
}

/// Whether the host declares each resource `idle` asks for, or why its run is red: the fix named.
fn declared(idle: &Running, settings: &Settings) -> Result<(), String> {
    settings.slots(&idle.holds).map(drop).map_err(|m| format!("factorium.toml's [idle] resources: {m}"))
}

/// The daemon's idle work of `checkout` before it runs, one at a time: made ready beside the ticks
/// ([`App::idle_ready`]); or, `dir` its work dir, ready and overdue, waiting its turn.
pub(crate) struct Preparing {
    checkout: String,
    pub(crate) dir: Option<std::path::PathBuf>,
    pub(crate) run: Task<Answer<Option<Running>>>,
}

impl OnEnded for Running {
    fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

impl App {
    /// The running idle work, if any: recorded once it ended; unrecorded if
    /// it was unqueued, is red as an install ran ([`App::spoilt`]), or gave way as the host is no longer idle, the `live` workers busy.
    pub(crate) async fn idle_check(&self, live: &[WorkerRow]) -> Answer<Option<Value>> {
        let workers: Vec<_> = live.iter().map(|w| w.state.status).collect();
        let busy = heavy::working(&workers).is_err();
        let Some((idle, ended)) = self.beside::<Running>(|_| true, busy).await?.pop() else {
            return Ok(None);
        };
        match ended {
            Ok(done) => match self.spoilt(&idle.dir, &done) {
                Some(why) => {
                    self.work_dir_ended(&idle);
                    Ok(Some(json!({ "idle": idle.checkout, "tip": idle.tip, "yielded": why })))
                }
                None => self.idle_ran(idle, Ok(done.rans)).await.map(Some),
            },
            Err(ends) => {
                self.work_dir_ended(&idle);
                Ok(Some(json!({ "idle": idle.checkout, "tip": idle.tip, "yielded": ends.to_string() })))
            }
        }
    }

    /// Records `idle`'s run, whose steps ran so, or why none could: the tasks it printed filed
    /// first, if it was green. Answers the record, with what became of them.
    async fn idle_ran(&self, idle: Running, rans: Result<Vec<Ran>, String>) -> Answer<Value> {
        self.work_dir_ended(&idle);
        let Running { checkout, tip, at, steps, limit, tasks, .. } = idle;
        let took_ms = rans.iter().flatten().map(|r| r.took_ms).sum();
        let (mut green, mut tail) = match rans.as_deref().map(|rans| (rans.len(), rans.last())) {
            Err(why) => (false, why.clone()),
            Ok((_, None)) => (true, String::new()),
            Ok((_, Some(r))) if r.ok => (true, r.tail.clone()),
            Ok((_, Some(r))) if r.timed_out => (false, format!("past its limit of {limit}s:\n{}", r.tail)),
            Ok((n, Some(r))) => (false, format!("step `{}` failed:\n{}", steps[n - 1], r.tail)),
        };
        let mut filed = Filed::default();
        if let Some(out) = tasks {
            if green {
                match self.file_tasks(&checkout, &tip, &out).await? {
                    Ok(did) => filed = did,
                    Err(why) => (green, tail) = (false, why),
                }
            }
            // A tool may say why it failed on stdout, which went to `out`: none if the line never ran.
            let said = std::fs::read_to_string(&out).unwrap_or_default();
            if !green && !said.is_empty() {
                tail = format!("{tail}\nthe tasks line's stdout ended:\n{}", factorium_host::shell::tail(&said));
            }
        }
        let run = Run { tip: tip.clone(), at, green, took_ms, tail: tail.clone() };
        self.submit::<RecordIdle>(idle::Ran { checkout: checkout.clone(), run }).await?;
        Ok(json!({ "idle": checkout, "tip": tip, "at": at, "green": green, "took_ms": took_ms, "tail": tail,
            "filed": Vec::from_iter(filed.filed), "relisted": filed.relisted, "closed": filed.closed }))
    }

    /// Whether `checkout`'s idle work is being made ready beside the ticks, or is not tried before
    /// another checkout's, made ready or running, ends.
    pub(crate) fn idle_making(&self, checkout: &str) -> bool {
        self.beside_any::<Preparing>(|p| p.dir.is_none() || p.checkout != checkout)
            || self.beside_runs::<Running>(|idle| idle.checkout != checkout)
    }

    /// Whether idle work was being made ready beside the ticks, once that ended: the next tick
    /// asks for its turn.
    pub async fn idle_made(&self) -> bool {
        self.until_ended(|w| matches!(w, Work::Idle(_))).await;
        self.beside_any::<Preparing>(|p| p.dir.is_none())
    }

    /// Lists the tasks `checkout`'s run printed to `out` at `tip` in its one
    /// issue of them, as [`idle::plan`] says; or why what it printed is no
    /// tasks. An issue a worker starts meanwhile is left as it is.
    async fn file_tasks(&self, checkout: &str, tip: &str, out: &std::path::Path) -> Answer<Result<Filed, String>> {
        let said = std::fs::read_to_string(out).unwrap_or_default();
        let mut issues = Vec::new();
        for row in self.rows(tracker::issues(Some(checkout), true)).await? {
            issues.push(self.issue(checkout, row.number).await?);
        }
        let git = self.host.git(&self.checkout(checkout).await?.path);
        let Plan { list, into, close } = match idle::plan(&said, tip, &issues, |sha| git.is_ancestor(sha, tip)) {
            Ok(plan) => plan,
            Err(why) => return Ok(Err(why)),
        };
        let mut did = Filed::default();
        let why = if let Some(List { title, body, tasks }) = list {
            let Some(n) = into else {
                let open = Open { checkout: checkout.into(), title, body, tasks, ..Open::default() };
                did.filed = Some(self.open_issue(open).await?);
                return Ok(Ok(did));
            };
            let (title, body, tasks) = (Some(title), Some(body), Some(tasks));
            match self.issue_edit(Edit { title, body, tasks, ..Edit::of(checkout, n) }).await {
                Err(r) if r.code == "started" => return Ok(Ok(did)),
                edited => drop(edited?),
            }
            did.relisted = Some(n);
            format!("folded into {checkout}#{n}, the one issue of {checkout}'s idle tasks, by the run at {tip}")
        } else {
            format!("idle work's run at {tip} found none of its tasks")
        };
        for n in close {
            let closed = self.claimed(checkout, n, Claimant::Close, async {
                let waits = idle::unstarted(&self.issue(checkout, n).await?);
                if waits {
                    self.close(checkout, n, &why, false).await?;
                }
                Ok(waits)
            });
            match closed.await {
                Err(r) if r.code == "claimed" => {}
                closed => did.closed.extend(closed?.then_some(n)),
            }
        }
        Ok(Ok(did))
    }

    /// Starts the idle work due longest of `checkouts` whose idle work is
    /// on here (`checkout edit --no-idle` turns it off), if none runs: due
    /// `every` after the last run while the host is idle, or sooner once the
    /// base moved past a red last run's tip, or its tasks alone
    /// late by `tasks_bound`, idle or not ([`idle::Idle::starts_late`]). Its base is
    /// fetched and its work dir made beside the ticks; the tick that finds it made asks for its
    /// turn. Refused, an overdue one waits in its work dir and at its place in the queue while it
    /// is due; any other ends. One whose base or work dir fails is kept in `failed`, and the next
    /// due is made ready.
    pub(crate) async fn idle_start(
        &self,
        checkouts: &[Checkout],
        load: &Load,
        settings: &Settings,
        live: &[WorkerRow],
        failed: &mut Vec<Failed>,
    ) -> Answer<Option<Value>> {
        // One at a time: `factorium idle`'s too, run in a process of its own.
        let making = |p: &Preparing| !p.run.is_ended();
        let elsewhere = idle::queued(&load.queue, &self.memory.lock().unwrap().queued).is_some();
        if self.beside_runs::<Running>(|_| true) || self.beside_any(making) || elsewhere {
            return Ok(None);
        }
        let mut made = None;
        for p in self.beside_take::<Preparing>(|_| true) {
            let did = p.run.result().await.unwrap_or_else(|e| Err(Refusal::new("internal", e.to_string())));
            made = contained(failed, LineDir::Idle, &p.checkout, did)?.flatten();
        }
        let workers: Vec<_> = live.iter().map(|w| w.state.status).collect();
        let at = heavy::Reading {
            host: load.reading(),
            at: self.now(),
            awake: Some(self.awake()),
            settings: settings.clone(),
        };
        // The worker being started keeps the host from idle, as one at work does.
        let idle = !self.beside_any::<Box<Starting>>(|_| true) && load.queue.idle(&workers, &at).is_ok();
        // Due by what the base declared as last fetched: no fetch while none is due.
        let mut due = Vec::new();
        for c in checkouts.iter().filter(|c| !c.idle_off) {
            let git = self.host.git(&c.path);
            let Some(work) = crate::declared_at(&git, &c.fetched_base()).ok().and_then(|d| d.idle) else {
                continue;
            };
            // One whose resource is held or down waits for a later tick, and holds up no other.
            if settings.slots(&work.holds()).is_ok_and(|slots| !load.queue.free(&slots)) {
                continue;
            }
            let (state, late) = (self.state::<Idles>(idle_id(&c.name)).await?, self.late(&work, settings));
            let overdue = work.tasks.is_some() && state.starts_late(&late, self.now());
            // A base that cannot be read has not moved.
            let last_tip = state.last.as_ref().map(|r| r.tip.clone()).unwrap_or_default();
            let tip = git.sha(&c.fetched_base()).unwrap_or(last_tip);
            if overdue || (idle && state.due(late.every, self.now(), &tip)) {
                due.push((state.last.map_or(i64::MIN, |r| r.at), c, overdue && !idle));
            }
        }
        due.sort_by_key(|(at, ..)| *at);
        if let Some(idle) = made {
            // Made for an idle host, it runs on one alone.
            if due.iter().any(|(_, c, overdue)| c.name == idle.checkout && (idle.overdue || !overdue)) {
                return self.idle_ask(idle, settings).await;
            }
            self.work_dir_ended(&idle);
        }
        let fails = |c: &Checkout| failed.iter().any(|f| f.kind == LineDir::Idle.name() && f.checkout == c.name);
        if let Some((_, c, overdue)) = due.into_iter().find(|(_, c, _)| !fails(c)) {
            let run = Task::blocking(self.idle_ready(c, overdue, settings.backend()));
            self.beside_add(Work::Idle(Preparing { checkout: c.name.clone(), dir: None, run }));
        }
        Ok(None)
    }

    /// What bounds how late the tasks line of `work` runs here.
    pub(crate) fn late(&self, work: &factorium_domain::declared::Idle, settings: &Settings) -> Late {
        Late {
            every: work.every as i64 * 1000,
            bound: settings.ms(Time::TasksBound),
            window: settings.tasks_window(self.host.offset_min(self.now())),
        }
    }

    /// Asks for the turn of `idle`, made ready: started, it runs beside the ticks; refused, it
    /// waits if it is overdue, else its work dir ends.
    async fn idle_ask(&self, mut idle: Running, settings: &Settings) -> Answer<Option<Value>> {
        idle.at = self.now();
        if let Err(why) = declared(&idle, settings) {
            return self.idle_ran(idle, Err(why)).await.map(Some);
        }
        let job = Job::idle(&idle.checkout, &idle.dir, &idle.steps, idle.limit, idle.holds.clone());
        let key = idle.overdue.then(|| format!("idle:{}:{}", idle.checkout, idle.tip));
        let Took::Beside(run) = self.heavy(job, Turn::Beside { key, yields: !idle.overdue }, settings).await? else {
            if idle.overdue {
                let (checkout, dir) = (idle.checkout.clone(), Some(idle.dir.clone()));
                let run = Task::spawn(async { Ok(Some(idle)) });
                self.beside_add(Work::Idle(Preparing { checkout, dir, run }));
            } else {
                self.work_dir_ended(&idle);
            }
            return Ok(None);
        };
        let did = json!({ "idle": idle.checkout, "tip": idle.tip, "started": true });
        self.beside_add(Work::Heavy(Beside(*run, Box::new(idle))));
        Ok(Some(did))
    }

    /// What makes `c`'s idle work ready, for a thread of its own: its base fetched, a work dir made
    /// at its tip, its steps, then its `tasks` line; `overdue`, the tasks alone. `None`: the tip
    /// declares no `[idle]`.
    fn idle_ready(
        &self,
        c: &Checkout,
        overdue: bool,
        backend: &str,
    ) -> impl FnOnce() -> Answer<Option<Running>> + Send + use<> {
        let (dirs, git, c, at) = (self.dirs(backend), self.host.git(&c.path), c.clone(), self.now());
        let out = self.data().idle_tasks(&c.name);
        move || {
            let tip = git.fetch(&c.base).map_err(fail("git"))?;
            let Some(mut work) = crate::declared_at(&git, &tip)?.idle else { return Ok(None) };
            let short = &tip[..tip.len().min(7)];
            let about = format!("factorium's idle work of {} on its base {short}: its steps and tasks line.", c.name);
            let here = dirs.make(&mut None, &c, LineDir::Idle, 0, (&c.name, &about), &tip)?;
            let holds = work.holds();
            work.steps.retain(|_| !overdue); // overdue: the tasks alone
            let tasks = work.tasks.as_ref().map(|line| {
                let _ = std::fs::create_dir_all(out.parent().unwrap_or(&out));
                let _ = std::fs::remove_file(&out);
                work.steps.push(format!("( {line} ) > '{}'", out.display()));
                out
            });
            let (checkout, backend, steps, limit, dir) = (c.name, dirs.backend, work.steps, work.limit, here.dir);
            Ok(Some(Running { checkout, tip, overdue, at, dir, backend, steps, limit, holds, tasks }))
        }
    }

    /// `factorium idle`: runs `checkout`'s idle work now, its steps then its
    /// tasks line, whether the host is idle or `every` has passed: through
    /// the heavy queue at background priority, yielding to nothing but the
    /// hold bound. Waits for it and answers its record, recorded as any
    /// run's. Refused while idle work runs or waits on the host, or when the
    /// base declares no `[idle]`.
    pub async fn idle_now(&self, checkout: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        if let Some(e) = idle::queued(&self.state::<Heavy>(queue_id()).await?, &Default::default()) {
            let why = format!(
                "`{}` is on the heavy queue (entry {}): the host runs one idle run at a time. \
                 Wait for it, or end it with `factorium unqueue {}`",
                e.ask.what, e.ask.id, e.ask.id
            );
            return Err(Refusal::new("idle_runs", why));
        }
        let settings = self.settings().await?;
        let Some(idle) = self.idle_ready(&c, false, settings.backend())()? else {
            let why = format!(
                "{} declares no `[idle]` in factorium.toml at the tip of {}: declare its `steps` or `tasks` there (`factorium help idle`)",
                c.name, c.base
            );
            return Err(Refusal::new("no_idle", why));
        };
        self.work_dir_used(&idle.dir);
        if let Err(why) = declared(&idle, &settings) {
            return self.idle_ran(idle, Err(why)).await;
        }
        let job = Job::idle(&c.name, &idle.dir, &idle.steps, idle.limit, idle.holds.clone());
        let rans = self.heavy(job, Turn::Wait, &settings).await?.waited().rans;
        self.idle_ran(idle, Ok(rans)).await
    }
}
