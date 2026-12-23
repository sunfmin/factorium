//! What a repo declares about itself, in `factorium.toml` at its root: its
//! gate, its cut and its heavy commands. Each key's type, default
//! and meaning is in `factorium help factorium-toml`, their one home
//! (crates/factorium/src/factorium-toml.md), which a scenario holds to the
//! keys here.

use std::collections::{BTreeMap, BTreeSet};

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use crate::watch::Found;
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
    /// By the fit's name (`FITS`), why.
    pub left_out: BTreeMap<String, String>,
    /// Held besides `host`, all at once ([`Gate::holds`]).
    pub resources: Vec<String>,
    /// What it needs of the host, by name: the command that checks it ([`crate::daemon::GateLack`]).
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
    let fits = FITS.map(|f| f.name);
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

/// A fit: its name, its config at the repo root, and the call that checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Fit {
    #[serde(rename = "fit")]
    pub name: &'static str,
    config: &'static str,
    pub call: &'static str,
    /// An older call that checks less, still taken for a run until its
    /// gates move to `call`, and what it leaves out.
    #[serde(skip)]
    legacy: Option<(&'static str, &'static str)>,
    /// Whether its calls count only as commands of their own (see [`runs`]);
    /// otherwise any uncommented line holding a call's text counts.
    #[serde(skip)]
    strict: bool,
    /// Whether a worker runs its check before it hands in; otherwise, as it
    /// runs every test, it is left to the landing.
    #[serde(skip)]
    pub before_done: bool,
}

/// Every fit factorium looks for.
pub const FITS: [Fit; 3] = [
    Fit {
        name: "slimfit",
        config: "slimfit.toml",
        call: "slimfit check",
        legacy: None,
        strict: false,
        before_done: false,
    },
    Fit {
        name: "truefit",
        config: "truefit.toml",
        call: "truefit check",
        legacy: Some(("truefit contract", "the stand-ins' cases alone, not their coverage or the promises")),
        strict: true,
        before_done: true,
    },
    Fit { name: "docfit", config: "docfit.toml", call: "docfit check", legacy: None, strict: false, before_done: true },
];

/// Where the gate's own commands are written, as a finding names it.
const GATE: &str = "factorium.toml's [gate]";

/// A fit configured in a repo, and how its gate treats it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fitted {
    #[serde(flatten)]
    fit: Fit,
    #[serde(flatten)]
    state: FitState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum FitState {
    /// The gate calls it, in this file (or [`GATE`]); `also` the file that
    /// makes its older call too, which it runs itself.
    Run {
        r#in: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        also: Option<String>,
    },
    /// The gate makes only the fit's older call, which checks less: `runs` it
    /// in this file.
    Legacy { runs: String, r#in: String },
    /// The repo leaves it out of its gate, for this reason.
    LeftOut { why: String },
    /// Nothing the gate runs calls it: it belongs in this file.
    Unrun { add_to: String },
}

/// Script discovery and strict checks see the same commands and quoted words.
fn commands(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|l| uncommented(l).split(|c: char| ";&|(){}`".contains(c)))
}

fn words(command: &str) -> impl Iterator<Item = &str> {
    command.split_whitespace().map(|w| w.trim_matches(['"', '\'']))
}

/// The files of `tree` a gate command or script runs, outside comments: a
/// command's program given as a path, or the script it hands a shell (`sh x`,
/// `. x`), past `VAR=value` and keywords; never an argument or a redirection.
fn scripts<'a>(text: &'a str, tree: &'a BTreeSet<String>) -> impl Iterator<Item = &'a str> {
    const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", ".", "source"];
    const PREFIXES: [&str; 11] = ["if", "then", "else", "elif", "do", "while", "until", "!", "exec", "env", "time"];
    let assigns = |w: &str| w.split_once('=').is_some_and(|(name, _)| !name.is_empty() && !name.contains(['/', '$']));
    commands(text).filter_map(move |command| {
        let mut words = words(command);
        let program = words.by_ref().find(|w| !PREFIXES.contains(w) && !assigns(w))?;
        let shell = SHELLS.contains(&program.rsplit('/').next().unwrap_or(program));
        let path =
            if shell { words.find(|w| !w.starts_with('-'))? } else { program.contains('/').then_some(program)? };
        tree.get(path.trim_start_matches("./")).map(String::as_str)
    })
}

/// Whether `text` calls `call` on a line that is not a shell comment.
fn calls(text: &str, call: &str) -> bool {
    text.lines().any(|l| !l.trim_start().starts_with('#') && l.contains(call))
}

/// `line` short of its shell comment: from a `#` that starts a word.
fn uncommented(line: &str) -> &str {
    let hash =
        line.char_indices().find(|&(i, c)| c == '#' && line[..i].chars().next_back().is_none_or(char::is_whitespace));
    &line[..hash.map_or(line.len(), |(i, _)| i)]
}

/// Whether `text` runs `call` as a command of its own: its words, whole and
/// in order, the program by its name or path, outside a shell comment, and
/// with no `--real` after them in that command (a run against the real
/// system is a person's, not the gate's).
fn runs(text: &str, call: &str) -> bool {
    let want: Vec<&str> = call.split_whitespace().collect();
    commands(text).any(|command| {
        let words: Vec<&str> = words(command).collect();
        (0..words.len().saturating_sub(want.len() - 1)).any(|i| {
            let (at, rest) = (&words[i..i + want.len()], &words[i + want.len()..]);
            let program = at[0].rsplit('/').next() == Some(want[0]);
            let real = rest.iter().any(|w| *w == "--real" || w.starts_with("--real="));
            program && at[1..] == want[1..] && !real
        })
    })
}

impl Gate {
    /// Each fit whose config `tree` (every file's path) holds at the root, and
    /// whether this gate calls it: its `fast` and `slow` commands
    /// and the files of `tree` they run, directly or through other scripts. `read`
    /// reads the files it is given at once: each at most once, through cycles.
    pub fn fits(&self, tree: &BTreeSet<String>, read: impl Fn(&[String]) -> BTreeMap<String, String>) -> Vec<Fitted> {
        // Configs are read below, never as scripts.
        let mut seen = BTreeSet::from(FITS.map(|f| f.config.to_owned()));
        let (mut texts, mut add_to) = (Vec::new(), None);
        for (fast, command) in std::iter::once((true, &self.fast)).chain(self.slow.iter().map(|s| (false, s))) {
            texts.push((GATE.to_owned(), command.clone()));
            let mut unseen = |text: &str| -> Vec<String> {
                scripts(text, tree).filter(|s| seen.insert(s.to_string())).map(str::to_owned).collect()
            };
            let mut pending = unseen(command);
            // One read for each depth of wrappers, in the order they call.
            while !pending.is_empty() {
                let mut read = read(&pending);
                for script in std::mem::take(&mut pending) {
                    let Some(text) = read.remove(&script) else { continue };
                    if fast {
                        add_to.get_or_insert_with(|| script.clone());
                    }
                    pending.extend(unseen(&text));
                    texts.push((script, text));
                }
            }
        }
        let add_to = add_to.as_deref().unwrap_or(GATE);
        let configured = FITS.iter().filter(|f| tree.contains(f.config));
        configured
            .map(|f| {
                let finds = |t: &str, call| if f.strict { runs(t, call) } else { calls(t, call) };
                let ran = |call| texts.iter().find(|(_, t)| finds(t, call)).map(|(file, _)| file.to_string());
                let legacy = f.legacy.and_then(|(call, _)| Some((call, ran(call)?)));
                let state = match (ran(f.call), legacy, self.left_out.get(f.name)) {
                    (Some(r#in), also, _) => FitState::Run { r#in, also: also.map(|(_, file)| file) },
                    (None, Some((runs, r#in)), _) => FitState::Legacy { runs: runs.into(), r#in },
                    (None, None, Some(why)) => FitState::LeftOut { why: why.clone() },
                    (None, None, None) => FitState::Unrun { add_to: add_to.into() },
                };
                Fitted { fit: *f, state }
            })
            .collect()
    }
}

/// The findings of `checkout`'s fits, doctor's and `checkout add`'s
/// warnings: each fit its gate never runs; quietly, each it runs only by its
/// older call, or by both.
pub fn fit_findings<'a>(checkout: &'a str, fits: &'a [Fitted]) -> impl Iterator<Item = Found> + 'a {
    fits.iter().filter_map(move |f| {
        let Fit { name: fit, config, call, legacy, .. } = f.fit;
        let (runs, covers) = legacy.unwrap_or_default();
        match &f.state {
            FitState::Unrun { add_to } => Some(Found::new(
                format!("unrun:{checkout}:{fit}"),
                format!("{checkout}: {config} is at its root and its gate never runs `{call}`: {fit} checks nothing"),
                format!(
                    "add `{call}` to {add_to} in {checkout}; or, to leave it out on purpose, say why in its {}: \
                     `[gate.left_out]` `{fit} = \"<why>\"`",
                    FILE
                ),
            )),
            FitState::Legacy { r#in, .. } => Some(Found::quiet(
                format!("legacy:{checkout}:{fit}"),
                format!("{checkout}: its gate runs `{runs}` (in {}), {fit}'s older check: {covers}", r#in),
                format!("replace `{runs}` with `{call}` in {} in {checkout}: `{call}` runs it too", r#in),
            )),
            FitState::Run { r#in, also: Some(also_in) } => Some(Found::quiet(
                format!("twice:{checkout}:{fit}"),
                format!("{checkout}: its gate runs both `{call}` (in {}) and `{runs}` (in {also_in}), which `{call}` runs itself", r#in),
                format!("drop `{runs}` from {also_in} in {checkout}"),
            )),
            FitState::Run { also: None, .. } | FitState::LeftOut { .. } => None,
        }
    })
}
