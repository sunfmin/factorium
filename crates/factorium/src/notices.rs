//! What factorium sends the owner (ADRs 0040, 0043, 0045): every kind, a card, a
//! card's replacement, a reply in a message's thread, a tap's answer, goes through
//! [`App::send_once`] under its typed key ([`Key`]), or, when nothing reads its text again,
//! is queued first ([`App::queue`]) and sent by [`App::send_queued`]. Each is sent once, kept in
//! the database by its key, so a restart sends nothing twice; what fails is tried again each
//! tick, and past `notice_bound` is a finding. The tick's cards are here: each ask and each
//! human item as it comes, the Decided records once a day in a digest, and each ask's card
//! replaced as it settles. How a notice looks and goes is [`crate::feishu`]'s.

use factorium_domain::issue::{self, IssueEvent, Issues};
use factorium_domain::notice::{self, Ask, Cut, Digest, Entry, Human, Key, Notice, NoticeLog, Notices, Shown};
use factorium_domain::settings::{Settings, Text};
use factorium_domain::{decided, issue_id, tracker, watch, when};
use factum::{Aggregate, By, StreamId};
use serde_json::{Value, json};

use crate::feishu::{self, Feishu};
use crate::{Answer, App, Caller};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// What tells which records are overruled: the follow-ups filed for them, and, as read, the
/// owner's comments on each issue.
pub(crate) struct Overrules {
    filed: std::collections::BTreeSet<u64>,
    said: std::collections::BTreeMap<String, Vec<String>>,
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
            let (issue, title, why) = (format!("{}#{}", i.checkout, i.number), i.title.clone(), i.reason.clone());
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

    /// The tick's notices: what it sent, replaced or failed to; none while
    /// `feishu_owner` is unset.
    pub(crate) async fn notify(&self, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let Some(owner) = settings.text(Text::FeishuOwner) else { return Ok(did) };
        let now = self.now();
        let offset = self.host.utc_offset(now);
        let feishu = Feishu { programs: self.host.programs(), owner, offset, now };
        let mut log = self.state::<NoticeLog>(notice::notices_id()).await?;
        for a in self.ask_notices().await? {
            self.send_once(
                &feishu,
                &log,
                Key::Ask { issue: a.issue.clone(), since: a.since },
                Notice::Ask(a),
                &mut did,
            )
            .await?;
        }
        let w = self.state::<watch::Watches>(watch::watch_id()).await?;
        // Whether doctor showed it or not (the watch may run doctor too); a day back at most, so
        // that setting `feishu_owner` sends no stale ones.
        for r in w.reports.iter().filter(|r| r.at > now - DAY) {
            let Some(text) = r.human.clone() else { continue };
            let h = Human { round: r.round, episode: r.episode.clone(), text, at: r.at };
            self.send_once(&feishu, &log, Key::Human(r.round), Notice::Human(h), &mut did).await?;
        }
        let slot = digest_slot(settings, now, offset);
        if log.digest_due(slot) {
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
                let key = Key::Digest { until: cut.until, part };
                self.send_once(&feishu, &log, key, Notice::Digest(d), &mut did).await?;
            }
        }
        self.settle_asks(&feishu, &log, &mut did).await?;
        self.mark_digests(&feishu, &log, &mut did).await?;
        self.follow_answers(&feishu, settings, &log, &mut did).await?;
        Ok(did)
    }

    /// The Decided records made after `from` up to `until`, as the digest lists them.
    async fn digested(&self, from: i64, until: i64) -> Answer<Vec<Entry>> {
        self.number_decided().await?;
        let found = self.records().await?.into_iter().filter(|f| f.at.is_some_and(|at| at > from && at <= until));
        Ok(found.filter_map(|f| Some(Entry::of(&f.record, f.id?, &f.checkout, f.number))).collect())
    }

    /// Sends `n` under `key` unless `log` holds it sent; records its message, or its failure,
    /// which is tried again each tick, its caller's or [`App::send_queued`]'s, and past `notice_bound`
    /// is a finding. Whether it is sent, now or before.
    pub(crate) async fn send_once(
        &self,
        feishu: &Feishu<'_>,
        log: &Notices,
        key: Key,
        n: Notice,
        did: &mut Vec<Value>,
    ) -> Answer<bool> {
        if log.sent.contains_key(&key) {
            return Ok(true);
        }
        match feishu.send(&n, &factorium_domain::id(&key.to_string()).to_string()) {
            Ok(message_id) => {
                did.push(json!({ "sent": key, "message_id": message_id }));
                self.submit::<notice::RecordSent>(notice::Send { key, message_id, notice: n }).await?;
                Ok(true)
            }
            Err(said) => {
                did.push(json!({ "failed": key, "said": said }));
                self.submit::<notice::RecordFailed>(notice::Fail { key, said }).await?;
                Ok(false)
            }
        }
    }

    /// Notices whose text nothing reads again (a tell, a reply, a tap's answer), each under
    /// its key, kept to be sent by [`App::send_queued`], each once.
    pub(crate) async fn queue(&self, parts: Vec<(Key, Notice)>) -> Answer<()> {
        if parts.is_empty() {
            return Ok(());
        }
        self.submit::<notice::QueueNotices>(notice::Queue { parts }).await
    }

    /// Each notice queued and not sent yet, sent ([`App::send_once`]).
    pub(crate) async fn send_queued(&self, feishu: &Feishu<'_>) -> Answer<Vec<Value>> {
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let mut did = Vec::new();
        for (key, n) in log.unsent() {
            self.send_once(feishu, &log, key.clone(), n.clone(), &mut did).await?;
        }
        Ok(did)
    }

    /// Whether `tried` replaced notice `key`'s card, `sent`, by one showing `shown`, recorded;
    /// none tried if it shows it already; one that failed is recorded failing.
    async fn show(
        &self,
        key: &Key,
        sent: &notice::Sent,
        shown: Shown,
        tried: impl FnOnce() -> Result<(), String>,
        did: &mut Vec<Value>,
    ) -> Answer<bool> {
        if sent.shown.as_ref() == Some(&shown) {
            return Ok(false);
        }
        if let Err(said) = tried() {
            let key = Key::Settled(Box::new(key.clone()));
            did.push(json!({ "failed": key, "said": said }));
            self.submit::<notice::RecordFailed>(notice::Fail { key, said }).await?;
            return Ok(false);
        }
        self.submit::<notice::RecordShown>(notice::Show { key: key.clone(), shown }).await?;
        Ok(true)
    }

    /// Each ask's card whose issue's standing changed since it was sent, or
    /// last replaced, replaced by one showing what became of it.
    async fn settle_asks(&self, feishu: &Feishu<'_>, log: &Notices, did: &mut Vec<Value>) -> Answer<()> {
        for (key, sent) in &log.sent {
            let Notice::Ask(ask) = &sent.notice else { continue };
            let Some((checkout, number)) = ask.issue.rsplit_once('#') else { continue };
            let Ok(number) = number.parse() else { continue };
            let status = self.issue(checkout, number).await?.status;
            if matches!(&sent.shown, Some(Shown::Outcome(o)) if o.status == status && status != issue::Status::WaitingForHuman)
            {
                continue;
            }
            let Some(outcome) = notice::outcome(self.issue_history(checkout, number).await?, ask.since) else {
                continue;
            };
            let tried = || feishu.settle(&sent.message_id, ask, &outcome);
            if self.show(key, sent, Shown::Outcome(outcome.clone()), tried, did).await? {
                did.push(json!({ "settled": key, "status": outcome.status, "by": outcome.by }));
            }
        }
        Ok(())
    }

    /// Each digest card of the last week replaced, as the overrules of the
    /// records on it change, by one showing them overruled.
    async fn mark_digests(&self, feishu: &Feishu<'_>, log: &Notices, did: &mut Vec<Value>) -> Answer<()> {
        const WEEK: i64 = 7 * DAY;
        let recent: Vec<_> = log
            .sent
            .iter()
            .filter(|(_, s)| matches!(s.notice, Notice::Digest(_)) && s.at > self.now() - WEEK)
            .collect();
        if recent.is_empty() {
            return Ok(());
        }
        let mut o = self.overrules().await?;
        for (key, sent) in recent {
            let Notice::Digest(d) = &sent.notice else { continue };
            let overruled = self.overruled_on(&mut o, d).await?;
            if sent.shown.is_none() && overruled.is_empty() {
                continue;
            }
            let tried = || feishu.mark(&sent.message_id, d, &overruled);
            if self.show(key, sent, Shown::Overruled(overruled.clone()), tried, did).await? {
                did.push(json!({ "marked": key, "overruled": overruled }));
            }
        }
        Ok(())
    }

    /// What tells which records are overruled ([`App::overruled_on`]): the follow-ups filed.
    pub(crate) async fn overrules(&self) -> Answer<Overrules> {
        let rows = self.rows(tracker::issues(None, true)).await?;
        let filed = rows.iter().filter_map(|r| decided::overrule_titled(&r.title)).collect();
        Ok(Overrules { filed, said: Default::default() })
    }

    /// The records of digest part `d` overruled: by the owner's comment on the record's issue
    /// or, its issue closed, the follow-up it filed (`decided --overrule`).
    pub(crate) async fn overruled_on(&self, o: &mut Overrules, d: &Digest) -> Answer<Vec<String>> {
        let mut overruled = Vec::new();
        for e in &d.entries {
            let Some(n) = decided::parse(&e.id) else { continue };
            if !o.said.contains_key(&e.issue)
                && let Some((checkout, number)) = e.issue.rsplit_once('#')
            {
                let i = self.issue(checkout, number.parse().unwrap_or_default()).await?;
                let owner = i.comments.into_iter().filter(|c| c.by == issue::Author::Owner);
                o.said.insert(e.issue.clone(), owner.map(|c| c.text).collect());
            }
            let commented =
                o.said.get(&e.issue).is_some_and(|t| t.iter().any(|t| decided::overrule_in(n, t).is_some()));
            if commented || o.filed.contains(&n) {
                overruled.push(e.id.clone());
            }
        }
        Ok(overruled)
    }

    /// Doctor's reading of the notices: to whom, or why none is sent; how
    /// many were sent, what fails, and the last digest and the next.
    pub(crate) async fn notices_view(&self, settings: &Settings) -> Answer<Value> {
        let Some(owner) = settings.text(Text::FeishuOwner) else {
            return Ok(json!({
                "to": null,
                "why": "feishu_owner is not set: no ask, human item or digest is sent to the owner; set it to his \
                        Feishu open_id (`settings feishu_owner ou_…`)",
            }));
        };
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let now = self.now();
        let next = digest_slot(settings, now, self.host.utc_offset(now)) + DAY;
        let digest =
            log.digest.map(|c| json!({ "from": when::utc(c.from), "until": when::utc(c.until), "parts": c.parts }));
        Ok(json!({
            "to": owner,
            "sent": log.cards().count(),
            "follows": crate::follows::view(&log),
            "failing": log.failing,
            "last_digest": digest,
            "next_digest": when::utc(if log.digest_due(next - DAY) { now } else { next }),
        }))
    }

    /// What fails to reach the owner, for doctor's findings: none while nothing is sent.
    pub(crate) async fn notices_failing(
        &self,
        settings: &Settings,
    ) -> Answer<std::collections::BTreeMap<Key, notice::Failing>> {
        if settings.text(Text::FeishuOwner).is_none() {
            return Ok(Default::default());
        }
        Ok(self.state::<NoticeLog>(notice::notices_id()).await?.failing)
    }
}

/// When the digest was last due at `now`: `digest_at` on the host's clock, `offset` seconds ahead of UTC.
fn digest_slot(settings: &Settings, now: i64, offset: i64) -> i64 {
    let at = settings.text(Text::DigestAt).and_then(when::minute_of_day);
    when::last_at(now, offset, at.unwrap_or_default())
}
