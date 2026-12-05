//! A checkout's landings, stacked (docs/adr/0019-stacked-landing-gates.md): every worker that
//! asks to land is merged onto the top of its checkout's stack ([`factorium_domain::stack`]),
//! the first onto the proving tip, and its fast gate asks the heavy queue for its turn in a work
//! dir of its own, beside the ticks; the queue's room alone decides how many run at once. Each
//! tick, proving moves in one push to the deepest merge whose gate and every gate below it are
//! green, and each worker in it lands. A red gate's worker is told once every gate below it is
//! green (a merge stacked on a red one is red with it); the merges above it leave the stack, their
//! gates ended, and are stacked again without it on the next tick. Which layers leave, land,
//! are told or gated again, the stack decides from one look at it each tick; this carries it out.
//! A branch that does not merge onto the top waits while it merges onto the proving tip, and is
//! red as today when it does not.

use factorium_domain::checkout::Checkout;
use factorium_domain::declared::{self, Gating};
use factorium_domain::line::{self, Lines};
use factorium_domain::line_id;
use factorium_domain::stack::{
    Green, GreenLayer, LandStack, Layer, LayerSeen, Leave, Leaving, OfLayer, Push, Red, RedLayer, Seen, Stack,
    StackLanding, Stacking, Stacks, Unstack, stack_id,
};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{self as w, Workers};
use factorium_host::Git;
use factum::Uuid;
use serde_json::{Value, json};

use super::{Moving, Then};
use crate::gate::Gated;
use crate::life::End;
use crate::{Answer, App, LineDir, fail};

impl App {
    /// The tick's pass over `c`'s landing stack, carried out as the stack decides it from a look
    /// at it ([`factorium_domain::stack::Stack::decide`]): what leaves leaves; what is landable
    /// lands; the red above it is told; each gate that waits its turn asks again; each worker that
    /// asks to land and is not stacked goes on top. Answers each red, and what landed. Each step's
    /// future is boxed: the tick's would otherwise outgrow a thread's stack.
    pub(super) async fn landings(&self, c: &Checkout, live: &[WorkerRow]) -> Answer<Vec<Value>> {
        let git = self.host.git(&c.path);
        let (mut did, asked) = self.stack_pass(c, &git, live, true).await?;
        // A second look, only when this pass asked for a gate: one whose tree is green (or red)
        // already ended as it was asked, and lands (or is told) in this pass, as one that ran
        // beside the ticks does. What it would gate or stack waits for the next tick, so it sees no
        // asks: `live`, read before this pass landed or told any, is stale by now.
        if asked {
            did.extend(self.stack_pass(c, &git, &[], false).await?.0);
        }
        Ok(did)
    }

    /// Looks at `c`'s stack once and carries out what it decides; with `ask`, also its gates and
    /// what it stacks. Answers what it did, and whether it asked for a gate.
    async fn stack_pass(&self, c: &Checkout, git: &Git, live: &[WorkerRow], ask: bool) -> Answer<(Vec<Value>, bool)> {
        let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
        let d = stack.decide(&self.stack_seen(c, git, &stack, live).await?);
        let mut did = Vec::new();
        if let Some(leaving) = &d.leaving {
            self.unstack(&c.name, leaving).await?;
        }
        if let Some(push) = &d.push {
            match Box::pin(self.push_stack(c, git, push)).await? {
                Ok(landed) => did.extend(landed),
                Err(retry) => return Ok((vec![retry], false)),
            }
        }
        if let Some(layer) = d.leaving.filter(|l| l.why == Leave::Red).and_then(|mut l| l.layers.pop()) {
            let (worker, (why, kind), files) = (layer.worker, layer.red.expect("red"), layer.regenerated);
            did.push(self.red(w::Red { worker, why, kind, files, tip: None, moved: false, moved_max: 0 }).await?);
        }
        if !ask {
            return Ok((did, false));
        }
        let mut asked = !d.gate.is_empty();
        for layer in d.gate {
            Box::pin(self.ask_gate(c, layer)).await?;
        }
        if !d.stack.is_empty() {
            // Read after the push: what it pushed is the tip now.
            let tip = self.fetched(c, git, &c.proving)?;
            let mut below = d.below;
            for (worker, slot) in d.stack {
                match Box::pin(self.stack_on(c, git, &tip, below.as_ref(), worker, slot)).await? {
                    Ok(layer) => (below, asked) = (Some(layer), true),
                    Err(red) => did.extend(red),
                }
            }
        }
        Ok((did, asked))
    }

    /// What the app sees of `c`'s `stack` and line now, for the stack to decide on: each layer's
    /// worker, branch head, gate and work dir; whether landings are held; who asks to land.
    async fn stack_seen(&self, c: &Checkout, git: &Git, stack: &Stack, live: &[WorkerRow]) -> Answer<Seen> {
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
        let (l, look, workers) = self.line_look(c, false, live).await?;
        let asks = l.landings(&look).unwrap_or_default();
        let urgent = workers.into_iter().filter(|w| w.urgent && asks.contains(&w.worker)).map(|w| w.worker).collect();
        Ok(Seen { layers, held: l.held.is_some(), asks, urgent })
    }

    /// Whether the gate of `layer` of `checkout` runs beside the ticks.
    fn gate_runs(&self, checkout: &str, layer: &Layer) -> bool {
        self.beside_runs::<Moving>(|m| of_layer(m, checkout, layer))
    }

    /// Merges `worker`'s branch onto the layer `below` it, the top of `c`'s stack (none, the
    /// proving `tip`), in a work dir of its own whose gate takes cache `slot`, stacks it and asks
    /// for its gate. One that does not merge there waits while it merges onto the tip; one that
    /// does not merge onto the tip is red. Answers its layer, or else the red of one that does
    /// not merge onto the tip.
    async fn stack_on(
        &self,
        c: &Checkout,
        git: &Git,
        tip: &str,
        below: Option<&Layer>,
        worker: Uuid,
        slot: usize,
    ) -> Answer<Result<Layer, Option<Value>>> {
        let wk = self.state::<Workers>(worker).await?;
        let Some(st) = wk.started.clone() else { return Ok(Err(None)) };
        let on = below.map_or(tip, |l| l.merged.as_str()).to_string();
        let issue = self.issue(&c.name, st.number).await?;
        let (name, short) = (format!("{}#{}", c.name, st.number), &on[..on.len().min(7)]);
        let onto = if below.is_some() { "the landings stacked below it, at" } else { "the proving tip" };
        let about = format!(
            "factorium's landing of {name} ({}): its branch {} merged onto {onto} {short}, its fast gate run here.",
            issue.title, st.branch
        );
        let here = self.work_dir(c, LineDir::Landing, slot, &name, &about, &on)?;
        let message = format!("Land {name}: {}", issue.title);
        // Conflicts only in the records the gate regenerates take the copy below, rewritten by
        // the gate (#225).
        let records = self.declared(&here, &on)?.gate.regenerated;
        // Read before the merge: a branch that moves after it is merged again, never pushed unseen.
        let head = git.sha(&st.branch).map_err(fail("git"))?;
        let (merged, mut regenerated) = match here.merge(&st.branch, &message, &records) {
            Ok(merged) => merged,
            Err(e) => {
                let _ = self.work_dir_done(LineDir::Landing, &c.name, &here.dir);
                // It conflicts with a landing below it, not with proving: it waits for them.
                if below.is_some() && git.merges(tip, &st.branch, &records).is_ok() {
                    return Ok(Err(None));
                }
                return self.not_merging(git, worker, &wk, tip, e).await.map(|red| Err(Some(red)));
            }
        };
        keep_verdicts(&here, &head, &regenerated)?;
        // Its merge checked, onto the tip and the landings stacked on it.
        self.submit::<w::NoteMergeChecked>(w::Checked { worker, tip: tip.to_string() }).await?;
        for r in below.iter().flat_map(|l| &l.regenerated) {
            if !regenerated.contains(r) {
                regenerated.push(r.clone());
            }
        }
        let dir = here.dir.display().to_string();
        let (number, green, red) = (st.number, None, None);
        let layer = Layer { worker, number, on, head, merged, message, regenerated, dir, slot, green, red };
        self.submit::<StackLanding>(Stacking { checkout: c.name.clone(), layer: layer.clone() }).await?;
        self.ask_gate(c, layer.clone()).await.map(|()| Ok(layer))
    }

    /// Asks for the fast gate of `layer` of `c` in its work dir: it runs beside the ticks once
    /// the queue gives it room. One whose tree is green already is green now.
    async fn ask_gate(&self, c: &Checkout, layer: Layer) -> Answer<()> {
        let dir = std::path::PathBuf::from(&layer.dir);
        self.work_dir_asked(&dir);
        let (checkout, rev, gating, then) = (c.name.clone(), layer.merged.clone(), Gating::Fast, Then::Land { layer });
        self.gate_move(c, Moving { checkout, dir, rev, gating, then }, None, false).await.map(|_| ())
    }

    /// Records how the gate of `layer`, in the work dir `here`, ended: green, the layer is
    /// green, its regenerated records amended into its merge; red, the layer is red, its worker
    /// told once every gate below is green. Ended before its steps did, or red only as an install
    /// ran ([`App::spoilt`]), nothing is recorded: its work dir goes, and the next pass's decision
    /// lets it leave the stack, to be stacked and gated again. A layer that left the
    /// stack while its gate ran is let be ([`GreenLayer`], [`RedLayer`]).
    pub(super) async fn layer_gated(
        &self,
        c: &Checkout,
        here: &Git,
        layer: Layer,
        gated: Result<Gated, String>,
    ) -> Answer<()> {
        let Ok(gated) = gated else { return Ok(()) };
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
            layer.merged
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

    /// Carries out `push` of `c`'s stack: proving pushed, in one push requiring the tip the
    /// stack's bottom merged onto, to the deepest landable layer's commit, each of them recorded
    /// and its worker ended. Answers what landed, or, the push refused, why it is retried.
    async fn push_stack(&self, c: &Checkout, git: &Git, push: &Push) -> Answer<Result<Vec<Value>, Value>> {
        let (first, last) = (&push.layers[0], push.layers.last().expect("a layer lands"));
        let pushed = last.green.clone().expect("landable");
        if let Err(e) = git.push_requiring(&pushed, &c.proving, Some(&first.on)) {
            self.unstack(&c.name, &push.refused).await?;
            return Ok(Err(json!({ "stack": c.name, "retry": e })));
        }
        let mut did = Vec::new();
        for layer in &push.layers {
            let commit = if layer.worker == last.worker { pushed.clone() } else { layer.merged.clone() };
            let urgent = self.went_ahead(c, layer).await?;
            let (checkout, number) = (c.name.clone(), layer.number);
            self.submit::<line::RecordLanding>(line::Landed { checkout, number, commit: commit.clone() }).await?;
            self.end_worker(layer.worker, End::Landed(commit.clone())).await?;
            let mut landed = json!({ "landed": format!("{}#{number}", c.name), "commit": commit });
            if let Some(went) = urgent {
                landed["urgent"] = went;
            }
            did.push(landed);
        }
        self.submit::<LandStack>(OfLayer { checkout: c.name.clone(), worker: last.worker }).await?;
        if let Some(then) = &push.then {
            self.unstack(&c.name, then).await?;
        }
        Ok(Ok(did))
    }

    /// What the urgent `layer` of `c` went ahead of, if it did: each landing not urgent that
    /// asked before it and has not landed.
    async fn went_ahead(&self, c: &Checkout, layer: &Layer) -> Answer<Option<Value>> {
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
    async fn unstack(&self, checkout: &str, leaving: &Leaving) -> Answer<()> {
        self.submit::<Unstack>(OfLayer {
            checkout: checkout.into(),
            worker: leaving.layers.last().expect("a layer leaves").worker,
        })
        .await?;
        for layer in leaving.layers.iter().filter(|l| !l.gated()) {
            if self.gate_runs(checkout, layer) {
                self.unqueue_beside::<Moving>(|m| of_layer(m, checkout, layer)).await?;
            } else {
                let _ = self.work_dir_done(LineDir::Landing, checkout, std::path::Path::new(&layer.dir));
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
    ) -> Answer<(line::Line, line::Look, Vec<line::Seen>)> {
        let l = self.state::<Lines>(line_id(&c.name)).await?;
        let settings = self.settings().await?;
        let mut workers = Vec::new();
        for w in live.iter().filter(|w| w.checkout == c.name) {
            let urgent = w.state.status == w::Status::Landing && self.issue(&w.checkout, w.number).await?.urgent;
            workers.push(line::Seen { worker: w.worker, number: w.number, status: w.state.status, urgent });
        }
        let look = line::look(self.now(), &settings, &workers, by_hand);
        Ok((l, look, workers))
    }
}

/// Whether `m` is the gate of `layer` of `checkout`.
fn of_layer(m: &Moving, checkout: &str, layer: &Layer) -> bool {
    m.checkout == checkout
        && matches!(&m.then, Then::Land { layer: l } if l.worker == layer.worker && l.merged == layer.merged)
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
