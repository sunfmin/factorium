//! What a repo declares about itself, in `factorium.toml` at its root: its
//! gate, its cut and its heavy commands. Each key's type, default
//! and meaning is in `factorium help factorium-toml`, their one home
//! (crates/factorium/src/factorium-toml.md), which a scenario holds to the
//! keys here.

use std::collections::BTreeMap;

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use crate::{command, id, named};

pub const FILE: &str = "factorium.toml";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declared {
    #[serde(default)]
    pub cache: Vec<String>,
    /// What its runs' entries in the shared temporary directory are named with, beside its name ([`crate::tmp::of`]).
    #[serde(default)]
    pub tmp_prefixes: Vec<String>,
    #[serde(default)]
    pub gate: Gate,
    pub cut: Option<Cut>,
    pub idle: Option<Idle>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gate {
    pub fast: String,
    pub fast_limit: u64,
    pub slow: Option<String>,
    pub slow_limit: u64,
    /// Git glob pathspecs; what a landing keeps of the branch's is [`with_kept`].
    pub regenerated: Vec<String>,
    /// By the fit's name (`crate::fits::FITS`), why.
    pub left_out: BTreeMap<String, String>,
    /// Held besides `host`, all at once ([`Gate::holds`]).
    pub resources: Vec<String>,
    /// What it needs of the host, by name: the command that checks it ([`crate::needs::GateLack`]).
    pub needs: BTreeMap<String, String>,
}

impl Default for Gate {
    fn default() -> Gate {
        let (regenerated, left_out, resources, needs) = (Vec::new(), BTreeMap::new(), Vec::new(), BTreeMap::new());
        let slow_limit = slow_limit();
        Gate { fast: "true".into(), fast_limit: 600, slow: None, slow_limit, regenerated, left_out, resources, needs }
    }
}

fn slow_limit() -> u64 {
    3600
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    pub steps: Vec<String>,
    /// Run once the steps pass, off the heavy queue: a release made elsewhere.
    pub wait: Option<String>,
    pub formula: Option<String>,
    #[serde(default = "slow_limit")]
    pub limit: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idle {
    #[serde(default)]
    pub steps: Vec<String>,
    /// What is filed of what it prints: `idle::plan`.
    pub tasks: Option<String>,
    #[serde(default = "every")]
    pub every: u64,
    #[serde(default = "slow_limit")]
    pub limit: u64,
    /// Held besides `host`, all at once ([`Idle::holds`]).
    #[serde(default)]
    pub resources: Vec<String>,
}

impl Idle {
    /// What its run asks the heavy queue for: [`holds`].
    pub fn holds(&self) -> Vec<String> {
        holds(&self.resources)
    }
}

/// What a run naming `resources` asks the heavy queue for, all at once:
/// `host` and them; none named is `host` alone.
fn holds(resources: &[String]) -> Vec<String> {
    let host = (!resources.is_empty()).then(|| crate::heavy::HOST.to_string());
    host.into_iter().chain(resources.iter().cloned()).collect()
}

/// `[idle] every`'s default.
pub fn every() -> u64 {
    86400
}

/// Reads a `factorium.toml`; a repo without one declares the defaults.
pub fn read(text: Option<&str>) -> Result<Declared, String> {
    let Some(t) = text else { return Ok(Declared::default()) };
    let d: Declared = toml::from_str(t).map_err(|e| format!("{FILE}: {e}"))?;
    let fits = crate::fits::FITS.map(|f| f.name);
    if let Some(k) = d.gate.left_out.keys().find(|k| !fits.contains(&k.as_str())) {
        return Err(format!("{FILE}: [gate.left_out] names `{k}`, not a fit: name one of {}", fits.join(", ")));
    }
    Ok(d)
}

/// Which gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Fast,
    Slow,
}

/// What a gate runs: the fast gate, on a tree a landing or a worker gates, or
/// a promotion's on the proving tip (docs/adr/0012-the-line-gate-landing-promotion-cut.md). Proving moves only by
/// landings, each fast-gated on the commit it pushes, so a tip a landing
/// gated green needs only what the fast gate lacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gating {
    Fast,
    /// The tip is the commit of `by`'s green landing: the slow steps alone.
    SlowOnly {
        by: String,
    },
    /// No green landing's record of the tip: the fast gate, then the slow steps.
    Full,
}

impl Gating {
    /// The gate whose record it is.
    pub fn kind(&self) -> Kind {
        if *self == Gating::Fast { Kind::Fast } else { Kind::Slow }
    }

    /// Which case a promotion ran, in the words doctor and its record use.
    pub fn said(&self) -> String {
        match self {
            Gating::SlowOnly { by } => format!("slow steps only, tip gated green by {by}'s landing"),
            _ => "fast gate and slow steps".into(),
        }
    }
}

impl Gate {
    /// What each of its gates asks the heavy queue for: [`holds`].
    pub fn holds(&self) -> Vec<String> {
        holds(&self.resources)
    }

    /// The command and limit `gating` runs. The slow steps are what `slow`
    /// holds the fast gate lacks: none when it is absent or `fast`'s command,
    /// and then the slow steps alone are nothing: `None`. A promotion's
    /// gate with slow steps runs within `slow_limit`, the fast gate's too.
    pub fn of(&self, gating: &Gating) -> Option<(String, u64)> {
        let slow = self.slow.as_deref().filter(|s| s.trim() != self.fast.trim());
        match (gating, slow) {
            (Gating::Fast, _) | (Gating::Full, None) => Some((self.fast.clone(), self.fast_limit)),
            (Gating::SlowOnly { .. }, slow) => slow.map(|s| (s.to_string(), self.slow_limit)),
            // Each in braces of its own, ended by a newline: either may end in
            // a comment, or join its commands by `;` or `||`.
            (Gating::Full, Some(s)) => Some((format!("{{ {}\n}} && {{ {s}\n}}", self.fast), self.slow_limit)),
        }
    }
}

/// A regenerated record merged from proving's copy, with what the gate does
/// not regenerate kept from the branch's: each top-level array of a JSON
/// object whose key starts with `kept` (slimfit's `slimfit keep` verdicts)
/// holds proving's entries, then each of the branch's it lacks. A verdict is
/// looked up by any entry that holds, so the branch's newer entry for the
/// same thing beside proving's older one keeps the branch's. `None`: proving's
/// copy stands as it is, either is not a JSON object or the branch adds nothing.
pub fn with_kept(proving: &str, branch: &str) -> Option<String> {
    use serde_json::{Map, Value};
    let object = |text: &str| serde_json::from_str::<Map<String, Value>>(text).ok();
    let (mut ours, theirs) = (object(proving)?, object(branch)?);
    let mut added = false;
    for (key, value) in theirs.into_iter().filter(|(k, _)| k.starts_with("kept")) {
        let Value::Array(entries) = value else { continue };
        let kept = ours.entry(key).or_insert(Value::Null);
        if kept.is_null() {
            *kept = Value::Array(Vec::new());
        }
        let Value::Array(kept) = kept else { continue };
        for entry in entries {
            if !kept.contains(&entry) {
                kept.push(entry);
                added = true;
            }
        }
    }
    added.then(|| format!("{:#}\n", Value::Object(ours)))
}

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
}

command!(RecordGate, "gate.record", Gates, Ran, |p| record_id(&p.checkout, &p.tree, p.kind), |s, p, now| {
    Ok(vec![GateEvent::GateRan(p.clone())])
});
