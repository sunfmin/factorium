//! The pushes of a checkout's line that origin refused, in a row: how often the next is tried,
//! and when they are doctor's finding (docs/adr/0087-a-push-refused-for-good-is-a-finding-and-tried-less-often.md).

use serde::{Deserialize, Serialize};

use crate::watch::Found;
use crate::when::utc;

/// What of a line pushes a branch. A cut's tag is not here: refused, it fails the cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pusher {
    /// The landing stack's, of proving.
    Landing,
    /// A promotion's, of the base, and of proving where it merged a base moved outside.
    Promotion,
}

/// What GitHub says of a push to an archived repo: no later push goes through by itself.
const ARCHIVED: &str = "repository was archived";

/// How long after the last refusal the next push is tried at most, ms.
const WAIT_MAX: i64 = 15 * 60_000;

/// The refusals in a row of one pusher, whatever each said: git names other commits each time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusals {
    /// When the first was, ms.
    pub since: i64,
    /// When the last was, ms.
    pub last: i64,
    pub times: usize,
    /// git's words of the last.
    pub said: String,
}

impl Refusals {
    /// Those `before`, if any, and one more `at`, of which git `said`.
    pub fn and(before: Option<Refusals>, at: i64, said: String) -> Refusals {
        let (since, times) = before.map_or((at, 0), |b| (b.since, b.times));
        Refusals { since, last: at, times: times + 1, said }
    }

    fn archived(&self) -> bool {
        self.said.contains(ARCHIVED)
    }

    /// When the next push is tried, ms: at once after the first, which a tip that moved meanwhile
    /// or a lost answer explains; then longer after each; after an archived repo's, the longest.
    pub fn retry_at(&self) -> i64 {
        let wait = [0, 1, 2, 5].get(self.times - 1).filter(|_| !self.archived()).map_or(WAIT_MAX, |m| m * 60_000);
        self.last + wait
    }

    /// Whether they are a finding at `now`: an archived repo's at once, others tried again and
    /// refused for longer than `bound`, ms.
    pub fn lasts(&self, now: i64, bound: i64) -> bool {
        self.archived() || (self.times > 1 && now - self.since > bound)
    }

    /// What they came to, in words.
    pub fn said(&self) -> String {
        let times = if self.times == 1 { "once".into() } else { format!("{} times in a row", self.times) };
        format!("refused {times} since {}, tried again at {}: {}", utc(self.since), utc(self.retry_at()), self.said)
    }

    /// The finding of `checkout`'s refused pushes of `pusher`.
    pub fn found(&self, checkout: &str, pusher: Pusher) -> Found {
        let name = match pusher {
            Pusher::Landing => "landing",
            Pusher::Promotion => "promotion",
        };
        Found::new(
            format!("push:{checkout}:{name}"),
            format!("{checkout}: its {name}'s push is {}", self.said()),
            format!(
                "read git's words. An archived repo, lost rights or a protected branch is mended at origin; a repo \
                 archived for good is taken off the list (`factorium checkout remove {checkout}`). It is tried on, at \
                 most {} min apart, and this clears once a push goes through",
                WAIT_MAX / 60_000
            ),
        )
    }
}
