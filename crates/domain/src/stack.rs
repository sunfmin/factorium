//! A checkout's landing stack (docs/adr/0019-stacked-landing-gates.md): the
//! landings whose fast gates run at once, the first merged onto the proving
//! tip and each next onto the merge below it; and what of it lands now, the
//! deepest merge whose gate and every gate below it are green
//! ([`Stack::landable`]), and whose red is told now, the first above them
//! ([`Stack::red`]): a merge stacked on a red one is red with it. The app
//! merges, gates and pushes; the stack records each layer, how its gate
//! ended, and what left it; each pass it decides from one look at the checkout what leaves, what
//! lands, whose red is told and what is gated and stacked ([`Stack::decide`]).

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::worker::RedKind;
use crate::{command, id, no};

/// The stream of `checkout`'s landing stack.
pub fn stack_id(checkout: &str) -> Uuid {
    id(&format!("stack:{checkout}"))
}

/// A landing in the stack: its worker's branch merged onto the layer below
/// (the proving tip, for the first), its fast gate run in a work dir of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub worker: Uuid,
    /// Its issue's number.
    pub number: u64,
    /// The commit it merged onto: the proving tip, or the merge below.
    pub on: String,
    /// The worker's branch head it merged: moved since, it lands again.
    pub head: String,
    pub merged: String,
    pub message: String,
    /// The records the gate regenerates (`[gate] regenerated`) this merge
    /// took from the copy below, with those the layers below took: its gate
    /// rewrites them, and they are amended into its merge.
    pub regenerated: Vec<String>,
    /// The work dir its gate runs in, and the slot of the build cache it took.
    pub dir: String,
    pub slot: usize,
    /// Once its gate is green: the commit it lands as, its merge with the
    /// regenerated records amended.
    pub green: Option<String>,
    /// Once its gate is red: why, and what kind of red; told once every gate below it is green.
    pub red: Option<(String, RedKind)>,
}

impl Layer {
    /// Its gate ended, green or red: its work dir is gone.
    pub fn gated(&self) -> bool {
        self.green.is_some() || self.red.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stack {
    /// The bottom first.
    pub layers: Vec<Layer>,
}

impl Stack {
    /// The layers that land now: from the bottom, each whose gate is green,
    /// up to the first that is not. Proving moves to the last one's commit.
    pub fn landable(&self) -> &[Layer] {
        let n = self.layers.iter().take_while(|l| l.green.is_some()).count();
        &self.layers[..n]
    }

    /// The red layer whose worker is told now: the first that is not green,
    /// if its gate is red, every gate below it green.
    pub fn red(&self) -> Option<&Layer> {
        self.layers.get(self.landable().len()).filter(|l| l.red.is_some())
    }

    /// The commit the next layer merges onto: the top's merge, or none
    /// (the proving tip) on an empty stack.
    pub fn top(&self) -> Option<&str> {
        self.layers.last().map(|l| l.merged.as_str())
    }

    /// The layer of `worker`, if it is stacked.
    pub fn of(&self, worker: Uuid) -> Option<&Layer> {
        self.layers.iter().find(|l| l.worker == worker)
    }

    /// A pass over the stack, decided from what the app sees of it now (ADR 0019): which layer
    /// leaves first, with every layer above it, and why; what lands, in one push; whose red is
    /// told; whose gate is asked for again; and which landings go on top, each in which cache
    /// slot. Every rule for a layer leaving the stack is here, the lowest one that holds wins:
    /// - its worker no longer asks to land, or its branch moved since it merged;
    /// - its gate is red, every gate below it green: its worker is told;
    /// - the first whose gate neither runs nor ended, while landings are held, or while an
    ///   urgent landing not stacked asks (it goes below it, those that left stacked above it);
    /// - one whose gate waits its turn and whose work dir is gone (its gate ended early);
    /// - every layer, when the push is refused: proving moved under the stack;
    /// - the layer above those pushed, merged onto a commit that is not the one pushed.
    pub fn decide(&self, seen: &Seen) -> Decision {
        let ls = &self.layers;
        let at = |i: usize| seen.layers.get(i).cloned().unwrap_or_default();
        let waits = |i: usize| !ls[i].gated() && !at(i).gate_runs;
        let first_waiting = (0..ls.len()).find(|i| waits(*i));
        let urgent = seen.asks.iter().any(|a| a.urgent && self.of(a.worker).is_none());
        let landable = self.landable().len();
        let why = |i: usize| {
            let s = at(i);
            if !s.landing {
                Some(Leave::NotLanding)
            } else if s.head.as_deref() != Some(ls[i].head.as_str()) {
                Some(Leave::Moved)
            } else if self.red().is_some_and(|r| r.worker == ls[i].worker) {
                Some(Leave::Red)
            } else if first_waiting == Some(i) && seen.held {
                Some(Leave::Held)
            } else if first_waiting == Some(i) && urgent {
                Some(Leave::Urgent)
            } else if waits(i) && !s.dir {
                Some(Leave::NoWorkDir)
            } else {
                None
            }
        };
        let leave = (0..ls.len()).find_map(|i| why(i).map(|w| (i, w)));
        let cut = leave.map_or(ls.len(), |(i, _)| i);
        let from = |i: usize, j: usize, why: Leave| Leaving { why, layers: ls[i..j].iter().rev().cloned().collect() };
        let lands = landable.min(cut);
        let push = (lands > 0).then(|| {
            let commit = ls[lands - 1].green.clone().expect("landable");
            let then = (lands < cut && ls[lands].on != commit).then(|| from(lands, cut, Leave::NotOnPushed));
            let (layers, requiring) = (ls[..lands].to_vec(), ls[0].on.clone());
            Push { layers, commit, requiring, refused: from(0, cut, Leave::TipMoved), then }
        });
        // What is left once the decision is carried out, the push gone through: layers [lands, kept).
        let kept = if push.as_ref().is_some_and(|p| p.then.is_some()) { lands } else { cut };
        let tell = leave.filter(|(_, why)| *why == Leave::Red).map(|(i, _)| ls[i].clone());
        let gate = (lands..kept).filter(|i| waits(*i)).map(|i| ls[i].clone()).collect();
        // A layer that left once its gate ran (its red told among them) is stacked again on the
        // next tick, its gate ended by then; the cache slot of one whose gate runs is held till then.
        let later = |i: usize| i >= kept && !waits(i);
        let busy = |i: &usize| (*i < kept && !ls[*i].gated()) || (*i >= kept && at(*i).gate_runs);
        let mut taken: Vec<usize> = (lands..ls.len()).filter(busy).map(|i| ls[i].slot).collect();
        let stays = |w: Uuid| ls.iter().position(|l| l.worker == w).is_some_and(|i| i < kept || later(i));
        let mut stack = Vec::new();
        for a in seen.asks.iter().filter(|a| !stays(a.worker)) {
            let slot = (0..).find(|s| !taken.contains(s)).expect("a free slot");
            taken.push(slot);
            stack.push((a.worker, slot));
        }
        let below = (kept > lands).then(|| ls[kept - 1].clone());
        Decision { leaving: leave.map(|(i, why)| from(i, ls.len(), why)), push, tell, gate, below, stack }
    }
}

/// What the app sees of a stacked layer now, for [`Stack::decide`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerSeen {
    /// Its worker still asks to land.
    pub landing: bool,
    /// Its worker's branch head now; none, unread.
    pub head: Option<String>,
    /// Its gate runs beside the ticks, or waits its turn there.
    pub gate_runs: bool,
    /// Its work dir is there.
    pub dir: bool,
}

/// A worker that asks to land on the checkout.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub worker: Uuid,
    /// Its issue is urgent.
    pub urgent: bool,
}

/// What the app sees of a checkout's stack and its line now: the one snapshot a pass decides on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// Each layer's, bottom first, one per layer of the stack.
    pub layers: Vec<LayerSeen>,
    /// The checkout's landings are held.
    pub held: bool,
    /// Those that ask to land, in the order they stack; none while held.
    pub asks: Vec<Ask>,
}

/// Why a layer leaves the stack, with every layer above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// Its worker no longer asks to land.
    NotLanding,
    /// Its worker's branch moved since it merged: it lands again.
    Moved,
    /// Its gate is red, every gate below it green: its worker is told.
    Red,
    /// Its gate waits its turn while landings are held.
    Held,
    /// Its gate waits its turn while an urgent landing goes below it.
    Urgent,
    /// Its gate waits its turn and its work dir is gone.
    NoWorkDir,
    /// The push was refused: proving moved since the stack's bottom merged onto it.
    TipMoved,
    /// It merged onto a commit that is not the one pushed (the layer below amended its records).
    NotOnPushed,
}

/// A layer that leaves the stack, and every layer above it.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaving {
    pub why: Leave,
    /// Top first; the last is the one that leaves, those above go with it.
    pub layers: Vec<Layer>,
}

impl Leaving {
    /// The worker of the lowest layer that leaves.
    pub fn worker(&self) -> Uuid {
        self.layers.last().expect("a layer leaves").worker
    }
}

/// What lands: proving pushed, in one push requiring the tip the bottom merged onto.
#[derive(Clone, Debug, PartialEq)]
pub struct Push {
    /// Bottom first: each lands.
    pub layers: Vec<Layer>,
    /// The commit proving moves to: the top one's green commit.
    pub commit: String,
    /// The tip the push requires.
    pub requiring: String,
    /// What leaves if the push is refused: every layer.
    pub refused: Leaving,
    /// What leaves once it is pushed, if any.
    pub then: Option<Leaving>,
}

/// A pass over a checkout's stack ([`Stack::decide`]), carried out in this order: what leaves,
/// what lands (if refused, nothing more this pass), whose red is told, the gates asked for again,
/// and those stacked on top.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub leaving: Option<Leaving>,
    pub push: Option<Push>,
    /// The red layer whose worker is told; it left with `leaving`.
    pub tell: Option<Layer>,
    /// The layers whose gates neither run nor ended: each is asked for again.
    pub gate: Vec<Layer>,
    /// The top of what is left, the first of `stack` merges onto; none, onto the proving tip.
    pub below: Option<Layer>,
    /// Each worker that goes on top, in order, and the cache slot its gate takes.
    pub stack: Vec<(Uuid, usize)>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum StackEvent {
    Stacked(Layer),
    LayerGreen {
        worker: Uuid,
        commit: String,
    },
    LayerRed {
        worker: Uuid,
        why: String,
        kind: RedKind,
    },
    /// The layer of `worker` left, with every layer above it.
    Unstacked {
        worker: Uuid,
    },
    /// The layers up to `worker`'s landed.
    StackLanded {
        worker: Uuid,
    },
}

pub struct Stacks;

impl Aggregate for Stacks {
    const NAME: &'static str = "stack";
    type State = Stack;
    type Event = StackEvent;

    fn evolve(s: &mut Stack, event: StackEvent) {
        let at = |s: &Stack, w: Uuid| s.layers.iter().position(|l| l.worker == w);
        match event {
            StackEvent::Stacked(layer) => s.layers.push(layer),
            StackEvent::LayerGreen { worker, commit } => {
                if let Some(l) = s.layers.iter_mut().find(|l| l.worker == worker) {
                    l.green = Some(commit);
                }
            }
            StackEvent::LayerRed { worker, why, kind } => {
                if let Some(l) = s.layers.iter_mut().find(|l| l.worker == worker) {
                    l.red = Some((why, kind));
                }
            }
            StackEvent::Unstacked { worker } => {
                let n = at(s, worker).unwrap_or(s.layers.len());
                s.layers.truncate(n);
            }
            StackEvent::StackLanded { worker } => {
                let n = at(s, worker).map_or(0, |i| i + 1);
                s.layers.drain(..n);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stacking {
    pub checkout: String,
    pub layer: Layer,
}

// A layer goes on top, merged onto the top's merge; the first, onto any tip.
command!(StackLanding, "stack.push", Stacks, Stacking, |p| stack_id(&p.checkout), |s, p, now| {
    if s.of(p.layer.worker).is_some() {
        return no("stacked", "the worker's landing is in the stack already");
    }
    if s.top().is_some_and(|top| top != p.layer.on) {
        return no("not_on_top", format!("merged onto {}, not the top of the stack", p.layer.on));
    }
    Ok(vec![StackEvent::Stacked(p.layer.clone())])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Green {
    pub checkout: String,
    pub worker: Uuid,
    /// The merge its gate ran on.
    pub merged: String,
    pub commit: String,
}

// A gate ended on a merge that left the stack while it ran is let be: nothing recorded.
command!(GreenLayer, "stack.green", Stacks, Green, |p| stack_id(&p.checkout), |s, p, now| {
    Ok(gated(s, p.worker, &p.merged, || StackEvent::LayerGreen { worker: p.worker, commit: p.commit.clone() }))
});

/// The event of a gate that ended on `merged` of `worker`'s layer, if the stack holds that merge.
fn gated(s: &Stack, worker: Uuid, merged: &str, event: impl FnOnce() -> StackEvent) -> Vec<StackEvent> {
    s.of(worker).filter(|l| l.merged == merged).map(|_| event()).into_iter().collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Red {
    pub checkout: String,
    pub worker: Uuid,
    /// The merge its gate ran on.
    pub merged: String,
    pub why: String,
    pub kind: RedKind,
}

command!(RedLayer, "stack.red", Stacks, Red, |p| stack_id(&p.checkout), |s, p, now| {
    Ok(gated(s, p.worker, &p.merged, || StackEvent::LayerRed { worker: p.worker, why: p.why.clone(), kind: p.kind }))
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OfLayer {
    pub checkout: String,
    pub worker: Uuid,
}

// It leaves with those above it; one not stacked, nothing.
command!(Unstack, "stack.drop", Stacks, OfLayer, |p| stack_id(&p.checkout), |s, p, now| {
    Ok(s.of(p.worker).map(|_| StackEvent::Unstacked { worker: p.worker }).into_iter().collect())
});

// Only what is landable lands: it and every layer below it green.
command!(LandStack, "stack.landed", Stacks, OfLayer, |p| stack_id(&p.checkout), |s, p, now| {
    if !s.landable().iter().any(|l| l.worker == p.worker) {
        return no("not_landable", "the layer or one below it is not green");
    }
    Ok(vec![StackEvent::StackLanded { worker: p.worker }])
});
