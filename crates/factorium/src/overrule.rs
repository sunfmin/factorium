//! The owner's overrule of a Decided record (`decided D<n> --overrule`):
//! a comment on the record's issue while open, else a follow-up issue
//! holding it as a comment. `decided D<n>` reads them back, keeping no copy.

use factorium_domain::decided;
use factorium_domain::issue::{Author, Status};
use serde_json::{Value, json};

use crate::issues::Found;
use crate::{Answer, App, Refusal};

/// A record as `decided` answers it: its fields, number, issue and when.
pub(crate) fn shown(f: &Found) -> Value {
    let at = f.at.unwrap_or_default();
    let mut v = json!(f.record);
    v["id"] = json!(f.id.map(decided::name));
    v["issue"] = json!(format!("{}#{}", f.checkout, f.number));
    (v["at"], v["utc"]) = (json!(at), json!(factorium_domain::when::utc(at)));
    v
}

/// The number a record's name says, refused (`bad_id`) unless it says one.
pub(crate) fn number(name: &str) -> Answer<u64> {
    decided::parse(name)
        .ok_or_else(|| Refusal::new("bad_id", format!("`{name}`: name a Decided record as D<n>, e.g. D17")))
}

impl App {
    /// Record `n`, whatever its age, any record without a number numbered
    /// first; refused (`no_record`) when no record has it.
    pub(crate) async fn record(&self, n: u64) -> Answer<Found> {
        self.number_decided().await?;
        let found = self.records().await?.into_iter().find(|f| f.id == Some(n));
        found.ok_or_else(|| Refusal::new("no_record", format!("no Decided record is {}", decided::name(n))))
    }

    /// Each overrule of record `n`, `f`, oldest first, read from the owner's
    /// comments on its checkout's issues: on its own (`commented`), or on the
    /// follow-up filed once it had closed (`filed`), as a closed issue takes none.
    pub(crate) async fn overruled(&self, f: &Found, n: u64) -> Answer<Vec<Value>> {
        let mut all = Vec::new();
        for r in self.rows(factorium_domain::tracker::issues(Some(&f.checkout), true)).await? {
            let on = format!("{}#{}", r.checkout, r.number);
            let how = if r.number == f.number { "commented" } else { "filed" };
            for c in self.issue(&r.checkout, r.number).await?.comments.into_iter().filter(|c| c.by == Author::Owner) {
                if let Some(text) = decided::overrule_in(n, &c.text) {
                    let utc = c.at.map(factorium_domain::when::utc);
                    all.push(json!({ "at": c.at, "utc": utc, "text": text, how: on }));
                }
            }
        }
        all.sort_by_key(|v| v["at"].as_i64());
        Ok(all)
    }

    /// `decided D<n> --overrule <text>`: the owner undoes record `name`. Its
    /// issue open, a comment as `issue comment` makes, the issue readied if it
    /// waits for a person; closed, a ready follow-up from the proving tip,
    /// the overrule the owner's comment on it.
    pub async fn decided_overrule(&self, name: &str, text: &str) -> Answer {
        if text.trim().is_empty() {
            return Err(Refusal::new("no_text", "say what the owner wants instead: --overrule \"<text>\""));
        }
        let n = number(name)?;
        let f = self.record(n).await?;
        let (checkout, number, id) = (f.checkout.as_str(), f.number, decided::name(n));
        let status = self.issue(checkout, number).await?.status;
        if status != Status::Closed {
            let shown =
                self.issue_comment(checkout, number, &decided::overrule_comment(n, &f.record, text, false)).await?;
            if status == Status::WaitingForHuman {
                self.issue_ready(checkout, number).await?;
            }
            let (delivery, undelivered) = (&shown["delivery"], shown.get("undelivered"));
            return Ok(
                json!({ "id": id, "commented": format!("{checkout}#{number}"), "delivery": delivery, "undelivered": undelivered }),
            );
        }
        let c = self.checkout(checkout).await?;
        let tip = self.host.git(&c.path).fetch(&c.proving).map_err(crate::fail("git"))?;
        let (based, at) = (format!("Based on {checkout} origin/{} {tip}.", c.proving), format!("{checkout}#{number}"));
        let (title, body) = decided::overrule_issue(n, &f.record, &at, text, &based);
        let new = self.issue_add(checkout, &title, &body, false, &[]).await?["number"].as_u64().unwrap_or_default();
        self.note(checkout, new, Author::Owner, &decided::overrule_comment(n, &f.record, text, true)).await?;
        Ok(json!({ "id": id, "filed": format!("{checkout}#{new}"), "on": at }))
    }
}
