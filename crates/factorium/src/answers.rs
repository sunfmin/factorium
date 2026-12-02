//! The owner's answers on Feishu (ADR 0041): his taps on the cards of
//! [`crate::notices`] and his replies quoting them, heard by two `lark-cli
//! event consume` listeners the daemon keeps running while `feishu_owner` is
//! set, and applied as his commands against each issue's or record's
//! standing now. Each is handled once, kept in the database by its event's or
//! message's id; what Feishu sent while no listener ran is listed from his
//! chat. A tap is answered at once through its token; the settled card then
//! comes from the notices' replacement. A message quoting no card is the
//! owner chat's ([`crate::owner_chat`], ADR 0042) while `owner_chat_dir` is set.

use factorium_domain::decided::{self, labeled};
use factorium_domain::issue;
use factorium_domain::notice::{self, Act, NoticeLog, Notices, Sent, Step};
use factorium_domain::settings::{Settings, Text, Time};
use factorium_host::Followed;
use serde_json::{Value, json};

use crate::feishu::{self, Feishu, MESSAGES, Message, TAPS, Tap};
use crate::{Answer, App};

/// How often the owner's chat is listed for messages no listener heard, ms.
const LIST_EVERY: i64 = 5 * 60 * 1000;
/// How far before the last message handled the chat is listed from, ms: one sent at the same
/// moment is not missed, and the ones seen already are known by their ids.
const LIST_SLACK: i64 = 60 * 1000;
/// What the bot replies to a message that quotes no card of factorium's, while no owner chat
/// ([`crate::owner_chat`]) answers it.
const UNQUOTED: &str = "引用一张卡片回复，我才知道是哪件事";

/// What the owner chat's prompt opens with for a reply quoting a tell, before the quoted text.
const TOLD: &str = "回复你在终端里说的：";
/// What the bot replies to a reply quoting a tell while `owner_chat_dir` is unset.
const NO_CHAT: &str = "没有开飞书会话（owner_chat_dir 未设置），这条回复无处可去；请在终端里回答";

/// A listener the daemon runs: since when, whether it said it is ready, the last it said, and
/// what it printed not handled yet.
pub(crate) struct Listener {
    follow: Box<dyn Followed>,
    started: i64,
    ready: bool,
    said: Vec<String>,
    printed: factorium_host::Printed,
}

impl Listener {
    fn start(feishu: &Feishu<'_>, key: &str) -> Listener {
        let (ready, said, printed) = Default::default();
        Listener { follow: feishu.listen(key), started: feishu.now, ready, said, printed }
    }

    /// Whether it printed what is to be handled now: a line, or that it is ready.
    fn heard(&mut self) -> bool {
        let p = self.follow.take();
        self.printed.out.extend(p.out);
        self.printed.err.extend(p.err);
        !self.printed.out.is_empty() || (!self.ready && self.printed.err.iter().any(|e| feishu::ready(e)))
    }
}

/// What the listeners heard, to handle.
#[derive(Default)]
struct Heard {
    taps: Vec<String>,
    messages: Vec<String>,
    /// The listeners that said they are ready since last asked.
    ready: Vec<&'static str>,
    /// The listeners that exited, with what they said last.
    exited: Vec<(&'static str, String)>,
    /// The listeners not ready since longer than `listen_bound`.
    unready: Vec<(&'static str, String)>,
}

impl App {
    /// The listeners heard, handled: their lines, each once; a listener that exited started
    /// again (`restart`: the tick's, never between ticks); the owner's chat listed when due.
    /// None run while `feishu_owner` is unset.
    pub(crate) async fn hear(&self, settings: &Settings, restart: bool) -> Answer<Vec<Value>> {
        let Some(owner) = settings.text(Text::FeishuOwner) else {
            self.memory.lock().unwrap().listeners.clear();
            return Ok(Vec::new());
        };
        let now = self.now();
        let feishu = Feishu { programs: self.host.programs(), owner, offset: self.host.utc_offset(now), now };
        let heard = self.listened(&feishu, restart, settings.ms(Time::ListenBound));
        let mut did = Vec::new();
        for (key, said) in heard.exited.iter().chain(&heard.unready) {
            let log = self.state::<NoticeLog>(notice::notices_id()).await?;
            let failing = log.failing.contains_key(&notice::listen_key(key));
            if heard.exited.iter().any(|(k, _)| k == key) || !failing {
                did.push(json!({ "listener": key, "down": said }));
            }
            if !failing {
                let fail = notice::Fail { key: notice::listen_key(key), said: said.clone() };
                self.submit::<notice::RecordFailed>(fail).await?;
            }
        }
        for key in &heard.ready {
            did.push(json!({ "listener": key, "ready": true }));
            self.submit::<notice::RecordListening>(notice::Listen { key: notice::listen_key(key) }).await?;
        }
        let mut taps: Vec<Tap> = heard.taps.iter().filter_map(|l| feishu::tap(l)).collect();
        taps.sort_by_key(|t| t.at);
        for t in taps {
            did.push(self.tapped(&feishu, t).await?);
        }
        for m in heard.messages.iter().filter_map(|l| feishu::message(l)) {
            did.extend(self.replied(&feishu, m).await?);
        }
        let due = {
            let m = self.memory.lock().unwrap();
            let listening = m.listeners.get(MESSAGES).is_some_and(|l| l.ready);
            listening && (heard.ready.contains(&MESSAGES) || m.listed_at.is_none_or(|at| now - at >= LIST_EVERY))
        };
        if due {
            self.memory.lock().unwrap().listed_at = Some(now);
            did.extend(self.list_missed(&feishu).await?);
        }
        // Boxed, as the tick boxes this: inline, its future grows past a scenario thread's stack.
        did.extend(Box::pin(self.chat_turns(&feishu, settings)).await?);
        Ok(did)
    }

    /// Between ticks: what the listeners printed, handled at once ([`App::hear`]); nothing
    /// is read of the store while they printed nothing to handle.
    pub(crate) async fn hear_between(&self) -> Answer<Vec<Value>> {
        // Every listener's taken, not only up to the first that heard something.
        let heard = self.memory.lock().unwrap().listeners.values_mut().map(Listener::heard).filter(|h| *h).count();
        if heard == 0 {
            return Ok(Vec::new());
        }
        self.hear(&self.settings().await?, false).await
    }

    /// What the listeners printed since last asked; each not running started, if `restart`.
    fn listened(&self, feishu: &Feishu<'_>, restart: bool, bound: i64) -> Heard {
        let mut heard = Heard::default();
        let mut m = self.memory.lock().unwrap();
        for key in [TAPS, MESSAGES] {
            if let Some(l) = m.listeners.get_mut(key) {
                l.heard();
                let printed = std::mem::take(&mut l.printed);
                let lines = if key == TAPS { &mut heard.taps } else { &mut heard.messages };
                lines.extend(printed.out);
                if !l.ready && printed.err.iter().any(|e| feishu::ready(e)) {
                    l.ready = true;
                    heard.ready.push(key);
                }
                l.said.extend(printed.err.into_iter().filter(|e| !feishu::ready(e)));
                let keep = l.said.len().saturating_sub(5);
                l.said.drain(..keep);
                if !l.ready && restart && feishu.now - l.started >= bound {
                    let said = format!("not ready after {} s: {}", bound / 1000, l.said.join("\n"));
                    heard.unready.push((key, said));
                }
                if let Some(code) = l.follow.exited() {
                    let code = code.map_or("a signal".to_string(), |c| format!("exit {c}"));
                    heard.exited.push((key, format!("exited ({code}): {}", l.said.join("\n"))));
                    m.listeners.remove(key);
                }
            }
            if restart && !m.listeners.contains_key(key) {
                m.listeners.insert(key, Listener::start(feishu, key));
            }
        }
        heard
    }

    /// The owner's tap `t`, handled once, applied, and answered through its token.
    async fn tapped(&self, feishu: &Feishu<'_>, t: Tap) -> Answer<Value> {
        let mut did = json!({ "tap": t.event_id, "value": t.value, "message_id": t.message_id });
        if t.operator != feishu.owner {
            did["ignored"] = json!(format!("not the owner: {}", t.operator));
            return Ok(did);
        }
        if !self.heard_first(&t.event_id, None).await? {
            did["ignored"] = json!("handled already");
            return Ok(did);
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let card = log.cards().find(|s| s.message_id == t.message_id);
        let applied = match (t.act, card) {
            (None, _) => Err("不认识这个操作".to_string()),
            (_, None) => Err("这张卡片不是 factorium 发的".to_string()),
            (Some(_), Some(c)) if !on_card(c, &t.on) => Err(format!("{} 不在这张卡片上", t.on)),
            (Some(act), Some(_)) => self.act(act, &t.on, t.text.as_deref(), t.label.as_deref()).await?,
        };
        if let Ok(Done { followed: Some(issue), .. }) = &applied {
            self.follow_from(&t.event_id, &t.message_id, issue).await?;
        }
        let (note, refused) = match &applied {
            Ok(done) => (format!("已收到：{}", done.said), false),
            Err(why) => (format!("没有做：{why}"), true),
        };
        did[if refused { "refused" } else { "did" }] = json!(note);
        if let (Some(token), Some(c)) = (&t.token, card) {
            let shown = feishu::noted(self.card_now(feishu, c).await?, &note, refused);
            if let Err(said) = feishu.answer(token, &shown) {
                did["unanswered"] = json!(said);
            }
        }
        Ok(did)
    }

    /// Whether answer `id` is heard here first: recorded, so no other time handles it.
    async fn heard_first(&self, id: &str, at: Option<i64>) -> Answer<bool> {
        let events = self.decide::<notice::RecordHeard>(notice::Hear { id: id.into(), at }).await?;
        Ok(!events.is_empty())
    }

    /// Act `act` on `on` (`checkout#n` or `D<n>`) as the owner, with his `text` and option
    /// `label`, checked against its standing now: what it did, or why it did nothing.
    async fn act(&self, act: Act, on: &str, text: Option<&str>, label: Option<&str>) -> Answer<Result<Done, String>> {
        if let Some(n) = decided::parse(on).filter(|_| on.starts_with('D')) {
            let Ok(f) = self.record(n).await else { return Ok(Err(format!("没有这条决定 {on}"))) };
            let options = f.record.options.as_deref().map(labeled).unwrap_or_default();
            return self.steps(on, (on, 0), notice::on_record(act, n, text, label, &options)).await;
        }
        let Some((checkout, number)) = on.rsplit_once('#').and_then(|(c, n)| Some((c, n.parse().ok()?))) else {
            return Ok(Err(format!("不认识 {on}")));
        };
        let Ok(i) = self.issue(checkout, number).await else { return Ok(Err(format!("没有这件事 {on}"))) };
        let options = labeled(issue::question(&i.body));
        let refiled = self.refiled(&i).await?;
        self.steps(on, (checkout, number), notice::on_issue(act, i.status, text, label, &options, refiled.as_deref()))
            .await
    }

    /// Runs `steps` on `on`, issue `number` of `checkout` if it is one, as the owner, in order:
    /// what they did and the issue to follow (ADR 0043), or why none ran. A close leaves no
    /// worker to follow.
    async fn steps(
        &self,
        on: &str,
        (checkout, number): (&str, u64),
        steps: Result<Vec<Step>, String>,
    ) -> Answer<Result<Done, String>> {
        let steps = match steps {
            Ok(s) => s,
            Err(why) => return Ok(Err(why)),
        };
        let (mut done, mut followed) = (Vec::new(), None);
        let closes = steps.contains(&Step::Close);
        for step in steps {
            let here = || Some(on.to_string());
            let ran = match &step {
                Step::Ready => self.issue_ready(checkout, number).await.map(|_| (format!("{on} 继续做"), here())),
                Step::Close => {
                    let closed = self.issue_close(checkout, number, "Felix said not to do it, on Feishu").await;
                    closed.map(|_| (format!("{on} 不做了"), None))
                }
                Step::Comment(t) => {
                    self.issue_comment(checkout, number, t).await.map(|_| (format!("已转给 {on}"), here()))
                }
                Step::Overrule(n, t) => self.decided_overrule(&decided::name(*n), t).await.map(|a| {
                    let at = a["commented"].as_str().or(a["filed"].as_str()).unwrap_or_default().to_string();
                    (format!("推翻 {}，{at}", decided::name(*n)), Some(at))
                }),
                Step::Refile(t) => {
                    let new = self.refile(checkout, number, t.as_deref()).await;
                    new.map(|new| (format!("重开为 {new}"), Some(new)))
                }
            };
            match ran {
                Ok((d, f)) => {
                    done.push(d);
                    followed = f.or(followed);
                }
                Err(r) => {
                    return Ok(Err(format!(
                        "{}{}",
                        done.iter().map(|d| format!("{d}；")).collect::<String>(),
                        r.message
                    )));
                }
            }
        }
        Ok(Ok(Done { said: done.join("；"), followed: followed.filter(|_| !closes) }))
    }

    /// Files closed issue `number` of `checkout` again, ready, from the proving tip: its title,
    /// its body, the owner's `text`, why, and the closed one it is filed from.
    async fn refile(&self, checkout: &str, number: u64, text: Option<&str>) -> Answer<String> {
        let (i, c) = (self.issue(checkout, number).await?, self.checkout(checkout).await?);
        let tip = self.host.git(&c.path).fetch(&c.proving).map_err(crate::fail("git"))?;
        let body = i.body.lines().skip_while(|l| l.trim().is_empty() || l.starts_with("Based on ")).collect::<Vec<_>>();
        let said = text.map(|t| format!("\n\nThe owner, on Feishu: {}", t.trim())).unwrap_or_default();
        let why = match i.landed_as() {
            Some(_) => "Felix wants this changed after it landed.",
            None => "Felix reversed this issue's close.",
        };
        let from = notice::refiled_from(&format!("{checkout}#{number}"));
        let based = format!("Based on {checkout} origin/{} {tip}.", c.proving);
        let body = format!("{based}\n\n{}{said}\n\n{why}\n{from}\n", body.join("\n"));
        let added = self.issue_add(checkout, &i.title, &body, false, &[]).await?;
        Ok(format!("{checkout}#{}", added["number"]))
    }

    /// The issue closed issue `i` was filed again as, if it was: one of its checkout's, of its
    /// title, whose body names it.
    async fn refiled(&self, i: &issue::Issue) -> Answer<Option<String>> {
        let closed = format!("{}#{}", i.checkout, i.number);
        for r in self.rows(factorium_domain::tracker::issues(Some(&i.checkout), true)).await? {
            if r.number > i.number && r.title == i.title {
                let body = self.issue(&r.checkout, r.number).await?.body;
                if body.lines().any(|l| l == notice::refiled_from(&closed)) {
                    return Ok(Some(format!("{}#{}", r.checkout, r.number)));
                }
            }
        }
        Ok(None)
    }

    /// The card `sent` is as what it shows stands now.
    async fn card_now(&self, feishu: &Feishu<'_>, sent: &Sent) -> Answer<Value> {
        if let Some(a) = &sent.ask
            && let Some((checkout, number)) = a.issue.rsplit_once('#')
        {
            let history = self.issue_history(checkout, number.parse().unwrap_or_default()).await?;
            return Ok(feishu.ask_now(a, notice::outcome(history, a.since).as_ref()));
        }
        if let Some(d) = &sent.digest {
            let mut o = self.overrules().await?;
            return Ok(feishu.digest(d, &self.overruled_on(&mut o, d).await?));
        }
        Ok(json!({ "body": { "elements": [] } }))
    }

    /// The owner's message `m`, handled once: as the text of the card it quotes, never as a
    /// command; one from anyone else changes nothing.
    async fn replied(&self, feishu: &Feishu<'_>, m: Message) -> Answer<Option<Value>> {
        if m.sender != feishu.owner {
            return Ok(None);
        }
        if !self.heard_first(&m.id, Some(m.at)).await? {
            return Ok(None);
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        if let Some(t) = m.quoted.iter().find_map(|q| log.told(q)) {
            return Box::pin(self.told_replied(feishu, m.clone(), &t.text)).await;
        }
        let card = m.quoted.iter().find_map(|q| log.cards().find(|s| &s.message_id == q));
        let text = m.text.trim();
        let answered = match card {
            None => match Box::pin(self.chat_kept(feishu, &m)).await? {
                Some(kept) => return Ok(Some(kept)),
                None => Err(UNQUOTED.to_string()),
            },
            Some(Sent { ask: Some(a), .. }) => self.act(Act::CommentReady, &a.issue, Some(text), None).await?,
            Some(Sent { digest: Some(d), .. }) => match d.entries.as_slice() {
                [e] => self.act(Act::Overrule, &e.id, Some(text), None).await?,
                es => Err(format!("这张卡片有 {} 条决定，请写在要推翻的那条下面的「推翻」表单里", es.len())),
            },
            Some(_) => Err("这张卡片不收回复".to_string()),
        };
        if let Ok(Done { followed: Some(issue), .. }) = &answered {
            self.follow_from(&m.id, &m.id, issue).await?;
        }
        let (reply, refused) = match &answered {
            Ok(done) => (format!("已收到：{}", done.said), false),
            Err(why) => (why.clone(), true),
        };
        let mut did = json!({ "message": m.id, "quoted": m.quoted, if refused { "refused" } else { "did" }: reply });
        if let Err(said) = feishu.reply(&m.id, &reply) {
            did["unreplied"] = json!(said);
        }
        Ok(Some(did))
    }

    /// The owner's message `m`, quoting a tell whose text is `told` (ADR 0044): the owner
    /// chat's, as one quoting nothing, its prompt carrying the quoted text first; while no owner
    /// chat runs, the bot says where to answer instead.
    async fn told_replied(&self, feishu: &Feishu<'_>, mut m: Message, told: &str) -> Answer<Option<Value>> {
        m.text = format!("{TOLD}{}\n\n{}", told.trim(), m.text.trim());
        if let Some(kept) = self.chat_kept(feishu, &m).await? {
            return Ok(Some(kept));
        }
        let mut did = json!({ "message": m.id, "quoted": m.quoted, "refused": NO_CHAT });
        if let Err(said) = feishu.reply(&m.id, NO_CHAT) {
            did["unreplied"] = json!(said);
        }
        Ok(Some(did))
    }

    /// The owner's messages no listener heard, listed from his chat since the last handled,
    /// each handled once; a listing that fails is a listener's failure.
    async fn list_missed(&self, feishu: &Feishu<'_>) -> Answer<Vec<Value>> {
        let log: Notices = self.state::<NoticeLog>(notice::notices_id()).await?;
        let (Some(from), Some(card)) = (log.heard_until, log.cards().max_by_key(|s| s.at)) else {
            return Ok(Vec::new());
        };
        let key = notice::listen_key("listing");
        let listed = match feishu.since(&card.message_id, from - LIST_SLACK) {
            Ok(listed) => listed,
            Err(said) => {
                if !log.failing.contains_key(&key) {
                    self.submit::<notice::RecordFailed>(notice::Fail { key, said: said.clone() }).await?;
                }
                // Listed again at the next tick, not once the next listing is due.
                self.memory.lock().unwrap().listed_at = None;
                return Ok(vec![json!({ "listing": "failed", "said": said })]);
            }
        };
        if log.failing.contains_key(&key) {
            self.submit::<notice::RecordListening>(notice::Listen { key }).await?;
        }
        let mut did = Vec::new();
        for m in listed.into_iter().filter(|m| !log.heard.contains(&m.id)) {
            did.extend(self.replied(feishu, m).await?);
        }
        Ok(did)
    }
}

/// What an answer did, to tell the owner, and the issue it acted on, to follow (ADR 0043).
struct Done {
    said: String,
    followed: Option<String>,
}

/// Whether `on` is what card `sent` is about: its ask's issue, or a record of its digest's.
fn on_card(sent: &Sent, on: &str) -> bool {
    sent.ask.as_ref().is_some_and(|a| a.issue == on)
        || sent.digest.as_ref().is_some_and(|d| d.entries.iter().any(|e| e.id == on))
}
