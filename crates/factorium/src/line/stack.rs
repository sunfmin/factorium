//! A checkout's landing stack (docs/adr/0019-stacked-landing-gates.md).
//! [`Merging`] builds each layer on the previous merge, starting at the proving tip.
//! Each layer has its own work dir and fast gate ([`Landing`]). The queue decides how
//! many run together. [`StackPush`] moves proving once for the green prefix.
//!
//! A red gate counts only when every gate below it is green. The layers above it
//! leave the stack and are tried again without it. A branch that conflicts with
//! the stack waits as long as it still merges onto the recorded proving tip.

use std::collections::BTreeMap;
use std::sync::Mutex;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Failed, Steps};
use factorium_domain::declared::{self, Gating};
use factorium_domain::heavy::{Heavy, queue_id};
use factorium_domain::line::{self, RecordLanding};
use factorium_domain::outbox::Sender;
use factorium_domain::push::Pusher;
use factorium_domain::settings::{Setting, Settings};
use factorium_domain::stack::{
    Ended, EndedLayer, Green, GreenLayer, LandStack, Layer, LayerSeen, Leave, Leaving, OfLayer, Push, Pushed, Red,
    RedLayer, Seen, Stack, StackLanding, Stacking, Stacks, Unstack, stack_id,
};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{self as w, Workers};
use factorium_host::{Git, NoMerge};
use factum::Uuid;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::gate::{At, Gated};
use crate::heavy::{Beside, OnEnded, Took};
use crate::life::End;
use crate::workdir::{Dirs, Parts};
use crate::{Answer, App, LineDir, Want, fail};

/// The push of `checkout`'s stack running beside the ticks, of what lands.
pub(crate) struct StackPush {
    pub(crate) checkout: String,
    push: Push,
    pub(crate) end: Task<Result<(), String>>,
}

/// How the merge of each landing that waits was last found, so none is tried again for the same answer.
#[derive(Default)]
pub(crate) struct MergeChecks {
    /// The proving tip and the branch head that merge: it lasts until either changes.
    checked: Mutex<BTreeMap<Uuid, (String, String)>>,
    /// The branch head and the stacked merge it conflicts with ([`Merge::Waits`]): it lasts until the
    /// branch moves or that merge is no longer in the stack.
    conflicts: Mutex<BTreeMap<Uuid, (String, String)>>,
}

enum Failure<'a> {
    Gate(String, w::RedKind, Vec<String>),
    Conflict(&'a Git, &'a w::Worker, &'a str, NoMerge),
}

struct Landing {
    checkout: String,
    layer: Layer,
}

impl OnEnded for Landing {
    fn dir(&self) -> &std::path::Path {
        std::path::Path::new(&self.layer.dir)
    }
    fn landing(&self) -> Option<(&str, u64)> {
        Some((&self.checkout, self.layer.number))
    }
}

/// Tasks still owned by a landing, including results a tick has yet to collect.
/// A scenario can wait for merges alone while a gate or push is deliberately held.
#[derive(Default)]
pub struct LandingMotion {
    merges: Vec<watch::Receiver<()>>,
    other: Vec<watch::Receiver<()>>,
}

impl LandingMotion {
    pub fn active(&self) -> bool {
        !self.merges.is_empty() || !self.other.is_empty()
    }

    /// Whether another tick is needed to stack completed merges and ask for gates.
    pub async fn until_stacked(self) -> bool {
        let pending = !self.merges.is_empty();
        crate::beside::wait_for(self.merges).await;
        pending
    }

    /// How many of its tasks have not ended: a scenario holding some gates waits for the others.
    pub fn running(&self) -> usize {
        self.merges.iter().chain(&self.other).filter(|e| e.has_changed().is_ok()).count()
    }

    /// Wait for all current landing tasks, leaving their results for the next tick.
    pub async fn ended(self) {
        crate::beside::wait_for(self.merges.into_iter().chain(self.other)).await;
    }
}

impl App {
    /// The landings in motion for one checkout, or across all checkouts.
    pub fn landing_motion(&self, checkout: Option<&str>) -> LandingMotion {
        let mut motion = LandingMotion::default();
        let matches = |name: &str| checkout.is_none_or(|c| c == name);
        for work in &self.memory.lock().unwrap().beside {
            match work {
                Work::StackMerge(m) if matches(&m.checkout) => motion.merges.push(m.end.end().clone()),
                Work::StackPush(p) if matches(&p.checkout) => motion.other.push(p.end.end().clone()),
                Work::Heavy(b) if b.of::<Landing>().is_some_and(|g| matches(&g.checkout)) => {
                    motion.other.push(b.0.steps.end().clone());
                }
                _ => {}
            }
        }
        motion
    }

    /// Record completed pushes before reporting conflicts against the tips they moved.
    pub(super) async fn landings(
        &self,
        checkouts: &[Checkout],
        live: &mut Vec<WorkerRow>,
        flights: &mut super::moves::Flights,
        moves: &mut Steps,
        settings: &Settings,
    ) -> Answer<Vec<Value>> {
        let mut landed = Vec::new();
        Box::pin(self.landing_gates(&mut flights.failed, moves)).await?;
        for c in checkouts {
            let did = self.advance_stack(c, live, &mut landed, settings).await;
            if contained(&mut flights.failed, LineDir::Landing, &c.name, did)? == Some(true) {
                flights.stacked.push(c.name.clone());
            }
            moves.ended(&format!("the landings of {}", c.name), self.now());
        }
        // Read again: the landings ended the workers that landed and sent back to work those
        // red; the landings waiting their turn and a checkout's idleness are judged by what is left.
        *live = self.live_workers().await?;
        let before = landed.len();
        // Once proving moved: a landing not stacked that no longer merges onto the tip leaves the line.
        for c in checkouts.iter().filter(|c| !self.fetching(&c.name)) {
            let did = self.check_waiting(c, live, &mut landed).await;
            contained(&mut flights.failed, LineDir::Landing, &c.name, did)?;
        }
        if landed.len() != before {
            *live = self.live_workers().await?;
        }
        moves.ended("the landings waiting their turn", self.now());
        Ok(landed)
    }

    /// A push or a merge owns the stack until collected: its waiting gates only keep their places
    /// in the queue. Even after a failed merge, renew the remaining gates' queue entries before
    /// returning the failure. Answers whether a push or a merge ended well.
    async fn advance_stack(
        &self,
        c: &Checkout,
        live: &[WorkerRow],
        did: &mut Vec<Value>,
        settings: &Settings,
    ) -> Answer<bool> {
        let before = did.len();
        let git = self.host.git(&c.path);
        let mut collected = self.stack_pushed(c, did).await;
        let mut owned = collected.is_err() || self.stack_pushing_from(&c.name).is_some();
        if !owned {
            let pushed = collected?;
            collected = self.stack_merged(c, &git, did, settings).await.map(|merged| merged || pushed);
            owned = self.stacking(&c.name);
        }
        if owned {
            let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
            self.still_asked(|a| a.lands() && a.of().is_some_and(|w| stack.of(w).is_some())).await?;
            return collected;
        }
        // New asks wait a tick after a failure or a change to the live workers.
        let asks = if collected.is_ok() && did.len() == before { live } else { &[] };
        self.stack_pass(c, &git, asks, did, settings).await?;
        collected
    }

    /// Carry out the stack's decision. A gate can finish as we ask for it (a cached
    /// result). Look again then, to push or report a red, without asking twice.
    async fn stack_pass(
        &self,
        c: &Checkout,
        git: &Git,
        asks: &[WorkerRow],
        did: &mut Vec<Value>,
        settings: &Settings,
    ) -> Answer<()> {
        for pass in [Some(asks), None] {
            let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
            let live = pass.unwrap_or_default();
            let d = stack.decide(&self.stack_seen(c, git, &stack, live, settings).await?);
            if let Some(mut leaving) = d.leaving {
                self.unstack(&c.name, &leaving).await?;
                if leaving.why == Leave::Red {
                    let layer = leaving.layers.pop().expect("a red layer");
                    let (why, kind) = layer.red.expect("red");
                    did.push(self.red(layer.worker, Failure::Gate(why, kind, layer.regenerated)).await?);
                }
            }
            let pushing = d.push.is_some();
            if let Some(push) = d.push {
                self.push_stack(c, git, push);
            }
            if pass.is_none() {
                break;
            }
            let asked = !d.gate.is_empty();
            for layer in d.gate {
                Box::pin(self.ask_gate(c, layer, settings)).await?;
            }
            // Gates above a push can run, but the next merge needs the new tip.
            if pushing {
                break;
            }
            // Draining, landings held: what is stacked lands; no more stack.
            if !d.stack.is_empty() && !self.fetching(&c.name) && !self.holds_landings() {
                self.stack_start(c, git, d.below, d.stack, settings.backend()).await?;
            }
            if !asked {
                break;
            }
        }
        Ok(())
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
        let head = |wk: &w::Worker| wk.started.as_ref().and_then(|st| git.sha(&st.branch).ok());
        let mut layers = Vec::new();
        for l in &stack.layers {
            let wk = self.state::<Workers>(l.worker).await?;
            layers.push(LayerSeen {
                landing: wk.status == w::Status::Landing,
                head: head(&wk),
                gate_runs: self.gate_runs(&c.name, l),
                dir: std::path::Path::new(&l.dir).is_dir(),
            });
        }
        let (l, look, workers) = self.line_look(c, false, live, settings).await?;
        let mut asks = Vec::new();
        for w in l.landings(&look) {
            let h = head(&self.state::<Workers>(w).await?);
            if stack.gate_ended(w, h.as_deref()).is_none() {
                asks.push(w);
            }
        }
        let urgent = workers.into_iter().filter(|w| w.urgent && asks.contains(&w.worker)).map(|w| w.worker).collect();
        let mut conflicts = self.merge_checks.conflicts.lock().unwrap().clone();
        conflicts.retain(|worker, _| asks.contains(worker));
        let mut conflicting = BTreeMap::new();
        for (worker, (at, on)) in conflicts {
            if head(&self.state::<Workers>(worker).await?).as_ref() == Some(&at) {
                conflicting.insert(worker, on);
            }
        }
        let slots =
            self.beside_find::<Beside, _>(|b| b.of::<Landing>().filter(|m| m.checkout == c.name).map(|m| m.layer.slot));
        Ok(Seen { layers, slots, held: l.held.is_some(), asks, urgent, conflicts: conflicting })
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
    /// asks to land, is red, added to `did`. Answers whether one had ended.
    async fn stack_merged(&self, c: &Checkout, git: &Git, did: &mut Vec<Value>, settings: &Settings) -> Answer<bool> {
        let mut ended = false;
        for Merging { tip, end, .. } in self.beside_collect::<Merging>(|m| m.checkout == c.name) {
            let merges = end.result().await.map_err(|e| fail("stack")(format!("its merges panicked: {e}")))?;
            for merge in merges {
                match merge {
                    Merge::Stacked(layer) => {
                        let layer = *layer;
                        self.work_dir_used(std::path::Path::new(&layer.dir));
                        // Its merge checked, onto the tip and the landings stacked on it.
                        let worker = layer.worker;
                        self.submit::<w::NoteMergeChecked>(w::At { worker, sha: tip.clone() }).await?;
                        let stacking = Stacking { checkout: c.name.clone(), layer: layer.clone() };
                        self.submit::<StackLanding>(stacking).await?;
                        Box::pin(self.ask_gate(c, layer, settings)).await?;
                    }
                    Merge::Waits { worker, head, on } => {
                        self.merge_checks.conflicts.lock().unwrap().insert(worker, (head, on));
                    }
                    Merge::Red(worker, e) => {
                        let wk = self.state::<Workers>(worker).await?;
                        if wk.status == w::Status::Landing {
                            did.push(self.red(worker, Failure::Conflict(git, &wk, &tip, e)).await?);
                        }
                    }
                    Merge::Failed(e) => return Err(e),
                }
            }
            ended = true;
        }
        Ok(ended)
    }

    /// Whether `worker`'s landing is being stacked beside the ticks.
    fn merging(&self, worker: Uuid) -> bool {
        self.beside_any::<Merging>(|m| m.workers.contains(&worker))
    }

    /// Whether a stacking of `checkout` runs beside the ticks, or ended and no tick read it yet:
    /// its stack is let be, and the sweep leaves its landings' work dirs.
    fn stacking(&self, checkout: &str) -> bool {
        self.beside_any::<Merging>(|m| m.checkout == checkout)
    }

    /// Whether a stacking or a push of `checkout` runs beside the ticks: its landings tried, whatever
    /// gates run.
    pub(crate) fn stack_moves(&self, checkout: &str) -> bool {
        self.stacking(checkout) || self.stack_pushing_from(checkout).is_some()
    }

    /// Asks for the fast gate of `layer` of `c` in its work dir: it runs beside the ticks once
    /// the queue gives it room. One whose tree is green already is green now.
    async fn ask_gate(&self, c: &Checkout, layer: Layer, settings: &Settings) -> Answer<()> {
        let dir = std::path::PathBuf::from(&layer.dir);
        self.work_dir_asked(&dir);
        let here = self.host.git(&c.path).at(&dir);
        let at = At::Beside { rev: &layer.merged, bound_at: None, lands: Some(&layer) };
        match self.gate(&c.name, &here, at, Gating::Fast, settings).await? {
            Took::Beside(run) => {
                let landing = Landing { checkout: c.name.clone(), layer };
                self.beside_add(Work::Heavy(Beside(*run, Box::new(landing))));
            }
            Took::Ran(gated) => {
                let did = self.layer_gated(c, &here, &layer, gated).await;
                self.layer_dir_done(&c.name, &layer, &mut |_| ());
                did?;
            }
            Took::Waits => {}
        }
        Ok(())
    }

    /// Collect gates before deciding which layers can land.
    async fn landing_gates(&self, failed: &mut Vec<Failed>, moves: &mut Steps) -> Answer<()> {
        for (Landing { checkout, layer }, ended) in self.beside::<Landing>(|_| true, false).await? {
            let dir = std::path::PathBuf::from(&layer.dir);
            let did = async {
                let done = match ended {
                    Ok(done) => done,
                    Err(e) => return self.layer_ended(&checkout, &layer, e.to_string()).await,
                };
                if self.spoilt(&dir, &done).is_some() {
                    return Ok(());
                }
                let c = self.checkout(&checkout).await?;
                let here = self.host.git(&c.path).at(&dir);
                let gated = self.gate_ran(&checkout, &here, &layer.merged, false, declared::Kind::Fast, done).await?;
                if let Some(why) = gated.ended {
                    return self.layer_ended(&checkout, &layer, why).await;
                }
                self.layer_gated(&c, &here, &layer, gated).await
            }
            .await;
            let mut part = |p: &str| moves.ended(&format!("finishing the landing of {checkout}: {p}"), self.now());
            part("its gate's record");
            self.layer_dir_done(&checkout, &layer, &mut part);
            contained(failed, LineDir::Landing, &checkout, did)?;
        }
        Ok(())
    }

    /// Ends `layer`'s work dir through the backend that made it, each part told to `parts`: one that
    /// is not removed is left to the sweep.
    fn layer_dir_done(&self, checkout: &str, layer: &Layer, parts: Parts<'_>) {
        let backend = factorium_host::opened_on(layer.backend.as_deref());
        let _ = self.work_dir_ending(backend, LineDir::Landing, checkout, std::path::Path::new(&layer.dir), parts);
    }

    /// Notes that the fast gate of `layer` ended without a verdict: no `GateRan` or `RedLayer`
    /// is recorded; if the layer is still in the stack at that merge, the end is counted toward
    /// the retry bound.
    async fn layer_ended(&self, checkout: &str, layer: &Layer, why: String) -> Answer<()> {
        let end = Ended {
            checkout: checkout.into(),
            worker: layer.worker,
            merged: layer.merged.clone(),
            head: layer.head.clone(),
            why,
        };
        self.submit::<EndedLayer>(end).await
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
        let by = "the fast gate on the merge, from the copy below it";
        let commit = super::amended(here, &layer.merged, &layer.message, &layer.regenerated, by)?;
        self.submit::<GreenLayer>(Green { checkout, worker, merged, commit }).await
    }

    /// Starts `push` of `c`'s stack beside the ticks: proving pushed, in one push requiring the
    /// tip the stack's bottom merged onto, to the deepest landable layer's commit.
    fn push_stack(&self, c: &Checkout, git: &Git, push: Push) {
        let (sha, proving, on) = (push.top().commit.clone(), c.proving.clone(), push.on.clone());
        let git = git.clone();
        let end = Task::blocking(move || git.push_requiring(&sha, &proving, Some(&on)));
        self.beside_add(Work::StackPush(StackPush { checkout: c.name.clone(), push, end }));
    }

    /// Record what landed or why the push will be retried. If the write fails,
    /// retain the push result so the next tick retries only the record. Answers whether one landed.
    async fn stack_pushed(&self, c: &Checkout, did: &mut Vec<Value>) -> Answer<bool> {
        let mut pushed = false;
        for StackPush { checkout, push, end } in self.beside_collect::<StackPush>(|p| p.checkout == c.name) {
            match end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
                Ok(()) => match self.stack_landed(c, &push).await {
                    Ok(landed) => {
                        did.extend(landed);
                        pushed = true;
                    }
                    Err(e) => {
                        let end = Task::spawn(std::future::ready(Ok(())));
                        self.beside_add(Work::StackPush(StackPush { checkout, push, end }));
                        return Err(e);
                    }
                },
                Err(e) => {
                    self.unstack(&c.name, &push.refused).await?;
                    let refusal = line::Refusal { checkout, pusher: Pusher::Landing, said: e.clone() };
                    self.submit::<line::RefusePush>(refusal).await?;
                    did.push(json!({ "stack": c.name, "retry": e }));
                }
            }
        }
        Ok(pushed)
    }

    /// The tip a push of `checkout`'s stack that runs beside the ticks requires, while one runs:
    /// the last proving tip a tick recorded.
    fn stack_pushing_from(&self, checkout: &str) -> Option<String> {
        self.beside_find::<StackPush, _>(|p| (p.checkout == checkout).then(|| p.push.on.clone())).pop()
    }

    /// Records `push` of `c`'s stack pushed: each of its layers landed and its worker ended. One
    /// whose worker ended already, recorded by a try whose record failed after, is let be: the
    /// tick's close of a landed worker's issue closes its issue.
    async fn stack_landed(&self, c: &Checkout, push: &Push) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        for layer in &push.landed {
            if self.state::<Workers>(layer.worker).await?.status == w::Status::Ended {
                continue;
            }
            let commit = &layer.commit;
            let urgent = self.went_ahead(c, layer).await?;
            let (checkout, number) = (c.name.clone(), layer.number);
            self.submit::<RecordLanding>(line::Landed { checkout, number, commit: commit.clone() }).await?;
            self.end_worker(layer.worker, End::Landed(commit.clone())).await?;
            let mut landed = json!({ "landed": format!("{}#{number}", c.name), "commit": commit });
            if let Some(went) = urgent {
                landed["urgent"] = went;
            }
            did.push(landed);
        }
        self.submit::<LandStack>(OfLayer { checkout: c.name.clone(), worker: push.top().worker }).await?;
        if let Some(then) = &push.then {
            self.unstack(&c.name, then).await?;
        }
        Ok(did)
    }

    /// What the urgent `layer` of `c` went ahead of, if it did: each landing not urgent that
    /// asked before it and has not landed.
    async fn went_ahead(&self, c: &Checkout, layer: &Pushed) -> Answer<Option<Value>> {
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
                self.unqueue_beside::<Landing>(|m| of_layer(m, checkout, layer)).await?;
            } else {
                self.layer_dir_done(checkout, layer, &mut |_| ());
            }
        }
        Ok(())
    }

    /// Recheck each waiting branch when its head or the proving tip moves.
    /// A conflict sends the worker back to work before its turn.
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
            if self.merge_checks.checked.lock().unwrap().get(&worker) == Some(&at) {
                continue;
            }
            match git.merges(&tip, &st.branch, &records) {
                Ok(()) => {
                    self.submit::<w::NoteMergeChecked>(w::At { worker, sha: tip.clone() }).await?;
                    self.merge_checks.checked.lock().unwrap().insert(worker, at);
                }
                Err(e) => reds.push(self.red(worker, Failure::Conflict(&git, &wk, &tip, e)).await?),
            }
        }
        Ok(())
    }

    /// Both a red gate and a conflict go back to the worker through the same command.
    async fn red(&self, worker: Uuid, failure: Failure<'_>) -> Answer<Value> {
        let (why, kind, files, tip, moved) = match failure {
            Failure::Gate(why, kind, files) => (why, kind, files, None, false),
            Failure::Conflict(git, wk, tip, e) => {
                let branch = wk.started.as_ref().map(|st| st.branch.as_str()).unwrap_or_default();
                let moved = wk
                    .red_tip
                    .as_deref()
                    .filter(|p1| *p1 != tip && git.is_ancestor(p1, tip) && git.is_ancestor(p1, branch));
                let since = match moved.map(|p1| (p1, git.landings(p1, tip))) {
                    Some((p1, Ok(landed))) => format!(" Proving moved since {p1}: {}.", landed.join("; ")),
                    _ => String::new(),
                };
                let why = format!(
                    "your branch does not merge onto the proving tip {tip}: {e}.{since} Merge or rebase onto it and resolve."
                );
                (why, w::RedKind::NoMerge, e.files, Some(tip.to_owned()), moved.is_some())
            }
        };
        let moved_max = self.settings().await?.get(Setting::MovedRedsMax) as u32;
        let red = w::Red { worker, why: why.clone(), kind, files, tip, moved, moved_max };
        self.submit::<w::RedLanding>(red).await?;
        let wk = self.state::<Workers>(worker).await?;
        // A red that does not reach it sends it to the watch at once, not after its silence.
        if let Some(live) = self.live_or_none(worker, Want::Working).await? {
            let text = format!("your landing was red. {why}\nFix it, commit, and run `factorium worker done` again.");
            self.tell(&live.session, Sender::Factorium, &text, false).await?;
        }
        Ok(json!({ "worker": worker, "red": why, "status": wk.status }))
    }

    /// As the daemon starts: every checkout's stack is let go, the gates that ran it gone with
    /// the daemon that ran them, and each landing is stacked again; but one none of whose gates
    /// ran, each that has not ended waiting still where this pid queued it (a swap the daemon
    /// drained for), goes on as it stands.
    pub(crate) async fn clear_stacks(&self) -> Answer<()> {
        let (q, pid) = (self.state::<Heavy>(queue_id()).await?, std::process::id());
        let queued = |l: &Layer| {
            q.waiting().any(|e| e.ask.pid == pid && e.ask.asker.lands() && e.ask.asker.of() == Some(l.worker))
        };
        for c in self.listed().await? {
            let stack = self.state::<Stacks>(stack_id(&c.name)).await?;
            let waits: Vec<&Layer> = stack.layers.iter().filter(|l| !l.gated()).collect();
            if !waits.is_empty() && waits.iter().all(|l| queued(l)) {
                for l in waits {
                    self.work_dir_adopted(LineDir::Landing, &c.name, l.slot, std::path::Path::new(&l.dir));
                }
            } else if let Some(bottom) = stack.layers.first() {
                self.submit::<Unstack>(OfLayer { checkout: c.name, worker: bottom.worker }).await?;
            }
        }
        Ok(())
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
    /// Its branch at `head` conflicts with `on`, the merge below it, not with proving: it waits
    /// for the landings there.
    Waits { worker: Uuid, head: String, on: String },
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
                return Ok(Merge::Waits { worker: l.worker, head, on });
            }
            return Ok(Merge::Red(l.worker, e));
        }
    };
    super::keep_verdicts(&here, &head, &regenerated)?;
    for r in below.iter().flat_map(|l| &l.regenerated) {
        if !regenerated.contains(r) {
            regenerated.push(r.clone());
        }
    }
    let (worker, number, slot, dir) = (l.worker, l.number, l.slot, here.dir.display().to_string());
    let (green, red) = (None, None);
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
        red,
    })))
}

/// Whether `m` is the gate of `layer` of `checkout`.
fn of_layer(m: &Landing, checkout: &str, layer: &Layer) -> bool {
    m.checkout == checkout && m.layer.worker == layer.worker && m.layer.merged == layer.merged
}
