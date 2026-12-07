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

use crate::admission::{self, Reading};
use crate::heavy::Window;
use crate::issue::{On, urgent_first};
use crate::settings::Settings;
use crate::tracker::IssueRow;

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
    pub fn name(self) -> &'static str {
        match self {
            Kind::Claim => "claim",
            Kind::Blocker => "blocker",
            Kind::NotBefore => "not before",
            Kind::Window => "window",
            Kind::Cap => "cap",
            Kind::Kit => "kit",
            Kind::Role => "role",
            Kind::Memory => "memory",
            Kind::Disk => "disk",
        }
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

    /// The tasks `window`, if it holds it at `now`: closed, and it is one it holds.
    fn windowed(&self, now: i64, window: Option<Window>) -> Option<Window> {
        window.filter(|w| self.by_window && w.open_for(now).is_none())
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
        if let Some(w) = self.windowed(now, window) {
            let opens = crate::when::local(w.opens_at(now), i64::from(w.offset) * 60);
            let what = format!("{issue}, idle work's task, starts only within `tasks_window` {}", w.shown());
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
        (
            r.by_window && window.is_some(),
            live.on(&r.row.checkout),
            !live.awaits(&r.row),
            r.row.ready_at,
            r.row.checkout.clone(),
            r.row.number,
        )
    });
    // The ordinary order, each with whether it is urgent or waits for anything: what an urgent start goes ahead of.
    let waits = |r: &Ready| {
        r.row.urgent
            || !r.blockers.is_empty()
            || r.not_before.is_some_and(|at| at > now)
            || r.windowed(now, window).is_some()
    };
    let ordinary: Vec<(String, bool)> = ready.iter().map(|r| (r.issue(), waits(r))).collect();
    urgent_first(&mut ready, |r| r.row.ahead);
    urgent_first(&mut ready, |r| r.row.urgent);
    let admission = admission::holds(reading, s);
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

/// Whether `issue` may wait for the tasks window: idle work filed it (it
/// carries its task, not a promotion's mutants issue's), it is not urgent,
/// and no worker holds it.
pub fn may_wait(issue: &crate::issue::Issue) -> bool {
    let task = issue.task.as_ref();
    task.is_some() && !crate::mutants::ahead(task) && !issue.urgent && issue.worker.is_none()
}

/// An open issue as the tasks window reads it: whether it may wait for the
/// window ([`may_wait`]), and the issues it waits for.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub issue: (String, u64),
    pub task: bool,
    pub waits: Vec<(String, u64)>,
}

/// The open issues the tasks window holds while it is closed: each that may
/// wait for it ([`Open::task`]), unless an open issue the window does not
/// hold waits for it.
pub fn by_window(open: &[Open]) -> BTreeSet<(String, u64)> {
    let mut held: BTreeSet<_> = open.iter().filter(|o| o.task).map(|o| o.issue.clone()).collect();
    loop {
        let freed: Vec<_> = (open.iter().filter(|o| !held.contains(&o.issue)))
            .flat_map(|o| &o.waits)
            .filter(|w| held.contains(*w))
            .cloned()
            .collect();
        if freed.is_empty() {
            return held;
        }
        for w in freed {
            held.remove(&w);
        }
    }
}
