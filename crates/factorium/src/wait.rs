//! `issue wait`: reads the issues it names once, then follows factum's log
//! from the cursor taken before that read, reading an issue again only when
//! a change of it comes, until each has ended as it waits for, or its timeout.

use factorium_domain::issue::{Issue, Issues, Outcome, Until};
use factorium_domain::issue_id;
use factum::Aggregate;
use serde_json::json;

use crate::changes::POLL;
use crate::{Answer, App};

impl App {
    /// Waits until each of `numbers` of `checkout` has ended as `until`
    /// says, or `timeout` ms have passed. Answers each issue's status,
    /// reason, commit (landed) and outcome, the worst of them as the
    /// answer's `outcome`, and its exit code as `code`.
    pub async fn issue_wait(&self, checkout: &str, numbers: &[u64], until: Until, timeout: Option<i64>) -> Answer {
        let deadline = timeout.map(|ms| self.now().saturating_add(ms));
        // The cursor before the read: a change after it is followed, none missed.
        let mut at = self.head().await?;
        let ids: Vec<_> = numbers.iter().map(|&n| issue_id(checkout, n)).collect();
        let mut issues = Vec::with_capacity(numbers.len());
        for &n in numbers {
            issues.push(self.issue(checkout, n).await?);
        }
        let poll = POLL.as_millis() as i64;
        loop {
            let now = self.now();
            let timed_out = deadline.is_some_and(|d| now >= d);
            if timed_out || issues.iter().all(|i| i.ended(until).is_some()) {
                return Ok(answer(&issues, until));
            }
            let left = deadline.map_or(poll, |d| (d - now).min(poll));
            self.clock.sleep(left as u64).await;
            let changed = self.next(&mut at, Some(Issues::NAME), usize::MAX).await?;
            for (k, &n) in numbers.iter().enumerate() {
                if changed.iter().any(|e| e.stream.id == ids[k]) {
                    issues[k] = self.issue(checkout, n).await?;
                }
            }
        }
    }
}

/// What the waiter answers of `issues`: one not ended as `until` says timed out.
fn answer(issues: &[Issue], until: Until) -> serde_json::Value {
    let outcome = |i: &Issue| i.ended(until).unwrap_or(Outcome::Timeout);
    let worst = issues.iter().map(outcome).max().unwrap_or(Outcome::Landed);
    json!({
        "outcome": worst,
        "code": worst.code(),
        "issues": issues.iter().map(|i| json!({
            "checkout": i.checkout,
            "number": i.number,
            "title": i.title,
            "status": i.status,
            "reason": i.reason,
            "commit": i.landed_as(),
            "outcome": outcome(i),
        })).collect::<Vec<_>>(),
    })
}
