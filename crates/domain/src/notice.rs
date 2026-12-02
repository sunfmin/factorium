//! A notice: what factorium sends the owner, wherever he is — an issue that
//! waits for him (an ask), the owner's part of a watch report (a human
//! item), or a part of the daily digest of Decided records — and the record
//! of each one sent, so that none is sent twice (ADR 0040). How a notice is
//! shown and sent is the effect crate's `feishu` module's alone.

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::command;
use crate::decided::{Labeled, labeled};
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
    /// The labeled options its question lists, if two or more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Labeled>,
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
    pub chose: Option<String>,
    pub undo: Option<String>,
    /// The labeled options its `Options:` line lists, if two or more, and
    /// the label its `Chose:` names, if one of them.
    pub options: Vec<Labeled>,
    pub chosen: Option<String>,
}

impl Entry {
    /// Record `r`, numbered `id`, of issue `issue` of `checkout`, as the digest lists it.
    pub fn of(r: &crate::decided::Record, id: u64, checkout: &str, issue: &str) -> Entry {
        let options = r.options.as_deref().map(labeled).unwrap_or_default();
        let chosen = r.chose.as_deref().and_then(|c| crate::decided::chosen(c, &options));
        let (chose, undo) = (r.chose.clone(), r.undo.clone());
        let (id, checkout, issue, what) = (crate::decided::name(id), checkout.into(), issue.into(), r.what.clone());
        Entry { id, checkout, issue, what, chose, undo, options, chosen }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Ask(Ask),
    Human(Human),
    Digest(Digest),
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
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<Outcome>,
    /// For a digest's part, what it holds, and the records its card shows overruled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overruled: Vec<String>,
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
    /// An ask's card was replaced by one showing `outcome`.
    NoticeSettled {
        key: String,
        outcome: Outcome,
    },
    /// A digest card was replaced by one showing `overruled` overruled.
    DigestMarked {
        key: String,
        overruled: Vec<String>,
    },
    DigestCut(Cut),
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
            NoticeEvent::NoticeSettled { key, outcome } => {
                s.failing.remove(&settle_key(&key));
                if let Some(sent) = s.sent.get_mut(&key) {
                    sent.shown = Some(outcome);
                }
            }
            NoticeEvent::DigestMarked { key, overruled } => {
                s.failing.remove(&settle_key(&key));
                if let Some(sent) = s.sent.get_mut(&key) {
                    sent.overruled = overruled;
                }
            }
            NoticeEvent::DigestCut(cut) => s.digest = Some(cut),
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
    let sent = Sent { at: now.0, message_id, ask, shown: None, digest, overruled: Vec::new() };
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
pub struct Settle {
    pub key: String,
    pub outcome: Outcome,
}

command!(RecordSettled, "notice.settled", NoticeLog, Settle, |_p| notices_id(), |s, p, now| {
    let changed = s.sent.get(&p.key).is_some_and(|sent| sent.shown.as_ref() != Some(&p.outcome));
    crate::only(changed, NoticeEvent::NoticeSettled { key: p.key.clone(), outcome: p.outcome.clone() })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mark {
    pub key: String,
    pub overruled: Vec<String>,
}

command!(RecordOverruled, "notice.overruled", NoticeLog, Mark, |_p| notices_id(), |s, p, now| {
    let changed = s.sent.get(&p.key).is_some_and(|sent| sent.overruled != p.overruled);
    crate::only(changed, NoticeEvent::DigestMarked { key: p.key.clone(), overruled: p.overruled.clone() })
});

command!(CutDigest, "notice.digest", NoticeLog, Cut, |_p| notices_id(), |s, p, now| {
    crate::only(s.digest.is_none_or(|c| c.until < p.until), NoticeEvent::DigestCut(*p))
});
