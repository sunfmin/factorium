//! A notice: what factorium sends the owner, wherever he is — an issue that
//! waits for him (an ask), the owner's part of a watch report (a human
//! item), a part of the daily digest of Decided records, or a part of what a
//! terminal session of his control center told him (a tell) — and the record
//! of each one sent, so that none is sent twice (ADR 0040). How a notice is
//! shown and sent is the effect crate's `feishu` module's alone.

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::command;
use crate::issue::{Asker, IssueEvent, Status};

/// An issue waiting for the owner, as it was when it started to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    /// checkout#number.
    pub issue: String,
    pub title: String,
    pub why: Option<String>,
    pub question: String,
    /// When it started waiting (ms).
    pub since: i64,
    pub by: Option<Asker>,
}

/// What a watch report left to the owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Human {
    pub round: u64,
    pub episode: String,
    pub text: String,
    pub at: i64,
}

/// A Decided record as the digest lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// `D<n>`.
    pub id: String,
    pub checkout: String,
    /// checkout#number.
    pub issue: String,
    pub what: String,
    pub options: Option<String>,
    pub chose: Option<String>,
    pub undo: Option<String>,
}

impl Entry {
    /// Record `r`, numbered `id`, of issue `number` of `checkout`, as the digest lists it.
    pub fn of(r: &crate::decided::Record, id: u64, checkout: &str, number: u64) -> Entry {
        let (options, chose, undo, what) = (r.options.clone(), r.chose.clone(), r.undo.clone(), r.what.clone());
        let (id, issue) = (crate::decided::name(id), format!("{checkout}#{number}"));
        Entry { id, checkout: checkout.into(), issue, what, options, chose, undo }
    }
}

/// One part of a digest: the records it holds, grouped by checkout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest {
    /// The digest's end (ms): it holds the records made up to it since the last one.
    pub until: i64,
    /// Which part, from 0, of how many.
    pub part: usize,
    pub of: usize,
    pub entries: Vec<Entry>,
}

/// A part of what a terminal session told the owner (`owner tell`, ADR 0044): queued at
/// once, sent by the next tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tell {
    /// The session that told it.
    pub session: String,
    /// Its markdown.
    pub text: String,
    /// Whether it asks him something.
    pub question: bool,
    /// Which part, from 0, of how many.
    pub part: usize,
    pub of: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Ask(Ask),
    Human(Human),
    Digest(Digest),
    /// A tell, by its key ([`tell_key`]).
    Tell(String, Tell),
}

impl Notice {
    /// What names it, once for ever: an ask by its issue and when it
    /// started waiting, a human item by its round, a digest's part by the
    /// digest's end.
    pub fn key(&self) -> String {
        match self {
            Notice::Ask(a) => format!("ask:{}@{}", a.issue, a.since),
            Notice::Human(h) => format!("human:{}", h.round),
            Notice::Digest(d) => digest_key(d.until, d.part),
            Notice::Tell(key, _) => key.clone(),
        }
    }
}

/// The key of part `part` of tell `id`.
pub fn tell_key(id: &str, part: usize) -> String {
    format!("tell:{id}/{part:03}")
}

/// The key of part `part` of the digest ending `until`.
pub fn digest_key(until: i64, part: usize) -> String {
    format!("digest:{until}/{part}")
}

/// The key a notice's settled card is tried under: its own, apart from its send's.
pub fn settle_key(key: &str) -> String {
    format!("{key} settled")
}

/// What became of an ask once it stopped waiting: its issue's standing now,
/// who left it so and when, and why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    pub by: String,
    pub at: i64,
    pub reason: Option<String>,
}

/// What became of the ask that started waiting at `since`, from its issue's
/// events, each with when it was decided and who decided it: the last that
/// set its standing; none while that is still the wait that began at `since`.
pub fn outcome(history: impl IntoIterator<Item = (IssueEvent, i64, String)>, since: i64) -> Option<Outcome> {
    let mut last = None;
    for (event, at, by) in history {
        let Some(s) = event.standing() else { continue };
        last = Some(Outcome { status: s.status, by, at, reason: s.reason });
    }
    last.filter(|o| !(o.status == Status::WaitingForHuman && o.at == since))
}

/// A notice sent: when, the message it is, and, for an ask, what it asked
/// and the outcome its card shows now, if it was replaced.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub at: i64,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
    /// For a digest's part, what it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
    /// What its card shows now, if it was replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<Shown>,
}

/// What a card was replaced to show: an ask's outcome, or the records of a digest's part overruled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shown {
    Outcome(Outcome),
    Overruled(Vec<String>),
}

/// A send, or a card's replacement, that failed and is tried again each
/// tick: since when, how many tries, and what the last one answered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failing {
    pub since: i64,
    pub tries: u64,
    pub said: String,
}

/// The last digest cut: the records made after `from` up to `until`, in `parts` cards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cut {
    pub from: i64,
    pub until: i64,
    pub parts: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notices {
    /// Every notice sent, by key.
    pub sent: BTreeMap<String, Sent>,
    /// What fails, by key (a send's, or [`settle_key`]).
    pub failing: BTreeMap<String, Failing>,
    pub digest: Option<Cut>,
    /// Each of the owner's answers handled: a tap's event_id, a message's message_id.
    pub heard: std::collections::BTreeSet<String>,
    /// The newest message of the owner's handled (ms), or when the first listener became
    /// ready: the owner's chat is listed from it for what no listener heard.
    pub heard_until: Option<i64>,
    /// Each answer followed on its issue (ADR 0043), by its key ([`crate::follow::key`]); its
    /// replies are kept in `sent` and `failing` under [`crate::follow::part_key`].
    pub follows: BTreeMap<String, crate::follow::Follow>,
    /// Each tell's part queued (ADR 0044), by its key ([`tell_key`]): sent once `sent` holds it.
    pub tells: BTreeMap<String, Tell>,
}

impl Notices {
    /// Whether a digest is due at `now`, its time of day last passed at `slot` (ms).
    pub fn digest_due(&self, slot: i64) -> bool {
        self.digest.is_none_or(|c| c.until < slot)
    }

    /// The parts of the last digest not sent yet.
    pub fn digest_unsent(&self) -> Vec<usize> {
        let Some(c) = self.digest else { return Vec::new() };
        (0..c.parts).filter(|p| !self.sent.contains_key(&digest_key(c.until, *p))).collect()
    }

    /// The tells' parts queued and not sent yet, oldest first.
    pub fn tells_unsent(&self) -> impl Iterator<Item = (&String, &Tell)> {
        self.tells.iter().filter(|(k, _)| !self.sent.contains_key(*k))
    }

    /// The tell's part message `id` is, if one is.
    pub fn told(&self, id: &str) -> Option<&Tell> {
        self.sent.iter().find(|(_, s)| s.message_id == id).and_then(|(k, _)| self.tells.get(k))
    }

    /// The cards sent, by key: every notice but the follows' replies.
    pub fn cards(&self) -> impl Iterator<Item = &Sent> {
        self.sent.iter().filter(|(k, _)| !crate::follow::is_follow(k)).map(|(_, s)| s)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum NoticeEvent {
    NoticeSent {
        key: String,
        sent: Box<Sent>,
    },
    NoticeFailed {
        key: String,
        at: i64,
        said: String,
    },
    /// Its card was replaced by one showing `shown`.
    NoticeShown {
        key: String,
        shown: Shown,
    },
    DigestCut(Cut),
    /// The owner's answer `id` was handled; a message's, sent at `at`.
    Heard {
        id: String,
        at: Option<i64>,
    },
    /// Listener `key` ([`listen_key`]) is ready, at `at`.
    Listening {
        key: String,
        at: i64,
    },
    /// The owner's answer is followed on its issue from now (ADR 0043).
    Followed {
        key: String,
        follow: crate::follow::Follow,
    },
    /// A tell's part queued, to be sent (ADR 0044).
    Told {
        key: String,
        tell: Tell,
    },
}

pub struct NoticeLog;

impl Aggregate for NoticeLog {
    const NAME: &'static str = "notices";
    type State = Notices;
    type Event = NoticeEvent;

    fn evolve(s: &mut Notices, event: NoticeEvent) {
        match event {
            NoticeEvent::NoticeSent { key, sent } => {
                s.failing.remove(&key);
                s.sent.insert(key, *sent);
            }
            NoticeEvent::NoticeFailed { key, at, said } => {
                let f = s.failing.entry(key).or_insert(Failing { since: at, ..Failing::default() });
                (f.tries, f.said) = (f.tries + 1, said);
            }
            NoticeEvent::NoticeShown { key, shown } => {
                s.failing.remove(&settle_key(&key));
                if let Some(sent) = s.sent.get_mut(&key) {
                    sent.shown = Some(shown);
                }
            }
            NoticeEvent::DigestCut(cut) => s.digest = Some(cut),
            NoticeEvent::Heard { id, at } => {
                s.heard.insert(id);
                s.heard_until = s.heard_until.max(at);
            }
            NoticeEvent::Listening { key, at } => {
                s.failing.remove(&key);
                s.heard_until.get_or_insert(at);
            }
            NoticeEvent::Followed { key, follow } => {
                s.follows.insert(key, follow);
            }
            NoticeEvent::Told { key, tell } => {
                s.tells.insert(key, tell);
            }
        }
    }
}

/// The id of the host's one record of notices.
pub fn notices_id() -> Uuid {
    crate::id("notices")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Send {
    pub key: String,
    pub message_id: String,
    pub ask: Option<Ask>,
    #[serde(default)]
    pub digest: Option<Digest>,
}

command!(RecordSent, "notice.sent", NoticeLog, Send, |_p| notices_id(), |s, p, now| {
    let (message_id, ask, digest) = (p.message_id.clone(), p.ask.clone(), p.digest.clone());
    let sent = Sent { at: now.0, message_id, ask, digest, shown: None };
    crate::only(!s.sent.contains_key(&p.key), NoticeEvent::NoticeSent { key: p.key.clone(), sent: Box::new(sent) })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fail {
    pub key: String,
    pub said: String,
}

command!(RecordFailed, "notice.failed", NoticeLog, Fail, |_p| notices_id(), |s, p, now| {
    Ok(vec![NoticeEvent::NoticeFailed { key: p.key.clone(), at: now.0, said: p.said.clone() }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Show {
    pub key: String,
    pub shown: Shown,
}

command!(RecordShown, "notice.shown", NoticeLog, Show, |_p| notices_id(), |s, p, now| {
    let changed = s.sent.get(&p.key).is_some_and(|sent| sent.shown.as_ref() != Some(&p.shown));
    crate::only(changed, NoticeEvent::NoticeShown { key: p.key.clone(), shown: p.shown.clone() })
});

command!(CutDigest, "notice.digest", NoticeLog, Cut, |_p| notices_id(), |s, p, now| {
    crate::only(s.digest.is_none_or(|c| c.until < p.until), NoticeEvent::DigestCut(*p))
});

/// What a listener's key opens with.
const LISTEN: &str = "listen:";

/// The key a listener's failure is kept under, beside the notices': `listen:<event key>`.
pub fn listen_key(event: &str) -> String {
    format!("{LISTEN}{event}")
}

/// Whether `key` is a listener's ([`listen_key`]), not a notice's.
pub fn is_listener(key: &str) -> bool {
    key.starts_with(LISTEN)
}

/// The owner's answer `id`, a message's sent at `at`, to be handled once.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hear {
    pub id: String,
    pub at: Option<i64>,
}

command!(RecordHeard, "notice.heard", NoticeLog, Hear, |_p| notices_id(), |s, p, now| {
    crate::only(!s.heard.contains(&p.id), NoticeEvent::Heard { id: p.id.clone(), at: p.at })
});

/// Listener `key` ([`listen_key`]) is ready.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listen {
    pub key: String,
}

command!(RecordListening, "notice.listening", NoticeLog, Listen, |_p| notices_id(), |s, p, now| {
    let changed = s.failing.contains_key(&p.key) || s.heard_until.is_none();
    crate::only(changed, NoticeEvent::Listening { key: p.key.clone(), at: now.0 })
});

/// What the owner may answer on a card (ADR 0040), each named on the card as
/// its callback's `act`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Ready,
    Close,
    CommentReady,
    Comment,
    Refile,
    Overrule,
    Choose,
}

impl Act {
    /// Its name on a card.
    pub fn name(self) -> String {
        crate::named(self)
    }

    /// The act named `name`, if it is one.
    pub fn named(name: &str) -> Option<Act> {
        serde_json::from_value(serde_json::Value::String(name.into())).ok()
    }
}

/// One thing an answer does, as the owner: the commands of the same names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Ready,
    Close,
    Comment(String),
    /// `decided D<n> --overrule <text>`.
    Overrule(u64, String),
    /// The closed issue filed again, ready, with the owner's text if any.
    Refile(Option<String>),
}

/// What the owner's choice of `label` among `options` says: `改选 B) <its text>`;
/// none if no option has it.
pub fn chose(label: &str, options: &[crate::decided::Labeled]) -> Option<String> {
    options.iter().find(|o| o.label == label).map(|o| format!("改选 {}) {}", o.label, o.text))
}

/// What act `act`, with the owner's `text` and option `label`, does to an issue standing
/// `status` now (not as its card showed it), whose question lists `options`; `refiled`, the
/// issue it was filed again as, if it was. Or why it does nothing, to tell the owner.
pub fn on_issue(
    act: Act,
    status: Status,
    text: Option<&str>,
    label: Option<&str>,
    options: &[crate::decided::Labeled],
    refiled: Option<&str>,
) -> Result<Vec<Step>, String> {
    let text = text.map(str::trim).filter(|t| !t.is_empty()).map(String::from);
    let waits = status == Status::WaitingForHuman;
    let closed = status == Status::Closed;
    let said = || text.clone().ok_or_else(|| "没有写内容".to_string());
    match act {
        _ if closed && act != Act::Refile => Err("这件事已经关了；要重做，点「还是要做」".into()),
        Act::Ready | Act::Choose if !waits => Err("它已经不在等你了".into()),
        Act::Ready => Ok(vec![Step::Ready]),
        Act::Close => Ok(vec![Step::Close]),
        Act::Comment => Ok(vec![Step::Comment(said()?)]),
        Act::CommentReady => {
            let mut steps = vec![Step::Comment(said()?)];
            steps.extend(waits.then_some(Step::Ready));
            Ok(steps)
        }
        Act::Choose => {
            let label = label.unwrap_or_default();
            let text = chose(label, options).ok_or_else(|| format!("问题里没有选项 {label}"))?;
            Ok(vec![Step::Comment(text), Step::Ready])
        }
        Act::Refile if !closed => Err("它还开着，不用重开".into()),
        Act::Refile => match refiled {
            Some(new) => Err(format!("已经重开过了：{new}")),
            None => Ok(vec![Step::Refile(text)]),
        },
        Act::Overrule => Err("这个操作只用于决定（D<n>）".into()),
    }
}

/// What act `act` does to record `id`, whose `Options:` line lists `options`.
pub fn on_record(
    act: Act,
    id: u64,
    text: Option<&str>,
    label: Option<&str>,
    options: &[crate::decided::Labeled],
) -> Result<Vec<Step>, String> {
    match act {
        Act::Overrule => match text.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => Ok(vec![Step::Overrule(id, t.into())]),
            None => Err("没有写内容".into()),
        },
        Act::Choose => {
            let label = label.unwrap_or_default();
            let text = chose(label, options).ok_or_else(|| format!("{} 没有选项 {label}", crate::decided::name(id)))?;
            Ok(vec![Step::Overrule(id, text)])
        }
        _ => Err(format!("这个操作不用于决定（{}）", act.name())),
    }
}

/// The line of an issue filed again that names the closed one it was filed from: a closed
/// issue takes no comment.
pub fn refiled_from(closed: &str) -> String {
    format!("Filed again from {closed}, closed, on the owner's answer on Feishu.")
}

/// The owner's answer followed on its issue from now, under `key` ([`crate::follow::key`]).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartFollow {
    pub key: String,
    pub follow: crate::follow::Follow,
}

command!(RecordFollow, "notice.follow", NoticeLog, StartFollow, |_p| notices_id(), |s, p, now| {
    crate::only(!s.follows.contains_key(&p.key), NoticeEvent::Followed { key: p.key.clone(), follow: p.follow.clone() })
});

/// A tell's parts, each under its key ([`tell_key`]), to queue.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Queue {
    pub parts: Vec<(String, Tell)>,
}

command!(QueueTell, "notice.tell", NoticeLog, Queue, |_p| notices_id(), |s, p, now| {
    let new = p.parts.iter().filter(|(k, _)| !s.tells.contains_key(k));
    Ok(new.map(|(key, tell)| NoticeEvent::Told { key: key.clone(), tell: tell.clone() }).collect())
});
