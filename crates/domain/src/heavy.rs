//! The heavy-command queue of resources, whose rules
//! docs/adr/0010-admission-and-the-heavy-queue.md and
//! docs/adr/0011-resources-queue-shortest-hold-first.md hold:
//! its stream, its entries and what each asks, each resource's line and
//! why one waits, and the line jobs' names. The start rule:
//! [`queue`].

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::declared::Kind;
use crate::{command, id, no};

pub mod queue;
use queue::{Held, Holds, Queued, Room};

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

/// A proving line's heavy command. Its name is made here alone: the binary
/// queues it by that name, and doctor knows by it that a line's move runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJob {
    Gate(Kind),
    Cut,
}

impl LineJob {
    /// What the queue calls this job of `checkout`.
    pub fn of(self, checkout: &str) -> String {
        match self {
            LineJob::Gate(kind) => format!("{} gate of {checkout}", crate::named(kind)),
            LineJob::Cut => format!("cut of {checkout}"),
        }
    }

    /// Whether `what` names a gate, a line's or a worker's (`fast gate of web#1`, its
    /// `of` the issue).
    pub fn is_gate(what: &str) -> bool {
        [Kind::Fast, Kind::Slow].iter().any(|k| what.starts_with(&LineJob::Gate(*k).of("")))
    }
}

/// An entry: what its asker asked, and where it stands in the line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub ask: Ask,
    pub queued_at: i64,
    pub started_at: Option<i64>,
    /// The session the running step runs in, once its waiter noted it:
    /// every process the step started, wherever it moved, so ending the
    /// entry from another process ends them all.
    pub session: Option<u32>,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldFrom {
    pub at: i64,
    pub kind: Held,
}

/// The host's reading as the heavy queue reads it ([`crate::admission::Reading`]):
/// its load (the last minute's load average, in percent of the cores) and
/// the CPU's busy share, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLoad {
    pub load: u64,
    pub cpu_busy: u64,
}

impl From<&crate::admission::Reading> for HostLoad {
    fn from(r: &crate::admission::Reading) -> HostLoad {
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
        let day = DAY_MIN * 60_000;
        let since = (now + i64::from(self.offset - self.from as i32) * 60_000).rem_euclid(day);
        let len = (i64::from(self.to) - i64::from(self.from)).rem_euclid(DAY_MIN) * 60_000;
        (since < len).then_some(since)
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
        self.ask.hold_for.is_some()
    }

    /// The resources it asks for: [`HOST`] when it names none.
    pub fn asks(&self) -> Vec<&str> {
        if self.ask.resources.is_empty() { vec![HOST] } else { self.ask.resources.iter().map(String::as_str).collect() }
    }

    /// Whether it asks for resource `name`.
    pub fn asks_for(&self, name: &str) -> bool {
        self.asks().contains(&name)
    }

    /// Whether it waits outside the window it named at `now`.
    pub fn outside(&self, now: i64) -> bool {
        self.started_at.is_none() && self.ask.window.is_some_and(|w| w.open_for(now).is_none())
    }

    /// Until when it declared it holds, ms, once started.
    pub fn until(&self) -> Option<i64> {
        Some(self.started_at?.saturating_add(self.ask.hold_for?))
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
    /// until that worker ends a command or hold of its own on the resource.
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
}

/// A named resource down: its probe failed (`settings --resource --probe`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Down {
    /// When its probe first failed in this episode, ms.
    pub since: i64,
    /// What its probe last said.
    pub why: String,
    /// Its repair, once one started in this episode: one at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<Repair>,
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
        let (entry, what, worker, hold, until) = (e.ask.id, e.ask.what.clone(), e.ask.worker, e.is_hold(), e.until());
        let (declared, window, why, urgent) = (e.ask.hold_for, e.ask.window.map(|w| w.shown()), None, e.ask.urgent);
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
    pub worker: Option<Uuid>,
    pub program: bool,
    /// The place it had: when it was queued (or the place it took), ms.
    pub queued_at: i64,
    /// When it left, ms.
    pub left_at: i64,
}

impl Left {
    /// Whether it is the place of `what` asked by `worker` (or a program).
    fn of(&self, what: &str, worker: Option<Uuid>, program: bool) -> bool {
        self.what == what && self.worker == worker && self.program == program
    }
}

/// How long a left entry's place is kept at most, whatever the keep bound:
/// so the kept places stay few. A day, ms.
const LEFT_KEPT_MAX: i64 = 24 * 3600 * 1000;

impl Queued for Entry {
    fn id(&self) -> Uuid {
        self.ask.id
    }

    fn what(&self) -> &str {
        &self.ask.what
    }

    fn queued_at(&self) -> i64 {
        self.queued_at
    }

    fn started_at(&self) -> Option<i64> {
        self.started_at
    }

    // A line move past its bound goes ahead of workers' and programs' entries.
    fn yields(&self) -> bool {
        self.ask.worker.is_some() || self.ask.program
    }

    // An urgent issue's worker's entry, or its landing's gate.
    fn urgent(&self) -> bool {
        self.ask.urgent
    }

    // A line's fast gate, of the worker it lands.
    fn lands(&self) -> bool {
        self.ask.lands.is_some()
    }

    fn bound_at(&self) -> Option<i64> {
        self.ask.bound_at
    }

    fn cost(&self) -> u64 {
        self.ask.cost.unwrap_or(COST_UNKNOWN)
    }

    fn declared(&self) -> Option<i64> {
        self.ask.hold_for
    }

    // One with a window joins the line as its window opens.
    fn joined(&self, now: i64) -> i64 {
        let opened = self.ask.window.and_then(|w| w.open_for(now)).map(|open| now - open);
        opened.map_or(self.queued_at, |o| o.max(self.queued_at))
    }
}

impl Queue {
    pub fn running(&self) -> impl Iterator<Item = &Entry> {
        queue::running(&self.entries)
    }

    pub fn waiting(&self) -> impl Iterator<Item = &Entry> {
        queue::waiting(&self.entries)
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
            && e.ask.worker.is_some()
            && self.running().any(|h| {
                h.is_hold()
                    && h.ask.worker == e.ask.worker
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
                && e.ask.worker == h.ask.worker
                && e.asks().iter().any(|r| h.asks_for(r))
        };
        self.running().filter(of)
    }

    /// The running entries holding `name`, but commands inside their worker's hold of it.
    pub fn holders(&self, name: &str) -> impl Iterator<Item = &Entry> {
        self.running().filter(move |e| e.asks_for(name) && !self.covered(e, name))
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

    /// Who holds resource `name`: each holder's `what` and entry, as a finding names them.
    pub fn held_by(&self, name: &str) -> String {
        let by: Vec<String> = self.holders(name).map(|h| format!("`{}` (entry {})", h.ask.what, h.ask.id)).collect();
        by.join(", ")
    }

    /// Whether named resource `name`'s slots are all held, for `e`: none
    /// is, inside its worker's hold of it, nor ever [`HOST`].
    fn full(&self, e: &Entry, name: &str) -> bool {
        match self.rule(name) {
            Rule::Slots(n) => !self.covered(e, name) && self.holders(name).count() as u64 >= n,
            Rule::Room => false,
        }
    }

    /// Why the waiting `e` is passed over in every queue at `now`, if it
    /// is: it waits under replaced rules (factorium#241), for a full
    /// resource, or for its window. Urgent issues pass none over
    /// (ADR 0015, 2026-11-27): the line puts their entries first, and with none
    /// of them waiting the rest start by the ordinary order and room.
    fn passed_over(&self, e: &Entry, now: i64) -> Option<Holds> {
        if self.stale(e) {
            return Some((
                Held::Stale,
                format!("it asks under the rules of {}, which {} replaced", e.ask.rules, self.rules),
            ));
        }
        if let Some((name, d)) = self.down_for(e) {
            return Some((Held::Down, format!("waits for {name}, which is down: {}", d.why)));
        }
        if let Some(name) = self.full_for(e) {
            return Some((Held::Resource, format!("waits for {name}, held by {}", self.held_by(name))));
        }
        let window = e.ask.window.filter(|_| e.outside(now));
        window.map(|w| (Held::Window, format!("waits for its window from {}", &w.shown()[..5])))
    }

    /// Resource `name`'s queue at `now`: the entries asking for it but
    /// those passed over, and commands inside their worker's hold of it.
    fn queue_of(&self, name: &str, now: i64) -> Vec<Entry> {
        let of = |e: &&Entry| {
            e.asks_for(name) && !self.covered(e, name) && (e.started_at.is_some() || self.passed_over(e, now).is_none())
        };
        self.entries.iter().filter(of).cloned().collect()
    }

    /// The waiting entry queued first in [`HOST`]'s queue at `now`: those
    /// waiting for a full resource wait for it alone, and hold up nothing else.
    pub fn oldest(&self, now: i64) -> Option<&Entry> {
        let first = queue::oldest(&self.queue_of(HOST, now)).map(|e| e.ask.id);
        first.and_then(|id| self.entries.iter().find(|e| e.ask.id == id))
    }

    /// Each resource declared to it (`slots`), [`HOST`], and each other an
    /// entry asks for: its rule, its holders and those waiting for it at
    /// `now`, in the order they start by `order`, each with why it is not
    /// next; then those passed over, oldest first, and why.
    pub fn resources(&self, now: i64, order: queue::Order) -> Vec<Resource> {
        let mut names: Vec<&str> = self.entries.iter().flat_map(Entry::asks).collect();
        names.extend(self.slots.keys().map(String::as_str).chain([HOST]));
        names.sort();
        names.dedup();
        // The lines as they stand once a slot is free: waiting for a full one's holders is waiting in its line.
        let whole = self.whole(now, order, |e| self.full_for(e).is_some() || self.passed_over(e, now).is_none());
        let resource = |name: &str| {
            let waits = |e: &Entry| self.full_for(e).is_some_and(|r| r == name) || self.passed_over(e, now).is_none();
            let mine = |e: &&Entry| e.asks_for(name) && !self.covered(e, name);
            let line: Vec<&Entry> = whole.iter().filter(mine).filter(|e| waits(e)).collect();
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
            Resource { name: name.into(), rule: self.rule(name), holders, waiting }
        };
        names.into_iter().map(resource).collect()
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
    fn whole(&self, now: i64, order: queue::Order, waits: impl Fn(&Entry) -> bool) -> Vec<Entry> {
        let lined = |e: &&Entry| waits(e) && e.asks().into_iter().any(|r| !self.covered(e, r));
        let inline: Vec<Entry> = self.waiting().filter(lined).cloned().collect();
        queue::line(&inline, now, order).into_iter().cloned().collect()
    }

    /// When the newest of `checkout`'s line jobs that run now started, if one runs.
    pub fn started(&self, checkout: &str) -> Option<i64> {
        let jobs = [LineJob::Gate(Kind::Fast), LineJob::Gate(Kind::Slow), LineJob::Cut].map(|j| j.of(checkout));
        self.running().filter(|e| jobs.contains(&e.ask.what)).filter_map(|e| e.started_at).max()
    }

    /// Whether the line job `job` of `checkout` runs now.
    pub fn runs(&self, checkout: &str, job: LineJob) -> bool {
        let what = job.of(checkout);
        self.running().any(|e| e.ask.what == what)
    }

    /// Whether `id` may start at `now`: next in each of its resources'
    /// queues by `order`, all at once, by each one's rule — for [`HOST`],
    /// whether the CPU the host has free (`room`, [`crate::admission::room`])
    /// holds its cost and that of those the reading does not show; for slots,
    /// one free. Else why not.
    pub fn may_start(
        &self,
        id: Uuid,
        room: Result<u64, String>,
        calm: Result<(), String>,
        at: Reading,
        now: i64,
    ) -> Result<(), String> {
        self.held_back(id, room, calm, at, now).map_err(|(_, why)| why)
    }

    /// Whether the waiting `id` passes the line at `now`: a short command
    /// asking for [`HOST`] alone, not passed over, while memory and disk hold
    /// no start (`unheld`, [`crate::admission::admit`]). The CPU's room holds
    /// it not: it is gone before a reading would show it.
    pub fn passes(&self, id: Uuid, unheld: bool, now: i64) -> bool {
        let short = |e: &&Entry| e.ask.id == id && e.ask.short && e.asks() == [HOST];
        unheld && self.waiting().find(short).is_some_and(|e| self.passed_over(e, now).is_none())
    }

    /// [`Queue::may_start`], with the kind of why not.
    pub fn held_back(
        &self,
        id: Uuid,
        room: Result<u64, String>,
        calm: Result<(), String>,
        at: Reading,
        now: i64,
    ) -> Result<(), Holds> {
        let not_waiting = || (Held::Behind, "not waiting".to_string());
        let Some(e) = self.waiting().find(|e| e.ask.id == id) else { return Err(not_waiting()) };
        if let Some(why) = self.passed_over(e, now) {
            return Err(why);
        }
        let whole = self.whole(now, at.order, |w| self.passed_over(w, now).is_none());
        for name in e.asks().into_iter().filter(|r| !self.covered(e, r)) {
            let q = self.queue_of(name, now);
            let first = whole.iter().find(|w| q.iter().any(|e| e.ask.id == w.ask.id));
            match self.rule(name) {
                Rule::Room => {
                    let room = room.clone().map(|free| self.room(free, at.since));
                    queue::may_start(&q, first, id, room, calm.clone(), at.wait, now)?
                }
                Rule::Slots(_) => match first {
                    Some(n) if n.ask.id == id => {}
                    Some(n) => return Err((Held::Behind, format!("waits for {name} {}", behind(n, e, now, at.order)))),
                    None => return Err(not_waiting()),
                },
            }
        }
        Ok(())
    }

    /// The room of a reading that found `free`, its window begun at `since`:
    /// each command started since then, whatever it asked for, is pending.
    fn room(&self, free: u64, since: i64) -> Room {
        let unshown = |e: &&Entry| !e.is_hold() && e.started_at.is_some_and(|t| t >= since);
        Room { free, pending: self.running().filter(unshown).map(Queued::cost).sum() }
    }

    /// Whether `e` is an urgent issue's: marked so when it asked, or of a
    /// live worker of an issue that halts the queue now.
    pub fn urgent(&self, e: &Entry) -> bool {
        e.ask.urgent || e.ask.worker.or(e.ask.lands).is_some_and(|w| self.halt_for.contains(&w))
    }

    /// Whether the waiting urgent `u` has no room for resource `name`
    /// that `e` holds: the host's reading `room` found none for its cost, or
    /// a named one's slots are all held.
    fn no_room(&self, u: &Entry, name: &str, room: &Result<Room, String>) -> bool {
        if name == HOST { !room.as_ref().is_ok_and(|r| r.fits(u.cost()).is_ok()) } else { self.full(u, name) }
    }

    /// Whether urgent issues cut the running `e` short now: a worker's or
    /// a program's command not urgent (a line move's never is, nor a
    /// worker's hold), holding a resource an urgent entry waits for with
    /// no room for it there, by `room`, the host's reading. With room the
    /// urgent entry starts next, and nothing is cut (ADR 0015).
    fn halted(&self, e: &Entry, room: &Result<Room, String>) -> bool {
        let wants =
            |u: &Entry| self.urgent(u) && e.asks().into_iter().any(|r| u.asks_for(r) && self.no_room(u, r, room));
        !self.halt.is_empty() && e.yields() && !self.urgent(e) && !e.is_hold() && self.waiting().any(wants)
    }

    /// Whether `e` waits under rules older than the queue's.
    pub fn stale(&self, e: &Entry) -> bool {
        e.started_at.is_none() && older(&e.ask.rules, &self.rules)
    }

    /// The place `what`, asked by `worker` (or a program), takes at `now`: that of its entry
    /// that left unstarted at most `keep` ms before, if one did; else none, and it queues at the back.
    pub fn place(&self, what: &str, worker: Option<Uuid>, program: bool, now: i64, keep: i64) -> Option<i64> {
        // Only a worker's or a program's is kept: none other matches.
        let kept = self.left.iter().filter(|l| l.of(what, worker, program) && now - l.left_at <= keep);
        kept.map(|l| l.queued_at).min()
    }

    /// Whether `id` is queued, waiting or running.
    pub fn holds(&self, id: Uuid) -> bool {
        self.entries.iter().any(|e| e.ask.id == id)
    }

    /// Whether the running `id` holds others in [`HOST`]'s queue up past
    /// `bound` and must end. Only a command holding the host is: a named
    /// resource is never cut short.
    pub fn overheld(&self, id: Uuid, now: i64, bound: i64) -> bool {
        self.entries.iter().any(|e| e.ask.id == id && e.asks_for(HOST))
            && queue::overheld(&self.queue_of(HOST, now), id, now, bound)
    }

    /// Why the running `id` must end at `now`, if it must: unqueued, a
    /// command not urgent holding what an urgent entry waits for with no
    /// room for it, by `room`, the host's reading, its window begun at
    /// `since`, taken as [`Queue::may_start`] takes it, while urgent issues
    /// halt the queue; held past `bound`; or one that `yields` with anything
    /// else asking for the host.
    pub fn ends(
        &self,
        id: Uuid,
        now: i64,
        bound: i64,
        yields: bool,
        room: Result<u64, String>,
        since: i64,
    ) -> Option<Ends> {
        let room = room.map(|free| self.room(free, since));
        if !self.holds(id) {
            Some(Ends::Unqueued)
        } else if self.running().any(|e| e.ask.id == id && self.halted(e, &room)) {
            Some(Ends::Halted)
        } else if self.overheld(id, now, bound) {
            Some(Ends::Held)
        } else {
            (yields && self.entries.iter().any(|e| e.ask.id != id && e.asks_for(HOST))).then_some(Ends::GaveWay)
        }
    }
}

/// Since when a start's reading is and how the line is ordered: what
/// [`Queue::may_start`] reads besides the queue and the host's room.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reading {
    /// When the window the CPU was read over began, ms: what started since
    /// is not in it, or not in full.
    pub since: i64,
    /// How long the oldest, with nothing running, waits for a calm host
    /// ([`crate::admission::calm`]), ms: `queue_wait_bound`.
    pub wait: i64,
    /// How the line is ordered: none, the oldest first.
    pub order: queue::Order,
}

/// Why `e` waits behind `next`, the first of its line at `now`: `behind
/// `5 min check`, a 5 min hold`.
fn behind(next: &Entry, e: &Entry, now: i64, order: queue::Order) -> String {
    let why = if next.ask.bound_at.is_some_and(|b| now > b) {
        "a line move past its bound".to_string()
    } else if next.ask.urgent && !e.ask.urgent {
        "an urgent issue's".to_string()
    } else if next.ask.lands.is_some() && e.yields() && !e.ask.urgent && e.ask.lands.is_none() && !order.aged(e, now) {
        format!("a landing's gate, until it has waited {}", span(order.landing_first))
    } else if e.ask.lands.is_some() && order.aged(next, now) {
        "waiting past the landing-first bound".to_string()
    } else if order.starved(next, now) {
        "waiting past the starve bound".to_string()
    } else if next.ask.hold_for.is_none() && e.ask.hold_for.is_none() {
        "queued before it".to_string()
    } else {
        let default = if next.ask.hold_for.is_none() { " (the default)" } else { "" };
        format!("a {} hold{default}", span(order.holds(next)))
    };
    format!("behind `{}`, {why}", next.ask.what)
}

/// `ms` as the owner reads a hold: `5 min`, `90 s`, `2 h 40 min`.
fn span(ms: i64) -> String {
    let min = ms / 60_000;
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
    },
    HeavyStarted {
        id: Uuid,
        at: i64,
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
    /// The queue began holding the waiting `id` for another kind of reason.
    HeavyHeld { id: Uuid, at: i64, kind: Held },
    /// A started entry's step runs in session `session`.
    HeavyRuns(Runs),
    /// A daemon under other rules than the queue's started.
    HeavyRules(Rules),
    /// The urgent issues that halt heavy commands not urgent now: none, it runs as usual.
    HeavyHalted(Halt),
    /// The named resources down now, as the tick's probes found them: none, all are up.
    HeavyDown(Downs),
    /// A waiting entry's issue was marked urgent, or no longer, since it was queued.
    HeavyMarked { id: Uuid, urgent: bool },
}

pub struct Heavy;

impl Aggregate for Heavy {
    const NAME: &'static str = "heavy";
    type State = Queue;
    type Event = HeavyEvent;

    fn evolve(s: &mut Queue, event: HeavyEvent) {
        match event {
            HeavyEvent::HeavyQueued { mut ask, at, place } => {
                s.slots.extend(std::mem::take(&mut ask.slots));
                if let Some(e) = s.entries.iter_mut().find(|e| e.ask.id == ask.id) {
                    return e.ask.rules = ask.rules;
                }
                s.left.retain(|l| !l.of(&ask.what, ask.worker, ask.program));
                s.entries.push(Entry { ask, queued_at: place.unwrap_or(at), ..Entry::default() })
            }
            HeavyEvent::HeavyStarted { id, at, load, waited_out, .. } => {
                for e in s.entries.iter_mut().filter(|e| e.ask.id == id) {
                    e.started_at = Some(at);
                    e.load = Loads { start_load: load, waited_out, end_load: None };
                }
            }
            HeavyEvent::HeavyEnded { id, kept_at, gone, .. } => {
                if let Some(at) = kept_at {
                    s.left.retain(|l| at - l.left_at <= LEFT_KEPT_MAX);
                    let left = s.entries.iter().find(|e| e.ask.id == id && e.started_at.is_none() && e.yields());
                    s.left.extend(left.map(|e| Left {
                        what: e.ask.what.clone(),
                        worker: e.ask.worker,
                        program: e.ask.program,
                        queued_at: e.queued_at,
                        left_at: at,
                    }));
                }
                // A worker's own command, or hold, on a resource given back from it ended as its
                // holder: what needed the resource has run again.
                if gone.is_none()
                    && let Some(e) = s.entries.iter().find(|e| e.ask.id == id && e.started_at.is_some())
                    && let Some(w) = e.ask.worker
                {
                    s.given_back.retain(|g| g.worker != Some(w) || !e.asks_for(&g.resource));
                }
                if let Some((at, why)) = gone
                    && let Some(e) = s.entries.iter().find(|e| e.ask.id == id && e.started_at.is_some())
                {
                    s.given_back.retain(|g| at - g.at <= LEFT_KEPT_MAX);
                    let named = e.asks().into_iter().filter(|r| *r != HOST).map(String::from);
                    let (entry, what, worker) = (e.ask.id, e.ask.what.clone(), e.ask.worker);
                    s.given_back.extend(named.map(|resource| GivenBack {
                        resource,
                        entry,
                        what: what.clone(),
                        worker,
                        why: why.clone(),
                        at,
                    }));
                }
                s.entries.retain(|e| e.ask.id != id)
            }
            HeavyEvent::HeavyReleasing { id, gone } => s
                .entries
                .iter_mut()
                .filter(|e| e.ask.id == id)
                .for_each(|e| e.releasing = Some(Releasing { gone: gone.clone() })),
            HeavyEvent::HeavyRuns(Runs { id, session }) => {
                s.entries.iter_mut().filter(|e| e.ask.id == id).for_each(|e| e.session = Some(session))
            }
            HeavyEvent::HeavyRules(Rules { version }) => s.rules = version,
            HeavyEvent::HeavyHalted(Halt { by, workers }) => (s.halt, s.halt_for) = (by, workers),
            HeavyEvent::HeavyDown(Downs { down }) => s.down = down,
            HeavyEvent::HeavyMarked { id, urgent } => {
                s.entries.iter_mut().filter(|e| e.ask.id == id).for_each(|e| e.ask.urgent = urgent)
            }
            HeavyEvent::HeavyHeld { id, at, kind } => {
                let waits = s.entries.iter_mut().filter(|e| e.ask.id == id && e.started_at.is_none());
                waits.for_each(|e| e.held.push(HeldFrom { at, kind }))
            }
        }
    }
}

/// What an entry asks of the queue: as its asker queues it, and as the
/// queue records it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub id: Uuid,
    pub what: String,
    /// The process that waits for it, to forget it when that dies.
    pub pid: u32,
    pub worker: Option<Uuid>,
    /// Queued by a program of the owner's that is not a worker (`heavy
    /// run`): it yields to a line move past its bound as a worker's does.
    pub program: bool,
    /// When the line move it is for falls due however busy its checkout is
    /// (a hold bound before its bound), ms: past then, it goes ahead of
    /// workers' waiting entries.
    pub bound_at: Option<i64>,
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
    /// How long a worker's hold across commands (`worker hold`) declared
    /// it holds, ms: an entry with one is a hold, which once granted
    /// outlives its waiter until `worker release` or its worker ends. Never
    /// cut short before then; past it, a finding.
    pub hold_for: Option<i64>,
    /// The daily window a hold may start in: outside it, it is passed over.
    pub window: Option<Window>,
    /// The worker whose landing this gate is: a line's fast gate, which is
    /// no worker's entry (it holds no worker's silence clock), names the
    /// worker it lands so its record finds it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lands: Option<Uuid>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Enqueue {
    #[serde(flatten)]
    pub ask: Ask,
    /// How long the place of its asker's entry that left unstarted is kept
    /// for it, ms: `heavy_keep`.
    #[serde(default)]
    pub keep: i64,
}

command!(EnqueueHeavy, "heavy.queue", Heavy, Enqueue, |_p| queue_id(), |s, p, now| {
    let a = &p.ask;
    // Queued already under these rules: nothing to do, but follow its issue's mark while it waits.
    let Some(e) = s.entries.iter().find(|e| e.ask.id == a.id && e.ask.rules == a.rules) else {
        let place = s.place(&a.what, a.worker, a.program, now.0, p.keep);
        return Ok(vec![HeavyEvent::HeavyQueued { ask: a.clone(), at: now.0, place }]);
    };
    crate::only(
        e.started_at.is_none() && e.ask.urgent != a.urgent,
        HeavyEvent::HeavyMarked { id: a.id, urgent: a.urgent },
    )
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Begin {
    pub id: Uuid,
    /// The CPU the host had free, in hundredths of a core, or why it had no room.
    pub room: Result<u64, String>,
    /// Whether the host was calm, under its bound of memory used, and why not.
    pub calm: Result<(), String>,
    #[serde(flatten)]
    pub at: Reading,
    /// The rules it asks under: [`RULES`] of the binary that asks.
    #[serde(default)]
    pub rules: String,
    /// The host's reading `room` and `calm` were read from, kept as the start's.
    #[serde(default)]
    pub load: Option<HostLoad>,
    /// Memory and disk hold no start, by that reading
    /// ([`crate::admission::admit`]): a short command passes the line.
    #[serde(default)]
    pub unheld: bool,
}

command!(StartHeavy, "heavy.start", Heavy, Begin, |_p| queue_id(), |s, p, now| {
    if older(&p.rules, &s.rules) {
        let why = format!("asks under the rules of {}, which {} replaced", p.rules, s.rules);
        return no("stale", why);
    }
    let bypassed = s.passes(p.id, p.unheld, now.0);
    match if bypassed { Ok(()) } else { s.held_back(p.id, p.room.clone(), p.calm.clone(), p.at, now.0) } {
        Ok(()) => {
            // Holding the host, past `memory_used_max_mib` it starts only once it waited out `queue_wait_bound`:
            // beside anything holding the host a start needs room, which that reading denies.
            let host = |e: &Entry| e.ask.id == p.id && e.asks_for(HOST) && !s.covered(e, HOST);
            let waited_out = !bypassed && p.calm.is_err() && s.entries.iter().any(host);
            let held = s.waiting().find(|e| e.ask.id == p.id).map(|e| e.held.clone()).unwrap_or_default();
            Ok(vec![HeavyEvent::HeavyStarted { id: p.id, at: now.0, load: p.load, waited_out, held, bypassed }])
        }
        // Held, it waits: recorded only as the kind of reason changes, not at every ask.
        Err((kind, _)) => {
            let other = |e: &Entry| e.ask.id == p.id && e.held.last().is_none_or(|h| h.kind != kind);
            crate::only(s.waiting().any(other), HeavyEvent::HeavyHeld { id: p.id, at: now.0, kind })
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
/// not (`red`, a hold bound's end among them), or one ran past its limit
/// (`timed_out`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Green,
    Red,
    TimedOut,
}

// A hold is never cut short, and the commands inside it took no slot of their own (ADR 0011): ended
// while they run, it is releasing, and it ends with the last of them, so `slots = n` holds throughout.
command!(EndHeavy, "heavy.end", Heavy, End, |_p| queue_id(), |s, p, now| {
    let Some(e) = s.entries.iter().find(|e| e.ask.id == p.id) else { return Ok(Vec::new()) };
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
}

command!(NoteRun, "heavy.runs", Heavy, Runs, |_p| queue_id(), |s, p, _now| {
    let started = s.entries.iter().any(|e| e.ask.id == p.id && e.started_at.is_some());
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rules {
    pub version: String,
}

// The daemon's own, older ones too: a rollback's binary is refused none of its own gates.
command!(NoteRules, "heavy.rules", Heavy, Rules, |_p| queue_id(), |s, p, _now| {
    crate::only(s.rules != p.version, HeavyEvent::HeavyRules(p.clone()))
});
