//! An issue in the host's tracker. Its number is the next of its checkout;
//! its stream is derived from the two, so a number is taken once. An issue
//! names another by checkout and number ([`IssueRef`], `checkout#n`), and
//! keeps what it was filed from ([`Filed`]) as data.

use factum_core::{Aggregate, By, Rejection, Upcast, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::decided::{self, Mark, Numbering};
use crate::idle::Task;
use crate::notice::{self, Course, End, Start};
use crate::{command, issue_id, named, no, only};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Ready,
    /// `parked` before factorium#95, as snapshots kept before it hold it.
    #[serde(alias = "parked")]
    WaitingForHuman,
    Closed,
}

/// What an issue is doing, as `issue list` and `issue show` answer its
/// `status`: its own [`Status`], or, held by a live worker, what that
/// worker does. Never kept: derived on each answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    Ready,
    Working,
    Landing,
    Parked,
    WaitingForHuman,
    Closed,
}

impl Doing {
    /// An issue in `status` held by `worker` (its state), if one holds it.
    pub fn of(status: Status, worker: Option<&crate::worker::Worker>) -> Doing {
        use crate::worker::Status as W;
        match (status, worker) {
            (Status::Closed, _) => Doing::Closed,
            (Status::WaitingForHuman, _) => Doing::WaitingForHuman,
            (Status::Ready, None) => Doing::Ready,
            (Status::Ready, Some(w)) => match w.status {
                W::Ended => Doing::Ready,
                _ if w.wait.parked() => Doing::Parked,
                W::Landing | W::Finishing => Doing::Landing,
                W::Working | W::Waiting => Doing::Working,
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub checkout: String,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub status: Status,
    /// The issues it waits for, of its checkout or of others.
    pub waits: Vec<Across>,
    /// The time (ms) it waits for: no worker takes it before then.
    pub not_before: Option<i64>,
    /// Why it waits for a person, or why it is closed.
    pub reason: Option<String>,
    /// The worker that holds it now.
    pub worker: Option<Uuid>,
    /// The one process acting on its worktrees now ([`Claim`]), if one is.
    pub claim: Option<Claim>,
    /// How many workers have taken it.
    pub attempts: u32,
    /// The one record of what was said about it, oldest first.
    pub comments: Vec<Note>,
    /// The numbers of the Decided records its body holds (ADR 0024).
    pub decided: Vec<Mark>,
    /// The tasks it lists, in order: idle work's (§1.16), or a promotion's
    /// mutants' one.
    pub tasks: Vec<Task>,
    /// What its worker plays and where it runs, as the one who filed it
    /// decided: none, the kit's and the host's choice.
    pub on: On,
    /// The owner's urgent mark ([`urgent_first`]): kept after it closes, as a record.
    pub urgent: bool,
    /// It was filed to start ahead of the ordinary ones ([`Issue::starts_ahead`]).
    pub ahead: bool,
    /// The issue of another host it was moved from (`issue take`), as
    /// `<host> <checkout>#<n>`: the one a second take of it answers.
    pub moved_from: Option<String>,
}

/// `items` in the order the urgent mark gives: the urgent ones first, each
/// part in the order it had. The one step urgency adds in front of an
/// ordinary order: which ready issue starts, which landing of a checkout
/// lands next.
pub fn urgent_first<T>(items: &mut [T], urgent: impl Fn(&T) -> bool) {
    items.sort_by_key(|i| !urgent(i));
}

/// Whether an issue starts ahead of the ordinary ones, behind the urgent:
/// one `filed` so (`issue add --ahead`), or a promotion's mutants issue.
/// Only the latter passes its checkout's cap ([`crate::start`]).
pub fn starts_ahead(filed: bool, tasks: &[Task]) -> bool {
    filed || crate::mutants::owed(tasks)
}

impl Issue {
    /// [`starts_ahead`], of this one.
    pub fn starts_ahead(&self) -> bool {
        starts_ahead(self.ahead, &self.tasks)
    }
}

/// The urgent issues of `issues` that halt the host (`web#3`):
/// each open one marked urgent that a worker has taken, from its first
/// worker's start until it closes or its mark is taken off.
pub fn halts(issues: &[Issue]) -> impl Iterator<Item = &Issue> {
    issues.iter().filter(|i| i.urgent && i.status != Status::Closed && i.attempts > 0)
}

/// The role an issue's worker plays and the account and model it starts on, each
/// named by the one who filed it (Guild, for one): unnamed, the worker's
/// role is factorium's alone and its account and model stablehand's pick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct On {
    /// A directory holding the role's rules (`CLAUDE.md`) and skills
    /// (`.claude/skills`), which its worker starts with beside factorium's
    /// worker rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The engine account its worker starts on, by its name in stablehand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The model its worker starts on, by the id its engine starts it with
    /// (`stablehand pick --model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl On {
    fn is_none(&self) -> bool {
        self.role.is_none() && self.account.is_none() && self.model.is_none()
    }
}

/// Who wrote a comment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Owner,
    Worker(Uuid),
    Watch,
    Factorium,
}

impl std::fmt::Display for Author {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Author::Owner => f.write_str("owner"),
            Author::Worker(id) => write!(f, "worker {id}"),
            Author::Watch => f.write_str("watch"),
            Author::Factorium => f.write_str("factorium"),
        }
    }
}

/// An agent's conversation: its engine, and the id the engine gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub engine: String,
    pub id: String,
}

/// A comment: what was said, who said it, and when, in ms (unknown for
/// comments made before authors and times were kept).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub by: Author,
    pub at: Option<i64>,
    /// The agent conversation the owner's command ran in; none: not known
    /// to be an agent's.
    #[serde(default)]
    pub conversation: Option<Conversation>,
    /// Its number, if it is a Decided record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<u64>,
}

/// An issue an issue waits for, of its checkout or another. It is met once
/// that issue is closed; with `cut`, once a cut of that checkout holds its
/// landing too, installed where the repo's cut names a formula (a tool used
/// from another repo is needed as the installed release).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Across {
    pub checkout: String,
    pub number: u64,
    #[serde(default)]
    pub cut: bool,
    /// Why it waits for it, as the one who blocked it said (factorium#285);
    /// none for a block made before a why was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl Across {
    /// Whether it is an issue of `checkout` waited for until it closes:
    /// the CLI names it `N`.
    fn here(&self, checkout: &str) -> bool {
        self.checkout == checkout && !self.cut
    }

    fn same(&self, other: &Across) -> bool {
        (self.checkout.as_str(), self.number) == (other.checkout.as_str(), other.number)
    }

    /// Why it is waited for, or how a block made before a why was asked for reads.
    pub fn why(&self) -> &str {
        self.why.as_deref().unwrap_or("(no reason given)")
    }
}

impl std::fmt::Display for Across {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}{}", self.checkout, self.number, if self.cut { "@cut" } else { "" })
    }
}

/// What an issue waits for, as the CLI names it: `N`, an issue of its own
/// checkout; `<checkout>#N`, one of another, met when it is closed;
/// `<checkout>#N@cut`, met once a cut holds its landing; and a time (ms,
/// `--not-before`/`--until`), met once it has come. It waits for one time
/// at most: another replaces it, and undone, any is undone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blocker {
    Here(u64),
    Across(Across),
    NotBefore(i64),
}

impl From<u64> for Blocker {
    fn from(n: u64) -> Self {
        Blocker::Here(n)
    }
}

impl std::str::FromStr for Blocker {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("`{s}`: name an issue as N, <checkout>#N or <checkout>#N@cut");
        let Some((checkout, rest)) = s.split_once('#') else { return s.parse().map(Blocker::Here).map_err(|_| bad()) };
        let (number, cut) = match rest.split_once('@') {
            Some((n, "cut")) => (n, true),
            Some(_) => return Err(bad()),
            None => (rest, false),
        };
        let number = number.parse().map_err(|_| bad())?;
        if checkout.is_empty() {
            return Err(bad());
        }
        Ok(Blocker::Across(Across { checkout: checkout.into(), number, cut, why: None }))
    }
}

/// A blocker and why it blocks: a block of an issue is refused without a
/// why (factorium#285), so whoever reads it can tell a code dependency from
/// a shared device; a time needs none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub by: Blocker,
    pub why: Option<String>,
}

impl Wait {
    pub fn new(by: impl Into<Blocker>, why: &str) -> Wait {
        Wait { by: by.into(), why: Some(why.into()) }
    }
}

impl Blocker {
    /// As an issue of `checkout` waits for it: one of its own checkout
    /// named in full is one of its own, unless it waits for a cut.
    pub fn of(self, checkout: &str) -> Blocker {
        match self {
            Blocker::Across(a) if a.here(checkout) => Blocker::Here(a.number),
            b => b,
        }
    }
}

/// Why an issue closed when its worker landed it: this, then the commit.
pub(crate) const LANDED_AS: &str = "landed as ";

/// The reason an issue closes with when it landed as `commit`.
pub fn landed_as(commit: &str) -> String {
    format!("{LANDED_AS}{commit}")
}

/// What the reason of an issue closed by `worker done --no-landing` begins with.
const FINISHED: &str = "finished without a landing, its work changing no code: ";

/// The reason an issue closes with when its worker finished it with no landing, on `evidence`.
pub fn finished_on(evidence: &str) -> String {
    format!("{FINISHED}{evidence}")
}

/// What `issue wait` waits for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Until {
    /// The issue lands, closes, or waits for a person.
    #[default]
    Any,
    /// The issue closes, landed or not: a wait for a person is waited past.
    /// A closed issue never opens again, so this is also "until it lands".
    Closed,
}

/// Where an issue leaves its waiter, the better first: a wait on several
/// issues answers the last of theirs. Each one's exit code is its
/// discriminant: 1 is a refusal's and 2 a command line's clap refused, so
/// the others start at 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Landed = 0,
    Closed = 3,
    WaitingForHuman = 4,
    Timeout = 5,
}

impl Outcome {
    /// The waiter's exit code.
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// What the first comment of an issue a worker filed (`worker file`) opens
/// with, before the worker's id.
pub const FILED_BY: &str = "filed by worker ";

impl Issue {
    pub fn opened(&self) -> bool {
        self.number > 0
    }

    /// The worker that filed it (`worker file`) and when (ms), read from its
    /// first comment; none for an issue a worker did not file.
    pub fn filed_by_worker(&self) -> Option<(Uuid, i64)> {
        let first = self.comments.first()?;
        match first.by {
            Author::Worker(id) if first.text.starts_with(FILED_BY) => Some((id, first.at?)),
            _ => None,
        }
    }

    /// Whether it is open and no worker has taken it yet.
    pub fn unstarted(&self) -> bool {
        self.attempts == 0 && self.status != Status::Closed
    }

    /// The commit it landed as, if it closed so.
    pub fn landed_as(&self) -> Option<&str> {
        self.reason.as_deref().filter(|_| self.status == Status::Closed)?.strip_prefix(LANDED_AS)
    }

    /// Whether it closed with its work done: landed, or finished with no landing needed.
    pub fn finished(&self) -> bool {
        let no_code = |r: &String| self.status == Status::Closed && r.starts_with(FINISHED);
        self.landed_as().is_some() || self.reason.as_ref().is_some_and(no_code)
    }

    /// Where it leaves a waiter waiting `until` (`issue wait`): none while it waits on.
    pub fn ended(&self, until: Until) -> Option<Outcome> {
        match (self.status, until) {
            (Status::Closed, _) if self.landed_as().is_some() => Some(Outcome::Landed),
            (Status::Closed, _) => Some(Outcome::Closed),
            (Status::WaitingForHuman, Until::Any) => Some(Outcome::WaitingForHuman),
            _ => None,
        }
    }

    /// Why a worker on it ends, once it holds none to work: it waits for a
    /// person, or it closed. `None` while it is ready.
    pub fn left_why(&self) -> Option<String> {
        let reason = self.reason.as_deref().unwrap_or_default();
        match self.status {
            Status::Ready => None,
            Status::WaitingForHuman => Some(format!("its issue waits for a person: {reason}")),
            Status::Closed => Some(format!("its issue closed: {reason}")),
        }
    }

    /// Refused, saying which, when it can take no more work: it is closed,
    /// or waits for a person. That its worker handed in is the worker's to
    /// say ([`crate::worker::OweComment`]).
    pub fn takes_work(&self) -> Result<(), Rejection> {
        match self.status {
            Status::Ready => Ok(()),
            Status::Closed => no("closed", "it is closed and takes no more work: file a new issue"),
            Status::WaitingForHuman => no("waiting_for_human", "it waits for a person: file a new issue"),
        }
    }

    /// The numbers of the issues of its own checkout it waits for.
    pub fn blocked_by(&self) -> Vec<u64> {
        self.waits.iter().filter(|a| a.here(&self.checkout)).map(|a| a.number).collect()
    }

    /// What else it waits for: issues of other checkouts, and cuts.
    pub fn blocked_across(&self) -> Vec<String> {
        self.waits.iter().filter(|a| !a.here(&self.checkout)).map(ToString::to_string).collect()
    }

    /// What a worker waiting since `since` (ms) heard: the owner's comments
    /// made since then, oldest first. Comments of no known time, made
    /// before times were kept, are left out.
    pub fn heard_since(&self, since: i64) -> impl Iterator<Item = &Note> {
        self.comments.iter().filter(move |n| n.by == Author::Owner && n.at.is_some_and(|at| at >= since))
    }

    /// Everything it waits for, each named as the CLI names it: one of its
    /// own checkout as `#N`, with the issue it is as one of any checkout.
    /// Those of its own checkout come first.
    pub fn waits_for(&self) -> Vec<(String, Across)> {
        let (here, across): (Vec<_>, Vec<_>) = self.waits.iter().partition(|a| a.here(&self.checkout));
        let here = here.into_iter().map(|a| (format!("#{}", a.number), a.clone()));
        here.chain(across.into_iter().map(|a| (a.to_string(), a.clone()))).collect()
    }

    /// The events that make it wait for `by`, for `why`, or, with `undo`,
    /// stop: none when it already does (or does not). Waiting for an issue
    /// otherwise (for its cut, for another why, or no longer) replaces how
    /// it waited for it. An issue waited for with no why is refused.
    fn wait(&self, by: Blocker, why: Option<&str>, undo: bool) -> Result<Vec<IssueEvent>, Rejection> {
        let why = why.map(str::trim).filter(|w| !w.is_empty()).map(String::from);
        let by = match by.of(&self.checkout) {
            Blocker::Here(number) => Across { checkout: self.checkout.clone(), number, cut: false, why },
            Blocker::Across(a) => Across { why, ..a },
            Blocker::NotBefore(at) => {
                let at = (!undo).then_some(at);
                return Ok(if at == self.not_before { Vec::new() } else { vec![IssueEvent::NotBefore { at }] });
            }
        };
        if !undo && by.checkout == self.checkout && by.number == self.number {
            return no("blocks_itself", "an issue cannot wait for itself");
        }
        if !undo && by.why.is_none() {
            let why = format!(
                "say why it waits for {by} (--why <text>): the code it needs from it; a device or host both \
                 use is a resource (worker hold / exclusive --resource), not a block"
            );
            return no("no_why", why);
        }
        let held = self.waits.iter().find(|a| a.same(&by));
        let unblock = held.map(|a| match a.here(&self.checkout) {
            true => IssueEvent::Unblocked { number: a.number },
            false => IssueEvent::UnblockedAcross { checkout: a.checkout.clone(), number: a.number },
        });
        let block = || match by.here(&self.checkout) {
            true => IssueEvent::BlockedBy { number: by.number, why: by.why.clone() },
            false => IssueEvent::BlockedAcross(by.clone()),
        };
        Ok(match (held, undo) {
            (_, true) => unblock.into_iter().collect(),
            (Some(a), false) if *a == by => Vec::new(),
            (_, false) => unblock.into_iter().chain([block()]).collect(),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum IssueEvent {
    IssueOpened {
        checkout: String,
        number: u64,
        title: String,
        body: String,
        /// `parked` before factorium#95.
        #[serde(alias = "parked")]
        waiting_for_human: bool,
        /// Why it waits for a person from the start, if it does and was
        /// given one (factorium#276).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
        /// `task`, the one it was filed for, before one issue listed them all.
        #[serde(default, alias = "task", deserialize_with = "one_or_all", skip_serializing_if = "Vec::is_empty")]
        tasks: Vec<Task>,
        #[serde(default, skip_serializing_if = "On::is_none")]
        on: On,
        /// The numbers of the Decided records its body holds.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        decided: Vec<Mark>,
        /// Marked urgent by the owner from the start.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        urgent: bool,
        /// Filed to start ahead of the ordinary ones ([`starts_ahead`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ahead: bool,
        /// What it was filed from, if from an issue; none on an issue opened
        /// before it was kept, whose title and body say it ([`Filed::read`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filed: Option<Box<Filed>>,
        /// The issue of another host it was moved from (`issue take`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved_from: Option<Box<String>>,
    },
    /// The owner marked it urgent, or took the mark away.
    UrgentMarked {
        urgent: bool,
    },
    /// Its title and body now; `decided`, the numbers of the body's records.
    IssueEdited {
        title: String,
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        decided: Vec<Mark>,
        /// The tasks its body lists now, if an idle run rewrote them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tasks: Option<Vec<Task>>,
    },
    /// The role its worker starts with from now: a directory, or, `None`, none.
    RoleNamed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    BlockedBy {
        number: u64,
        /// Why, if it was given one (factorium#285).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Unblocked {
        number: u64,
    },
    BlockedAcross(Across),
    UnblockedAcross {
        checkout: String,
        number: u64,
    },
    /// It waits for this time (ms), or, `None`, for none.
    NotBefore {
        at: Option<i64>,
    },
    /// `IssueParked` before factorium#95.
    #[serde(alias = "IssueParked")]
    IssueWaitingForHuman {
        reason: String,
    },
    IssueReadied,
    IssueClosed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    IssueTaken {
        worker: Uuid,
    },
    IssueReleased,
    IssueClaimed {
        claim: Claim,
    },
    IssueUnclaimed,
    IssueCommented {
        text: String,
        by: Author,
        at: Option<i64>,
        /// As [`Note::conversation`].
        #[serde(default)]
        conversation: Option<Conversation>,
        /// Its number, if it is a Decided record.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decided: Option<u64>,
    },
    /// Records made before records were numbered take theirs: the body's
    /// (`body`, added to its marks) and comments' (by index).
    DecidedNumbered {
        body: Vec<Mark>,
        comments: Vec<(usize, u64)>,
    },
}

/// The tasks of an issue opened: all it lists, or the one kept as `task`.
fn one_or_all<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Task>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Kept {
        All(Vec<Task>),
        One(Task),
    }
    Ok(match Kept::deserialize(d)? {
        Kept::All(tasks) => tasks,
        Kept::One(task) => vec![task],
    })
}

/// Where an issue stands, and why it waits for a person or is closed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub status: Status,
    pub reason: Option<String>,
}

impl IssueEvent {
    /// Where the issue stands after this event, if the event moves it: the
    /// one place an issue's status changes, for the issue and its row.
    pub fn standing(&self) -> Option<Standing> {
        let (status, reason) = match self {
            IssueEvent::IssueOpened { waiting_for_human: true, why, .. } => (Status::WaitingForHuman, why.clone()),
            IssueEvent::IssueOpened { .. } | IssueEvent::IssueReadied => (Status::Ready, None),
            IssueEvent::IssueWaitingForHuman { reason } => (Status::WaitingForHuman, Some(reason.clone())),
            IssueEvent::IssueClosed { reason, .. } => (Status::Closed, Some(reason.clone())),
            _ => return None,
        };
        Some(Standing { status, reason })
    }
}

/// What a comment was before it kept its author and time: only factorium's
/// start-over wrote one besides the owner, and it is known by its words.
fn authored(mut d: Value) -> Value {
    let factorium = d["text"].as_str().is_some_and(|t| t.starts_with("Started over: attempt "));
    d["by"] = json!(if factorium { "factorium" } else { "owner" });
    d["at"] = Value::Null;
    d
}

pub struct Issues;

impl Aggregate for Issues {
    const NAME: &'static str = "issue";
    type State = Issue;
    type Event = IssueEvent;

    fn evolve(s: &mut Issue, event: IssueEvent) {
        let standing = event.standing();
        match event {
            IssueEvent::IssueOpened {
                checkout,
                number,
                title,
                body,
                tasks,
                on,
                decided,
                urgent,
                ahead,
                moved_from,
                ..
            } => {
                *s = Issue { checkout, number, title, body, tasks, on, decided, urgent, ahead, ..Issue::default() };
                s.moved_from = moved_from.map(|m| *m);
            }
            IssueEvent::UrgentMarked { urgent } => s.urgent = urgent,
            IssueEvent::IssueEdited { title, body, decided, tasks } => {
                (s.title, s.body, s.decided) = (title, body, decided);
                s.tasks = tasks.unwrap_or(std::mem::take(&mut s.tasks));
            }
            IssueEvent::RoleNamed { role } => s.on.role = role,
            // An own-checkout issue waited for until it closes is written as
            // `BlockedBy` and `Unblocked`; any other as `…Across`.
            IssueEvent::BlockedBy { number, why } => {
                s.waits.push(Across { checkout: s.checkout.clone(), number, cut: false, why })
            }
            IssueEvent::Unblocked { number } => s.waits.retain(|a| !(a.here(&s.checkout) && a.number == number)),
            IssueEvent::BlockedAcross(a) => s.waits.push(a),
            IssueEvent::UnblockedAcross { checkout, number } => s
                .waits
                .retain(|a| a.here(&s.checkout) || (a.checkout.as_str(), a.number) != (checkout.as_str(), number)),
            IssueEvent::NotBefore { at } => s.not_before = at,
            IssueEvent::IssueTaken { worker } => {
                s.worker = Some(worker);
                s.attempts += 1;
            }
            IssueEvent::IssueReleased => s.worker = None,
            IssueEvent::IssueClaimed { claim } => s.claim = Some(claim),
            IssueEvent::IssueUnclaimed => s.claim = None,
            // Closed, it takes no start: no claim is needed.
            IssueEvent::IssueClosed { .. } => (s.worker, s.claim) = (None, None),
            IssueEvent::IssueCommented { text, by, at, conversation, decided } => {
                s.comments.push(Note { text, by, at, conversation, decided })
            }
            IssueEvent::DecidedNumbered { body, comments } => s.place(&body, &comments),
            IssueEvent::IssueWaitingForHuman { .. } | IssueEvent::IssueReadied => {}
        }
        if let Some(Standing { status, reason }) = standing {
            (s.status, s.reason) = (status, reason);
        }
    }

    fn ending(kind: &str) -> bool {
        kind == "IssueClosed"
    }

    fn upcasts() -> Vec<(&'static str, Upcast)> {
        vec![("IssueCommented", authored)]
    }

    /// "6": it keeps the tasks it lists, not one.
    fn code() -> &'static str {
        "6"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Open {
    pub checkout: String,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub waiting_for_human: bool,
    /// Why it waits for a person from the start; read only with `waiting_for_human`.
    pub why: Option<String>,
    /// What it waits for from the start, each with why: issues, of its
    /// checkout or others, and a time.
    pub blocked_by: Vec<Wait>,
    /// The tasks it lists: idle work's, or a promotion's mutants' one.
    pub tasks: Vec<Task>,
    /// The role and account its worker is to start with.
    pub on: On,
    /// The numbers for the Decided records its body holds, in order.
    pub decided: Vec<u64>,
    /// It starts ahead of the ordinary ones (`issue add --ahead`, [`Issue::starts_ahead`]).
    pub ahead: bool,
    /// What it is filed from, if from an issue.
    pub filed: Option<Filed>,
    /// The issue of another host it is moved from (`issue take`).
    pub moved_from: Option<String>,
}

/// Why an issue is refused a body empty or only whitespace: a worker
/// takes a ready issue at once and has nothing else to act on.
const NO_BODY: &str = "an issue needs a body: what was seen, what to do, its acceptance";

command!(OpenIssue, "issue.open", Issues, Open, |p| issue_id(&p.checkout, p.number), |s, p, now| {
    if s.opened() {
        return no("number_taken", format!("{}#{} is taken", p.checkout, p.number));
    }
    if p.number == 0 {
        return no("invalid_number", "issue numbers start at 1");
    }
    if p.title.trim().is_empty() {
        return no("no_title", "an issue needs a title");
    }
    if p.body.trim().is_empty() {
        return no("no_body", NO_BODY);
    }
    let Some(decided) = decided::remarked(&decided::in_body(&p.body), &[], &p.decided) else {
        return no("no_numbers", "a number is needed for each Decided record its body holds");
    };
    let mut events = vec![IssueEvent::IssueOpened {
        checkout: p.checkout.clone(),
        number: p.number,
        title: p.title.trim().to_string(),
        body: p.body.clone(),
        waiting_for_human: p.waiting_for_human,
        why: p.why.clone(),
        tasks: p.tasks.clone(),
        on: p.on.clone(),
        decided,
        // The owner marks it urgent once it is filed (`issue edit --urgent`).
        urgent: false,
        ahead: p.ahead,
        filed: p.filed.clone().map(Box::new),
        moved_from: p.moved_from.clone().map(Box::new),
    }];
    let mut opened = Issue::default();
    Issues::evolve(&mut opened, events[0].clone());
    for w in &p.blocked_by {
        for e in opened.wait(w.by.clone(), w.why.as_deref(), false)? {
            Issues::evolve(&mut opened, e.clone());
            events.push(e);
        }
    }
    Ok(events)
});

/// Defines a command on one existing issue: its params carry `checkout` and
/// `number`, and it is refused for an issue never opened.
macro_rules! on_issue {
    ($command:ident, $name:literal, $params:ty, |$s:ident, $p:ident, $now:ident| $decide:expr) => {
        command!($command, $name, Issues, $params, |p| issue_id(&p.checkout, p.number), |$s, $p, $now| {
            if !$s.opened() {
                return no("no_issue", format!("{}#{} does not exist", $p.checkout, $p.number));
            }
            $decide
        });
    };
}

/// What an edit changes of issue `number` of `checkout`, all of it or, refused, none.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Edit {
    pub checkout: String,
    pub number: u64,
    pub title: Option<String>,
    pub body: Option<String>,
    /// The role of the workers that start from now.
    #[serde(default)]
    pub role: RoleEdit,
    /// The owner's mark, put on or taken away.
    #[serde(default)]
    pub urgent: Option<bool>,
    /// The tasks its new body lists, an idle run's: refused once a worker
    /// has started it.
    #[serde(default)]
    pub tasks: Option<Vec<Task>>,
    /// Numbers for the body's Decided records that have none yet, in order.
    #[serde(default)]
    pub fresh: Vec<u64>,
}

impl Edit {
    /// An edit of the issue that changes nothing yet.
    pub fn of(checkout: &str, number: u64) -> Edit {
        Edit { checkout: checkout.into(), number, ..Edit::default() }
    }
}

/// An edit of the role: an `Option` of an `Option` would read back from
/// JSON the role taken away as the role kept.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub enum RoleEdit {
    #[default]
    Keep,
    Name(String),
    Remove,
}

/// How many of `body`'s Decided records need a number, edited into `issue`.
pub fn unnumbered(issue: &Issue, body: &str) -> usize {
    decided::numbers(&decided::in_body(body), &issue.decided).iter().filter(|n| n.is_none()).count()
}

on_issue!(EditIssue, "issue.edit", Edit, |s, p, now| {
    let title = p.title.clone().unwrap_or_else(|| s.title.clone());
    let body = p.body.clone().unwrap_or_else(|| s.body.clone());
    if title.trim().is_empty() {
        return no("no_title", "an issue needs a title");
    }
    if body.trim().is_empty() {
        return no("no_body", NO_BODY);
    }
    if p.tasks.is_some() && !crate::idle::unstarted(s) {
        return no("started", format!("{}#{} is under way: its list of tasks stays", p.checkout, p.number));
    }
    let role = match &p.role {
        RoleEdit::Keep => s.on.role.clone(),
        RoleEdit::Name(role) => Some(role.clone()),
        RoleEdit::Remove => None,
    };
    let urgent = p.urgent.unwrap_or(s.urgent);
    let mut events = Vec::new();
    if role != s.on.role {
        events.push(IssueEvent::RoleNamed { role });
    }
    if urgent != s.urgent {
        events.push(IssueEvent::UrgentMarked { urgent });
    }
    if title != s.title || body != s.body {
        // A record whose head stays keeps its number; one new takes a fresh one.
        let Some(decided) = decided::remarked(&decided::in_body(&body), &s.decided, &p.fresh) else {
            return no("no_numbers", "the body changed since its numbers were given: number it again");
        };
        events.push(IssueEvent::IssueEdited { title, body, decided, tasks: p.tasks.clone() });
    }
    Ok(events)
});

/// Issue `number` of `checkout` waits for `by`, for `why`, or, with
/// `undo`, stops.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Block {
    pub checkout: String,
    pub number: u64,
    pub by: Blocker,
    pub why: Option<String>,
    #[serde(default)]
    pub undo: bool,
}

on_issue!(BlockIssue, "issue.block", Block, |s, p, now| s.wait(p.by.clone(), p.why.as_deref(), p.undo));

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Because {
    pub checkout: String,
    pub number: u64,
    pub reason: String,
}

// Only a person moves it again, with `issue ready`: for a decision only a
// person can make.
on_issue!(WaitForHuman, "issue.wait_for_human", Because, |s, p, now| {
    only(s.status != Status::WaitingForHuman, IssueEvent::IssueWaitingForHuman { reason: p.reason.clone() })
});

on_issue!(ReadyIssue, "issue.ready", IssueRef, |s, p, now| {
    only(s.status == Status::WaitingForHuman, IssueEvent::IssueReadied)
});

on_issue!(CloseIssue, "issue.close", Because, |s, p, now| {
    Ok(vec![IssueEvent::IssueClosed { reason: p.reason.clone(), at: Some(now.0) }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Take {
    pub checkout: String,
    pub number: u64,
    pub worker: Uuid,
}

/// What acts on an issue's worktrees in more than one step: a start (from
/// its take to its worker recorded started, or undone) and the commands
/// that abandon a worktree. One at a time per issue (factorium#189), so
/// none acts on what it read while another changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Claimant {
    Start,
    StartOver,
    Close,
    Discard,
}

/// An issue's claim: who holds it, and the process it runs in, which,
/// gone, holds it no longer (the next to claim it, or the tick, clears it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub by: Claimant,
    pub pid: u32,
    /// When it was made (ms), as its command stamps it; none on one made before claims kept it.
    #[serde(default)]
    pub at: Option<i64>,
    /// The awake clock then, on a start's: what its age is judged by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
}

impl Claim {
    /// `by`'s, in process `pid`.
    pub fn of(by: Claimant, pid: u32) -> Claim {
        Claim { by, pid, at: None, awake_at: None }
    }
}

impl std::fmt::Display for Claim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is under way on it (process {})", named(self.by), self.pid)
    }
}

/// A worker's take of an issue: its start claims it, in process `pid`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Taking {
    pub checkout: String,
    pub number: u64,
    pub worker: Uuid,
    pub pid: u32,
    /// The awake clock now.
    #[serde(default)]
    pub awake: Option<i64>,
}

on_issue!(TakeIssue, "issue.take", Taking, |s, p, now| match (s.status, s.worker, &s.claim) {
    (_, _, Some(c)) => no("claimed", c.to_string()),
    (Status::Ready, None, None) => Ok(vec![
        IssueEvent::IssueTaken { worker: p.worker },
        IssueEvent::IssueClaimed {
            claim: Claim { at: Some(now.0), awake_at: p.awake, ..Claim::of(Claimant::Start, p.pid) }
        },
    ]),
    (_, Some(_), _) => no("taken", "a worker holds it already"),
    _ => no("not_ready", format!("it is {}", named(s.status))),
});

/// `claim` of issue `number` of `checkout`, to claim it or to free it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claiming {
    pub checkout: String,
    pub number: u64,
    pub claim: Claim,
}

// Refused while another holds it; a start-over's, while a worker is on it.
on_issue!(ClaimIssue, "issue.claim", Claiming, |s, p, now| match &s.claim {
    Some(c) => no("claimed", c.to_string()),
    None if p.claim.by == Claimant::StartOver && s.worker.is_some() => no(
        "live_worker",
        format!(
            "a worker is on {}#{}: leave it to a person first (factorium issue wait-for-human {} {} --why …)",
            p.checkout, p.number, p.checkout, p.number
        ),
    ),
    None => Ok(vec![IssueEvent::IssueClaimed { claim: Claim { at: Some(now.0), ..p.claim.clone() } }]),
});

// Frees the claim, if `claim`'s holder and process hold it still.
on_issue!(UnclaimIssue, "issue.unclaim", Claiming, |s, p, now| {
    only(s.claim.as_ref().is_some_and(|c| (c.by, c.pid) == (p.claim.by, p.claim.pid)), IssueEvent::IssueUnclaimed)
});

on_issue!(ReleaseIssue, "issue.release", Take, |s, p, now| {
    only(s.worker == Some(p.worker), IssueEvent::IssueReleased)
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Comment {
    pub checkout: String,
    pub number: u64,
    pub text: String,
    pub by: Author,
    /// As [`Note::conversation`].
    #[serde(default)]
    pub conversation: Option<Conversation>,
    /// Its number, if it is a Decided record.
    pub decided: Option<u64>,
    /// For the worker on the issue; `None`: recorded only.
    #[serde(default)]
    pub to: Option<To>,
}

/// Whom a comment is for.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct To {
    /// The worker it is owed to; `None`: the next one's brief carries it.
    /// Refused (`moved`) once the issue is held otherwise.
    pub worker: Option<Uuid>,
    /// Refused unless the issue [takes work](Issue::takes_work).
    pub unless_landing: bool,
}

on_issue!(CommentIssue, "issue.comment", Comment, |s, p, now| {
    if p.text.trim().is_empty() {
        return no("no_text", "a comment needs text");
    }
    if let Some(to) = p.to {
        if to.unless_landing {
            s.takes_work()?;
        }
        if s.worker != to.worker {
            return no("moved", "another worker holds it now, or none does");
        }
    }
    let record = decided::in_comment(&p.text).is_some();
    if record && p.decided.is_none() {
        return no("no_numbers", "a Decided record needs its number");
    }
    let decided = p.decided.filter(|_| record);
    let (text, by, conversation) = (p.text.clone(), p.by.clone(), p.conversation.clone());
    Ok(vec![IssueEvent::IssueCommented { text, by, at: Some(now.0), conversation, decided }])
});

/// Where a Decided record is in its issue: its body, or comment `i`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Body,
    Comment(usize),
}

impl Issue {
    /// Each Decided record it holds, its body's then its comments', with
    /// where it is and its number, if it has one.
    pub fn records(&self) -> Vec<(Place, Option<u64>, decided::Record)> {
        let body = decided::in_body(&self.body);
        let ids = decided::numbers(&body, &self.decided);
        let comments = (self.comments.iter().enumerate())
            .filter_map(|(i, n)| Some((Place::Comment(i), n.decided, decided::in_comment(&n.text)?)));
        body.into_iter().zip(ids).map(|(r, id)| (Place::Body, id, r)).chain(comments).collect()
    }

    /// Numbers its records: `body`'s marks, and comments' by index.
    fn place(&mut self, body: &[Mark], comments: &[(usize, u64)]) {
        self.decided.extend(body.iter().cloned());
        for &(i, id) in comments {
            if let Some(c) = self.comments.get_mut(i) {
                c.decided.get_or_insert(id);
            }
        }
    }

    /// The issue with the numbers `given` placed for its records outside
    /// it: an issue closed before records were numbered takes no event.
    pub fn numbered(mut self, given: &decided::Given) -> Issue {
        let at = (self.checkout.clone(), self.number);
        for n in given.placed.iter().filter(|n| (n.checkout.as_str(), n.number) == (at.0.as_str(), at.1)) {
            self.place(&n.body, &n.comments);
        }
        self
    }
}

// Only what still has no number takes one: a sweep that raced another gives none twice.
on_issue!(NumberDecided, "issue.number_decided", Numbering, |s, p, now| {
    let mut open: Vec<_> = s.records().into_iter().filter(|(_, id, _)| id.is_none()).collect();
    let mut take = |at: Place, m: Option<&Mark>| {
        let i = open.iter().position(|(p, _, r)| *p == at && m.is_none_or(|m| r.marked_by(m)));
        i.map(|i| open.remove(i)).is_some()
    };
    let body: Vec<Mark> = p.body.iter().filter(|m| take(Place::Body, Some(m))).cloned().collect();
    let comments: Vec<_> = p.comments.iter().filter(|(i, _)| take(Place::Comment(*i), None)).copied().collect();
    only(!body.is_empty() || !comments.is_empty(), IssueEvent::DecidedNumbered { body, comments })
});

/// Who left an issue to a person: the watch, a session (the owner, or a
/// session of the owner's), or the one who added it so (`--waiting-for-human`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asker {
    Watch,
    Session,
    Added,
}

/// The question an issue left to a person asks: the first line of its body
/// after any "Based on …" line.
pub fn question(body: &str) -> &str {
    let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.find(|l| !names_base(l)).unwrap_or("")
}

/// Whether `line` of a body says which commit the body is based on.
pub fn names_base(line: &str) -> bool {
    line.trim_start().starts_with("Based on ")
}

/// What `issue move` says when it stops part way (`issue move --help`), so
/// that a person knows what to undo or finish by hand: the step that failed
/// said `said`, `issue` (`web#1`) stays open here, and the steps `done`
/// before it (none: `nothing`).
pub fn move_stopped(said: &str, issue: &str, done: &[String]) -> String {
    let done = if done.is_empty() { "nothing".to_string() } else { done.join("; ") };
    format!("{said}. The move stopped there, {issue} open here; done: {done}")
}

/// An issue by its checkout and number, written `checkout#n`: the one
/// reading of that text, a malformed one an error, never issue 0.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IssueRef {
    pub checkout: String,
    pub number: u64,
}

impl IssueRef {
    pub fn new(checkout: &str, number: u64) -> IssueRef {
        IssueRef { checkout: checkout.into(), number }
    }

    /// `checkout#n` as the issue it names, or why it names none.
    pub fn parse(text: &str) -> Result<IssueRef, String> {
        let bad = || format!("`{text}`: name an issue as checkout#n, e.g. web#3");
        let (checkout, number) = text.rsplit_once('#').ok_or_else(bad)?;
        let number: u64 = number.parse().map_err(|_| bad())?;
        if checkout.is_empty() || number == 0 {
            return Err(bad());
        }
        Ok(IssueRef::new(checkout, number))
    }
}

impl std::fmt::Display for IssueRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.checkout, self.number)
    }
}

impl TryFrom<String> for IssueRef {
    type Error = String;
    fn try_from(text: String) -> Result<IssueRef, String> {
        IssueRef::parse(&text)
    }
}

impl From<IssueRef> for String {
    fn from(r: IssueRef) -> String {
        r.to_string()
    }
}

/// What an issue was filed from: issue `from`, closed, filed again on the
/// owner's answer; with `overrules`, filed to carry out the owner's
/// overrule of that Decided record, made in `from`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filed {
    pub from: IssueRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrules: Option<u64>,
}

impl Filed {
    /// What an issue opened before it was kept as data says it was filed
    /// from, read from its title and body: each part, if they say it.
    pub fn read(title: &str, body: &str) -> (Option<IssueRef>, Option<u64>) {
        let overrules = crate::decided::overrule_titled(title);
        let from = body.lines().find_map(|l| {
            let named = l.strip_prefix(REFILED).or_else(|| l.split_once(OVERRULED_IN).map(|(_, r)| r))?;
            IssueRef::parse(named.split_once(',')?.0).ok()
        });
        (from, overrules)
    }
}

/// What the line of an issue filed again opens with, before the one it was filed from.
const REFILED: &str = "Filed again from ";

/// What an overrule's follow-up says before the issue its record was made in.
pub(crate) const OVERRULED_IN: &str = ", a decision made in ";

/// The line of an issue filed again that names the closed one it was filed from.
pub fn refiled_from(closed: &IssueRef) -> String {
    format!("{REFILED}{closed}, closed, on the owner's answer on Feishu.")
}

/// The watch's recorded principal, shared by the writer and the reader.
pub const WATCH: &str = "watch";

/// What the issue's state alone cannot say. Read each event's standing
/// once, keeping its place even when it changes nothing a follow reports.
pub struct History {
    pub filed_at: i64,
    last: notice::Outcome,
    asker: Asker,
    moments: Vec<Moment>,
}

struct Moment {
    id: Uuid,
    held: Option<Uuid>,
    answer: Option<String>,
    end: Option<End>,
}

impl History {
    pub fn read(events: impl Iterator<Item = Result<(Uuid, IssueEvent, i64, By), String>>) -> Result<Self, String> {
        let mut filed_at = None;
        let mut moments = Vec::with_capacity(events.size_hint().0);
        let (mut last, mut asker, mut held) = (notice::Outcome::default(), Asker::Added, None);
        for e in events {
            let (id, event, at, by) = e?;
            filed_at.get_or_insert(at);
            let (mut answer, mut end) = (None, None);
            if let Some(s) = event.standing() {
                asker = match (&event, &by) {
                    (IssueEvent::IssueOpened { .. }, _) => Asker::Added,
                    (_, By::Principal(name)) if name == WATCH => Asker::Watch,
                    _ => Asker::Session,
                };
                let by = match by {
                    By::Principal(name) => name,
                    system => format!("{system:?}"),
                };
                last = notice::Outcome { status: s.status, by, at, reason: s.reason };
                end = match last.status {
                    Status::Ready => None,
                    Status::WaitingForHuman => Some(End::Asks),
                    Status::Closed => {
                        held = None;
                        let reason = last.reason.as_deref().unwrap_or_default();
                        Some(
                            reason
                                .strip_prefix(LANDED_AS)
                                .map_or_else(|| End::Closed(reason.into()), |id| End::Landed(id.into())),
                        )
                    }
                };
            }
            match event {
                IssueEvent::IssueTaken { worker } => held = Some(worker),
                IssueEvent::IssueReleased => held = None,
                IssueEvent::IssueCommented { text, by: Author::Worker(_), .. } => answer = Some(text),
                _ => {}
            }
            moments.push(Moment { id, held, answer, end });
        }
        Ok(Self { filed_at: filed_at.ok_or("empty issue stream")?, last, asker, moments })
    }

    pub fn closed_at(&self) -> Option<i64> {
        (self.last.status == Status::Closed).then_some(self.last.at)
    }

    /// When the current wait began, and who left the issue waiting.
    pub fn asked(&self) -> Option<(i64, Asker)> {
        (self.last.status == Status::WaitingForHuman).then_some((self.last.at, self.asker))
    }

    /// What became of the ask, unless it is still the same wait.
    pub fn outcome(&self, since: i64) -> Option<&notice::Outcome> {
        self.asked().is_none_or(|(at, _)| at != since).then_some(&self.last)
    }

    pub fn through(&self) -> Start {
        Start::Event(self.moments.last().expect("nonempty issue stream").id)
    }

    /// The worker already holding it counts. Only later comments and ends do.
    pub fn course(&self, after: Start) -> Result<Course, String> {
        let from = match after {
            Start::Event(id) => {
                self.moments.iter().rposition(|m| m.id == id).ok_or_else(|| format!("missing follow event {id}"))? + 1
            }
            Start::Count(n) => n.min(self.moments.len()),
        };
        let (before, later) = self.moments.split_at(from);
        let mut c = Course { held: before.last().and_then(|m| m.held).into_iter().collect(), ..Course::default() };
        for m in later {
            if m.held != c.held.last().copied() {
                c.held.extend(m.held);
            }
            c.answer = c.answer.or_else(|| m.answer.clone());
            if let Some(end) = &m.end {
                c.end = Some(end.clone());
                break;
            }
        }
        Ok(c)
    }
}
