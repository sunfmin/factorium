//! A notice: what factorium sends the owner, wherever he is — an issue that
//! waits for him (an ask), the owner's part of a watch report (a human
//! item), a part of the daily digest of Decided records, the pictures waiting for
//! his eyes in lightbox (an inbox card, a look), a goal done or not moving, a Moon Tractor briefing, or a part of what a session of his
//! control center said to him (a tell), a reply in a
//! message's thread, a tap's answer — each named by its [`Key`], and the
//! record of each one sent, or failing, so that none is sent twice (ADRs 0040,
//! 0046). How a notice is shown and sent is the effect crate's `feishu` module's alone.

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::issue::{Asker, IssueRef, Status};
use crate::watch::Found;
use crate::{command, no, when};

/// An issue waiting for the owner, as it was when it started to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub issue: IssueRef,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// `D<n>`.
    pub id: String,
    pub checkout: String,
    pub issue: IssueRef,
    pub what: String,
    pub options: Option<String>,
    pub chose: Option<String>,
    pub undo: Option<String>,
}

impl Entry {
    /// Record `r`, numbered `id`, of issue `number` of `checkout`, as the digest lists it.
    pub fn of(r: &crate::decided::Record, id: u64, checkout: &str, number: u64) -> Entry {
        let (options, chose, undo, what) = (r.options.clone(), r.chose.clone(), r.undo.clone(), r.what.clone());
        let (id, issue) = (crate::decided::name(id), IssueRef::new(checkout, number));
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

/// A part of what a session run in `owner_chat_dir` said to the owner (ADR 0045): queued as
/// the tick reads it from the session's file, and sent by that tick.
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

/// A reply in the thread of message `to`: a follow's (ADR 0043), the owner chat's (ADR 0042),
/// or an answer's acknowledgement (ADR 0041).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub to: String,
    pub text: String,
    /// Sent as markdown, not as plain text.
    #[serde(default)]
    pub markdown: bool,
}

/// A reaction `emoji` (an `emoji_type`, e.g. `OnIt`) put on message `to`: the owner chat's
/// mark that his message was taken (ADR 0042).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct React {
    pub to: String,
    pub emoji: String,
}

/// A tap answered through its token: its card replaced at once by `card`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tap {
    pub token: String,
    pub card: serde_json::Value,
}

/// What factorium sends the owner, each once under its [`Key`]: a card, a reply, a tap's answer,
/// a reaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Notice {
    Ask(Ask),
    Human(Human),
    Digest(Digest),
    Tell(Tell),
    Reply(Reply),
    Tap(Tap),
    /// A reaction on one of the owner's messages.
    React(React),
    /// The daily card of what is new to the owner in lightbox (ADR 0055).
    Inbox(Inbox),
    /// A review an agent waits on, sent at once (ADR 0055).
    Look(Look),
    /// A goal done, or not moving (ADR 0069).
    Goal(crate::goal::Told),
    /// A changes-only digest or an exceptional alert.
    Moontractor(Briefing),
    /// The watch not running past [`crate::watch::DOWN_TOLD_MS`].
    WatchDown(crate::watch::Down),
}

impl Notice {
    fn covered(&self) -> bool {
        matches!(self, Notice::Moontractor(b) if b.uncovered().next().is_none())
    }

    /// Whether it is a card the owner may tap or quote.
    fn card(&self) -> bool {
        !matches!(self, Notice::Reply(_) | Notice::Tap(_) | Notice::React(_))
    }
}

/// What names a thing sent, or tried, once for ever; also its idempotency key. Kept as its
/// text, which only this module writes and reads; a text it does not know is [`Key::Other`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", from = "String")]
pub enum Key {
    /// An ask, by its issue (`checkout#n`) and when it started waiting.
    Ask { issue: String, since: i64 },
    /// A human item, by its report's round.
    Human(u64),
    /// Part `part` of the digest ending `until`.
    Digest { until: i64, part: usize },
    /// Part `part` of tell `id` (`<session>/<its message>`).
    Tell { id: String, part: usize },
    /// Reply `part` of the follow of answer `answer` (a tap's event_id, a message's message_id).
    Follow { answer: String, part: Part },
    /// Part `part` of the owner chat's answer to message `to`.
    Chat { to: String, part: usize },
    /// The acknowledgement of the owner's answer `id`: a tap's, or a message's reply.
    Ack(String),
    /// The reaction on the owner's message `.0`, kept for his chat.
    React(String),
    /// The replacement of `.0`'s card, apart from its send.
    Settled(Box<Key>),
    /// Listener `event`'s readiness, or the listing of the owner's chat (`listing`).
    Listen(String),
    /// The daily inbox card of the digest due at `.0` (ms).
    Inbox(i64),
    /// The look at review `.0`, an agent waiting on it.
    Look(u64),
    /// Goal `goal` done, with the issues put in it until then (`puts` of them).
    GoalDone { goal: u64, puts: u64 },
    /// Goal `goal` not moving since `since` (ms).
    GoalStuck { goal: u64, since: i64 },
    /// The watch not running since `.0` (ms).
    WatchDown(i64),
    /// A Moon Tractor digest by local date or an alert by its stable id.
    Moontractor(String),
    /// A key of a kind this code does not know.
    Other(String),
}

impl Key {
    /// Whether it is a listener's, not a notice's.
    pub fn listener(&self) -> bool {
        matches!(self, Key::Listen(_))
    }

    /// A notice's own key, excluding replacements.
    pub(crate) fn original(text: &str) -> Option<Key> {
        let (kind, rest) = text.split_once(':')?;
        let parted = || rest.rsplit_once('/').and_then(|(a, p)| Some((a.to_string(), p.parse::<usize>().ok()?)));
        Some(match kind {
            "ask" => {
                rest.rsplit_once('@').and_then(|(i, s)| Some(Key::Ask { issue: i.into(), since: s.parse().ok()? }))?
            }
            "moontractor" => Key::Moontractor(rest.into()),
            "human" => Key::Human(rest.parse().ok()?),
            "inbox" => Key::Inbox(rest.parse().ok()?),
            "look" => Key::Look(rest.parse().ok()?),
            "watch-down" => Key::WatchDown(rest.parse().ok()?),
            "goal-done" => rest
                .split_once('/')
                .and_then(|(g, n)| Some(Key::GoalDone { goal: g.parse().ok()?, puts: n.parse().ok()? }))?,
            "goal-stuck" => rest
                .split_once('@')
                .and_then(|(g, s)| Some(Key::GoalStuck { goal: g.parse().ok()?, since: s.parse().ok()? }))?,
            "digest" => parted().and_then(|(u, part)| Some(Key::Digest { until: u.parse().ok()?, part }))?,
            "tell" => parted().map(|(id, part)| Key::Tell { id, part })?,
            "chat" => parted().map(|(to, part)| Key::Chat { to, part })?,
            "ack" => Key::Ack(rest.into()),
            "react" => Key::React(rest.into()),
            "listen" => Key::Listen(rest.into()),
            "follow" => {
                let (answer, part) = rest.rsplit_once('/')?;
                let part = serde_json::from_value(serde_json::Value::String(part.into())).ok()?;
                Key::Follow { answer: answer.into(), part }
            }
            _ => return None,
        })
    }
}

impl From<String> for Key {
    fn from(text: String) -> Key {
        match text.strip_suffix(" settled") {
            Some(k) => Key::Settled(Box::new(Key::from(k.to_string()))),
            None => Key::original(&text).unwrap_or(Key::Other(text)),
        }
    }
}

impl From<Key> for String {
    fn from(k: Key) -> String {
        k.to_string()
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Key::Ask { issue, since } => write!(f, "ask:{issue}@{since}"),
            Key::Moontractor(name) => write!(f, "moontractor:{name}"),
            Key::Human(round) => write!(f, "human:{round}"),
            Key::Digest { until, part } => write!(f, "digest:{until}/{part}"),
            Key::Tell { id, part } => write!(f, "tell:{id}/{part:03}"),
            Key::Follow { answer, part } => write!(f, "follow:{answer}/{}", crate::named(part)),
            Key::Chat { to, part } => write!(f, "chat:{to}/{part}"),
            Key::Ack(id) => write!(f, "ack:{id}"),
            Key::React(id) => write!(f, "react:{id}"),
            Key::Settled(k) => write!(f, "{k} settled"),
            Key::Listen(event) => write!(f, "listen:{event}"),
            Key::Inbox(slot) => write!(f, "inbox:{slot}"),
            Key::Look(review) => write!(f, "look:{review}"),
            Key::GoalDone { goal, puts } => write!(f, "goal-done:{goal}/{puts}"),
            Key::GoalStuck { goal, since } => write!(f, "goal-stuck:{goal}@{since}"),
            Key::WatchDown(since) => write!(f, "watch-down:{since}"),
            Key::Other(text) => f.write_str(text),
        }
    }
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

/// A notice sent: when, the message it is (none for a tap's answer), the notice itself, and
/// what its card shows now, if it was replaced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub at: i64,
    pub message_id: String,
    pub notice: Notice,
    /// What its card shows now, if it was replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<Shown>,
}

/// A notice sent as its event keeps it: the notice itself, or, from before it was kept
/// (ADR 0025), an ask's or a digest part's alone, the rest known by its key.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub at: i64,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<Notice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ask: Option<Ask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<Shown>,
}

/// What a card was replaced to show: an ask's outcome, or the records of a digest's part overruled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shown {
    Outcome(Outcome),
    Overruled(Vec<String>),
}

/// A send, a card's replacement, or a listener, that fails and is tried again each tick:
/// since when, how many tries, and what the last one answered.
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
    sent: BTreeMap<Key, Sent>,
    /// What fails, by key.
    pub failing: BTreeMap<Key, Failing>,
    pub digest: Option<Cut>,
    /// Each of the owner's answers handled: a tap's event_id, a message's message_id.
    pub heard: std::collections::BTreeSet<String>,
    /// The newest message of the owner's handled (ms), or when the first listener became
    /// ready: the owner's chat is listed from it for what no listener heard.
    pub heard_until: Option<i64>,
    /// Each answer followed on its issue (ADR 0043), by the answer's id; its replies are sent
    /// under [`Key::Follow`].
    pub follows: BTreeMap<String, Follow>,
    /// Each notice queued, to be sent beside the ticks: sent once `sent` holds it.
    queued: BTreeMap<Key, Notice>,
    /// Each card's replacement queued, by its card's key: made once its `sent`'s `shown` holds it.
    replacing: BTreeMap<Key, Shown>,
}

/// Callers find a sent card by message id or walk cards in key order. The log
/// owns whether a notice is new and whether its card still needs replacing.
impl Notices {
    /// Whether a digest is due at `now`, its time of day last passed at `slot` (ms).
    pub fn digest_due(&self, slot: i64) -> bool {
        self.digest.is_none_or(|c| c.until < slot)
    }

    /// The parts of the last digest not sent yet.
    pub fn digest_unsent(&self) -> Vec<usize> {
        let Some(c) = self.digest else { return Vec::new() };
        (0..c.parts).filter(|&part| !self.sent.contains_key(&Key::Digest { until: c.until, part })).collect()
    }

    /// Whether the notice `key` names was queued or sent.
    pub fn knows(&self, key: &Key) -> bool {
        self.queued.contains_key(key) || self.sent.contains_key(key)
    }

    /// The notices queued and not sent yet, in their keys' order.
    pub fn unsent(&self) -> impl Iterator<Item = (&Key, &Notice)> {
        self.queued.iter().filter(|(k, n)| !self.sent.contains_key(*k) && !n.covered())
    }

    fn needs_update(&self, key: &Key, shown: &Shown) -> Option<&Sent> {
        self.sent.get(key).filter(|s| s.shown.as_ref() != Some(shown))
    }

    /// The cards' replacements queued and not made yet, in their keys' order: each card's key,
    /// the card as sent, and what it is to show.
    pub fn unshown(&self) -> impl Iterator<Item = (&Key, &Sent, &Shown)> {
        self.replacing.iter().filter_map(|(k, shown)| self.needs_update(k, shown).map(|s| (k, s, shown)))
    }

    /// The cards sent, with the keys their replacements use.
    pub fn cards(&self) -> impl Iterator<Item = (&Key, &Sent)> {
        self.sent.iter().filter(|(_, s)| s.notice.card())
    }

    /// The sent card a tap or a quoted reply names.
    pub fn card(&self, id: &str) -> Option<&Sent> {
        self.cards().find(|(_, s)| s.message_id == id).map(|(_, s)| s)
    }

    /// Whether reply `part` of the follow of answer `answer` was sent.
    pub fn followed(&self, answer: &str, part: Part) -> bool {
        self.sent.contains_key(&Key::Follow { answer: answer.into(), part })
    }

    /// How many replies the follows sent.
    pub fn follow_replies(&self) -> usize {
        self.sent.keys().filter(|k| matches!(k, Key::Follow { .. })).count()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum NoticeEvent {
    NoticeSent {
        key: Key,
        sent: Box<Record>,
    },
    NoticeFailed {
        key: Key,
        at: i64,
        said: String,
    },
    /// Its card was replaced by one showing `shown`.
    NoticeShown(Show),
    DigestCut(Cut),
    /// The owner's answer was handled.
    Heard(Hear),
    /// Listener `key` is ready, at `at`.
    Listening {
        key: Key,
        at: i64,
    },
    /// The owner's answer is followed on its issue from now (ADR 0043).
    Followed(StartFollow),
    /// A tell's part queued, as kept before any notice was (ADR 0025).
    Told {
        key: Key,
        tell: Tell,
    },
    /// A notice queued, to be sent.
    Queued {
        key: Key,
        notice: Notice,
    },
    /// A card's replacement queued, to be made.
    ReplaceQueued(Show),
}

pub struct NoticeLog;

impl Aggregate for NoticeLog {
    const NAME: &'static str = "notices";
    type State = Notices;
    type Event = NoticeEvent;

    fn evolve(s: &mut Notices, event: NoticeEvent) {
        match event {
            NoticeEvent::NoticeSent { key, sent } => {
                let Record { at, message_id, notice, ask, digest, shown } = *sent;
                let notice = notice.or(ask.map(Notice::Ask)).or(digest.map(Notice::Digest));
                let notice = notice.or_else(|| s.queued.get(&key).cloned()).unwrap_or_else(|| match &key {
                    Key::Human(round) => Notice::Human(Human { round: *round, ..Human::default() }),
                    _ => Notice::Reply(Reply::default()),
                });
                s.failing.remove(&key);
                s.sent.insert(key, Sent { at, message_id, notice, shown });
            }
            NoticeEvent::NoticeFailed { key, at, said } => {
                let f = s.failing.entry(key).or_insert(Failing { since: at, ..Failing::default() });
                (f.tries, f.said) = (f.tries + 1, said);
            }
            NoticeEvent::NoticeShown(Show { key, shown }) => {
                s.failing.remove(&Key::Settled(Box::new(key.clone())));
                if let Some(sent) = s.sent.get_mut(&key) {
                    sent.shown = Some(shown);
                }
            }
            NoticeEvent::DigestCut(cut) => s.digest = Some(cut),
            NoticeEvent::Heard(Hear { id, at }) => {
                s.heard.insert(id);
                s.heard_until = s.heard_until.max(at);
            }
            NoticeEvent::Listening { key, at } => {
                s.failing.remove(&key);
                s.heard_until.get_or_insert(at);
            }
            NoticeEvent::Followed(StartFollow { answer, follow }) => {
                // Kept once as `follow:<answer>`.
                s.follows.insert(answer.strip_prefix("follow:").unwrap_or(&answer).into(), follow);
            }
            NoticeEvent::Told { key, tell } => {
                s.queued.insert(key, Notice::Tell(tell));
            }
            NoticeEvent::Queued { key, notice } => {
                s.queued.insert(key, notice);
            }
            NoticeEvent::ReplaceQueued(Show { key, shown }) => {
                s.replacing.insert(key, shown);
            }
        }
    }

    /// "2": each notice sent keeps its notice, and what is queued is kept by key.
    fn code() -> &'static str {
        "2"
    }
}

/// The id of the host's one record of notices.
pub fn notices_id() -> Uuid {
    crate::id("notices")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Send {
    pub key: Key,
    pub message_id: String,
    pub notice: Notice,
}

command!(RecordSent, "notice.sent", NoticeLog, Send, |_p| notices_id(), |s, p, now| {
    let (message_id, notice) = (p.message_id.clone(), Some(p.notice.clone()));
    let sent = Record { at: now.0, message_id, notice, ..Record::default() };
    crate::only(!s.sent.contains_key(&p.key), NoticeEvent::NoticeSent { key: p.key.clone(), sent: Box::new(sent) })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fail {
    pub key: Key,
    pub said: String,
}

command!(RecordFailed, "notice.failed", NoticeLog, Fail, |_p| notices_id(), |s, p, now| {
    Ok(vec![NoticeEvent::NoticeFailed { key: p.key.clone(), at: now.0, said: p.said.clone() }])
});

/// A card replaced to show `shown`: the command's params and the event alike.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Show {
    pub key: Key,
    pub shown: Shown,
}

command!(RecordShown, "notice.shown", NoticeLog, Show, |_p| notices_id(), |s, p, now| {
    let changed = s.needs_update(&p.key, &p.shown).is_some();
    crate::only(changed, NoticeEvent::NoticeShown(p.clone()))
});

command!(CutDigest, "notice.digest", NoticeLog, Cut, |_p| notices_id(), |s, p, now| {
    crate::only(s.digest_due(p.until), NoticeEvent::DigestCut(*p))
});

/// The owner's answer `id`, a message's sent at `at`, to be handled once: the command's params and the event alike.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hear {
    pub id: String,
    pub at: Option<i64>,
}

command!(RecordHeard, "notice.heard", NoticeLog, Hear, |_p| notices_id(), |s, p, now| {
    crate::only(!s.heard.contains(&p.id), NoticeEvent::Heard(p.clone()))
});

// Listener `p` ([`Key::Listen`]) is ready.
command!(RecordListening, "notice.listening", NoticeLog, Key, |_p| notices_id(), |s, p, now| {
    let changed = s.failing.contains_key(p) || s.heard_until.is_none();
    crate::only(changed, NoticeEvent::Listening { key: p.clone(), at: now.0 })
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
/// or, if no option has it, that `of` has none.
fn chose(label: Option<&str>, options: &[crate::decided::Labeled], of: &str) -> Result<String, String> {
    let label = label.unwrap_or_default();
    let o = options.iter().find(|o| o.label == label).ok_or_else(|| format!("{of}没有选项 {label}"))?;
    Ok(format!("改选 {}) {}", o.label, o.text))
}

/// The owner's text, trimmed, if he wrote any.
fn written(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|t| !t.is_empty()).map(String::from)
}

/// The owner's text, or that he wrote none.
fn said(text: Option<&str>) -> Result<String, String> {
    written(text).ok_or_else(|| "没有写内容".to_string())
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
    let waits = status == Status::WaitingForHuman;
    let closed = status == Status::Closed;
    match act {
        _ if closed && act != Act::Refile => Err("这件事已经关了；要重做，点「还是要做」".into()),
        Act::Ready | Act::Choose if !waits => Err("它已经不在等你了".into()),
        Act::Ready => Ok(vec![Step::Ready]),
        Act::Close => Ok(vec![Step::Close]),
        Act::Comment => Ok(vec![Step::Comment(said(text)?)]),
        Act::CommentReady => {
            let mut steps = vec![Step::Comment(said(text)?)];
            steps.extend(waits.then_some(Step::Ready));
            Ok(steps)
        }
        Act::Choose => Ok(vec![Step::Comment(chose(label, options, "问题里")?), Step::Ready]),
        Act::Refile if !closed => Err("它还开着，不用重开".into()),
        Act::Refile => match refiled {
            Some(new) => Err(format!("已经重开过了：{new}")),
            None => Ok(vec![Step::Refile(written(text))]),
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
        Act::Overrule => Ok(vec![Step::Overrule(id, said(text)?)]),
        Act::Choose => Ok(vec![Step::Overrule(id, chose(label, options, &format!("{} ", crate::decided::name(id)))?)]),
        _ => Err(format!("这个操作不用于决定（{}）", act.name())),
    }
}

/// The owner's answer `answer` followed on its issue from now: the command's params and the
/// event alike. Kept once under `key` as `follow:<answer>`, read either way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartFollow {
    #[serde(rename = "key")]
    pub answer: String,
    pub follow: Follow,
}

command!(RecordFollow, "notice.follow", NoticeLog, StartFollow, |_p| notices_id(), |s, p, now| {
    crate::only(!s.follows.contains_key(&p.answer), NoticeEvent::Followed(p.clone()))
});

// Notices to queue, each under its key: sent by `Notices::unsent`'s reader, each once.
command!(QueueNotices, "notice.queue", NoticeLog, Vec<(Key, Notice)>, |_p| notices_id(), |s, p, now| {
    let new = p.iter().filter(|(k, _)| !s.knows(k));
    Ok(new.map(|(key, notice)| NoticeEvent::Queued { key: key.clone(), notice: notice.clone() }).collect())
});

// A card's replacement to queue: made by `Notices::unshown`'s reader, once.
command!(QueueReplace, "notice.replace", NoticeLog, Show, |_p| notices_id(), |s, p, now| {
    let due = s.needs_update(&p.key, &p.shown).is_some() && s.replacing.get(&p.key) != Some(&p.shown);
    crate::only(due, NoticeEvent::ReplaceQueued(p.clone()))
});

/// Doctor's finding of each of `failing` past its bound: a notice that has
/// not gone out, or a listener that has not been ready.
pub fn findings(failing: &BTreeMap<Key, Failing>, s: &crate::settings::Settings, now: i64, f: &mut Vec<Found>) {
    use crate::settings::Time;
    for (key, failing) in failing {
        let (min, listener) = (crate::when::minutes(now - failing.since), key.listener());
        if now - failing.since < s.ms(if listener { Time::ListenBound } else { Time::NoticeBound }) {
            continue;
        }
        let (what, fix) = match listener {
            true => (
                format!(
                    "the owner's answers on Feishu are not heard: {key} has not been ready for {min} min; lark-cli \
                     said: {}",
                    failing.said
                ),
                "do what lark-cli said (its login: `lark-cli auth status`; another consumer of the same event, which \
                 Feishu allows one of: `lark-cli event status`); each tick starts it again. Until it runs, the owner's \
                 taps fail in his client and his replies are listed from his chat once it does",
            ),
            false => (
                format!(
                    "the notice {key} to the owner has failed for {min} min, {} tries; lark-cli answered: {}",
                    failing.tries, failing.said
                ),
                "do what lark-cli's answer says (its login: `lark-cli auth status`; the owner's open_id: the setting \
                 `feishu_owner`); each tick tries it again",
            ),
        };
        f.push(Found::new(format!("notice:{key}"), what, fix));
    }
}

/// The last issue event covered by an answer. Older follows kept a count
/// in `from` instead (ADR 0025). Both forms read in events and snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Start {
    Event(factum_core::Uuid),
    Count(usize),
}

/// An answer followed (ADR 0043): the issue it acted on, from where its events stood after the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    pub issue: IssueRef,
    /// The message the replies go in the thread of: the owner's message, or the tapped card's.
    pub message_id: String,
    #[serde(alias = "from")]
    pub after: Start,
    /// When the answer was applied (ms).
    pub at: i64,
}

/// One reply of a follow, each sent at most once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// A worker started on it.
    Taken,
    /// The first comment a worker wrote on it.
    Answer,
    /// It landed, closed, or waits for the owner again: the follow ends.
    End,
    /// No worker started on it `follow_bound` after the answer.
    NotTaken,
}

/// How a followed issue ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Landed as this commit.
    Landed(String),
    /// Closed, for this reason.
    Closed(String),
    /// It waits for the owner again.
    Asks,
}

/// What became of a followed issue after the answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Course {
    /// Each worker its issue was taken for after the answer, or that held it as the answer came,
    /// oldest first. A start takes the issue before its worker is recorded started, and may fail.
    pub held: Vec<factum_core::Uuid>,
    /// The first comment a worker wrote on it after the answer.
    pub answer: Option<String>,
    pub end: Option<End>,
}

/// The replies of course `c` due, in the order they are sent, none of those `sent` already;
/// `started`, whether one of those that held it is recorded started; `late`, whether
/// `follow_bound` has passed since the answer.
pub fn follow_due(c: &Course, started: bool, sent: impl Fn(Part) -> bool, late: bool) -> Vec<Part> {
    let parts = [
        (Part::Taken, started),
        (Part::Answer, c.answer.is_some()),
        (Part::End, c.end.is_some()),
        (Part::NotTaken, late && !started && c.end.is_none()),
    ];
    parts.into_iter().filter(|(p, now)| *now && !sent(*p)).map(|(p, _)| p).collect()
}

/// A review a `lightbox review` opened and the owner has yet to submit: an agent waits on it (ADR 0055).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub review: u64,
    pub batch: u64,
    /// When its batch was added (ms).
    pub since: i64,
}

/// What is new to the owner in a lightbox project. A picture he never looked at is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct New {
    /// Pictures whose comments of his were acted on, not looked at since.
    #[serde(default)]
    pub acted: u64,
    /// Pictures aligned with him that changed visibly since he looked.
    #[serde(default)]
    pub changed: u64,
    /// Text items waiting (lightbox ADR 0013): expectations an agent wrote, to accept or ignore.
    #[serde(default)]
    pub texts: u64,
}

impl New {
    pub fn any(self) -> bool {
        self != New::default()
    }
}

/// A project of lightbox's inbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// `host/owner/repo`.
    pub project: String,
    #[serde(flatten)]
    pub new: New,
    pub awaited: Vec<Awaited>,
}

/// The daily inbox card: a line for each project with something new.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    /// When it was read (ms).
    pub at: i64,
    pub lines: Vec<Waiting>,
}

impl Inbox {
    /// The daily card at `now` of `waiting`: none with nothing new in any project.
    pub fn daily(mut waiting: Vec<Waiting>, now: i64) -> Option<Inbox> {
        waiting.retain(|w| w.new.any());
        (!waiting.is_empty()).then_some(Inbox { at: now, lines: waiting })
    }
}

/// One review an agent waits on, of `project`, sent at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub project: String,
    #[serde(flatten)]
    pub new: New,
    pub awaited: Awaited,
}

impl Look {
    /// Each review an agent waits on in `waiting`, as its card shows it.
    pub fn of(waiting: &[Waiting]) -> impl Iterator<Item = Look> + '_ {
        waiting
            .iter()
            .flat_map(|w| w.awaited.iter().map(|a| Look { project: w.project.clone(), new: w.new, awaited: a.clone() }))
    }
}

/// Moon Tractor's two owner notices. Original items stay under their key even
/// when covered; exact card references are checked once at acceptance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Briefing {
    Digest { date: String, changes: Vec<BriefingChange> },
    Alert { id: String, reason: BriefingReason, text: String, card: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefingChange {
    text: String,
    card: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BriefingReason {
    Action,
    Imminent,
    Requested,
}

impl Briefing {
    pub const INPUT_BYTES: usize = 16384;
    pub const TEXT_BYTES: usize = 4096;
    pub const ITEMS: usize = 20;
    pub const ID_BYTES: usize = 64;

    pub fn key(&self) -> String {
        match self {
            Self::Digest { date, .. } => format!("digest:{date}"),
            Self::Alert { id, .. } => format!("alert:{id}"),
        }
    }

    pub fn valid_key(name: &str) -> bool {
        match name.split_once(':') {
            Some(("digest", d)) => {
                d.len() == 10 && d.parse::<jiff::civil::Date>().is_ok_and(|date| date.to_string() == d)
            }
            Some(("alert", id)) => {
                (1..=Self::ID_BYTES).contains(&id.len())
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            }
            _ => false,
        }
    }

    fn items(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        let (items, alert) = match self {
            Self::Digest { changes, .. } => (changes.as_slice(), None),
            Self::Alert { text, card, .. } => (&[][..], Some((text.as_str(), card.as_deref()))),
        };
        items.iter().map(|c| (c.text.as_str(), c.card.as_deref())).chain(alert)
    }

    pub fn uncovered(&self) -> impl Iterator<Item = &str> {
        self.items().filter_map(|(text, card)| card.is_none().then_some(text))
    }

    fn valid(&self, log: &Notices) -> bool {
        (1..=Self::ITEMS).contains(&self.items().count())
            && self.items().map(|(text, _)| text.len()).sum::<usize>() <= Self::TEXT_BYTES
            && self.items().all(|(text, card)| {
                !text.trim().is_empty()
                    && !text.chars().any(|c| c.is_control() && c != '\n')
                    && card.is_none_or(|name| {
                        Key::original(name).is_some_and(|key| {
                            matches!(key, Key::Ask { .. } | Key::GoalDone { .. } | Key::GoalStuck { .. })
                                && key.to_string() == name
                                && log.knows(&key)
                        })
                    })
            })
    }
}

impl Notices {
    pub fn receipt(&self, name: &str) -> &'static str {
        let key = Key::Moontractor(name.to_string());
        if self.sent.contains_key(&key) {
            return "delivered";
        }
        match self.queued.get(&key) {
            Some(n) if n.covered() => "covered",
            Some(_) => "queued",
            None => "unknown",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SubmitBriefing {
    pub briefing: Briefing,
    pub offset: i64,
}

command!(QueueBriefing, "notice.moontractor", NoticeLog, SubmitBriefing, |_p| notices_id(), |s, p, now| {
    let b = &p.briefing;
    let name = b.key();
    let key = Key::Moontractor(name.clone());
    if let Some(Notice::Moontractor(first)) = s.queued.get(&key) {
        if first != b {
            return no(
                "moontractor_conflict",
                "key already used with different content; retry the original submission",
            );
        }
        return Ok(vec![]);
    }
    if let Briefing::Digest { date, .. } = b
        && date != &when::local(now.0, p.offset)[..10]
    {
        return no("bad_briefing", "a new digest needs today's local date as YYYY-MM-DD");
    }
    if !Briefing::valid_key(&name) || !b.valid(s) {
        return no(
            "bad_briefing",
            "check the id, changes, plain text and existing card keys in moontractor submit --help",
        );
    }
    Ok(vec![NoticeEvent::Queued { key, notice: Notice::Moontractor(b.clone()) }])
});
