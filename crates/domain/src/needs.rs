//! What a role directory needs on this host before a worker starts with it
//! (factorium#277), as host's `Rolesmith` reads it of the roles its
//! `rolesmith.toml` records. A program it lacks is installed first; what is
//! still lacking after, an optokens Secret among it, holds the role's issues
//! and is the watch's, each thing named with the fix rolesmith gives. And what a repo's gate needs of it
//! ([`GateLack`]).

use serde::{Deserialize, Serialize};

use crate::watch::Found;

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

/// How long one check runs before it counts as failed, s: it takes seconds, more on a loaded host.
pub const CHECK_LIMIT_S: u64 = 60;

/// How long what the checks found is trusted while its gate asks, s, and how long it is kept
/// once none does.
pub const RECHECK_S: i64 = 60;

/// How many of the last lines a check printed a finding quotes.
pub const SAID_LINES: usize = 3;

/// One of a checkout's `[gate.needs]` that this host lacks: its check failed. No gate of the
/// checkout runs, and none is red, until it passes
/// (docs/adr/0075-a-gate-declares-what-it-needs-of-the-host.md).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateLack {
    pub name: String,
    /// How its check failed and the last lines it said: how to fix it.
    pub said: String,
}

impl GateLack {
    /// Doctor's finding of it, for `checkout`.
    pub fn found(&self, checkout: &str) -> Found {
        let GateLack { name, said } = self;
        Found::new(
            format!("need:{checkout}:{name}"),
            format!(
                "this host lacks `{name}`, which the gate of {checkout} needs ([gate.needs] in its factorium.toml), so \
                 its landings and promotion wait, none of them red for it: {said}"
            ),
            format!(
                "do what its check says: {said}. It is checked again while a gate waits for it, and the gate starts \
                 once it passes; where the check itself is wrong, fix it in the repo's factorium.toml"
            ),
        )
    }
}

/// The names of `lacks`, as one line.
pub fn named(lacks: &[GateLack]) -> String {
    lacks.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", ")
}
