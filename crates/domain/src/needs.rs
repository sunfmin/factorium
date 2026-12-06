//! What a role directory needs on this host before a worker starts with it
//! (factorium#277): `rolesmith doctor --project <dir>` says, from the roles
//! its `rolesmith.toml` records. A program it lacks is installed first
//! (`rolesmith tool install --project <dir>`); what is still lacking after,
//! an optokens Secret among it, holds the role's issues and is the watch's,
//! each thing named with the fix rolesmith gives.

use serde::{Deserialize, Serialize};

/// The file that makes a role directory one rolesmith checks: without it
/// the role needs nothing of the host.
pub const RECORD: &str = "rolesmith.toml";

/// One thing a role needs that this host lacks, as rolesmith names it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lack {
    /// `program` or `entry` (an optokens Secret, as rolesmith names it).
    pub kind: String,
    pub name: String,
    pub reason: String,
    /// The command that fixes it.
    pub fix: String,
}

impl Lack {
    /// Whether `rolesmith tool install` can give it: a program.
    pub fn installable(&self) -> bool {
        self.kind == "program"
    }
}

/// What a role directory lacks, as its last check found: each thing
/// rolesmith names, and why the check or the install failed, where one did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lacking {
    pub lacks: Vec<Lack>,
    /// What rolesmith said where it named nothing: its install failed, or
    /// it could not check at all.
    pub failed: Option<String>,
}

impl Lacking {
    /// Whether an install may give what it lacks: a program, never an
    /// entry, and not the same lack an install already left so.
    pub fn to_install(&self, before: Option<&Lacking>) -> bool {
        self.lacks.iter().any(Lack::installable) && before.is_none_or(|b| b.lacks != self.lacks)
    }

    /// What it lacks, each thing with why: one line for the watch.
    pub fn what(&self) -> String {
        let mut said: Vec<String> =
            self.lacks.iter().map(|l| format!("{} `{}` ({})", l.kind, l.name, l.reason)).collect();
        said.extend(self.failed.iter().map(|f| format!("rolesmith: {f}")));
        said.join("; ")
    }

    /// The fixes rolesmith gives, each once, in its order.
    pub fn fixes(&self) -> Vec<String> {
        let mut fixes: Vec<String> = Vec::new();
        for l in &self.lacks {
            if !fixes.contains(&l.fix) {
                fixes.push(l.fix.clone());
            }
        }
        fixes
    }
}

/// What `rolesmith doctor --project <dir> --json` answered: `None`, nothing
/// lacking; else what is. `ok` is whether it exited 0, `out` its stdout,
/// `err` its stderr. A refusal that names nothing (no rolesmith, a record
/// it cannot read) lacks rolesmith's message itself.
pub fn read_doctor(ok: bool, out: &str, err: &str) -> Option<Lacking> {
    if ok {
        return None;
    }
    let answer: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_default();
    let error = &answer["error"];
    let lacks: Vec<Lack> = serde_json::from_value(error["missing"].clone()).unwrap_or_default();
    let failed = lacks.is_empty().then(|| refusal(error, err));
    Some(Lacking { lacks, failed })
}

/// Why rolesmith refused: its JSON error's message, else its stderr.
pub fn refusal(error: &serde_json::Value, err: &str) -> String {
    let said = error["message"].as_str().map_or_else(|| err.trim().to_string(), str::to_string);
    let said = said.strip_prefix("rolesmith: ").unwrap_or(&said).to_string();
    if said.is_empty() { "it failed and said nothing".into() } else { said }
}

/// How long a role found ready is trusted before it is checked again, as nothing it reads
/// changed: an optokens Secret taken away shows only to a check.
pub const RECHECK_MS: i64 = 15 * 60_000;

/// A role directory's last check, as the daemon keeps it: when it began, what it read of the
/// host then (`stamp`: its record's and the installed programs' times), and whether the role
/// lacked nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict<S> {
    pub at: i64,
    pub stamp: S,
    pub ready: bool,
}

/// What a start asks of a role directory whose host reads `stamp` now, with `kept` its last
/// check: whether its issues may start, and whether a check is due. Never checked, or checked
/// on another stamp, it waits for a check; lacking, it is checked again each time it is asked
/// (so the tick after a fix starts it); ready, it starts, checked again past [`RECHECK_MS`].
pub fn ask<S: PartialEq>(kept: Option<&Verdict<S>>, stamp: &S, now: i64) -> (bool, bool) {
    match kept {
        Some(v) if v.ready && &v.stamp == stamp => (true, now - v.at >= RECHECK_MS),
        _ => (false, true),
    }
}
