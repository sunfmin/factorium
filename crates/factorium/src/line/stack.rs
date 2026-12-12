//! A checkout's landings, stacked (docs/adr/0019-stacked-landing-gates.md): every worker that
//! asks to land is merged onto the top of its checkout's stack ([`factorium_domain::stack`]),
//! the first onto the proving tip, beside the ticks ([`Merging`]), and its fast gate asks the heavy queue for its turn in a work
//! dir of its own, beside the ticks; the queue's room alone decides how many run at once. Proving
//! moves in one push to the deepest merge whose gate and every gate below it are green, beside the
//! ticks too ([`super::push`]), and each worker in it lands once a tick finds the push answered. A red gate's worker is told once every gate below it is
//! green (a merge stacked on a red one is red with it); the merges above it leave the stack, their
//! gates ended, and are stacked again without it on the next tick. Which layers leave, land,
//! are told or gated again, the stack decides from one look at it each tick; this carries it out.
//! A branch that does not merge onto the top waits while it merges onto the proving tip, and is
//! red as today when it does not.

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Steps};
use factorium_domain::declared::{self, Gating};
use factorium_domain::line::{self, Lines};
use factorium_domain::line_id;
use factorium_domain::settings::Settings;
use factorium_domain::stack::{
    Green, GreenLayer, Layer, LayerSeen, Leave, Leaving, OfLayer, Red, RedLayer, Seen, Stack, StackLanding, Stacking,
    Stacks, Unstack, stack_id,
};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{self as w, Workers};
use factorium_host::{Git, NoMerge};
use factum::Uuid;
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::gate::{At, Gated};
use crate::heavy::{Beside, OnEnded, Took};
use crate::workdir::Dirs;
use crate::{Answer, App, LineDir, fail};

struct Landing {
    checkout: String,
    layer: Layer,
}

impl OnEnded for Landing {
    fn dir(&self) -> &std::path::Path {
        std::path::Path::new(&self.layer.dir)
    }
}

impl App {
    /// The tick's pass over `c`'s landing stack, carried out as the stack decides it from a look
    /// at it ([`factorium_domain::stack::Stack::decide`]): what leaves leaves; what is landable
    /// lands; the red above it is told; each gate that waits its turn asks again; each worker that
    /// asks to land and is not stacked goes on top. Adds each red, and what landed, to `did`. A
    /// stacking that failed is its error, once the rest of the stack was seen to: the gates that
    /// wait their turn ask again, else they would lose their places and their work dirs. Each step's
    /// future is boxed: the tick's would otherwise outgrow a thread's stack.
    pub(super) async fn landings(
        &self,
        c: &Checkout,
        live: &[WorkerRow],
        did: &mut Vec<Value>,
        settings: &Settings,
    ) -> Answer<()> {
        let git = self.host.git(&c.path);
        // What its push beside the ticks landed; while it runs, its stack is let be.
        let before = did.len();
        let (landed, pushing) = self.stack_pushed(c).await?;
        did.extend(landed);
        if pushing {
            return Ok(());
        }
        // What its stacking beside the ticks merged; while it runs, its stack is let be.
        let merged = self.stack_merged(c, &git, did, settings).await;
        if let Ok(true) = merged {
            return Ok(());
        }
        // `live`, read before the push landed any or the stacking told a red, is stale once it
        // did: no asks this pass. One that failed is tried again by the next.
        let live = if did.len() == before && merged.is_ok() { live } else { &[] };
        let (more, asked) = self.stack_pass(c, &git, live, true, settings).await?;
        did.extend(more);
        // A second look, only when this pass asked for a gate: one whose tree is green (or red)
        // already ended as it was asked, and lands (or is told) in this pass, as one that ran
        // beside the ticks does. What it would gate or stack waits for the next tick, so it sees no
        // asks: `live`, read before this pass landed or told any, is stale by now.
        if asked && !self.beside_any::<super::StackPush>(|p| p.checkout == c.name) {
            did.extend(self.stack_pass(c, &git, &[], false, settings).await?.0);
        }
        merged.map(drop)
    }

    /// Looks at `c`'s stack once and carries out what it decides; with `ask`, also its gates and
    /// what it stacks. Answers what it did, and whether it asked for a gate.
    async fn stack_pass(
        &self,
        c: &Checkout,
        git: &Git,
        live: &[WorkerRow],
        ask: bool,
        settings: &Settings,
    ) -> Answer<(Vec<Value>, bool)> {
        let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
        let d = stack.decide(&self.stack_seen(c, git, &stack, live, settings).await?);
        let mut did = Vec::new();
        if let Some(leaving) = &d.leaving {
            self.unstack(&c.name, leaving).await?;
        }
        if let Some(layer) = d.leaving.filter(|l| l.why == Leave::Red).and_then(|mut l| l.layers.pop()) {
            let (worker, (why, kind), files) = (layer.worker, layer.red.expect("red"), layer.regenerated);
            did.push(self.red(w::Red { worker, why, kind, files, tip: None, moved: false, moved_max: 0 }).await?);
        }
        // What lands is pushed beside the ticks: the gates above it are asked for, but nothing is
        // stacked on the tip before it moved.
        let pushing = d.push.is_some();
        if let Some(push) = d.push {
            self.push_stack(c, git, push);
        }
        if !ask {
            return Ok((did, false));
        }
        let asked = !d.gate.is_empty();
        for layer in d.gate {
            Box::pin(self.ask_gate(c, layer, settings)).await?;
        }
        if !d.stack.is_empty() && !pushing {
            self.stack_start(c, git, d.below, d.stack, settings.backend()).await?;
        }
        Ok((did, asked))
    }

    /// What the app sees of `c`'s `stack` and line now, for the stack to decide on: each layer's
    /// worker, branch head, gate and work dir; whether landings are held; who asks to land.
    async fn stack_seen(
        &self,
        c: &Checkout,
        git: &Git,
        stack: &Stack,
        live: &[WorkerRow],
        settings: &Settings,
    ) -> Answer<Seen> {
        let mut layers = Vec::new();
        for l in &stack.layers {
            let wk = self.state::<Workers>(l.worker).await?;
            layers.push(LayerSeen {
                landing: wk.status == w::Status::Landing,
                head: wk.started.as_ref().and_then(|st| git.sha(&st.branch).ok()),
                gate_runs: self.gate_runs(&c.name, l),
                dir: std::path::Path::new(&l.dir).is_dir(),
            });
        }
        let (l, look, workers) = self.line_look(c, false, live, settings).await?;
        let asks = l.landings(&look).unwrap_or_default();
        let urgent = workers.into_iter().filter(|w| w.urgent && asks.contains(&w.worker)).map(|w| w.worker).collect();
        Ok(Seen { layers, held: l.held.is_some(), asks, urgent })
    }

    /// Whether the gate of `layer` of `checkout` runs beside the ticks.
    fn gate_runs(&self, checkout: &str, layer: &Layer) -> bool {
        self.beside_runs::<Landing>(|m| of_layer(m, checkout, layer))
    }

    /// Starts stacking each of `stack`, a worker and the cache slot its gate takes, on top of `c`'s
    /// stack, `below` (none, onto the proving tip), beside the ticks ([`merge_each`]).
    async fn stack_start(
        &self,
        c: &Checkout,
        git: &Git,
        below: Option<Layer>,
        stack: Vec<(Uuid, usize)>,
        backend: &str,
    ) -> Answer<()> {
        // Read after the push: what it pushed is the tip now.
        let tip = self.fetched(c, git, &c.proving)?;
        let mut landings = Vec::new();
        for (worker, slot) in stack {
            let Some(st) = self.state::<Workers>(worker).await?.started else { continue };
            let title = self.issue(&c.name, st.number).await?.title;
            landings.push(Onto { worker, number: st.number, branch: st.branch, title, slot });
        }
        let workers = landings.iter().map(|l| l.worker).collect();
        let (dirs, on, git, from) = (self.dirs(backend), c.clone(), git.clone(), tip.clone());
        let end = Task::blocking(move || merge_each(&dirs, &on, &git, &from, below, landings));
        self.beside_add(Work::StackMerge(Merging { checkout: c.name.clone(), tip, workers, end }));
        Ok(())
    }

    /// The stacking of `c` that ended beside the ticks, carried out: each landing that merged is
    /// stacked and its gate asked for; each that does not merge onto the proving tip, and still
    /// asks to land, is red, added to `did`. Answers whether a stacking of `c` still runs.
    async fn stack_merged(&self, c: &Checkout, git: &Git, did: &mut Vec<Value>, settings: &Settings) -> Answer<bool> {
        for Merging { tip, end, .. } in self.beside_collect::<Merging>(|m| m.checkout == c.name) {
            let merges = end.result().await.map_err(|e| fail("stack")(format!("its merges panicked: {e}")))?;
            for merge in merges {
                match merge {
                    Merge::Stacked(layer) => {
                        let layer = *layer;
                        self.work_dir_used(std::path::Path::new(&layer.dir));
                        // Its merge checked, onto the tip and the landings stacked on it.
                        let worker = layer.worker;
                        self.submit::<w::NoteMergeChecked>(w::Checked { worker, tip: tip.clone() }).await?;
                        let stacking = Stacking { checkout: c.name.clone(), layer: layer.clone() };
                        self.submit::<StackLanding>(stacking).await?;
                        Box::pin(self.ask_gate(c, layer, settings)).await?;
                    }
                    Merge::Waits => {}
                    Merge::Red(worker, e) => {
                        let wk = self.state::<Workers>(worker).await?;
                        if wk.status == w::Status::Landing {
                            did.push(self.not_merging(git, worker, &wk, &tip, e).await?);
                        }
                    }
                    Merge::Failed(e) => return Err(e),
                }
            }
        }
        Ok(self.stacking(&c.name))
    }

    /// Whether `worker`'s landing is being stacked beside the ticks.
    pub(super) fn merging(&self, worker: Uuid) -> bool {
        self.beside_any::<Merging>(|m| m.workers.contains(&worker))
    }

    /// Until each stacking that runs beside the ticks ended; whether one ended that no tick read
    /// yet. A scenario waits on this, as on [`App::held_ended`], before the tick that stacks.
    pub async fn stackings_ended(&self) -> bool {
        self.until_ended(|w| matches!(w, Work::StackMerge(_))).await;
        self.beside_any::<Merging>(|_| true)
    }

    /// Whether a stacking of `checkout` runs beside the ticks, or ended and no tick read it yet:
    /// its stack is let be, and the sweep leaves its landings' work dirs.
    pub(crate) fn stacking(&self, checkout: &str) -> bool {
        self.beside_any::<Merging>(|m| m.checkout == checkout)
    }

    /// Asks for the fast gate of `layer` of `c` in its work dir: it runs beside the ticks once
    /// the queue gives it room. One whose tree is green already is green now.
    async fn ask_gate(&self, c: &Checkout, layer: Layer, settings: &Settings) -> Answer<()> {
        let dir = std::path::PathBuf::from(&layer.dir);
        self.work_dir_asked(&dir);
        let here = self.host.git(&c.path).at(&dir);
        let at = At::Beside { rev: &layer.merged, bound_at: None, lands: Some(layer.worker) };
        match self.gate(&c.name, &here, at, Gating::Fast, settings).await? {
            Took::Beside(run) => {
                let landing = Landing { checkout: c.name.clone(), layer };
                self.beside_add(Work::Heavy(Beside(*run, Box::new(landing))));
            }
            Took::Ran(gated) => {
                let did = self.layer_gated(c, &here, &layer, gated).await;
                let backend = factorium_host::opened_on(layer.backend.as_deref());
                let _ = self.work_dir_done(backend, LineDir::Landing, &c.name, &dir);
                did?;
            }
            Took::Waits => {}
        }
        Ok(())
    }

    /// Collect gates before deciding which layers can land.
    pub(super) async fn landing_gates(&self, failed: &mut Vec<Failed>, moves: &mut Steps) -> Answer<()> {
        for (Landing { checkout, layer }, ended) in self.beside::<Landing>(|_| true, false).await? {
            let dir = std::path::PathBuf::from(&layer.dir);
            let did = async {
                let Ok(done) = ended else { return Ok(()) };
                if self.spoilt(&dir, &done).is_some() {
                    return Ok(());
                }
                let c = self.checkout(&checkout).await?;
                let here = self.host.git(&c.path).at(&dir);
                let gated = self.gate_ran(&checkout, &here, &layer.merged, false, declared::Kind::Fast, done).await?;
                self.layer_gated(&c, &here, &layer, gated).await
            }
            .await;
            let mut part = |p: &str| moves.ended(&format!("finishing the landing of {checkout}: {p}"), self.now());
            part("its gate's record");
            let backend = factorium_host::opened_on(layer.backend.as_deref());
            let _ = self.work_dir_ending(backend, LineDir::Landing, &checkout, &dir, &mut part);
            contained(failed, LineDir::Landing, &checkout, did)?;
        }
        Ok(())
    }

    /// Records how the gate of `layer`, in the work dir `here`, ended: green, the layer is
    /// green, its regenerated records amended into its merge; red, the layer is red, its worker
    /// told once every gate below is green. Ended before its steps did, or red only as an install
    /// ran ([`App::spoilt`]), nothing is recorded: its work dir goes, and the next pass's decision
    /// lets it leave the stack, to be stacked and gated again. A layer that left the
    /// stack while its gate ran is let be ([`GreenLayer`], [`RedLayer`]).
    async fn layer_gated(&self, c: &Checkout, here: &Git, layer: &Layer, gated: Gated) -> Answer<()> {
        let (checkout, worker, merged) = (c.name.clone(), layer.worker, layer.merged.clone());
        if !gated.green {
            let why = format!("the fast gate is red on your branch merged onto the proving tip:\n{}", gated.why());
            let kind = match &gated.ran {
                Some(ran) if ran.timed_out => w::RedKind::PastLimit,
                _ if !layer.regenerated.is_empty() => w::RedKind::Regenerated,
                _ => w::RedKind::GateRed,
            };
            return self.submit::<RedLayer>(Red { checkout, worker, merged, why, kind }).await;
        }
        let commit = if layer.regenerated.is_empty() {
            layer.merged.clone()
        } else {
            let message = format!(
                "{}\n\nRegenerated by the fast gate on the merge, from the copy below it: {}",
                layer.message,
                layer.regenerated.join(", ")
            );
            here.amend(&layer.regenerated, &message).map_err(fail("git"))?
        };
        self.submit::<GreenLayer>(Green { checkout, worker, merged, commit }).await
    }

    /// What the urgent `layer` of `c` went ahead of, if it did: each landing not urgent that
    /// asked before it and has not landed.
    pub(super) async fn went_ahead(&self, c: &Checkout, layer: &Layer) -> Answer<Option<Value>> {
        if !self.issue(&c.name, layer.number).await?.urgent {
            return Ok(None);
        }
        let mut ahead_of = Vec::new();
        // Read now, not the pass's: the layers pushed below it in this push have ended since.
        for o in self.live_workers().await?.into_iter().filter(|o| o.checkout == c.name) {
            if o.worker == layer.worker {
                break;
            }
            if o.state.status == w::Status::Landing && !self.issue(&c.name, o.number).await?.urgent {
                ahead_of.push(format!("{}#{}", c.name, o.number));
            }
        }
        Ok((!ahead_of.is_empty()).then(|| json!({ "ahead_of": ahead_of })))
    }

    /// Takes what is `leaving` off `checkout`'s stack: the gates of those that run end, the work
    /// dirs of those that wait go.
    pub(super) async fn unstack(&self, checkout: &str, leaving: &Leaving) -> Answer<()> {
        self.submit::<Unstack>(OfLayer {
            checkout: checkout.into(),
            worker: leaving.layers.last().expect("a layer leaves").worker,
        })
        .await?;
        for layer in leaving.layers.iter().filter(|l| !l.gated()) {
            if self.gate_runs(checkout, layer) {
                self.unqueue_beside::<Landing>(|m| of_layer(m, checkout, layer)).await?;
            } else {
                let backend = factorium_host::opened_on(layer.backend.as_deref());
                let _ = self.work_dir_done(backend, LineDir::Landing, checkout, std::path::Path::new(&layer.dir));
            }
        }
        Ok(())
    }

    /// As the daemon starts: every checkout's stack is let go, the gates that ran it gone with
    /// the daemon that ran them; each landing is stacked again.
    pub(crate) async fn clear_stacks(&self) -> Answer<()> {
        for c in self.listed().await? {
            if let Some(bottom) = self.state::<Stacks>(stack_id(&c.name)).await?.layers.first() {
                self.submit::<Unstack>(OfLayer { checkout: c.name, worker: bottom.worker }).await?;
            }
        }
        Ok(())
    }

    /// What `c`'s line holds and what the app sees of it, its workers among `live`, for the line
    /// to judge, with each of them as seen.
    pub(super) async fn line_look(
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
        let look = line::look(self.now(), settings, &workers, by_hand);
        Ok((l, look, workers))
    }
}

/// A checkout's stacking beside the ticks: each landing its stack put on top, merged in turn onto
/// the one below it, each in a work dir of its own. A merge waits on git, past a minute on a large
/// repo; the tick that decides it only starts it, and the tick that finds it ended stacks what
/// merged, asks for their gates and tells each red ([`App::stack_merged`]). While it runs, its stack is
/// let be.
pub(crate) struct Merging {
    pub(crate) checkout: String,
    /// The proving tip the bottom one merges onto, or the one below it did.
    tip: String,
    /// The workers it stacks: no other look checks their merge while it runs.
    workers: Vec<Uuid>,
    pub(crate) end: Task<Vec<Merge>>,
}

/// How one landing's merge onto the top of its stack ended, beside the ticks.
pub(crate) enum Merge {
    /// Merged: its layer, to stack.
    Stacked(Box<Layer>),
    /// It conflicts with a landing below it, not with proving: it waits for them.
    Waits,
    /// It does not merge onto the proving tip: its worker's red.
    Red(Uuid, NoMerge),
    /// Its work dir, or a read of git, failed: those above it are not merged.
    Failed(crate::Refusal),
}

/// A landing to merge onto the top of its stack: its worker, issue, branch, issue's title, and the
/// cache slot its gate takes.
struct Onto {
    worker: Uuid,
    number: u64,
    branch: String,
    title: String,
    slot: usize,
}

/// Merges each of `landings` in turn onto the top of `c`'s stack, `below` (none, onto the
/// proving `tip`), each in a work dir of its own, until one fails. Blocks: it borrows nothing of
/// the app.
fn merge_each(
    dirs: &Dirs,
    c: &Checkout,
    git: &Git,
    tip: &str,
    mut below: Option<Layer>,
    landings: Vec<Onto>,
) -> Vec<Merge> {
    let (mut did, mut listed) = (Vec::new(), None);
    for l in landings {
        match merge_onto(dirs, &mut listed, c, git, tip, below.as_ref(), l) {
            Ok(Merge::Stacked(layer)) => {
                below = Some((*layer).clone());
                did.push(Merge::Stacked(layer));
            }
            Ok(merge) => did.push(merge),
            Err(e) => {
                did.push(Merge::Failed(e));
                break;
            }
        }
    }
    did
}

/// Merges `l`'s branch onto the layer `below` it, the top of `c`'s stack (none, the proving
/// `tip`), in a work dir of its own. One that does not merge there waits while it merges onto the
/// tip; one that does not merge onto the tip is red.
fn merge_onto(
    dirs: &Dirs,
    listed: &mut Option<Vec<factorium_host::Listed>>,
    c: &Checkout,
    git: &Git,
    tip: &str,
    below: Option<&Layer>,
    l: Onto,
) -> Answer<Merge> {
    let on = below.map_or(tip, |l| l.merged.as_str()).to_string();
    let (name, short) = (format!("{}#{}", c.name, l.number), &on[..on.len().min(7)]);
    let onto = if below.is_some() { "the landings stacked below it, at" } else { "the proving tip" };
    let about = format!(
        "factorium's landing of {name} ({}): its branch {} merged onto {onto} {short}, its fast gate run here.",
        l.title, l.branch
    );
    let here = dirs.make(listed, c, LineDir::Landing, l.slot, (&name, &about), &on)?;
    let message = format!("Land {name}: {}", l.title);
    // Conflicts only in the records the gate regenerates take the copy below, rewritten by
    // the gate (#225).
    let records = crate::declared_at(&here, &on)?.gate.regenerated;
    // Read before the merge: a branch that moves after it is merged again, never pushed unseen.
    let head = git.sha(&l.branch).map_err(fail("git"))?;
    let (merged, mut regenerated) = match here.merge(&l.branch, &message, &records) {
        Ok(merged) => merged,
        Err(e) => {
            let _ = dirs.end(LineDir::Landing, &c.name, &here.dir);
            // It conflicts with a landing below it, not with proving: it waits for them.
            if below.is_some() && git.merges(tip, &l.branch, &records).is_ok() {
                return Ok(Merge::Waits);
            }
            return Ok(Merge::Red(l.worker, e));
        }
    };
    keep_verdicts(&here, &head, &regenerated)?;
    for r in below.iter().flat_map(|l| &l.regenerated) {
        if !regenerated.contains(r) {
            regenerated.push(r.clone());
        }
    }
    let (worker, number, slot, dir) = (l.worker, l.number, l.slot, here.dir.display().to_string());
    let (green, green_at, red) = (None, None, None);
    Ok(Merge::Stacked(Box::new(Layer {
        worker,
        number,
        on,
        head,
        merged,
        message,
        regenerated,
        dir,
        backend: Some(dirs.backend.clone()),
        slot,
        green,
        green_at,
        red,
    })))
}

/// Whether `m` is the gate of `layer` of `checkout`.
fn of_layer(m: &Landing, checkout: &str, layer: &Layer) -> bool {
    m.checkout == checkout && m.layer.worker == layer.worker && m.layer.merged == layer.merged
}

/// Each record of `regenerated` the merge in `here` took from the copy below keeps the verdicts
/// of the merged `head` the gate does not rewrite ([`declared::with_kept`]).
pub(super) fn keep_verdicts(here: &Git, head: &str, regenerated: &[String]) -> Answer<()> {
    for r in regenerated {
        let path = here.dir.join(r);
        let below = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(kept) = here.shown(head, r).and_then(|branch| declared::with_kept(&below, &branch)) {
            std::fs::write(&path, kept).map_err(|e| fail("write")(format!("{}: {e}", path.display())))?;
        }
    }
    Ok(())
}
