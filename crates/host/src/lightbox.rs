//! lightbox: what is new to the owner in his inbox, and the reviews agents wait on
//! (sunfmin/lightbox, ADR 0055). Every call is `lightbox …`, run through
//! [`Programs`]; its command lines and what its answers mean are read here
//! and nowhere else. The scenarios' stand-in is `fixture/lightbox.rs`, held
//! to the real one by truefit's lightbox contract (`truefit.toml`). What
//! the notices make of an answer is the domain's to decide.

use std::time::Duration;

use factorium_domain::notice::{Awaited, New, Waiting};
use serde_json::Value;

use crate::shell::Programs;

/// The program every call runs.
const LIGHTBOX: &str = "lightbox";
/// How long a read may take before it is ended, and the inbox unread.
const LIMIT: Duration = Duration::from_secs(10);

/// lightbox, reached through the programs the host runs.
pub struct Lightbox<'a>(pub &'a dyn Programs);

/// Why lightbox gave no answer.
#[derive(serde::Serialize)]
pub enum Unread {
    /// It is not on PATH.
    Missing,
    /// It ran past [`LIMIT`], was refused, or answered no JSON of its inbox: what to say of it.
    Failed(String),
}

impl Lightbox<'_> {
    /// The projects in the owner's inbox (`lightbox inbox`), or why it gave no answer.
    pub fn inbox(&self) -> Result<Vec<Waiting>, Unread> {
        if !self.0.found(LIGHTBOX) {
            return Err(Unread::Missing);
        }
        self.read_inbox().map_err(Unread::Failed)
    }

    fn read_inbox(&self) -> Result<Vec<Waiting>, String> {
        let said = self
            .0
            .run_within(LIGHTBOX, &["inbox"], LIMIT)
            .ok_or_else(|| format!("`lightbox inbox` did not answer within {}s", LIMIT.as_secs()))?;
        if !said.ok {
            let out = [said.err.trim(), said.out.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            return Err(format!("`lightbox inbox` failed: {out}"));
        }
        read(&said.out)
    }
}

/// The projects `lightbox inbox` answered, `out` its stdout; or why it is no answer.
fn read(out: &str) -> Result<Vec<Waiting>, String> {
    let v: Value = serde_json::from_str(out).map_err(|e| format!("lightbox inbox answered no JSON ({e}): {out}"))?;
    let rows = v["inbox"].as_array().ok_or_else(|| format!("lightbox inbox answered no `inbox` list: {out}"))?;
    let count = |v: &Value| v.as_u64().unwrap_or_default();
    rows.iter()
        .map(|r| {
            let project = r["project"].as_str().ok_or_else(|| format!("a project without its name: {r}"))?;
            let awaited = r["awaited"].as_array().into_iter().flatten();
            let awaited = awaited.map(|a| Awaited {
                review: count(&a["review"]),
                batch: count(&a["batch"]),
                since: a["since"].as_i64().unwrap_or_default() * 1000,
            });
            let (alignment, texts) = (&r["alignment"], count(&r["pending"]["text"]));
            let new = New { acted: count(&alignment["acted"]), changed: count(&alignment["changed"]), texts };
            Ok(Waiting { project: project.into(), new, awaited: awaited.collect() })
        })
        .collect()
}
