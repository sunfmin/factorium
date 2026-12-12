//! The proving line's three moves: a landing merges a worker's branch onto
//! the proving tip and pushes it once the fast gate is green; a promotion
//! fast-forwards the base branch to the proving tip once its gate is green —
//! the slow steps alone on a tip a landing gated green, else the fast gate
//! then the slow steps; a cut makes a version from the base tip ([`cut`]). Each push
//! requires the tip it read. Each runs in a work dir of its own, removed
//! when it ends ([`crate::workdir`]). The daemon runs every heavy step of a move — a
//! landing's merge and fast gate, a promotion's slow gate, a cut's steps — beside its
//! ticks ([`moves`], [`stack`]), so no tick waits for one (factorium#231): the next
//! tick finds how they ended and finishes the move. A checkout's moves run apart: its landings
//! stack, their gates at once as the queue has room ([`stack`],
//! docs/adr/0019-stacked-landing-gates.md); no promotion while a promotion runs, no cut while a
//! cut runs or its binary is proven, across processes too: a promotion and a cut each hold a
//! lock of their checkout while they run; landings go on while a promotion's gate or a cut's
//! steps run. They write different refs
//! (proving, the base, a tag) from work dirs of their own, and each push requires the tip it
//! read, so none needs another held; a landing line held behind them was most of the wait
//! between landings (docs/adr/0018-a-checkout-s-moves-run-apart.md). A landing waiting its turn
//! is checked for its merge onto the proving tip on the tick after `done`, and again each time
//! its branch or the tip moves: one that does not merge is red then, not at its turn
//! (factorium#307).
mod cut;
mod fetch;
mod moves;
mod mutants;
mod push;
mod stack;

pub(crate) use fetch::Fetched;
pub(crate) use moves::{Flight, in_flight};
use moves::{Progress, Record, Stage};
pub(crate) use push::StackPush;
pub(crate) use stack::Merging;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Step, Steps};
use factorium_domain::declared::Gating;
use factorium_domain::doctor::Stuck;
use factorium_domain::line::{self, Lines, Move};
use factorium_domain::line_id;
use factorium_domain::outbox::Sender;
use factorium_domain::settings::Setting;
use factorium_domain::stack::{Stacks, stack_id};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{self as w, Workers};
use factorium_host::{Git, Lag, NoMerge};
use factum::Uuid;
use serde_json::{Value, json};

use crate::daemon::contained;
use crate::gate::Gated;
use crate::{Answer, App, LineDir, Want, fail};

/// Fast-forwards the checkout's local base to `tip`, never further, where
/// nothing of it is lost; answers what it did, if it moved or failed.
fn follow_base(c: &Checkout, git: &Git, tip: &str) -> Option<Value> {
    match git.follow(&c.base, tip) {
        Ok(Lag::Behind(n)) => Some(json!({ "base": c.name, "fast_forwarded": n })),
        Ok(_) => None,
        Err(e) => Some(json!({ "base": c.name, "error": e })),
    }
}

/// The checkout's local base, where it cannot follow origin's as last fetched.
pub(crate) fn stuck_base(c: &Checkout, git: &Git) -> Option<Stuck> {
    let (behind, ours, dirty) = match git.lag(&c.base, &c.fetched_base()).ok()? {
        Lag::Diverged { behind, ours } => (behind, ours, false),
        Lag::Dirty { behind } => (behind, 0, true),
        Lag::Even | Lag::Behind(_) => return None,
    };
    Some(Stuck { base: c.base.clone(), path: c.path.clone(), behind, ours, dirty })
}

/// A move that took this long, ms, or longer is named in the tick's `moves`: a slow tick names
/// its cause.
const MOVE_KEPT_MS: i64 = 100;

/// What to gate and push, including any merge of a base moved outside factorium.
#[derive(Clone)]
struct Promoting {
    promotion: line::Promotion,
    gating: Gating,
    merged: Option<MergedBase>,
}

/// A base moved outside factorium, merged onto the proving tip in a promotion's work dir: what
/// the promotion records of it, the records the merge took from proving's copy (rewritten by its
/// gate and amended into it as a landing's are), and its message.
#[derive(Clone)]
struct MergedBase {
    regenerated: Vec<String>,
    message: String,
}

/// What the tick's pass over the lines did ([`App::lines`]).
pub(crate) struct Pass {
    /// What landed, or left the line.
    pub landed: Vec<Value>,
    /// Every other move that finished, was carried or failed, and each base that followed.
    pub lines: Vec<Value>,
    /// Each checkout's move that failed, and why: the pass went on without it.
    pub failed: Vec<Failed>,
    /// Each checkout's fetch, with its ms.
    pub fetched: Vec<Fetched>,
    /// Each move that took [`MOVE_KEPT_MS`] or more, with its ms, in order.
    pub moves: Vec<Step>,
}

impl App {
    /// Fetch once, advance existing flights, land, then carry what is due on the new tips.
    pub(crate) async fn lines(&self, checkouts: &[Checkout], live: &mut Vec<WorkerRow>) -> Answer<Pass> {
        let fetched = self.fetch_lines(checkouts, live).await?;
        let (mut landed, mut moves) = (Vec::new(), Steps::at(self.now()));
        let mut flights = Box::pin(self.advance_flights(live, &mut moves)).await?;
        let failed = &mut flights.failed;
        Box::pin(self.landing_gates(failed, &mut moves)).await?;
        for c in checkouts {
            let did = self.landings(c, live, &mut landed).await;
            contained(failed, LineDir::Landing, &c.name, did)?;
            moves.ended(&format!("the landings of {}", c.name), self.now());
        }
        // Read again: the landings ended the workers that landed and sent back to work those
        // red; the landings waiting their turn and a checkout's idleness are judged by what is left.
        *live = self.live_workers().await?;
        // Once proving moved: a landing not stacked that no longer merges onto the tip leaves the line.
        for c in checkouts {
            let did = self.check_waiting(c, live, &mut landed).await;
            contained(failed, LineDir::Landing, &c.name, did)?;
        }
        moves.ended("the landings waiting their turn", self.now());
        for c in checkouts {
            self.carry_due(c, live, &mut flights, &mut moves).await?;
            flights.lines.extend(follow_base(c, &self.host.git(&c.path), &c.fetched_base()));
        }
        let moves = moves.all.into_iter().filter(|m| m.ms >= MOVE_KEPT_MS).collect();
        Ok(Pass { landed, lines: flights.lines, failed: flights.failed, fetched, moves })
    }

    /// Checks each landing of `c` that waits its turn (asked, not in its stack)
    /// for its merge onto its proving tip, unless its branch and the tip are as when
    /// it last merged: red now, each that does not merge (factorium#307), added to `reds`. Those
    /// asking among `live`.
    async fn check_waiting(&self, c: &Checkout, live: &[WorkerRow], reds: &mut Vec<Value>) -> Answer<()> {
        let asks = live.iter().filter(|w| w.checkout == c.name && w.state.status == w::Status::Landing);
        let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
        // One being stacked beside the ticks is checked by its merge there.
        let mut waiting = asks.filter(|a| stack.of(a.worker).is_none() && !self.merging(a.worker)).peekable();
        if waiting.peek().is_none() {
            return Ok(());
        }
        let git = self.host.git(&c.path);
        // While a push of its stack runs beside the ticks, the tip it requires: the fetch, or
        // the push itself, may show the tip it moved before a tick recorded what it landed,
        // and a red against that would be told ahead of that landing.
        let fetched = self.fetched(c, &git, &c.proving)?;
        let tip = self.stack_pushing_from(&c.name).unwrap_or(fetched);
        let records = crate::declared_at(&git, &tip)?.gate.regenerated;
        for worker in waiting.map(|a| a.worker) {
            let wk = self.state::<Workers>(worker).await?;
            let Some(st) = wk.started.as_ref() else { continue };
            let head = git.sha(&st.branch).map_err(fail("git"))?;
            let at = (tip.clone(), head);
            if self.memory.lock().unwrap().merges.get(&worker) == Some(&at) {
                continue;
            }
            match git.merges(&tip, &st.branch, &records) {
                Ok(()) => {
                    self.submit::<w::NoteMergeChecked>(w::Checked { worker, tip: tip.clone() }).await?;
                    self.memory.lock().unwrap().merges.insert(worker, at);
                }
                Err(e) => reds.push(self.not_merging(&git, worker, &wk, &tip, e).await?),
            }
        }
        Ok(())
    }

    /// The red of `worker`, `wk`, whose branch does not merge onto the proving `tip` of the
    /// checkout `git`, and `e` says why: told as for a first red when proving moved since the
    /// last red's tip, which the branch now holds (factorium#171).
    pub(super) async fn not_merging(
        &self,
        git: &Git,
        worker: Uuid,
        wk: &w::Worker,
        tip: &str,
        e: NoMerge,
    ) -> Answer<Value> {
        let branch = wk.started.as_ref().map(|st| st.branch.as_str()).unwrap_or_default();
        let moved =
            wk.red_tip.as_deref().filter(|p1| *p1 != tip && git.is_ancestor(p1, tip) && git.is_ancestor(p1, branch));
        let since = match moved.map(|p1| (p1, git.landings(p1, tip))) {
            Some((p1, Ok(landed))) => format!(" Proving moved since {p1}: {}.", landed.join("; ")),
            _ => String::new(),
        };
        let why = format!(
            "your branch does not merge onto the proving tip {tip}: {e}.{since} Merge or rebase onto it and resolve."
        );
        let moved_max = self.settings().await?.get(Setting::MovedRedsMax) as u32;
        let (kind, files, tip, moved) = (w::RedKind::NoMerge, e.files, Some(tip.to_string()), moved.is_some());
        self.red(w::Red { worker, why, kind, files, tip, moved, moved_max }).await
    }

    pub(super) async fn red(&self, red: w::Red) -> Answer<Value> {
        let (worker, why) = (red.worker, red.why.clone());
        self.submit::<w::RedLanding>(red).await?;
        let wk = self.state::<Workers>(worker).await?;
        // A red that does not reach it sends it to the watch at once, not after its silence.
        if let Some(live) = self.live_or_none(worker, Want::Working).await? {
            let text = format!("your landing was red. {why}\nFix it, commit, and run `factorium worker done` again.");
            self.tell(&live.session, Sender::Factorium, &text, false).await?;
        }
        Ok(json!({ "worker": worker, "red": why, "status": wk.status }))
    }

    /// Promotes the proving `tip` of `c`: its gate, then the base fast-forwarded to it. The tip
    /// a green landing pushed (its record names it) runs the slow steps alone, none when the
    /// checkout declares none; any other, the fast gate then the slow steps (docs/adr/0012-the-line-gate-landing-promotion-cut.md).
    /// A base that is not an ancestor of the tip moved outside factorium: it is merged onto the
    /// tip first, and the merge is what is gated, as any other tip; one that does not merge is red
    /// (docs/adr/0034-every-checkout-has-a-proving-branch-and-factorium-alone-moves-its-base.md).
    async fn prepare_promotion(&self, c: &Checkout, here: &Git, mut promotion: line::Promotion) -> Answer<Stage> {
        let git = self.host.git(&c.path);
        let (tip, base) = (&promotion.tip, &promotion.base);
        let line = self.state::<Lines>(line_id(&c.name)).await?;
        let mut gating = match line.unpromoted.iter().find(|l| &l.commit == tip) {
            Some(l) => Gating::SlowOnly { by: format!("{}#{}", c.name, l.number) },
            None => Gating::Full,
        };
        let mut merged = None;
        // A base moved outside factorium is merged onto the tip, as a landing merges a branch: one
        // merge commit, conflicts only in the records the gate regenerates taking proving's copy.
        if !git.is_ancestor(base, tip) {
            let records = crate::declared_at(here, tip)?.gate.regenerated;
            let message = format!("Merge {} (moved outside factorium, {}) into {}", c.base, &base[..7], c.proving);
            let commits = git.commits(tip, base).map_err(fail("git"))?;
            promotion.merged = Some(line::Merged { base: base.clone(), onto: tip.clone(), commits });
            match here.merge(base, &message, &records) {
                Ok((sha, regenerated)) => {
                    stack::keep_verdicts(here, base, &regenerated)?;
                    (promotion.tip, merged, gating) = (sha, Some(MergedBase { regenerated, message }), Gating::Full);
                }
                Err(e) => {
                    let why = format!(
                        "the base {base} moved outside factorium and does not merge into the proving tip {tip}: {e}; merge it into {} by hand",
                        c.proving
                    );
                    promotion.red = Some(why.clone());
                    promotion.gated = Gating::Full.said();
                    return Ok(Stage::Record(Record::Red(promotion, json!({ "promotion": c.name, "red": why }))));
                }
            }
        }
        promotion.gated = gating.said();
        Ok(Stage::Promote(Promoting { promotion, gating, merged }))
    }

    /// The work dir of the promotion of `c`'s proving `tip`: its mutants' listing runs there, then
    /// its gate.
    pub(super) fn promotion_dir(&self, c: &Checkout, tip: &str) -> Answer<Git> {
        let short = &tip[..tip.len().min(7)];
        let about = format!(
            "factorium's promotion of {}: its gate run on the proving tip {short}, the base {} moved to it once green.",
            c.name, c.base
        );
        self.work_dir(c, LineDir::Promotion, 0, &format!("{} {short}", c.name), &about, tip)
    }

    /// A merged base goes to proving first. Record the merge before pushing so it is
    /// promoted again if only proving takes it.
    async fn promote_gated(&self, c: &Checkout, here: &Git, of: Promoting, gated: Gated) -> Answer<Stage> {
        let Promoting { mut promotion, merged, .. } = of;
        let load = gated.load;
        if !gated.green {
            let why = format!("{}: {}", promotion.gated, gated.why());
            promotion.red = Some(why.clone());
            return Ok(Stage::Record(Record::Red(promotion, json!({ "promotion": c.name, "red": why, "load": load }))));
        }
        let tip = &mut promotion.tip;
        let mut each = Vec::new();
        if let Some(m) = &merged {
            if !m.regenerated.is_empty() {
                let message = format!(
                    "{}\n\nRegenerated by the gate on the merge, from proving's copy: {}",
                    m.message,
                    m.regenerated.join(", ")
                );
                *tip = here.amend(&m.regenerated, &message).map_err(fail("git"))?;
            }
            self.submit::<line::RecordMerge>(line::Merge { checkout: c.name.clone(), tip: tip.clone() }).await?;
            each.push((tip.clone(), c.proving.clone(), promotion.merged.as_ref().expect("merged base").onto.clone()));
        }
        each.push((tip.clone(), c.base.clone(), promotion.base.clone()));
        Ok(Stage::Pushing(self.push_promotion(c, (promotion, load), each)))
    }

    async fn manual(&self, checkout: &str, mv: Move, key: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        let live = self.live_workers().await?;
        self.fetch_now(std::slice::from_ref(&c));
        match Box::pin(self.carry(&c, mv, true, &live)).await? {
            Progress::Done(did) => Ok(did),
            Progress::Wait(why) => Ok(json!({ (key): null, "why": why })),
            Progress::Running => unreachable!("a manual move waits for every phase"),
        }
    }

    /// Promotes now, whatever the bound or a red tip says.
    pub async fn promote(&self, checkout: &str) -> Answer {
        self.manual(checkout, Move::Promote, "promoted").await
    }

    /// Cuts now, whatever the bound or a failed cut says.
    pub async fn cut(&self, checkout: &str) -> Answer {
        self.manual(checkout, Move::Cut, "cut").await
    }
}
