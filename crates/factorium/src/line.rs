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
mod findings;
mod moves;
mod stack;

pub(crate) use cut::ReadingBack;
pub(crate) use fetch::{Fetched, Fetching};
pub(crate) use moves::{Flight, in_flight};
use moves::{Progress, Record, Stage};
pub(crate) use stack::{MergeChecks, Merging, StackPush};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Step, Steps};
use factorium_domain::declared::{self, Gating};
use factorium_domain::heavy::Loads;
use factorium_domain::line::{self, Lines, Move};
use factorium_domain::push::Pusher;
use factorium_domain::settings::Settings;
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker as w;
use factorium_domain::{line_id, mutants, worker_id};
use factorium_host::{Git, Lag, Rolesmith};
use serde_json::{Value, json};

use crate::beside::Task;
use crate::gate::Gated;
use crate::needs::sync_global;
use crate::workdir::{BaseMerge, Merge, Wanted};
use crate::{Answer, App, LineDir, Refusal, fail};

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

/// What the subject of a promotion's merge of a base moved outside factorium says after
/// `Merge <base> `: the base's commit and the proving branch follow.
const MOVED_BASE: &str = "(moved outside factorium, ";

/// Whether the commit `sha` in `git`, its `subject` as given, is a promotion's merge of a base
/// moved outside factorium that can be made again: so named, and a merge of two commits found
/// elsewhere (neither among `own`, the commits found nowhere else). A person's commit so named
/// is no merge, or merges one of their own.
pub(crate) fn moved_base_merge(git: &Git, sha: &str, subject: &str, own: &[&str]) -> bool {
    let named = subject.strip_prefix("Merge ").is_some_and(|s| s.contains(MOVED_BASE));
    named && git.parents(sha).is_ok_and(|p| p.len() == 2 && p.iter().all(|p| !own.contains(&p.as_str())))
}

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

/// The pushes of a green promotion running beside the ticks, its gate's `load` kept for what it
/// answers; the flight holds the lock until it is recorded. A library's pushes are followed by
/// the global sync.
struct PromotionPush {
    promotion: line::Promotion,
    load: Option<Loads>,
    end: Task<Result<Synced, String>>,
}

/// How the global sync (`rolesmith source update && rolesmith sync --global`) a move ran ended:
/// `None`, the move ran none. A cut that installed a formula runs one (its tap moved), and so
/// does the promotion of a rolesmith library (its roles or `global.md` moved): those are the
/// moments a new tool or role appears. Its failure fails neither move.
type Synced = Option<Result<(), String>>;

/// What the tick's pass over the lines did ([`App::lines`]).
pub(crate) struct Pass {
    /// What landed, or left the line.
    pub landed: Vec<Value>,
    /// Every other move that finished, was carried or failed, and each base that followed.
    pub lines: Vec<Value>,
    /// Each checkout's move that failed, and why: the pass went on without it.
    pub failed: Vec<Failed>,
    /// Each checkout a stacking or push of which ended well.
    pub stacked: Vec<String>,
    /// Each checkout's fetch, with its ms.
    pub fetched: Vec<Fetched>,
    /// Each move, and each part of the pass around them, that took [`MOVE_KEPT_MS`] or more, with its ms, in order.
    pub moves: Vec<Step>,
}

impl App {
    /// Collect and start fetches, advance existing flights, land, then carry what is due on the new tips.
    pub(crate) async fn lines(
        &self,
        checkouts: &[Checkout],
        live: &mut Vec<WorkerRow>,
        settings: &Settings,
    ) -> Answer<Pass> {
        let mut flights = moves::Flights::default();
        let mut moves = Steps::at(self.now());
        let fetched = self.fetch_lines(checkouts, live, &mut flights, &mut moves).await?;
        // Skipped while it fetches, a checkout is not judged this tick: what it asked keeps its place.
        for c in checkouts.iter().filter(|c| self.fetching(&c.name)) {
            self.still_asked(|a| a.line().is_some_and(|(of, _)| of == c.name)).await?;
        }
        self.rejoin_releases(checkouts, &mut flights).await?;
        Box::pin(self.advance_flights(live, &mut moves, &mut flights, settings)).await?;
        self.advance_read_backs(&mut moves, &mut flights).await?;
        let landed = Box::pin(self.landings(checkouts, live, &mut flights, &mut moves, settings)).await?;
        for c in checkouts.iter().filter(|c| !self.fetching(&c.name)) {
            self.carry_due(c, live, &mut flights, &mut moves, settings).await?;
            flights.lines.extend(follow_base(c, &self.host.git(&c.path), &c.fetched_base()));
            moves.ended(&format!("following the base of {}", c.name), self.now());
        }
        let moves = moves.all.into_iter().filter(|m| m.ms >= MOVE_KEPT_MS).collect();
        Ok(Pass { landed, lines: flights.lines, failed: flights.failed, stacked: flights.stacked, fetched, moves })
    }

    /// What `c`'s line holds and what the app sees of it, its workers among `live`, those being started and those among `live`, for the line
    /// to judge, with each of them as seen.
    async fn line_look(
        &self,
        c: &Checkout,
        by_hand: bool,
        live: &[WorkerRow],
        settings: &Settings,
    ) -> Answer<(line::Line, line::Look, Vec<line::Seen>)> {
        let l = self.state::<Lines>(line_id(&c.name)).await?;
        let mut workers = Vec::new();
        for w in live.iter().filter(|w| w.checkout == c.name) {
            let urgent = w.state.status == w::Status::Landing && self.issue(&w.checkout, w.number).await?.urgent;
            workers.push(line::Seen { worker: w.worker, number: w.number, status: w.state.status, urgent });
        }
        // One being started keeps the checkout busy, as it will at work.
        for (i, _) in self.starting(live).await?.into_iter().filter(|(i, _)| i.checkout == c.name) {
            let worker = i.worker.unwrap_or_else(|| worker_id(&c.name, i.number, i.attempts + 1));
            workers.push(line::Seen { worker, number: i.number, status: w::Status::Working, urgent: false });
        }
        let look = line::look(self.now(), settings, &workers, by_hand);
        Ok((l, look, workers))
    }

    /// Promotes the proving `tip` of `c`: its gate, then the base fast-forwarded to it. The tip
    /// a green landing pushed (its record names it) runs the slow steps alone, none when the
    /// checkout declares none; any other, the fast gate then the slow steps (docs/adr/0012-the-line-gate-landing-promotion-cut.md).
    /// A base that is not an ancestor of the tip moved outside factorium: it is merged onto the
    /// tip first, and the merge is what is gated, as any other tip; one that does not merge is red
    /// (docs/adr/0034-every-checkout-has-a-proving-branch-and-factorium-alone-moves-its-base.md).
    /// Answers what to gate, and the work dir it is gated in, the merge asked for there.
    async fn prepare_promotion(&self, c: &Checkout, mut promotion: line::Promotion) -> Answer<(Promoting, Wanted)> {
        let git = self.host.git(&c.path);
        let (tip, base) = (&promotion.tip, &promotion.base);
        let mut wanted = promotion_dir(c, tip);
        let line = self.state::<Lines>(line_id(&c.name)).await?;
        let mut gating = match line.unpromoted.iter().find(|l| &l.commit == tip) {
            Some(l) => Gating::SlowOnly { by: format!("{}#{}", c.name, l.number) },
            None => {
                promotion.landed = Some(line.unpromoted.partition_point(|l| git.is_ancestor(&l.commit, tip)));
                Gating::Full
            }
        };
        if !git.is_ancestor(base, tip) {
            let records = crate::declared_at(&git, tip)?.gate.regenerated;
            let message = format!("Merge {} {MOVED_BASE}{}) into {}", c.base, &base[..7], c.proving);
            let commits = git.commits(tip, base).map_err(fail("git"))?;
            // Dated as the later of the two.
            let at = git.committed_at(tip).and_then(|t| Ok(t.max(git.committed_at(base)?))).map_err(fail("git"))?;
            promotion.merged = Some(line::Merged { base: base.clone(), onto: tip.clone(), commits });
            wanted.merge = Some(BaseMerge { base: base.clone(), message, records, at });
            gating = Gating::Full;
        }
        promotion.gated = gating.said();
        Ok((Promoting { promotion, gating, merged: None }, wanted))
    }

    /// `p` once its work dir is made as it was `wanted`, a base moved outside factorium `merged` there.
    fn promotion_ready(c: &Checkout, mut p: Promoting, wanted: Wanted, merged: Option<Merge>) -> Stage {
        match (merged, wanted.merge) {
            (Some(Ok((sha, regenerated))), Some(m)) => {
                (p.promotion.tip, p.merged) = (sha, Some(MergedBase { regenerated, message: m.message }));
                Stage::Promote(p)
            }
            (Some(Err(e)), Some(m)) => {
                let why = format!(
                    "the base {} moved outside factorium and does not merge into the proving tip {}: {e}; merge it into {} by hand",
                    m.base, wanted.rev, c.proving
                );
                p.promotion.red = Some(why.clone());
                Stage::Record(Record::Red(p.promotion, json!({ "promotion": c.name, "red": why })))
            }
            _ => Stage::Promote(p),
        }
    }

    /// Record an outside tip or merge before pushing so a lost answer cannot lose its cut.
    async fn promote_gated(&self, c: &Checkout, here: &Git, of: Promoting, gated: Gated) -> Answer<Stage> {
        let Promoting { mut promotion, merged, gating } = of;
        let load = gated.load;
        if let Some(why) = gated.ended {
            let tip = promotion.merged.as_ref().map_or(&promotion.tip, |m| &m.onto).clone();
            return Ok(Stage::Record(Record::GateEnded(line::GateEnd { checkout: c.name.clone(), tip, why })));
        }
        if !gated.green {
            let why = format!("{}: {}", promotion.gated, gated.why());
            promotion.red = Some(why.clone());
            return Ok(Stage::Record(Record::Red(promotion, json!({ "promotion": c.name, "red": why, "load": load }))));
        }
        let tip = &mut promotion.tip;
        let mut each = Vec::new();
        if let Some(m) = &merged {
            *tip = amended(here, tip, &m.message, &m.regenerated, "the gate on the merge, from proving's copy")?;
            each.push((tip.clone(), c.proving.clone(), promotion.merged.as_ref().expect("merged base").onto.clone()));
        }
        if gating == Gating::Full {
            self.submit::<line::RecordMerge>(line::Tip { checkout: c.name.clone(), tip: tip.clone() }).await?;
        }
        each.push((tip.clone(), c.base.clone(), promotion.base.clone()));
        let (git, host) = (self.host.git(&c.path), self.host.clone());
        let library = here.dir.join(Rolesmith::LIBRARY).is_file();
        let end = Task::blocking(move || {
            each.into_iter()
                .try_for_each(|(sha, branch, requiring)| git.push_requiring(&sha, &branch, Some(&requiring)))?;
            Ok(library.then(|| sync_global(host.as_ref())))
        });
        Ok(Stage::Pushing(PromotionPush { promotion, load, end }))
    }

    async fn promotion_pushed(&self, p: PromotionPush) -> Stage {
        let PromotionPush { promotion, load, end } = p;
        match end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
            Err(e) => {
                let refusal = line::Refusal { checkout: promotion.checkout, pusher: Pusher::Promotion, said: e };
                Stage::Record(Record::Refused(refusal))
            }
            Ok(synced) => Stage::Record(Record::Pushed(promotion, load, synced)),
        }
    }

    async fn record_push(&self, promotion: line::Promotion, load: Option<Loads>, synced: Synced) -> Answer {
        let c = self.checkout(&promotion.checkout).await?;
        let (tip, gated, merged) = (promotion.tip.clone(), promotion.gated.clone(), promotion.merged.clone());
        self.submit::<line::Promote>(promotion).await?;
        let local = follow_base(&c, &self.host.git(&c.path), &tip);
        let mut did =
            json!({ "promoted": c.name, "tip": tip, "gated": gated, "merged": merged, "local": local, "load": load });
        self.global_synced(synced, &mut did).await?;
        Ok(did)
    }

    /// Keeps how a move's global sync ended, if it ran one; one that failed is doctor's finding
    /// until one works, and the move's answer names it (`global_sync`).
    async fn global_synced(&self, synced: Synced, did: &mut Value) -> Answer<()> {
        let Some(synced) = synced else { return Ok(()) };
        if let Some(why) = self.record_global_sync(synced).await? {
            did["global_sync"] = json!(why);
        }
        Ok(())
    }

    async fn manual(&self, checkout: &str, mv: Move, key: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        let live = self.live_workers().await?;
        if self.fetch_now(&c) && mv == Move::Promote {
            self.clear_reached_red(&c).await?;
        }
        match Box::pin(self.carry(&c, mv, true, &live, &self.settings().await?)).await? {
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

    /// Files the mutants issue of the range `checkout` promoted without one, as the finding
    /// `listing:<checkout>` names it, which ends with it.
    pub async fn issue_add_mutants(&self, checkout: &str) -> Answer {
        let c = self.checkout(checkout).await?;
        let Some(missed) = self.state::<Lines>(line_id(checkout)).await?.unlisted else {
            return Err(Refusal::new("no_range", format!("{checkout} promoted no range without its mutants")));
        };
        let tip = missed.failed.tip.clone();
        let held = self.host.git(&c.path).shown(&tip, "slimfit.toml").and_then(|t| mutants::held_at(&t));
        let target = held.ok_or_else(|| {
            Refusal::new("not_held", format!("{checkout}'s slimfit.toml at {tip} reads no `[check] mutants_target`"))
        })?;
        let number = self.open_issue(mutants::missed(checkout, &c.proving, &target, &missed)).await?;
        self.submit::<line::FileMissed>(line::Missed { checkout: checkout.into(), number, tip }).await?;
        self.issue_show(checkout, number).await
    }
}

/// The work dir of the promotion of `c`'s proving `tip`: its mutants' listing runs there, then
/// its gate.
fn promotion_dir(c: &Checkout, tip: &str) -> Wanted {
    let short = &tip[..tip.len().min(7)];
    let about = format!(
        "factorium's promotion of {}: its gate run on the proving tip {short}, the base {} moved to it once green.",
        c.name, c.base
    );
    let label = format!("{} {short}", c.name);
    Wanted { kind: LineDir::Promotion, label, about, rev: tip.into(), merge: None }
}

/// `merged` with the records of `regenerated` amended into it as `by` rewrote them in `here`, its
/// `message` naming them; `merged` as it is where there are none. Answers the commit.
fn amended(here: &Git, merged: &str, message: &str, regenerated: &[String], by: &str) -> Answer<String> {
    if regenerated.is_empty() {
        return Ok(merged.into());
    }
    let message = format!("{message}\n\nRegenerated by {by}: {}", regenerated.join(", "));
    here.amend(regenerated, &message).map_err(fail("git"))
}

/// Each record of `regenerated` the merge in `here` took from the copy below keeps the verdicts
/// of the merged `head` the gate does not rewrite ([`declared::with_kept`]).
pub(crate) fn keep_verdicts(here: &Git, head: &str, regenerated: &[String]) -> Answer<()> {
    for r in regenerated {
        let path = here.dir.join(r);
        let below = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(kept) = here.shown(head, r).and_then(|branch| declared::with_kept(&below, &branch)) {
            std::fs::write(&path, kept).map_err(|e| fail("write")(format!("{}: {e}", path.display())))?;
        }
    }
    Ok(())
}
