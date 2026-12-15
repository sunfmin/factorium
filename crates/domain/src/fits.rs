//! The fits a repo configures at its root, and whether the gate factorium
//! runs for it calls each one's check: a fit configured and never run checks
//! nothing, a doctor finding until the gate calls it or the repo says why it
//! leaves it out (`[gate.left_out]` in `factorium.toml`). A gate still on a
//! fit's older, narrower check runs it, and doctor names it quietly, without
//! starting the watch (ADR 0072).

use std::collections::{BTreeMap, BTreeSet};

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
    legacy: Option<(&'static str, &'static str)>,
    /// Whether its calls count only as commands of their own (see [`runs`]);
    /// otherwise any uncommented line holding a call's text counts.
    strict: bool,
    /// Whether a worker runs its check before it hands in; otherwise, as it
    /// runs every test, it is left to the landing.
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// The gate calls it, in this file (or [`GATE`]); `also` the file that
    /// makes its older call too, which it runs itself.
    Run {
        r#in: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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

/// Each fit whose config `tree` (every file's path) holds at the root, and
/// whether the gate `declared` holds calls it: its `fast` and `slow` commands
/// and the files of `tree` they run, directly or through other scripts. `read`
/// reads the files it is given at once: each at most once, through cycles.
pub fn of(
    declared: &Declared,
    tree: &BTreeSet<String>,
    read: impl Fn(&[String]) -> BTreeMap<String, String>,
) -> Vec<Fitted> {
    let gate = &declared.gate;
    // Configs are read below, never as scripts.
    let mut seen = BTreeSet::from(FITS.map(|f| f.config.to_owned()));
    let (mut texts, mut add_to) = (Vec::new(), None);
    for (fast, command) in std::iter::once((true, &gate.fast)).chain(gate.slow.iter().map(|s| (false, s))) {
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
            let state = match (ran(f.call), legacy, gate.left_out.get(f.name)) {
                (Some(r#in), also, _) => State::Run { r#in, also: also.map(|(_, file)| file) },
                (None, Some((runs, r#in)), _) => State::Legacy { runs: runs.into(), r#in },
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
        let (runs, covers) = FITS.iter().find(|x| x.name == fit).and_then(|x| x.legacy).unwrap_or_default();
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
            State::Legacy { r#in, .. } => Some(quiet(Found::new(
                format!("legacy:{checkout}:{fit}"),
                format!("{checkout}: its gate runs `{runs}` (in {}), {fit}'s older check: {covers}", r#in),
                format!("replace `{runs}` with `{call}` in {} in {checkout}: `{call}` runs it too", r#in),
            ))),
            State::Run { r#in, also: Some(also_in) } => Some(quiet(Found::new(
                format!("twice:{checkout}:{fit}"),
                format!("{checkout}: its gate runs both `{call}` (in {}) and `{runs}` (in {also_in}), which `{call}` runs itself", r#in),
                format!("drop `{runs}` from {also_in} in {checkout}"),
            ))),
            State::Run { also: None, .. } | State::LeftOut { .. } => None,
        }
    })
}
