//! The heavy-command queue of resources, whose rules
//! docs/adr/0010-admission-and-the-heavy-queue.md and
//! docs/adr/0011-resources-queue-shortest-hold-first.md hold:
//! its stream, its entries, who asked each ([`Asker`]) and what it asks,
//! each resource's line and why one waits, and the room the host's reading
//! leaves ([`Reading`]): admission holds none of it (ADR 0058). The start
//! rule: [`queue`].

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::declared::Kind;
use crate::settings::{Setting, Settings, Time};
use crate::start;
use crate::worker::Status;
use crate::{command, id, no};

pub mod queue;
mod seen;
use queue::{Held, Holds, Room};
pub use seen::{GIVEN_BACK_SHOWN, Seen};

pub fn queue_id() -> Uuid {
    id("heavy")
}

/// The version of the rules this binary asks under: its own, which a cut sets.
pub const RULES: &str = env!("CARGO_PKG_VERSION");

/// Whether rules `a` are older than rules `b`: versions compared part by part.
pub fn older(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(a) < parts(b)
}

/// A proving line's heavy command: a gate of a kind, or its cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineJob {
    Gate(Kind),
    Cut,
}

impl LineJob {
    /// The label of this job of `checkout`, as an entry's `what` shows it:
    /// `fast gate of web`, `cut of web`; a worker's gate, `fast gate of web#1`.
    pub fn label(self, checkout: &str) -> String {
        match self {
            LineJob::Gate(kind) => format!("{} gate of {checkout}", crate::named(kind)),
            LineJob::Cut => format!("cut of {checkout}"),
        }
    }
}

/// Who asked for an entry, one kind each: the queue's order, its halt,
/// doctor's "a landing's gate runs" and `spent`'s grouping match on it, and an
/// entry's `what` is only its command's label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Asker {
    /// A proving line's move of `checkout`: its gate of a kind, or its cut.
    /// Past `bound_at` (a hold bound before the move falls due however busy
    /// its checkout is), it goes ahead of those that give way.
    Line { checkout: String, job: LineJob, bound_at: Option<i64> },
    /// A line's fast gate of `worker`'s landing: no entry of the worker's
    /// own (it holds no worker's silence clock), but its issue's.
    Landing { checkout: String, worker: Uuid, bound_at: Option<i64> },
    /// A command run by hand (`worker exclusive`), or the `gate` of a
    /// worker's worktree: by `worker`, none outside a worker's session.
    Worker { worker: Option<Uuid>, gate: bool },
    /// A worker's hold across commands (`worker hold`), for `hold_for` ms by
    /// its declaration: once granted, it outlives its waiter until `worker
    /// release` or its worker ends; never cut short before then, past it a
    /// finding. It starts only inside its daily `window`, if it names one.
    Hold { worker: Uuid, hold_for: i64, window: Option<Window> },
    /// A program of the owner's that is not a worker (`heavy run`): it
    /// yields to a line move past its bound as a worker's does.
    Program,
    /// `checkout`'s idle work.
    Idle { checkout: String },
}

impl Default for Asker {
    fn default() -> Asker {
        Asker::Worker { worker: None, gate: false }
    }
}

impl Asker {
    /// The worker whose own entry it is: its command's, or its hold's.
    pub fn worker(&self) -> Option<Uuid> {
        match self {
            Asker::Worker { worker, .. } => *worker,
            Asker::Hold { worker, .. } => Some(*worker),
            _ => None,
        }
    }

    /// The worker it is of: its own entry's, or the one whose landing it gates.
    pub fn of(&self) -> Option<Uuid> {
        match self {
            Asker::Landing { worker, .. } => Some(*worker),
            _ => self.worker(),
        }
    }

    /// Whether a line move past its bound goes ahead of it: a worker's or a program's.
    pub fn yields(&self) -> bool {
        self.worker().is_some() || *self == Asker::Program
    }

    /// When the line move it is for passes its bound, ms, if it is one.
    pub fn bound_at(&self) -> Option<i64> {
        match self {
            Asker::Line { bound_at, .. } | Asker::Landing { bound_at, .. } => *bound_at,
            _ => None,
        }
    }

    /// How long a hold declared it holds, ms; none: it is a command.
    pub fn hold_for(&self) -> Option<i64> {
        match self {
            Asker::Hold { hold_for, .. } => Some(*hold_for),
            _ => None,
        }
    }

    /// The daily window it starts in, a hold's.
    pub fn window(&self) -> Option<Window> {
        match self {
            Asker::Hold { window, .. } => *window,
            _ => None,
        }
    }

    /// Who asks for it, as the owner reads it: who keeps asking until it starts.
    pub fn shown(&self) -> String {
        match (self, self.line(), self.of()) {
            (Asker::Idle { checkout }, ..) => format!("the daemon's tick, for {checkout}'s idle work"),
            (_, Some((checkout, job)), _) => format!("the daemon's tick, for the {}", job.label(checkout)),
            (_, _, Some(w)) => format!("worker {w}"),
            _ => "a program or a `worker exclusive` run outside a worker".into(),
        }
    }

    /// Whether it is a landing's gate.
    pub fn lands(&self) -> bool {
        matches!(self, Asker::Landing { .. })
    }

    /// The line move it is, of which checkout: a landing's gate is its line's fast gate.
    pub fn line(&self) -> Option<(&str, LineJob)> {
        match self {
            Asker::Line { checkout, job, .. } => Some((checkout, *job)),
            Asker::Landing { checkout, .. } => Some((checkout, LineJob::Gate(Kind::Fast))),
            _ => None,
        }
    }

    /// Whether it runs a gate, a line's or a worker's.
    pub fn gates(&self) -> bool {
        match self {
            Asker::Worker { gate, .. } => *gate,
            _ => matches!(self.line(), Some((_, LineJob::Gate(_)))),
        }
    }
}

/// An entry: what its asker asked, and where it stands in the line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub ask: Ask,
    pub queued_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_awake: Option<i64>,
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_awake: Option<i64>,
    /// The session the running step runs in, once its waiter noted it:
    /// every process the step started, wherever it moved, so ending the
    /// entry from another process ends them all.
    pub session: Option<u32>,
    /// When that session's leader started, as [`Runs::began`] notes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_began: Option<i64>,
    /// A worker's hold given back while its own commands still ran inside
    /// it: it ends when the last of them ends, and covers no new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub releasing: Option<Releasing>,
    /// The host's readings at its start, once started.
    #[serde(flatten)]
    pub load: Loads,
    /// Each time the queue began holding it for another kind of reason, while it waited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldFrom>,
}

/// When the queue began holding a waiting entry for a kind of reason: it
/// held it so until the next, or its start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldFrom {
    pub at: i64,
    pub kind: Held,
    /// Why, as [`Queue::held_back`] said it then: `behind `cut of web`, a line move past its
    /// bound`. Empty: held before whys were kept, before 2026-12-13.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

impl HeldFrom {
    /// Whether a hold of `kind` for `why` is another than this one: another kind, or behind
    /// another entry. A reading's numbers change at every ask, and are not another hold.
    fn shifts(&self, kind: Held, why: &str) -> bool {
        self.kind != kind || (kind == Held::Behind && self.why != why)
    }
}

/// The host's reading as the heavy queue keeps it with a run ([`start::Reading`]):
/// its load (the last minute's load average, in percent of the cores) and
/// the CPU's busy share, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLoad {
    pub load: u64,
    pub cpu_busy: u64,
}

impl From<&start::Reading> for HostLoad {
    fn from(r: &start::Reading) -> HostLoad {
        HostLoad { load: r.load, cpu_busy: r.cpu_busy }
    }
}

/// The host's readings around an entry's run: at its start, and whether
/// that start came past `memory_used_max_mib`, once the oldest had waited out
/// `queue_wait_bound` with nothing holding the host; and at its end. Kept
/// with the entry while it runs, and with its run in the tracker's
/// `heavy_runs` after.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Loads {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_load: Option<HostLoad>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waited_out: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_load: Option<HostLoad>,
}

/// The CPU time a heavy command's steps took, and how long they ran, ms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub cpu_ms: u64,
    pub took_ms: u64,
}

/// How many of a command's last runs its cost is learned from.
pub const LEARNS_FROM: usize = 5;

/// The cost of a command with no run to learn it from: 4 cores, in
/// hundredths of one.
const COST_UNKNOWN: u64 = 400;

/// The cost of a command whose last runs took `runs`, in hundredths of a
/// core: their CPU time over their time, so a run that ended at once weighs
/// little; none: no run to learn it from.
pub fn cost(runs: &[Used]) -> Option<u64> {
    let sum = |of: fn(&Used) -> u64| runs.iter().map(of).sum::<u64>();
    (sum(|u| u.cpu_ms) * 100).checked_div(sum(|u| u.took_ms))
}

/// How long a command's runs take at most, at their 90th percentile, for it
/// to pass the line: 30 s, ms
/// (docs/adr/0061-a-short-command-passes-the-heavy-line.md).
pub const SHORT_MS: u64 = 30_000;

/// Whether a command whose last runs took `runs` is short: [`LEARNS_FROM`]
/// of them measured, the 90th percentile of their time (nearest rank) under
/// [`SHORT_MS`]. With fewer it is not: nothing says it is short.
pub fn short(runs: &[Used]) -> bool {
    let mut took: Vec<u64> = runs.iter().map(|u| u.took_ms).collect();
    took.sort_unstable();
    let rank = (took.len() * 9).div_ceil(10);
    took.len() >= LEARNS_FROM && took.get(rank.saturating_sub(1)).is_some_and(|p90| *p90 < SHORT_MS)
}

/// How a hold given back while its worker's own commands ran inside it
/// ends, once the last of them ends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Releasing {
    /// Given back by factorium, not by its worker, and why.
    pub gone: Option<String>,
}

/// A daily window, in the host's local time as it was asked: the minutes
/// of the day it opens and closes at (it may pass midnight), and the host's
/// offset from UTC then, minutes east.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub from: u32,
    pub to: u32,
    pub offset: i32,
}

const DAY_MIN: i64 = 24 * 60;

impl Window {
    /// How long it has been open at `now`, ms; none: it is closed.
    pub fn open_for(&self, now: i64) -> Option<i64> {
        self.opens_at(now).is_none().then(|| self.since_opening(now))
    }

    /// When it next opens after `now`, ms; none while it is open.
    pub fn opens_at(&self, now: i64) -> Option<i64> {
        let since = self.since_opening(now);
        (since >= self.len()).then(|| now + DAY_MIN * 60_000 - since)
    }

    /// When it closes after `now`, ms; none while it is closed.
    pub fn closes_at(&self, now: i64) -> Option<i64> {
        self.open_for(now).map(|since| now - since + self.len())
    }

    /// How long it stays open, ms.
    fn len(&self) -> i64 {
        (i64::from(self.to) - i64::from(self.from)).rem_euclid(DAY_MIN) * 60_000
    }

    /// How long since it last opened at `now`, ms.
    fn since_opening(&self, now: i64) -> i64 {
        (now + i64::from(self.offset - self.from as i32) * 60_000).rem_euclid(DAY_MIN * 60_000)
    }

    /// As the owner names it: `22:00-07:00`.
    pub fn shown(&self) -> String {
        let hm = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
        format!("{}-{}", hm(self.from), hm(self.to))
    }
}

impl Entry {
    /// Whether it is a worker's hold across commands.
    pub fn is_hold(&self) -> bool {
        matches!(self.ask.asker, Asker::Hold { .. })
    }

    /// The resources it asks for: [`HOST`] when it names none.
    pub fn asks(&self) -> Vec<&str> {
        if self.ask.resources.is_empty() { vec![HOST] } else { self.ask.resources.iter().map(String::as_str).collect() }
    }

    /// Whether it asks for resource `name`.
    pub fn asks_for(&self, name: &str) -> bool {
        self.asks().contains(&name)
    }

    /// Drops from `given_back` what its worker lost and this entry asks for: the worker has the
    /// resource again, or waits for it, so nothing is left to do for them.
    fn answers(&self, given_back: &mut Vec<GivenBack>) {
        let worker = self.ask.asker.worker();
        given_back.retain(|g| worker.is_none() || g.worker != worker || !self.asks_for(&g.resource));
    }

    /// Whether it waits outside the window it named at `now`.
    pub fn outside(&self, now: i64) -> bool {
        self.started_at.is_none() && self.ask.asker.window().is_some_and(|w| w.open_for(now).is_none())
    }

    /// Until when it declared it holds, ms, once started.
    pub fn until(&self) -> Option<i64> {
        Some(self.started_at?.saturating_add(self.ask.asker.hold_for()?))
    }

    /// As a finding names it, so the watch can take it off: `what` and its id.
    pub fn named(&self) -> String {
        format!("`{}` (entry {})", self.ask.what, self.ask.id)
    }

    /// The CPU it is read to take, in hundredths of a core.
    fn cost(&self) -> u64 {
        self.ask.cost.unwrap_or(COST_UNKNOWN)
    }

    /// Since when it waits in the line at `now`, ms: when it was queued, or,
    /// with a window, as that opened, if later.
    fn joined(&self, now: i64) -> i64 {
        let opened = self.ask.asker.window().and_then(|w| w.open_for(now)).map(|open| now - open);
        opened.map_or(self.queued_at, |o| o.max(self.queued_at))
    }
}

/// The resource every heavy command asked for before resources were named:
/// the host's load, by the `room` rule.
pub const HOST: &str = "host";

/// A resource's capacity rule: what varies from one kind of resource to
/// another, and nothing else does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// As many as the host's readings have room for, by each one's cost.
    Room,
    /// At most this many holders.
    Slots(u64),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Queue {
    pub entries: Vec<Entry>,
    /// The rules of the daemon that runs: older ones may not start.
    pub rules: String,
    /// The places of entries that left unstarted, kept for their askers.
    pub left: Vec<Left>,
    /// The slots of each named resource, as the host's settings declared it
    /// when an entry last asked for it.
    pub slots: BTreeMap<String, u64>,
    /// The named resources given back because their holder died or its worker ended,
    /// until that worker queues, starts or ends a command or hold of its own on the resource.
    pub given_back: Vec<GivenBack>,
    /// The urgent issues that halt it (`web#3`), as the tick last found
    /// them ([`crate::issue::halts`]): while any does, a worker's or a
    /// program's command not urgent that runs is cut short once an urgent
    /// entry waits with no room for what it holds ([`Queue::ends`]). None
    /// is passed over for it: the line puts the urgent first. A line
    /// move's is never cut short: it delivers work already done, and its
    /// gate is short.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub halt: Vec<String>,
    /// The live workers of those issues: their entries are urgent however they were queued.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub halt_for: Vec<Uuid>,
    /// The named resources whose probe failed at the last tick, by name: an
    /// entry asking for one is passed over until it is up again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub down: BTreeMap<String, Down>,
    /// The version the daemon drains to swap to, while that holds landings
    /// ([`crate::daemon::HeldSwap::holds_landings`]): a landing's gate is passed over until it swapped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap: Option<String>,
}

/// A named resource down: its probe failed (`settings --resource --probe`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Down {
    /// When its probe first failed in this episode, ms.
    pub since: i64,
    /// What its probe last said.
    pub why: String,
    /// How many of its probes have failed in a row, up to [`PROBES_BEFORE_REPAIR`]: its repair
    /// waits for that many. A record from before the count was kept reads as one.
    #[serde(default = "one_failed")]
    pub failed: u32,
    /// Its repair, once one started in this episode: one at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<Repair>,
}

/// How many probes in a row fail before a down resource's repair starts: one probe past its
/// limit does not tell a busy host from a dead VM, and a repair of a Docker only slow ends every
/// container on the host. A passing probe makes it up and starts the count again.
pub const PROBES_BEFORE_REPAIR: u32 = 3;

fn one_failed() -> u32 {
    1
}

impl Down {
    /// Down from now, for `why`: its first failed probe.
    pub fn new(since: i64, why: String) -> Down {
        Down { since, why, failed: 1, repair: None }
    }

    /// Its probe failed again, saying `why`: counted up to [`PROBES_BEFORE_REPAIR`], so a long
    /// episode records no change each tick.
    pub fn failed_again(&mut self, why: String) {
        self.why = why;
        self.failed = (self.failed + 1).min(PROBES_BEFORE_REPAIR);
    }

    /// Whether enough probes in a row have failed for its repair.
    pub fn repair_due(&self) -> bool {
        self.failed >= PROBES_BEFORE_REPAIR
    }

    /// Whether it has been down `bound` ms or longer at `now` (`down_bound`): work that does not
    /// ask for it through the heavy queue may need it, so it is repaired and named with nobody
    /// asking.
    pub fn overdue(&self, now: i64, bound: i64) -> bool {
        now - self.since >= bound
    }
}

/// A down resource's repair: when it started, and how it ended once it did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Repair {
    pub at: i64,
    /// Ended: whether it exited 0, and the last of what it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<(bool, String)>,
}

/// A named resource given back by factorium, not by its holder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GivenBack {
    pub resource: String,
    pub entry: Uuid,
    pub what: String,
    pub worker: Option<Uuid>,
    /// Why: its waiter died, or its worker ended.
    pub why: String,
    /// When, ms.
    pub at: i64,
}

/// A resource as the queue holds it: its rule, its holders and those
/// waiting for it, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    pub name: String,
    pub rule: Rule,
    pub holders: Vec<Holding>,
    pub waiting: Vec<Holding>,
}

/// An entry holding a resource, or waiting for it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Holding {
    pub entry: Uuid,
    pub what: String,
    pub worker: Option<Uuid>,
    /// A worker's hold across commands.
    pub hold: bool,
    /// Since when it holds (its start) or waits (its place), ms.
    pub since: i64,
    /// Until when it declared it holds, ms.
    pub until: Option<i64>,
    /// How long it declared it holds, ms: none, a command, read as `hold_default`.
    pub declared: Option<i64>,
    /// The daily window it starts in, `22:00-07:00`.
    pub window: Option<String>,
    /// Waiting, why it is not next: none, it is.
    pub why: Option<String>,
    /// It is an urgent issue's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    /// A hold given back, held until its worker's own commands inside it end.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub releasing: bool,
}

impl From<&Entry> for Holding {
    fn from(e: &Entry) -> Holding {
        let (entry, what, worker) = (e.ask.id, e.ask.what.clone(), e.ask.asker.worker());
        let (hold, until, declared) = (e.is_hold(), e.until(), e.ask.asker.hold_for());
        let (window, why, urgent) = (e.ask.asker.window().map(|w| w.shown()), None, e.ask.urgent);
        let (since, releasing) = (e.started_at.unwrap_or(e.queued_at), e.releasing.is_some());
        Holding { entry, what, worker, hold, since, until, declared, window, why, urgent, releasing }
    }
}

/// The place of a worker's or a program's entry that left the queue
/// unstarted, not taken off by the owner: its asker asking the same command
/// again within the keep bound takes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Left {
    pub what: String,
    pub asker: Asker,
    /// The place it had: when it was queued (or the place it took), ms.
    pub queued_at: i64,
    /// When it left, ms.
    pub left_at: i64,
}

impl Left {
    /// Whether it is the place of the command `what` asked by `asker`.
    fn of(&self, what: &str, asker: &Asker) -> bool {
        self.what == what && self.asker == *asker
    }
}

/// How long a left entry's place is kept at most, whatever the keep bound:
/// so the kept places stay few.
const LEFT_KEPT_MAX: i64 = crate::when::DAY;

impl Queue {
    pub fn running(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.started_at.is_some())
    }

    pub fn waiting(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.started_at.is_none())
    }

    /// The entry `id`, waiting or running.
    pub fn entry(&self, id: Uuid) -> Option<&Entry> {
        self.entries.iter().find(|e| e.ask.id == id)
    }

    /// `change` done to the entry `id`, if it is queued still.
    fn change(&mut self, id: Uuid, change: impl FnOnce(&mut Entry)) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.ask.id == id) {
            change(e)
        }
    }

    /// The capacity rule of resource `name`: [`HOST`]'s is room, a named
    /// one's its slots (one, if no ask declared them).
    pub fn rule(&self, name: &str) -> Rule {
        if name == HOST { Rule::Room } else { Rule::Slots(self.slots.get(name).copied().unwrap_or(1)) }
    }

    /// Whether `e` asks for `name` inside its worker's own hold of it: the
    /// hold holds it, so the command takes no slot of its own. A releasing
    /// hold covers only those that run inside it already.
    fn covered(&self, e: &Entry, name: &str) -> bool {
        !e.is_hold()
            && e.ask.asker.worker().is_some()
            && self.running().any(|h| {
                h.is_hold()
                    && h.ask.asker.worker() == e.ask.asker.worker()
                    && h.asks_for(name)
                    && (h.releasing.is_none() || e.started_at.is_some())
            })
    }

    /// The worker's own commands running inside the running hold `h`: those
    /// asking for anything it holds.
    pub fn inside<'a>(&'a self, h: &'a Entry) -> impl Iterator<Item = &'a Entry> {
        let of = move |e: &&Entry| {
            h.is_hold()
                && h.started_at.is_some()
                && !e.is_hold()
                && e.ask.asker.worker() == h.ask.asker.worker()
                && e.asks().iter().any(|r| h.asks_for(r))
        };
        self.running().filter(of)
    }

    /// Whether `e` needs a place of its own on `name`'s line.
    fn contends(&self, e: &Entry, name: &str) -> bool {
        e.asks_for(name) && !self.covered(e, name)
    }

    /// The running entries holding `name`, but commands inside their worker's hold of it.
    pub fn holders(&self, name: &str) -> impl Iterator<Item = &Entry> {
        self.running().filter(move |e| self.contends(e, name))
    }

    /// The resource the waiting `e` asks for whose slots are all held, if
    /// one is: it waits for that one, and is passed over in every queue, so
    /// it never holds one resource while it waits for another.
    pub fn full_for<'e>(&self, e: &'e Entry) -> Option<&'e str> {
        e.started_at.is_none().then(|| e.asks().into_iter().find(|r| self.full(e, r))).flatten()
    }

    /// The down resource the waiting `e` asks for, if one is.
    pub fn down_for<'q>(&'q self, e: &Entry) -> Option<(&'q str, &'q Down)> {
        let down = |r: &str| self.down.get_key_value(r).map(|(n, d)| (n.as_str(), d));
        e.started_at.is_none().then(|| e.asks().into_iter().find_map(down)).flatten()
    }

    /// The version whose swap the waiting `e` waits for, if it does: a landing's gate, while the daemon drains.
    pub fn swap_for(&self, e: &Entry) -> Option<&str> {
        self.swap.as_deref().filter(|_| e.started_at.is_none() && e.ask.asker.lands())
    }

    /// The waiting entries that need the named resource `name` at `now`: those asking for it, but
    /// one outside its window. A down one is repaired only for them.
    pub fn asking(&self, name: &str, now: i64) -> impl Iterator<Item = &Entry> {
        self.waiting().filter(move |e| e.asks_for(name) && !e.outside(now))
    }

    /// Whether the down resource `name`, `d`, is wanted back at `now`: an entry waiting asks for it
    /// ([`Queue::asking`]), or it is [`Down::overdue`] past `bound` ms. Its repair runs only while
    /// it is, and nothing holds it; doctor names it while it is, or it is held.
    pub fn wanted(&self, name: &str, d: &Down, now: i64, bound: i64) -> bool {
        self.asking(name, now).next().is_some() || d.overdue(now, bound)
    }

    /// Who holds resource `name`, each as [`Entry::named`].
    pub fn held_by(&self, name: &str) -> String {
        self.holders(name).map(Entry::named).collect::<Vec<_>>().join(", ")
    }

    /// Whether named resource `name`'s slots are all held, for `e`: none
    /// is, inside its worker's hold of it, nor ever [`HOST`].
    fn full(&self, e: &Entry, name: &str) -> bool {
        match self.rule(name) {
            Rule::Slots(n) => !self.covered(e, name) && self.holders(name).count() as u64 >= n,
            Rule::Room => false,
        }
    }

    /// Whether each named resource of `slots` is up with a slot free.
    pub fn free(&self, slots: &BTreeMap<String, u64>) -> bool {
        slots.iter().all(|(name, n)| !self.down.contains_key(name) && (self.holders(name).count() as u64) < *n)
    }

    /// Why the waiting `e` is passed over in every queue at `now`, if it
    /// is: it waits under replaced rules (factorium#241), for the daemon's
    /// swap, for a down or full resource, or for its window. Urgent issues pass none over
    /// (ADR 0015, 2026-11-27): the line puts their entries first, and with none
    /// of them waiting the rest start by the ordinary order and room.
    fn passed_over(&self, e: &Entry, now: i64) -> Option<Holds> {
        if self.stale(e) {
            return Some((
                Held::Stale,
                format!("it asks under the rules of {}, which {} replaced", e.ask.rules, self.rules),
            ));
        }
        if let Some(to) = self.swap_for(e) {
            return Some((Held::Swap, format!("waits for the daemon's swap to factorium {to}")));
        }
        if let Some((name, d)) = self.down_for(e) {
            return Some((Held::Down, format!("waits for {name}, which is down: {}", d.why)));
        }
        if let Some(name) = self.full_for(e) {
            return Some((Held::Resource, format!("waits for {name}, held by {}", self.held_by(name))));
        }
        let window = e.ask.asker.window().filter(|_| e.outside(now));
        window.map(|w| (Held::Window, format!("waits for its window from {}", &w.shown()[..5])))
    }

    /// The waiting entry queued first in [`HOST`]'s queue at `now`: those
    /// waiting for a full resource wait for it alone, and hold up nothing else.
    pub fn oldest(&self, now: i64) -> Option<&Entry> {
        self.waiting()
            .filter(|e| self.contends(e, HOST) && self.passed_over(e, now).is_none())
            .min_by_key(|e| (e.queued_at, e.ask.id))
    }

    /// Each resource the host's settings now declare (`declared`), [`HOST`],
    /// and each other an entry asks for: its rule, its holders and those
    /// waiting for it at `now`, in the order they start by `order`, each with
    /// why it is not next; then those passed over, oldest first, and why. A
    /// declared one's rule is the declaration's, not the queue's copy (`slots`),
    /// which an ask carries: read from the copy, one declared since the last
    /// ask was missing from `doctor` for minutes on 2026-12-17 though `settings --resource` answered it.
    pub fn resources(
        &self,
        now: i64,
        order: queue::Order,
        declared: &BTreeMap<String, crate::settings::Resource>,
    ) -> Vec<Resource> {
        let mut names: Vec<&str> = self.entries.iter().flat_map(Entry::asks).collect();
        names.extend(declared.keys().map(String::as_str).chain([HOST]));
        names.sort();
        names.dedup();
        // The lines as they stand once a slot is free: waiting for a full one's holders is waiting in its line.
        let whole = self.whole(now, order, |e| self.full_for(e).is_some() || self.passed_over(e, now).is_none());
        let resource = |name: &str| {
            let waits = |e: &Entry| self.full_for(e).is_some_and(|r| r == name) || self.passed_over(e, now).is_none();
            let mine = |e: &&Entry| self.contends(e, name);
            let line: Vec<&Entry> = whole.iter().copied().filter(mine).filter(|e| waits(e)).collect();
            let mut over: Vec<&Entry> = self.waiting().filter(mine).filter(|e| !waits(e)).collect();
            let mut waiting: Vec<Holding> = Vec::new();
            for (i, e) in line.iter().enumerate() {
                let why = match i {
                    0 => self.full_for(e).map(|_| self.passed_over(e, now).map(|(_, why)| why).unwrap_or_default()),
                    _ => Some(behind(line[0], e, now, order)),
                };
                waiting.push(Holding { why, ..Holding::from(*e) });
            }
            over.sort_by_key(|e| (e.queued_at, e.ask.id));
            waiting.extend(
                over.iter().map(|e| Holding { why: self.passed_over(e, now).map(|(_, why)| why), ..Holding::from(*e) }),
            );
            let holders = self.holders(name).map(Holding::from).collect();
            let rule = declared.get(name).map_or_else(|| self.rule(name), |d| Rule::Slots(d.slots));
            Resource { name: name.into(), rule, holders, waiting }
        };
        names.into_iter().map(resource).collect()
    }

    /// The first of the one order at `now`, by `order`: the entry the rest wait behind, if one waits.
    pub fn first(&self, now: i64, order: queue::Order) -> Option<&Entry> {
        self.whole(now, order, |e| self.passed_over(e, now).is_none()).into_iter().next()
    }

    /// The waiting entries in at least one resource's line at `now`, each
    /// with `waits`, in the one order they start by `order`: each resource's
    /// line is this order with only those waiting for it, so any two stand in
    /// the same order on every line they share, and one that waits for
    /// several never waits on itself. Ordered line by line, a landing's gate
    /// jumped ahead on the host but not on a simulator, and it and an older
    /// promotion's gate, each first on one line, both waited: the watch saw
    /// the queue start nothing for 18 min on 2026-12-06. One inside its
    /// worker's hold of all it asks for is in no line, and sets no place.
    fn whole(&self, now: i64, order: queue::Order, waits: impl Fn(&Entry) -> bool) -> Vec<&Entry> {
        let lined = |e: &&Entry| waits(e) && e.asks().into_iter().any(|r| !self.covered(e, r));
        queue::line(self.waiting().filter(lined), now, order)
    }

    /// When the newest of `checkout`'s line moves that run now started, if one runs.
    pub fn started(&self, checkout: &str) -> Option<i64> {
        let of = |e: &&Entry| e.ask.asker.line().is_some_and(|(c, _)| c == checkout);
        self.running().filter(of).filter_map(|e| e.started_at).max()
    }

    /// Whether the line move `job` of `checkout` runs or waits its turn: a landing's gate is its
    /// line's fast gate. One [`Queue::stale`] does not count: the daemon asks for it no more.
    pub fn asked(&self, checkout: &str, job: LineJob) -> bool {
        self.line_entry(checkout, job).is_some()
    }

    /// The entry of the line move `job` of `checkout` that runs or waits its turn, as [`Queue::asked`] counts it.
    pub fn line_entry(&self, checkout: &str, job: LineJob) -> Option<&Entry> {
        self.entries.iter().find(|e| e.ask.asker.line() == Some((checkout, job)) && !self.stale(e))
    }

    /// Whether `id` may start at `now`, by the host's reading `at`: next in
    /// each of its resources' queues by the settings' order, all at once, by
    /// each one's rule — for [`HOST`], whether the CPU the host has free
    /// ([`Reading::room`]) holds its cost and that of those the reading does
    /// not show; for slots, one free. Else why not.
    pub fn may_start(&self, id: Uuid, at: &Reading, now: i64) -> Result<(), String> {
        self.held_back(id, at, now).map_err(|(_, why)| why)
    }

    /// Whether the waiting `id` passes the line at `now`: a short command
    /// asking for [`HOST`] alone, not passed over, while memory and disk hold
    /// no start by the reading `at` ([`start::Reading::holds`]). The CPU's
    /// room holds it not: it is gone before a reading would show it.
    pub fn passes(&self, id: Uuid, at: &Reading, now: i64) -> bool {
        let short = |e: &&Entry| e.ask.id == id && e.ask.short && e.asks() == [HOST];
        at.unheld() && self.waiting().find(short).is_some_and(|e| self.passed_over(e, now).is_none())
    }

    /// [`Queue::may_start`], with the kind of why not.
    pub fn held_back(&self, id: Uuid, at: &Reading, now: i64) -> Result<(), Holds> {
        let not_waiting = || (Held::Behind, "not waiting".to_string());
        let Some(e) = self.waiting().find(|e| e.ask.id == id) else { return Err(not_waiting()) };
        if let Some(why) = self.passed_over(e, now) {
            return Err(why);
        }
        let order = at.settings.order();
        let whole = self.whole(now, order, |w| self.passed_over(w, now).is_none());
        for name in e.asks().into_iter().filter(|r| !self.covered(e, r)) {
            let first = whole.iter().find(|w| self.contends(w, name));
            // Behind another, on any line: whom, and why it goes first. `e` itself stands in it.
            if let Some(n) = first.filter(|n| n.ask.id != id) {
                return Err((Held::Behind, format!("waits for {name} {}", behind(n, e, now, order))));
            }
            if self.rule(name) == Rule::Room {
                self.start_on_host(e, at, now)?;
            }
        }
        Ok(())
    }

    /// With nothing holding the host, the first starts on a calm reading
    /// regardless of room, or once the oldest has waited out the bound.
    /// Otherwise it needs room beside those already running.
    fn start_on_host(&self, first: &Entry, at: &Reading, now: i64) -> Result<(), Holds> {
        if self.holders(HOST).next().is_some() {
            return self.room(at)?.fits(first.cost());
        }
        let waited_out = self.oldest(now).is_some_and(|o| {
            crate::when::awake_elapsed(o.queued_at, o.queued_awake, now, at.awake)
                > at.settings.ms(Time::QueueWaitBound)
        });
        if waited_out { Ok(()) } else { at.calm() }
    }

    /// Whether the host is idle by the reading `at`, or why not: no live
    /// worker of `workers` works (each waits for the watch), the queue holds
    /// nothing asking for [`HOST`], and the host has room.
    pub fn idle(&self, workers: &[Status], at: &Reading) -> Result<(), String> {
        working(workers)?;
        // A named resource held or waited for (a device) loads nothing of the host's.
        if let Some(e) = self.entries.iter().find(|e| e.asks_for(HOST)) {
            return Err(format!("the heavy queue holds `{}`", e.ask.what));
        }
        at.room().map(|_| ()).map_err(|(_, why)| why)
    }

    /// The room the reading `at` found, or why none: each command started
    /// since its window began, whatever it asked for, is pending.
    fn room(&self, at: &Reading) -> Result<Room, Holds> {
        let since = at.since();
        let unshown = |e: &&Entry| !e.is_hold() && e.started_at.is_some_and(|t| t >= since);
        at.room().map(|free| Room { free, pending: self.running().filter(unshown).map(Entry::cost).sum() })
    }

    /// Whether `e` is an urgent issue's: marked so when it asked, or of a
    /// live worker of an issue that halts the queue now.
    pub fn urgent(&self, e: &Entry) -> bool {
        e.ask.urgent || e.ask.asker.of().is_some_and(|w| self.halt_for.contains(&w))
    }

    /// Whether the waiting urgent `u` has no room for resource `name`
    /// that `e` holds: the host's reading `room` found none for its cost, or
    /// a named one's slots are all held.
    fn no_room(&self, u: &Entry, name: &str, room: &Result<Room, Holds>) -> bool {
        if name == HOST { !room.as_ref().is_ok_and(|r| r.fits(u.cost()).is_ok()) } else { self.full(u, name) }
    }

    /// Whether urgent issues cut the running `e` short now: a worker's or
    /// a program's command not urgent (a line move's never is, nor a
    /// worker's hold), holding a resource an urgent entry waits for with
    /// no room for it there, by `room`, the host's reading. With room the
    /// urgent entry starts next, and nothing is cut (ADR 0015).
    fn halted(&self, e: &Entry, room: &Result<Room, Holds>) -> bool {
        let wants =
            |u: &Entry| self.urgent(u) && e.asks().into_iter().any(|r| u.asks_for(r) && self.no_room(u, r, room));
        !self.halt.is_empty() && e.ask.asker.yields() && !self.urgent(e) && !e.is_hold() && self.waiting().any(wants)
    }

    /// Whether `e` waits under rules older than the queue's.
    pub fn stale(&self, e: &Entry) -> bool {
        e.started_at.is_none() && older(&e.ask.rules, &self.rules)
    }

    /// The place the command `what`, asked by `asker`, takes at `now`: that of its entry
    /// that left unstarted at most `keep` ms before, if one did; else none, and it queues at the back.
    pub fn place(&self, what: &str, asker: &Asker, now: i64, keep: i64) -> Option<i64> {
        // Only a worker's or a program's is kept: none other matches.
        let kept = self.left.iter().filter(|l| l.of(what, asker) && now - l.left_at <= keep);
        kept.map(|l| l.queued_at).min()
    }

    /// Whether `id` is queued, waiting or running.
    pub fn holds(&self, id: Uuid) -> bool {
        self.entry(id).is_some()
    }

    /// Whether the running `id` holds others in [`HOST`]'s queue up past
    /// `bound` (judged by awake time when `awake` is given) and must end.
    /// Only a command holding the host is: a named resource is never cut short.
    pub fn overheld(&self, id: Uuid, now: i64, awake: Option<i64>, bound: i64) -> bool {
        let Some(holder) = self.holders(HOST).find(|e| e.ask.id == id) else { return false };
        let Some(started) = holder.started_at else { return false };
        let Some(w) = self.oldest(now) else { return false };
        let held = crate::when::awake_elapsed(started, holder.started_awake, now, awake);
        let waited = crate::when::awake_elapsed(w.queued_at, w.queued_awake, now, awake);
        held.min(waited) > bound
    }

    /// Why the running `id` must end at `now`, if it must: unqueued, a
    /// command not urgent holding what an urgent entry waits for with no
    /// room for it by the host's reading `at`, taken as [`Queue::may_start`]
    /// takes it, while urgent issues halt the queue; held past `bound`; or
    /// one that `yields` with anything else asking for the host, or waiting
    /// for a named resource it holds.
    pub fn ends(&self, id: Uuid, now: i64, bound: i64, yields: bool, at: &Reading) -> Option<Ends> {
        let room = self.room(at);
        let held = self.entry(id).map(Entry::asks).unwrap_or_default();
        let waits = |e: &Entry| e.started_at.is_none() && !e.outside(now);
        let wants = |e: &Entry| waits(e) && held.iter().any(|r| e.asks_for(r) && self.full(e, r));
        if !self.holds(id) {
            Some(Ends::Unqueued)
        } else if self.running().any(|e| e.ask.id == id && self.halted(e, &room)) {
            Some(Ends::Halted)
        } else if self.overheld(id, now, at.awake, bound) {
            Some(Ends::Held)
        } else {
            (yields && self.entries.iter().any(|e| e.ask.id != id && (e.asks_for(HOST) || wants(e))))
                .then_some(Ends::GaveWay)
        }
    }
}

/// What the queue is asked with: the host's reading, when it was read (ms,
/// stamped before: a start after it is not in it), and the host's settings.
/// From them the queue works out its room, whether the host is calm, and
/// how its line is ordered.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reading {
    pub host: start::Reading,
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
    pub settings: Settings,
}

impl Reading {
    /// When the window the CPU was read over began, ms: what started since
    /// is not in it, or not in full.
    pub fn since(&self) -> i64 {
        self.at - self.host.cpu_over_ms
    }

    /// The CPU free for heavy commands beside what runs, in hundredths of a
    /// core: what the reading leaves under `cpu_busy_max`; else why there is
    /// no room for any, the disk first, then the CPU, then memory.
    pub fn room(&self) -> Result<u64, Holds> {
        let (r, s) = (&self.host, &self.settings);
        let max = s.get(Setting::CpuBusyMax);
        let busy = (r.cpu_busy > max).then(|| format!("cpu: {}% busy, over {max}%", r.cpu_busy));
        let disk = r.low_disk(s).map(|why| (Held::Disk, why));
        let memory = || r.low_memory(s).map(|why| (Held::Memory, why));
        disk.or(busy.map(|why| (Held::Cpu, why))).or_else(memory).map_or(Ok(()), Err)?;
        self.calm()?;
        // A percent of the CPU is a hundredth of a core for each core.
        Ok(max.saturating_sub(r.cpu_busy).saturating_mul(r.cores))
    }

    /// Whether the host's memory used is under `memory_used_max_mib`, else
    /// why not: the queue starts its oldest with nothing running only so (or
    /// once it has waited `queue_wait_bound`), as the host's memory guard
    /// would kill what it starts.
    pub fn calm(&self) -> Result<(), Holds> {
        self.host.over_memory(&self.settings).map_or(Ok(()), |why| Err((Held::Memory, why)))
    }

    /// Whether memory and disk hold no start ([`start::Reading::holds`]):
    /// a short command passes the line.
    pub fn unheld(&self) -> bool {
        self.host.holds(&self.settings).is_empty()
    }
}

/// Whether no live worker of `workers` works, or why not: each waits for
/// the watch, or ended. Idle work runs only so, and gives way otherwise.
pub fn working(workers: &[Status]) -> Result<(), String> {
    let works = workers.iter().any(|s| *s != Status::Waiting && *s != Status::Ended);
    if works { Err("a worker works".into()) } else { Ok(()) }
}

/// Why `e` waits behind `next`, the first of its line at `now`: `behind
/// `5 min check`, a 5 min hold`.
fn behind(next: &Entry, e: &Entry, now: i64, order: queue::Order) -> String {
    let why = if next.ask.asker.bound_at().is_some_and(|b| now > b) {
        "a line move past its bound".to_string()
    } else if next.ask.urgent && !e.ask.urgent {
        "an urgent issue's".to_string()
    } else if next.ask.asker.lands()
        && e.ask.asker.yields()
        && !e.ask.urgent
        && !e.ask.asker.lands()
        && !order.aged(e, now)
    {
        format!("a landing's gate, until it has waited {}", span(order.landing_first))
    } else if e.ask.asker.lands() && order.aged(next, now) {
        "waiting past the landing-first bound".to_string()
    } else if order.starved(next, now) {
        "waiting past the starve bound".to_string()
    } else if !next.is_hold() && !e.is_hold() {
        "queued before it".to_string()
    } else {
        let default = if next.is_hold() { "" } else { " (the default)" };
        format!("a {} hold{default}", span(order.holds(next)))
    };
    format!("behind `{}`, {why}", next.ask.what)
}

/// `ms` as the owner reads a hold: `5 min`, `90 s`, `2 h 40 min`.
fn span(ms: i64) -> String {
    let min = crate::when::minutes(ms);
    match (min, min / 60, min % 60) {
        (0, _, _) => format!("{} s", ms / 1000),
        (m, 0, _) => format!("{m} min"),
        (_, h, 0) => format!("{h} h"),
        (_, h, m) => format!("{h} h {m} min"),
    }
}

/// Why a running entry is ended before its steps are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ends {
    Unqueued,
    /// It held others up past the hold bound.
    Held,
    /// It yields, and something else came first.
    GaveWay,
    /// A worker's or a program's, not urgent, holding what an urgent
    /// entry waits for with no room for it.
    Halted,
}

impl std::fmt::Display for Ends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Ends::Unqueued => "unqueued",
            Ends::Held => "it held others up past the hold bound",
            Ends::GaveWay => "it gave way: the host is no longer idle",
            Ends::Halted => "it was cut short: an urgent issue's command waits with no room for it",
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum HeavyEvent {
    HeavyQueued {
        #[serde(flatten)]
        ask: Ask,
        at: i64,
        /// The place it took, kept from its asker's entry that left
        /// unstarted: its `queued_at`, not `at`.
        place: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    HeavyStarted {
        id: Uuid,
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
        /// The host's reading the start was decided on: none, one started
        /// before readings were kept.
        #[serde(default)]
        load: Option<HostLoad>,
        /// It started past `memory_used_max_mib`, by `queue_wait_bound`.
        #[serde(default)]
        waited_out: bool,
        /// Each time the queue began holding it for another kind of reason while it waited.
        #[serde(default)]
        held: Vec<HeldFrom>,
        /// It passed the line, a short command ([`Queue::passes`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bypassed: bool,
    },
    /// A running hold given back while its worker's own commands run
    /// inside it: it ends when the last of them ends.
    HeavyReleasing { id: Uuid, gone: Option<String> },
    HeavyEnded {
        id: Uuid,
        /// When it left unstarted with its place kept for its asker, ms;
        /// none: its place goes.
        kept_at: Option<i64>,
        /// Given back by factorium, not by its holder: when, and why. The
        /// named resources it held are kept on record.
        gone: Option<(i64, String)>,
        /// How its steps ran, if they ran: none for one that left
        /// unstarted, a hold, or one ended before factorium#308.
        outcome: Option<Outcome>,
        /// The host's reading as it ended: none, one ended before readings were kept.
        #[serde(default)]
        load: Option<HostLoad>,
        /// What it took, and the command whose cost it teaches ([`Ask::costs_as`]):
        /// none for one not measured.
        #[serde(default)]
        used: Option<(String, Used)>,
    },
    /// The queue began holding the waiting `id` for another kind of reason, or behind another
    /// entry: `why`, as [`Queue::held_back`] says it (none: held before whys were kept).
    HeavyHeld {
        id: Uuid,
        at: i64,
        kind: Held,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
    },
    /// A started entry's step runs in session `session`.
    HeavyRuns(Runs),
    /// A daemon under other rules than the queue's started.
    HeavyRules(Rules),
    /// The urgent issues that halt heavy commands not urgent now: none, it runs as usual.
    HeavyHalted(Halt),
    /// The named resources down now, as the tick's probes found them: none, all are up.
    HeavyDown(Downs),
    /// The version the daemon drains to swap to, holding landings, or none, as it changed.
    HeavySwap(Option<String>),
    /// A waiting entry's issue was marked urgent, or no longer, since it was queued.
    HeavyMarked { id: Uuid, urgent: bool },
}

pub struct Heavy;

impl Aggregate for Heavy {
    const NAME: &'static str = "heavy";
    type State = Queue;
    type Event = HeavyEvent;

    /// "2": an entry, and a place kept, know who asked by its [`Asker`].
    fn code() -> &'static str {
        "2"
    }

    fn evolve(s: &mut Queue, event: HeavyEvent) {
        match event {
            HeavyEvent::HeavyQueued { mut ask, at, place, awake_at } => {
                s.slots.extend(std::mem::take(&mut ask.slots));
                if let Some(e) = s.entries.iter_mut().find(|e| e.ask.id == ask.id) {
                    return e.ask.rules = ask.rules;
                }
                s.left.retain(|l| !l.of(&ask.what, &ask.asker));
                let e = Entry { ask, queued_at: place.unwrap_or(at), queued_awake: awake_at, ..Entry::default() };
                e.answers(&mut s.given_back);
                s.entries.push(e)
            }
            HeavyEvent::HeavyStarted { id, at, awake_at, load, waited_out, .. } => {
                let Some(e) = s.entries.iter_mut().find(|e| e.ask.id == id) else { return };
                e.started_at = Some(at);
                e.started_awake = awake_at;
                e.load = Loads { start_load: load, waited_out, end_load: None };
                e.answers(&mut s.given_back)
            }
            HeavyEvent::HeavyEnded { id, kept_at, gone, .. } => {
                let Some(i) = s.entries.iter().position(|e| e.ask.id == id) else { return };
                let e = s.entries.remove(i);
                let (started, worker) = (e.started_at.is_some(), e.ask.asker.worker());
                if let Some(at) = kept_at {
                    s.left.retain(|l| at - l.left_at <= LEFT_KEPT_MAX);
                    if !started && e.ask.asker.yields() {
                        let (what, asker) = (e.ask.what.clone(), e.ask.asker.clone());
                        s.left.push(Left { what, asker, queued_at: e.queued_at, left_at: at });
                    }
                }
                match gone.filter(|_| started) {
                    Some((at, why)) => {
                        s.given_back.retain(|g| at - g.at <= LEFT_KEPT_MAX);
                        s.given_back.extend(e.asks().into_iter().filter(|r| *r != HOST).map(|resource| GivenBack {
                            resource: resource.into(),
                            entry: id,
                            what: e.ask.what.clone(),
                            worker,
                            why: why.clone(),
                            at,
                        }));
                    }
                    None if started => e.answers(&mut s.given_back),
                    None => {}
                }
            }
            HeavyEvent::HeavyReleasing { id, gone } => s.change(id, |e| e.releasing = Some(Releasing { gone })),
            HeavyEvent::HeavyRuns(Runs { id, session, began }) => {
                s.change(id, |e| (e.session, e.session_began) = (Some(session), began));
            }
            HeavyEvent::HeavyRules(Rules { version }) => s.rules = version,
            HeavyEvent::HeavyHalted(Halt { by, workers }) => (s.halt, s.halt_for) = (by, workers),
            HeavyEvent::HeavyDown(Downs { down }) => s.down = down,
            HeavyEvent::HeavySwap(to) => s.swap = to,
            HeavyEvent::HeavyMarked { id, urgent } => s.change(id, |e| e.ask.urgent = urgent),
            // Recorded only of one that waits.
            HeavyEvent::HeavyHeld { id, at, kind, why } => s.change(id, |e| e.held.push(HeldFrom { at, kind, why })),
        }
    }
}

/// What an entry asks of the queue: as its asker queues it, and as the
/// queue records it. Recorded before it had an [`Asker`], its asker is read
/// from the fields it had then ([`Asked`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Asked")]
pub struct Ask {
    pub id: Uuid,
    /// Its command's label, as the owner reads it: nothing is decided by it.
    pub what: String,
    /// The process that waits for it, to forget it when that dies.
    pub pid: u32,
    pub asker: Asker,
    /// The rules it asks under: [`RULES`] of the binary that asks. Queued
    /// again under other rules (a binary that execed in its place), it
    /// keeps its place, and takes these; waiting under rules older than the
    /// queue's, it is passed over.
    pub rules: String,
    /// The resources it asks for, granted all at once: none named is
    /// [`HOST`] alone, as every entry before resources asked.
    pub resources: Vec<String>,
    /// The slots of each named one, as the host's settings declare them:
    /// the queue keeps them, not the entry.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<String, u64>,
    /// The issue of its worker, or of the landing it gates, is marked
    /// urgent: it goes ahead of workers' and programs' waiting entries that
    /// are not, behind a line move past its bound. Asked again, it takes
    /// the issue's mark as it is then.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    /// The command its cost is learned as, and teaches: the same command in
    /// the same checkout. None: asked before costs were learned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub costs_as: Option<String>,
    /// Its cost as it was queued, in hundredths of a core ([`cost`]): none,
    /// no run to learn it from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<u64>,
    /// A command run by hand that was [`short`] as it was queued: asking for
    /// [`HOST`] alone, it starts at once, passing the line and the CPU's
    /// room, while memory and disk hold no start ([`Queue::passes`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub short: bool,
}

/// An [`Ask`] as recorded: with its [`Asker`], or, recorded before it had
/// one, with the fields that said who asked then.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Asked {
    id: Uuid,
    what: String,
    pid: u32,
    asker: Option<Asker>,
    rules: String,
    resources: Vec<String>,
    slots: BTreeMap<String, u64>,
    urgent: bool,
    costs_as: Option<String>,
    cost: Option<u64>,
    short: bool,
    worker: Option<Uuid>,
    program: bool,
    bound_at: Option<i64>,
    hold_for: Option<i64>,
    window: Option<Window>,
    lands: Option<Uuid>,
}

impl From<Asked> for Ask {
    fn from(a: Asked) -> Ask {
        let asker = a.asker.clone().unwrap_or_else(|| a.before_askers());
        let Asked { id, what, pid, rules, resources, slots, urgent, costs_as, cost, short, .. } = a;
        Ask { id, what, pid, asker, rules, resources, slots, urgent, costs_as, cost, short }
    }
}

impl Asked {
    /// Its asker, read from an ask recorded before askers had kinds: then
    /// only its label said which line's move it was, or that a worker's
    /// command was its gate, and this reads it once, as it is decoded.
    fn before_askers(&self) -> Asker {
        let jobs = [LineJob::Gate(Kind::Fast), LineJob::Gate(Kind::Slow), LineJob::Cut];
        let line = jobs.into_iter().find_map(|j| Some((j, self.what.strip_prefix(&j.label(""))?.to_string())));
        let bound_at = self.bound_at;
        let gate = line.as_ref().is_some_and(|(j, _)| *j != LineJob::Cut);
        match (self.worker, self.hold_for, self.lands, line) {
            (Some(worker), Some(hold_for), _, _) => Asker::Hold { worker, hold_for, window: self.window },
            _ if self.program => Asker::Program,
            (worker @ Some(_), ..) => Asker::Worker { worker, gate },
            (None, _, Some(worker), Some((_, checkout))) => Asker::Landing { checkout, worker, bound_at },
            (None, _, _, Some((job, checkout))) => Asker::Line { checkout, job, bound_at },
            _ => match self.what.strip_prefix(crate::idle::job("").as_str()) {
                Some(checkout) => Asker::Idle { checkout: checkout.into() },
                None => Asker::default(),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Enqueue {
    #[serde(flatten)]
    pub ask: Ask,
    /// How long the place of its asker's entry that left unstarted is kept
    /// for it, ms: `heavy_keep`.
    #[serde(default)]
    pub keep: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

command!(EnqueueHeavy, "heavy.queue", Heavy, Enqueue, |_p| queue_id(), |s, p, now| {
    let a = &p.ask;
    // Queued already under these rules: nothing to do, but follow its issue's mark while it waits.
    let Some(e) = s.entry(a.id).filter(|e| e.ask.rules == a.rules) else {
        let place = s.place(&a.what, &a.asker, now.0, p.keep);
        return Ok(vec![HeavyEvent::HeavyQueued { ask: a.clone(), at: now.0, place, awake_at: p.awake }]);
    };
    crate::only(
        e.started_at.is_none() && e.ask.urgent != a.urgent,
        HeavyEvent::HeavyMarked { id: a.id, urgent: a.urgent },
    )
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Begin {
    pub id: Uuid,
    /// The host's reading the start is decided on, kept as the start's.
    pub at: Reading,
    /// The rules it asks under: [`RULES`] of the binary that asks.
    #[serde(default)]
    pub rules: String,
}

command!(StartHeavy, "heavy.start", Heavy, Begin, |_p| queue_id(), |s, p, now| {
    if older(&p.rules, &s.rules) {
        let why = format!("asks under the rules of {}, which {} replaced", p.rules, s.rules);
        return no("stale", why);
    }
    let bypassed = s.passes(p.id, &p.at, now.0);
    match if bypassed { Ok(()) } else { s.held_back(p.id, &p.at, now.0) } {
        Ok(()) => {
            // Holding the host, past `memory_used_max_mib` it starts only once it waited out `queue_wait_bound`:
            // beside anything holding the host a start needs room, which that reading denies.
            let host = |e: &Entry| e.ask.id == p.id && e.asks_for(HOST) && !s.covered(e, HOST);
            let waited_out = !bypassed && p.at.calm().is_err() && s.entries.iter().any(host);
            let held = s.waiting().find(|e| e.ask.id == p.id).map(|e| e.held.clone()).unwrap_or_default();
            let load = Some(HostLoad::from(&p.at.host));
            Ok(vec![HeavyEvent::HeavyStarted {
                id: p.id,
                at: now.0,
                awake_at: p.at.awake,
                load,
                waited_out,
                held,
                bypassed,
            }])
        }
        // Held, it waits: recorded only as the kind of reason changes, or whom it waits behind,
        // not at every ask (a reading's numbers change at every one).
        Err((kind, why)) => {
            let other = |e: &Entry| e.ask.id == p.id && e.held.last().is_none_or(|h| h.shifts(kind, &why));
            crate::only(s.waiting().any(other), HeavyEvent::HeavyHeld { id: p.id, at: now.0, kind, why })
        }
    }
});

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct End {
    pub id: Uuid,
    /// Whether its place is kept for its asker, if it leaves unstarted: its
    /// waiter was refused or is gone, and asked again takes it. The owner's
    /// unqueue, or one no longer due, does not keep it.
    #[serde(default)]
    pub keeps: bool,
    /// Given back by factorium, not its holder, and why (its waiter died,
    /// its worker ended): the named resources it held are kept on record.
    pub gone: Option<String>,
    /// How its steps ran, if they ran.
    pub outcome: Option<Outcome>,
    /// The host's reading as it ends.
    #[serde(default)]
    pub load: Option<HostLoad>,
    /// What its steps took, if each was measured.
    #[serde(default)]
    pub used: Option<Used>,
}

/// How a heavy command's steps ran: every one exited 0 (`green`), one did
/// not (`red`), one ran past its limit (`timed_out`), or one was ended
/// without a verdict (`ended`: `unqueue`, `hold_bound`, a stop, a signal, or
/// the backend's run went away with no answer).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Green,
    Red,
    TimedOut,
    Ended,
}

// A hold is never cut short, and the commands inside it took no slot of their own (ADR 0011): ended
// while they run, it is releasing, and it ends with the last of them, so `slots = n` holds throughout.
command!(EndHeavy, "heavy.end", Heavy, End, |_p| queue_id(), |s, p, now| {
    let Some(e) = s.entry(p.id) else { return Ok(Vec::new()) };
    if s.inside(e).next().is_some() {
        return crate::only(e.releasing.is_none(), HeavyEvent::HeavyReleasing { id: p.id, gone: p.gone.clone() });
    }
    // Whether its place is kept (unstarted, a worker's or a program's) is evolve's.
    let (kept_at, gone) = (p.keeps.then_some(now.0), p.gone.clone().map(|why| (now.0, why)));
    let used = e.ask.costs_as.clone().zip(p.used);
    let mut ended = vec![HeavyEvent::HeavyEnded { id: p.id, kept_at, gone, outcome: p.outcome, load: p.load, used }];
    let last = |h: &&Entry| h.releasing.is_some() && s.inside(h).all(|c| c.ask.id == p.id);
    for h in s.running().filter(last) {
        let gone = h.releasing.as_ref().and_then(|r| r.gone.clone()).map(|why| (now.0, why));
        let id = h.ask.id;
        ended.push(HeavyEvent::HeavyEnded { id, kept_at: None, gone, outcome: None, load: p.load, used: None });
    }
    Ok(ended)
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Runs {
    pub id: Uuid,
    pub session: u32,
    /// When the session's leader started, seconds since the epoch: with it, the session is told
    /// from a later one of the same number. None: it had ended before it was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<i64>,
}

command!(NoteRun, "heavy.runs", Heavy, Runs, |_p| queue_id(), |s, p, _now| {
    let started = s.entry(p.id).is_some_and(|e| e.started_at.is_some());
    crate::only(started, HeavyEvent::HeavyRuns(p.clone()))
});

/// The urgent issues that halt the queue now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Halt {
    pub by: Vec<String>,
    /// Their live workers.
    #[serde(default)]
    pub workers: Vec<Uuid>,
}

command!(NoteHalt, "heavy.halt", Heavy, Halt, |_p| queue_id(), |s, p, _now| {
    crate::only(s.halt != p.by || s.halt_for != p.workers, HeavyEvent::HeavyHalted(p.clone()))
});

/// The named resources down now, by name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Downs {
    pub down: BTreeMap<String, Down>,
}

command!(NoteDown, "heavy.down", Heavy, Downs, |_p| queue_id(), |s, p, _now| {
    crate::only(s.down != p.down, HeavyEvent::HeavyDown(p.clone()))
});

// The version whose swap landings' gates wait for, or `None`: the daemon drains for none, or
// landings go on meanwhile (`HeldSwap::holds_landings`).
command!(NoteSwapDrain, "heavy.swap", Heavy, Option<String>, |_p| queue_id(), |s, p, _now| {
    crate::only(s.swap != *p, HeavyEvent::HeavySwap(p.clone()))
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rules {
    pub version: String,
}

// The daemon's own, older ones too: a rollback's binary is refused none of its own gates.
command!(NoteRules, "heavy.rules", Heavy, Rules, |_p| queue_id(), |s, p, _now| {
    crate::only(s.rules != p.version, HeavyEvent::HeavyRules(p.clone()))
});
