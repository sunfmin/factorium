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
use factorium_domain::idle::{self, Idles, List, Plan, RecordIdle, Run, idle_id};
use factorium_domain::issue::{Claimant, Edit, Open};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::tracker::{self, WorkerRow};
use factorium_host::{Git, Ran};
use factum::Value;
use serde_json::json;

use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::heavy::{Beside, Job, OnEnded, Took, Turn};
use crate::load::Load;
use crate::workdir::Dirs;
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
    checkout: String,
    /// Its base's tip as its work dir was made at it.
    tip: String,
    /// Its overdue tasks alone, asked for without an idle host.
    overdue: bool,
    /// When it started, or last asked to.
    at: i64,
    /// Its work dir.
    dir: std::path::PathBuf,
    backend: String,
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

/// The daemon's idle work before it runs, one at a time.
pub(crate) enum Preparing {
    /// Its base fetched and its work dir made, beside the ticks: `None`, its tip declares no `[idle]`.
    Making { checkout: String, run: Task<Answer<Option<Running>>> },
    /// Overdue, it waits its turn in its work dir, asked for each tick while it is due.
    Waits(Box<Running>),
}

impl Preparing {
    pub(crate) fn ended(&self) -> Option<&tokio::sync::watch::Receiver<()>> {
        match self {
            Preparing::Making { run, .. } => Some(run.end()),
            Preparing::Waits(_) => None,
        }
    }

    pub(crate) fn dir(&self) -> Option<&std::path::Path> {
        match self {
            Preparing::Making { .. } => None,
            Preparing::Waits(idle) => Some(&idle.dir),
        }
    }
}

/// `c`'s idle work at its base's tip, fetched now, in a work dir of its own: its steps, then its
/// `tasks` line, printing to `out`; `overdue`, the tasks alone. `None`: the tip declares no
/// `[idle]`. Blocks: it borrows nothing of the app.
fn prepare(
    dirs: &Dirs,
    git: &Git,
    c: &Checkout,
    out: std::path::PathBuf,
    overdue: bool,
    at: i64,
) -> Answer<Option<Running>> {
    let tip = git.fetch(&c.base).map_err(fail("git"))?;
    let Some(mut work) = crate::declared_at(git, &tip)?.idle else { return Ok(None) };
    let short = &tip[..tip.len().min(7)];
    let about = format!("factorium's idle work of {} on its base {short}: its steps and tasks line.", c.name);
    let here = dirs.make(&mut None, c, LineDir::Idle, 0, (&c.name, &about), &tip)?;
    let holds = work.holds();
    work.steps.retain(|_| !overdue); // overdue: the tasks alone
    let tasks = work.tasks.as_ref().map(|line| {
        let _ = std::fs::create_dir_all(out.parent().unwrap_or(&out));
        let _ = std::fs::remove_file(&out);
        work.steps.push(format!("( {line} ) > '{}'", out.display()));
        out
    });
    let (checkout, backend, steps, limit) = (c.name.clone(), dirs.backend.clone(), work.steps, work.limit);
    Ok(Some(Running { checkout, tip, overdue, at, dir: here.dir, backend, steps, limit, holds, tasks }))
}

impl OnEnded for Running {
    fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

impl App {
    /// The running idle work, if any: recorded once it ended; unrecorded if
    /// it was unqueued, or gave way as the host is no longer idle, the `live` workers busy.
    pub(crate) async fn idle_check(&self, live: &[WorkerRow]) -> Answer<Option<Value>> {
        let workers: Vec<_> = live.iter().map(|w| w.state.status).collect();
        let busy = heavy::working(&workers).is_err();
        let Some((idle, ended)) = self.beside::<Running>(|_| true, busy).await?.pop() else {
            return Ok(None);
        };
        match ended {
            Ok(done) => self.idle_ran(idle, Ok(done.rans)).await.map(Some),
            Err(ends) => {
                self.idle_dir_ended(&idle);
                Ok(Some(json!({ "idle": idle.checkout, "tip": idle.tip, "yielded": ends.to_string() })))
            }
        }
    }

    /// Records `idle`'s run, whose steps ran so, or why none could: the tasks it printed filed
    /// first, if it was green. Answers the record, with what became of them.
    async fn idle_ran(&self, idle: Running, rans: Result<Vec<Ran>, String>) -> Answer<Value> {
        self.idle_dir_ended(&idle);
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

    /// Ends `idle`'s work dir, beside the ticks.
    fn idle_dir_ended(&self, idle: &Running) {
        self.work_dir_ended(&idle.backend, LineDir::Idle, &idle.checkout, &idle.dir);
    }

    /// Whether the work dir of `checkout`'s idle work is being made beside the ticks, or was and no
    /// tick read it yet.
    pub(crate) fn idle_making(&self, checkout: &str) -> bool {
        self.beside_any::<Preparing>(|p| matches!(p, Preparing::Making { checkout: c, .. } if c == checkout))
    }

    /// Whether another checkout's idle work is made ready, waits or runs: `checkout`'s is not tried
    /// before it ends.
    pub(crate) fn idle_behind_another(&self, checkout: &str) -> bool {
        let of = |p: &Preparing| match p {
            Preparing::Making { checkout: c, .. } => c != checkout,
            Preparing::Waits(idle) => idle.checkout != checkout,
        };
        self.beside_any(of) || self.beside_runs::<Running>(|idle| idle.checkout != checkout)
    }

    /// Whether idle work's work dir was being made beside the ticks, once that ended: the next
    /// tick asks for its turn.
    pub async fn idle_made(&self) -> bool {
        let making = |w: &Work| matches!(w, Work::Idle(Preparing::Making { .. }));
        self.until_ended(making).await;
        self.beside_any::<Preparing>(|p| matches!(p, Preparing::Making { .. }))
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
    /// once overdue by `tasks_bound`, idle or not, while the tasks window is open. Its base is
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
        let making = |p: &Preparing| p.ended().is_some_and(|e| e.has_changed().is_ok());
        let elsewhere = idle::queued(&load.queue).is_some_and(|e| !self.queued_here(e.ask.id));
        if self.beside_runs::<Running>(|_| true) || self.beside_any(making) || elsewhere {
            return Ok(None);
        }
        let made = match self.beside_take::<Preparing>(|_| true).pop() {
            Some(Preparing::Making { checkout, run }) => {
                let made = run.result().await.unwrap_or_else(|e| Err(Refusal::new("internal", e.to_string())));
                contained(failed, LineDir::Idle, &checkout, made)?.flatten()
            }
            Some(Preparing::Waits(idle)) => Some(*idle),
            None => None,
        };
        let workers: Vec<_> = live.iter().map(|w| w.state.status).collect();
        let at = heavy::Reading { host: load.reading(), at: self.now(), settings: settings.clone() };
        let idle = load.queue.idle(&workers, &at).is_ok();
        // Overdue tasks run only while the tasks window is open: their issues start only then.
        let night =
            (settings.tasks_window(self.host.offset_min(self.now()))).is_none_or(|w| w.open_for(self.now()).is_some());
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
            let (state, every) = (self.state::<Idles>(idle_id(&c.name)).await?, work.every as i64 * 1000);
            let overdue =
                work.tasks.is_some() && state.passed(every + settings.ms(Time::TasksBound), self.now()) && night;
            // A base that cannot be read has not moved.
            let last_tip = state.last.as_ref().map(|r| r.tip.clone()).unwrap_or_default();
            let tip = git.sha(&c.fetched_base()).unwrap_or(last_tip);
            if overdue || (idle && state.due(every, self.now(), &tip)) {
                due.push((state.last.map_or(i64::MIN, |r| r.at), c, overdue && !idle));
            }
        }
        due.sort_by_key(|(at, ..)| *at);
        if let Some(idle) = made {
            // Made for an idle host, it runs on one alone.
            if due.iter().any(|(_, c, overdue)| c.name == idle.checkout && (idle.overdue || !overdue)) {
                return self.idle_ask(idle, settings).await;
            }
            self.idle_dir_ended(&idle);
        }
        let fails = |c: &Checkout| failed.iter().any(|f| f.kind == LineDir::Idle.name() && f.checkout == c.name);
        if let Some((_, c, overdue)) = due.into_iter().find(|(_, c, _)| !fails(c)) {
            let (dirs, git, out) =
                (self.dirs(settings.backend()), self.host.git(&c.path), self.data().idle_tasks(&c.name));
            let (checkout, c, at) = (c.name.clone(), c.clone(), self.now());
            let run = Task::blocking(move || prepare(&dirs, &git, &c, out, overdue, at));
            self.beside_add(Work::Idle(Preparing::Making { checkout, run }));
        }
        Ok(None)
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
                self.beside_add(Work::Idle(Preparing::Waits(Box::new(idle))));
            } else {
                self.idle_dir_ended(&idle);
            }
            return Ok(None);
        };
        let did = json!({ "idle": idle.checkout, "tip": idle.tip, "started": true });
        self.beside_add(Work::Heavy(Beside(*run, Box::new(idle))));
        Ok(Some(did))
    }

    /// `factorium idle`: runs `checkout`'s idle work now, its steps then its
    /// tasks line, whether the host is idle or `every` has passed: through
    /// the heavy queue at background priority, yielding to nothing but the
    /// hold bound. Waits for it and answers its record, recorded as any
    /// run's. Refused while idle work runs or waits on the host, or when the
    /// base declares no `[idle]`.
    pub async fn idle_now(&self, checkout: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        if let Some(e) = idle::queued(&self.state::<Heavy>(queue_id()).await?) {
            let why = format!(
                "`{}` is on the heavy queue (entry {}): the host runs one idle run at a time. \
                 Wait for it, or end it with `factorium unqueue {}`",
                e.ask.what, e.ask.id, e.ask.id
            );
            return Err(Refusal::new("idle_runs", why));
        }
        let settings = self.settings().await?;
        let (dirs, git, out) = (self.dirs(settings.backend()), self.host.git(&c.path), self.data().idle_tasks(&c.name));
        let Some(idle) = prepare(&dirs, &git, &c, out, false, self.now())? else {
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
