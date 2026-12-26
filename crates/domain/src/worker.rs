//! A worker: one harness session working one issue in its own worktree.
//! It works until it asks to land (`done`), or, its work changing no code,
//! to finish without a landing (`done --no-landing`); a red landing sends it back to
//! work, and a second red in a row, an escalation, or a failure waits for
//! the watch. A branch that does not merge because proving moved again
//! since the last red is not the second (factorium#171). A green landing, or the watch, ends it.

use factum_core::{Aggregate, Rejection, Uuid};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::health::ReaderEnded;
use crate::outbox::Sender;
use crate::{command, no, only};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Working,
    /// Asked to land; the lander has not answered.
    Landing,
    /// Asked to finish without a landing, its work changing no code; the
    /// daemon has not closed its issue yet. `why` holds its evidence.
    Finishing,
    /// Waits for the watch: escalated, failed, or red twice.
    Waiting,
    Ended,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Started {
    pub checkout: String,
    pub number: u64,
    pub attempt: u32,
    pub harness: String,
    pub account: Option<String>,
    /// Where its session keeps its files, as `Harness::home` decided it at
    /// its start: every reader of its session files reads there. `None`:
    /// started before the home was recorded.
    pub home: Option<String>,
    pub model: Option<String>,
    pub worktree: String,
    pub branch: String,
    pub terminal: String,
    pub brief: String,
    /// The proving tip it was branched from.
    pub base: String,
    /// When it started, in ms.
    pub at: i64,
    /// Awake clock ms when it started; `None` for workers started before awake tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
    /// The role it started with; `None`: none (factorium#250).
    pub role: Option<StartedRole>,
    /// The backend CLI that opened its terminal (ADR 0070);
    /// `None`: started before backends were recorded (defaults to `factorium-orca`).
    #[serde(default)]
    pub backend: Option<String>,
    /// A kept worktree may predate a switch of terminal backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_backend: Option<String>,
}

impl Started {
    pub fn tree_backend(&self) -> Option<&str> {
        self.worktree_backend.as_deref().or(self.backend.as_deref())
    }
}

/// The role an attempt started with, as it was at its start: a role
/// directory is linked live, so what it holds may change under the worker.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StartedRole {
    /// The role's directory.
    pub dir: String,
    /// Whose it is: `"issue"` or `"checkout"` (the checkout's default).
    pub from: String,
    /// What the role gave it, read through the link at the start.
    #[serde(flatten)]
    pub read: RoleRead,
}

/// What a role's directory holds, as read once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleRead {
    /// A hash of its rules and every file under its skills.
    pub hash: String,
    /// Each of those files by its path under the role's directory
    /// (`CLAUDE.md`, `.claude/skills/…`), and a hash of its bytes; empty in
    /// an attempt started before factorium#273.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

impl RoleRead {
    /// The files whose bytes differ from `before`'s, or that only one of
    /// the two holds, in path order.
    pub fn changed_from(&self, before: &BTreeMap<String, String>) -> Vec<String> {
        let mut paths: Vec<&String> = self.files.keys().chain(before.keys()).collect();
        paths.sort();
        paths.dedup();
        paths.into_iter().filter(|p| self.files.get(*p) != before.get(*p)).cloned().collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, remote = "Self")]
pub struct Worker {
    pub started: Option<Started>,
    pub status: Status,
    /// Red landings since its last green or the watch's word.
    pub reds: u32,
    /// The proving tip its last red did not merge onto; `None`: its last
    /// red was not that, or there was none.
    pub red_tip: Option<String>,
    /// Reds in a row that did not count: each did not merge onto a proving
    /// tip that moved since the one before, which its branch holds.
    pub moved_reds: u32,
    /// Why it waits, or why it ended.
    pub why: Option<String>,
    /// When its status last changed, in ms.
    pub since: i64,
    /// Awake clock ms when its status last changed; `None` when not tracked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_awake: Option<i64>,
    /// The landed commit.
    pub landed: Option<String>,
    /// Since when its processes have been over their share, in ms.
    pub over_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_since_awake: Option<i64>,
    /// Its turn open, its processes near idle and its screen unchanged:
    /// that screen's hash, and since when, in ms.
    pub quiet: Option<(u64, i64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_awake: Option<i64>,
    /// Something holds its silence clock: a heavy entry of its own in
    /// flight, or its issue blocked.
    pub heavy: bool,
    /// When what last held its silence clock let go, in ms: its silence
    /// counts from no earlier.
    pub freed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freed_awake: Option<i64>,
    #[serde(skip)]
    pub wait: Waiting,
    /// The tokens its session spent, as its session files said once it
    /// ended; `None`: not recorded (its harness's files do not say, or it
    /// is live).
    pub spent: Option<Tokens>,
    /// The last limit its engine was seen at: kept past its reset, so the
    /// same words read again are not a new one.
    pub limit: Option<Limit>,
    /// Its role as it was last told it changed; `None`: as it started
    /// (factorium#273).
    pub role_told: Option<RoleRead>,
    /// When it ran `worker done` while it waited for the watch, refused
    /// ([`NoteDoneRefused`]): a finding of its own, so the watch hears at
    /// once. Cleared when its status changes.
    pub done_refused: Option<i64>,
    /// Its wait for the watch is one an observation of its session decided
    /// (hung, silent, hot, its harness stopped or not up): what its own
    /// `done` disproves, so its done ends it ([`hands_in`]). Cleared when
    /// its status changes.
    pub observed: bool,
    /// The comments for it that it is not known to have seen, oldest first:
    /// it hands in only once there is none.
    pub owed: Vec<Owed>,
    /// The stdin readers its background shells waited on that factorium
    /// ended, oldest first.
    pub readers_ended: Vec<ReaderEnded>,
}

/// A comment for a worker, owed to it until it has seen it. Its text is
/// here because it is owed before its issue records it, so a `worker done`
/// between the two shows it (ADR 0028).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Owed {
    pub id: Uuid,
    pub text: String,
    /// Owed before the worker was recorded started: its start passes it on,
    /// not the one who made it.
    pub early: bool,
}

/// A limit its engine reached, as its screen said, until when, and when it
/// was seen (ms); whether its engine goes on by itself once it resets, so
/// nothing is typed at it then.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub said: String,
    pub until: i64,
    pub at: i64,
    #[serde(default)]
    pub goes_on: bool,
}

/// How long after a limit's reset its engine may still draw it.
const LINGERS_MS: i64 = crate::when::HOUR;

impl Limit {
    /// Whether a screen that names a reset at `until`, read at `now`, still
    /// shows this limit, just reset: a time of day alone (not `dated`), just
    /// past, reads as tomorrow's.
    pub fn lingers(&self, until: i64, dated: bool, now: i64) -> bool {
        let named = until == self.until || (!dated && until - crate::when::DAY == self.until);
        named && (0..LINGERS_MS).contains(&(now - self.until))
    }
}

impl Worker {
    /// The limit it is parked on; `None` once anything ended that wait,
    /// though [`Worker::limit`] keeps it.
    pub fn parked_on(&self) -> Option<&Limit> {
        self.limit.as_ref().filter(|_| matches!(self.wait, Waiting::Limited { .. }))
    }

    /// What its role held as it last knew it: as it was last told it
    /// changed, else as it started; `None`: it has no role.
    pub fn role_known(&self) -> Option<&RoleRead> {
        let role = self.started.as_ref()?.role.as_ref()?;
        Some(self.role_told.as_ref().unwrap_or(&role.read))
    }
}

/// What holds the worker. An issue can be blocked while its worker still
/// works, even during a wait it declared. Unparking reveals that state.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Waiting {
    #[default]
    None,
    Watch,
    Parked(Behind),
    Limited {
        until: i64,
    },
    Declared(Declared),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Behind {
    Active,
    Watch,
    Declared(Declared),
}

/// Where a word for a live worker goes. The outbox handles both immediate
/// and held delivery, including a brief it has yet to hand over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Session,
    Watch,
    Held,
    Brief,
}

impl Waiting {
    /// A worker that must be resumed before it can hand in.
    pub fn suspended(&self) -> bool {
        matches!(self, Self::Watch | Self::Parked(Behind::Watch) | Self::Limited { .. })
    }

    /// An edit is already in the rewritten brief. A worker waiting for
    /// the watch needs no second word about it.
    pub fn route(&self, from: Sender) -> Route {
        match self {
            Self::Limited { .. } => Route::Held,
            _ if !self.suspended() => Route::Session,
            _ if from == Sender::Body => Route::Brief,
            _ => Route::Watch,
        }
    }

    pub fn parked(&self) -> bool {
        matches!(self, Self::Parked(_) | Self::Limited { .. })
    }

    pub fn declared(&self) -> Option<&Declared> {
        match self {
            Self::Declared(d) | Self::Parked(Behind::Declared(d)) => Some(d),
            _ => None,
        }
    }

    fn changed(&self, status: Status, declared: Option<Declared>) -> Self {
        Self::at(status, declared, matches!(self, Self::Parked(_)))
    }

    fn at(status: Status, declared: Option<Declared>, parked: bool) -> Self {
        match (parked, declared, status) {
            (true, Some(d), _) => Self::Parked(Behind::Declared(d)),
            (false, Some(d), _) => Self::Declared(d),
            (true, None, Status::Waiting) => Self::Parked(Behind::Watch),
            (false, None, Status::Waiting) => Self::Watch,
            (true, None, _) => Self::Parked(Behind::Active),
            (false, None, _) => Self::None,
        }
    }
}

// The snapshot keeps its original fields. Only reading an old snapshot
// needs to infer a limit from its timestamp. Events name it directly.
impl<'de> Deserialize<'de> for Worker {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Snapshot {
            #[serde(flatten, with = "Worker")]
            worker: Worker,
            #[serde(default)]
            parked: bool,
            declared: Option<Declared>,
        }
        let Snapshot { mut worker, parked, declared } = Snapshot::deserialize(d)?;
        worker.wait = match (&worker.limit, worker.status) {
            (Some(l), Status::Waiting) if parked && l.at == worker.since => Waiting::Limited { until: l.until },
            _ => Waiting::at(worker.status, declared, parked),
        };
        Ok(worker)
    }
}

impl Serialize for Worker {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Snapshot<'a> {
            #[serde(flatten, with = "Worker")]
            worker: &'a Worker,
            parked: bool,
            declared: Option<&'a Declared>,
        }
        Snapshot { worker: self, parked: self.wait.parked(), declared: self.wait.declared() }.serialize(s)
    }
}

/// The longest wait a worker can declare: a bound past it is held to it.
pub const DECLARED_MAX_MS: i64 = 2 * crate::when::HOUR;

/// A wait a worker declared: what for, when, and until when, in ms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Declared {
    pub why: String,
    pub at: i64,
    pub until: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_until: Option<i64>,
}

/// Tokens a session spent: those it was given (cached ones too) and those
/// it wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(rename = "in")]
    pub input: u64,
    #[serde(rename = "out")]
    pub output: u64,
}

impl Tokens {
    /// `a` and `b` summed, of those that say (none: neither says).
    pub fn summed(a: Option<Tokens>, b: Option<Tokens>) -> Option<Tokens> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Tokens { input: a.input + b.input, output: a.output + b.output }),
            (a, b) => a.or(b),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum WorkerEvent {
    WorkerStarted(Box<Started>),
    LandingAsked {
        at: i64,
    },
    /// It asked to finish without a landing, for this evidence.
    FinishAsked {
        evidence: String,
        at: i64,
    },
    LandingRed {
        why: String,
        at: i64,
        /// The proving tip its branch did not merge onto; `None`: it merged,
        /// and the gate was red.
        tip: Option<String>,
        /// It does not count: proving moved since the last red.
        #[serde(default)]
        moved: bool,
        /// What kind of red; `None`: one before factorium#308.
        kind: Option<RedKind>,
        /// The files it names: those that conflict, or the regenerated
        /// records its merge took proving's copy of.
        #[serde(default)]
        files: Vec<String>,
    },
    /// Waiting its turn, its branch was found to merge onto the proving
    /// tip (factorium#307's check); one that does not is red instead.
    MergeChecked {
        tip: String,
    },
    /// Written before the outbox (#47), which now records what reached
    /// its session; read and ignored.
    RedTold {
        reached: bool,
        at: i64,
    },
    WorkerLanded {
        commit: String,
        at: i64,
    },
    WorkerWaits {
        why: String,
        at: i64,
        /// An observation of its session decided it ([`Worker::observed`]);
        /// `false`: it escalated, its landing was red twice, or a word did
        /// not reach it.
        #[serde(default)]
        observed: bool,
    },
    WorkerResumed {
        at: i64,
    },
    WorkerEnded {
        why: String,
        at: i64,
    },
    /// Its processes went over their share.
    WentOver {
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// Its processes are back within their share.
    CameUnder,
    /// Written before the outbox (#47); read and ignored.
    BriefHanded,
    /// Its turn open, its processes near idle, showing this screen.
    WentQuiet {
        screen: u64,
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// Its processes or its screen moved again, or its turn closed.
    Stirred,
    /// Its silence clock is held: a heavy entry of its own went in flight
    /// (waiting or running), or its issue was blocked.
    HeavyHeld,
    /// What held its silence clock all let go.
    HeavyFreed {
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// Its processes held over their share past `hot_for`: what, and where
    /// the evidence of them is.
    WentHot {
        what: String,
        evidence: String,
    },
    /// Its account is used up, as its screen said: the account rests until
    /// then, in ms.
    UsedUp {
        said: String,
        until: i64,
    },
    /// Its harness ran and is not up in its session now, as its screen
    /// said: it is ended and its issue started again.
    HarnessFell {
        why: String,
    },
    /// Written before what a waiting worker heard was read from its
    /// issue's comments (#161); read and ignored.
    WorkerHeard {
        text: String,
        at: i64,
    },
    /// Its issue was blocked, while it waited or worked: before factorium#308,
    /// which records why ([`WorkerEvent::ParkedBehind`]).
    WorkerParked,
    /// Its issue was blocked, while it waited or worked, for this.
    ParkedBehind {
        why: String,
    },
    /// No longer parked: what its issue waited for was met, or it was
    /// sent back to work.
    WorkerUnparked,
    /// Its terminal was closed and the backend no longer lists it; `failed`: why
    /// it was not (the backend refused, or lists it still).
    SessionClosed {
        failed: Option<String>,
    },
    /// What its session spent, read from its session files as it ends.
    Spent(Tokens),
    /// It declared a wait on a long command of its own, until then (ms).
    WaitDeclared(Declared),
    /// Sent back to work within the wait it declared: the wait is over.
    WaitEnded,
    /// Its engine is at its limit, as its screen said, until then (ms): it
    /// waits, parked until the reset.
    WorkerLimited(Limit),
    /// It was told its role's directory changed to hold this.
    RoleTold(RoleRead),
    /// It ran `worker done` while it waited for the watch: refused, and
    /// the watch is told.
    DoneRefused {
        at: i64,
    },
    /// A comment for it was made, which it has not seen.
    CommentOwed(Owed),
    /// It has seen these comments: they reached its session, or `worker
    /// done`'s refusal showed them.
    CommentsSeen {
        ids: Vec<Uuid>,
    },
    /// Its background shell waited on this stdin reader past the stall
    /// bound: factorium ends it.
    ReaderEnded(ReaderEnded),
}

/// A worker's status, why, and since when, in ms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub status: Status,
    pub why: Option<String>,
    pub since: i64,
}

impl WorkerEvent {
    /// Where the worker stands after this event, if the event moves it: the
    /// one place a worker's status changes, for the worker and its row.
    pub fn standing(&self) -> Option<Standing> {
        let (status, why, since) = match self {
            WorkerEvent::WorkerStarted(st) => (Status::Working, None, st.at),
            WorkerEvent::LandingAsked { at } => (Status::Landing, None, *at),
            WorkerEvent::FinishAsked { evidence, at } => (Status::Finishing, Some(evidence.clone()), *at),
            WorkerEvent::LandingRed { why, at, .. } => (Status::Working, Some(why.clone()), *at),
            WorkerEvent::WorkerLanded { at, .. } => (Status::Ended, Some("landed".into()), *at),
            WorkerEvent::WorkerWaits { why, at, .. } => (Status::Waiting, Some(why.clone()), *at),
            WorkerEvent::WorkerResumed { at } => (Status::Working, None, *at),
            WorkerEvent::WorkerEnded { why, at } => (Status::Ended, Some(why.clone()), *at),
            WorkerEvent::WorkerLimited(l) => (
                Status::Waiting,
                Some(format!("its engine is at its limit, parked until it resets at {} (ms): {}", l.until, l.said)),
                l.at,
            ),
            _ => return None,
        };
        Some(Standing { status, why, since })
    }
}

pub struct Workers;

impl Aggregate for Workers {
    const NAME: &'static str = "worker";
    type State = Worker;
    type Event = WorkerEvent;

    fn evolve(s: &mut Worker, event: WorkerEvent) {
        if let Some(Standing { status, why, since }) = event.standing() {
            (s.status, s.why, s.since, s.since_awake, s.done_refused, s.observed) =
                (status, why, since, None, None, false);
            // A change of status ends a declared wait or a limit. Only
            // Unpark ends a park behind the issue's waits.
            s.wait = s.wait.changed(status, None);
        }
        match event {
            WorkerEvent::WorkerStarted(started) => {
                s.since_awake = started.awake_at;
                s.started = Some(*started);
            }
            WorkerEvent::LandingRed { tip, moved, .. } => {
                s.red_tip = tip;
                if moved {
                    s.moved_reds += 1;
                } else {
                    (s.reds, s.moved_reds) = (s.reds + 1, 0);
                }
            }
            WorkerEvent::WorkerLanded { commit, .. } => s.landed = Some(commit),
            WorkerEvent::WorkerWaits { observed, .. } => {
                (s.over_since, s.over_since_awake, s.quiet, s.quiet_awake, s.observed) =
                    (None, None, None, None, observed)
            }
            WorkerEvent::WorkerResumed { .. } => {
                (s.reds, s.red_tip, s.moved_reds, s.quiet, s.quiet_awake) = (0, None, 0, None, None)
            }
            WorkerEvent::WorkerParked | WorkerEvent::ParkedBehind { .. } => {
                s.wait = Waiting::at(s.status, s.wait.declared().cloned(), true);
            }
            WorkerEvent::WorkerUnparked => s.wait = Waiting::at(s.status, s.wait.declared().cloned(), false),
            WorkerEvent::WentQuiet { screen, at, awake_at } => {
                (s.quiet, s.quiet_awake) = (Some((screen, at)), awake_at)
            }
            WorkerEvent::Stirred => (s.quiet, s.quiet_awake) = (None, None),
            WorkerEvent::WentOver { at, awake_at } => (s.over_since, s.over_since_awake) = (Some(at), awake_at),
            WorkerEvent::CameUnder => (s.over_since, s.over_since_awake) = (None, None),
            WorkerEvent::HeavyHeld => s.heavy = true,
            WorkerEvent::HeavyFreed { at, awake_at } => {
                (s.heavy, s.freed_at, s.freed_awake) = (false, Some(at), awake_at)
            }
            WorkerEvent::Spent(tokens) => s.spent = Some(tokens),
            WorkerEvent::WaitDeclared(d) => s.wait = s.wait.changed(s.status, Some(d)),
            WorkerEvent::WaitEnded => s.wait = s.wait.changed(s.status, None),
            WorkerEvent::WorkerLimited(l) => (s.wait, s.limit) = (Waiting::Limited { until: l.until }, Some(l)),
            WorkerEvent::RoleTold(read) => s.role_told = Some(read),
            WorkerEvent::DoneRefused { at } => s.done_refused = Some(at),
            WorkerEvent::CommentOwed(o) => s.owed.push(o),
            WorkerEvent::CommentsSeen { ids } => s.owed.retain(|o| !ids.contains(&o.id)),
            WorkerEvent::ReaderEnded(r) => s.readers_ended.push(r),
            _ => {}
        }
    }

    fn ending(kind: &str) -> bool {
        matches!(kind, "WorkerLanded" | "WorkerEnded")
    }
}

/// Which worker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Of {
    pub worker: Uuid,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Start {
    pub worker: Uuid,
    pub started: Started,
}

command!(StartWorker, "worker.start", Workers, Start, |p| p.worker, |s, p, now| {
    if s.started.is_some() {
        return no("started", "this worker started already");
    }
    let mut started = p.started.clone();
    started.at = now.0;
    Ok(vec![WorkerEvent::WorkerStarted(Box::new(started))])
});

fn live(s: &Worker) -> Result<(), Rejection> {
    match (&s.started, s.status) {
        (None, _) => no("no_worker", "no such worker"),
        (_, Status::Ended) => no("ended", "the worker has ended"),
        _ => Ok(()),
    }
}

/// Defines a command on one worker, whose params carry `worker`.
macro_rules! on_worker {
    ($command:ident, $name:literal, $params:ty, |$s:ident, $p:ident, $now:ident| $decide:expr) => {
        command!($command, $name, Workers, $params, |p| p.worker, |$s, $p, $now| $decide);
    };
}

/// Whether it may hand in (`done`, with a landing or without): working,
/// or waiting on what its handing in disproves: a wait an observation of
/// its session decided ([`Worker::observed`]), or its engine's limit. A
/// wait about its work (it escalated, red twice), or one parked behind
/// its issue's blockers, is the watch's to end.
pub fn hands_in(s: &Worker) -> bool {
    match s.status {
        Status::Working => true,
        Status::Waiting => (s.observed && s.wait == Waiting::Watch) || matches!(s.wait, Waiting::Limited { .. }),
        _ => false,
    }
}

/// Why `worker done` is refused while its worker waits for the watch, and
/// what the worker does then: what the refusal says and help names.
pub const DONE_WHILE_WAITING: &str = "you wait for the watch (you escalated, or your landing was red twice, \
    or a word for you did not reach you), so done is refused until the watch sets you working. The watch \
    is told you ran done, as a round of its own: stop here, it answers in this terminal, and then you run \
    done again. To tell it more, `factorium worker escalate \"<what>\"`";

/// Refused while it is owed a comment: decided with the hand-in itself, so
/// no comment is owed between the two.
fn all_seen(s: &Worker) -> Result<(), Rejection> {
    if s.owed.is_empty() { Ok(()) } else { no("unseen_comments", "your issue has comments you have not seen") }
}

on_worker!(AskLanding, "worker.done", Of, |s, p, now| {
    live(s)?;
    match s.status {
        Status::Landing => Ok(Vec::new()),
        _ if hands_in(s) => {
            all_seen(s)?;
            Ok(vec![WorkerEvent::LandingAsked { at: now.0 }])
        }
        _ => no("waiting", DONE_WHILE_WAITING),
    }
});

// It ran done while it waited for the watch, refused: kept, so the watch's next
// look has it as a finding of its own.
on_worker!(NoteDoneRefused, "worker.done_refused", Of, |s, p, now| {
    live(s)?;
    only(s.status == Status::Waiting && s.done_refused.is_none(), WorkerEvent::DoneRefused { at: now.0 })
});

// It asks to finish without a landing: its issue's work changes no code
// (a publish, a measurement), and `why` is the evidence that closes it.
on_worker!(AskFinish, "worker.finish", Because, |s, p, now| {
    live(s)?;
    if p.why.trim().is_empty() {
        return no("no_evidence", "say what you did and how you verified it: it closes your issue");
    }
    match s.status {
        _ if hands_in(s) => {}
        Status::Waiting => return no("waiting", DONE_WHILE_WAITING),
        _ => return no("not_working", "only a working worker finishes"),
    }
    all_seen(s)?;
    Ok(vec![WorkerEvent::FinishAsked { evidence: p.why.clone(), at: now.0 }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Owe {
    pub worker: Uuid,
    pub id: Uuid,
    pub text: String,
    /// Refused once it has handed in.
    pub unless_landing: bool,
}

/// Why `issue comment --unless-landing` is refused once the worker handed in.
pub const LANDING: &str = "its worker has handed in: it is landing and takes no more work, so file a new issue";

// A comment is for it, whether or not it is recorded started yet.
on_worker!(OweComment, "worker.owe_comment", Owe, |s, p, now| {
    if p.text.trim().is_empty() {
        return no("no_text", "a comment needs text");
    }
    if p.unless_landing && matches!(s.status, Status::Landing | Status::Finishing) {
        return no("landing", LANDING);
    }
    Ok(vec![WorkerEvent::CommentOwed(Owed { id: p.id, text: p.text.clone(), early: s.started.is_none() })])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saw {
    pub worker: Uuid,
    pub ids: Vec<Uuid>,
}

on_worker!(SeeComments, "worker.saw_comments", Saw, |s, p, now| {
    only(s.owed.iter().any(|o| p.ids.contains(&o.id)), WorkerEvent::CommentsSeen { ids: p.ids.clone() })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Because {
    pub worker: Uuid,
    pub why: String,
}

/// What kind of red a landing was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedKind {
    /// Its branch does not merge onto the proving tip.
    NoMerge,
    /// The fast gate is red on the merge.
    GateRed,
    /// The fast gate ran past its limit on the merge.
    PastLimit,
    /// The fast gate is red on a merge whose only conflicts were records
    /// the gate regenerates, taken from proving's copy.
    Regenerated,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Red {
    pub worker: Uuid,
    pub why: String,
    pub kind: RedKind,
    /// The files it names: those that conflict, or the regenerated records taken.
    pub files: Vec<String>,
    /// The proving tip its branch did not merge onto; `None`: the gate was red.
    pub tip: Option<String>,
    /// Proving moved since the last red's tip, which its branch holds.
    pub moved: bool,
    /// At most this many reds in a row are let off as moved (`moved_reds_max`).
    pub moved_max: u32,
}

impl Red {
    /// Whether this red does not count: its branch does not merge onto a
    /// tip newer than the last red's, which it holds, and the last red was
    /// one onto a tip too; within `moved_max` of these in a row.
    fn moved(&self, s: &Worker) -> bool {
        self.tip.is_some() && s.red_tip.is_some() && self.moved && s.moved_reds < self.moved_max
    }
}

/// Refused unless the worker is live and landing.
fn landing(s: &Worker) -> Result<(), Rejection> {
    live(s)?;
    if s.status == Status::Landing { Ok(()) } else { no("not_landing", "the worker is not landing") }
}

// A red landing: back to work, or, the second in a row, to the watch.
// One that does not merge because proving moved again is not the second.
on_worker!(RedLanding, "worker.red", Red, |s, p, now| {
    landing(s)?;
    let moved = p.moved(s);
    let (kind, files) = (Some(p.kind), p.files.clone());
    let mut events =
        vec![WorkerEvent::LandingRed { why: p.why.clone(), at: now.0, tip: p.tip.clone(), moved, kind, files }];
    if !moved && s.reds + 1 >= 2 {
        let why = format!("red twice in a row: {}", p.why);
        events.push(WorkerEvent::WorkerWaits { why, at: now.0, observed: false });
    }
    Ok(events)
});

/// A commit or tip SHA recorded on `worker` (its landing commit, or the proving tip checked).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct At {
    pub worker: Uuid,
    pub sha: String,
}

on_worker!(GreenLanding, "worker.landed", At, |s, p, now| {
    landing(s)?;
    Ok(vec![WorkerEvent::WorkerLanded { commit: p.sha.clone(), at: now.0 }])
});

// The worker waits for the watch: it escalated, or it failed.
on_worker!(Wait, "worker.wait", Because, |s, p, now| {
    live(s)?;
    only(s.status != Status::Waiting, WorkerEvent::WorkerWaits { why: p.why.clone(), at: now.0, observed: false })
});

// The watch sends a waiting worker back to work; one working within a
// wait it declared, the wait is over.
on_worker!(Resume, "worker.resume", Of, |s, p, now| {
    live(s)?;
    Ok(match s.status {
        Status::Waiting => vec![WorkerEvent::WorkerResumed { at: now.0 }],
        Status::Working if s.wait.declared().is_some() => vec![WorkerEvent::WaitEnded],
        _ => Vec::new(),
    })
});

// Its issue was blocked: its worker is parked behind what its issue waits
// for, waiting now or working, to go back once it is idle (it waits, is in
// a wait it declared, or sits at its prompt, its turn ended) and all of that
// is met.
on_worker!(Park, "worker.park", Because, |s, p, now| {
    let why = p.why.clone();
    only(s.started.is_some() && s.status != Status::Ended && !s.wait.parked(), WorkerEvent::ParkedBehind { why })
});

// Waiting its turn, its branch merges onto the proving tip.
on_worker!(NoteMergeChecked, "worker.merge_checked", At, |s, p, now| {
    landing(s)?;
    Ok(vec![WorkerEvent::MergeChecked { tip: p.sha.clone() }])
});

// What a parked worker's issue waited for is met, or its engine's limit
// reset: it is no longer parked, whether or not its restart reaches it.
on_worker!(Unpark, "worker.unpark", Of, |s, p, now| only(s.wait.parked(), WorkerEvent::WorkerUnparked));

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Closed {
    pub worker: Uuid,
    /// Why its terminal is not closed; `None`: the backend no longer lists it.
    pub failed: Option<String>,
}

// How closing its terminal went. Recorded before it ends: an ended worker
// takes no more commands.
on_worker!(NoteClosed, "worker.closed", Closed, |s, p, now| {
    if s.started.is_none() {
        return no("no_worker", "no such worker");
    }
    Ok(vec![WorkerEvent::SessionClosed { failed: p.failed.clone() }])
});

on_worker!(EndWorker, "worker.end", Because, |s, p, now| {
    live(s)?;
    Ok(vec![WorkerEvent::WorkerEnded { why: p.why.clone(), at: now.0 }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Declare {
    pub worker: Uuid,
    pub why: String,
    /// How long it waits, in ms; held to [`DECLARED_MAX_MS`].
    pub for_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

// A working worker declares a wait on a long command of its own: its
// silence is not found until the bound, held to [`DECLARED_MAX_MS`].
on_worker!(DeclareWait, "worker.declare_wait", Declare, |s, p, now| {
    live(s)?;
    if s.status != Status::Working {
        return no("not_working", "only a working worker declares a wait");
    }
    if p.why.trim().is_empty() {
        return no("no_reason", "say what you wait for");
    }
    if p.for_ms <= 0 {
        return no("no_bound", "say until when: a duration past now");
    }
    let bound = p.for_ms.min(DECLARED_MAX_MS);
    let until = now.0 + bound;
    let awake_until = p.awake.map(|a| a + bound);
    Ok(vec![WorkerEvent::WaitDeclared(Declared { why: p.why.clone(), at: now.0, until, awake_until })])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Spend {
    pub worker: Uuid,
    pub tokens: Tokens,
}

// What its session spent, as its session files say. Recorded before it
// ends: an ended worker takes no more commands.
on_worker!(NoteSpent, "worker.spent", Spend, |s, p, now| {
    live(s)?;
    Ok(vec![WorkerEvent::Spent(p.tokens)])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TellRole {
    pub worker: Uuid,
    pub read: RoleRead,
}

// It was told its role changed to hold this: told once per change.
on_worker!(NoteRoleTold, "worker.role_told", TellRole, |s, p, now| {
    live(s)?;
    only(s.role_known().is_none_or(|k| k.hash != p.read.hash), WorkerEvent::RoleTold(p.read.clone()))
});
