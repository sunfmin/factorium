//! A decision a decider (a session, a worker, the watch) made for the owner,
//! recorded in the shape ADR 0024 gives, in the issue it belongs to: the
//! body when the issue is filed, a comment afterwards. The issue is its one
//! home; doctor's `decided` reads it from there. Each record has a short
//! number, `D<n>`, one sequence for the host, given once when it enters its
//! issue ([`Numbers`]) and kept on the issue's own events: a comment's on its
//! event, a body's as [`Mark`]s.

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::command;

/// The line a record starts with.
const HEAD: &str = "Decided (";

/// One record, its fields as written; a field it lacks is none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Record {
    pub who: String,
    pub what: String,
    pub options: Option<String>,
    pub chose: Option<String>,
    pub undo: Option<String>,
}

impl Record {
    /// Whether `m` marks it: a body's record keeps its number across edits
    /// while its head line (who and what) stays as it was.
    pub fn marked_by(&self, m: &Mark) -> bool {
        (self.who.as_str(), self.what.as_str()) == (m.who.as_str(), m.what.as_str())
    }
}

/// A body record's number, with the head it was given to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub id: u64,
    pub who: String,
    pub what: String,
}

impl Mark {
    pub fn of(r: &Record, id: u64) -> Mark {
        Mark { id, who: r.who.clone(), what: r.what.clone() }
    }
}

/// The number each of `records` (a body's) has among `marks`, in order,
/// each mark used once; none for one no mark names.
pub fn numbers(records: &[Record], marks: &[Mark]) -> Vec<Option<u64>> {
    let mut used = vec![false; marks.len()];
    (records.iter())
        .map(|r| {
            let i = (0..marks.len()).find(|&i| !used[i] && r.marked_by(&marks[i]))?;
            used[i] = true;
            Some(marks[i].id)
        })
        .collect()
}

/// The marks of `records` after an edit: each keeps the number `marks`
/// gave it, the rest take `fresh` in order; none if `fresh` runs short.
pub fn remarked(records: &[Record], marks: &[Mark], fresh: &[u64]) -> Option<Vec<Mark>> {
    let mut fresh = fresh.iter().copied();
    let ids = numbers(records, marks).into_iter().map(|id| id.or_else(|| fresh.next()));
    records.iter().zip(ids).map(|(r, id)| Some(Mark::of(r, id?))).collect()
}

/// A record's name, as the owner says it.
pub fn name(id: u64) -> String {
    format!("D{id}")
}

/// The number a name says: `D17`, `d17` or `17`.
pub fn parse(name: &str) -> Option<u64> {
    let n = name.trim();
    n.strip_prefix(['D', 'd']).unwrap_or(n).parse().ok().filter(|&n| n > 0)
}

/// Numbers for the Decided records of issue `number` of `checkout`: its
/// body's, by head, and its comments', by index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Numbering {
    pub checkout: String,
    pub number: u64,
    pub body: Vec<Mark>,
    pub comments: Vec<(usize, u64)>,
}

/// The host's one sequence of record numbers: the last given, whether the
/// records made before numbers were given have theirs, and those of them
/// in an issue that had closed, which takes no event: placed here, named by
/// issue and place, never copied.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    pub last: u64,
    pub swept: bool,
    #[serde(default)]
    pub placed: Vec<Numbering>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum NumbersEvent {
    /// Numbers `from` to `from + count - 1` are given; with `sweep`, to the
    /// records that had none.
    NumbersGiven { from: u64, count: u64, sweep: bool },
    /// Numbers given in a sweep to records of issues that had closed.
    NumbersPlaced { placed: Vec<Numbering> },
}

pub struct Numbers;

impl Aggregate for Numbers {
    const NAME: &'static str = "decided";
    type State = Given;
    type Event = NumbersEvent;

    fn evolve(s: &mut Given, event: NumbersEvent) {
        match event {
            NumbersEvent::NumbersGiven { from, count, sweep } => {
                s.last = s.last.max((from + count).saturating_sub(1));
                s.swept |= sweep;
            }
            NumbersEvent::NumbersPlaced { placed } => s.placed.extend(placed),
        }
    }
}

/// The id of the host's one sequence of record numbers.
pub fn numbers_id() -> Uuid {
    crate::id("decided:numbers")
}

/// `count` numbers wanted; with `sweep`, for the records that had none.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Give {
    pub count: u64,
    #[serde(default)]
    pub sweep: bool,
}

command!(GiveNumbers, "decided.give", Numbers, Give, |_p| numbers_id(), |s, p, now| {
    let given = NumbersEvent::NumbersGiven { from: s.last + 1, count: p.count, sweep: p.sweep };
    crate::only(p.count > 0 || (p.sweep && !s.swept), given)
});

/// Numbers a sweep gave to records of issues that had closed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Place {
    pub placed: Vec<Numbering>,
}

command!(PlaceNumbers, "decided.place", Numbers, Place, |_p| numbers_id(), |s, p, now| {
    Ok(if p.placed.is_empty() { Vec::new() } else { vec![NumbersEvent::NumbersPlaced { placed: p.placed.clone() }] })
});

/// The record a comment is: one whose first line is `Decided (…`.
pub fn in_comment(text: &str) -> Option<Record> {
    let mut lines = text.lines().map(str::trim).skip_while(|l| l.is_empty());
    let head = lines.next()?;
    read(head, lines)
}

/// Every record a body holds, each starting on a `Decided (…` line outside
/// a fenced code block: one inside quotes the shape, it is not a record.
pub fn in_body(body: &str) -> Vec<Record> {
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let mut open: Option<&str> = None;
    let mut found = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match (open, fence(line)) {
            (None, Some(f)) => open = Some(f),
            (Some(o), Some(f)) if f == o && line.trim_start_matches(&o[..1]).trim().is_empty() => open = None,
            (None, None) => found.extend(read(line, lines[i + 1..].iter().copied())),
            _ => {}
        }
    }
    found
}

/// The fence a line opens or closes: its run of ``` or ~~~, three or more.
fn fence(line: &str) -> Option<&str> {
    let c = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = &line[..line.len() - line.trim_start_matches(c).len()];
    (run.len() >= 3).then(|| &run[..3])
}

/// The record headed by `head`, each field from its own line after it, up to
/// the next record, a fence or a blank line; none unless `head` is a record's.
fn read<'a>(head: &str, rest: impl Iterator<Item = &'a str>) -> Option<Record> {
    let (who, what) = head.strip_prefix(HEAD)?.split_once("):")?;
    let who = who.split_once(", for").map_or(who, |(w, _)| w).trim();
    let end = |l: &&str| l.is_empty() || l.starts_with(HEAD) || fence(l).is_some();
    let lines: Vec<&str> = rest.take_while(|l| !end(l)).collect();
    let field = |p: &str| lines.iter().find_map(|l| Some(l.strip_prefix(p)?.trim().to_string()));
    let (options, chose, undo) = (field("Options:"), field("Chose:"), field("Undo:"));
    Some(Record { who: who.into(), what: what.trim().into(), options, chose, undo })
}

/// What the owner's overrule of record `id` opens with: its comment's first
/// words, which [`overrule_in`] reads it back by.
fn overrule_head(id: u64) -> String {
    format!("Felix overrules {}:", name(id))
}

/// Where an overrule's own text ends in a comment on the record's open issue.
const QUOTED: &str = "\n\nThe decision it overrules:\n";
/// Where it ends in a comment on the record's closed issue, the follow-up next.
const FILED: &str = "\n\nIts issue had closed: filed ";

/// The owner's overrule of record `id`, `r`, as a comment on its open
/// issue: `text`, then the record's what and Undo lines quoted.
pub fn overrule_comment(id: u64, r: &Record, text: &str) -> String {
    let undo = r.undo.as_ref().map(|u| format!("\n> Undo: {u}")).unwrap_or_default();
    format!("{} {}{QUOTED}> {}{undo}", overrule_head(id), text.trim(), r.what)
}

/// The owner's overrule of record `id` as a comment on its closed issue,
/// naming `filed`, the follow-up that carries it out.
pub fn overrule_filed(id: u64, text: &str, filed: &str) -> String {
    format!("{} {}{FILED}{filed} to undo it and do this.", overrule_head(id), text.trim())
}

/// The follow-up an overrule of record `id`, `r`, of `issue` (closed) files
/// on its checkout, from proving's tip as `based` says: its title and body.
pub fn overrule_issue(id: u64, r: &Record, issue: &str, text: &str, based: &str) -> (String, String) {
    let text = text.trim();
    let title = format!("Overrule {}: {}", name(id), text.lines().next().unwrap_or_default().trim());
    let field = |k: &str, v: &Option<String>| v.as_ref().map(|v| format!("> {k}: {v}\n")).unwrap_or_default();
    let quoted: String = text.lines().map(|l| format!("> {l}\n")).collect();
    let body = format!(
        "{based}\n\nThe owner overrules {}, a decision made in {issue}, which has closed:\n\n> Decided by {}: {}\n{}{}{}\nThe owner's text:\n\n{quoted}\nUndo the decision as its Undo line says, then do what the owner's text says.\n",
        name(id),
        r.who,
        r.what,
        field("Options", &r.options),
        field("Chose", &r.chose),
        field("Undo", &r.undo),
    );
    (title, body)
}

/// An overrule of a record as its comment holds it: the owner's text, and
/// the follow-up filed for it if its issue had closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Overrule {
    pub text: String,
    pub filed: Option<String>,
}

/// The overrule of record `id` comment `text` is, if it is one.
pub fn overrule_in(id: u64, text: &str) -> Option<Overrule> {
    let rest = text.strip_prefix(&overrule_head(id))?;
    let (said, filed) = match rest.rsplit_once(FILED) {
        Some((said, tail)) => (said, tail.split_whitespace().next().map(String::from)),
        None => (rest.rsplit_once(QUOTED).map_or(rest, |(said, _)| said), None),
    };
    Some(Overrule { text: said.trim().into(), filed })
}
