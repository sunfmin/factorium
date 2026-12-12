//! The follow of an owner's answer on Feishu (ADR 0043): the issue his
//! answer acted on, followed from the answer on, and the replies in the
//! thread of what he answered that say how the agent answered him — who took
//! it, its first comment, and how it ended — each sent once. What is replied
//! and how it is shown is the effect crate's; which replies are due is here.

use factum_core::Uuid;
use serde::{Deserialize, Serialize};

/// The last issue event covered by an answer. Older follows kept a count
/// in `from` instead (ADR 0025). Both forms read in events and snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Start {
    Event(Uuid),
    Count(usize),
}

/// An answer followed: the issue it acted on, from where its events stood after the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    pub issue: crate::issue::IssueRef,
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
    /// The worker that started on it after the answer, or held it as the answer came.
    pub taken: Option<Uuid>,
    /// The first comment a worker wrote on it after the answer.
    pub answer: Option<String>,
    pub end: Option<End>,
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
