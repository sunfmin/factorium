//! `factorium changes`: factum's log read from a cursor on, each event one
//! change ([`factorium_domain::changes`]), and the cursor a read answers
//! beside what it read, so its caller follows on from it without a gap.

use std::collections::BTreeMap;
use std::time::Duration;

use factorium_domain::changes::{self, PAGE, Position};
use factorium_domain::issue::{Issue, Issues, Outcome, Until};
use factorium_domain::issue_id;
use factorium_domain::tracker::{self, TRACKER};
use factum::{Aggregate, Event, Store, Uuid};
use serde_json::{Map, Value, json};

use crate::{Answer, App, Refusal};

/// How often `--follow` and `issue wait` read the log for what committed since: as
/// agent-cli's `changes --follow` and `job follow` read.
const POLL: Duration = Duration::from_millis(20);

/// How many events one read of the log takes.
const READ: usize = 1000;

impl App {
    /// The log's current position: from the tracker's checkpoint, which
    /// stands at or near its end, on to the last event committed.
    pub(crate) async fn head(&self) -> Answer<Position> {
        let store = self.engine.store();
        let checkpoint = store.checkpoint(TRACKER).await.map_err(factum::Error::from)?;
        let mut at = checkpoint.map(|c| c.position).unwrap_or_default();
        loop {
            let page = store.read_log(at, READ).await.map_err(factum::Error::from)?;
            match page.last() {
                Some(e) => at = e.position,
                None => return Ok(at),
            }
        }
    }

    /// What `read` answers, an object, with `cursor`: the log's position
    /// before it read, so a change it saw may come again after it, and
    /// none it missed is left out. A doctor that finds the store
    /// unreadable answers it null.
    pub async fn read_whole(&self, read: impl Future<Output = Answer>) -> Answer {
        let cursor = self.head().await.map(changes::cursor);
        let mut answer = read.await?;
        answer["cursor"] = match cursor {
            Ok(c) => json!(c),
            Err(_) if answer.get("unreadable").is_some() => Value::Null,
            Err(e) => return Err(e),
        };
        Ok(answer)
    }

    /// `changes`: at most `limit` changes after `since` (none: the log's
    /// start), of `kind` alone if given, and the cursor to pass next;
    /// `limit` 0, none and the log's current cursor.
    pub async fn changes(&self, since: Option<&str>, kind: Option<&str>, limit: usize) -> Answer {
        if limit == 0 {
            return Ok(json!({ "changes": [], "cursor": changes::cursor(self.head().await?) }));
        }
        let mut at = after(since)?;
        let found = self.next(&mut at, kind, limit).await?;
        Ok(json!({ "changes": self.named(found).await?, "cursor": changes::cursor(at) }))
    }

    /// `changes --follow`: each change after `since` handed to `emit` as it
    /// commits, the log read every [`POLL`]; it ends, answering nothing to
    /// print, once `emit` cannot hand one on, its reader gone.
    pub async fn follow(
        &self,
        since: Option<&str>,
        kind: Option<&str>,
        mut emit: impl FnMut(&Value) -> bool,
    ) -> Answer {
        let mut at = after(since)?;
        loop {
            let found = self.next(&mut at, kind, PAGE).await?;
            if found.is_empty() {
                tokio::time::sleep(POLL).await;
                continue;
            }
            if !self.named(found).await?.iter().all(&mut emit) {
                return Ok(Value::Null);
            }
        }
    }

    /// Up to `limit` events after `at`, of `kind` alone if given, `at`
    /// moved past each read: to the last taken once `limit` are, else to
    /// the log's end.
    pub(crate) async fn next(&self, at: &mut Position, kind: Option<&str>, limit: usize) -> Answer<Vec<Event>> {
        let mut found = Vec::new();
        while found.len() < limit {
            let page = self.engine.store().read_log(*at, READ).await.map_err(factum::Error::from)?;
            let short = page.len() < READ;
            for e in page {
                *at = e.position;
                if kind.is_none_or(|k| e.stream.aggregate == k) {
                    found.push(e);
                    if found.len() == limit {
                        break;
                    }
                }
            }
            if short {
                break;
            }
        }
        Ok(found)
    }

    /// Each of `events` as its change, named as factorium's answers name
    /// what it is of: an issue's `checkout` and `number`, a worker's
    /// `worker` too, a checkout's own streams' `checkout`. The tracker is
    /// caught up first ([`App::rows`]), so it holds a row for each.
    async fn named(&self, events: Vec<Event>) -> Answer<Vec<Value>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let mut names: BTreeMap<Uuid, Map<String, Value>> = BTreeMap::new();
        for c in self.rows(tracker::checkouts()).await? {
            for id in changes::of_checkout(&c.name) {
                names.insert(id, Map::from_iter([("checkout".to_owned(), json!(c.name))]));
            }
        }
        let mut out = Vec::with_capacity(events.len());
        for e in &events {
            let id = e.stream.id;
            if let std::collections::btree_map::Entry::Vacant(vacant) = names.entry(id) {
                let row = match tracker::naming(&e.stream.aggregate) {
                    Some(table) => self.engine.row(TRACKER, table, &id.to_string()).await?,
                    None => None,
                };
                vacant.insert(row.as_ref().map(tracker::names).unwrap_or_default());
            }
            out.push(changes::change(e, &names[&id]));
        }
        Ok(out)
    }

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
                return Ok(wait_answer(&issues, until));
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

/// What `issue wait` answers of `issues`: one not ended as `until` says timed out.
fn wait_answer(issues: &[Issue], until: Until) -> Value {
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

/// The position `since` names, the log's start when none; refused
/// `bad_cursor` when it is no cursor factorium handed out.
fn after(since: Option<&str>) -> Answer<Position> {
    since.map_or(Ok(Position::default()), |c| changes::position(c).map_err(|m| Refusal::new("bad_cursor", m)))
}
