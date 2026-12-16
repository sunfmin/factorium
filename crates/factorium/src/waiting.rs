//! A single pass over waiting workers supplies doctor's findings and the
//! latest change that calls the watch before its next scheduled look.

use factorium_domain::tracker;
use factorium_domain::watch::Found;
use factorium_domain::worker::{Status, Waiting, Workers};
use factum::Value;
use serde_json::json;

use crate::{Answer, App};

impl App {
    /// A refused done has its own episode, ahead of all ordinary waits,
    /// even when the worker is parked or waiting on a limit.
    pub(crate) async fn waiting_findings(
        &self,
        f: &mut Vec<Found>,
        view: Option<&mut Value>,
        since: Option<i64>,
    ) -> Answer<bool> {
        let mut due = since.is_none();
        let mut waiting = Vec::new();
        for row in self.rows(tracker::workers(Some(Status::Waiting), false)).await? {
            let wk = self.state::<Workers>(row.worker).await?;
            let on = self.issue(&row.checkout, row.number).await?;
            due |= Some(row.state.since) > since || wk.done_refused > since;
            let heard = on
                .heard_since(row.state.since)
                .map(|n| {
                    due |= n.at > since;
                    n.text.clone()
                })
                .collect();
            waiting.push((row, wk.wait, wk.done_refused, on, heard));
        }
        if !due {
            return Ok(false);
        }

        let (mut parked, mut limited, mut ordinary) = (Vec::new(), Vec::new(), Vec::new());
        for (row, wait, refused, on, heard) in waiting {
            let id = row.worker;
            let issue = format!("{}#{}", row.checkout, row.number);
            let why = row.state.why.unwrap_or_default();
            // A limited worker's issue can also have unmet blockers. Show
            // both to the operator, but only the reset can release it.
            let mut waits = Vec::new();
            if wait.parked() {
                for w in self.blockers(&on).await?.into_iter().filter(|w| w.met.is_none()) {
                    waits.push(json!({"on": w.on, "why": w.why}));
                }
                if view.is_some() && !waits.is_empty() {
                    parked.push(json!({"worker": id, "issue": issue, "why": why, "waits_for": waits}));
                }
            }
            let ordinary_wait = match wait {
                Waiting::Limited { until } => {
                    if view.is_some() {
                        limited.push(json!({"worker": id, "issue": issue, "why": why, "until": until}));
                    }
                    false
                }
                Waiting::Parked(_) => waits.is_empty(),
                Waiting::Watch => true,
                Waiting::None | Waiting::Declared(_) => continue,
            };
            if refused.is_some() {
                f.push(Found {
                    key: format!("worker:{id}:done"),
                    what: format!(
                        "worker {id} on {issue} ran `factorium worker done` while it waited, refused: it says its work \
                         is committed. It waits because: {why}"
                    ),
                    fix: "read its worktree and the comments on its issue; if its work is done, `factorium watch restart` \
                          it (then it runs done again), else restart it told what is left, or leave its issue to a person \
                          (`issue wait-for-human`)"
                        .into(),
                    heard,
                    quiet: false,
                    owner: false,
                });
            } else if ordinary_wait {
                ordinary.push(Found {
                    key: format!("worker:{id}"),
                    what: format!("worker {id} on {issue} waits: {why}"),
                    fix: "read its terminal and worktree and the comments on its issue; fix what stops it, then \
                          `factorium watch restart` or `tell` it, or leave its issue to a person (`issue wait-for-human`)"
                        .into(),
                    heard,
                    quiet: false,
                    owner: false,
                });
            }
        }
        f.extend(ordinary);
        if let Some(v) = view {
            v["parked"] = Value::Array(parked);
            v["limited"] = Value::Array(limited);
        }
        Ok(true)
    }
}
