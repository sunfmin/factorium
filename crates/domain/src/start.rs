//! The start: every ready issue no worker holds, in the order they start,
//! with its verdict: it starts now, or what holds it, each reason typed. The
//! tick starts the first that starts; doctor shows them all. The one home of
//! the rule.
//!
//! The order (ADR 0020): the urgent first, then those that start ahead (a
//! promotion's mutants issue), then the ordinary order: idle work's issues
//! the tasks window holds last (ADR 0014); the checkout with the fewest live
//! workers first; among those, one a live worker of its checkout
//! waits for (parked behind it); then the one ready longest; then by checkout
//! and number, so the order is total.
//!
//! What holds one, in turn: its own waits (a claim, an open blocker, its
//! time, the tasks window while it is closed), each named; else its checkout's cap (`workers_per_checkout` live
//! workers, parked ones among them), which holds none urgent, starting ahead
//! or waited for by a live worker of its own checkout (else its parked
//! workers hold the place it needs, ADR 0057); else admission (the host's
//! memory and disk, ADR 0058), the kit's answer and its role's readiness,
//! each that holds it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use serde::{Deserialize, Serialize};

use crate::heavy::Window;
use crate::issue::{On, urgent_first};
use crate::settings::{Setting, Settings};
use crate::tracker::IssueRow;

/// What the host read, as the rules see it (ADR 0058).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub cpu_busy: u64,
    /// How long before it was read the window `cpu_busy` is over may have begun, ms.
    pub cpu_over_ms: i64,
    pub cores: u64,
    /// The last minute's load average, in percent of the cores: kept with
    /// each heavy run, bounding nothing.
    pub load: u64,
    pub memory_free: u64,
    /// Memory used, MiB, as `memory_used_max_mib` measures it.
    pub memory_used_mib: u64,
    pub disk_free: u64,
}

const GIB: u64 = 1 << 30;

impl Reading {
    /// Whether the disk is under its floor: the time to reclaim `target/`.
    pub fn disk_short(&self, s: &Settings) -> bool {
        self.disk_free < s.get(Setting::DiskFloorGib) * GIB
    }

    /// Why the disk is under its floor, if it is.
    pub fn low_disk(&self, s: &Settings) -> Option<String> {
        self.disk_short(s).then(|| {
            // In tenths cut, not rounded: a byte under the floor never reads as the floor.
            let tenths = (self.disk_free as u128 * 10 / GIB as u128) as u64;
            let floor = s.get(Setting::DiskFloorGib);
            format!("disk: {}.{} GiB free, under the floor of {floor} GiB", tenths / 10, tenths % 10)
        })
    }

    /// Why too little memory is free, if it is.
    pub fn low_memory(&self, s: &Settings) -> Option<String> {
        let min = s.get(Setting::MemoryFreeMin);
        (self.memory_free < min).then(|| format!("memory: {}% free, under {min}%", self.memory_free))
    }

    /// Why the host's memory used is past `memory_used_max_mib`, if it is set and it is.
    pub fn over_memory(&self, s: &Settings) -> Option<String> {
        let max = s.get(Setting::MemoryUsedMaxMib);
        (max > 0 && self.memory_used_mib > max)
            .then(|| format!("memory: {} MiB used, over {max} MiB", self.memory_used_mib))
    }

    /// Every reason admission holds a start, the disk first: each reading
    /// beside its limit, in the limit's unit.
    pub fn holds(&self, s: &Settings) -> Vec<Reason> {
        let disk = self.low_disk(s).map(|why| Reason { kind: Kind::Disk, why });
        let memory = [self.low_memory(s), self.over_memory(s)]
            .into_iter()
            .flatten()
            .map(|why| Reason { kind: Kind::Memory, why });
        disk.into_iter().chain(memory).collect()
    }
}

/// What kind of thing holds a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A command acts on its worktrees.
    Claim,
    /// An issue it waits for is open.
    Blocker,
    /// Its time has not come.
    NotBefore,
    /// Idle work filed it, and the tasks window is closed.
    Window,
    /// Its checkout runs `workers_per_checkout` live workers.
    Cap,
    /// No harness or account can start it now.
    Kit,
    /// Its role lacks what it needs of this host, or is not checked yet.
    Role,
    /// Admission: too little memory.
    Memory,
    /// Admission: the disk under its floor.
    Disk,
}

impl Kind {
    /// Its name, as a reason begins with it and a finding's key holds it.
    pub fn name(self) -> String {
        crate::named(self).replace('_', " ")
    }

    /// Whether it holds the host's start rather than the issue's own: admission
    /// and the kit, what the tick notes and doctor's `unstarted` names.
    pub fn of_host(self) -> bool {
        matches!(self, Kind::Memory | Kind::Disk | Kind::Kit)
    }
}

/// One thing that holds a start: its kind, and why, said as `<kind>: …`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub kind: Kind,
    pub why: String,
}

impl Reason {
    /// `kind`, for `what`.
    pub fn new(kind: Kind, what: impl Display) -> Reason {
        Reason { kind, why: format!("{}: {what}", kind.name()) }
    }

    /// `issue` (`web#3`) claimed: `what` acts on it.
    pub fn claim(issue: &str, what: impl Display) -> Reason {
        Reason::new(Kind::Claim, format!("{issue}: {what}"))
    }

    /// The role `dir` not ready: its last check found it lacking `what`, or, none, no check
    /// on what this host has now has found it ready yet.
    pub fn role(dir: &str, lacks: Option<String>) -> Reason {
        match lacks {
            Some(what) => Reason::new(Kind::Role, format!("{dir} lacks what its workers need: {what}")),
            None => Reason::new(Kind::Role, format!("{dir} is not checked on this host yet")),
        }
    }
}

/// A ready issue no worker holds, of a listed checkout, as the start reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub row: IssueRow,
    /// Its role, account and model, which the kit is asked about.
    pub on: On,
    /// What acts on its worktrees, if a claim holds it.
    pub claim: Option<String>,
    /// The issues it waits for that are open, each as the CLI names it.
    pub blockers: Vec<String>,
    /// Not to start before then (ms), if set.
    pub not_before: Option<i64>,
    /// Whether the tasks window holds it while it is closed ([`by_window`]).
    #[serde(default)]
    pub by_window: bool,
}

impl Ready {
    /// `checkout#number`.
    pub fn issue(&self) -> String {
        format!("{}#{}", self.row.checkout, self.row.number)
    }

    /// Its own waits at `now` (a claim, its blockers, its time, the tasks
    /// `window` closed), each named.
    fn waits(&self, now: i64, window: Option<Window>) -> Vec<Reason> {
        let issue = self.issue();
        let mut why = Vec::new();
        if let Some(c) = &self.claim {
            why.push(Reason::claim(&issue, c));
        }
        if !self.blockers.is_empty() {
            why.push(Reason::new(Kind::Blocker, format!("{issue} waits for {}", self.blockers.join(", "))));
        }
        if let Some(at) = self.not_before.filter(|at| *at > now) {
            why.push(Reason::new(Kind::NotBefore, format!("{issue} waits until {}", crate::when::utc(at))));
        }
        if let Some(w) = window.filter(|_| self.by_window)
            && let Some(at) = w.opens_at(now)
        {
            let opens = crate::when::local(at, i64::from(w.offset) * 60);
            let what = format!("{issue}, idle work's tasks, starts only within `tasks_window` {}", w.shown());
            why.push(Reason::new(Kind::Window, format!("{what}: it opens at {opens}")));
        }
        why
    }
}

/// How far the start decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// Every ready issue, the kit and the role asked for each one nothing else
    /// holds: doctor's.
    All,
    /// Up to the first that starts, asking nothing while admission holds every
    /// start: the tick's.
    Start,
}

/// The verdict on one ready issue: it starts now if nothing holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub ready: Ready,
    pub holds: Vec<Reason>,
}

impl Verdict {
    pub fn starts(&self) -> bool {
        self.holds.is_empty()
    }
}

/// A checkout at its cap holding ready issues: its live workers, the cap,
/// and those issues, in the order they start.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Capped {
    pub checkout: String,
    pub live: usize,
    pub cap: u64,
    pub waiting: Vec<String>,
}

/// The verdicts, in the order the issues start.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Verdicts {
    pub all: Vec<Verdict>,
    /// The ready issues not urgent and waiting for nothing that the first to
    /// start goes ahead of, if it is urgent: those before it in the ordinary
    /// order.
    pub ahead_of: Vec<String>,
    live: Live,
    cap: u64,
}

impl Verdicts {
    /// The first issue that starts, if one does.
    pub fn first_start(&self) -> Option<&Verdict> {
        self.all.iter().find(|v| v.starts())
    }

    /// What holds the host's start, while none starts: the first reason of
    /// the host's ([`Kind::of_host`]) any issue is held by.
    pub fn held(&self) -> Option<&Reason> {
        self.of_host().next()
    }

    /// Every reason of the host's that holds an issue, each once, while none
    /// starts; none while one does, or none is held but by its own waits.
    pub fn unstarted(&self) -> Vec<&Reason> {
        let mut why: Vec<&Reason> = Vec::new();
        for r in self.of_host() {
            if !why.contains(&r) {
                why.push(r);
            }
        }
        why
    }

    /// The reasons of the host's that hold issues, in their order, while none starts.
    fn of_host(&self) -> impl Iterator<Item = &Reason> {
        let none = self.first_start().is_none();
        self.all.iter().filter(move |_| none).flat_map(|v| &v.holds).filter(|r| r.kind.of_host())
    }

    /// Each checkout at its cap that holds ready issues, by checkout.
    pub fn capped(&self) -> Vec<Capped> {
        let mut held = BTreeMap::<&str, Vec<String>>::new();
        for v in self.all.iter().filter(|v| v.holds.iter().any(|r| r.kind == Kind::Cap)) {
            held.entry(&v.ready.row.checkout).or_default().push(v.ready.issue());
        }
        (held.into_iter())
            .map(|(c, waiting)| Capped { checkout: c.into(), live: self.live.on(c), cap: self.cap, waiting })
            .collect()
    }

    /// Each issue held only until its time, and until when (ms).
    pub fn timed(&self) -> impl Iterator<Item = (String, i64)> + '_ {
        (self.all.iter().filter(|v| v.holds.iter().any(|r| r.kind == Kind::NotBefore)))
            .filter_map(|v| Some((v.ready.issue(), v.ready.not_before?)))
    }
}

/// The verdicts on `ready`, the `live` workers holding what they do of each
/// checkout, its cap `cap`, at `now`, the tasks window `window` (none: off),
/// the host read as `reading`; `ask`
/// answers what the kit and the role hold of an issue nothing else holds
/// (a [`Kind::Kit`] reason, [`Reason::role`]).
#[allow(clippy::too_many_arguments)]
pub async fn decide<E>(
    ready: Vec<Ready>,
    live: Live,
    cap: u64,
    reading: &Reading,
    s: &Settings,
    (now, window): (i64, Option<Window>),
    until: Until,
    mut ask: impl AsyncFnMut(&Ready) -> Result<Vec<Reason>, E>,
) -> Result<Verdicts, E> {
    let mut ready = ready;
    ready.sort_by_cached_key(|r| {
        let (last, r) = (r.by_window && window.is_some(), &r.row);
        (last, live.on(&r.checkout), !live.awaits(r), r.ready_at, r.checkout.clone(), r.number)
    });
    // The ordinary order, each with whether it is urgent or waits for anything: what an urgent start goes ahead of.
    let waits = |r: &Ready| r.row.urgent || r.waits(now, window).iter().any(|w| w.kind != Kind::Claim);
    let ordinary: Vec<(String, bool)> = ready.iter().map(|r| (r.issue(), waits(r))).collect();
    urgent_first(&mut ready, |r| r.row.ahead);
    urgent_first(&mut ready, |r| r.row.urgent);
    let admission = reading.holds(s);
    let mut all = Vec::new();
    let mut ahead_of = Vec::new();
    for r in ready {
        let waits = r.waits(now, window);
        let holds = if !waits.is_empty() {
            waits
        } else if capped(&live, &r.row, cap) {
            vec![Reason::new(
                Kind::Cap,
                format!("{} runs {} live workers, its cap {cap}", r.row.checkout, live.on(&r.row.checkout)),
            )]
        } else if until == Until::Start && !admission.is_empty() {
            admission.clone()
        } else {
            let mut holds = admission.clone();
            holds.extend(ask(&r).await?);
            holds
        };
        let first = holds.is_empty() && !all.iter().any(Verdict::starts);
        if first && r.row.urgent {
            let me = r.issue();
            ahead_of =
                ordinary.iter().take_while(|(i, _)| *i != me).filter(|(_, w)| !w).map(|(i, _)| i.clone()).collect();
        }
        all.push(Verdict { ready: r, holds });
        if first && until == Until::Start {
            break;
        }
    }
    Ok(Verdicts { all, ahead_of, live, cap })
}

/// What the live workers hold of each checkout: how many there are, and
/// the issues of their own checkout that their issues wait for (a worker
/// whose issue is blocked is parked behind them).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Live {
    workers: BTreeMap<String, usize>,
    awaited: BTreeSet<(String, u64)>,
}

impl Live {
    /// From each live worker's checkout and what its issue waits for.
    pub fn of<'a>(workers: impl IntoIterator<Item = (&'a str, &'a [crate::issue::Across])>) -> Live {
        let mut live = Live::default();
        for (checkout, waits) in workers {
            *live.workers.entry(checkout.to_string()).or_default() += 1;
            let own = waits.iter().filter(|a| a.checkout == checkout);
            live.awaited.extend(own.map(|a| (a.checkout.clone(), a.number)));
        }
        live
    }

    /// How many live workers `checkout` has, those in landing and those parked among them.
    pub fn on(&self, checkout: &str) -> usize {
        self.workers.get(checkout).copied().unwrap_or(0)
    }

    /// Whether a live worker of its own checkout waits for `issue`.
    fn awaits(&self, issue: &IssueRow) -> bool {
        self.awaited.contains(&(issue.checkout.clone(), issue.number))
    }
}

/// Whether its checkout's cap holds the start of `issue`: neither urgent,
/// nor starting ahead, nor waited for by a live worker of its checkout
/// (parked behind it, that worker frees its place only once it starts),
/// and its checkout runs `cap` live workers or more.
fn capped(live: &Live, issue: &IssueRow, cap: u64) -> bool {
    !issue.urgent && !issue.ahead && !live.awaits(issue) && live.on(&issue.checkout) as u64 >= cap
}

/// Whether `issue` may wait for the tasks window: idle work filed it
/// ([`crate::idle::filed`]), it is not urgent, and no worker holds it.
pub fn may_wait(issue: &crate::issue::Issue) -> bool {
    crate::idle::filed(issue) && !issue.urgent && issue.worker.is_none()
}

/// The `open` issues the tasks window holds while it is closed: each that may
/// wait for it ([`may_wait`]), unless an open issue the window does not hold
/// waits for it.
pub fn by_window(open: &[crate::issue::Issue]) -> BTreeSet<(String, u64)> {
    let key = |i: &crate::issue::Issue| (i.checkout.clone(), i.number);
    let mut held: BTreeSet<_> = open.iter().filter(|i| may_wait(i)).map(key).collect();
    loop {
        let freed: Vec<_> = (open.iter().filter(|i| !held.contains(&key(i))))
            .flat_map(|i| i.waits.iter().map(|a| (a.checkout.clone(), a.number)))
            .filter(|w| held.contains(w))
            .collect();
        if freed.is_empty() {
            return held;
        }
        for w in freed {
            held.remove(&w);
        }
    }
}
