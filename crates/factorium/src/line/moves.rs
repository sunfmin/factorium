//! One checkout lock and one owner through every phase of a promotion or cut.
//! A tick drives each flight to the next task. A manual command waits for it
//! and keeps driving. Only the flight collects or stops its heavy turn.

use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Steps};
use factorium_domain::heavy::{Asker, LineJob, Loads};
use factorium_domain::issue::Status;
use factorium_domain::line::{self, Due, InFlight, Lines, Move, NotDue, Phase};
use factorium_domain::line_id;
use factorium_domain::mutants::{self, ListingAnswer, Next};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::when::utc;
use factorium_host::{Git, Slimfit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

mod release;

use super::{
    Promoting, PromotionPush, Synced,
    cut::{Cutting, Finishing},
};
use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::data::Data;
use crate::gate::At;
use crate::heavy::{Done, Running, StepsRun, Took, Turn};
use crate::lock::{self, Lock, Taken};
use crate::workdir::{Parts, Ready, Wanted};
use crate::{Answer, App, LineDir, Refusal};

/// How many times what failed on an install is tried again, a tick apart ([`App::tries_again`]):
/// Homebrew links a keg seconds after it unlinks the one before.
const TRIES_AGAIN: u32 = 10;

const MOVES: [(Move, LineDir); 2] = [(Move::Promote, LineDir::Promotion), (Move::Cut, LineDir::Cut)];

/// A promotion or a cut of a checkout that runs: its lock across processes, held until it is
/// recorded, which says who holds it and, once it is under way, its phase and since when. Dropped,
/// the lock is let go.
struct Ticket {
    c: Checkout,
    kind: LineDir,
    waited: bool,
    bound: Option<i64>,
    here: Option<Git>,
    /// The work dir stays with its backend across ticks.
    backend: String,

    holder: String,
    phase: Option<(Phase, i64)>,
    lock: Lock,
}

/// What a move's lock says past its holder's line: its phase and since when.
#[derive(Serialize, Deserialize)]
struct Locked {
    phase: Phase,
    since: i64,
}

impl Ticket {
    /// The move's phase from `now`, written in its lock; the same phase keeps its since.
    fn at(&mut self, phase: Phase, now: i64) {
        if self.phase.is_some_and(|(p, _)| p == phase) {
            return;
        }
        self.phase = Some((phase, now));
        let said = serde_json::to_string(&Locked { phase, since: now }).unwrap_or_default();
        let _ = self
            .lock
            .0
            .set_len(0)
            .and_then(|()| self.lock.0.write_all_at(format!("{}\n{said}", self.holder).as_bytes(), 0));
    }
}

/// The lock a move `mv` of `checkout` holds while it runs.
fn lock_of(data: &Data, checkout: &str, mv: Move) -> PathBuf {
    match mv {
        Move::Promote => data.promotion_lock(checkout),
        Move::Cut => data.cut_lock(checkout),
    }
}

/// Each move of `checkout` in flight, as its lock says, from any process: held, and under way.
pub(crate) fn in_flight(data: &Data, checkout: &str) -> Vec<InFlight> {
    let mut moving = Vec::new();
    for (mv, _) in MOVES {
        let path = lock_of(data, checkout, mv);
        if !lock::held(&path) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = text.lines();
        let holder = lines.next().unwrap_or_default().to_string();
        if let Some(Locked { phase, since }) = lines.next().and_then(|l| serde_json::from_str(l).ok()) {
            moving.push(InFlight { mv, phase, since, holder });
        }
    }
    moving
}

pub(super) enum Progress {
    Done(Value),
    Wait(String),
    Running,
}

/// Inputs to a write. A store failure keeps these without repeating the external task.
pub(super) enum Record {
    Mutants { tip: String, base: String, answer: Option<ListingAnswer> },
    Gate(Box<Promoting>, Done),
    GateEnded(line::GateEnd),
    Red(line::Promotion, Value),
    Pushed(line::Promotion, Option<Loads>, Synced),
    Refused(line::Refusal),
    Cut(line::Cut, Result<(String, Option<String>), String>, Synced),
    Left(line::Leaving),
    Filed(line::Await, Value),
}

impl Record {
    async fn write(&self, app: &App, ticket: &mut Ticket, live: &[WorkerRow], settings: &Settings) -> Answer<Stage> {
        let did = match self {
            Self::Mutants { tip, base, answer } => {
                if answer.is_some() && !ticket.current(app, live, tip, base, settings).await? {
                    return Ok(Stage::Wait("the listed range is no longer due".into()));
                }
                return ticket.decide(app, tip.clone(), base.clone(), answer.as_ref(), settings).await;
            }
            Self::Gate(p, done) => {
                let here = ticket.here.as_ref().expect("a gate has a work dir");
                let c = &ticket.c;
                let gated = app.gate_ran(&c.name, here, &p.promotion.tip, false, p.gating.kind(), done.clone()).await?;
                return app.promote_gated(c, here, *p.clone(), gated).await;
            }
            Self::GateEnded(end) => {
                app.submit::<line::NoteGateEnded>(end.clone()).await?;
                return Ok(Stage::Wait(format!("the gate of {} ended without a verdict: {}", end.checkout, end.why)));
            }
            Self::Red(p, did) => {
                app.submit::<line::Promote>(p.clone()).await?;
                did.clone()
            }
            Self::Pushed(p, load, synced) => app.record_push(p.clone(), *load, synced.clone()).await?,
            Self::Refused(refusal) => {
                app.submit::<line::RefusePush>(refusal.clone()).await?;
                json!({ "promotion": refusal.checkout, "retry": refusal.said })
            }
            Self::Cut(cut, made, synced) => app.cut_recorded(cut.clone(), made.clone(), synced.clone()).await?,
            Self::Left(left) => return Ok(Stage::Wait(app.cut_left(left.clone()).await?)),
            Self::Filed(issue, did) => {
                app.submit::<line::AwaitMutants>(issue.clone()).await?;
                did.clone()
            }
        };
        Ok(Stage::Done(did))
    }
}

pub(super) enum After {
    Promote(Box<Promoting>),
    Cut(Cutting),
}

/// What a move goes on to once its work dir is made.
pub(super) enum Then {
    /// A promotion's mutants, of the proving `tip`, listed against `target`.
    List {
        tip: String,
        base: String,
        target: String,
    },
    Promote(Promoting),
    Cut(Cutting),
}

pub(super) enum Stage {
    /// Its work dir made beside the ticks as `wanted`.
    Making {
        wanted: Wanted,
        then: Box<Then>,
        task: Task<Answer<Ready>>,
    },
    Listing {
        tip: String,
        base: String,
        since: i64,
        task: Task<ListingAnswer>,
    },
    Promote(Promoting),
    Cut,
    /// A cut's steps asked for, its work dir made.
    Steps(Cutting),
    Queued,
    Gating(Box<Running>, After),
    Releasing(StepsRun, Cutting),
    Pushing(PromotionPush),
    Finishing(Finishing),
    Record(Record),
    Done(Value),
    Wait(String),
}

pub(crate) struct Flight {
    ticket: Ticket,
    stage: Stage,
}

impl Flight {
    /// A retained record is ready immediately. Every running phase reports its actual task.
    pub(crate) fn ended(&self) -> Option<&watch::Receiver<()>> {
        Some(match &self.stage {
            Stage::Making { task, .. } => task.end(),
            Stage::Listing { task, .. } => task.end(),
            Stage::Gating(run, _) => run.steps.end(),
            Stage::Releasing(off, _) => off.end(),
            Stage::Pushing(p) => p.end.end(),
            Stage::Finishing(f) => f.end.end(),
            _ => return None,
        })
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.ticket.here.as_ref().map(|h| h.dir.as_path())
    }
}

impl Ticket {
    fn release_dir(&mut self, app: &App, parts: Parts<'_>) {
        if let Some(here) = self.here.take() {
            let _ = app.work_dir_ending(&self.backend, self.kind, &self.c.name, &here.dir, parts);
        }
    }

    /// A listing belongs only to the range still due after the next fetch.
    async fn current(&self, app: &App, live: &[WorkerRow], tip: &str, base: &str, settings: &Settings) -> Answer<bool> {
        let c = &self.c;
        let git = app.host.git(&c.path);
        let (l, look, _) = app.line_look(c, self.waited, live, settings).await?;
        let due = l.due(Move::Promote, &look, || app.tips(c, &git, l.merging.as_deref()))?;
        Ok(matches!(due, Ok(Due::Promote(t)) if t == tip) && app.fetched(c, &git, &c.base)? == base)
    }

    async fn decide(
        &mut self,
        app: &App,
        tip: String,
        base: String,
        answer: Option<&ListingAnswer>,
        settings: &Settings,
    ) -> Answer<Stage> {
        let c = &self.c;
        let git = app.host.git(&c.path);
        let target = git.shown(&tip, "slimfit.toml").and_then(|t| mutants::held_at(&t));
        let mut open = None;
        if target.is_some()
            && let Some(filed) = app.state::<Lines>(line_id(&c.name)).await?.awaited
        {
            let i = app.issue(&c.name, filed.number).await?;
            if i.status != Status::Closed {
                open = Some((filed, i.worker.is_some() || app.choice(&c.name, &i.on).await.is_ok()));
            }
        }
        let memo = app.memory.lock().unwrap().listed.get(&c.name).cloned();
        let plan = mutants::next(mutants::Look {
            checkout: &c.name,
            proving: &c.proving,
            base: &base,
            tip: &tip,
            target,
            open,
            memo,
            now: app.now(),
            bound: settings.ms(Time::MutantsBound),
            by_hand: self.waited,
            answer,
        });
        if let Some(record) = plan.record {
            app.submit::<line::RecordListing>(record).await?;
        }
        if let Some(range) = plan.remember {
            app.memory.lock().unwrap().listed.insert(c.name.clone(), range);
        }
        match plan.action {
            Next::Wait { number, until } => Ok(Stage::Wait(format!(
                "waits for its mutants issue {}#{number}, at most until {}",
                c.name,
                utc(until)
            ))),
            Next::File { issue, from } => {
                let number = app.open_issue(*issue).await?;
                let filed = format!("{}#{number}", c.name);
                let did = json!({ "promotion": c.name, "mutants": filed, "range": format!("{from}..{tip}") });
                let range = (from, tip);
                Ok(Stage::Record(Record::Filed(line::Await { checkout: c.name.clone(), number, range }, did)))
            }
            Next::List(target) => {
                let wanted = super::promotion_dir(c, &tip);
                Ok(self.make(app, wanted, Then::List { tip, base, target }))
            }
            Next::Go => {
                let promotion = line::Promotion {
                    checkout: c.name.clone(),
                    tip,
                    base,
                    gated: String::new(),
                    red: None,
                    by_hand: self.waited,
                    merged: None,
                    landed: None,
                };
                let (promoting, wanted) = app.prepare_promotion(c, promotion).await?;
                Ok(self.make(app, wanted, Then::Promote(promoting)))
            }
        }
    }

    /// `then`, in the work dir as it is `wanted`: at once where it is made so already (this move
    /// waited its turn there, or its mutants were listed there), else made beside the ticks first.
    fn make(&mut self, app: &App, wanted: Wanted, then: Then) -> Stage {
        let here = self.here.take();
        let ready = match &here {
            None => app.work_dir_ready(&self.c, &self.backend, &wanted),
            Some(here) => wanted.merge.is_none().then(|| Ready { here: here.clone(), merged: None }),
        };
        match ready {
            Some(ready) => self.made(app, wanted, ready, then),
            None => {
                let task = app.work_dir_making(&self.c, &self.backend, &wanted, here);
                Stage::Making { wanted, then: Box::new(then), task }
            }
        }
    }

    /// `then`, its work dir `ready`.
    fn made(&mut self, app: &App, wanted: Wanted, ready: Ready, then: Then) -> Stage {
        app.work_dir_made(&self.c, &self.backend, wanted.clone(), &ready);
        let Ready { here, merged } = ready;
        let dir = here.dir.clone();
        self.here = Some(here);
        match then {
            Then::List { tip, base, target } => {
                let since = app.now();
                self.at(Phase::Listing, since);
                app.work_dir_touched(&dir);
                let (host, git) = (app.host.clone(), app.host.git(&self.c.path));
                let (at, to) = (dir.to_string_lossy().into_owned(), tip.clone());
                let task = Task::blocking(move || {
                    let listing = Slimfit(host.programs()).promotion(&at, &target)?;
                    let from = listing["landing"]["from"].as_str().unwrap_or(&target).to_string();
                    Ok(mutants::only_its_own(listing, |file| git.recorded_of((&from, &to), &to, file)))
                });
                Stage::Listing { tip, base, since, task }
            }
            Then::Promote(p) => App::promotion_ready(&self.c, p, wanted, merged),
            Then::Cut(cut) => Stage::Steps(cut),
        }
    }

    /// Its entry in the heavy queue, if it waited its turn, keeps its place while its work dir is
    /// made anew: a tip or base that moved, or a daemon that execed another binary, which forgot it.
    async fn keeps_place(&self, app: &App) -> Answer<()> {
        let cuts = self.kind == LineDir::Cut;
        app.still_asked(|a| {
            matches!(a, Asker::Line { checkout, job, .. } if *checkout == self.c.name && (*job == LineJob::Cut) == cuts)
        })
        .await
    }

    /// One transition. A turn which waits in the queue is asked for afresh on the next pass.
    async fn step(&mut self, app: &App, stage: Stage, settings: &Settings) -> Answer<Stage> {
        if matches!(stage, Stage::Promote(_) | Stage::Steps(_)) {
            self.at(Phase::Gating, app.now());
        }
        let (c, bound_at) = (&self.c, self.bound);
        match stage {
            Stage::Making { wanted, then, task } => {
                let ready = task.result().await.unwrap_or_else(|e| Err(Refusal::new("internal", e.to_string())))?;
                Ok(self.made(app, wanted, ready, *then))
            }
            Stage::Listing { tip, base, since, task } => {
                let answer = task.result().await.unwrap_or_else(|_| mutants::listed(false, "", ""));
                // One by hand has no next tick to list again at: it goes on.
                if !self.waited
                    && let Err((fault, _)) = &answer
                    && let Some(why) = app.host.brew().installed_over(since, fault)
                    && app.tries_again(&c.name, &tip)
                {
                    return Ok(Stage::Wait(format!("its mutants' listing {why}: it lists again")));
                }
                Ok(Stage::Record(Record::Mutants { tip, base, answer: Some(answer) }))
            }
            Stage::Promote(p) => {
                let here = self.here.as_ref().expect("prepared promotion");
                let rev = &p.promotion.tip;
                let at =
                    if self.waited { At::Commit { rev, bound_at } } else { At::Beside { rev, bound_at, lands: None } };
                match app.gate(&c.name, here, at, p.gating.clone(), settings).await? {
                    Took::Ran(gated) => app.promote_gated(c, here, p, gated).await,
                    Took::Beside(run) => Ok(Stage::Gating(run, After::Promote(Box::new(p)))),
                    Took::Waits => Ok(Stage::Queued),
                }
            }
            Stage::Cut => {
                let Some(mut cut) = app.cut_base(c)? else {
                    return Ok(Stage::Wait("the repo declares no cut".into()));
                };
                // A version already tagged takes no steps: it is only installed.
                if let Some(tagged) = cut.tagged.take() {
                    return Ok(app.cut_found(c, cut, tagged));
                }
                Ok(self.make(app, cut.dir(c), Then::Cut(cut)))
            }
            Stage::Steps(cut) => {
                let here = self.here.as_ref().expect("a cut has a work dir");
                let (job, key) = cut.job(c, bound_at, here);
                let turn = if self.waited { Turn::Wait } else { Turn::Beside { key: Some(key), yields: false } };
                match app.heavy(job, turn, settings).await? {
                    Took::Ran(done) => Ok(app.cut_ran(c, here, cut, &done.rans, settings, None)),
                    Took::Beside(run) => Ok(Stage::Gating(run, After::Cut(cut))),
                    Took::Waits => Ok(Stage::Queued),
                }
            }
            Stage::Gating(run, after) => {
                let here = self.here.as_ref().expect("a gate has a work dir");
                let done = match app.collect_turn(*run).await? {
                    Ok(done) => done,
                    Err(e) => match after {
                        After::Promote(p) => {
                            let tip = p.promotion.merged.as_ref().map_or(&p.promotion.tip, |m| &m.onto).clone();
                            let end = line::GateEnd { checkout: c.name.clone(), tip, why: e.to_string() };
                            return Ok(Stage::Record(Record::GateEnded(end)));
                        }
                        After::Cut(_) => {
                            return Ok(Stage::Wait(format!("a move of {} ended while it ran: {e}", c.name)));
                        }
                    },
                };
                match after {
                    After::Cut(cut) => {
                        // The daemon's wait is kept, to outlive a swap; one by hand is not.
                        let kept = (!self.waited).then_some(self.backend.as_str());
                        Ok(app.cut_ran(c, here, cut, &done.rans, settings, kept))
                    }
                    After::Promote(p) => {
                        if let Some(why) = app.spoilt(&here.dir, &done) {
                            return Ok(Stage::Wait(why));
                        }
                        Ok(Stage::Record(Record::Gate(p, done)))
                    }
                }
            }
            Stage::Releasing(off, cut) => {
                let rans = app.off_queue_ran(off).await;
                Ok(app.cut_ran(c, self.here.as_ref().expect("a cut has a work dir"), cut, &rans, settings, None))
            }
            Stage::Pushing(p) => Ok(app.promotion_pushed(p).await),
            Stage::Finishing(f) => Ok(Stage::Record(app.cut_finished(f).await)),
            _ => unreachable!("handled by drive"),
        }
    }
}

impl Flight {
    /// What it is, as doctor names what holds a swap.
    pub(crate) fn what(&self) -> String {
        format!("the {} of {}", self.ticket.kind.name(), self.ticket.c.name)
    }

    /// Whether it is a cut in a `wait` that runs on through a swap ([`App::rejoin_releases`]).
    pub(crate) fn outlives(&self) -> bool {
        matches!(&self.stage, Stage::Releasing(off, _) if off.outlives())
    }

    /// Whether it is a cut in its steps that declares no `wait`: they may wait on a remote runner.
    pub(crate) fn may_wait_remotely(&self) -> bool {
        matches!(&self.stage, Stage::Gating(_, After::Cut(cutting)) if cutting.cut.wait.is_none())
    }

    /// Suspends only at a real task. Failed records stay attached to the same lock.
    async fn drive(
        mut self: Box<Self>,
        app: &App,
        live: &[WorkerRow],
        settings: &Settings,
        parts: Parts<'_>,
    ) -> Answer<Progress> {
        let result = loop {
            let ticket = &mut self.ticket;
            let next = match self.stage {
                Stage::Done(did) => break Ok(Progress::Done(did)),
                Stage::Wait(why) => break Ok(Progress::Wait(why)),
                Stage::Queued => {
                    // The next ask reuses this dir. The sweep takes it if the move ceases to be due.
                    if let Some(here) = ticket.here.take() {
                        app.work_dir_asked(&here.dir);
                    }
                    break Ok(Progress::Wait("waits its turn in the heavy-command queue".into()));
                }
                Stage::Record(ref record) => match Box::pin(record.write(app, ticket, live, settings)).await {
                    Err(e) if !ticket.waited && e.of_store() => {
                        app.beside_add(Work::Move(self));
                        return Err(e);
                    }
                    result => result,
                },
                stage => Box::pin(ticket.step(app, stage, settings)).await,
            };
            self.stage = match next {
                Ok(next) => next,
                Err(e) => break Err(e),
            };
            match self.stage {
                Stage::Making { .. } => ticket.at(Phase::Making, app.now()),
                Stage::Releasing(..) => ticket.at(Phase::Releasing, app.now()),
                Stage::Pushing(_) => ticket.at(Phase::Pushing, app.now()),
                Stage::Finishing(_) => ticket.at(Phase::Finishing, app.now()),
                _ => {}
            }
            if matches!(self.stage, Stage::Pushing(_) | Stage::Finishing(_)) {
                parts(if ticket.kind == LineDir::Cut { "its cut's record" } else { "its gate's record" });
                ticket.release_dir(app, parts);
            }
            if !ticket.waited && self.ended().is_some() {
                let kept = match self.stage {
                    Stage::Making { .. } => self.ticket.keeps_place(app).await,
                    _ => Ok(()),
                };
                app.beside_add(Work::Move(self));
                return kept.map(|()| Progress::Running);
            }
        };
        self.ticket.release_dir(app, parts);
        result
    }
}

#[derive(Default)]
pub(super) struct Flights {
    pub lines: Vec<Value>,
    pub failed: Vec<Failed>,
    /// Each checkout a stacking or push of which ended well.
    pub stacked: Vec<String>,
    pub(super) carried: Vec<(String, LineDir)>,
}

impl Flights {
    fn note(&mut self, checkout: &str, kind: LineDir, result: Answer<Progress>) -> Answer<()> {
        if let Some(Progress::Done(did)) = contained(&mut self.failed, kind, checkout, result)? {
            self.lines.push(did);
        }
        Ok(())
    }
}

impl App {
    /// Whether what `who` (a checkout's promotion by its name; the tick, none) failed at on an
    /// install may be tried again ([`TRIES_AGAIN`]), noting that it is; counted afresh as `on`,
    /// the tip a listing is of or the span a tick is in, changes.
    pub(crate) fn tries_again(&self, who: &str, on: &str) -> bool {
        let mut m = self.memory.lock().unwrap();
        let (of, times) = m.tried_again.entry(who.into()).or_default();
        if of != on {
            (*of, *times) = (on.into(), 0);
        }
        *times += 1;
        *times <= TRIES_AGAIN
    }

    /// Whether `checkout`'s job of `kind` runs beside the ticks: idle work's, as [`App::idle_making`] says.
    pub(crate) fn runs(&self, checkout: &str, kind: LineDir) -> bool {
        match kind {
            LineDir::Landing => self.landing_motion(Some(checkout)).active(),
            LineDir::Idle => self.idle_making(checkout),
            _ => self.beside_any::<Box<Flight>>(|f| f.ticket.c.name == checkout && f.ticket.kind == kind),
        }
    }

    pub(crate) fn making(&self, checkout: &str, kind: LineDir) -> bool {
        MOVES
            .into_iter()
            .find(|(_, k)| *k == kind)
            .map_or_else(|| self.runs(checkout, kind), |(mv, _)| lock::held(&lock_of(&self.data(), checkout, mv)))
    }

    /// Whether the work dir of the daemon's own cut of `checkout` is being made.
    pub(super) fn cut_dir_making(&self, checkout: &str) -> bool {
        self.beside_any::<Box<Flight>>(|f| {
            f.ticket.c.name == checkout && f.ticket.kind == LineDir::Cut && matches!(f.stage, Stage::Making { .. })
        })
    }

    pub(crate) async fn stop_flights(&self, pick: impl Fn(&Flight) -> bool) {
        let runs = |f: &Flight| matches!(f.stage, Stage::Gating(..) | Stage::Releasing(..));
        for f in self.beside_take::<Box<Flight>>(|f| runs(f) && pick(f)) {
            match f.stage {
                Stage::Gating(run, _) => self.stop_turn(*run).await,
                Stage::Releasing(off, _) => self.stop_off_queue(off).await,
                _ => unreachable!("taken by its stage"),
            }
        }
    }

    /// Poll the snapshot once. A store error leaves all unvisited flights intact.
    pub(super) async fn advance_flights(
        &self,
        live: &[WorkerRow],
        moves: &mut Steps,
        pass: &mut Flights,
        settings: &Settings,
    ) -> Answer<()> {
        let mut flights = self.beside_take::<Box<Flight>>(|_| true).into_iter();
        while let Some(mut f) = flights.next() {
            let (checkout, kind) = (f.ticket.c.name.clone(), f.ticket.kind);
            if !self.checkout_state(&checkout).await?.listed {
                if let Stage::Gating(run, _) = f.stage {
                    self.stop_turn(*run).await;
                }
                if let Some(here) = f.ticket.here.take() {
                    let _ = self.work_dir_done(&f.ticket.backend, f.ticket.kind, &checkout, &here.dir);
                }
                continue;
            }
            // Its work dir could not be made: the sweep goes first, as what a daemon that died left may
            // hold its path. Or its turn is asked for already.
            let making = matches!(f.stage, Stage::Making { .. });
            let ready = match &mut f.stage {
                Stage::Gating(run, _) => self.ready(run, false).await,
                Stage::Making { .. } | Stage::Listing { .. } | Stage::Record(Record::Mutants { .. })
                    if self.fetching(&checkout) =>
                {
                    Ok(false)
                }
                _ => Ok(f.ended().is_none_or(|e| e.has_changed().is_err())),
            };
            let result = if matches!(ready, Ok(true)) {
                let what = format!("finishing the {} of {checkout}", kind.name());
                let mut part = |p: &str| moves.ended(&format!("{what}: {p}"), self.now());
                let listed = matches!(
                    f.stage,
                    Stage::Listing { .. } | Stage::Record(Record::Mutants { .. } | Record::Filed(..))
                );
                let finishing_cut = matches!(f.stage, Stage::Finishing(_) | Stage::Record(Record::Cut(..)));
                let result = f.drive(self, live, settings, &mut part).await;
                if (making && !matches!(result, Ok(Progress::Running)))
                    || (listed && matches!(result, Ok(Progress::Done(_))))
                    || (finishing_cut && matches!(&result, Ok(Progress::Done(d)) if d["failed"].is_string()))
                {
                    pass.carried.push((checkout.clone(), kind));
                }
                result
            } else {
                let kept = if making { f.ticket.keeps_place(self).await } else { Ok(()) };
                self.beside_add(Work::Move(f));
                kept.and(ready).map(|_| Progress::Running)
            };
            if let Err(e) = pass.note(&checkout, kind, result) {
                flights.for_each(|f| self.beside_add(Work::Move(f)));
                return Err(e);
            }
        }
        Ok(())
    }

    pub(super) async fn carry_due(
        &self,
        c: &Checkout,
        live: &[WorkerRow],
        pass: &mut Flights,
        moves: &mut Steps,
        settings: &Settings,
    ) -> Answer<()> {
        // Held for an issue a person has readied or closed since: its cut is owed again now.
        if self.release_cuts(&c.name).await? {
            pass.lines.push(serde_json::json!({ "checkout": c.name, "cuts_released": true }));
        }
        for (mv, kind) in MOVES {
            // Draining for a swap: the move running ends, and none starts.
            if !self.runs(&c.name, kind) && !pass.carried.contains(&(c.name.clone(), kind)) && !self.draining() {
                pass.note(&c.name, kind, Box::pin(self.carry(c, mv, false, live, settings)).await)?;
            }
            moves.ended(&format!("the {} of {}", kind.name(), c.name), self.now());
        }
        Ok(())
    }

    /// Lock before reading the line, so a cut just recorded by another process is seen.
    pub(super) async fn carry(
        &self,
        c: &Checkout,
        mv: Move,
        waited: bool,
        live: &[WorkerRow],
        settings: &Settings,
    ) -> Answer<Progress> {
        let kind = if mv == Move::Promote { LineDir::Promotion } else { LineDir::Cut };
        let who = match (mv, waited) {
            (Move::Cut, true) => "`factorium cut`",
            (Move::Cut, false) => "the daemon's cut",
            (Move::Promote, true) => "`factorium promote`",
            (Move::Promote, false) => "the daemon's promotion",
        };
        let pid = std::process::id();
        let holder = format!("{who}, pid {pid}");
        let lock = match lock::take(&lock_of(&self.data(), &c.name, mv), &holder) {
            Ok(lock) => lock,
            Err(taken) => {
                let what = kind.name();
                let held = match taken {
                    Taken::Held(held) => held.lines().next().unwrap_or_default().to_string(),
                    Taken::Fails(e) => e,
                };
                let held = if held.is_empty() { format!("another {what}") } else { held };
                return Ok(Progress::Wait(format!("a {what} of {} runs: {held}", c.name)));
            }
        };
        // A cut waiting its turn, the daemon's between ticks, keeps its entry and its work dir.
        if mv == Move::Cut
            && let Some(who) = self.waits_elsewhere(&c.name, LineJob::Cut).await?
        {
            return Ok(Progress::Wait(format!("a cut of {} waits its turn in the heavy queue: {who}", c.name)));
        }
        if mv == Move::Cut
            && let Some(by) = self.release_runs(&c.name, waited).await
        {
            return Ok(Progress::Wait(format!("a cut of {} runs: the daemon's cut, pid {by}", c.name)));
        }
        let (l, look, _) = self.line_look(c, waited, live, settings).await?;
        let git = self.host.git(&c.path);
        let bound = l.owed(mv, look.now, &look.bounds).map(|o| o.due_at);
        let backend = settings.backend().to_owned();
        let mut ticket = Ticket { c: c.clone(), kind, bound, waited, backend, here: None, holder, phase: None, lock };
        let stage = match l.due(mv, &look, || self.tips(c, &git, l.merging.as_deref()))? {
            Err(not) => {
                if let (NotDue::CutFailed { .. }, Some(failed)) = (&not, &l.cut_failed)
                    && let Some(progress) = self.cut_read_back(c, failed).await?
                {
                    return Ok(progress);
                }
                return Ok(Progress::Wait(line::why(not)));
            }
            Ok(Due::Promote(tip)) => {
                ticket.holder = format!("{who} of {tip}, pid {pid}");
                let base = self.fetched(c, &git, &c.base)?;
                // A stack push can be visible before its answer arrives, or after that
                // answer was lost. Let the landing record its issue before promoting it.
                if l.unpromoted.is_empty()
                    && live.iter().any(|w| {
                        look.asks.contains(&w.worker)
                            && git.is_ancestor(&w.branch, &tip)
                            && !git.is_ancestor(&w.branch, &base)
                    })
                {
                    return Ok(Progress::Wait("a landing on proving awaits its record".into()));
                }
                Stage::Record(Record::Mutants { tip, base, answer: None })
            }
            Ok(Due::Cut) => match l.left.filter(|_| !waited && self.left_lately(&c.name)) {
                Some(left) => return Ok(Progress::Wait(left.said())),
                None => Stage::Cut,
            },
        };
        let f = Box::new(Flight { ticket, stage });
        f.drive(self, live, settings, &mut |_| ()).await
    }
}
