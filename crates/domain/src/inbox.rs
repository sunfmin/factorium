//! The owner's inbox on lightbox (ADR 0055): each project with pictures or text items
//! waiting for his verdict, as host's `Lightbox` reads it from `lightbox inbox`, and what of it the notices show him: a daily
//! card, a project quiet past `inbox_quiet` only on Monday's, and each review an agent waits
//! on at once.

use serde::{Deserialize, Serialize};

/// A review a `lightbox review` opened and the owner has yet to submit: an agent waits on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub review: u64,
    pub batch: u64,
    /// When its batch was added (ms).
    pub since: i64,
}

/// A project with pictures or text items waiting for the owner's verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// `host/owner/repo`.
    pub project: String,
    /// How many pictures wait: new, changed and unjudged.
    pub pictures: u64,
    /// How many cards lightbox's inbox page deals them into (lightbox 0.1.47): one per flow, or
    /// per screen in no flow. None from an older lightbox, or in a notice queued before.
    #[serde(default)]
    pub cards: Option<u64>,
    /// How many text items wait (lightbox ADR 0013): expectations an agent wrote, to accept or ignore.
    /// None in a notice queued before they were counted.
    #[serde(default)]
    pub texts: u64,
    /// When the one waiting longest began to (ms); none while none waits.
    pub since: Option<i64>,
    pub awaited: Vec<Awaited>,
}

impl Waiting {
    /// How much there is to look at, as the owner is told it.
    pub fn to_look(&self) -> ToLook {
        ToLook::of(self.pictures, self.cards)
    }

    /// Whether anything is told of it: something to look at, text items, or a review awaited.
    pub fn told(&self) -> bool {
        self.to_look().count() > 0 || self.texts > 0 || !self.awaited.is_empty()
    }

    /// Whether it is quiet at `now`: no agent waits on it, and its pictures have waited past `quiet` (ms).
    pub fn quiet(&self, now: i64, quiet: i64) -> bool {
        self.awaited.is_empty() && self.since.is_some_and(|s| now - s > quiet)
    }
}

/// How much pictures there is to look at, as the owner is told it (ADR 0055): lightbox's
/// cards, a flow or a screen each, which say it better than the pictures in them; the
/// pictures only from a lightbox that deals no cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToLook {
    Cards(u64),
    Pictures(u64),
}

impl ToLook {
    /// Of `pictures` waiting dealt into `cards`, none from an older lightbox.
    pub fn of(pictures: u64, cards: Option<u64>) -> Self {
        cards.map_or(ToLook::Pictures(pictures), ToLook::Cards)
    }

    pub fn count(self) -> u64 {
        match self {
            ToLook::Cards(n) | ToLook::Pictures(n) => n,
        }
    }
}

/// The daily inbox card: a line for each project not quiet, and on Monday's one for each quiet one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    /// When it was read (ms).
    pub at: i64,
    pub lines: Vec<Waiting>,
    pub quiet: Vec<Waiting>,
}

/// One review an agent waits on, of `project`, sent at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub project: String,
    pub pictures: u64,
    #[serde(default)]
    pub cards: Option<u64>,
    #[serde(default)]
    pub texts: u64,
    pub awaited: Awaited,
}

impl Look {
    /// How much there is to look at in its project, as the owner is told it.
    pub fn to_look(&self) -> ToLook {
        ToLook::of(self.pictures, self.cards)
    }
}

/// The daily card at `now` of `waiting`, a project quiet past `quiet` (ms) on it only
/// `weekly`, one with nothing told of it not at all; none when it would show nothing.
pub fn daily(waiting: Vec<Waiting>, now: i64, quiet: i64, weekly: bool) -> Option<Inbox> {
    let waiting = waiting.into_iter().filter(Waiting::told);
    let (quiet, lines): (Vec<_>, Vec<_>) = waiting.partition(|w| w.quiet(now, quiet));
    let quiet = if weekly { quiet } else { Vec::new() };
    (!lines.is_empty() || !quiet.is_empty()).then_some(Inbox { at: now, lines, quiet })
}

/// Each review an agent waits on in `waiting`, as its card shows it.
pub fn looks(waiting: &[Waiting]) -> impl Iterator<Item = Look> + '_ {
    waiting.iter().flat_map(|w| {
        w.awaited.iter().map(|a| Look {
            project: w.project.clone(),
            pictures: w.pictures,
            cards: w.cards,
            texts: w.texts,
            awaited: a.clone(),
        })
    })
}
