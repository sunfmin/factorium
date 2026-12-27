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

use factorium_domain::issue::{self, History, IssueRef, Status};
use factorium_domain::notice::{
    self, Ask, Course, Cut, Digest, End, Follow, Human, Inbox, Key, Look, Notice, NoticeLog, Notices, Part, Reply,
    Shown, Waiting, follow_due,
};
use factorium_domain::notice::{Briefing, QueueBriefing, SubmitBriefing};
use factorium_domain::settings::{Settings, Text, Time};
use factorium_domain::when::{self, DAY};
use factorium_domain::worker::{Started, Workers};
use factorium_domain::{tracker, watch};
use factorium_host::{Lightbox, Unread};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use crate::beside::{Task, Work};
use crate::feishu::{self, Feishu};
use crate::{Answer, App, Refusal};

/// A notification pass can have several cards and follows for the same issue.
/// Share one reading within the pass. The next tick sees new events.
pub(crate) type Histories = BTreeMap<IssueRef, History>;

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

/// How much of a worker's comment a follow reply shows.
const FOLLOW_SHOWN: usize = 300;

async fn cached<'a>(app: &App, histories: &'a mut Histories, at: &IssueRef) -> Answer<&'a History> {
    Ok(match histories.entry(at.clone()) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => e.insert(app.history(at).await?),
    })
}

impl App {
    pub async fn moontractor_submit(&self, bytes: &[u8]) -> Answer {
        let settings = self.settings().await?;
        if settings.text(Text::Moontractor) != Some("on") || settings.text(Text::FeishuOwner).is_none() {
            return Err(Refusal::new("moontractor_off", "set feishu_owner and opt in with settings moontractor on"));
        }
        let bad = || Refusal::new("bad_briefing", "give one bounded JSON object as moontractor submit --help shows");
        if bytes.len() > Briefing::INPUT_BYTES {
            return Err(bad());
        }
        let briefing: Briefing = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let key = briefing.key();
        let offset = self.host.utc_offset(self.now());
        let events = self.decide::<QueueBriefing>(SubmitBriefing { briefing, offset }).await?;
        let mut receipt = self.moontractor_receipt(&key).await?;
        receipt["duplicate"] = json!(events.is_empty());
        Ok(receipt)
    }

    pub async fn moontractor_receipt(&self, key: &str) -> Answer {
        if !Briefing::valid_key(key) {
            return Err(Refusal::new("bad_briefing", "give digest:YYYY-MM-DD or alert:ID"));
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        Ok(json!({"key":key, "status":log.receipt(key), "duplicate":false}))
    }

    /// Every issue of a listed checkout that waits for a person, oldest wait first, as its notice asks it.
    pub(crate) async fn ask_notices(&self, histories: &mut Histories) -> Answer<Vec<Ask>> {
        let listed = self.listed().await?;
        let mut asks = Vec::new();
        for r in self.rows(tracker::asking()).await?.into_iter().filter(|r| listed.iter().any(|c| c.name == r.checkout))
        {
            let i = self.issue(&r.checkout, r.number).await?;
            let issue = IssueRef::new(&i.checkout, i.number);
            let (since, by) = cached(self, histories, &issue).await?.asked().unzip();
            let question = issue::question(&i.body).to_string();
            let (title, why) = (i.title, i.reason);
            asks.push(Ask { issue, title, why, question, since: since.unwrap_or_default(), by });
        }
        asks.sort_by_key(|a| a.since);
        Ok(asks)
    }

    /// The tick's cards, each due queued for the sender beside the ticks: what it did itself,
    /// a digest cut.
    pub(crate) async fn notify(&self, feishu: &Feishu<'_>, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let (now, offset) = (feishu.now, feishu.offset);
        let mut log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let mut due = Vec::new();
        let mut histories = Histories::default();
        for a in self.ask_notices(&mut histories).await? {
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
        if let Some(d) = w.down.as_ref().filter(|d| now - d.since >= watch::DOWN_TOLD_MS) {
            due.push((Key::WatchDown(d.since), Notice::WatchDown(d.clone())));
        }
        let slot = digest_slot(settings, now, offset);
        let cut = log.digest_due(slot).then_some(slot);
        let mut packed = None;
        if cut.is_some() {
            let from = log.digest.map_or(slot - DAY, |c| c.until);
            let cards = feishu::pack(self.digested(from, now).await?);
            let parts = cards.len();
            let digest = Cut { from, until: now, parts };
            packed = Some((digest, cards));
            self.submit::<notice::CutDigest>(digest).await?;
            log = self.state::<NoticeLog>(notice::notices_id()).await?;
            did.push(json!({ "digest": when::utc(now), "from": when::utc(from), "parts": parts }));
        }
        if let (Some(cut), unsent) = (log.digest, log.digest_unsent())
            && !unsent.is_empty()
        {
            // Reuse the cards just counted if this cut won.
            let parts = match packed {
                Some((ours, cards)) if ours == cut => cards,
                _ => feishu::pack(self.digested(cut.from, cut.until).await?),
            };
            for part in unsent {
                let entries = parts.get(part).cloned().unwrap_or_default();
                let d = Digest { until: cut.until, part, of: cut.parts, entries };
                due.push((Key::Digest { until: cut.until, part }, Notice::Digest(d)));
            }
        }
        self.queue(due).await?;
        Box::pin(self.notify_goals(&log, &w, settings)).await?;
        self.notify_inbox(feishu, cut).await?;
        self.settle_asks(&log, &mut histories).await?;
        self.mark_digests(&log).await?;
        self.follow_answers(feishu, settings, &log, &mut histories).await?;
        Ok(did)
    }

    /// Notices, each under its key, queued for the sender beside the ticks: each sent once.
    pub(crate) async fn queue(&self, parts: Vec<(Key, Notice)>) -> Answer<()> {
        if parts.is_empty() {
            return Ok(());
        }
        self.submit::<notice::QueueNotices>(parts).await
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
        if self.beside_any::<Sending>(|_| true) || self.draining() {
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
    async fn settle_asks(&self, log: &Notices, histories: &mut Histories) -> Answer<()> {
        for (key, sent) in log.cards() {
            let Notice::Ask(ask) = &sent.notice else { continue };
            // A close ends the stream. An unchanged ready card needs only
            // the issue snapshot. Waiting cards share the reading made above.
            match &sent.shown {
                Some(Shown::Outcome(o)) if o.status == Status::Closed => continue,
                Some(Shown::Outcome(o))
                    if o.status == Status::Ready
                        && self.issue(&ask.issue.checkout, ask.issue.number).await?.status == Status::Ready =>
                {
                    continue;
                }
                _ => {}
            }
            let Some(outcome) = cached(self, histories, &ask.issue).await?.outcome(ask.since) else { continue };
            let shown = Shown::Outcome(outcome.clone());
            self.submit::<notice::QueueReplace>(notice::Show { key: key.clone(), shown }).await?;
        }
        Ok(())
    }

    /// Each digest card of the last week queued to be replaced, as the overrules of the
    /// records on it change, by one showing them overruled.
    async fn mark_digests(&self, log: &Notices) -> Answer<()> {
        let since = self.now() - 7 * DAY;
        for (key, sent) in log.cards().filter(|(_, s)| s.at > since) {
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

    /// Doctor's reading of the notices: to whom, or why none is sent; how
    /// many were sent, what fails, and the last digest and the next.
    pub(crate) fn notices_view(
        &self,
        settings: &Settings,
        log: &Notices,
        inbox: &Result<Vec<Waiting>, String>,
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
            "follows": follows_view(log),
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
        let looks = Look::of(&waiting).map(|l| (Key::Look(l.awaited.review), Notice::Look(l)));
        self.queue(looks.collect()).await?;
        let Some(slot) = due else { return Ok(()) };
        if let Some(card) = Inbox::daily(waiting, feishu.now) {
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

    /// The owner's answer `answer`, replied to in message `message_id`'s thread, followed on
    /// issue `on` from its events now (ADR 0043).
    pub(crate) async fn follow_from(&self, answer: &str, message_id: &str, on: &IssueRef) -> Answer<()> {
        let after = self.history(on).await?.through();
        let follow = Follow { issue: on.clone(), message_id: message_id.into(), after, at: self.now() };
        self.submit::<notice::RecordFollow>(notice::StartFollow { answer: answer.into(), follow }).await
    }

    /// Each follow not ended, its replies due queued in order, each once.
    async fn follow_answers(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        log: &Notices,
        histories: &mut Histories,
    ) -> Answer<()> {
        let bound = settings.ms(Time::FollowBound);
        for (answer, f) in &log.follows {
            let sent = |p| log.followed(answer, p);
            if sent(Part::End) {
                continue;
            }
            let course = cached(self, histories, &f.issue).await?.course(f.after).map_err(crate::fail("bad_event"))?;
            let mut took = None;
            for worker in &course.held {
                if let Some(started) = self.state::<Workers>(*worker).await?.started {
                    took = Some((*worker, started));
                    break;
                }
            }
            for part in follow_due(&course, took.is_some(), sent, feishu.now - f.at >= bound) {
                let text = self.follow_text(f, part, &course, took.as_ref(), bound).await?;
                let key = Key::Follow { answer: answer.clone(), part };
                let reply = Reply { to: f.message_id.clone(), text, markdown: false };
                self.queue(vec![(key, Notice::Reply(reply))]).await?;
            }
        }
        Ok(())
    }

    /// What reply `part` of follow `f` says, its issue's course `c`; `took`, the first worker that
    /// started on it.
    async fn follow_text(
        &self,
        f: &Follow,
        part: Part,
        c: &Course,
        took: Option<&(factum::Uuid, Started)>,
        bound: i64,
    ) -> Answer<String> {
        let on = &f.issue;
        let (checkout, number) = (on.checkout.as_str(), on.number);
        Ok(match (part, &c.end) {
            (Part::Taken, _) => {
                let (id, st) = took.expect("due once a worker started");
                let short = id.to_string().chars().take(8).collect::<String>();
                format!(
                    "{on} 由 worker {short}（{}）接手：{}，账号 {}{}",
                    st.branch,
                    st.harness,
                    st.account.as_deref().unwrap_or("默认"),
                    st.model.as_ref().map(|m| format!("，模型 {m}")).unwrap_or_default()
                )
            }
            (Part::Answer, _) => {
                let text = c.answer.as_deref().unwrap_or_default().trim();
                let mut shown: String = text.chars().take(FOLLOW_SHOWN).collect();
                if shown.len() < text.len() {
                    shown.push('…');
                }
                format!("{on} 的 worker 回复：{shown}\n（全文：factorium issue show {checkout} {number}）")
            }
            (Part::End, Some(End::Landed(commit))) => {
                let path = self.checkout_state(checkout).await?.path;
                let subject = self.host.git(&path).run(&["log", "-1", "--format=%s", commit]).unwrap_or_default();
                let short: String = commit.chars().take(10).collect();
                format!("{on} 已落地：{short} {}", subject.trim())
            }
            (Part::End, Some(End::Closed(reason))) => format!("{on} 已关闭：{reason}"),
            (Part::End, _) => format!("{on} 又在等你回答：见新发的卡片"),
            (Part::NotTaken, _) => {
                let i = self.issue(checkout, number).await?;
                let mut waits: Vec<String> = i.waits_for().into_iter().map(|(n, _)| n).collect();
                waits.extend(i.not_before.filter(|at| *at > self.now()).map(|at| format!("不早于 {}", when::utc(at))));
                let waits = if waits.is_empty() { "无".to_string() } else { waits.join("、") };
                format!(
                    "{on} 在你回复 {} 分钟后还没有 worker 接手：状态 {}，未满足的等待：{waits}",
                    when::minutes(bound),
                    factorium_domain::named(i.status)
                )
            }
        })
    }
}

/// Doctor's reading of the follows of `log`: how many run, and how many replies they sent.
fn follows_view(log: &Notices) -> Value {
    let replies = log.follow_replies();
    let ended = |answer: &String| log.followed(answer, Part::End);
    let open = log.follows.keys().filter(|k| !ended(k)).count();
    json!({ "open": open, "replies": replies })
}

/// When the digest was last due at `now`: `digest_at` on the host's clock, `offset` seconds ahead of UTC.
fn digest_slot(settings: &Settings, now: i64, offset: i64) -> i64 {
    let at = settings.text(Text::DigestAt).and_then(when::minute_of_day);
    when::last_at(now, offset, at.unwrap_or_default())
}
