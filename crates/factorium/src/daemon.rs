//! The daemon's tick: one pass over everything that moves without a
//! command — landings, promotions, cuts, issues to bump a pin of another
//! checkout, workers watched, one start if admission allows, idle work, and
//! the watch's look. The host and the heavy queue are read once a pass
//! ([`crate::load`]), after the lines' gates. No step waits for a heavy run:
//! those run beside the ticks. Each tick is timed by its steps, and one past
//! half the hang bound is kept for doctor, naming the step it spent most in:
//! a tick that fails charges its time up to the failure to the step it failed in.
//! The process that ticks, one per database, is [`process`].

mod process;
mod start;

use factorium_domain::bump;
use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{self, Daemons, Failed, NoteTick, Step, Steps, Ticked};
use factorium_domain::issue::{Author, Edit};
use factorium_domain::line::Lines;
use factorium_domain::line_id;
use factorium_domain::settings::Time;
use factorium_domain::tracker::{self, WorkerRow};
use factorium_domain::worker::{Behind, Of, Resume, Status as WorkerStatus, Unpark, Waiting, Workers};
use factum::Value;
use serde::Serialize;
use serde_json::json;

use crate::life::Starting;
use crate::session::unbooked_in;
use crate::{Answer, App, LineDir, Refusal, Want};

pub use process::handed_lock;

/// Whether one outcome of a tick's step is something done.
pub trait Outcome {
    /// It did something: a tick with it is logged, if its field is.
    fn did(&self) -> bool;
}

/// How one outcome of a tick's step joins a later tick's.
pub trait Joins {
    /// Joined by what a later tick's step answered.
    fn then(&mut self, later: Self);
}

impl<T> Outcome for Vec<T> {
    fn did(&self) -> bool {
        !self.is_empty()
    }
}

impl<T> Joins for Vec<T> {
    fn then(&mut self, later: Self) {
        self.extend(later);
    }
}

impl<T> Outcome for Option<T> {
    fn did(&self) -> bool {
        self.is_some()
    }
}

/// The latest there is.
impl<T> Joins for Option<T> {
    fn then(&mut self, later: Self) {
        if later.is_some() {
            *self = later;
        }
    }
}

impl Outcome for bool {
    fn did(&self) -> bool {
        *self
    }
}

/// The tick's record, each field once: what a step answered, `merged` with a later tick's
/// ([`Tick::then`]) or `kept` as the first's, and `logged` when its doing puts the tick in
/// daemon.log ([`Tick::line`]) or `quiet`. A step's outcome is added here alone.
macro_rules! tick {
    ($($(#[$doc:meta])* $field:ident: $ty:ty => $join:ident $log:ident,)*) => {
        /// What one tick did.
        #[derive(Debug, Default, Serialize)]
        pub struct Tick {
            $($(#[$doc])* pub $field: $ty,)*
        }

        impl Tick {
            fn logged(&self) -> bool {
                false $(|| tick!(@$log self.$field))*
            }

            /// Joined by a later tick: what they did, as one.
            pub fn then(&mut self, later: Tick) {
                $(tick!(@$join self.$field, later.$field);)*
            }
        }
    };
    (@logged $e:expr) => { Outcome::did(&$e) };
    (@quiet $e:expr) => { false };
    (@merged $into:expr, $later:expr) => { Joins::then(&mut $into, $later) };
    (@kept $into:expr, $later:expr) => { let _ = $later; };
}

tick! {
    seen: Vec<Value> => merged logged,
    landed: Vec<Value> => merged logged,
    /// Issues closed whose worker landed: the close a dead daemon left undone.
    closed: Vec<Value> => merged quiet,
    /// Issues closed whose worker finished without a landing (`worker done
    /// --no-landing`), with its evidence.
    finished: Vec<Value> => merged quiet,
    lines: Vec<Value> => merged logged,
    /// Each checkout's landings, promotion, cut or idle work it could not carry on, and why.
    failed: Vec<Failed> => merged logged,
    /// Each checkout a stacking or push of whose landings, beside the ticks, it found ended well.
    stacked: Vec<String> => merged quiet,
    /// Idle work that ended, yielded or started.
    idle: Vec<Value> => merged logged,
    started: Option<Value> => merged logged,
    /// Parked workers sent back to work: what their issues waited for is met,
    /// or every block was undone.
    resumed: Vec<Value> => merged logged,
    /// Workers told their role changed under them.
    roles: Vec<Value> => merged logged,
    /// Issues filed to bump a pin of another checkout behind its latest cut, or its base tip.
    bumped: Vec<Value> => merged quiet,
    /// Work dirs whose job no longer runs, removed.
    work_dirs: Vec<Value> => merged logged,
    /// Worker worktrees no open issue's attempt owns that held nothing, discarded.
    discarded: Vec<Value> => merged logged,
    /// Why nothing started, when something was ready.
    held: Option<String> => merged quiet,
    watch: Option<Value> => merged quiet,
    /// Notices sent to the owner, cards replaced, and what failed.
    notices: Vec<Value> => merged logged,
    /// The owner's answers on Feishu heard, applied or refused, and the listeners' standing;
    /// the owner chat's turns and the tells read from the sessions; what those queued, sent.
    heard: Vec<Value> => merged logged,
    /// The binary to run in place of this one once the tick ends: Homebrew
    /// links another version of the daemon's own formula, whoever cut it.
    restart: Option<String> => merged quiet,
    /// The named resources whose probe found them down or up again, and their repairs started
    /// or ended.
    probed: Vec<Value> => merged logged,
    /// The upgrade of the daemon's own formula from the tap, started or ended.
    upgrade: Option<Value> => merged logged,
    /// The retry of a failed `rolesmith sync --global`, started or ended.
    global_sync: Option<Value> => merged logged,
    /// What each account's reading came to, once a round of them ended.
    accounts_read: Vec<Value> => merged logged,
    /// When it started, ms since the epoch on the app's clock.
    at: i64 => kept quiet,
    /// The first tick of this daemon process: logged whatever it did, so a
    /// restart's first tick is read from daemon.log.
    first: bool => kept logged,
    /// How many live workers it watched.
    live: usize => kept quiet,
    /// How long the tick took, awake ms on the app's clock.
    took_ms: i64 => kept quiet,
    /// Each checkout's fetch by the lines' pass, with its ms.
    fetched: Vec<crate::line::Fetched> => merged logged,
    /// Each part of the lines' pass that took 100 ms or more, with its ms, in order.
    moves: Vec<Step> => merged quiet,
    /// Each step it ended and its ms, in order.
    steps: Vec<Step> => kept quiet,
    /// The step it spent most in.
    longest: Step => kept quiet,
    /// Past half the hang bound.
    slow: bool => kept logged,
}

impl Tick {
    /// Its line in daemon.log, if daemon.log has it: it was slow, its process's first, or did
    /// something, as its fields say.
    pub fn line(&self) -> Option<String> {
        self.logged().then(|| serde_json::to_string(self).unwrap_or_default())
    }
}

/// `did`, of `checkout`'s job of `kind`: its error is kept in `failed` as that checkout's outcome,
/// and the pass goes on. An error of the store fails the pass.
pub(crate) fn contained<T>(
    failed: &mut Vec<Failed>,
    kind: LineDir,
    checkout: &str,
    did: Answer<T>,
) -> Answer<Option<T>> {
    match did {
        Ok(did) => Ok(Some(did)),
        // The next tick asks again once the backend has released the old path.
        Err(e) if e.code == "work_dir_busy" => Ok(None),
        Err(e) if e.of_store() => Err(e),
        Err(e) => {
            let one = Failed { checkout: checkout.into(), kind: kind.name().into(), error: e.to_string() };
            if !failed.contains(&one) {
                failed.push(one);
            }
            Ok(None)
        }
    }
}

/// A tick's last step: whether to swap to the linked binary, and its proof.
const PROVING: &str = "proving the binary";

/// The span over which a tick's failures on an install are counted together, ms.
const AGAIN_WITHIN_MS: i64 = 10 * 60_000;

impl App {
    pub(crate) async fn listed(&self) -> Answer<Vec<Checkout>> {
        self.rows(tracker::listed()).await
    }

    pub(crate) async fn live_workers(&self) -> Answer<Vec<WorkerRow>> {
        self.rows(tracker::workers(None, false)).await
    }

    /// One pass of the daemon, recorded: a failing one adds to the run of
    /// failures doctor reads, and the watch still looks.
    pub async fn tick(&self) -> Answer<Tick> {
        // Boxed: scenarios poll several ticks nested in one future on a 2 MiB test thread stack.
        Box::pin(async {
            let first = {
                let mut m = self.memory.lock().unwrap();
                m.worktrees = None;
                !std::mem::replace(&mut m.ticks, true)
            };
            let start = self.now();
            let awake = self.awake();
            let kept_sleep = self.state::<Daemons>(daemon::daemon_id()).await.ok().and_then(|d| d.sleep);
            self.observe_sleep(kept_sleep.as_ref());
            let mut steps = Steps::at(awake);
            let mut done = Box::pin(self.pass(&mut steps)).await;
            let error = done.as_ref().err().map(Refusal::to_string);
            if error.is_some() {
                // The time since the last step ended is the failing step's, not the proof's.
                steps.failed(self.awake());
                steps.begin(PROVING, self.awake());
            }
            self.proving(error.as_deref()).await;
            let ended = self.awake();
            steps.end(ended);
            self.observe_sleep(kept_sleep.as_ref());
            let sleep = self.memory.lock().unwrap().sleep_in_tick.take();
            let took_ms = ended - awake;
            let every = self.settings().await.unwrap_or_default().ms(Time::TickEvery);
            let longest = steps.longest();
            let slow = daemon::slow(took_ms, every).then(|| (took_ms, longest.clone()));
            if let Ok(t) = &mut done {
                (t.at, t.first, t.took_ms, t.slow) = (start, first, took_ms, slow.is_some());
                (t.steps, t.longest) = (steps.all, longest);
            }
            let failed = match &done {
                Ok(t) => Some(self.failed_still(&self.not_installs(start, &t.failed).await, &t.stacked).await),
                Err(_) => None,
            };
            let starting = self.beside_any::<Box<Starting>>(|_| true);
            let noted = self.submit::<NoteTick>(Ticked { error, slow, failed, starting, sleep }).await;
            if done.is_err() || noted.is_err() {
                let settings = self.settings().await.unwrap_or_default();
                if let Err(e) = self.look_if_due(&settings).await {
                    eprintln!("look: {e}");
                    self.look_failed(&e);
                }
            }
            noted.and(done)
        })
        .await
    }

    /// Those of `failed`, a tick's begun at `start`, to be judged: one an install is why of is
    /// tried again by a later tick, unless it stands already or so many went so within
    /// [`AGAIN_WITHIN_MS`] ([`App::tries_again`]). A tick without one ends no count: the next try
    /// may still run beside it.
    async fn not_installs(&self, start: i64, failed: &[Failed]) -> Vec<Failed> {
        let standing = self.state::<Daemons>(daemon::daemon_id()).await.unwrap_or_default().failed;
        let stands = |f: &Failed| standing.iter().any(|s| (&s.checkout, &s.kind) == (&f.checkout, &f.kind));
        let brew = self.host.brew();
        let judged = |f: &&Failed| stands(f) || brew.installed_over(start, &f.error).is_none();
        let judged: Vec<_> = failed.iter().filter(judged).cloned().collect();
        let spent = judged.len() < failed.len() && !self.tries_again("", &(start / AGAIN_WITHIN_MS).to_string());
        if spent { failed.to_vec() } else { judged }
    }

    /// What a tick that could not carry on `now` leaves standing: that, and what the one before it
    /// could not whose next try runs beside the ticks, its outcome not known yet. A landing's next
    /// try is a stacking or a push, never a gate: of a checkout among `stacked` it ended well.
    async fn failed_still(&self, now: &[Failed], stacked: &[String]) -> Vec<Failed> {
        let before = self.state::<Daemons>(daemon::daemon_id()).await.unwrap_or_default().failed;
        let tries = |f: &Failed, k| match k {
            LineDir::Landing => self.stack_moves(&f.checkout),
            _ => self.runs(&f.checkout, k),
        };
        let tried = |f: &Failed| LineDir::ALL.into_iter().any(|k| k.name() == f.kind && tries(f, k));
        let worked = |f: &Failed| f.kind == LineDir::Landing.name() && stacked.contains(&f.checkout);
        let same = |f: &Failed| now.iter().any(|n| (&n.checkout, &n.kind) == (&f.checkout, &f.kind));
        before
            .into_iter()
            .filter(|f| !same(f) && !worked(f) && (tried(f) || self.fetching(&f.checkout)))
            .chain(now.iter().cloned())
            .collect()
    }

    async fn pass(&self, steps: &mut Steps) -> Answer<Tick> {
        let mut t = Tick::default();
        steps.begin("settling the store", self.awake());
        self.settle().await?;
        let settings = self.settings().await?;
        steps.begin("idle work's check and closing landed and finished issues", self.awake());
        // The live workers, read once here and handed to each step that reads them; read again
        // only after a step that changes their statuses, before the steps that judge by them.
        // Those that finish below without a landing are seen still by the lines' fetch and
        // landings, which judge only those asking to land.
        let mut live = self.live_workers().await?;
        // Idle work that ended, or yields: before the lines, so it never runs ahead of them.
        t.idle.extend(self.idle_check(&live).await?);
        t.closed = self.close_landed().await?;
        t.finished = self.finish_unlanded().await?;
        // Before the lines and the starts: which urgent issues halt heavy commands not urgent.
        self.note_halt().await?;
        // Before the lines ask for their gates: a resource down holds what asks for it.
        steps.begin("probing resources", self.awake());
        t.probed = self.probe_resources(&settings).await?;
        steps.begin("the lines' moves", self.awake());
        // The lines, as each says what is due.
        let checkouts = self.listed().await?;
        let lines = self.asking_once(self.lines(&checkouts, &mut live, &settings)).await?;
        (t.landed, t.lines, t.fetched, t.moves) = (lines.landed, lines.lines, lines.fetched, lines.moves);
        (t.failed, t.stacked) = (lines.failed, lines.stacked);
        self.note_gate_lacks(&checkouts).await?;
        steps.begin("bumps", self.awake());
        t.bumped = self.bumps(&checkouts).await?;
        steps.begin("reading the host", self.awake());
        // The host and the heavy queue, read once, after the lines' gates
        // ran: the workers' shares, admission and idle work all ask it.
        let load = self.load().await?;
        // A listing can span ticks. Queue liveness never waits for it.
        let processes = self.scan(&load.queue).await;
        // A resource whose holder's waiter died is given back, on record.
        self.give_back(&load.queue, |pid| load.alive(pid)).await?;
        steps.begin("watching workers", self.awake());
        // Workers: their sessions, and their share of the host.
        let hold = settings.ms(Time::HoldBound);
        let workers: Vec<_> = live.iter().map(|w| w.worker).collect();
        t.live = workers.len();
        self.retry_workers(&workers).await?;
        let stills = processes.as_ref().map(|p| (p, p.still(self)));
        let (now, awake) = (self.now(), self.awake());
        let share = |w| stills.as_ref().map(|(p, s)| p.worker(w, &load, now, awake, hold, s));
        t.seen = self.workers_health(&workers, share, &settings).await?;
        steps.begin("telling workers their role changed", self.awake());
        // Read again: watching ends a worker whose account is used up, and its observation
        // sets others waiting or working; the start's cap and order count the live.
        live = self.live_workers().await?;
        t.roles = self.tell_role_changes(&live).await?;
        steps.begin("collecting role checks", self.awake());
        // What the role checks beside the ticks found, before the start reads it.
        self.roles_checked().await?;
        steps.begin("discarding orphaned worktrees that hold nothing", self.awake());
        t.discarded = self.discard_beside(&checkouts).await?;
        steps.begin("starting a worker", self.awake());
        // One start at a time, if admission allows: its worktree is made beside the ticks.
        (t.started, t.held) = self.start_one(&load, &settings, &live).await?;
        if t.started.is_some() {
            // Read again: the worker it started keeps the host from idle.
            live = self.live_workers().await?;
        }
        steps.begin("idle work's start", self.awake());
        // Idle work, once the lines and the workers have what they need.
        t.idle.extend(self.idle_start(&checkouts, &load, &settings, &live, &mut t.failed).await?);
        steps.begin("reclaiming build caches", self.awake());
        if load.reading().disk_short(&settings) {
            t.work_dirs = self.reclaim();
        }
        steps.begin("sweeping work dirs", self.awake());
        // After every job this tick asked for asked: what none asked for is left over.
        t.work_dirs.extend(self.sweep_work_dirs(&checkouts, settings.backend()).await);
        steps.begin("resuming parked workers", self.awake());
        t.resumed = self.resume_parked(&live).await?;
        steps.begin("the watch's look", self.awake());
        t.watch = self.look_if_due(&settings).await?;
        steps.begin("the owner's answers", self.awake());
        // The owner's side, each step on the one Feishu of this pass: his answers heard; then
        // the sessions read, so that a message heard now starts its turn now; then what goes
        // to him, what those queued first. After the look: the owner's part of a report it
        // filed goes out this tick; and a card he answered is replaced this tick.
        let feishu = self.feishu(&settings);
        // Boxed: its future, inline, would grow every tick's past a scenario thread's stack.
        t.heard = Box::pin(self.hear(feishu.as_ref(), &settings, true)).await?;
        steps.begin("reading the owner's sessions", self.awake());
        t.heard.extend(Box::pin(self.read_sessions(feishu.as_ref(), &settings)).await?);
        steps.begin("notices to the owner", self.awake());
        // What is due queued; the calls to Feishu run beside the ticks.
        if let Some(f) = &feishu {
            t.notices = self.notify(f, &settings).await?;
            t.notices.extend(self.send_beside().await?);
        }
        steps.begin("upgrading from the tap", self.awake());
        t.upgrade = self.upgrade_from_tap(&checkouts, &settings).await?;
        steps.begin("having the accounts read", self.awake());
        t.accounts_read = self.read_accounts().await?;
        steps.begin("retrying global rolesmith sync", self.awake());
        t.global_sync = self.retry_global_sync().await?;
        steps.begin(PROVING, self.awake());
        t.restart = self.swap_now(&settings).await?.map(|b| b.to_string_lossy().into_owned());
        Ok(t)
    }

    /// The binary to run in place of this one after a tick: a good tick's
    /// restart. After a failed one, the linked binary once proven, since an
    /// older daemon whose store cannot read an event a newer binary wrote
    /// is mended by the swap alone (factorium#252); else the kept one a
    /// rollback goes back to.
    pub fn after(&self, ticked: &Answer<Tick>) -> Option<std::path::PathBuf> {
        match ticked {
            Ok(t) => t.restart.as_ref().map(Into::into),
            // Unless what must end first runs beside the ticks ([`crate::beside::Restart`]).
            Err(_) if self.restart_held(true) => None,
            Err(_) => self.swapped(false).or_else(|| self.fallback()),
        }
    }

    /// One issue to bump, in each checkout whose proving tip pins another
    /// checkout by git rev behind what [`bump::target`] moves it to (that
    /// one's latest cut, where it declares a cut; else its base tip), while
    /// none is open. Read from refs as last fetched: no fetch of its own.
    /// And one to bump Flux, in each that pins it at another rev than the
    /// host's flux-toolchain was built from, or the open one retargeted
    /// ([`bump::flux`]).
    async fn bumps(&self, checkouts: &[Checkout]) -> Answer<Vec<Value>> {
        let mut filed = Vec::new();
        // Read once a tick, and only once a checkout pins Flux.
        let mut toolchain = None;
        // Each checkout's origin, read at most once a pass, when a pin is first compared with it:
        // read again for each checkout that pins, it was one git process a pair.
        let mut origins: Vec<Option<Option<String>>> = vec![None; checkouts.len()];
        for c in checkouts {
            let proving = c.fetched_proving();
            let pins = self.host.git(&c.path).shown(&proving, "Cargo.toml").map(|t| bump::pins(&t)).unwrap_or_default();
            if pins.is_empty() {
                continue;
            }
            let open: Vec<(u64, String)> = self
                .rows(tracker::issues(Some(&c.name), false))
                .await?
                .into_iter()
                .map(|r| (r.number, r.title))
                .collect();
            if pins.iter().any(|p| bump::same_repo(&p.url, bump::FLUX))
                && let Some(built) = toolchain.get_or_insert_with(|| self.toolchain())
                && let Some(b) = bump::flux(&pins, built, &open)
            {
                filed.push(match b.number {
                    Some(n) => {
                        let (title, body) = (Some(b.title), Some(b.body));
                        self.issue_edit(Edit { title, body, ..Edit::of(&c.name, n) }).await?
                    }
                    None => self.issue_add(&c.name, &b.title, &b.body, false, &[]).await?,
                });
            }
            for (i, d) in checkouts.iter().enumerate().filter(|(_, d)| d.name != c.name && !bump::open(&d.name, &open))
            {
                let git = self.host.git(&d.path);
                let origin = origins[i].get_or_insert_with(|| git.origin().ok());
                let Some(pin) = origin.as_ref().and_then(|u| pins.iter().find(|p| bump::same_repo(&p.url, u))) else {
                    continue;
                };
                let Ok(tip) = git.sha(&d.fetched_base()) else { continue };
                let Ok(declared) = crate::declared_at(&git, &tip) else { continue };
                let latest = self.state::<Lines>(line_id(&d.name)).await?.cut;
                let Some(to) = bump::target(&pin.rev, &tip, declared.cut.is_some(), latest.as_ref()) else { continue };
                let landings = git.landings(&pin.rev, to.commit()).unwrap_or_default();
                if landings.is_empty() || !git.is_ancestor(&pin.rev, to.commit()) {
                    continue;
                }
                let formula = declared.cut.as_ref().and_then(|c| c.formula.as_deref());
                let (title, body) = bump::issue(&d.name, &pin.rev, &to, &landings, formula);
                filed.push(self.issue_add(&c.name, &title, &body, false, &[]).await?);
            }
        }
        Ok(filed)
    }

    /// The Flux the host has installed, read where verify reads it: the
    /// inputs its linked keg records. None while it is not installed.
    fn toolchain(&self) -> Option<bump::Toolchain> {
        let (keg, version) = self.host.brew().linked_keg(bump::TOOLCHAIN)?;
        bump::Toolchain::read(&version, &std::fs::read_to_string(keg.join(bump::TOOLCHAIN_INPUTS)).ok()?)
    }

    /// Each worker the watch parked behind what its issue waits for, idle
    /// (waiting, in a wait it declared, or at its prompt, its turn ended),
    /// sent back to work once all of it is met, told what was met and how,
    /// and to merge the proving tip;
    /// and each parked on its engine's limit, once it reset or proved over. Unparked
    /// first, so a restart that does not reach it leaves it to the watch.
    /// Each of the `live` read as its state stands now: one ended since is not idle.
    async fn resume_parked(&self, live: &[WorkerRow]) -> Answer<Vec<Value>> {
        let mut resumed = Vec::new();
        for w in live {
            let wk = self.state::<Workers>(w.worker).await?;
            // Unparked and set working, nothing typed: an engine that goes on
            // by itself, at the reset or once its screen shows no limit; any
            // other, once it ran a turn before the reset.
            if let Some(limit) = wk.parked_on().filter(|l| l.goes_on || l.until > self.now()) {
                if limit.until > self.now() {
                    let Some(live) = self.live_or_none(w.worker, Want::Any).await? else { continue };
                    let s = &live.session;
                    if !self.ran_since(s, limit) && (!limit.goes_on || self.at_limit(s, limit)) {
                        continue;
                    }
                }
                let unbooked = self.lift(&wk);
                self.submit::<Unpark>(Of { worker: w.worker }).await?;
                self.submit::<Resume>(Of { worker: w.worker }).await?;
                resumed.push(unbooked_in(json!({ "worker": w.worker, "resumed": true, "typed": false }), unbooked));
                continue;
            }
            let text = match wk.wait {
                // Its engine's limit reset: what was held for it is typed first.
                Waiting::Limited { until } if until <= self.now() => {
                    "Your engine's limit reset. Pick up your issue where you left it.".to_string()
                }
                Waiting::Limited { .. } | Waiting::None | Waiting::Watch | Waiting::Declared(_) => continue,
                Waiting::Parked(Behind::Active)
                    if wk.status != WorkerStatus::Working || !self.at_prompt(w.worker).await? =>
                {
                    continue;
                }
                Waiting::Parked(_) => {
                    let met: Option<Vec<String>> = (self.blockers(&self.issue(&w.checkout, w.number).await?).await?)
                        .into_iter()
                        .map(|w| Some(format!("{} ({})", w.on, w.met?)))
                        .collect();
                    let Some(met) = met else { continue };
                    // Every block undone, it waits for nothing: as free as when all are met.
                    let why = match met.is_empty() {
                        true => "What your issue waited for was undone: it waits for nothing now".to_string(),
                        false => format!("What your issue waited for is met: {}", met.join(", ")),
                    };
                    let p = self.checkout(&w.checkout).await?.proving;
                    format!(
                        "{why}. Merge the proving tip into your branch \
                         (`git fetch origin {p} && git merge origin/{p}`) before you gate again."
                    )
                }
            };
            self.submit::<Unpark>(Of { worker: w.worker }).await?;
            let did = self.restart(w.worker, Author::Factorium, &text, false).await;
            resumed.push(did.unwrap_or_else(|r| json!({ "worker": w.worker, "refused": r.to_string() })));
        }
        Ok(resumed)
    }
}
