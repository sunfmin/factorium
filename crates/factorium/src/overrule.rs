//! The owner's overrule of a Decided record (`decided D<n> --overrule`):
//! a comment on the record's issue while it is open, a follow-up issue once
//! it has closed, the overrule its owner's comment (a closed issue's stream
//! has ended). The comments are its one record: `decided D<n>` reads each
//! overrule back from them, keeping no copy.

use factorium_domain::decided;
use factorium_domain::issue::Author;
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

    /// Each overrule of record `n`, `f`, oldest first, read from the
    /// owner's comments on its checkout's issues: on its own issue while it
    /// was open, on the follow-up filed for it once it had closed (a closed
    /// issue takes no comment). Each with when, its text, and the issue it
    /// was said on (`commented`) or the follow-up (`filed`).
    pub(crate) async fn overruled(&self, f: &Found, n: u64) -> Answer<Vec<Value>> {
        let mut all = Vec::new();
        for r in self.rows(factorium_domain::tracker::issues(Some(&f.checkout), true)).await? {
            let issue = self.issue(&r.checkout, r.number).await?;
            let by_owner = issue.comments.into_iter().filter(|c| c.by == Author::Owner);
            for (at, o) in by_owner.filter_map(|c| Some((c.at, decided::overrule_in(n, &c.text)?))) {
                let mut v = json!({ "at": at, "utc": at.map(factorium_domain::when::utc), "text": o.text });
                match o.filed {
                    Some(filed) => v["filed"] = json!(filed),
                    None => v["commented"] = json!(format!("{}#{}", r.checkout, r.number)),
                }
                all.push(v);
            }
        }
        all.sort_by_key(|v| v["at"].as_i64());
        Ok(all)
    }

    /// `decided D<n> --overrule <text>`: the owner undoes record `name`.
    /// Its issue open, a comment as the owner's `issue comment`, which
    /// reaches its live worker at once, the issue readied if it waits for a
    /// person; closed, a ready follow-up on its checkout from the proving
    /// tip, the overrule kept as the owner's comment on it: a closed issue
    /// takes no comment.
    pub async fn decided_overrule(&self, name: &str, text: &str) -> Answer {
        if text.trim().is_empty() {
            return Err(Refusal::new("no_text", "say what the owner wants instead: --overrule \"<text>\""));
        }
        let n = number(name)?;
        let f = self.record(n).await?;
        let (checkout, number) = (f.checkout.as_str(), f.number);
        let id = decided::name(n);
        let issue = self.issue(checkout, number).await?;
        if issue.status != factorium_domain::issue::Status::Closed {
            let shown = self.issue_comment(checkout, number, &decided::overrule_comment(n, &f.record, text)).await?;
            if issue.status == factorium_domain::issue::Status::WaitingForHuman {
                self.issue_ready(checkout, number).await?;
            }
            let mut answer =
                json!({ "id": id, "commented": format!("{checkout}#{number}"), "delivery": shown["delivery"] });
            if let Some(why) = shown.get("undelivered") {
                answer["undelivered"] = why.clone();
            }
            return Ok(answer);
        }
        let c = self.checkout(checkout).await?;
        let tip = self.host.git(&c.path).fetch(&c.proving).map_err(crate::fail("git"))?;
        let based = format!("Based on {checkout} origin/{} {tip}.", c.proving);
        let at = format!("{checkout}#{number}");
        let (title, body) = decided::overrule_issue(n, &f.record, &at, text, &based);
        let filed = self.issue_add(checkout, &title, &body, false, &[]).await?;
        let new = filed["number"].as_u64().expect("an issue shown has its number");
        self.note(checkout, new, Author::Owner, &decided::overrule_filed(n, text, &format!("{checkout}#{new}")))
            .await?;
        Ok(json!({ "id": id, "filed": format!("{checkout}#{new}"), "on": at }))
    }
}
