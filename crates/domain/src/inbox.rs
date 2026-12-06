//! The owner's inbox on lightbox (ADR 0055): each project with pictures waiting for his
//! verdict, as `lightbox inbox` answers it, and what of it the notices show him: a daily
//! card, a project quiet past `inbox_quiet` only on Monday's, and each review an agent waits
//! on at once.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A review a `lightbox review` opened and the owner has yet to submit: an agent waits on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Awaited {
    pub review: u64,
    pub batch: u64,
    /// When its batch was added (ms).
    pub since: i64,
}

/// A project with pictures waiting for the owner's verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// `host/owner/repo`.
    pub project: String,
    /// How many pictures wait: new, changed and unjudged.
    pub pictures: u64,
    /// When the one waiting longest began to (ms); none while none waits.
    pub since: Option<i64>,
    pub awaited: Vec<Awaited>,
}

impl Waiting {
    /// Whether it is quiet at `now`: no agent waits on it, and its pictures have waited past `quiet` (ms).
    pub fn quiet(&self, now: i64, quiet: i64) -> bool {
        self.awaited.is_empty() && self.since.is_some_and(|s| now - s > quiet)
    }
}

/// The daily inbox card: a line for each project not quiet, and on Monday's one for each quiet one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    /// When it was read (ms).
    pub at: i64,
    pub lines: Vec<Waiting>,
    pub quiet: Vec<Waiting>,
}

/// One review an agent waits on, of `project`, sent at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub project: String,
    pub pictures: u64,
    pub awaited: Awaited,
}

/// The projects `lightbox inbox` answered, `out` its stdout; or why it is no answer.
pub fn read(out: &str) -> Result<Vec<Waiting>, String> {
    let v: Value = serde_json::from_str(out).map_err(|e| format!("lightbox inbox answered no JSON ({e}): {out}"))?;
    let rows = v["inbox"].as_array().ok_or_else(|| format!("lightbox inbox answered no `inbox` list: {out}"))?;
    let ms = |v: &Value| v.as_i64().map(|s| s * 1000);
    let count = |p: &Value| ["new", "changed", "unjudged"].iter().filter_map(|k| p[k].as_u64()).sum();
    rows.iter()
        .map(|r| {
            let project = r["project"].as_str().ok_or_else(|| format!("a project without its name: {r}"))?;
            let awaited = r["awaited"].as_array().into_iter().flatten();
            let awaited = awaited.map(|a| Awaited {
                review: a["review"].as_u64().unwrap_or_default(),
                batch: a["batch"].as_u64().unwrap_or_default(),
                since: ms(&a["since"]).unwrap_or_default(),
            });
            let (pictures, since) = (count(&r["pending"]), ms(&r["since"]));
            Ok(Waiting { project: project.into(), pictures, since, awaited: awaited.collect() })
        })
        .collect()
}

/// The daily card at `now` of `waiting`, a project quiet past `quiet` (ms) on it only
/// `weekly`; none when it would show nothing.
pub fn daily(waiting: Vec<Waiting>, now: i64, quiet: i64, weekly: bool) -> Option<Inbox> {
    let (quiet, lines): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|w| w.quiet(now, quiet));
    let quiet = if weekly { quiet } else { Vec::new() };
    (!lines.is_empty() || !quiet.is_empty()).then_some(Inbox { at: now, lines, quiet })
}

/// Each review an agent waits on in `waiting`, as its card shows it.
pub fn looks(waiting: &[Waiting]) -> impl Iterator<Item = Look> + '_ {
    waiting.iter().flat_map(|w| {
        w.awaited.iter().map(|a| Look { project: w.project.clone(), pictures: w.pictures, awaited: a.clone() })
    })
}
