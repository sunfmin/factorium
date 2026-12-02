//! The follow of an owner's answer on Feishu (ADR 0043): the issue his
//! answer acted on, followed from the answer on, and the replies in the
//! thread of what he answered that say how the agent answered him — who took
//! it, its first comment, and how it ended — each sent once. What is replied
//! and how it is shown is the effect crate's; which replies are due is here.

use factum_core::Uuid;
use serde::{Deserialize, Serialize};

use crate::issue::{IssueEvent, LANDED_AS};

/// An answer followed: the issue it acted on, from where its events stood after the answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    /// checkout#number.
    pub issue: String,
    /// The message the replies go in the thread of: the owner's message, or the tapped card's.
    pub message_id: String,
    /// How many events the issue had once the answer was applied: what came after is followed.
    pub from: usize,
    /// When the answer was applied (ms).
    pub at: i64,
}

/// One reply of a follow, each sent at most once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Taken => "taken",
            Part::Answer => "answer",
            Part::End => "end",
            Part::NotTaken => "not_taken",
        }
    }
}

/// What a follow's key opens with, beside the notices' keys.
const FOLLOW: &str = "follow:";

/// The key the follow of answer `answer` (a tap's event_id, a message's message_id) is kept under.
pub fn key(answer: &str) -> String {
    format!("{FOLLOW}{answer}")
}

/// The key reply `part` of follow `follow` ([`key`]) is sent once under, beside the notices'.
pub fn part_key(follow: &str, part: Part) -> String {
    format!("{follow}/{}", part.name())
}

/// Whether notice key `key` is a follow's reply's, not a card's.
pub fn is_follow(key: &str) -> bool {
    key.starts_with(FOLLOW)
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
    /// The worker that started on it after the answer, or held it as the answer came.
    pub taken: Option<Uuid>,
    /// The first comment a worker wrote on it after the answer.
    pub answer: Option<String>,
    pub end: Option<End>,
}

/// The course of an issue whose events are `history`, the answer applied once `from` of them were.
pub fn course(history: &[IssueEvent], from: usize) -> Course {
    let mut held = None;
    for e in history.iter().take(from) {
        match e {
            IssueEvent::IssueTaken { worker } => held = Some(*worker),
            IssueEvent::IssueReleased | IssueEvent::IssueClosed { .. } => held = None,
            _ => {}
        }
    }
    let mut c = Course { taken: held, ..Course::default() };
    for e in history.iter().skip(from) {
        match e {
            IssueEvent::IssueTaken { worker } => {
                c.taken.get_or_insert(*worker);
            }
            IssueEvent::IssueCommented { text, by: crate::issue::Author::Worker(_), .. } => {
                c.answer.get_or_insert_with(|| text.clone());
            }
            IssueEvent::IssueClosed { reason, .. } => {
                c.end = Some(match reason.strip_prefix(LANDED_AS) {
                    Some(commit) => End::Landed(commit.into()),
                    None => End::Closed(reason.clone()),
                });
                break;
            }
            IssueEvent::IssueWaitingForHuman { .. } => {
                c.end = Some(End::Asks);
                break;
            }
            _ => {}
        }
    }
    c
}

/// The replies of course `c` due, in the order they are sent, none of those `sent` already;
/// `late`, whether `follow_bound` has passed since the answer.
pub fn due(c: &Course, sent: impl Fn(Part) -> bool, late: bool) -> Vec<Part> {
    let parts = [
        (Part::Taken, c.taken.is_some()),
        (Part::Answer, c.answer.is_some()),
        (Part::End, c.end.is_some()),
        (Part::NotTaken, late && c.taken.is_none() && c.end.is_none()),
    ];
    parts.into_iter().filter(|(p, now)| *now && !sent(*p)).map(|(p, _)| p).collect()
}
