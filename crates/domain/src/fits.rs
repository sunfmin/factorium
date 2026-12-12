//! The fits a repo configures at its root, and whether the gate factorium
//! runs for it calls each one's check: a fit configured and never run checks
//! nothing, a doctor finding until the gate calls it or the repo says why it
//! leaves it out (`[gate.left_out]` in `factorium.toml`). A gate still on a
//! fit's older, narrower check runs it, and doctor names it quietly, without
//! starting the watch (ADR 0072).

use serde::{Deserialize, Serialize};

use crate::declared::{self, Declared};
use crate::watch::Found;

/// A fit: its name, its config at the repo root, and the call that checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    pub name: &'static str,
    pub config: &'static str,
    pub call: &'static str,
    /// An older call that checks less, still taken for a run until its
    /// gates move to `call`, and what it leaves out.
    pub legacy: Option<(&'static str, &'static str)>,
    /// Whether its calls count only as commands of their own (see [`runs`]);
    /// otherwise any uncommented line holding a call's text counts.
    pub strict: bool,
}

/// Every fit factorium looks for.
pub const FITS: [Fit; 3] = [
    Fit { name: "slimfit", config: "slimfit.toml", call: "slimfit check", legacy: None, strict: false },
    Fit {
        name: "truefit",
        config: "truefit.toml",
        call: "truefit check",
        legacy: Some(("truefit contract", "the stand-ins' cases alone, not their coverage or the promises")),
        strict: true,
    },
    Fit { name: "docfit", config: "docfit.toml", call: "docfit check", legacy: None, strict: false },
];

/// Where the gate's own commands are written, as a finding names it.
pub const GATE: &str = "factorium.toml's [gate]";

/// A fit configured in a repo, and how its gate treats it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fitted {
    pub fit: String,
    pub config: String,
    pub call: String,
    #[serde(flatten)]
    pub state: State,
}

/// A call a gate makes, and the file it is in (or [`GATE`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub runs: String,
    pub r#in: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// The gate calls it, in this file (or [`GATE`]); `also` the older call,
    /// which it runs itself, where the gate makes that one too.
    Run {
        r#in: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        also: Option<Ran>,
    },
    /// The gate makes only the fit's older call, which checks less.
    Legacy(Ran),
    /// The repo leaves it out of its gate, for this reason.
    LeftOut { why: String },
    /// Nothing the gate runs calls it: it belongs in this file.
    Unrun { add_to: String },
}

/// The files a gate command executes: each of its words that names a path
/// (holds a `/` or a `.`), without a leading `./` or quotes.
fn scripts(command: &str) -> impl Iterator<Item = &str> {
    let words = command.split(|c: char| c.is_whitespace() || ";&|(){}".contains(c));
    let paths = words.map(|w| w.trim_matches(['"', '\'']).trim_start_matches("./"));
    paths.filter(|w| !w.is_empty() && !w.starts_with(['-', '$']) && w.contains(['/', '.']))
}

/// Whether `text` calls `call` on a line that is not a shell comment.
fn calls(text: &str, call: &str) -> bool {
    text.lines().any(|l| !l.trim_start().starts_with('#') && l.contains(call))
}

/// `line` short of its shell comment: from a `#` that starts a word.
fn uncommented(line: &str) -> &str {
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        if c == '#' && prev.is_whitespace() {
            return &line[..i];
        }
        prev = c;
    }
    line
}

/// Whether `text` runs `call` as a command of its own: its words, whole and
/// in order, the program by its name or path, outside a shell comment, and
/// with no `--real` after them in that command (a run against the real
/// system is a person's, not the gate's).
fn runs(text: &str, call: &str) -> bool {
    let want: Vec<&str> = call.split_whitespace().collect();
    let mut commands = text.lines().flat_map(|l| uncommented(l).split(|c: char| ";&|(){}`".contains(c)));
    commands.any(|command| {
        let words: Vec<&str> = command.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
        (0..words.len().saturating_sub(want.len() - 1)).any(|i| {
            let (at, rest) = (&words[i..i + want.len()], &words[i + want.len()..]);
            let program = at[0].rsplit('/').next() == Some(want[0]);
            let real = rest.iter().any(|w| *w == "--real" || w.starts_with("--real="));
            program && at[1..] == want[1..] && !real
        })
    })
}

impl Fit {
    fn finds(&self, text: &str, call: &str) -> bool {
        if self.strict { runs(text, call) } else { calls(text, call) }
    }
}

/// Each fit whose config `read` finds at the repo root, and whether the gate
/// `declared` holds calls it: its `fast` and `slow` commands, and the files
/// they execute, one level (`read` answers a file of the repo by its path).
pub fn of(declared: &Declared, read: impl Fn(&str) -> Option<String>) -> Vec<Fitted> {
    let gate = &declared.gate;
    let (mut texts, mut add_to) = (Vec::new(), None);
    for (fast, command) in std::iter::once((true, &gate.fast)).chain(gate.slow.iter().map(|s| (false, s))) {
        texts.push((GATE, command.clone()));
        for (script, text) in scripts(command).filter_map(|s| Some((s, read(s)?))) {
            add_to = add_to.or(fast.then_some(script));
            texts.push((script, text));
        }
    }
    let add_to = add_to.unwrap_or(GATE);
    let configured = FITS.iter().filter(|f| read(f.config).is_some());
    configured
        .map(|f| {
            let ran = |call: &str| {
                let (file, _) = texts.iter().find(|(_, t)| f.finds(t, call))?;
                Some(Ran { runs: call.into(), r#in: file.to_string() })
            };
            let legacy = f.legacy.and_then(|(call, _)| ran(call));
            let state = match (ran(f.call), legacy, gate.left_out.get(f.name)) {
                (Some(Ran { r#in, .. }), also, _) => State::Run { r#in, also },
                (None, Some(legacy), _) => State::Legacy(legacy),
                (None, None, Some(why)) => State::LeftOut { why: why.clone() },
                (None, None, None) => State::Unrun { add_to: add_to.into() },
            };
            Fitted { fit: f.name.into(), config: f.config.into(), call: f.call.into(), state }
        })
        .collect()
}

/// The findings of `checkout`'s fits, doctor's and `checkout add`'s
/// warnings: each fit its gate never runs; quietly, each it runs only by its
/// older call, or by both.
pub fn findings<'a>(checkout: &'a str, fits: &'a [Fitted]) -> impl Iterator<Item = Found> + 'a {
    fits.iter().filter_map(move |f| {
        let (fit, config, call) = (&f.fit, &f.config, &f.call);
        let quiet = |found: Found| Found { quiet: true, ..found };
        match &f.state {
            State::Unrun { add_to } => Some(Found::new(
                format!("unrun:{checkout}:{fit}"),
                format!("{checkout}: {config} is at its root and its gate never runs `{call}`: {fit} checks nothing"),
                format!(
                    "add `{call}` to {add_to} in {checkout}; or, to leave it out on purpose, say why in its {}: \
                     `[gate.left_out]` `{fit} = \"<why>\"`",
                    declared::FILE
                ),
            )),
            State::Legacy(Ran { runs, r#in }) => {
                let covers = FITS.iter().find(|x| x.name == fit).and_then(|x| x.legacy).map_or("less", |(_, c)| c);
                Some(quiet(Found::new(
                    format!("legacy:{checkout}:{fit}"),
                    format!("{checkout}: its gate runs `{runs}` (in {}), {fit}'s older check: {covers}", r#in),
                    format!("replace `{runs}` with `{call}` in {} in {checkout}: `{call}` runs it too", r#in),
                )))
            }
            State::Run { r#in, also: Some(Ran { runs, r#in: also_in }) } => Some(quiet(Found::new(
                format!("twice:{checkout}:{fit}"),
                format!("{checkout}: its gate runs both `{call}` (in {}) and `{runs}` (in {also_in}), which `{call}` runs itself", r#in),
                format!("drop `{runs}` from {also_in} in {checkout}"),
            ))),
            State::Run { also: None, .. } | State::LeftOut { .. } => None,
        }
    })
}
