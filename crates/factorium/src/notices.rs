//! What factorium sends the owner (ADRs 0040, 0043, 0045): every kind, a card, a reply in a
//! message's thread, a tap's answer, is queued under its typed key ([`Key`]) by
//! [`App::queue`], and a card's replacement by its card's key; no tick calls Feishu. One task
//! beside the ticks ([`App::send_beside`]) makes the calls, in the keys' order, and records what
//! came of each, so a call that hangs holds no tick. Each is sent once, kept in the database by
//! its key, which is also its idempotency key, so a restart sends nothing twice; what fails is
//! tried again by the next sender, and past `notice_bound` is a finding. The tick's cards are
//! here: each ask and each human item as it comes, the Decided records once a day in a digest
//! (and with it the lightbox inbox card and looks, ADR 0055), and each ask's card replaced as it settles.
//! How a notice looks and goes is [`crate::feishu`]'s.

use factorium_domain::inbox::{self, Waiting};
use factorium_domain::issue::IssueRef;
use factorium_domain::issue::{self, IssueEvent, Issues};
use factorium_domain::notice::{self, Ask, Cut, Digest, Entry, Human, Key, Notice, NoticeLog, Notices, Shown};
use factorium_domain::settings::{Settings, Text};
use factorium_domain::when::{self, DAY};
use factorium_domain::{decided, issue_id, tracker, watch};
use factorium_host::lightbox::{Lightbox, Unread};
use factum::{Aggregate, By, StreamId};
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::beside::{Task, Work};
use crate::feishu::{self, Feishu};
use crate::{Answer, App, Caller, Refusal};

/// A call to Feishu longer than this (ms) is named in what the sender did.
pub(crate) const SLOW_MS: i64 = 5_000;

/// The sender beside the ticks ([`App::send_beside`]): what it did, and the keys it handled.
pub(crate) struct Sending {
    pub(crate) run: Task<Answer<Called>>,
}

/// What a sender did, for the tick's `notices`, and each key it called Feishu for, or left
/// waiting for one before it that failed.
#[derive(Default)]
pub(crate) struct Called {
    did: Vec<Value>,
    tried: BTreeSet<Key>,
}

impl App {
    /// Every issue that waits for a person, oldest wait first, as its notice asks it.
    pub(crate) async fn ask_notices(&self) -> Answer<Vec<Ask>> {
        let mut asks = Vec::new();
        for r in self.rows(tracker::asking()).await? {
            let i = self.issue(&r.checkout, r.number).await?;
            let history = self.issue_history(&r.checkout, r.number).await?;
            let watch = Caller::Watch.by();
            let (since, by) = issue::asked(history.into_iter().map(|(e, at, by)| (e, at, by == watch))).unzip();
            let question = issue::question(&i.body).to_string();
            let (issue, title, why) = (IssueRef::new(&i.checkout, i.number), i.title.clone(), i.reason.clone());
            asks.push(Ask { issue, title, why, question, since: since.unwrap_or_default(), by });
        }
        asks.sort_by_key(|a| a.since);
        Ok(asks)
    }

    /// Issue `number` of `checkout`'s events, each with when it was decided and by whom.
    pub(crate) async fn issue_history(&self, checkout: &str, number: u64) -> Answer<Vec<(IssueEvent, i64, String)>> {
        let stream = StreamId::new(Issues::NAME, issue_id(checkout, number));
        let mut history = Vec::new();
        for e in self.engine.history(&stream).await? {
            let by = match &e.meta.by {
                By::Principal(p) => p.clone(),
                other => format!("{other:?}"),
            };
            let event: IssueEvent = tracker::decode(&e).map_err(|m| crate::Refusal::new("bad_event", m))?;
            history.push((event, e.meta.now.0, by));
        }
        Ok(history)
    }

    /// The tick's cards, each due queued for the sender beside the ticks: what it did itself,
    /// a digest cut.
    pub(crate) async fn notify(&self, feishu: &Feishu<'_>, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let (now, offset) = (feishu.now, feishu.offset);
        let mut log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let mut due = Vec::new();
        for a in self.ask_notices().await? {
            due.push((Key::Ask { issue: a.issue.to_string(), since: a.since }, Notice::Ask(a)));
        }
        let w = self.state::<watch::Watches>(watch::watch_id()).await?;
        // Whether doctor showed it or not (the watch may run doctor too); a day back at most, so
        // that setting `feishu_owner` sends no stale ones.
        for r in w.reports.iter().filter(|r| r.at > now - DAY) {
            let Some(text) = r.human.clone() else { continue };
            let h = Human { round: r.round, episode: r.episode.clone(), text, at: r.at };
            due.push((Key::Human(r.round), Notice::Human(h)));
        }
        let slot = digest_slot(settings, now, offset);
        let cut = log.digest_due(slot).then_some(slot);
        if cut.is_some() {
            let from = log.digest.map_or(slot - DAY, |c| c.until);
            let parts = feishu::pack(self.digested(from, now).await?).len();
            self.submit::<notice::CutDigest>(Cut { from, until: now, parts }).await?;
            log = self.state::<NoticeLog>(notice::notices_id()).await?;
            did.push(json!({ "digest": when::utc(now), "from": when::utc(from), "parts": parts }));
        }
        if let (Some(cut), unsent) = (log.digest, log.digest_unsent())
            && !unsent.is_empty()
        {
            let parts = feishu::pack(self.digested(cut.from, cut.until).await?);
            for part in unsent {
                let entries = parts.get(part).cloned().unwrap_or_default();
                let d = Digest { until: cut.until, part, of: cut.parts, entries };
                due.push((Key::Digest { until: cut.until, part }, Notice::Digest(d)));
            }
        }
        self.queue(due).await?;
        Box::pin(self.notify_goals(&log, &w, settings)).await?;
        self.notify_inbox(feishu, cut).await?;
        self.settle_asks(&log).await?;
        self.mark_digests(&log).await?;
        self.follow_answers(feishu, settings, &log).await?;
        Ok(did)
    }

    /// The Decided records made after `from` up to `until`, as the digest lists them.
    async fn digested(&self, from: i64, until: i64) -> Answer<Vec<Entry>> {
        self.number_decided().await?;
        let found = self.records().await?.into_iter().filter(|f| f.at.is_some_and(|at| at > from && at <= until));
        Ok(found.filter_map(|f| Some(Entry::of(&f.record, f.id?, &f.checkout, f.number))).collect())
    }

    /// Notices, each under its key, queued for the sender beside the ticks: each sent once.
    pub(crate) async fn queue(&self, parts: Vec<(Key, Notice)>) -> Answer<()> {
        if parts.is_empty() {
            return Ok(());
        }
        self.submit::<notice::QueueNotices>(notice::Queue { parts }).await
    }

    /// The sender beside the ticks: what the last one did, once it ended, collected; and one
    /// started, unless one runs, to send what is queued and make each replacement queued. What
    /// the one collected now tried is left to the next, so a call that fails is tried again
    /// once a tick, as before, and a scenario's ticks end.
    pub(crate) async fn send_beside(&self) -> Answer<Vec<Value>> {
        let sent = match self.beside_collect::<Sending>(|_| true).pop() {
            Some(s) => s.run.result().await.unwrap_or_else(|e| Err(Refusal::new("panicked", e.to_string())))?,
            None => Called::default(),
        };
        if self.beside_any::<Sending>(|_| true) {
            return Ok(sent.did);
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let replaced = log.unshown().map(|(k, ..)| Key::Settled(Box::new(k.clone())));
        if !log.unsent().map(|(k, _)| k.clone()).chain(replaced).any(|k| !sent.tried.contains(&k)) {
            return Ok(sent.did);
        }
        let app = self.alike()?;
        let run = Task::blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a tokio runtime");
            runtime.block_on(async {
                let settings = app.settings().await?;
                let Some(feishu) = app.feishu(&settings) else { return Ok(Called::default()) };
                app.send_due(&feishu).await
            })
        });
        self.beside_add(Work::Sending(Sending { run }));
        Ok(sent.did)
    }

    /// Each notice queued and not sent, in its key's order, sent and recorded; a follow's
    /// replies after one that failed wait for it. Then each card's replacement queued, made and
    /// recorded. What failed is recorded failing.
    async fn send_due(&self, feishu: &Feishu<'_>) -> Answer<Called> {
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let mut sent = Called::default();
        let mut halted = BTreeSet::new();
        for (key, n) in log.unsent() {
            let follow = match key {
                Key::Follow { answer, .. } => Some(answer),
                _ => None,
            };
            // One that waits is left to the next sender too: else each tick starts one for it,
            // which holds a restart for as long as the one before it fails.
            sent.tried.insert(key.clone());
            if follow.is_some_and(|a| halted.contains(a)) {
                continue;
            }
            let id = factorium_domain::id(&key.to_string()).to_string();
            match self.call_timed(key, || feishu.send(n, &id), &mut sent.did) {
                Ok(message_id) => {
                    sent.did.push(json!({ "sent": key, "message_id": message_id }));
                    let (key, notice) = (key.clone(), n.clone());
                    self.submit::<notice::RecordSent>(notice::Send { key, message_id, notice }).await?;
                }
                Err(said) => {
                    halted.extend(follow);
                    self.failed(key.clone(), said, &mut sent.did).await?;
                }
            }
        }
        for (key, card, shown) in log.unshown() {
            let settled = Key::Settled(Box::new(key.clone()));
            sent.tried.insert(settled.clone());
            if let Err(said) = self.call_timed(&settled, || feishu.replace(card, shown), &mut sent.did) {
                self.failed(settled, said, &mut sent.did).await?;
                continue;
            }
            self.submit::<notice::RecordShown>(notice::Show { key: key.clone(), shown: shown.clone() }).await?;
            sent.did.push(match shown {
                Shown::Outcome(o) => json!({ "settled": key, "status": o.status, "by": o.by }),
                Shown::Overruled(overruled) => json!({ "marked": key, "overruled": overruled }),
            });
        }
        Ok(sent)
    }

    /// `call`, Feishu's for `key`, named in `did` when it took over [`SLOW_MS`].
    fn call_timed<T>(&self, key: &Key, call: impl FnOnce() -> T, did: &mut Vec<Value>) -> T {
        let at = self.now();
        let answered = call();
        let ms = self.now() - at;
        if ms > SLOW_MS {
            did.push(json!({ "slow": key, "ms": ms }));
        }
        answered
    }

    /// The call for `key` failed, saying `said`: recorded, tried again by the next sender.
    async fn failed(&self, key: Key, said: String, did: &mut Vec<Value>) -> Answer<()> {
        did.push(json!({ "failed": key, "said": said }));
        self.submit::<notice::RecordFailed>(notice::Fail { key, said }).await
    }

    /// Each ask's card whose issue's standing changed since it was sent, or
    /// last replaced, queued to be replaced by one showing what became of it.
    async fn settle_asks(&self, log: &Notices) -> Answer<()> {
        for (key, sent) in &log.sent {
            let Notice::Ask(ask) = &sent.notice else { continue };
            let (checkout, number) = (ask.issue.checkout.as_str(), ask.issue.number);
            let status = self.issue(checkout, number).await?.status;
            if matches!(&sent.shown, Some(Shown::Outcome(o)) if o.status == status && status != issue::Status::WaitingForHuman)
            {
                continue;
            }
            let Some(outcome) = notice::outcome(self.issue_history(checkout, number).await?, ask.since) else {
                continue;
            };
            let shown = Shown::Outcome(outcome);
            self.submit::<notice::QueueReplace>(notice::Show { key: key.clone(), shown }).await?;
        }
        Ok(())
    }

    /// Each digest card of the last week queued to be replaced, as the overrules of the
    /// records on it change, by one showing them overruled.
    async fn mark_digests(&self, log: &Notices) -> Answer<()> {
        const WEEK: i64 = 7 * DAY;
        let recent: Vec<_> = log
            .sent
            .iter()
            .filter(|(_, s)| matches!(s.notice, Notice::Digest(_)) && s.at > self.now() - WEEK)
            .collect();
        for (key, sent) in recent {
            let Notice::Digest(d) = &sent.notice else { continue };
            let overruled = self.overruled_on(d).await?;
            if sent.shown.is_none() && overruled.is_empty() {
                continue;
            }
            let shown = Shown::Overruled(overruled);
            self.submit::<notice::QueueReplace>(notice::Show { key: key.clone(), shown }).await?;
        }
        Ok(())
    }

    /// The records of digest part `d` overruled, as [`App::overrules`] answers each.
    pub(crate) async fn overruled_on(&self, d: &Digest) -> Answer<Vec<String>> {
        let mut overruled = Vec::new();
        for e in &d.entries {
            let Some(n) = decided::parse(&e.id) else { continue };
            if !self.overrules(n, &e.issue).await?.is_empty() {
                overruled.push(e.id.clone());
            }
        }
        Ok(overruled)
    }

    /// Doctor's reading of the notices: to whom, or why none is sent; how
    /// many were sent, what fails, and the last digest and the next.
    pub(crate) fn notices_view(
        &self,
        settings: &Settings,
        log: &Notices,
        inbox: &Result<Vec<factorium_domain::inbox::Waiting>, String>,
    ) -> Value {
        let Some(owner) = settings.text(Text::FeishuOwner) else {
            return json!({
                "to": null,
                "why": "feishu_owner is not set: no ask, human item or digest is sent to the owner; set it to his \
                        Feishu open_id (`settings feishu_owner ou_…`)",
            });
        };
        let digest =
            log.digest.map(|c| json!({ "from": when::utc(c.from), "until": when::utc(c.until), "parts": c.parts }));
        json!({
            "to": owner,
            "sent": log.cards().count(),
            "follows": crate::follows::view(log),
            "failing": log.failing,
            "last_digest": digest,
            "next_digest": when::utc(self.next_digest(settings, log)),
            // Why no inbox card nor look is sent (ADR 0055), while lightbox answers nothing read.
            "inbox": inbox.as_ref().err(),
        })
    }

    /// What fails to reach the owner. Only the operator needs the log while sending is off.
    pub(crate) async fn notice_findings(
        &self,
        s: &Settings,
        operator: bool,
        f: &mut Vec<watch::Found>,
    ) -> Answer<Notices> {
        let sending = s.text(Text::FeishuOwner).is_some();
        if !sending && !operator {
            return Ok(Notices::default());
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        if sending {
            notice::findings(&log.failing, s, self.now(), f);
        }
        Ok(log)
    }

    /// When the next digest is due (ms): now, if the last slot's is not cut yet.
    pub(crate) fn next_digest(&self, settings: &Settings, log: &Notices) -> i64 {
        let now = self.now();
        let slot = digest_slot(settings, now, self.host.utc_offset(now));
        if log.digest_due(slot) { now } else { slot + DAY }
    }

    /// What `lightbox inbox` answers now, or why factorium reads nothing of it.
    pub(crate) fn inbox(&self) -> Result<Vec<Waiting>, String> {
        Lightbox(self.host.programs()).inbox().map_err(|unread| match unread {
            Unread::Missing => "lightbox is not on PATH: no inbox card or look is sent".into(),
            Unread::Failed(why) => why,
        })
    }

    /// The inbox's notices this tick, queued: a look at each review an agent waits on, once
    /// each; and, `due` the digest's slot when it was cut this tick, the daily inbox card.
    pub(crate) async fn notify_inbox(&self, feishu: &Feishu<'_>, due: Option<i64>) -> Answer<()> {
        let Ok(waiting) = self.inbox() else { return Ok(()) };
        let looks = inbox::looks(&waiting).map(|l| (Key::Look(l.awaited.review), Notice::Look(l)));
        self.queue(looks.collect()).await?;
        let Some(slot) = due else { return Ok(()) };
        if let Some(card) = inbox::daily(waiting, feishu.now) {
            self.queue(vec![(Key::Inbox(slot), Notice::Inbox(card))]).await?;
        }
        Ok(())
    }

    /// Doctor's `reviews`: each project `lightbox inbox` answers now with something new to the
    /// owner, or a review an agent waits on; or why it is unread.
    pub(crate) fn reviews_view(&self, next: i64, read: &Result<Vec<Waiting>, String>) -> Value {
        let next = when::utc(next);
        let waiting = match read {
            Err(why) => return json!({ "why": why, "next": next }),
            Ok(waiting) => waiting.iter().filter(|w| w.new.any() || !w.awaited.is_empty()),
        };
        let projects = waiting.map(|w| {
            json!({
                "project": w.project,
                "acted": w.new.acted,
                "changed": w.new.changed,
                "texts": w.new.texts,
                "awaited": w.awaited.iter().map(|a| a.review).collect::<Vec<_>>(),
            })
        });
        json!({ "read": when::utc(self.now()), "projects": projects.collect::<Vec<_>>(), "next": next })
    }
}

/// When the digest was last due at `now`: `digest_at` on the host's clock, `offset` seconds ahead of UTC.
fn digest_slot(settings: &Settings, now: i64, offset: i64) -> i64 {
    let at = settings.text(Text::DigestAt).and_then(when::minute_of_day);
    when::last_at(now, offset, at.unwrap_or_default())
}
