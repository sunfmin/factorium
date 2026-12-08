//! The owner's inbox on lightbox (ADR 0055): what is new to him in each project, as host's
//! `Lightbox` reads it from `lightbox inbox`, and what of it the notices show him: a daily card
//! of what is new, and each review an agent waits on at once.

use serde::{Deserialize, Serialize};

/// A review a `lightbox review` opened and the owner has yet to submit: an agent waits on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub review: u64,
    pub batch: u64,
    /// When its batch was added (ms).
    pub since: i64,
}

/// What is new to the owner in a project. A picture he never looked at is not. A count is 0
/// in a notice queued before it was counted.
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

/// One review an agent waits on, of `project`, sent at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub project: String,
    #[serde(flatten)]
    pub new: New,
    pub awaited: Awaited,
}

/// The daily card at `now` of `waiting`: none with nothing new in any project.
pub fn daily(mut waiting: Vec<Waiting>, now: i64) -> Option<Inbox> {
    waiting.retain(|w| w.new.any());
    (!waiting.is_empty()).then_some(Inbox { at: now, lines: waiting })
}

/// Each review an agent waits on in `waiting`, as its card shows it.
pub fn looks(waiting: &[Waiting]) -> impl Iterator<Item = Look> + '_ {
    waiting
        .iter()
        .flat_map(|w| w.awaited.iter().map(|a| Look { project: w.project.clone(), new: w.new, awaited: a.clone() }))
}
