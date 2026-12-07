//! lightbox: the owner's inbox of pictures and text items waiting for his verdict
//! (sunfmin/lightbox, ADR 0055). Every call is `lightbox …`, run through
//! [`Programs`]; its command lines and what its answers mean are read here
//! and nowhere else. The scenarios' stand-in is `fixture/lightbox.rs`, held
//! to the real one by truefit's lightbox contract (`truefit.toml`). What
//! the notices make of an answer is the domain's to decide.

use std::time::Duration;

use factorium_domain::inbox::{Awaited, Waiting};
use serde_json::Value;

use crate::shell::Programs;

/// The program every call runs.
const LIGHTBOX: &str = "lightbox";
/// How long a read may take before it is ended, and the inbox unread.
const LIMIT: Duration = Duration::from_secs(10);

/// lightbox, reached through the programs the host runs.
pub struct Lightbox<'a>(pub &'a dyn Programs);

/// Why lightbox gave no answer.
pub enum Unread {
    /// It is not on PATH.
    Missing,
    /// It ran past [`LIMIT`], was refused, or answered no JSON of its inbox: what to say of it.
    Failed(String),
}

impl Lightbox<'_> {
    /// The projects with pictures waiting (`lightbox inbox`), or why it gave no answer.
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
            // Text items (lightbox ADR 0013); an older lightbox answers none.
            let texts = r["pending"]["text"].as_u64().unwrap_or_default();
            // The cards its inbox page deals the pictures into (lightbox 0.1.47); an older lightbox answers none.
            let cards = r["cards"].as_u64();
            Ok(Waiting { project: project.into(), pictures, cards, texts, since, awaited: awaited.collect() })
        })
        .collect()
}
