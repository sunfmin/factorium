//! The proving line's three moves: a landing merges a worker's branch onto
//! the proving tip and pushes it once the fast gate is green; a promotion
//! fast-forwards the base branch to the proving tip once its gate is green —
//! the slow steps alone on a tip a landing gated green, else the fast gate
//! then the slow steps; a cut makes a version from the base tip ([`cut`]). Each push
//! requires the tip it read. Each runs in a work dir of its own, removed
//! when it ends ([`crate::workdir`]). The daemon runs every heavy step of a move — a
//! landing's merge and fast gate, a promotion's slow gate, a cut's steps — beside its
//! ticks ([`Moving`]), so no tick waits for one (factorium#231): the next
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
mod findings;
mod moves;
mod mutants;
mod push;
mod stack;

pub(crate) use cut::Finishing as CutFinishing;
pub(crate) use fetch::Fetched;
use moves::{Doing, Phase, Ticket};
pub(crate) use moves::{Flight, held, in_flight};
pub(crate) use mutants::Listing;
pub(crate) use push::{PromotionPush, StackPush};
pub(crate) use stack::Merging;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Step, Steps};
use factorium_domain::declared::Gating;
use factorium_domain::heavy::Ends;
use factorium_domain::line::{self, Due, Lines, Move, NotDue};
use factorium_domain::line_id;
use factorium_domain::outbox::Sender;
use factorium_domain::settings::{Setting, Settings};
use factorium_domain::stack::{Stacks, stack_id};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{self as w, Workers};
use factorium_host::{Git, Lag, NoMerge};
use factum::Uuid;
use serde_json::{Value, json};

use crate::daemon::contained;
use crate::gate::{At, Gated};
use crate::heavy::{Done, OnEnded, Took};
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

/// A move that took this long, ms, or longer is named in the tick's `moves`: a slow tick names
/// its cause.
const MOVE_KEPT_MS: i64 = 100;

/// What one move did, or why it did not run now.
pub(crate) type Did = Result<Value, String>;

/// What a move's heavy turn ran, or why the move does not finish this tick.
fn ran<T>(took: Took<T>) -> Result<T, String> {
    match took {
        Took::Ran(t) => Ok(t),
        Took::Waits => Err("waits its turn in the heavy-command queue".into()),
        Took::Beside => Err("runs beside the ticks: the tick that finds it ended finishes it".into()),
    }
}

/// A line's move whose heavy turn is its gate, a landing or a promotion, of `checkout`, in the
/// work dir `dir`: what it gates (`rev`, as `gating` says), and what is left to do once its gate
/// answered. The same whether its gate is waited on (by hand, or green already) or runs beside
/// the daemon's ticks: [`App::gate_move`] starts it, [`App::gate_finish`] is its one end.
#[derive(Clone)]
pub(crate) struct Moving {
    checkout: String,
    dir: std::path::PathBuf,
    backend: String,
    rev: String,
    gating: Gating,
    then: Then,
}

impl OnEnded for Moving {
    fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

impl Moving {
    /// The kind of job it is.
    fn kind(&self) -> LineDir {
        match &self.then {
            Then::Land { .. } => LineDir::Landing,
            Then::Promote { .. } => LineDir::Promotion,
        }
    }

    /// The worker it lands, if it is a landing.
    fn lands(&self) -> Option<Uuid> {
        match &self.then {
            Then::Land { layer } => Some(layer.worker),
            Then::Promote { .. } => None,
        }
    }
}

#[derive(Clone)]
enum Then {
    /// The stacked landing of a worker's branch, merged in the work dir.
    Land { layer: factorium_domain::stack::Layer },
    /// The promotion of the move's `rev`; its lock is its [`Ticket`].
    Promote { of: Promoting },
}

/// A promotion of `rev`, the proving tip or the base moved outside factorium merged onto it
/// (`merged`), over the `base` it read. `by_hand`: asked for by hand, which leaves its cut to one
/// by hand ([`line::Line`]).
#[derive(Clone)]
struct Promoting {
    base: String,
    by_hand: bool,
    merged: Option<MergedBase>,
}

/// A base moved outside factorium, merged onto the proving tip in a promotion's work dir: what
/// the promotion records of it, the records the merge took from proving's copy (rewritten by its
/// gate and amended into it as a landing's are), and its message.
#[derive(Clone)]
struct MergedBase {
    merged: line::Merged,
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

/// How a move's gate ended: answered as it was asked (waited on, or green already), or its
/// steps beside the ticks ran so, or were ended before.
enum GateEnded {
    Answered(Gated),
    Beside(Result<Done, Ends>),
}

impl App {
    /// The tick's pass over the lines: first the fetch of each checkout whose line has work, all
    /// at once ([`fetch`]); then each move that ran beside the ticks
    /// and ended, finished; each checkout's landing stack, then each one's
    /// promotion and cut as its line says each is due, but none of a kind
    /// whose move of that checkout runs on ([`App::runs`]); then its local base following origin's
    /// as last fetched, whatever left it behind. Answers what landed, what else moved, each
    /// fetch, and each move that took [`MOVE_KEPT_MS`] or more. `live`: the pass's live
    /// workers, read again here once the landings changed them. A move that fails is its checkout's
    /// outcome alone ([`contained`]): every other goes on.
    pub(crate) async fn lines(
        &self,
        checkouts: &[Checkout],
        live: &mut Vec<WorkerRow>,
        settings: &Settings,
    ) -> Answer<Pass> {
        let fetched = self.fetch_lines(checkouts, live).await?;
        let listed = self.listings_ended();
        let (mut landed, mut lines, mut moves) = (Vec::new(), Vec::new(), Steps::at(self.now()));
        let mut failed = Vec::new();
        for (moving, ended) in self.beside::<Moving>(|_| true, false).await? {
            let (kind, checkout) = (moving.kind(), moving.checkout.clone());
            let what = format!("finishing the {} of {checkout}", kind.name());
            let promotes = kind == LineDir::Promotion;
            let ticket = promotes.then(|| self.move_gated(&checkout, Move::Promote)).flatten();
            let mut part = |part: &str| moves.ended(&format!("{what}: {part}"), self.now());
            let did = self.gate_finish(moving, GateEnded::Beside(ended), ticket, &mut part).await;
            lines.extend(contained(&mut failed, kind, &checkout, did)?.and_then(Did::ok));
        }
        for (cutting, ended) in self.beside::<cut::Cutting>(|_| true, false).await? {
            let checkout = cutting.checkout.clone();
            let what = format!("finishing the cut of {checkout}");
            let ticket = self.move_gated(&checkout, Move::Cut);
            let mut part = |part: &str| moves.ended(&format!("{what}: {part}"), self.now());
            let did = self.cut_finish(cutting, ended.map(|d| d.rans), ticket, &mut part).await;
            lines.extend(contained(&mut failed, LineDir::Cut, &checkout, did)?.and_then(Did::ok));
        }
        self.cuts_finished(&mut lines, &mut failed).await?;
        moves.ended("the cuts finished", self.now());
        self.promotions_pushed(&mut lines, &mut failed).await?;
        moves.ended("the promotions pushed", self.now());
        for c in checkouts {
            let did = self.landings(c, live, &mut landed, settings).await;
            contained(&mut failed, LineDir::Landing, &c.name, did)?;
            moves.ended(&format!("the landings of {}", c.name), self.now());
        }
        // Read again: the landings ended the workers that landed and sent back to work those
        // red; the landings waiting their turn and a checkout's idleness are judged by what is left.
        *live = self.live_workers().await?;
        // Once proving moved: a landing not stacked that no longer merges onto the tip leaves the line.
        for c in checkouts {
            let did = self.check_waiting(c, live, &mut landed).await;
            contained(&mut failed, LineDir::Landing, &c.name, did)?;
        }
        moves.ended("the landings waiting their turn", self.now());
        for c in checkouts {
            for (mv, kind) in [(Move::Promote, LineDir::Promotion), (Move::Cut, LineDir::Cut)] {
                if !self.runs(&c.name, mv) {
                    let did = self.carry(c, mv, false, live, settings).await;
                    lines.extend(contained(&mut failed, kind, &c.name, did)?.and_then(Did::ok));
                }
                moves.ended(&format!("the {} of {}", kind.name(), c.name), self.now());
            }
            lines.extend(follow_base(c, &self.host.git(&c.path), &c.fetched_base()));
        }
        self.listings_unread(&listed);
        let moves = moves.all.into_iter().filter(|m| m.ms >= MOVE_KEPT_MS).collect();
        Ok(Pass { landed, lines, failed, fetched, moves })
    }

    /// Gates `moving` of `c` and, once its gate answered, finishes it ([`App::gate_finish`]): now, when
    /// it is `waited` on or its tree is green already; else its gate runs beside the ticks, and the
    /// tick that finds it ended finishes it. `bound_at`: when the move falls due however busy.
    /// `ticket`: a promotion's, handed to the ticks while its gate runs beside them.
    async fn gate_move(
        &self,
        c: &Checkout,
        moving: Moving,
        (bound_at, waited): (Option<i64>, bool),
        mut ticket: Option<Ticket>,
        settings: &Settings,
    ) -> Answer<Did> {
        let here = self.host.git(&c.path).at(&moving.dir);
        let rev = &moving.rev;
        let at = if waited {
            if let Some(t) = &mut ticket {
                t.at(Phase::Gating, self.now());
            }
            At::Commit { rev, bound_at }
        } else {
            At::Beside { rev, bound_at, lands: moving.lands(), of: Box::new(moving.clone()) }
        };
        // Boxed, each: inline in a tick's pass, they would outgrow a thread's stack.
        let took = Box::pin(self.gate(&c.name, &here, at, moving.gating.clone(), settings)).await?;
        if let Took::Beside = took
            && let Some(t) = ticket.take()
        {
            self.move_beside(t, Doing::gating());
        }
        match ran(took) {
            Ok(gated) => Box::pin(self.gate_finish(moving, GateEnded::Answered(gated), ticket, &mut |_| ())).await,
            Err(why) => Ok(Err(why)),
        }
    }

    /// The one end of a landing or a promotion, its gate `ended` so: a landing's layer recorded
    /// green or red ([`App::layer_gated`]); a promotion recorded red, or the base fast-forwarded
    /// ([`App::promote_gated`]), its `ticket` held until it is recorded. Its work dir goes either
    /// way ([`App::work_dir_ending`]). Each part, as it ends, is told to `parts`.
    async fn gate_finish(
        &self,
        moving: Moving,
        ended: GateEnded,
        ticket: Option<Ticket>,
        parts: &mut (dyn FnMut(&str) + Send),
    ) -> Answer<Did> {
        let (kind, dir, checkout) = (moving.kind(), moving.dir.clone(), moving.checkout.clone());
        let backend = moving.backend.clone();
        let did = self.gate_ended(moving, ended, ticket).await;
        parts("its gate's record");
        let _ = self.work_dir_ending(&backend, kind, &checkout, &dir, parts);
        did
    }

    async fn gate_ended(&self, moving: Moving, ended: GateEnded, ticket: Option<Ticket>) -> Answer<Did> {
        let c = self.checkout(&moving.checkout).await?;
        let here = self.host.git(&c.path).at(&moving.dir);
        let gated = match ended {
            GateEnded::Answered(gated) => Ok(gated),
            // An install's red is no verdict on the tree: nothing is recorded, and it is gated again.
            GateEnded::Beside(Ok(done)) => match self.spoilt(&here.dir, &done) {
                Some(why) => Err(why),
                None => Ok(self.gate_ran(&c.name, &here, &moving.rev, false, moving.gating.kind(), done).await?),
            },
            GateEnded::Beside(Err(ends)) => Err(ends.to_string()),
        };
        match moving.then {
            Then::Land { layer } => {
                self.layer_gated(&c, &here, layer, gated).await?;
                Ok(Err("a stacked landing's gate ended: it lands with the stack".to_string()))
            }
            Then::Promote { of } => match (gated, ticket) {
                (Ok(gated), Some(t)) => {
                    self.promote_gated(&c, &here, moving.rev, (of, t), (moving.gating, gated)).await
                }
                (Ok(_), None) => Ok(Err(format!("a promotion of {} lost its lock as its gate ran", c.name))),
                (Err(why), _) => Ok(Err(format!("a move of {} ended while it ran: {why}", c.name))),
            },
        }
    }

    /// Carries out `mv` on `c` if its line says it is due now, its `live` workers as they are.
    async fn carry(
        &self,
        c: &Checkout,
        mv: Move,
        by_hand: bool,
        live: &[WorkerRow],
        settings: &Settings,
    ) -> Answer<Did> {
        // One cut of a checkout at a time, across processes: its lock is held from before its
        // line is read, so a cut just recorded by another is seen, until it is recorded.
        let cut_lock = match mv {
            Move::Cut => {
                let who = if by_hand { "`factorium cut`" } else { "the daemon's cut" };
                match self.move_take(&c.name, Move::Cut, who) {
                    Ok(held) => Some(held),
                    Err(why) => return Ok(Err(why)),
                }
            }
            _ => None,
        };
        // An urgent issue's halt (docs/adr/0015-an-urgent-issue-halts-the-host.md) holds no line move: its gate waits in the queue as usual.
        // By hand, a fetch of its own; the daemon's pass fetched before its moves.
        if by_hand {
            self.fetch_now(std::slice::from_ref(c));
        }
        let (l, look, _) = self.line_look(c, by_hand, live, settings).await?;
        let git = self.host.git(&c.path);
        // Past when it falls due, the move goes ahead of workers' waiting heavy entries.
        let bound_at = l.owed(mv, look.now, &look.bounds).map(|o| o.due_at);
        match l.due(mv, &look, || self.tips(c, &git, l.merging.as_deref()))? {
            // A failed cut whose steps hold now is made, without a new cut.
            Err(NotDue::CutFailed { version, why, retry_at }) => {
                let read = self.cut_read_back(c, &version).await?;
                Ok(read.ok_or_else(|| line::why(NotDue::CutFailed { version, why, retry_at })))
            }
            Err(not) => Ok(Err(line::why(not))),
            Ok(Due::Promote(tip)) => self.promote_tip(c, &git, tip, by_hand, bound_at, settings).await,
            Ok(Due::Cut) => self.cut_base(c, by_hand, bound_at, cut_lock.expect("taken for a cut"), settings).await,
        }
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
    /// `bound_at`: when the promotion falls due however busy.
    async fn promote_tip(
        &self,
        c: &Checkout,
        git: &Git,
        tip: String,
        by_hand: bool,
        bound_at: Option<i64>,
        settings: &Settings,
    ) -> Answer<Did> {
        // One promotion of a checkout at a time: a second would share the
        // build cache with the running one's slow gate. Its mutants' listing that ended goes on
        // with its lock; one of another tip is let go.
        let mut listed = if by_hand { None } else { self.move_listed(&c.name) };
        if let Some((_, l)) = listed.take_if(|(_, l)| l.tip != tip || l.backend != settings.backend()) {
            let _ = self.work_dir_done(&l.backend, LineDir::Promotion, &c.name, &l.dir);
        }
        let (ticket, listed) = match listed {
            Some((ticket, l)) => (ticket, Some(l)),
            None => {
                let who = if by_hand { "`factorium promote`" } else { "the daemon's promotion" };
                match self.move_take(&c.name, Move::Promote, &format!("{who} of {tip}")) {
                    Ok(ticket) => (ticket, None),
                    Err(why) => return Ok(Err(why)),
                }
            }
        };
        let base = self.fetched(c, git, &c.base)?;
        // Its mutants first, where slimfit holds them at the base; by hand, whatever they owe.
        let ticket = if by_hand {
            ticket
        } else {
            match self.mutants_first(c, git, &tip, ticket, listed, settings).await? {
                Ok(ticket) => ticket,
                Err(did) => return Ok(did),
            }
        };
        let line = self.state::<Lines>(line_id(&c.name)).await?;
        let mut gating = match line.unpromoted.iter().find(|l| l.commit == tip) {
            Some(l) => Gating::SlowOnly { by: format!("{}#{}", c.name, l.number) },
            None => Gating::Full,
        };
        let here = self.promotion_dir(c, &tip, settings.backend())?;
        let (mut rev, mut merged) = (tip.clone(), None);
        // A base moved outside factorium is merged onto the tip, as a landing merges a branch: one
        // merge commit, conflicts only in the records the gate regenerates taking proving's copy.
        if !git.is_ancestor(&base, &tip) {
            let records = crate::declared_at(&here, &tip)?.gate.regenerated;
            let message = format!("Merge {} (moved outside factorium, {}) into {}", c.base, &base[..7], c.proving);
            let commits = git.commits(&tip, &base).map_err(fail("git"))?;
            let of = line::Merged { base: base.clone(), onto: tip.clone(), commits };
            match here.merge(&base, &message, &records) {
                Ok((sha, regenerated)) => {
                    stack::keep_verdicts(&here, &base, &regenerated)?;
                    (rev, merged, gating) = (sha, Some(MergedBase { merged: of, regenerated, message }), Gating::Full);
                }
                Err(e) => {
                    let _ = self.work_dir_done(settings.backend(), LineDir::Promotion, &c.name, &here.dir);
                    let why = format!(
                        "the base {base} moved outside factorium and does not merge into the proving tip {tip}: {e}; merge it into {} by hand",
                        c.proving
                    );
                    let (checkout, gated, red) = (c.name.clone(), Gating::Full.said(), Some(why.clone()));
                    let promotion = line::Promotion { checkout, tip, base, red, gated, by_hand, merged: Some(of) };
                    self.submit::<line::Promote>(promotion).await?;
                    return Ok(Ok(json!({ "promotion": c.name, "red": why })));
                }
            }
        }
        let then = Then::Promote { of: Promoting { base, by_hand, merged } };
        let moving =
            Moving { checkout: c.name.clone(), dir: here.dir, backend: settings.backend().into(), rev, gating, then };
        self.gate_move(c, moving, (bound_at, by_hand), Some(ticket), settings).await
    }

    /// The work dir of the promotion of `c`'s proving `tip`: its mutants' listing runs there, then
    /// its gate.
    pub(super) fn promotion_dir(&self, c: &Checkout, tip: &str, backend: &str) -> Answer<Git> {
        let short = &tip[..tip.len().min(7)];
        let about = format!(
            "factorium's promotion of {}: its gate run on the proving tip {short}, the base {} moved to it once green.",
            c.name, c.base
        );
        self.work_dir(c, LineDir::Promotion, backend, &format!("{} {short}", c.name), &about, tip)
    }

    /// Promotes `tip` of `c`, `of` says how, as its gate, run as `gating`, says: red, it is
    /// recorded red; green, the base is fast-forwarded to it, pushed beside the daemon's ticks
    /// holding the promotion's `ticket` ([`push`]), by hand waited for. Both say which case ran.
    /// `tip` a base merged onto the proving tip in the work dir `here`: proving is pushed to it
    /// first, requiring the tip it merged onto, its regenerated records amended into it, and the
    /// merge recorded on the line before, so it is promoted again if only proving takes it.
    async fn promote_gated(
        &self,
        c: &Checkout,
        here: &Git,
        mut tip: String,
        (Promoting { base, by_hand, merged }, mut ticket): (Promoting, Ticket),
        (gating, gated): (Gating, Gated),
    ) -> Answer<Did> {
        let said = gating.said();
        let (red, load) = ((!gated.green).then(|| format!("{said}: {}", gated.why())), gated.load);
        let (checkout, gated) = (c.name.clone(), said);
        let of = merged.as_ref().map(|m| m.merged.clone());
        let mut promotion =
            line::Promotion { checkout, tip: tip.clone(), base: base.clone(), red, gated, by_hand, merged: of };
        if let Some(why) = promotion.red.clone() {
            self.submit::<line::Promote>(promotion).await?;
            return Ok(Ok(json!({ "promotion": c.name, "red": why, "load": load })));
        }
        let mut each = Vec::new();
        if let Some(m) = &merged {
            if !m.regenerated.is_empty() {
                let message = format!(
                    "{}\n\nRegenerated by the gate on the merge, from proving's copy: {}",
                    m.message,
                    m.regenerated.join(", ")
                );
                tip = here.amend(&m.regenerated, &message).map_err(fail("git"))?;
                promotion.tip = tip.clone();
            }
            self.submit::<line::RecordMerge>(line::Merge { checkout: c.name.clone(), tip: tip.clone() }).await?;
            each.push((tip.clone(), c.proving.clone(), m.merged.onto.clone()));
        }
        each.push((tip.clone(), c.base.clone(), base));
        let pushing = self.push_promotion(c, (promotion, load), each);
        if by_hand {
            ticket.at(Phase::Pushing, self.now());
            return self.promotion_pushed(pushing).await;
        }
        self.move_beside(ticket, Doing::Pushing(pushing));
        Ok(Err("its pushes run beside the ticks: the tick that finds them ended records it".into()))
    }

    /// `factorium promote`: promotes now, whatever the bound or a red tip says.
    pub async fn promote(&self, checkout: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        let live = self.live_workers().await?;
        Ok(self
            .carry(&c, Move::Promote, true, &live, &self.settings().await?)
            .await?
            .unwrap_or_else(|why| json!({ "promoted": null, "why": why })))
    }

    /// `factorium cut`: cuts now, whatever the bound or a failed cut says.
    pub async fn cut(&self, checkout: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        let live = self.live_workers().await?;
        Ok(self
            .carry(&c, Move::Cut, true, &live, &self.settings().await?)
            .await?
            .unwrap_or_else(|why| json!({ "cut": null, "why": why })))
    }
}
