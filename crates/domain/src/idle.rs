//! Idle work (docs/adr/0014-idle-work.md): a checkout's `[idle]` steps, run only while
//! the host is idle, at most once per `every`, each run that ends recorded;
//! and the one issue of its checkout that lists the tasks a run finds.

use std::collections::BTreeSet;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::heavy::{Asker, Queue, Window};
use crate::issue::{Author, Issue, Status as IssueStatus};
use crate::{command, id};

/// The id of the stream of `checkout`'s idle work.
pub fn idle_id(checkout: &str) -> Uuid {
    id(&format!("idle:{checkout}"))
}

/// The label of the idle work of `checkout`, as its entry's `what` shows it.
pub fn job(checkout: &str) -> String {
    format!("idle work of {checkout}")
}

/// The idle work the queue holds, waiting or running, if any but the caller's `own`: the host runs
/// one at a time, however it was started.
pub fn queued<'a>(queue: &'a Queue, own: &BTreeSet<Uuid>) -> Option<&'a crate::heavy::Entry> {
    queue.entries.iter().find(|e| matches!(e.ask.asker, Asker::Idle { .. }) && !own.contains(&e.ask.id))
}

/// One run that ended: when it started, on which base tip, and how it went.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub tip: String,
    pub at: i64,
    pub green: bool,
    pub took_ms: u64,
    /// The last lines it printed, and why it ended.
    pub tail: String,
}

/// What bounds how late a checkout's tasks line runs: its `every` and `tasks_bound`, ms, and the
/// tasks window, if one is set.
#[derive(Clone, Copy, Debug)]
pub struct Late {
    pub every: i64,
    pub bound: i64,
    pub window: Option<Window>,
}

/// A tasks line overdue, as doctor shows it: since when (none: it never ran), and what holds it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Overdue {
    pub since: Option<i64>,
    pub utc: Option<String>,
    pub held: String,
}

/// Why nothing starts at `now` within the tasks `window`, while it is closed: it, and when it opens.
pub fn shut(window: &Window, now: i64) -> Option<String> {
    let opens = crate::when::local(window.opens_at(now)?, i64::from(window.offset) * 60);
    Some(format!("starts only within `tasks_window` {}: it opens at {opens}", window.shown()))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Idle {
    /// The last run that ended green or red; one that yielded is not one.
    pub last: Option<Run>,
}

impl Idle {
    /// Whether a run is due at `now` on base tip `tip`: `every` ms after the
    /// last one started, or at once when the last was red and the base has
    /// moved past its tip.
    pub fn due(&self, every_ms: i64, now: i64, tip: &str) -> bool {
        self.red().is_some_and(|r| r.tip != tip) || self.passed(every_ms, now)
    }

    /// Whether `every` ms have passed at `now` since the last run started.
    pub fn passed(&self, every_ms: i64, now: i64) -> bool {
        self.last.as_ref().is_none_or(|r| now - r.at >= every_ms)
    }

    /// When its tasks line falls due on a host never idle, ms; none: it never ran, and is due.
    fn falls_due(&self, late: &Late) -> Option<i64> {
        self.last.as_ref().map(|r| r.at + late.every + late.bound)
    }

    /// Whether its tasks line starts at `now` without an idle host: only while the window is
    /// open, once it fell due, or, past `every`, where it falls due before the window opens again.
    pub fn starts_late(&self, late: &Late, now: i64) -> bool {
        let fell_due = self.falls_due(late).is_none_or(|at| at <= now);
        let Some(window) = late.window else { return fell_due };
        let Some(closes) = window.closes_at(now) else { return false };
        let reopens = window.opens_at(closes).unwrap_or(closes);
        let while_closed = self.falls_due(late).is_some_and(|at| closes <= at && at < reopens);
        fell_due || (while_closed && self.passed(late.every, now))
    }

    /// `checkout`'s tasks line overdue at `now` and not running, and what holds it.
    pub fn overdue(&self, checkout: &str, late: &Late, queue: &Queue, now: i64) -> Option<Overdue> {
        let since = self.falls_due(late);
        let entry = queued(queue, &BTreeSet::new());
        let own = entry.filter(|e| matches!(&e.ask.asker, Asker::Idle { checkout: c } if c == checkout));
        if since.is_some_and(|at| now < at) || own.is_some_and(|e| e.started_at.is_some()) {
            return None;
        }
        let held = match (late.window.and_then(|w| shut(&w, now)), own, entry) {
            (Some(shut), ..) => shut,
            (None, Some(e), _) => match e.held.last().map(|h| h.why.as_str()).filter(|why| !why.is_empty()) {
                Some(why) => format!("waits in the heavy queue: {why}"),
                None => "waits in the heavy queue".into(),
            },
            (None, None, Some(e)) => format!("waits for {}: the host runs one idle run at a time", e.named()),
            (None, None, None) => "waits for a tick of the daemon that finds each resource it asks for free".into(),
        };
        Some(Overdue { since, utc: since.map(crate::when::utc), held })
    }

    /// The last run, if it was red.
    pub fn red(&self) -> Option<&Run> {
        self.last.as_ref().filter(|r| !r.green)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum IdleEvent {
    IdleRan { run: Run },
}

pub struct Idles;

impl Aggregate for Idles {
    const NAME: &'static str = "idle";
    type State = Idle;
    type Event = IdleEvent;

    fn evolve(s: &mut Idle, IdleEvent::IdleRan { run }: IdleEvent) {
        s.last = Some(run);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ran {
    pub checkout: String,
    pub run: Run,
}

command!(RecordIdle, "idle.ran", Idles, Ran, |p| idle_id(&p.checkout), |s, p, now| {
    Ok(vec![IdleEvent::IdleRan { run: p.run.clone() }])
});

/// A task as it is told apart: its kind, the files it works on and what it
/// is about.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub kind: String,
    pub files: Vec<String>,
    /// Its summary without its numbers ([`about`]), which move from run to
    /// run; empty for one kept before it was, and a promotion's mutants'.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

impl Task {
    /// Whether `other` is the same task: one kept without what it is about
    /// is told by its kind and files alone.
    fn same(&self, other: &Task) -> bool {
        let about = self.about == other.about || self.about.is_empty() || other.about.is_empty();
        self.kind == other.kind && self.files == other.files && about
    }
}

/// `summary` without its digits and its commits' shas.
fn about(summary: &str) -> String {
    let sha = |w: &&str| {
        let w = w.trim_matches(|c: char| c.is_ascii_punctuation());
        w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit())
    };
    let words = summary.split_whitespace().filter(|w| !sha(w));
    words.map(|w| w.replace(|c: char| c.is_ascii_digit(), "")).collect::<Vec<_>>().join(" ")
}

/// Whether `issue` is idle work's: it lists tasks, not a promotion's mutants.
pub fn filed(issue: &Issue) -> bool {
    !issue.tasks.is_empty() && !crate::mutants::owed(&issue.tasks)
}

/// Whether `issue`'s list may still change: it is ready, and no worker has
/// started it.
pub fn unstarted(issue: &Issue) -> bool {
    issue.status == IssueStatus::Ready && issue.attempts == 0
}

/// What a line of a worker's comment that leaves a task opens with, before
/// its number in the list, `:` and why.
const LEFT: &str = "Left task ";

/// The tasks of `issue` its workers left, each with a why.
fn left(issue: &Issue) -> impl Iterator<Item = &Task> {
    let said = issue.comments.iter().filter(|c| matches!(c.by, Author::Worker(_))).flat_map(|c| c.text.lines());
    said.filter_map(|line| {
        let (n, why) = line.trim().strip_prefix(LEFT)?.split_once(':')?;
        let at = n.trim().parse::<usize>().ok()?.checked_sub(1)?;
        issue.tasks.get(at).filter(|_| !why.trim().is_empty())
    })
}

/// The one issue of a checkout's idle tasks, as a run words it.
#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub title: String,
    pub body: String,
    pub tasks: Vec<Task>,
}

/// What a run does with the tasks it found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// What the one issue holds now: none, nothing is filed or rewritten.
    pub list: Option<List>,
    /// The issue, waiting unstarted, whose list becomes it: none, it is filed.
    pub into: Option<u64>,
    /// The other issues of idle tasks waiting unstarted, to close: filed one
    /// a task before the list, or the one whose tasks are all gone.
    pub close: Vec<u64>,
}

/// What a run does whose tasks line `said` this at `tip`: the lines
/// before its JSON name what read the tasks (`slimfit --version`), then come
/// answers listing `tasks`: `slimfit next --all`'s, and any other's that
/// names itself in `by` (`./lines.sh --tasks`, ADR 0031; `truefit next
/// --all`), each maybe after lines of its own (`truefit --version`).
/// `issues` are the checkout's, open and closed; `in_tip` tells whether a
/// commit is an ancestor of `tip`.
pub fn plan(said: &str, tip: &str, issues: &[Issue], in_tip: impl Fn(&str) -> bool) -> Result<Plan, String> {
    let at = said.find("\n{").map_or(0, |i| i + 1);
    let (by, json) = said.split_at(at);
    let by = by.trim().replace('\n', ", ");
    let answers = answers(json);
    let mut printed = Vec::new();
    for a in &answers {
        let listed = a["tasks"].as_array().ok_or("the tasks line printed an answer listing no `tasks`")?;
        printed.extend(listed.iter().map(|t| (a["by"].as_str(), t)));
    }
    if answers.is_empty() {
        return Err("the tasks line printed no answer listing `tasks`".into());
    }
    let open = issues.iter().filter(|i| filed(i) && i.status != IssueStatus::Closed);
    let (mut waiting, under_way): (Vec<&Issue>, Vec<&Issue>) = open.partition(|i| unstarted(i));
    if waiting.is_empty() && !under_way.is_empty() {
        return Ok(Plan::default());
    }
    // Under way, or closed by a landing not yet in the tip read (its fix is
    // on its way to the base): all its tasks. Any other: those left with a why.
    let mut held: Vec<&Task> = issues.iter().flat_map(left).collect();
    let landing = issues.iter().filter(|i| i.landed_as().is_some_and(|sha| !in_tip(sha)));
    held.extend(landing.chain(under_way).flat_map(|i| &i.tasks));
    let (mut tasks, mut sections) = (Vec::new(), String::new());
    for (own, t) in printed {
        let text = |key: &str| t[key].as_str().unwrap_or_default();
        let (kind, summary) = (text("kind"), text("summary"));
        let files = t["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string);
        let task = Task { kind: kind.into(), files: files.collect(), about: about(summary) };
        if kind.is_empty() || held.iter().any(|h| h.same(&task)) {
            continue;
        }
        tasks.push(task);
        let (from, read, rules) = match own {
            Some(own) => (own, own, ""),
            None => ("slimfit", by.as_str(), " slimfit's rules: `slimfit help`."),
        };
        let shown = serde_json::to_string_pretty(t).unwrap_or_default();
        let n = tasks.len();
        sections.push_str(&format!(
            "\n## Task {n}: {from} {kind}: {summary}\n\nAs `{read}` read it.{rules}\n\n```json\n{shown}\n```\n"
        ));
    }
    waiting.sort_by_key(|i| (!i.urgent, i.number));
    let mut waiting = waiting.into_iter().map(|i| i.number);
    let list = (!tasks.is_empty()).then(|| worded(tip, tasks, &sections));
    let into = list.as_ref().and_then(|_| waiting.next());
    Ok(Plan { list, into, close: waiting.collect() })
}

/// The issue of `tasks`, read at `tip`, each in its own of `sections`.
fn worded(tip: &str, tasks: Vec<Task>, sections: &str) -> List {
    let mut kinds: Vec<&str> = Vec::new();
    for t in &tasks {
        if !kinds.contains(&t.kind.as_str()) {
            kinds.push(&t.kind);
        }
    }
    let count = tasks.len();
    let title = format!("{count} idle task{}: {}", if count == 1 { "" } else { "s" }, kinds.join(", "));
    let body = format!(
        "Idle work's tasks (`factorium help idle`), {count}, as read at {tip}, each a section `## Task <n>` below. \
         The list may be long: read a task's section as you come to it.\n\n\
         - Do them in order, each by its `steps`, accepted as its `accept` says, each in a commit of its own. Land \
         them together, with one `factorium worker done` after the last. Your judgment is accepted: nothing is \
         checked beyond each task's own accept.\n\
         - A task that cannot be done, or should not be, or whose `steps` say to escalate it, holds back none of the \
         others: take back what you changed \
         for it and leave it, by a comment whose line is exactly of this form, `factorium worker comment --text \
         \"{LEFT}<n>: <why>\"`. No later run lists it again.\n\
         - Where your brief gives the tasks window's close, begin no task after it: hand in what is done. File \
         nothing for a task you did not begin, nor leave it by a comment: the next idle run finds it again.\n\
         - With no commit to land, `factorium worker done --no-landing \"<why>\"`.\n{sections}"
    );
    List { title, body, tasks }
}

/// The JSON answers in `json`, past any line between them that is no JSON:
/// each answer starts a line with `{`.
fn answers(json: &str) -> Vec<Value> {
    let (mut answers, mut rest) = (Vec::new(), Some(json));
    while let Some(json) = rest {
        let mut read = serde_json::Deserializer::from_str(json).into_iter::<Value>();
        answers.extend(read.by_ref().map_while(Result::ok));
        let at = read.byte_offset();
        rest = json[at..].find("\n{").map(|i| &json[at + i + 1..]);
    }
    answers
}
