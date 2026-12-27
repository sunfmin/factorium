//! A checkout's proving line: what landed on the proving branch, what was
//! promoted to the base branch, and the versions cut from it.
//!
//! The line decides what is due on its checkout now, and why not
//! ([`Line::due`]); its commands record what the app did and refuse what
//! the line does not hold. The app does the git and gate work it is told,
//! and records what it did as [`LineEvent`]s.

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::daemon::HeldSwap;
use crate::declared::Kind;
use crate::heavy::queue::Held;
use crate::heavy::{Entry, LineJob, Queue};
use crate::issue::IssueRef;
use crate::push::{Pusher, Refusals};
use crate::settings::{Settings, Time};
use crate::watch::Found;
use crate::when::minutes;
use crate::worker::Status;
use crate::{command, line_id, no};

/// A landing, or an outside tip promoted with nothing landed (number [`OUTSIDE`]).
/// Either is owed a cut once promoted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Landing {
    pub number: u64,
    pub commit: String,
    pub at: i64,
}

/// How many consecutive ended runs of a gate on the same commit before the
/// line stops asking for it again and reports it as a finding.
pub const GATE_ENDED_MAX: usize = 3;

/// Consecutive runs of a gate on `tip` that ended without a verdict (never red
/// of its tree): what was known of each end, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateEnded {
    pub tip: String,
    pub ends: Vec<String>,
}

impl GateEnded {
    /// Records one ended run on `tip`, resetting the count when the tip moves.
    pub fn record(&mut self, tip: String, why: String) {
        if self.tip != tip {
            (self.tip, self.ends) = (tip, Vec::new());
        }
        self.ends.push(why);
    }

    /// What is known of the ended runs, collapsed when every one ended the same way.
    pub fn summary(&self) -> String {
        match self.ends.first() {
            Some(first) if self.ends.iter().all(|e| e == first) => first.clone(),
            _ => self.ends.join("; "),
        }
    }
}

/// The number of no issue: an uncut [`Landing`] from an outside move.
pub const OUTSIDE: u64 = 0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// Landed, oldest first, and not yet promoted.
    pub unpromoted: Vec<Landing>,
    /// Promoted, and not yet in a cut.
    pub uncut: Vec<Landing>,
    pub promoted: Option<String>,
    /// How the last promotion gated its tip, as the app said it (none in
    /// promotions recorded before it was kept).
    pub gated: Option<String>,
    /// The last promotion was asked for by hand: its cut is left to one by hand until the cut
    /// bound less the lead, so the daemon starts none in the gap between the two.
    #[serde(default)]
    pub promoted_by_hand: bool,
    /// The proving tip whose slow gate went red, while it is the tip.
    pub red: Option<(String, String)>,
    /// Consecutive promotion gate runs on a proving tip that ended without a
    /// verdict (never red of its tree), until a gate finishes or the tip moves.
    #[serde(default)]
    pub gate_ended: Option<GateEnded>,
    /// The last cut made.
    pub cut: Option<Made>,
    /// The cut that failed, until a cut succeeds or a newer commit is promoted.
    pub cut_failed: Option<CutFailure>,
    /// The cuts in a row whose release host had no room, the last of them `cut_failed` until a
    /// newer commit is promoted; none once one ends any other way.
    #[serde(default)]
    pub no_room: Option<NoRoom>,
    /// The version left to the host that tagged it, until a cut is made or fails here, or a
    /// promotion moves the base.
    #[serde(default)]
    pub left: Option<Left>,
    /// Landings held, and why.
    pub held: Option<String>,
    /// Its cuts held for an issue that waits for a person, until that issue is readied or closed
    /// (the tick releases them then) or the hold is released.
    #[serde(default)]
    pub cuts_held: Option<CutsHeld>,
    /// When it last moved: a landing, a promotion or a cut, ms.
    pub moved: Option<i64>,
    /// The last work asked for that a promotion waits for first, before its slow gate.
    pub awaited: Option<Awaited>,
    /// The range promoted without its mutants because slimfit's listing of it failed, until a
    /// later listing succeeds, its mutants issue is filed by hand or the checkout's slimfit.toml
    /// holds no record at the base.
    #[serde(default)]
    pub unlisted: Option<Unlisted>,
    /// An outside tip or merge recorded before pushing, until a promotion is recorded.
    /// A lost answer may leave the refs level with a cut still owed (models/Line.tla, OutsideCut).
    #[serde(default)]
    pub merging: Option<String>,
    /// When the last promotion was made, ms: the next could not start before.
    #[serde(default)]
    pub promoted_at: Option<i64>,
    /// Since when the cut owed could start, ms: the promotion that owed it, or owed it again after
    /// a cut failed or was left; or the end of the cut made before it, if later.
    #[serde(default)]
    pub cut_free: Option<i64>,
    /// The pushes origin refused in a row, by what pushed, until one of it goes through.
    #[serde(default)]
    pub refused: BTreeMap<Pusher, Refusals>,
}

/// A checkout's cuts held for an issue only a person can move (a certificate, a licence the
/// host lacks): the issue, why its cuts wait for it, and since when (ms).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutsHeld {
    pub on: IssueRef,
    pub why: String,
    pub since: i64,
}

impl CutsHeld {
    /// What it holds, in words.
    pub fn said(&self) -> String {
        format!("its cuts are held for {}, which waits for a person: {}", self.on, self.why)
    }
}

/// Why what a checkout landed gets in no cut as things are ([`Line::no_cut`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoCut {
    /// Its cuts are held for an issue that waits for a person, who alone can clear it.
    Held(CutsHeld),
    /// Anything else, in words.
    Stopped(String),
}

/// A cut made: its version, and the commit it tagged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub version: String,
    pub commit: String,
}

/// Work a promotion waits for first: its number, and when it was asked for (ms),
/// from which its wait is bounded; the range whose mutants it owes, `(from, tip)` (none
/// in one kept before it was).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub number: u64,
    pub at: i64,
    #[serde(default)]
    pub range: Option<(String, String)>,
}

/// A range a promotion went on past because slimfit's listing of its mutants failed: from the
/// base of the first such promotion to the tip of the last, what slimfit said of the last, and
/// when it failed (ms).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unlisted {
    #[serde(flatten)]
    pub failed: ListingFailed,
    pub at: i64,
}

/// A cut that failed: its version, why, and the base commit it was taken
/// from (none in cuts recorded before it was kept); when it failed, if in a
/// step (before its tag), so trying again may hold; the first try's why, if it is the retry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CutFailure {
    pub version: String,
    pub why: String,
    pub commit: Option<String>,
    pub retry_from: Option<i64>,
    pub earlier: Option<String>,
}

/// The exit code by which a cut's step or `wait` says its release host had no room for it
/// (EX_TEMPFAIL of sysexits.h).
pub const NO_ROOM: i32 = 75;

/// Cuts in a row whose release host had no room: when the first of them ended (ms), and how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoRoom {
    pub since: i64,
    pub tries: usize,
}

impl NoRoom {
    /// What it came to, in words.
    pub fn said(&self) -> String {
        format!("its release host had no room for it, {} tries since {}", self.tries, crate::when::utc(self.since))
    }

    /// How long after its last try the next one starts, ms.
    fn wait(&self) -> i64 {
        [15, 30].get(self.tries - 1).unwrap_or(&60) * 60_000
    }
}

/// A version tagged on origin and not installed here: another host's cut under way, or one that
/// failed there. The commit its tag is on, why it is not installed, and when its tag was first
/// seen (ms).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Left {
    pub version: String,
    pub commit: String,
    pub why: String,
    pub since: i64,
}

impl Left {
    /// What it waits for, as a cut by hand answers it and its finding says it.
    pub fn said(&self) -> String {
        let Left { version, commit, why, since } = self;
        let seen = crate::when::utc(*since);
        format!(
            "{version} is tagged on origin, on {commit} (first seen {seen}), and its formula is not installed: {why}"
        )
    }
}

/// What happened on a line. A cut's `at`, a failed cut's `commit` (the base it
/// was cut from), a promotion's `gated` and `by_hand` are none in those
/// recorded before each was kept, and its `merged` in those that merged no
/// base moved outside factorium; a cut's `base` (the base commit it was cut
/// from) in those and in one read back. A made cut's `retried`: the why of
/// the failed try it retried; its `superseded`: the newer version, another cut's, its install
/// found installed in its place. `Unlisted`: a promotion's listing of its
/// mutants failed; `Relisted`: one succeeded, or the checkout holds no
/// record at the base, so none is missed now; `MissedFiled`: the mutants issue of the range missed
/// up to `tip` was filed by hand. `Merging`: an outside tip or merge recorded
/// before pushing. `RedCleared`: a red proving tip already reached by the base. `landed` counts
/// landings covered by a tip with no landing of its own.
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
    PromotionGateEnded {
        tip: String,
        why: String,
    },
    RedCleared,
    Promoted {
        tip: String,
        at: i64,
        gated: Option<String>,
        by_hand: Option<bool>,
        merged: Option<Merged>,
        landed: Option<usize>,
    },
    CutMade {
        version: String,
        commit: String,
        at: Option<i64>,
        base: Option<String>,
        retried: Option<String>,
        superseded: Option<String>,
    },
    CutFailed {
        version: String,
        why: String,
        commit: Option<String>,
        retry_from: Option<i64>,
        /// Its release host had no room for it.
        #[serde(default)]
        no_room: bool,
    },
    CutLeft {
        version: String,
        commit: String,
        why: String,
        at: i64,
    },
    LandingsHeld {
        why: String,
    },
    LandingsReleased,
    CutsHeld(CutsHeld),
    /// The hold of its cuts ended: a cut is owed again, a failed one too.
    CutsReleased,
    Awaited {
        number: u64,
        at: i64,
        #[serde(default)]
        range: Option<(String, String)>,
    },
    Unlisted(Unlisted),
    Relisted,
    MissedFiled {
        number: u64,
        tip: String,
    },
    Merging {
        tip: String,
    },
    /// Origin refused a push, or its answer was lost: what git said.
    PushRefused {
        pusher: Pusher,
        said: String,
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
                s.refused.remove(&Pusher::Landing);
            }
            LineEvent::PromotionRed { tip, why } => {
                s.red = Some((tip, why));
                s.gate_ended = None;
            }
            LineEvent::PromotionGateEnded { tip, why } => s.gate_ended.get_or_insert_default().record(tip, why),
            LineEvent::RedCleared => {
                s.red = None;
                s.gate_ended = None;
            }
            LineEvent::Promoted { tip, at, gated, by_hand, merged, landed } => {
                // Everything landed up to the tip is promoted with it; when the tip is a merge
                // of a base moved outside the line does not hold (a landing merged onto it
                // already lands as it), up to the proving tip it was merged onto.
                let held = |c: &str| s.unpromoted.iter().position(|l| l.commit == c);
                let n = held(&tip).or_else(|| merged.as_ref().and_then(|m| held(&m.onto)));
                // An outside tip may have no matching landing. Leave anything that landed
                // during its gate for the next promotion. Older records took the whole line.
                let n = n.map_or_else(|| landed.unwrap_or(s.unpromoted.len()), |i| i + 1);
                let mut owes = s.uncut.is_empty() || s.left.is_some();
                if n == 0 {
                    s.uncut.push(Landing { number: OUTSIDE, commit: tip.clone(), at });
                }
                (s.merging, s.left) = (None, None);
                s.uncut.extend(s.unpromoted.drain(..n));
                // A newer commit on the base may hold the fix: its cut is owed again.
                if s.cut_failed.as_ref().is_some_and(|f| f.commit.as_ref() != Some(&tip)) {
                    s.cut_failed = None;
                    owes = true;
                }
                if owes {
                    s.cut_free = Some(at);
                }
                s.promoted_at = Some(at);
                (s.promoted, s.red, s.gate_ended, s.moved, s.gated) = (Some(tip), None, None, Some(at), gated);
                s.promoted_by_hand = by_hand == Some(true);
                s.refused.remove(&Pusher::Promotion);
            }
            LineEvent::CutMade { version, commit, at, base, .. } => {
                // The promotions up to the base it was cut from are cut; one made while it ran
                // is owed a cut of its own (models/Line.tla, PromotedCut).
                let n = base.and_then(|b| s.uncut.iter().position(|l| l.commit == b));
                s.uncut.drain(..n.map_or(s.uncut.len(), |i| i + 1));
                s.moved = s.moved.max(at);
                s.cut_free = s.cut_free.max(at);
                (s.cut, s.cut_failed, s.no_room, s.left) = (Some(Made { version, commit }), None, None, None);
            }
            LineEvent::CutFailed { version, why, commit, retry_from, no_room } => {
                // A try that found no room is not the one retry a failure has: what failed before it still is.
                let before = commit.as_deref().and_then(|c| s.retrying(c)).cloned();
                let earlier = before.and_then(|f| if s.no_room.is_some() { f.earlier } else { Some(f.why) });
                s.no_room = retry_from.filter(|_| no_room).map(|at| {
                    let NoRoom { since, tries } = s.no_room.unwrap_or(NoRoom { since: at, tries: 0 });
                    NoRoom { since, tries: tries + 1 }
                });
                s.cut_failed = Some(CutFailure { version, why, commit, retry_from, earlier });
                s.left = None;
            }
            LineEvent::CutLeft { version, commit, why, at } => {
                let since = s.left.as_ref().filter(|l| l.version == version).map_or(at, |l| l.since);
                (s.left, s.cut_failed, s.no_room) = (Some(Left { version, commit, why, since }), None, None);
            }
            LineEvent::LandingsHeld { why } => s.held = Some(why),
            LineEvent::LandingsReleased => s.held = None,
            LineEvent::CutsHeld(h) => s.cuts_held = Some(h),
            LineEvent::CutsReleased => (s.cuts_held, s.cut_failed, s.no_room) = (None, None, None),
            LineEvent::Awaited { number, at, range } => s.awaited = Some(Awaited { number, at, range }),
            LineEvent::Unlisted(mut u) => {
                // Missed again: the range runs from the first one's base.
                if let Some(first) = s.unlisted.take() {
                    u.failed.from = first.failed.from;
                }
                s.unlisted = Some(u);
            }
            LineEvent::Relisted => s.unlisted = None,
            // One missed again since runs past the issue's range: it is still missed.
            LineEvent::MissedFiled { tip, .. } => {
                s.unlisted.take_if(|u| u.failed.tip == tip);
            }
            LineEvent::Merging { tip } => s.merging = Some(tip),
            LineEvent::PushRefused { pusher, said, at } => {
                let (since, times) = s.refused.get(&pusher).map_or((at, 0), |r| (r.since, r.times));
                s.refused.insert(pusher, Refusals { since, last: at, times: times + 1, said });
            }
        }
    }
}

/// Each landing of a line, oldest first, and when the cut that first held it was made (ms):
/// none while none did, or where the cut was recorded before its time was kept.
pub fn landings(history: impl IntoIterator<Item = LineEvent>) -> Vec<(Landing, Option<i64>)> {
    let (mut line, mut all) = (Line::default(), Vec::new());
    for event in history {
        let mut cut = None;
        match &event {
            LineEvent::Landed { number, commit, at } => {
                all.push((Landing { number: *number, commit: commit.clone(), at: *at }, None));
            }
            LineEvent::CutMade { at: Some(at), .. } => cut = Some((*at, line.uncut.clone())),
            _ => {}
        }
        line.apply(event);
        if let Some((at, owed)) = cut {
            let held = |l: &Landing| owed.contains(l) && !line.uncut.contains(l);
            all.iter_mut().filter(|(l, _)| held(l)).for_each(|(_, cut)| *cut = Some(at));
        }
    }
    all
}

/// One of the line's moves that is owed, not asked for: a landing is asked
/// for ([`Line::landings`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Move {
    Promote,
    Cut,
}

/// A promotion or a cut of a checkout in flight, as its lock says: its phase, since when (ms),
/// and who holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlight {
    #[serde(rename = "move")]
    pub mv: Move,
    pub phase: Phase,
    pub since: i64,
    pub holder: String,
}

/// Where a move in flight is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Its work dir made, a base moved outside factorium merged there.
    Making,
    /// Its heavy turn: a promotion's gate, a cut's steps.
    Gating,
    /// A promotion's mutants listed by slimfit.
    Listing,
    /// A green promotion's pushes.
    Pushing,
    /// A cut's `wait` for its release made elsewhere, off the heavy queue.
    Releasing,
    /// A cut's tag, install and proof.
    Finishing,
}

/// The tips a promotion is judged on, as last fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tips {
    pub proving: String,
    /// The base is no ancestor of proving, or proving holds an unrecorded push ([`Line::merging`]).
    pub base_moved: bool,
    /// Proving strictly descends from the base.
    pub proving_ahead: bool,
}

/// What is due: the move, and for a promotion the proving tip it was judged on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Due {
    Promote(String),
    Cut,
}

/// Why a move is not due now. [`why`] says it in the CLI's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDue {
    NothingToPromote,
    /// Not idle, and the oldest landing waits within the promotion bound less the lead.
    Busy,
    /// The slow gate is red on this proving tip, and why.
    Red {
        tip: String,
        why: String,
    },
    /// The slow gate ended without a verdict on this proving tip past the bound.
    GateEnded(GateEnded),
    NothingToCut,
    /// Its cuts are held for an issue that waits for a person.
    Held(CutsHeld),
    /// Cutting this version failed, and why; it tries again at `retry_at` (ms), if
    /// it does, else a cut by hand, or the next promotion of a newer commit, tries again.
    CutFailed {
        version: String,
        why: String,
        retry_at: Option<i64>,
    },
    /// Origin refused its last pushes: it is not tried again yet.
    Refused(Refusals),
    /// Not idle or not all promoted, and the oldest promotion waits within
    /// the cut bound less the lead.
    Unsettled,
}

/// What the app sees of the checkout now, for the line to judge ([`look`]).
pub struct Look {
    pub now: i64,
    /// No worker works on the checkout or lands on it.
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
    /// checkout is: the longest a running heavy command may hold the slot its
    /// gate or cut waits for, so it runs within the bound.
    pub lead: i64,
    /// How long after a cut failed in a step it tries once more; 0: never. Not where its release
    /// host had no room ([`NoRoom`]).
    pub cut_retry: i64,
}

/// What the line owes, a promotion or a cut: since when, its bound, and
/// when it falls due. A move owed is due once it has waited its bound less
/// the lead, and stalled once past its bound with time to start it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owed {
    pub since: i64,
    /// The bound, ms.
    pub bound: i64,
    /// When it falls due however busy the checkout is: the bound less the lead,
    /// never before `since`.
    pub due_at: i64,
    /// Since when a tick could start it: what ran or failed before it ended.
    pub free: i64,
    pub now: i64,
}

impl Owed {
    /// It has waited its bound less the lead: due however busy the checkout is.
    pub fn due(&self) -> bool {
        self.now >= self.due_at
    }

    /// It has waited past its bound, and the ticks had more than `start` ms to start it.
    pub fn stalled(&self, start: i64) -> bool {
        self.now - self.since > self.bound && self.now - self.free > start
    }
}

impl Line {
    /// The failed cut a cut from the base `commit` retries, whatever its version.
    pub fn retrying(&self, commit: &str) -> Option<&CutFailure> {
        self.cut_failed.as_ref().filter(|f| f.commit.as_deref() == Some(commit))
    }

    /// When the failed cut is tried again, however busy the checkout is: where its release host
    /// had no room, always, longer after each try; else once, `cut_retry` (not 0) after a step
    /// failed. None: by hand, or by the next promotion of a newer commit.
    pub fn cut_retry_at(&self, cut_retry: i64) -> Option<i64> {
        let f = self.cut_failed.as_ref()?;
        let wait = match &self.no_room {
            Some(n) => n.wait(),
            None if f.earlier.is_none() && cut_retry > 0 => cut_retry,
            None => return None,
        };
        f.retry_from.map(|at| at + wait)
    }

    /// The refusals the next push of `pusher` waits after at `now`.
    fn push_waits(&self, pusher: Pusher, now: i64) -> Option<&Refusals> {
        self.refused.get(&pusher).filter(|r| now < r.retry_at())
    }

    /// Whether the refused pushes of `pusher` are a finding at `now` ([`Refusals::lasts`]).
    fn push_lasts(&self, pusher: Pusher, now: i64, bound: i64) -> bool {
        self.refused.get(&pusher).is_some_and(|r| r.lasts(now, bound))
    }

    /// Whether the landing numbered `number` is in no cut yet.
    pub fn awaits_cut(&self, number: u64) -> bool {
        self.unpromoted.iter().chain(&self.uncut).any(|l| l.number == number)
    }

    /// The proving tip whose promotion gate ended without a verdict at least
    /// [`GATE_ENDED_MAX`] times in a row.
    pub fn promotion_ended(&self) -> Option<&GateEnded> {
        self.gate_ended.as_ref().filter(|g| g.ends.len() >= GATE_ENDED_MAX)
    }

    /// Why what landed gets in no cut as things are, if so: its cuts are held for an issue, its
    /// slow gate is red on the proving tip, its slow gate keeps ending without a verdict, or its
    /// cut failed and is not tried again (`cut_retry`, ms, after a step failed).
    pub fn no_cut(&self, cut_retry: i64) -> Option<NoCut> {
        if let Some(held) = &self.cuts_held {
            return Some(NoCut::Held(held.clone()));
        }
        let red = self.red.as_ref().map(|(tip, _)| format!("its slow gate is red on proving tip {tip}"));
        let ended = self
            .promotion_ended()
            .map(|g| format!("its slow gate on proving tip {} ended without a verdict {} times", g.tip, g.ends.len()));
        let failed = self.cut_failed.as_ref().filter(|_| self.cut_retry_at(cut_retry).is_none());
        red.or(ended).or_else(|| failed.map(|f| format!("cutting {} failed", f.version))).map(NoCut::Stopped)
    }

    /// What the line owes of `mv` at `now`: a promotion of its oldest
    /// unpromoted landing, a cut of its oldest uncut promotion.
    pub fn owed(&self, mv: Move, now: i64, bounds: &Bounds) -> Option<Owed> {
        let (since, bound, free) = match mv {
            Move::Promote => (self.unpromoted.first()?.at, bounds.promotion, self.promoted_at),
            Move::Cut => (self.uncut.first()?.at, bounds.cut, self.cut_free),
        };
        let due_at = since + (bound - bounds.lead).max(0);
        Some(Owed { since, bound, due_at, free: free.map_or(since, |at| at.max(since)), now })
    }

    /// Whether `mv` is due now, or why not, in one call. `tips` reads the
    /// tips: it is called only for a promotion due on everything else, or
    /// owing nothing landed, which is then judged on the proving tip, and
    /// its error is passed up as it is. With nothing landed, an outside move of
    /// either branch is due at once, busy or not.
    pub fn due<E>(
        &self,
        mv: Move,
        look: &Look,
        tips: impl FnOnce() -> Result<Tips, E>,
    ) -> Result<Result<Due, NotDue>, E> {
        match mv {
            Move::Promote => {
                let owed = self.owed(mv, look.now, &look.bounds);
                if !look.by_hand && !look.idle && owed.is_some_and(|o| !o.due()) {
                    return Ok(Err(NotDue::Busy));
                }
                let t = tips()?;
                if owed.is_none() && !t.base_moved && !t.proving_ahead {
                    return Ok(Err(NotDue::NothingToPromote));
                }
                Ok(self.on_tip(look, t.proving))
            }
            Move::Cut => Ok(self.cut(look)),
        }
    }

    /// Those that ask to land, in the order they stack: every one that asks,
    /// each stacked on the one before (docs/adr/0019-stacked-landing-gates.md);
    /// none while landings are held, or until a refused push of theirs is tried again.
    pub fn landings(&self, look: &Look) -> Vec<Uuid> {
        let waits = self.held.is_some() || self.push_waits(Pusher::Landing, look.now).is_some();
        if waits { Vec::new() } else { look.asks.clone() }
    }

    /// A promotion onto `tip`: not while it is the tip the slow gate found red,
    /// or whose gate kept ending without a verdict past [`GATE_ENDED_MAX`]; nor before a refused
    /// push is tried again.
    fn on_tip(&self, look: &Look, tip: String) -> Result<Due, NotDue> {
        if !look.by_hand {
            if let Some((red, why)) = &self.red
                && *red == tip
            {
                return Err(NotDue::Red { tip, why: why.clone() });
            }
            if let Some(ended) = self.promotion_ended()
                && ended.tip == tip
            {
                return Err(NotDue::GateEnded(ended.clone()));
            }
            if let Some(refused) = self.push_waits(Pusher::Promotion, look.now) {
                return Err(NotDue::Refused(refused.clone()));
            }
        }
        Ok(Due::Promote(tip))
    }

    fn cut(&self, look: &Look) -> Result<Due, NotDue> {
        let Some(owed) = self.owed(Move::Cut, look.now, &look.bounds) else {
            return Err(NotDue::NothingToCut);
        };
        if let Some(h) = self.cuts_held.as_ref().filter(|_| !look.by_hand) {
            return Err(NotDue::Held(h.clone()));
        }
        if let Some(f) = self.cut_failed.as_ref().filter(|_| !look.by_hand) {
            let retry_at = self.cut_retry_at(look.bounds.cut_retry);
            if retry_at.is_none_or(|at| look.now < at) {
                return Err(NotDue::CutFailed { version: f.version.clone(), why: f.why.clone(), retry_at });
            }
            return Ok(Due::Cut);
        }
        let settled = look.idle && self.unpromoted.is_empty() && !self.promoted_by_hand;
        if !(look.by_hand || settled || self.left.is_some() || owed.due()) {
            return Err(NotDue::Unsettled);
        }
        Ok(Due::Cut)
    }
}

pub struct Lines;

impl Aggregate for Lines {
    const NAME: &'static str = "line";
    type State = Line;
    type Event = LineEvent;

    fn evolve(s: &mut Line, event: LineEvent) {
        s.apply(event)
    }

    /// "5": it keeps since when the promotion and the cut it owes could start.
    fn code() -> &'static str {
        "5"
    }
}

/// A live worker of the checkout as the line sees it: its status, and
/// whether its issue is marked urgent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub worker: Uuid,
    /// Its issue's number.
    pub number: u64,
    pub status: Status,
    pub urgent: bool,
}

/// What the app sees of the checkout now, for the line to judge: its live
/// workers and their status, oldest status first. Those waiting for the
/// watch do not keep it busy; those asking to land stack the urgent first,
/// then each as it asked.
pub fn look(now: i64, settings: &Settings, workers: &[Seen], by_hand: bool) -> Look {
    let mut asks: Vec<&Seen> = workers.iter().filter(|w| w.status == Status::Landing).collect();
    crate::issue::urgent_first(&mut asks, |w| w.urgent);
    Look {
        now,
        idle: workers.iter().all(|w| w.status == Status::Waiting),
        asks: asks.into_iter().map(|w| w.worker).collect(),
        bounds: bounds(settings),
        by_hand,
    }
}

/// How long what the line owes waits at most, from the settings; it falls
/// due a hold bound before, so a heavy command running then cannot push it past.
pub fn bounds(settings: &Settings) -> Bounds {
    Bounds {
        promotion: settings.ms(Time::PromotionBound),
        cut: settings.ms(Time::CutBound),
        lead: settings.ms(Time::HoldBound),
        cut_retry: settings.ms(Time::CutRetry),
    }
}

/// Why a move is not due, in the words the CLI answers.
pub fn why(not: NotDue) -> String {
    match not {
        NotDue::NothingToPromote => "nothing to promote".into(),
        NotDue::Busy => "the checkout is busy and its oldest landing waits within the promotion bound less the hold bound".into(),
        NotDue::Red { tip, why } => format!("the slow gate is red on the proving tip {tip}: {why}"),
        NotDue::GateEnded(g) => format!(
            "the slow gate on the proving tip {} ended without a verdict {} times: {}",
            g.tip,
            g.ends.len(),
            g.summary()
        ),
        NotDue::NothingToCut => "nothing promoted since the last cut".into(),
        NotDue::Held(h) => format!("{}; `factorium cut` cuts by hand", h.said()),
        NotDue::CutFailed { version, why, retry_at: None } => format!("cutting {version} failed; a cut by hand, or the next promotion of a newer commit, tries again: {why}"),
        NotDue::CutFailed { version, why, retry_at: Some(at) } => format!("cutting {version} failed in a step; it tries again at {}: {why}", crate::when::utc(at)),
        NotDue::Refused(r) => format!("its push was {}", r.said()),
        NotDue::Unsettled => {
            "the checkout is busy or unpromoted, or its last promotion was by hand and leaves its cut to one by hand, and its oldest promotion waits within the cut bound less the hold bound"
                .into()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Landed {
    pub checkout: String,
    pub number: u64,
    pub commit: String,
}

// A commit the line holds landed already, and is recorded once: a daemon
// that died after recording it lands it again (models/Line.tla, factorium#188).
command!(RecordLanding, "line.landed", Lines, Landed, |p| line_id(&p.checkout), |s, p, now| {
    let held = s.unpromoted.iter().chain(&s.uncut).any(|l| l.commit == p.commit);
    if held || s.promoted.as_deref() == Some(p.commit.as_str()) {
        return Ok(Vec::new());
    }
    Ok(vec![LineEvent::Landed { number: p.number, commit: p.commit.clone(), at: now.0 }])
});

/// A base moved outside factorium, merged into proving by the promotion that
/// found it (docs/adr/0034-every-checkout-has-a-proving-branch-and-factorium-alone-moves-its-base.md): the base commit,
/// the proving tip it was merged onto, and the commits it brought in, newest
/// first, `<sha> <subject>` each.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Merged {
    pub base: String,
    pub onto: String,
    pub commits: Vec<String>,
}

/// What a promotion found: its gate on `tip`, over the base it read, an
/// ancestor of the tip (one moved outside factorium is merged onto it first).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Promotion {
    pub checkout: String,
    pub tip: String,
    pub base: String,
    /// Why the base may not be moved to the tip: the gate's tail when it was red, or why the
    /// base moved outside does not merge onto it.
    pub red: Option<String>,
    /// How its gate ran on the tip ([`crate::declared::Promoting::said`]).
    pub gated: String,
    /// Asked for by hand.
    #[serde(default)]
    pub by_hand: bool,
    /// The base moved outside factorium, merged onto the proving tip: `tip` is that merge; or,
    /// red as it does not merge, the proving tip.
    #[serde(default)]
    pub merged: Option<Merged>,
    /// How many landings an outside tip covers if it has no matching landing.
    #[serde(default)]
    pub landed: Option<usize>,
}

command!(Promote, "line.promote", Lines, Promotion, |p| line_id(&p.checkout), |s, p, now| {
    if s.unpromoted.is_empty() && p.tip == p.base && p.merged.is_none() && s.merging.is_none() {
        return no(
            "nothing_to_promote",
            "nothing landed since the last promotion, and neither branch moved outside factorium",
        );
    }
    Ok(vec![match p.red.clone() {
        // A merge's red is the proving tip's: it stays red until proving moves.
        Some(why) => LineEvent::PromotionRed { tip: p.merged.as_ref().map_or(&p.tip, |m| &m.onto).clone(), why },
        None => LineEvent::Promoted {
            tip: p.tip.clone(),
            at: now.0,
            gated: Some(p.gated.clone()),
            by_hand: Some(p.by_hand),
            merged: p.merged.clone(),
            landed: p.landed,
        },
    }])
});

/// A tip of `checkout`: a red proving tip reached by the base, or a promotion's merge before push.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tip {
    pub checkout: String,
    pub tip: String,
}

command!(ClearRed, "line.clear_red", Lines, Tip, |p| line_id(&p.checkout), |s, p, now| {
    let matches =
        s.red.as_ref().is_some_and(|(tip, _)| tip == &p.tip) || s.gate_ended.as_ref().is_some_and(|g| g.tip == p.tip);
    crate::only(matches, LineEvent::RedCleared)
});

/// A promotion gate run on `tip` of `checkout` that ended without a verdict, and what was known of the end.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GateEnd {
    pub checkout: String,
    pub tip: String,
    pub why: String,
}

command!(NoteGateEnded, "line.gate_ended", Lines, GateEnd, |p| line_id(&p.checkout), |s, p, now| {
    Ok(vec![LineEvent::PromotionGateEnded { tip: p.tip.clone(), why: p.why.clone() }])
});

/// A push of `checkout`'s line that origin refused, or whose answer was lost, and what git said.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Refusal {
    pub checkout: String,
    pub pusher: Pusher,
    pub said: String,
}

command!(RefusePush, "line.push_refused", Lines, Refusal, |p| line_id(&p.checkout), |s, p, now| {
    Ok(vec![LineEvent::PushRefused { pusher: p.pusher, said: p.said.clone(), at: now.0 }])
});

command!(RecordMerge, "line.merge", Lines, Tip, |p| line_id(&p.checkout), |s, p, now| {
    Ok(vec![LineEvent::Merging { tip: p.tip.clone() }])
});

/// The issue a promotion of `checkout` waits for first: the one filed for
/// the mutants it owes of `range`, `(from, tip)` (`crate::mutants`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Await {
    pub checkout: String,
    pub number: u64,
    pub range: (String, String),
}

command!(AwaitMutants, "line.await", Lines, Await, |p| line_id(&p.checkout), |s, p, now| {
    Ok(vec![LineEvent::Awaited { number: p.number, at: now.0, range: Some(p.range.clone()) }])
});

/// What a promotion's listing of its mutants came to: `failed`, what slimfit said of the range
/// `from..tip`; none, it was listed, or none is owed at the base.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listing {
    pub checkout: String,
    pub failed: Option<ListingFailed>,
}

/// A listing that failed: of the range `from..tip`, slimfit's fault and its fix, if it gave one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ListingFailed {
    pub from: String,
    pub tip: String,
    pub fault: String,
    pub fix: Option<String>,
}

command!(RecordListing, "line.listing", Lines, Listing, |p| line_id(&p.checkout), |s, p, now| {
    Ok(match &p.failed {
        Some(failed) => vec![LineEvent::Unlisted(Unlisted { failed: failed.clone(), at: now.0 })],
        None if s.unlisted.is_some() => vec![LineEvent::Relisted],
        None => Vec::new(),
    })
});

/// The mutants issue filed by hand for the range missed up to `tip` (`crate::mutants::missed`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Missed {
    pub checkout: String,
    pub number: u64,
    pub tip: String,
}

command!(FileMissed, "line.missed", Lines, Missed, |p| line_id(&p.checkout), |s, p, now| {
    Ok(vec![LineEvent::MissedFiled { number: p.number, tip: p.tip.clone() }])
});

/// What a cut did: the version, the commit it tagged, or why it failed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cut {
    pub checkout: String,
    pub version: String,
    pub commit: String,
    /// The base commit it was cut from: the promotions up to it are cut, one made since is
    /// owed its own. None, read back: all of them.
    pub base: Option<String>,
    pub failed: Option<String>,
    /// It failed in a step, before its tag: trying it again may hold.
    #[serde(default)]
    pub in_step: bool,
    /// That step said its release host had no room ([`NO_ROOM`]).
    #[serde(default)]
    pub no_room: bool,
    /// Made, and its install found this newer version, another cut's, installed in its place.
    #[serde(default)]
    pub superseded: Option<String>,
}

command!(RecordCut, "line.cut", Lines, Cut, |p| line_id(&p.checkout), |s, p, now| {
    if s.uncut.is_empty() {
        return no("nothing_to_cut", "nothing promoted since the last cut");
    }
    Ok(vec![match &p.failed {
        Some(why) => LineEvent::CutFailed {
            version: p.version.clone(),
            why: why.clone(),
            commit: Some(p.commit.clone()),
            retry_from: p.in_step.then_some(now.0),
            no_room: p.no_room,
        },
        None => LineEvent::CutMade {
            version: p.version.clone(),
            commit: p.commit.clone(),
            at: Some(now.0),
            base: p.base.clone(),
            retried: p.base.as_deref().and_then(|b| s.retrying(b)).map(|f| f.why.clone()),
            superseded: p.superseded.clone(),
        },
    }])
});

/// A cut that found its version's tag on origin, on the `commit` another host put it on, and its
/// formula not installed, and why.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Leaving {
    pub checkout: String,
    pub version: String,
    pub commit: String,
    pub why: String,
}

// Seen again as it was, it is recorded once.
command!(LeaveCut, "line.leave", Lines, Leaving, |p| line_id(&p.checkout), |s, p, now| {
    let Leaving { version, commit, why, .. } = p.clone();
    if s.left.as_ref().is_some_and(|l| (&l.version, &l.commit, &l.why) == (&version, &commit, &why)) {
        return Ok(Vec::new());
    }
    Ok(vec![LineEvent::CutLeft { version, commit, why, at: now.0 }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hold {
    pub checkout: String,
    /// `None` releases the hold.
    pub why: Option<String>,
}

command!(HoldLandings, "line.hold", Lines, Hold, |p| line_id(&p.checkout), |s, p, now| match (&p.why, &s.held) {
    (Some(w), _) if w.trim().is_empty() => no("no_reason", "a hold needs a reason"),
    (Some(w), _) => Ok(vec![LineEvent::LandingsHeld { why: w.clone() }]),
    (None, Some(_)) => Ok(vec![LineEvent::LandingsReleased]),
    (None, None) => Ok(Vec::new()),
});

/// A checkout's cuts held for issue `on`, for `why`; `None` releases them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CutsHold {
    pub checkout: String,
    pub on: Option<(IssueRef, String)>,
}

command!(
    HoldCuts,
    "line.hold_cuts",
    Lines,
    CutsHold,
    |p| line_id(&p.checkout),
    |s, p, now| match (&p.on, &s.cuts_held) {
        (Some((_, why)), _) if why.trim().is_empty() => no("no_reason", "a hold needs a reason"),
        (Some((on, why)), _) =>
            Ok(vec![LineEvent::CutsHeld(CutsHeld { on: on.clone(), why: why.clone(), since: now.0 })]),
        (None, Some(_)) => Ok(vec![LineEvent::CutsReleased]),
        (None, None) => Ok(Vec::new()),
    }
);

/// The next version after `last`: its patch number plus one; `v0.1.0` first.
pub fn next_version(last: Option<&str>) -> String {
    let parse = |v: &str| -> Option<(u64, u64, u64)> {
        let mut it = v.trim_start_matches('v').split('.').map(|n| n.parse::<u64>().ok());
        Some((it.next()??, it.next()??, it.next()??))
    };
    match last.and_then(parse) {
        Some((a, b, c)) => format!("v{a}.{b}.{}", c + 1),
        None => "v0.1.0".into(),
    }
}

/// A single clock and queue reading for all the line's stall bounds.
pub struct Stalls<'a> {
    pub queue: &'a Queue,
    pub settings: &'a Settings,
    pub now: i64,
    pub awake: i64,
    /// The swap the daemon holds back, draining for it or not yet: each finding asks it whether
    /// it holds what the finding is of ([`HeldSwap::drains`], [`HeldSwap::holds_landings`]).
    pub swap: Option<&'a HeldSwap>,
}

const UNQUEUE: &str = "if an entry of the heavy queue (doctor's `heavy`) does not move — its owner no longer asks for it, \
                   or it runs past the hold bound — take it off with `factorium unqueue <entry>`; an owner still \
                   alive queues again behind the rest";

/// The fix of what a swap's drain holds: none but the swap's own, which `does` it after.
fn after_swap(does: &str) -> String {
    format!(
        "nothing: the next tick after the swap {does} it; if the swap stays held, its finding \
         (`daemon:swap-held:`) says what to fix"
    )
}

impl Stalls<'_> {
    /// The swap whose drain holds the landings unstacked.
    pub fn holds_landings(&self) -> Option<&HeldSwap> {
        self.swap.filter(|h| h.holds_landings(self.now, self.awake, self.settings))
    }

    /// The heavy queue starts nothing, or its oldest entry waited past the hold bound too.
    pub fn queue(&self) -> Option<Found> {
        let (q, s, now) = (self.queue, self.settings, self.now);
        let stall = s.ms(Time::StallBound);
        let e = q.oldest(now)?;
        let waited = crate::when::awake_since(e.queued_at, e.queued_awake, now, self.awake);
        let idle = q.running().next().is_none();
        if (idle && waited > stall) || waited > s.ms(Time::HoldBound) + stall {
            let running: Vec<String> = q.running().map(Entry::named).collect();
            let running = if idle { "nothing runs".into() } else { format!("running: {}", running.join(", ")) };
            // The oldest need not be the first: the rest wait behind the first, and only its asker starts it.
            let first = q.first(now, s.order()).map_or(String::new(), |f| {
                let why = f.held.last().map(|h| h.why.as_str()).filter(|w| !w.is_empty());
                let why = why.map_or(String::new(), |w| format!(", held: {w}"));
                format!("; the first of its line, {}, asked by {}{why}", f.named(), f.ask.asker.shown())
            });
            return Some(Found::new(
                format!("queue:{}", e.ask.id),
                format!(
                    "the heavy queue has started nothing for {} min: {} waiting and {running}; its oldest, {}, \
                     does not start{first}",
                    minutes(waited),
                    q.waiting().count(),
                    e.named()
                ),
                UNQUEUE,
            ));
        }

        None
    }

    /// A landing without a fast gate on a line that stopped moving.
    pub fn landing(
        &self,
        id: &str,
        issue: &IssueRef,
        since: i64,
        line: Option<&Line>,
        stack: Option<i64>,
    ) -> Option<Found> {
        let (q, now) = (self.queue, self.now);
        let stall = self.settings.ms(Time::StallBound);
        let IssueRef { checkout, number } = issue;
        // Its refused pushes are a finding of their own.
        let held = line.is_some_and(|l| l.held.is_some() || l.push_lasts(Pusher::Landing, now, stall));
        // Behind others on a line that moves (a landing, promotion, cut, job start, or
        // `stack`, its landing stack's last move, which the next tick acts on) it waits its turn.
        let moved = line.and_then(|l| l.moved).max(q.started(checkout)).max(stack).unwrap_or(since).max(since);
        // Its gate waiting in the queue, whether the queue moves is the `queue:` finding's to say.
        if held || now - moved <= stall || q.asked(checkout, LineJob::Gate(Kind::Fast)) {
            return None;
        }
        // Held on purpose: the swap's own finding starts a watch round once draining did not end it.
        if let Some(swap) = self.holds_landings() {
            return Some(Found::quiet(
                format!("landing:{id}"),
                format!(
                    "{checkout}#{number} has waited {} min to land and is not stacked while {}",
                    minutes(now - since),
                    swap.draining(now, self.awake)
                ),
                after_swap("stacks"),
            ));
        }
        Some(Found::new(
            format!("landing:{id}"),
            format!(
                "{checkout}#{number} has waited {} min to land, no fast gate of {checkout} runs or waits in the heavy \
                 queue, and its line has not moved for {} min",
                minutes(now - since),
                minutes(now - moved)
            ),
            "a tick asks for the landing's gate: read in daemon.log whether the daemon ticks and what its ticks say \
             of this checkout, and fix what stops them; the next tick gates the landing",
        ))
    }

    /// A promotion or cut past its bound that the ticks had the stall bound to start, with no move
    /// in flight to make it.
    pub fn moves(
        &self,
        checkout: &str,
        line: &Line,
        cuts: bool,
        waiting: bool,
        moving: &[InFlight],
        f: &mut Vec<Found>,
    ) {
        let (q, s, now) = (self.queue, self.settings, self.now);
        // What waits first in the queue, named so the watch can take it off.
        let oldest = q.oldest(now);
        let head = oldest.map_or(String::new(), |e| {
            let ago = minutes(now - e.queued_at);
            format!("; the heavy queue's oldest waiting is {}, queued {ago} min ago", e.named())
        });
        // Whatever holds the swap, a cut too, its drain starts no move: `why` and `fix` are then not it.
        let drain = self.swap.filter(|h| h.drains(now, self.awake, s));
        let overdue = |key: String, what: String, why: String, fix: String| match drain {
            Some(swap) => Found::quiet(
                key,
                format!("{what}, and is not started while {}", swap.draining(now, self.awake)),
                after_swap("starts"),
            ),
            None => Found::new(key, format!("{what}, and {why}"), fix),
        };
        let stall = s.ms(Time::StallBound);
        let (runs, b) = (|mv: Move| moving.iter().any(|m| m.mv == mv), bounds(s));
        if let (Some(o), Some(owed)) = (line.unpromoted.first(), line.owed(Move::Promote, now, &b))
            && owed.stalled(stall)
            && line.red.is_none()
            && line.promotion_ended().is_none()
            && !line.push_lasts(Pusher::Promotion, now, stall)
            && !runs(Move::Promote)
            // Its open mutants issue, within its bound, holds the promotion back on purpose.
            && !waiting
        {
            f.push(overdue(
                format!("unpromoted:{checkout}"),
                format!(
                    "{checkout}#{} landed {} min ago and is not promoted, past the promotion bound of {} min",
                    o.number,
                    minutes(now - owed.since),
                    minutes(owed.bound)
                ),
                format!("no promotion runs{head}"),
                format!("{UNQUEUE}; then the next tick promotes, or `factorium promote {checkout}` promotes now"),
            ));
        }
        // A cut queued as its bound passed waits its turn, as a landing's gate does, held by room or
        // the CPU, up to the stall bound; past it, or held for another reason, what holds it is said.
        let queued = q.line_entry(checkout, LineJob::Cut).filter(|e| e.started_at.is_none()).map(|e| {
            let last = e.held.last();
            let in_line = last.is_none_or(|h| matches!(h.kind, Held::Room | Held::Cpu));
            let why = last.filter(|h| !h.why.is_empty()).map_or(String::new(), |h| format!(", held: {}", h.why));
            let ago = minutes(now - e.queued_at);
            (
                in_line && now - e.queued_at <= stall,
                format!("{}, queued {ago} min ago, has not started{why}", e.named()),
            )
        });
        if let Some(owed) = line.owed(Move::Cut, now, &b)
            && owed.stalled(stall)
            && cuts
            && line.cut_failed.is_none()
            // Held for an issue a person moves: doctor's `cuts_held` names it.
            && line.cuts_held.is_none()
            // Another host's to make: its own finding, past the formula bound, says so.
            && line.left.is_none()
            && !runs(Move::Cut)
            && !queued.as_ref().is_some_and(|(waits, _)| *waits)
        {
            let runs = queued.map_or(format!("no cut runs{head}"), |(_, what)| what);
            f.push(overdue(
                format!("uncut:{checkout}"),
                format!(
                    "{checkout}: what landed {} min ago is promoted and not cut, past the cut bound of {} min",
                    minutes(now - owed.since),
                    minutes(owed.bound)
                ),
                runs,
                format!("{UNQUEUE}; then the next tick cuts, or `factorium cut {checkout}` cuts now"),
            ));
        }
    }
}
