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

/// An option a record's `Options:` line (or an ask's question) lists, by
/// its label: `B` of `B) keep it`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labeled {
    pub label: String,
    pub text: String,
}

/// The labeled options `line` lists, `A) …  B) …` or `1) … 2) …`, in order;
/// none unless it lists two or more, labeled in sequence from `A` or `1`.
pub fn labeled(line: &str) -> Vec<Labeled> {
    let mut found: Vec<(usize, usize, String)> = Vec::new();
    let bytes = line.as_bytes();
    for (i, c) in line.char_indices() {
        if c != ')' {
            continue;
        }
        let head = &line[..i];
        let label: String = head.chars().rev().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let label: String = label.chars().rev().collect();
        let start = i - label.len();
        let alone = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let next = found.last().map_or(first(&label), |(_, _, l)| following(l));
        if alone && !label.is_empty() && next.as_deref() == Some(label.as_str()) {
            found.push((start, i + 1, label));
        }
    }
    if found.len() < 2 {
        return Vec::new();
    }
    let trim = |t: &str| t.trim().trim_end_matches([';', ',']).trim().to_string();
    (found.iter().enumerate())
        .map(|(n, (_, end, label))| {
            let to = found.get(n + 1).map_or(line.len(), |f| f.0);
            Labeled { label: label.clone(), text: trim(&line[*end..to]) }
        })
        .collect()
}

/// `label` itself if it opens a sequence (`A` or `1`).
fn first(label: &str) -> Option<String> {
    (label == "A" || label == "1").then(|| label.to_string())
}

/// The label after `label`: `B` after `A`, `3` after `2`.
fn following(label: &str) -> Option<String> {
    match label.parse::<u32>() {
        Ok(n) => Some((n + 1).to_string()),
        Err(_) => {
            let c = label.chars().next().filter(|c| c.is_ascii_uppercase() && *c != 'Z' && label.len() == 1)?;
            Some(((c as u8 + 1) as char).to_string())
        }
    }
}

/// The label of `options` a `Chose:` line names by its first word (`B, because …`), if one.
pub fn chosen(chose: &str, options: &[Labeled]) -> Option<String> {
    let word: String = chose.trim().chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    options.iter().find(|o| o.label == word).map(|o| o.label.clone())
}

/// What the owner's overrule of record `id` opens with: [`overrule_in`] reads it back by it.
fn overrule_head(id: u64) -> String {
    format!("Felix overrules {}:", name(id))
}

/// The owner's overrule of record `id`, `r`, as a comment: `text`, then, on
/// its open issue, the record's what and Undo lines quoted; on the follow-up
/// filed for it (`filed`), that its issue had closed.
pub fn overrule_comment(id: u64, r: &Record, text: &str, filed: bool) -> String {
    let undo = r.undo.as_ref().map(|u| format!("\n> Undo: {u}")).unwrap_or_default();
    let tail = if filed {
        "Its issue had closed: this issue carries it out.".to_string()
    } else {
        format!("The decision it overrules:\n> {}{undo}", r.what)
    };
    format!("{} {}\n\n{tail}", overrule_head(id), text.trim())
}

/// The owner's text of the overrule of record `id` comment `text` is, if it is one.
pub fn overrule_in(id: u64, text: &str) -> Option<String> {
    let rest = text.strip_prefix(&overrule_head(id))?;
    Some(rest.rsplit_once("\n\n").map_or(rest, |(said, _)| said).trim().into())
}

/// What the title of the follow-up an overrule files opens with, before the record's name.
const OVERRULE_TITLE: &str = "Overrule ";

/// The record the follow-up titled `title` overrules, if it is one.
pub fn overrule_titled(title: &str) -> Option<u64> {
    parse(title.strip_prefix(OVERRULE_TITLE)?.split_once(':')?.0)
}

/// The follow-up an overrule of record `id`, `r`, of `issue` (closed) files,
/// from proving's tip as `based` says: its title and body.
pub fn overrule_issue(id: u64, r: &Record, issue: &str, text: &str, based: &str) -> (String, String) {
    let (text, d) = (text.trim(), name(id));
    let title = format!("{OVERRULE_TITLE}{d}: {}", text.lines().next().unwrap_or_default().trim());
    let fields: String = [("Options", &r.options), ("Chose", &r.chose), ("Undo", &r.undo)]
        .iter()
        .filter_map(|(k, v)| Some(format!("> {k}: {}\n", v.as_ref()?)))
        .collect();
    let quoted: String = text.lines().map(|l| format!("> {l}\n")).collect();
    let body = format!(
        "{based}\n\nThe owner overrules {d}, a decision made in {issue}, which has closed:\n\n> Decided by {}: {}\n{}\nThe owner's text:\n\n{quoted}\nUndo the decision as its Undo line says, then do what the owner's text says.\n",
        r.who, r.what, fields,
    );
    (title, body)
}
