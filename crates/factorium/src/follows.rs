//! The follow of the owner's answers on Feishu (ADR 0043): each answer that
//! acted on an issue ([`crate::answers`]) is kept in the database with the
//! issue's events as they stood then; each tick replies to what he answered,
//! once each, with who took the issue, its worker's first comment, and how it
//! ended, or, `follow_bound` on, that no worker took it. Which reply is due
//! is the domain's [`follow`]; each is sent under its idempotency key and
//! kept by it, so a restart sends none twice.

use factorium_domain::follow::{self, Course, End, Follow, Part};
use factorium_domain::notice::{self, NoticeLog, Notices};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::{when, worker::Workers};
use serde_json::{Value, json};

use crate::feishu::Feishu;
use crate::{Answer, App};

/// How much of a worker's comment a reply shows.
const SHOWN: usize = 300;

impl App {
    /// The owner's answer `answer`, replied to in message `message_id`'s thread, followed on
    /// issue `on` (`checkout#n`) from its events now.
    pub(crate) async fn follow_from(&self, answer: &str, message_id: &str, on: &str) -> Answer<()> {
        let Some((checkout, number)) = handle(on) else { return Ok(()) };
        let from = self.issue_history(checkout, number).await?.len();
        let follow = Follow { issue: on.into(), message_id: message_id.into(), from, at: self.now() };
        self.submit::<notice::RecordFollow>(notice::StartFollow { key: follow::key(answer), follow }).await
    }

    /// Each follow not ended, its replies due sent in order, each once; one that fails is
    /// recorded failing, and its follow's later replies wait for it.
    pub(crate) async fn follow_answers(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        log: &Notices,
        did: &mut Vec<Value>,
    ) -> Answer<()> {
        let bound = settings.ms(Time::FollowBound);
        for (key, f) in &log.follows {
            let sent = |p| log.sent.contains_key(&follow::part_key(key, p));
            let Some((checkout, number)) = handle(&f.issue).filter(|_| !sent(Part::End)) else { continue };
            let history: Vec<_> = self.issue_history(checkout, number).await?.into_iter().map(|(e, ..)| e).collect();
            let course = follow::course(&history, f.from);
            for part in follow::due(&course, sent, feishu.now - f.at >= bound) {
                let text = self.follow_text(f, part, &course, bound).await?;
                let pk = follow::part_key(key, part);
                match feishu.reply_once(&f.message_id, &text, &factorium_domain::id(&pk).to_string()) {
                    Ok(message_id) => {
                        did.push(json!({ "followed": pk, "replied": text }));
                        let send = notice::Send { key: pk, message_id, ask: None, digest: None };
                        self.submit::<notice::RecordSent>(send).await?;
                    }
                    Err(said) => {
                        did.push(json!({ "failed": pk, "said": said }));
                        self.submit::<notice::RecordFailed>(notice::Fail { key: pk, said }).await?;
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// What reply `part` of follow `f` says, its issue's course `c`.
    async fn follow_text(&self, f: &Follow, part: Part, c: &Course, bound: i64) -> Answer<String> {
        let on = &f.issue;
        let (checkout, number) = handle(on).unwrap_or_default();
        Ok(match (part, &c.end) {
            (Part::Taken, _) => {
                let id = c.taken.unwrap_or_default();
                let started = self.state::<Workers>(id).await?.started;
                let short = id.to_string().chars().take(8).collect::<String>();
                match started {
                    Some(st) => format!(
                        "{on} 由 worker {short}（{}）接手：{}，账号 {}{}",
                        st.branch,
                        st.harness,
                        st.account.as_deref().unwrap_or("默认"),
                        st.model.map(|m| format!("，模型 {m}")).unwrap_or_default()
                    ),
                    None => format!("{on} 由 worker {short} 接手"),
                }
            }
            (Part::Answer, _) => {
                let text = c.answer.as_deref().unwrap_or_default().trim();
                let mut shown: String = text.chars().take(SHOWN).collect();
                if shown.len() < text.len() {
                    shown.push('…');
                }
                format!("{on} 的 worker 回复：{shown}\n（全文：factorium issue show {checkout} {number}）")
            }
            (Part::End, Some(End::Landed(commit))) => {
                let path = self.checkout(checkout).await?.path;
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
                    bound / 60_000,
                    factorium_domain::named(i.status)
                )
            }
        })
    }

    /// Doctor's reading of the follows: how many run, and how many replies they sent.
    pub(crate) async fn follows_view(&self) -> Answer<Value> {
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let replies = log.sent.keys().filter(|k| follow::is_follow(k)).count();
        let ended = |k: &String| log.sent.contains_key(&follow::part_key(k, Part::End));
        let open = log.follows.keys().filter(|k| !ended(k)).count();
        Ok(json!({ "open": open, "replies": replies }))
    }
}

/// `checkout#n` as its checkout and number.
fn handle(on: &str) -> Option<(&str, u64)> {
    let (checkout, number) = on.rsplit_once('#')?;
    Some((checkout, number.parse().ok()?))
}
