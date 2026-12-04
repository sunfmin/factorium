//! A gate's record: green runs are kept against the tree they ran on, so
//! the same tree is never gated twice.

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use crate::declared::Kind;
use crate::{command, id, named};

/// The words that name the record of `kind` on `tree` in `checkout`.
pub fn record_key(checkout: &str, tree: &str, kind: Kind) -> String {
    format!("gate:{checkout}:{tree}:{}", named(kind))
}

/// The stream of the record of `kind` on `tree` in `checkout`.
pub fn record_id(checkout: &str, tree: &str, kind: Kind) -> factum_core::Uuid {
    id(&record_key(checkout, tree, kind))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub green: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum GateEvent {
    GateRan(Ran),
}

pub struct Gates;

impl Aggregate for Gates {
    const NAME: &'static str = "gate";
    type State = Record;
    type Event = GateEvent;

    fn evolve(s: &mut Record, GateEvent::GateRan(ran): GateEvent) {
        s.green |= ran.green;
    }
}

/// A gate's run: the command's params and the event alike.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ran {
    pub checkout: String,
    pub tree: String,
    pub kind: Kind,
    pub green: bool,
    pub took_ms: u64,
    pub tail: String,
    /// The host's readings at its start and end, as the heavy queue read them: none, one
    /// recorded before they were kept, or run outside the queue.
    #[serde(default)]
    pub load: Option<crate::heavy::Loads>,
}

command!(RecordGate, "gate.record", Gates, Ran, |p| record_id(&p.checkout, &p.tree, p.kind), |s, p, now| {
    Ok(vec![GateEvent::GateRan(p.clone())])
});
