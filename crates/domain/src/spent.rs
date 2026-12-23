//! Where a set of issues' time went, and where each attempt's time went,
//! read from what factorium keeps of it and nothing written twice: its worker's
//! events, its heavy runs' rows ([`crate::tracker::RunRow`]), and its session's
//! outbox. Each attempt's time, from its start to its end (a live one's, to
//! now; one before `--since`, from then), is cut into parts that do not
//! overlap: a moment two steps share is the first's of waiting for a landing, a
//! heavy command running, one queued, a park, a declared wait; one in none of
//! them is the session's own (`rest`). The parts sum to `ms`.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::heavy::queue::Held;
use crate::outbox::{Message, OutboxEvent, Sender};
use crate::tracker::RunRow;
use crate::worker::{RedKind, Status, Tokens, WorkerEvent};

/// One attempt: its time from `from` to `to`, ms, what its session spent,
/// and its steps.
#[derive(Clone, Debug)]
pub struct Attempt {
    pub from: i64,
    pub to: i64,
    pub tokens: Option<Tokens>,
    pub steps: Steps,
}

/// One issue and the attempts of it that ran in the time asked.
#[derive(Clone, Debug)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub attempts: Vec<Attempt>,
}

/// What `factorium spent` answers.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Spent {
    pub totals: Totals,
    pub split: Split,
    pub reds: Reds,
    pub landings: Landings,
    pub issues: Vec<Row>,
}

/// How fast the issues landed, in one row: what `factorium spent` answers
/// for each checkout when asked for all of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Landings {
    /// The issues with a landing that landed in the time asked.
    pub issues_landed: usize,
    /// The landings that came back red, and how many of each kind.
    pub reds: usize,
    pub reds_by_kind: BTreeMap<String, usize>,
    /// A landed issue's time from `done` to its landing (its
    /// `split.landing.green`): the median and the most; none: none landed.
    pub to_land_median_ms: Option<i64>,
    pub to_land_max_ms: Option<i64>,
    /// Heavy commands waiting in the queue (`split.heavy_queued.ms`).
    pub heavy_queued_ms: i64,
    /// The median of the issues' own time (each row's `ms`); none: no issue.
    pub issue_median_ms: Option<i64>,
}

/// The middle of `v`, or the mean of its middle two; none: `v` is empty.
fn median(mut v: Vec<i64>) -> Option<i64> {
    v.sort_unstable();
    let n = v.len();
    (n > 0).then(|| (v[(n - 1) / 2] + v[n / 2]) / 2)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Totals {
    pub issues: usize,
    pub attempts: usize,
    /// The attempts' time, summed.
    pub ms: i64,
    /// Summed over the attempts whose harness says; none: none says.
    pub tokens: Option<Tokens>,
    /// The first attempt's start, and the last landing's end: the wall
    /// clock of the round (none: nothing landed).
    pub first_start: Option<i64>,
    pub last_landing: Option<i64>,
    pub wall_ms: Option<i64>,
}

/// The time, cut by what it went to; its parts sum to the time.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Split {
    /// Heavy commands of its own waiting in the queue, by command
    /// (`gate`, `exclusive`, `hold`) and by the kind of reason the queue held them.
    pub heavy_queued: Queued,
    /// The same, running.
    pub heavy_ran: Parts,
    /// From `done` to the landing's end.
    pub landing: Landing,
    /// Declared waits (`worker waiting`), by why.
    pub waits: Parts,
    /// Parks, by why.
    pub parks: Parts,
    /// The session's own: the engine and its tools.
    pub rest: i64,
}

/// A part's ms, and its ms by what.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Parts {
    pub ms: i64,
    pub by: BTreeMap<String, i64>,
}

impl Parts {
    fn add(&mut self, what: &str, ms: i64) {
        self.ms += ms;
        *self.by.entry(what.into()).or_default() += ms;
    }
}

/// Heavy commands waiting: their ms and its ms by command (`by`), and by the
/// kind of reason the queue held them (`by_reason`, as a run's `held` in
/// `issue show --steps`; `unknown`: before a reason was kept).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Queued {
    #[serde(flatten)]
    pub parts: Parts,
    pub by_reason: BTreeMap<String, i64>,
}

impl Queued {
    fn add(&mut self, what: &str, why: Option<Held>, ms: i64) {
        self.parts.add(what, ms);
        *self.by_reason.entry(word_of(why)).or_default() += ms;
    }
}

/// The word of `v`, or `unknown` for records kept before the kind was stored.
fn word_of(v: Option<impl Serialize>) -> String {
    v.map_or("unknown".into(), crate::named)
}

/// Waiting for a landing: one that landed (`green`), one that came back
/// red, by its kind (`unknown`: one kept before reds kept their kind), and one that
/// ended otherwise or still lands (`other`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Landing {
    pub ms: i64,
    pub green: i64,
    pub red: Parts,
    pub other: i64,
}

/// The reds: how many, by kind, and the files that conflicted, ranked by
/// how many landings they broke.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Reds {
    pub count: usize,
    pub by_kind: BTreeMap<String, usize>,
    pub files: Vec<Broke>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Broke {
    pub file: String,
    pub landings: usize,
}

/// One issue's row.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    pub number: u64,
    pub title: String,
    pub attempts: usize,
    pub ms: i64,
    pub tokens: Option<Tokens>,
    pub split: Split,
    pub reds: Reds,
}

/// What took the time from one moment: the order is the precedence.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Took {
    Landing(String),
    Ran(&'static str),
    Queued(&'static str, Option<Held>),
    Park(String),
    Wait(String),
}

/// Where `issues`' time went.
pub fn spent(issues: &[Issue]) -> Spent {
    let mut all = Spent::default();
    let mut to_land = Vec::new();
    for i in issues {
        let mut row = Row { number: i.number, title: i.title.clone(), attempts: i.attempts.len(), ..Row::default() };
        let mut landed = false;
        for a in &i.attempts {
            row.ms += a.to - a.from;
            row.tokens = Tokens::summed(row.tokens, a.tokens);
            split(a, [&mut row.split, &mut all.split]);
            for l in a.steps.landings.iter().filter(|l| l.ended_at.is_some_and(|e| a.from <= e && e <= a.to)) {
                if let Some(red) = &l.red {
                    let kind = red.said();
                    for r in [&mut row.reds, &mut all.reds] {
                        r.count += 1;
                        *r.by_kind.entry(kind.clone()).or_default() += 1;
                        broke(&mut r.files, &red.files, red.kind == Some(RedKind::NoMerge));
                    }
                }
                if l.outcome.as_deref() == Some("landed") {
                    landed = true;
                    all.totals.last_landing = all.totals.last_landing.max(l.ended_at);
                }
            }
            let first = all.totals.first_start.get_or_insert(a.from);
            *first = (*first).min(a.from);
        }
        let t = &mut all.totals;
        (t.issues, t.attempts, t.ms, t.tokens) =
            (t.issues + 1, t.attempts + row.attempts, t.ms + row.ms, Tokens::summed(t.tokens, row.tokens));
        to_land.extend(landed.then_some(row.split.landing.green));
        all.issues.push(row);
    }
    let t = &mut all.totals;
    t.wall_ms = t.first_start.zip(t.last_landing).map(|(f, l)| l - f);
    for r in std::iter::once(&mut all.reds).chain(all.issues.iter_mut().map(|i| &mut i.reds)) {
        r.files.sort_by(|a, b| b.landings.cmp(&a.landings).then_with(|| a.file.cmp(&b.file)));
    }
    all.landings = Landings {
        issues_landed: to_land.len(),
        reds: all.reds.count,
        reds_by_kind: all.reds.by_kind.clone(),
        to_land_max_ms: to_land.iter().copied().max(),
        to_land_median_ms: median(to_land),
        heavy_queued_ms: all.split.heavy_queued.parts.ms,
        issue_median_ms: median(all.issues.iter().map(|r| r.ms).collect()),
    };
    all
}

/// Counts each of `files` once more, a conflict's.
fn broke(ranked: &mut Vec<Broke>, files: &[String], conflict: bool) {
    for f in files.iter().filter(|_| conflict) {
        match ranked.iter_mut().find(|b| &b.file == f) {
            Some(b) => b.landings += 1,
            None => ranked.push(Broke { file: f.clone(), landings: 1 }),
        }
    }
}

impl Split {
    /// Adds `ms` to the part `took` names; none: the session's own.
    fn add(&mut self, took: Option<&Took>, ms: i64) {
        let Some(took) = took else {
            self.rest += ms;
            return;
        };
        match took {
            Took::Landing(outcome) => {
                self.landing.ms += ms;
                match outcome.as_str() {
                    "landed" => self.landing.green += ms,
                    "other" => self.landing.other += ms,
                    kind => self.landing.red.add(kind, ms),
                }
            }
            Took::Ran(what) => self.heavy_ran.add(what, ms),
            Took::Queued(what, why) => self.heavy_queued.add(what, *why, ms),
            Took::Park(why) => self.parks.add(why, ms),
            Took::Wait(why) => self.waits.add(why, ms),
        }
    }
}

/// What a heavy command is: a hold across commands, a gate, or a command
/// run by hand.
fn command(r: &Run) -> &'static str {
    if r.run.hold {
        "hold"
    } else if r.run.gate {
        "gate"
    } else {
        "exclusive"
    }
}

/// Adds attempt `a`'s time, cut into its parts, to each of `into`.
fn split(a: &Attempt, into: [&mut Split; 2]) {
    let s = &a.steps;
    let mut spans: Vec<(i64, i64, Took)> = Vec::new();
    for l in &s.landings {
        let outcome = match (l.outcome.as_deref(), &l.red) {
            (Some("landed"), _) => "landed".to_string(),
            (Some("red"), Some(red)) => red.said(),
            _ => "other".into(),
        };
        spans.push((l.asked_at, l.ended_at.unwrap_or(a.to), Took::Landing(outcome)));
    }
    for r in &s.heavy {
        let what = command(r);
        spans.extend(waits(&r.run, a.to).map(|(why, f, t)| (f, t, Took::Queued(what, why))));
        if let Some(st) = r.run.started_at {
            spans.push((st, r.run.ended_at.unwrap_or(a.to), Took::Ran(what)));
        }
    }
    for (kept, took) in [(&s.parks, Took::Park as fn(String) -> Took), (&s.waits, Took::Wait)] {
        spans.extend(kept.iter().map(|w| (w.at, w.ended_at.unwrap_or(a.to), took(w.why.clone()))));
    }
    let clip = |t: i64| t.clamp(a.from, a.to);
    let spans: Vec<_> = spans.into_iter().map(|(f, t, k)| (clip(f), clip(t), k)).filter(|(f, t, _)| f < t).collect();
    let mut cuts: Vec<i64> = spans.iter().flat_map(|(f, t, _)| [*f, *t]).chain([a.from, a.to]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let [mine, all] = into;
    for w in cuts.windows(2) {
        let took = spans.iter().filter(|(f, t, _)| *f <= w[0] && w[1] <= *t).map(|(.., k)| k).min();
        mine.add(took, w[1] - w[0]);
        all.add(took, w[1] - w[0]);
    }
}

/// An attempt's steps: each has its start and end, in ms; one still open, none.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Steps {
    /// Each heavy command it ran (`worker gate`, `worker exclusive`, a hold).
    heavy: Vec<Run>,
    /// Each `done`, from the ask to how it ended.
    landings: Vec<LandingStep>,
    /// Each wait it declared (`worker waiting`), until when it declared it.
    waits: Vec<Span>,
    /// Each time it was parked: behind what its issue waits for, or on its engine's limit.
    parks: Vec<Span>,
    /// Each message passed to its session: who from, when given, and when it reached it.
    messages: Vec<Told>,
}

/// One heavy command as its row keeps it, with its wait and its run apart.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Run {
    #[serde(flatten)]
    run: RunRow,
    queued_ms: i64,
    ran_ms: Option<i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    held: BTreeMap<Held, i64>,
}

impl Run {
    fn of(r: &RunRow, now: i64) -> Run {
        let ran_ms = r.started_at.map(|s| (r.ended_at.unwrap_or(now) - s).max(0));
        let (mut queued_ms, mut held) = (0, BTreeMap::new());
        for (kind, from, to) in waits(r, now) {
            queued_ms += to - from;
            if let Some(k) = kind {
                *held.entry(k).or_default() += to - from;
            }
        }
        Run { run: r.clone(), queued_ms: queued_ms.max(0), ran_ms, held }
    }
}

/// `r`'s wait in spans, each with the kind of reason that held it.
fn waits(r: &RunRow, now: i64) -> impl Iterator<Item = (Option<Held>, i64, i64)> + '_ {
    let granted_or = r.started_at.or(r.ended_at).unwrap_or(now);
    let first = r.held_from.first().map_or(granted_or, |h| h.at.min(granted_or));
    let ends = r.held_from.iter().skip(1).map(|h| h.at).chain([granted_or]);
    let kept = r.held_from.iter().zip(ends).map(|(h, to)| (Some(h.kind), h.at, to.max(h.at)));
    [(None, r.asked_at, first)].into_iter().chain(kept)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct LandingStep {
    asked_at: i64,
    checked: Vec<Checked>,
    gates: Vec<Run>,
    ended_at: Option<i64>,
    outcome: Option<String>,
    commit: Option<String>,
    red: Option<Red>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Checked {
    at: i64,
    tip: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Red {
    kind: Option<RedKind>,
    files: Vec<String>,
    tip: Option<String>,
    moved: bool,
    told: Option<Told>,
}

impl Red {
    /// Its kind's word: `unknown` for one kept before reds kept their kind.
    fn said(&self) -> String {
        word_of(self.kind)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Span {
    why: String,
    at: i64,
    until: Option<i64>,
    ended_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Told {
    n: u64,
    from: Sender,
    at: i64,
    delivery: Option<&'static str>,
    reached_at: Option<i64>,
}

/// The steps of an attempt from `events`, `runs`, and `outbox`; `now` ends nothing.
pub fn steps(events: &[(i64, WorkerEvent)], runs: &[RunRow], outbox: &[(i64, OutboxEvent)], now: i64) -> Steps {
    let shown =
        |lands: bool| runs.iter().filter(move |r| r.lands == lands && (r.started_at.is_some() || r.ended_at.is_none()));
    let mut s =
        Steps { heavy: shown(false).map(|r| Run::of(r, now)).collect(), messages: told(outbox), ..Steps::default() };
    let span = |why: String, at: i64, until: Option<i64>| Span { why, at, until, ended_at: None };
    for (at, e) in events {
        let at = *at;
        if let Some(st) = e.standing() {
            if let Some(l) = s.landings.last_mut().filter(|l| l.ended_at.is_none() && st.status != Status::Landing) {
                l.ended_at = Some(at);
                l.outcome = Some(word(st.status, e));
            }
            close(&mut s.waits, at);
        }
        let landing = s.landings.last_mut();
        match e {
            WorkerEvent::LandingAsked { at } => {
                s.landings.push(LandingStep { asked_at: *at, ..LandingStep::default() })
            }
            WorkerEvent::MergeChecked { tip } => {
                landing.into_iter().for_each(|l| l.checked.push(Checked { at, tip: tip.clone() }))
            }
            WorkerEvent::LandingRed { at: red_at, tip, moved, kind, files, .. } => {
                let told = s.messages.iter().find(|m| m.from == Sender::Factorium && m.at >= *red_at).cloned();
                if let Some(l) = landing {
                    l.red = Some(Red { kind: *kind, files: files.clone(), tip: tip.clone(), moved: *moved, told });
                }
            }
            WorkerEvent::WorkerLanded { commit, .. } => {
                landing.into_iter().for_each(|l| l.commit = Some(commit.clone()))
            }
            WorkerEvent::WaitDeclared(d) => s.waits.push(span(d.why.clone(), d.at, Some(d.until))),
            WorkerEvent::WaitEnded => close(&mut s.waits, at),
            WorkerEvent::WorkerParked => s.parks.push(span("(no reason given)".into(), at, None)),
            WorkerEvent::ParkedBehind { why } => s.parks.push(span(why.clone(), at, None)),
            WorkerEvent::WorkerLimited(l) => {
                s.parks.push(span(format!("its engine is at its limit: {}", l.said), l.at, Some(l.until)))
            }
            _ => {}
        }
        if matches!(
            e,
            WorkerEvent::WorkerUnparked
                | WorkerEvent::WorkerResumed { .. }
                | WorkerEvent::WorkerLanded { .. }
                | WorkerEvent::WorkerEnded { .. }
        ) {
            close(&mut s.parks, at);
        }
    }
    for l in &mut s.landings {
        let within = |r: &&RunRow| r.asked_at >= l.asked_at && l.ended_at.is_none_or(|e| r.asked_at <= e);
        l.gates = shown(true).filter(within).map(|r| Run::of(r, now)).collect();
    }
    s
}

fn close(spans: &mut [Span], at: i64) {
    spans.iter_mut().filter(|s| s.ended_at.is_none()).for_each(|s| s.ended_at = Some(at));
}

fn word(status: Status, e: &WorkerEvent) -> String {
    match e {
        WorkerEvent::LandingRed { .. } => "red".into(),
        WorkerEvent::WorkerLanded { .. } => "landed".into(),
        _ => crate::named(status),
    }
}

fn told(outbox: &[(i64, OutboxEvent)]) -> Vec<Told> {
    let mut all: Vec<Told> = Vec::new();
    for (at, e) in outbox {
        match e {
            OutboxEvent::Given(Message { n, from, at: given, .. }) => {
                all.push(Told { n: *n, from: from.clone(), at: *given, delivery: None, reached_at: None })
            }
            OutboxEvent::Tried { n, outcome } => {
                if let Some(m) = all.iter_mut().find(|m| m.n == *n) {
                    m.delivery = Some(outcome.word());
                    if outcome.arrived() && m.reached_at.is_none() {
                        m.reached_at = Some(*at);
                    }
                }
            }
        }
    }
    all
}
