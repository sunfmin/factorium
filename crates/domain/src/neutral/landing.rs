//! A proving line: what landed on the proving branch, what was promoted to
//! the base branch, and the versions cut from it; and what is due on it now,
//! and why not ([`Line::due`]). The caller does the git and gate work, and
//! records what it did as [`LineEvent`]s.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Landing {
    pub number: u64,
    pub commit: String,
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// Landed, oldest first, and not yet promoted.
    pub unpromoted: Vec<Landing>,
    /// Promoted, and not yet in a cut.
    pub uncut: Vec<Landing>,
    pub promoted: Option<String>,
    /// How the last promotion gated its tip, as its caller said it (none in
    /// promotions recorded before it was kept).
    pub gated: Option<String>,
    /// The last promotion was asked for by hand: its cut is left to one by hand until the cut
    /// bound less the lead, so the daemon starts none in the gap between the two.
    #[serde(default)]
    pub promoted_by_hand: bool,
    /// The proving tip whose slow gate went red, while it is the tip.
    pub red: Option<(String, String)>,
    pub version: Option<String>,
    /// The cut that failed, until a cut succeeds or a newer commit is promoted.
    pub cut_failed: Option<CutFailure>,
    /// Landings held, and why.
    pub held: Option<String>,
    /// When it last moved: a landing, a promotion or a cut, ms.
    pub moved: Option<i64>,
    /// The last work asked for that a promotion waits for first, before its slow gate.
    pub awaited: Option<Awaited>,
}

/// Work a promotion waits for first: its number, and when it was asked for (ms),
/// from which its wait is bounded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub number: u64,
    pub at: i64,
}

/// A cut that failed: its version, why, and the base commit it was taken
/// from (none in cuts recorded before factorium#251); when, whether trying
/// it again may hold, and the why of the try it was the retry of
/// (none and no in cuts recorded before it was kept).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CutFailure {
    pub version: String,
    pub why: String,
    pub commit: Option<String>,
    #[serde(default)]
    pub at: Option<i64>,
    /// It failed in a step, before its tag: the same cut may hold a while later.
    #[serde(default)]
    pub retry: bool,
    /// The first try's why, when this failure is its retry's.
    #[serde(default)]
    pub earlier: Option<String>,
}

impl CutFailure {
    /// When it tries once more: `wait` after it failed, if it may hold then,
    /// it is no retry already, and `wait` is not 0. Then, a finding only if that fails too.
    pub fn retry_at(&self, wait: i64) -> Option<i64> {
        let at = self.at.filter(|_| self.retry && self.earlier.is_none() && wait > 0)?;
        Some(at + wait)
    }
}

/// What happened on a line. A cut's `at` is none in cuts recorded before
/// factorium#222, a failed cut's `commit` (the base it was cut from) in those
/// before factorium#251, a promotion's `gated` and `by_hand` in those before each was kept; a
/// cut's `base` (the base commit it was cut from) in those before it was
/// kept, and in one read back.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum LineEvent {
    Landed {
        number: u64,
        commit: String,
        at: i64,
    },
    PromotionRed {
        tip: String,
        why: String,
    },
    Promoted {
        tip: String,
        at: i64,
        gated: Option<String>,
        by_hand: Option<bool>,
    },
    CutMade {
        version: String,
        commit: String,
        at: Option<i64>,
        base: Option<String>,
        /// The why of the failed try it was the retry of.
        #[serde(default)]
        retried: Option<String>,
    },
    CutFailed {
        version: String,
        why: String,
        commit: Option<String>,
        #[serde(default)]
        at: Option<i64>,
        #[serde(default)]
        retry: bool,
    },
    LandingsHeld {
        why: String,
    },
    LandingsReleased,
    Awaited {
        number: u64,
        at: i64,
    },
}

impl Line {
    /// The line once `event` happened.
    pub fn apply(&mut self, event: LineEvent) {
        let s = self;
        match event {
            LineEvent::Landed { number, commit, at } => {
                s.unpromoted.push(Landing { number, commit, at });
                s.moved = Some(at);
            }
            LineEvent::PromotionRed { tip, why } => s.red = Some((tip, why)),
            LineEvent::Promoted { tip, at, gated, by_hand } => {
                // Everything landed up to the tip is promoted with it.
                let n = s.unpromoted.iter().position(|l| l.commit == tip).map_or(s.unpromoted.len(), |i| i + 1);
                s.uncut.extend(s.unpromoted.drain(..n));
                // A newer commit on the base may hold the fix: its cut is owed again (factorium#251).
                if s.cut_failed.as_ref().is_some_and(|f| f.commit.as_ref() != Some(&tip)) {
                    s.cut_failed = None;
                }
                (s.promoted, s.red, s.moved, s.gated) = (Some(tip), None, Some(at), gated);
                s.promoted_by_hand = by_hand == Some(true);
            }
            LineEvent::CutMade { version, at, base, .. } => {
                // The promotions up to the base it was cut from are cut; one made while it ran
                // is owed a cut of its own (models/Line.tla, PromotedCut).
                let n = base.and_then(|b| s.uncut.iter().position(|l| l.commit == b));
                s.uncut.drain(..n.map_or(s.uncut.len(), |i| i + 1));
                s.moved = s.moved.max(at);
                (s.version, s.cut_failed) = (Some(version), None);
            }
            LineEvent::CutFailed { version, why, commit, at, retry } => {
                let earlier = commit.as_deref().and_then(|c| s.retrying(c)).map(|f| f.why.clone());
                s.cut_failed = Some(CutFailure { version, why, commit, at, retry, earlier });
            }
            LineEvent::LandingsHeld { why } => s.held = Some(why),
            LineEvent::LandingsReleased => s.held = None,
            LineEvent::Awaited { number, at } => s.awaited = Some(Awaited { number, at }),
        }
    }
}

/// One of the line's three moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Land,
    Promote,
    Cut,
}

/// What is due: the move, for landings those that ask, in the order they
/// stack, and for a promotion the proving tip it was judged on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Due {
    Land(Vec<Uuid>),
    Promote(String),
    Cut,
}

/// Why a move is not due now. The caller says it in its own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDue {
    /// Landings are held, and why.
    Held(String),
    /// Nothing asks to land.
    NoAsk,
    NothingToPromote,
    /// Not idle, and the oldest landing waits within the promotion bound less the lead.
    Busy,
    /// The slow gate is red on this proving tip, and why.
    Red {
        tip: String,
        why: String,
    },
    NothingToCut,
    /// Cutting this version failed, and why; a cut by hand, or the next
    /// promotion of a newer commit, tries again.
    CutFailed {
        version: String,
        why: String,
    },
    /// Cutting this version failed in a step, and why; it tries once more at `at`, ms.
    CutRetries {
        version: String,
        why: String,
        at: i64,
    },
    /// Not idle or not all promoted, and the oldest promotion waits within
    /// the cut bound less the lead.
    Unsettled,
}

/// What the caller sees of the line's repo now, for the line to judge.
pub struct Look {
    pub now: i64,
    /// Nothing works on the repo or lands on it.
    pub idle: bool,
    /// Those asking to land, in the order they stack: the urgent first, then
    /// each as it asked.
    pub asks: Vec<Uuid>,
    pub bounds: Bounds,
    /// Asked for by hand: the bounds and a red tip or failed cut do not hold it.
    pub by_hand: bool,
}

/// How long what the line owes waits at most, ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    /// The oldest unpromoted landing.
    pub promotion: i64,
    /// The oldest uncut promotion.
    pub cut: i64,
    /// How long before its bound a move owed falls due however busy the
    /// repo is: the longest a running heavy command may hold the slot its
    /// gate or cut waits for, so it runs within the bound.
    pub lead: i64,
    /// How long after a cut failed in a step it tries once more; 0: never.
    pub cut_retry: i64,
}

/// What the line owes, a promotion or a cut: since when, its bound, and
/// when it falls due. A move owed is due once it has waited its bound less
/// the lead, and overdue past its bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owed {
    pub since: i64,
    /// The bound, ms.
    pub bound: i64,
    /// When it falls due however busy the repo is: the bound less the lead,
    /// never before `since`.
    pub due_at: i64,
    pub now: i64,
}

impl Owed {
    /// It has waited its bound less the lead: due however busy the repo is.
    pub fn due(&self) -> bool {
        self.now >= self.due_at
    }

    /// It has waited past its bound.
    pub fn overdue(&self) -> bool {
        self.now - self.since > self.bound
    }
}

impl Line {
    /// The failed cut a cut from the base `commit` tries again, if it does: whatever its
    /// version, so a step that pushed its own tag earns no second retry.
    pub fn retrying(&self, commit: &str) -> Option<&CutFailure> {
        self.cut_failed.as_ref().filter(|f| f.commit.as_deref() == Some(commit))
    }

    /// Whether the landing numbered `number` is in no cut yet.
    pub fn awaits_cut(&self, number: u64) -> bool {
        self.unpromoted.iter().chain(&self.uncut).any(|l| l.number == number)
    }

    /// What the line owes of `mv` at `now`: a promotion of its oldest
    /// unpromoted landing, a cut of its oldest uncut promotion. A landing
    /// is asked for, not owed.
    pub fn owed(&self, mv: Move, now: i64, bounds: &Bounds) -> Option<Owed> {
        let (since, bound) = match mv {
            Move::Land => return None,
            Move::Promote => (self.unpromoted.first()?.at, bounds.promotion),
            Move::Cut => (self.uncut.first()?.at, bounds.cut),
        };
        let due_at = since + (bound - bounds.lead).max(0);
        Some(Owed { since, bound, due_at, now })
    }

    /// Whether `mv` is due now, or why not, in one call. `tip` reads the
    /// proving tip: it is called only for a promotion due on everything
    /// else, which is then judged on that tip, and its error is passed up
    /// as it is.
    pub fn due<E>(
        &self,
        mv: Move,
        look: &Look,
        tip: impl FnOnce() -> Result<String, E>,
    ) -> Result<Result<Due, NotDue>, E> {
        match mv {
            Move::Land => Ok(self.landing(look)),
            Move::Promote => match self.promotable(look) {
                Ok(()) => Ok(self.on_tip(look, tip()?)),
                Err(why) => Ok(Err(why)),
            },
            Move::Cut => Ok(self.cut(look)),
        }
    }

    fn landing(&self, look: &Look) -> Result<Due, NotDue> {
        if let Some(why) = &self.held {
            return Err(NotDue::Held(why.clone()));
        }
        // Every one that asks, each stacked on the one before (docs/adr/0019-stacked-landing-gates.md).
        if look.asks.is_empty() {
            return Err(NotDue::NoAsk);
        }
        Ok(Due::Land(look.asks.clone()))
    }

    /// Whether a promotion is due on everything but the proving tip.
    fn promotable(&self, look: &Look) -> Result<(), NotDue> {
        let Some(owed) = self.owed(Move::Promote, look.now, &look.bounds) else {
            return Err(NotDue::NothingToPromote);
        };
        if !(look.by_hand || look.idle || owed.due()) {
            return Err(NotDue::Busy);
        }
        Ok(())
    }

    /// A promotion onto `tip`: not while it is the tip the slow gate found red.
    fn on_tip(&self, look: &Look, tip: String) -> Result<Due, NotDue> {
        match &self.red {
            Some((red, why)) if *red == tip && !look.by_hand => Err(NotDue::Red { tip, why: why.clone() }),
            _ => Ok(Due::Promote(tip)),
        }
    }

    fn cut(&self, look: &Look) -> Result<Due, NotDue> {
        let Some(owed) = self.owed(Move::Cut, look.now, &look.bounds) else {
            return Err(NotDue::NothingToCut);
        };
        if let Some(f) = self.cut_failed.as_ref().filter(|_| !look.by_hand) {
            let (version, why) = (f.version.clone(), f.why.clone());
            return match f.retry_at(look.bounds.cut_retry) {
                // Its retry was due when it failed: due once its wait passed, however busy.
                Some(at) if look.now >= at => Ok(Due::Cut),
                Some(at) => Err(NotDue::CutRetries { version, why, at }),
                None => Err(NotDue::CutFailed { version, why }),
            };
        }
        let settled = look.idle && self.unpromoted.is_empty() && !self.promoted_by_hand;
        if !(look.by_hand || settled || owed.due()) {
            return Err(NotDue::Unsettled);
        }
        Ok(Due::Cut)
    }
}
