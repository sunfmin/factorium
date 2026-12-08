//! Where an issue's time went: `spent`, and the `spent` an issue's answer
//! carries, both read from its started attempts.

use factorium_domain::issue::Issue;
use factorium_domain::spent;
use factorium_domain::steps::Steps;
use factorium_domain::tracker;
use factorium_domain::when::Since;
use factorium_domain::worker::{Started, Status as WorkerStatus, Tokens, Workers};
use factum::Aggregate;
use serde_json::json;

use crate::{Answer, App, Refusal};

/// An attempt of an issue that started: its number, its worker, its
/// start, whether it ended, and its end and tokens: as recorded when it
/// ended, a live one's now and as its session files say now.
struct Attempt {
    attempt: u32,
    worker: factum::Uuid,
    st: Started,
    ended: bool,
    end: i64,
    tokens: Option<Tokens>,
}

impl Attempt {
    /// Its time, from its start to its end, in ms.
    fn took(&self) -> i64 {
        (self.end - self.st.at).max(0)
    }
}

impl App {
    /// `spent`: where the time of `checkout`'s issues went, those numbered
    /// within `numbers` (none: all of them), each attempt's from `since` on
    /// (none: from its start); an attempt that ended before `since` is left
    /// out, and an issue with no attempt left. With no checkout: each
    /// checkout's `landings`, a row each with its `checkout`, the numbers its
    /// own `spent` gives from `since`.
    pub async fn spent_of(&self, checkout: Option<&str>, numbers: Option<(u64, u64)>, since: Option<Since>) -> Answer {
        let since = since.map(|s| s.at(self.now()));
        let Some(checkout) = checkout else {
            let mut rows = Vec::new();
            for c in self.listed().await? {
                let mut row = json!(self.spent_in(&c.name, None, since).await?.landings);
                row["checkout"] = json!(c.name);
                rows.push(row);
            }
            return Ok(json!({ "since": since, "checkouts": rows }));
        };
        let mut answer = json!(self.spent_in(checkout, numbers, since).await?);
        (answer["checkout"], answer["since"]) = (json!(checkout), json!(since));
        Ok(answer)
    }

    async fn spent_in(&self, checkout: &str, numbers: Option<(u64, u64)>, since: Option<i64>) -> Answer<spent::Spent> {
        self.checkout(checkout).await?;
        if let Some((n, _)) = numbers.filter(|(from, to)| from == to) {
            self.issue(checkout, n).await?;
        }
        let rows = self.rows(tracker::issues(Some(checkout), true)).await?;
        let mut issues = Vec::new();
        for r in rows.iter().filter(|r| numbers.is_none_or(|(from, to)| from <= r.number && r.number <= to)) {
            let i = self.issue(checkout, r.number).await?;
            let mut attempts = Vec::new();
            for a in self.attempts(&i, true).await? {
                let from = since.map_or(a.st.at, |s| s.max(a.st.at));
                if a.end >= from {
                    let steps = self.attempt_steps(a.worker, &a.st).await?;
                    attempts.push(spent::Attempt { from, to: a.end, tokens: a.tokens, steps });
                }
            }
            if !attempts.is_empty() {
                issues.push(spent::Issue { number: i.number, title: i.title.clone(), attempts });
            }
        }
        Ok(spent::spent(&issues))
    }

    /// What issue `i` took: each attempt's time, from its start to its end
    /// (a live one's, to now), in ms, and the tokens its session spent, as
    /// recorded when it ended (a live one's, as its session files say now;
    /// `null`: its harness's files do not say); and their sums, `tokens`
    /// summing the attempts that say. Each attempt answers too the role it
    /// started with and the hash of what that role gave it (`null`: none);
    /// with `steps`, where its time went.
    pub(crate) async fn issue_spent(&self, i: &Issue, steps: bool) -> Answer<serde_json::Value> {
        let (mut ms, mut tokens, mut attempts) = (0, None::<Tokens>, Vec::new());
        for a in self.attempts(i, true).await? {
            let (st, took) = (&a.st, a.took());
            (ms, tokens) = (ms + took, Tokens::summed(tokens, a.tokens));
            let mut shown = json!({ "attempt": a.attempt, "worker": a.worker, "harness": st.harness,
                "account": st.account, "ended": a.ended, "ms": took, "tokens": a.tokens,
                "role": st.role.as_ref().map(|r| json!({ "dir": r.dir, "from": r.from })),
                "role_hash": st.role.as_ref().map(|r| &r.read.hash) });
            if steps {
                shown["steps"] = json!(self.attempt_steps(a.worker, st).await?);
            }
            attempts.push(shown);
        }
        Ok(json!({ "ms": ms, "tokens": tokens, "attempts": attempts }))
    }

    /// The time issue `i` took, in ms: what [`App::issue_spent`] answers as
    /// `ms`, without opening a live attempt's session files.
    pub(crate) async fn issue_ms(&self, i: &Issue) -> Answer<i64> {
        Ok(self.attempts(i, false).await?.iter().map(Attempt::took).sum())
    }

    /// Issue `i`'s attempts that started, first first; a live one's tokens
    /// read from its session files only with `live_tokens` (none without).
    async fn attempts(&self, i: &Issue, live_tokens: bool) -> Answer<Vec<Attempt>> {
        let mut all = Vec::new();
        for attempt in 1..=i.attempts {
            let worker = factorium_domain::worker_id(&i.checkout, i.number, attempt);
            let wk = self.state::<Workers>(worker).await?;
            let Some(st) = wk.started else { continue };
            let ended = wk.status == WorkerStatus::Ended;
            let (end, tokens) = match (ended, live_tokens) {
                (true, _) => (wk.since, wk.spent),
                (false, true) => (self.now(), self.spent(&st)),
                (false, false) => (self.now(), None),
            };
            all.push(Attempt { attempt, worker, st, ended, end, tokens });
        }
        Ok(all)
    }

    /// Where `worker`'s time went, from its events, its heavy runs' rows and
    /// its session's outbox, `st` its start.
    async fn attempt_steps(&self, worker: factum::Uuid, st: &Started) -> Answer<Steps> {
        use factorium_domain::outbox::{OutboxEvent, Outboxes, outbox_id};
        use factorium_domain::worker::WorkerEvent;
        let events: Vec<(i64, WorkerEvent)> = self.timed(factum::StreamId::new(Workers::NAME, worker)).await?;
        let outbox: Vec<(i64, OutboxEvent)> =
            self.timed(factum::StreamId::new(Outboxes::NAME, outbox_id(&st.terminal))).await?;
        let runs = self.rows(tracker::runs_of(worker)).await?;
        Ok(factorium_domain::steps::steps(&events, &runs, &outbox, self.now()))
    }

    /// The events of `stream`, each as its aggregate's own type, with the time the log took it.
    pub(crate) async fn timed<E: serde::de::DeserializeOwned>(
        &self,
        stream: factum::StreamId,
    ) -> Answer<Vec<(i64, E)>> {
        let history = self.engine.history(&stream).await?;
        let decoded = history.iter().map(|e| tracker::decode(e).map(|d| (e.meta.now.0, d)));
        decoded.collect::<Result<_, _>>().map_err(|m| Refusal::new("bad_event", m))
    }
}
