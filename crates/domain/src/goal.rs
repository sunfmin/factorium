//! A goal: one thing the owner asked for, and the issues that make it, of any
//! checkouts (docs/adr/0069-a-goal-is-kept-in-factorium-and-done-when-installed.md).
//! Kept are its name, the owner's words and which issues are its; how far it
//! is, what does not move and when it will be done are read from the issues
//! each time ([`Goal::read`]), never kept, and change nothing of what starts when.

use std::collections::{BTreeMap, BTreeSet};

use factum_core::{Aggregate, Rejection, Uuid};
use serde::{Deserialize, Serialize};

use crate::issue::{Across, IssueRef};
use crate::line::{CutsHeld, NoCut};
use crate::settings::{Setting, Settings, Time};
use crate::watch::{Found, Watch};
use crate::when::minutes;
use crate::{command, id, no};

/// The one stream of the host's goals: an issue is of one of them or none,
/// which only a state that holds them all can refuse.
pub fn goals_id() -> Uuid {
    id("goals")
}

/// An issue of a goal, and what the owner will see once it is done, in a
/// line, if it says: `web#3: <the line>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub issue: IssueRef,
    pub sees: Option<String>,
}

impl Part {
    pub fn new(issue: IssueRef, sees: Option<String>) -> Part {
        Part { issue, sees: sees.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) }
    }
}

impl std::str::FromStr for Part {
    type Err = String;

    fn from_str(s: &str) -> Result<Part, String> {
        let (issue, sees) = s.split_once(':').map_or((s, None), |(i, l)| (i, Some(l.to_string())));
        Ok(Part::new(IssueRef::parse(issue.trim())?, sees))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    #[serde(flatten)]
    pub kept: Kept,
    pub parts: Vec<Part>,
    /// How many issues were ever put in it: one put in after it was done
    /// makes it another goal to be done, told again.
    pub puts: u64,
}

/// What its answer shows as it is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// Its name, in the owner's language.
    pub name: String,
    /// The owner's words that asked for it.
    pub words: String,
    /// When it was made (ms).
    pub at: i64,
    pub dropped: Option<Dropped>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dropped {
    pub why: String,
    pub at: i64,
}

/// Every goal, by its number.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Goals {
    pub all: BTreeMap<u64, Goal>,
}

impl Goals {
    /// The goal `issue` is of, its number, and its part there: a dropped one holds none.
    pub fn of(&self, issue: &IssueRef) -> Option<(u64, &Goal, &Part)> {
        let kept = self.all.iter().filter(|(_, g)| g.kept.dropped.is_none());
        kept.flat_map(|(n, g)| g.parts.iter().map(move |p| (*n, g, p))).find(|(_, _, p)| p.issue == *issue)
    }

    /// Goal `n`, refused when there is none (`no_goal`).
    pub fn get(&self, n: u64) -> Result<&Goal, Rejection> {
        let none = || no("no_goal", format!("there is no goal {n}: `factorium goal list` answers the open ones"));
        self.all.get(&n).map_or_else(none, Ok)
    }

    /// Goal `n` to change: refused, too, when it was dropped (`dropped`).
    pub fn kept(&self, n: u64) -> Result<&Goal, Rejection> {
        let g = self.get(n)?;
        match &g.kept.dropped {
            Some(d) => no("dropped", format!("goal {n} was dropped: {}", d.why)),
            None => Ok(g),
        }
    }

    /// Refuses (`other_goal`) parts of a goal other than `n`.
    fn free(&self, n: u64, parts: &[Part]) -> Result<(), Rejection> {
        for p in parts {
            if let Some((m, g, _)) = self.of(&p.issue).filter(|(m, ..)| *m != n) {
                let i = &p.issue;
                let why = format!(
                    "{i} is of goal {m}, {}: an issue is of one goal or none. Take it out first: \
                     `factorium goal take {m} {i}`",
                    g.kept.name
                );
                return no("other_goal", why);
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum GoalEvent {
    GoalAdded { goal: u64, name: String, words: String, at: i64 },
    GoalEdited { goal: u64, name: String, words: String },
    IssuesPut(Put),
    IssuesTaken(Take),
    GoalDropped { goal: u64, why: String, at: i64 },
}

pub struct GoalList;

impl Aggregate for GoalList {
    const NAME: &'static str = "goal";
    type State = Goals;
    type Event = GoalEvent;

    fn evolve(s: &mut Goals, event: GoalEvent) {
        match event {
            GoalEvent::GoalAdded { goal, name, words, at } => {
                let kept = Kept { name, words, at, dropped: None };
                s.all.insert(goal, Goal { kept, ..Goal::default() });
            }
            GoalEvent::GoalEdited { goal, name, words } => {
                s.all.entry(goal).and_modify(|g| (g.kept.name, g.kept.words) = (name, words));
            }
            GoalEvent::IssuesPut(Put { goal, parts }) => {
                let g = s.all.entry(goal).or_default();
                for p in parts {
                    match g.parts.iter_mut().find(|q| q.issue == p.issue) {
                        Some(q) => q.sees = p.sees.or(q.sees.take()),
                        None => {
                            g.parts.push(p);
                            g.puts += 1;
                        }
                    }
                }
            }
            GoalEvent::IssuesTaken(Take { goal, issues }) => {
                s.all.entry(goal).and_modify(|g| g.parts.retain(|p| !issues.contains(&p.issue)));
            }
            GoalEvent::GoalDropped { goal, why, at } => {
                s.all.entry(goal).and_modify(|g| g.kept.dropped = Some(Dropped { why, at }));
            }
        }
    }
}

/// `text` trimmed, refused `code` when that leaves nothing.
fn said(text: &str, code: &str, why: &str) -> Result<String, Rejection> {
    match text.trim() {
        "" => no(code, why),
        t => Ok(t.to_string()),
    }
}

const NO_NAME: &str = "name the goal, in the owner's language";
const NO_WORDS: &str = "give the owner's words that asked for it, as they said them";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct New {
    pub name: String,
    pub words: String,
    pub parts: Vec<Part>,
}

command!(AddGoal, "goal.add", GoalList, New, |_p| goals_id(), |s, p, now| {
    let goal = s.all.keys().last().map_or(1, |n| n + 1);
    let (name, words) = (said(&p.name, "no_name", NO_NAME)?, said(&p.words, "no_words", NO_WORDS)?);
    s.free(goal, &p.parts)?;
    let mut ev = vec![GoalEvent::GoalAdded { goal, name, words, at: now.0 }];
    if !p.parts.is_empty() {
        ev.push(GoalEvent::IssuesPut(Put { goal, parts: p.parts.clone() }));
    }
    Ok(ev)
});

/// A goal's name and words, each changed if given.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reword {
    pub goal: u64,
    pub name: Option<String>,
    pub words: Option<String>,
}

command!(EditGoal, "goal.edit", GoalList, Reword, |_p| goals_id(), |s, p, now| {
    let g = s.kept(p.goal)?;
    let name = said(p.name.as_ref().unwrap_or(&g.kept.name), "no_name", NO_NAME)?;
    let words = said(p.words.as_ref().unwrap_or(&g.kept.words), "no_words", NO_WORDS)?;
    Ok(vec![GoalEvent::GoalEdited { goal: p.goal, name, words }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Put {
    pub goal: u64,
    pub parts: Vec<Part>,
}

command!(PutIssues, "goal.put", GoalList, Put, |_p| goals_id(), |s, p, now| {
    s.kept(p.goal)?;
    s.free(p.goal, &p.parts)?;
    Ok(vec![GoalEvent::IssuesPut(p.clone())])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Take {
    pub goal: u64,
    pub issues: Vec<IssueRef>,
}

command!(TakeIssues, "goal.take", GoalList, Take, |_p| goals_id(), |s, p, now| {
    let g = s.kept(p.goal)?;
    if let Some(i) = p.issues.iter().find(|i| !g.parts.iter().any(|q| q.issue == **i)) {
        return no("not_in_goal", format!("{i} is not of goal {}", p.goal));
    }
    Ok(vec![GoalEvent::IssuesTaken(p.clone())])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Drop {
    pub goal: u64,
    pub why: String,
}

command!(DropGoal, "goal.drop", GoalList, Drop, |_p| goals_id(), |s, p, now| {
    s.kept(p.goal)?;
    let why = said(&p.why, "no_reason", "say why the goal is dropped")?;
    Ok(vec![GoalEvent::GoalDropped { goal: p.goal, why, at: now.0 }])
});

/// The landings a checkout's pace is read from: its last this many.
pub const RECENT: usize = 40;
/// Fewer landings, or cuts' waits, than this are too few to go by.
const ENOUGH: usize = 5;
/// The range a time is given in: the pace's lower quartile to its ninth
/// tenth. Wider above, as what others wait for takes longer than most landings (ADR 0069).
const LOW: f64 = 0.25;
const HIGH: f64 = 0.9;

/// How fast a checkout goes, from its last [`RECENT`] landings: from its
/// worker's start to each landing, and from each landing to its cut (ms).
#[derive(Clone, Debug, Default)]
pub struct Pace {
    pub took: Vec<i64>,
    pub cut_after: Vec<i64>,
}

/// Where an issue stands, as a goal reads it.
#[derive(Clone, Debug)]
pub enum Stand {
    /// No worker is on it, or one parked behind what it waits for.
    Waits,
    /// It waits for a person, and why.
    Asks(Option<String>),
    /// A worker is on it, since when (ms); `None`: its start is not
    /// recorded yet, so how long it has taken is unknown.
    UnderWay { since: Option<i64>, at: At },
    /// Landed, and its checkout cuts: in no installed cut yet, since it landed.
    Uncut { since: i64, never: Option<NoCut> },
    /// Closed, with its reason. `finished`: its work done, landed (and
    /// installed, where its checkout cuts) or changing no code.
    Closed { finished: bool, reason: String },
}

/// What an issue under way is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum At {
    Working,
    /// Its heavy command waits in the queue.
    Queued,
    /// Its worker waits for the watch.
    Watch,
    Landing,
    /// Landed: its checkout's cut is not made yet.
    Cut,
}

/// An issue of a goal, or one that one waits for, as read now.
#[derive(Clone, Debug)]
pub struct Seen {
    pub title: String,
    pub stand: Stand,
    pub waits: Vec<Across>,
    /// Not to start before then (ms).
    pub not_before: Option<i64>,
}

/// What a goal is read from: its issues and every one they wait for, the
/// pace of each checkout of one not done, and the checkouts that cut.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub now: i64,
    pub issues: BTreeMap<IssueRef, Seen>,
    pub paces: BTreeMap<String, Pace>,
    pub cuts: BTreeSet<String>,
    /// Checkouts off the list (`checkout remove`): their own parts open no finding.
    pub removed: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Open,
    Done,
    Dropped,
}

/// A goal as it stands now: what `goal show` answers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub goal: u64,
    #[serde(flatten)]
    pub kept: Kept,
    pub state: State,
    /// How many issues it has.
    pub of: usize,
    /// What waits for the owner.
    pub asks: Vec<Asked>,
    pub stuck: Vec<Stuck>,
    pub done: Vec<DonePart>,
    pub under_way: Vec<UnderWay>,
    pub waiting: Vec<Waiting>,
    pub when: When,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    pub issue: IssueRef,
    pub title: String,
    pub why: Option<String>,
}

/// An issue that does not move as things are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stuck {
    pub issue: IssueRef,
    pub title: String,
    pub cause: Cause,
    /// `cause`, said.
    pub why: String,
}

/// Why an issue does not move.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// It waits for an issue closed, its work not done.
    Unlanded { on: IssueRef, reason: String },
    /// It waits for an open issue whose checkout is off the list.
    Removed { on: IssueRef },
    /// It waits for an issue that waits for a person.
    Person { on: IssueRef, why: Option<String> },
    /// What it waits for waits for it.
    Circle { on: IssueRef },
    /// It waits, outside it, for an issue in a circle of waits: `on`, which waits for `through`.
    Circled { on: IssueRef, through: IssueRef },
    /// It waits for a cut of the checkout, or is in none, and none is made as things are.
    Uncut { checkout: String, why: String },
    /// As `Uncut`, the checkout's cuts being held for an issue that waits for a person.
    CutHeld {
        checkout: String,
        #[serde(flatten)]
        held: CutsHeld,
    },
    /// It is under way longer than any of its checkout's recent landings took.
    Long { ms: i64, longest: i64, landings: usize },
}

impl Cause {
    /// `checkout` makes no cut as things are, for `never`.
    fn no_cut(checkout: &str, never: &NoCut) -> Cause {
        let checkout = checkout.to_string();
        match never.clone() {
            NoCut::Held(held) => Cause::CutHeld { checkout, held },
            NoCut::Stopped(why) => Cause::Uncut { checkout, why },
        }
    }

    /// Whether only a person can clear it, by the issue that asks them.
    fn asks_a_person(&self) -> bool {
        matches!(self, Cause::Person { .. } | Cause::CutHeld { .. })
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cause::Unlanded { on, reason } => write!(f, "it waits for {on}, closed without landing: {reason}"),
            Cause::Removed { on } => write!(f, "it waits for {on}, whose checkout {} is off the list", on.checkout),
            Cause::Person { on, why } => {
                let why = why.as_ref().map(|w| format!(": {w}")).unwrap_or_default();
                write!(f, "it waits for {on}, which waits for a person{why}")
            }
            Cause::Circle { on } => write!(f, "it waits for {on}, which waits for it"),
            Cause::Circled { on, through } => {
                write!(f, "it waits for {on}, which is in a circle of waits through {through}")
            }
            Cause::Uncut { checkout, why } => write!(f, "{checkout} makes no cut as things are: {why}"),
            Cause::CutHeld { checkout, held } => write!(f, "{checkout} makes no cut as things are: {}", held.said()),
            Cause::Long { ms, longest, landings } => write!(
                f,
                "under way {} min, longer than any of its checkout's last {landings} landings took ({} min at most)",
                minutes(*ms),
                minutes(*longest)
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DonePart {
    pub issue: IssueRef,
    pub title: String,
    pub sees: Option<String>,
    /// Whether its work was done, by a landing or with none needed.
    pub finished: bool,
    /// How it closed: `landed as <commit>`, or why it closed without landing.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnderWay {
    pub issue: IssueRef,
    pub title: String,
    pub sees: Option<String>,
    pub at: At,
    /// `None`: its worker's start is not recorded yet.
    pub since: Option<i64>,
    pub utc: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub issue: IssueRef,
    pub title: String,
    pub sees: Option<String>,
    /// What it waits for that is not met; none: it waits only for its start.
    #[serde(rename = "for")]
    pub on: Vec<String>,
    /// How many issues must land one after another before it starts.
    pub ahead: usize,
}

/// When a goal will probably be done: a range and what it rests on, or why none is given.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct When {
    /// Why no time is given.
    pub why: Option<String>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    /// In UTC, from now.
    pub from: Option<String>,
    pub to: Option<String>,
    /// The longest line of waits left, in order: issues, and cuts.
    pub line: Vec<String>,
    /// The pace of each checkout in that line.
    pub pace: Vec<PaceSaid>,
}

/// A checkout's pace as a time rests on it, each range in ms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaceSaid {
    pub checkout: String,
    pub landings: usize,
    pub landing_ms: Option<(i64, i64)>,
    pub cut_ms: Option<(i64, i64)>,
}

/// One wait of a line of them: an issue's landing, or a checkout's cut.
#[derive(Clone)]
enum Step {
    Landing(IssueRef),
    Cut(String),
}

impl Step {
    fn checkout(&self) -> &str {
        match self {
            Step::Landing(i) => &i.checkout,
            Step::Cut(checkout) => checkout,
        }
    }
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Step::Landing(i) => i.fmt(f),
            Step::Cut(checkout) => write!(f, "{checkout}'s cut"),
        }
    }
}

/// The time left of a line of waits: its range (ms), and the line.
#[derive(Clone, Default)]
struct Left {
    low: i64,
    high: i64,
    line: Vec<Step>,
}

impl Left {
    /// The one that ends later, at each end of the range.
    fn later(self, other: Left) -> Left {
        let (low, high) = (self.low.max(other.low), self.high.max(other.high));
        let line = if other.high > self.high { other.line } else { self.line };
        Left { low, high, line }
    }

    fn then(mut self, (low, high): (i64, i64), what: Step) -> Left {
        self.line.push(what);
        Left { low: self.low + low, high: self.high + high, line: self.line }
    }
}

/// The value `p` (0 to 1) of the way through `sorted`, which is not empty, between its neighbours.
fn quantile(sorted: &[i64], p: f64) -> i64 {
    let at = p * (sorted.len() - 1) as f64;
    let (below, above) = (sorted[at.floor() as usize], sorted[at.ceil() as usize]);
    below + ((above - below) as f64 * at.fract()) as i64
}

/// The range of what is left after `elapsed` of something that took `times`:
/// of those that took longer, what they took more; none did, none.
fn left_of(times: &[i64], elapsed: i64) -> Option<(i64, i64)> {
    let mut rest: Vec<i64> = times.iter().filter(|t| **t > elapsed).map(|t| t - elapsed).collect();
    rest.sort_unstable();
    (!rest.is_empty()).then(|| (quantile(&rest, LOW), quantile(&rest, HIGH)))
}

/// One traversal computes both the longest wait and its first blocker.
/// A missing value marks an ancestor still on the current path.
#[derive(Clone, Default)]
struct Delay {
    ahead: usize,
    cause: Option<Cause>,
}

impl Facts {
    /// The waits still open, including landings that need an installed cut.
    fn unmet(&self, s: &Seen) -> Vec<String> {
        s.waits
            .iter()
            .filter_map(|a| match self.issues.get(&IssueRef::new(&a.checkout, a.number))?.stand {
                Stand::Closed { .. } => None,
                Stand::Uncut { .. } if !a.cut => None,
                _ => Some(a.to_string()),
            })
            .collect()
    }

    /// Read each shared prerequisite once. A circle is named relative to
    /// the part being reported, so the walk belongs to that part.
    fn delay(&self, issue: &IssueRef, known: &mut BTreeMap<IssueRef, Option<Delay>>) -> Delay {
        if let Some(Some(delay)) = known.get(issue) {
            return delay.clone();
        }
        known.insert(issue.clone(), None);
        let mut delay = Delay::default();
        for a in &self.issues[issue].waits {
            let on = IssueRef::new(&a.checkout, a.number);
            let Some(s) = self.issues.get(&on) else { continue };
            if matches!(known.get(&on), Some(None)) {
                delay.cause.get_or_insert(Cause::Circle { on });
                continue;
            }
            let cause = match &s.stand {
                Stand::Closed { finished: false, reason } => Some(Cause::Unlanded { on, reason: reason.clone() }),
                Stand::Uncut { never: Some(never), .. } if a.cut => Some(Cause::no_cut(&a.checkout, never)),
                Stand::Closed { .. } | Stand::Uncut { .. } => None,
                _ if self.removed.contains(&a.checkout) => {
                    delay.ahead = delay.ahead.max(1);
                    Some(Cause::Removed { on })
                }
                Stand::Waits => {
                    let child = self.delay(&on, known);
                    delay.ahead = delay.ahead.max(1 + child.ahead);
                    match child.cause {
                        Some(Cause::Circle { on: back }) if back == *issue => Some(Cause::Circle { on }),
                        Some(Cause::Circle { on: back }) if !matches!(known.get(&back), Some(None)) => {
                            Some(Cause::Circled { on, through: back })
                        }
                        cause => cause,
                    }
                }
                Stand::Asks(why) => {
                    delay.ahead = delay.ahead.max(1);
                    Some(Cause::Person { on, why: why.clone() })
                }
                Stand::UnderWay { .. } => {
                    delay.ahead = delay.ahead.max(1);
                    None
                }
            };
            delay.cause = delay.cause.or(cause);
        }
        known.insert(issue.clone(), Some(delay.clone()));
        delay
    }

    /// Why `issue` does not move as things are, if it does not.
    fn stuck(&self, issue: &IssueRef, s: &Seen) -> Option<Cause> {
        match &s.stand {
            Stand::Uncut { never: Some(never), .. } => Some(Cause::no_cut(&issue.checkout, never)),
            Stand::UnderWay { since, .. } => {
                let took = &self.paces.get(&issue.checkout)?.took;
                let (ms, longest) = (self.now - (*since)?, *took.iter().max()?);
                (took.len() >= ENOUGH && ms > longest).then_some(Cause::Long { ms, longest, landings: took.len() })
            }
            _ => None,
        }
    }

    /// The times kept of `checkout` that `of` reads, or why they are too few to go by.
    fn times(&self, checkout: &str, what: &str, of: impl Fn(&Pace) -> &Vec<i64>) -> Result<&[i64], String> {
        let times = self.paces.get(checkout).map_or(&[][..], |p| of(p));
        if times.len() < ENOUGH {
            let n = times.len();
            return Err(format!("too few landings to go by: {checkout} has {n} {what}, and {ENOUGH} are needed"));
        }
        Ok(times)
    }

    fn landing(&self, issue: &IssueRef, elapsed: i64) -> Result<(i64, i64), String> {
        let times = self.times(&issue.checkout, "landed", |p| &p.took)?;
        left_of(times, elapsed).ok_or_else(|| format!("{issue} is under way longer than any recent landing took"))
    }

    /// `left`, then the cut of `checkout` that holds what landed `elapsed`
    /// ago. One waited for longer than any was: as a fresh one.
    fn cut(&self, left: Left, checkout: &str, elapsed: i64) -> Result<Left, String> {
        let times = self.times(checkout, "in a cut", |p| &p.cut_after)?;
        let range = left_of(times, elapsed).or_else(|| left_of(times, -1)).unwrap_or_default();
        Ok(left.then(range, Step::Cut(checkout.into())))
    }

    /// The time until `issue` lands, or, `cut`, until a cut holds it; or why
    /// none is given. Read only where nothing is stuck; each issue once (`known`).
    fn left(&self, issue: &IssueRef, cut: bool, known: &mut BTreeMap<IssueRef, Left>) -> Result<Left, String> {
        let Some(s) = self.issues.get(issue) else { return Ok(Left::default()) };
        let landed = match &s.stand {
            Stand::Closed { .. } => return Ok(Left::default()),
            Stand::Uncut { .. } if !cut => return Ok(Left::default()),
            Stand::Uncut { since, .. } => return self.cut(Left::default(), &issue.checkout, self.now - since),
            Stand::Asks(_) => return Err(format!("{issue} waits for a person")),
            _ if known.contains_key(issue) => known[issue].clone(),
            // One whose start is not recorded yet: as a fresh one.
            Stand::UnderWay { since, .. } => {
                let elapsed = since.map_or(-1, |s| self.now - s);
                Left::default().then(self.landing(issue, elapsed)?, Step::Landing(issue.clone()))
            }
            Stand::Waits => {
                let until = s.not_before.map_or(0, |at| (at - self.now).max(0));
                let mut first = Left { low: until, high: until, line: Vec::new() };
                for a in &s.waits {
                    first = first.later(self.left(&IssueRef::new(&a.checkout, a.number), a.cut, known)?);
                }
                first.then(self.landing(issue, -1)?, Step::Landing(issue.clone()))
            }
        };
        known.insert(issue.clone(), landed.clone());
        if cut { self.cut(landed, &issue.checkout, -1) } else { Ok(landed) }
    }

    fn when(&self, parts: &[Part], stuck: &[Stuck]) -> Result<When, String> {
        if let Some(s) = stuck.first() {
            return Err(format!("{} does not move: {}", s.issue, s.why));
        }
        let (mut last, mut known) = (Left::default(), BTreeMap::new());
        for p in parts {
            last = last.later(self.left(&p.issue, self.cuts.contains(&p.issue.checkout), &mut known)?);
        }
        let checkouts: BTreeSet<&str> = last.line.iter().map(Step::checkout).collect();
        let pace = checkouts.into_iter().filter_map(|checkout| {
            let (p, checkout) = (self.paces.get(checkout)?, checkout.to_string());
            let (landings, landing_ms, cut_ms) = (p.took.len(), left_of(&p.took, -1), left_of(&p.cut_after, -1));
            Some(PaceSaid { checkout, landings, landing_ms, cut_ms })
        });
        Ok(When {
            why: None,
            from_ms: Some(last.low),
            to_ms: Some(last.high),
            from: Some(crate::when::utc(self.now + last.low)),
            to: Some(crate::when::utc(self.now + last.high)),
            pace: pace.collect(),
            line: last.line.iter().map(Step::to_string).collect(),
        })
    }
}

impl Goal {
    /// How goal `n`, this one, stands by `facts`. Done is when the owner can
    /// use it: every issue closed, and each that landed where its checkout
    /// cuts, installed. One with no issue yet is open.
    pub fn read(&self, n: u64, facts: &Facts) -> Standing {
        let mut g = Standing { goal: n, kept: self.kept.clone(), of: self.parts.len(), ..Standing::default() };
        for Part { issue, sees } in &self.parts {
            let Some(s) = facts.issues.get(issue) else { continue };
            let (issue, title, sees) = (issue.clone(), s.title.clone(), sees.clone());
            let Delay { ahead, cause } = match s.stand {
                _ if facts.removed.contains(&issue.checkout) => Delay::default(),
                Stand::Waits => facts.delay(&issue, &mut BTreeMap::new()),
                _ => Delay { ahead: 0, cause: facts.stuck(&issue, s) },
            };
            if let Some(cause) = cause {
                let why = cause.to_string();
                g.stuck.push(Stuck { issue: issue.clone(), title: title.clone(), cause, why });
            }
            let under_way = |issue, title, sees, at, since: Option<i64>| {
                let utc = since.map(crate::when::utc);
                UnderWay { issue, title, sees, at, since, utc }
            };
            match &s.stand {
                Stand::Asks(why) => g.asks.push(Asked { issue, title, why: why.clone() }),
                Stand::UnderWay { since, at } => g.under_way.push(under_way(issue, title, sees, *at, *since)),
                Stand::Uncut { since, .. } => g.under_way.push(under_way(issue, title, sees, At::Cut, Some(*since))),
                Stand::Closed { finished, reason } => {
                    g.done.push(DonePart { issue, title, sees, finished: *finished, reason: reason.clone() })
                }
                Stand::Waits => {
                    let mut on = facts.unmet(s);
                    on.extend(
                        s.not_before
                            .filter(|at| *at > facts.now)
                            .map(|at| format!("not before {}", crate::when::utc(at))),
                    );
                    g.waiting.push(Waiting { issue, title, sees, on, ahead });
                }
            }
        }
        g.state = match &self.kept.dropped {
            Some(_) => State::Dropped,
            None if g.of > 0 && g.done.len() == g.of => State::Done,
            None => State::Open,
        };
        if g.state == State::Open {
            let none = |why| When { why: Some(why), ..When::default() };
            let open = |p: &&Part| facts.issues.get(&p.issue).is_some_and(|s| !matches!(s.stand, Stand::Closed { .. }));
            let listed: Vec<Part> =
                self.parts.iter().filter(|p| !facts.removed.contains(&p.issue.checkout)).cloned().collect();
            g.when = if g.of == 0 {
                none("it has no issue yet".into())
            } else if !listed.iter().any(|p| open(&p)) {
                let gone: Vec<&str> = self
                    .parts
                    .iter()
                    .filter(|p| facts.removed.contains(&p.issue.checkout) && open(p))
                    .map(|p| p.issue.checkout.as_str())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let verb = if gone.len() == 1 { "is" } else { "are" };
                none(format!("{} {verb} off the list", gone.join(", ")))
            } else {
                facts.when(&listed, &g.stuck).unwrap_or_else(none)
            };
        }
        g
    }
}

/// The key of goal `n`'s finding, and of its episode.
pub fn finding_key(n: u64) -> String {
    format!("goal:{n}")
}

impl Standing {
    /// Doctor's finding of it, while any of it does not move: the watch's to
    /// clear, unless a person alone can, who was asked already.
    pub fn finding(&self) -> Option<Found> {
        if self.state != State::Open || self.stuck.is_empty() {
            return None;
        }
        let said: Vec<String> = self.stuck.iter().map(|s| format!("{}: {}", s.issue, s.why)).collect();
        let what = format!("goal {} ({}) does not move: {}", self.goal, self.kept.name, said.join("; "));
        let fix = "for a wait on an issue closed without landing, take the wait off (`issue block <checkout> <n> --by \
                   <it> --undo`) if the issue can do without it, else file again what it needs; for one under way too \
                   long, read its worker's terminal and tell or restart it; for a cut, mend what its checkout's own \
                   finding names. Past your rounds the owner is told";
        let quiet = self.stuck.iter().all(|s| s.cause.asks_a_person());
        Some(Found { quiet, ..Found::new(finding_key(self.goal), what, fix) })
    }
}

/// Since when (ms) goal `n` has not moved, once the watch has not cleared it
/// in what it is given: its rounds spent, or the time they take at most passed.
pub fn uncleared(w: &Watch, n: u64, s: &Settings, now: i64) -> Option<i64> {
    let (key, rounds) = (finding_key(n), s.get(Setting::RoundsMax));
    let e = w.episodes.get(&key)?;
    let given = rounds as i64 * s.ms(Time::RoundBound) + rounds.saturating_sub(1) as i64 * s.ms(Time::RoundAgain);
    let spent = w.unresolved(rounds as u32).any(|(k, _)| *k == key);
    (spent || now - e.opened_at >= given).then_some(e.opened_at)
}

/// A goal as a card tells it, named by its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Told {
    pub name: String,
    pub news: News,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum News {
    /// Done: what the owner sees now, by each issue that said so; each closed
    /// with its work not done, and why; and how long it took (ms).
    Done { sees: Vec<(IssueRef, String)>, unlanded: Vec<(IssueRef, String)>, took: i64 },
    /// It does not move, since when (ms), and `done` of its issues are, `of` them all.
    Stuck { stuck: Vec<Stuck>, done: usize, of: usize, since: i64 },
}

impl Standing {
    /// The card of it done, after `took` ms.
    pub fn told_done(self, took: i64) -> Told {
        let (finished, not): (Vec<_>, Vec<_>) = self.done.into_iter().partition(|d| d.finished);
        let sees = finished.into_iter().filter_map(|d| Some((d.issue, d.sees?))).collect();
        let unlanded = not.into_iter().map(|d| (d.issue, d.reason)).collect();
        Told { name: self.kept.name, news: News::Done { sees, unlanded, took } }
    }

    /// The card of it not moving since `since`.
    pub fn told_stuck(self, since: i64) -> Told {
        let news = News::Stuck { stuck: self.stuck, done: self.done.len(), of: self.of, since };
        Told { name: self.kept.name, news }
    }
}
