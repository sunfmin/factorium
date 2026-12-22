//! The owner's answers on Feishu (ADR 0041): his taps on the cards of
//! [`crate::notices`] and his replies quoting them, heard by the two
//! `lark-cli event consume` listeners kept here, and applied as his commands against each issue's or
//! record's standing now. Each is handled once, kept in the database by its
//! event's or message's id; what Feishu sent while no listener ran is listed
//! from his chat beside the ticks, and handled by the pass that collects it. A tap is answered at once through its token; the settled card
//! then comes from the notices' replacement. A message quoting no card is the
//! owner chat's ([`crate::owner_chat`], ADR 0042) while `owner_chat_dir` is set.

use factorium_domain::decided::{self, labeled};
use factorium_domain::issue::{self, Filed, IssueRef};
use factorium_domain::notice::{self, Act, Key, Notice, NoticeLog, Notices, Reply, Sent, Shown, Step};
use factorium_domain::settings::{Settings, Time};
use factorium_host::Followed;
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::feishu::{self, Feishu, MESSAGES, Message, TAPS, Tap};
use crate::kept::Removal;
use crate::notices::SLOW_MS;
use crate::{Answer, App, Refusal};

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

#[derive(Clone, Copy)]
enum Target<'a> {
    Issue(&'a IssueRef),
    Record(&'a crate::decided::DecidedRecord),
}

impl App {
    /// What the listeners heard, handled: their lines, each once, and their standing; the
    /// owner's chat listed when due. A listener that exited is started again if `restart` (the
    /// tick's, never between ticks). None run while `feishu_owner` is unset (`feishu` none).
    pub(crate) async fn hear(
        &self,
        feishu: Option<&Feishu<'_>>,
        settings: &Settings,
        restart: bool,
    ) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let Some(feishu) = feishu else {
            self.memory.lock().unwrap().listeners.clear();
            return Ok(did);
        };
        let heard = self.supervise(feishu, settings, restart, &mut did).await?;
        let mut taps: Vec<Tap> = heard.taps.iter().filter_map(|l| feishu::tap(l)).collect();
        taps.sort_by_key(|t| t.at);
        for t in taps {
            did.push(self.tapped(feishu, t).await?);
        }
        for m in heard.messages.iter().filter_map(|l| feishu::message(l)) {
            did.extend(self.replied(feishu, m).await?);
        }
        let now = feishu.now;
        // A listing that failed is listed again by the next pass, not by the one that read it.
        let failed = match self.beside_collect::<Missing>(|_| true).pop() {
            Some(m) => self.missed(feishu, m, &mut did).await?,
            None => false,
        };
        let due = self.messages_listening() && !failed && !self.beside_any::<Missing>(|_| true) && {
            let listed_at = self.memory.lock().unwrap().listed_at;
            heard.ready.contains(&MESSAGES) || listed_at.is_none_or(|at| now - at >= LIST_EVERY)
        };
        if due {
            self.memory.lock().unwrap().listed_at = Some(now);
            self.list_beside(feishu).await?;
        }
        Ok(did)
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
        let card = log.card(&t.message_id);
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
            let tap = notice::Tap { token: token.clone(), card: shown };
            self.queue(vec![(Key::Ack(t.event_id.clone()), Notice::Tap(tap))]).await?;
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
            return self.steps(on, Target::Record(&f), notice::on_record(act, n, text, label, &options)).await;
        }
        let Ok(at) = IssueRef::parse(on) else { return Ok(Err(format!("不认识 {on}"))) };
        let Ok(i) = self.issue(&at.checkout, at.number).await else { return Ok(Err(format!("没有这件事 {on}"))) };
        let options = labeled(issue::question(&i.body));
        let refiled = self.refiled(&at).await?.map(|r| r.to_string());
        let steps = notice::on_issue(act, i.status, text, label, &options, refiled.as_deref());
        self.steps(on, Target::Issue(&at), steps).await
    }

    /// Runs `steps` on the issue or record named by `on`, as the owner, in order: what they did
    /// and the issue to follow (ADR 0043), or why none ran. A close leaves no worker to follow.
    async fn steps(
        &self,
        on: &str,
        target: Target<'_>,
        steps: Result<Vec<Step>, String>,
    ) -> Answer<Result<Done, String>> {
        let steps = match steps {
            Ok(s) => s,
            Err(why) => return Ok(Err(why)),
        };
        let (mut done, mut followed) = (Vec::new(), None);
        let closes = steps.contains(&Step::Close);
        for step in steps {
            let ran = match (&step, target) {
                (Step::Overrule(n, t), Target::Record(f)) => {
                    self.overrule(f, *n, t).await.map(|(_, at)| (format!("推翻 {}，{at}", decided::name(*n)), Some(at)))
                }
                (_, Target::Record(_)) | (Step::Overrule(..), _) => {
                    Err(Refusal::new("no_issue", format!("{on} is no issue")))
                }
                (Step::Ready, Target::Issue(i)) => {
                    self.issue_ready(&i.checkout, i.number).await.map(|_| (format!("{on} 继续做"), Some(i.clone())))
                }
                (Step::Close, Target::Issue(i)) => {
                    let why = "Felix said not to do it, on Feishu";
                    let closed = self.close_abandoning(&i.checkout, i.number, why, Removal::BesideTicks).await;
                    closed.map(|_| (format!("{on} 不做了"), None))
                }
                (Step::Comment(t), Target::Issue(i)) => self
                    .issue_comment(&i.checkout, i.number, t)
                    .await
                    .map(|_| (format!("已转给 {on}"), Some(i.clone()))),
                (Step::Refile(t), Target::Issue(i)) => {
                    self.refile(i, t.as_deref()).await.map(|new| (format!("重开为 {new}"), Some(new)))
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

    /// Files closed issue `at` again, ready, from the proving tip: its title, its body, the
    /// owner's `text`, why, and the closed one it is filed from.
    async fn refile(&self, at: &IssueRef, text: Option<&str>) -> Answer<IssueRef> {
        let i = self.issue(&at.checkout, at.number).await?;
        let body = i.body.lines().skip_while(|l| l.trim().is_empty() || l.starts_with("Based on ")).collect::<Vec<_>>();
        let said = text.map(|t| format!("\n\nThe owner, on Feishu: {}", t.trim())).unwrap_or_default();
        let why = match i.landed_as() {
            Some(_) => "Felix wants this changed after it landed.",
            None => "Felix reversed this issue's close.",
        };
        let from = issue::refiled_from(at);
        let body = format!("{}{said}\n\n{why}\n{from}\n", body.join("\n"));
        self.file_from_tip(Filed { from: at.clone(), overrules: None }, &i.title, &body).await
    }

    /// The issue closed issue `at` was filed again as, if it was, as the tracker keeps it.
    async fn refiled(&self, at: &IssueRef) -> Answer<Option<IssueRef>> {
        let rows = self.rows(factorium_domain::tracker::filed_from(at)).await?;
        Ok(rows.into_iter().find(|r| r.overrules.is_none()).map(|r| IssueRef::new(&r.checkout, r.number)))
    }

    /// The card `sent` is as what it shows stands now.
    async fn card_now(&self, feishu: &Feishu<'_>, sent: &Sent) -> Answer<Value> {
        let shown = match &sent.notice {
            Notice::Ask(a) => self.history(&a.issue).await?.outcome(a.since).cloned().map(Shown::Outcome),
            Notice::Digest(d) => Some(Shown::Overruled(self.overruled_on(d).await?)),
            _ => return Ok(json!({ "body": { "elements": [] } })),
        };
        Ok(feishu.card(&sent.notice, shown.as_ref()))
    }

    /// The owner's message `m`, handled once: as the text of the card it quotes, never as a
    /// command; one from anyone else changes nothing.
    async fn replied(&self, feishu: &Feishu<'_>, mut m: Message) -> Answer<Option<Value>> {
        if m.sender != feishu.owner {
            return Ok(None);
        }
        if !self.heard_first(&m.id, Some(m.at)).await? {
            return Ok(None);
        }
        let log = self.state::<NoticeLog>(notice::notices_id()).await?;
        let mut card = m.quoted.iter().find_map(|q| log.card(q));
        let mut unkept = UNQUOTED;
        // A tell quoted (ADR 0045) is the owner chat's, its prompt carrying the quoted text first.
        if let Some(Sent { notice: Notice::Tell(t), .. }) = card {
            m.text = format!("{TOLD}{}\n\n{}", t.text.trim(), m.text.trim());
            (card, unkept) = (None, NO_CHAT);
        }
        if let Some(Sent { notice: Notice::Moontractor(b), .. }) = card {
            // Only the owner's words go to the session, never the submitted text.
            m.text = format!("Moon Tractor · {}\n\n{}", b.key(), m.text.trim());
            (card, unkept) = (None, NO_CHAT);
        }
        let text = m.text.trim();
        let answered = match card {
            None => match Box::pin(self.chat_kept(feishu, &m)).await? {
                Some(kept) => return Ok(Some(kept)),
                None => Err(unkept.to_string()),
            },
            Some(Sent { notice: Notice::Ask(a), .. }) => {
                self.act(Act::CommentReady, &a.issue.to_string(), Some(text), None).await?
            }
            Some(Sent { notice: Notice::Digest(d), .. }) => match d.entries.as_slice() {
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
        let did = json!({ "message": m.id, "quoted": m.quoted, if refused { "refused" } else { "did" }: reply });
        let ack = Reply { to: m.id.clone(), text: reply.clone(), markdown: false };
        self.queue(vec![(Key::Ack(m.id.clone()), Notice::Reply(ack))]).await?;
        Ok(Some(did))
    }

    /// The listing of the owner's chat for his messages no listener heard, since the last
    /// handled, started beside the ticks: none before a card is sent and a message is handled.
    async fn list_beside(&self, feishu: &Feishu<'_>) -> Answer<()> {
        if self.draining() {
            return Ok(());
        }
        let log: Notices = self.state::<NoticeLog>(notice::notices_id()).await?;
        let (Some(from), Some((_, card))) = (log.heard_until, log.cards().max_by_key(|(_, s)| s.at)) else {
            return Ok(());
        };
        let (host, owner, offset, card) =
            (self.host.clone(), feishu.owner.to_string(), feishu.offset, card.message_id.clone());
        let run = Task::blocking(move || {
            let now = host.clock().now();
            let feishu = Feishu { programs: host.programs(), owner: &owner, offset, now };
            let said = feishu.since(&card, from - LIST_SLACK);
            Listed { said, ms: host.clock().now() - now }
        });
        self.beside_add(Work::Missed(Missing { run }));
        Ok(())
    }

    /// What listing `m` found, each of the owner's messages handled once, into `did`, with the
    /// listing named when it took over [`SLOW_MS`]: whether it failed, which is a listener's failure.
    async fn missed(&self, feishu: &Feishu<'_>, m: Missing, did: &mut Vec<Value>) -> Answer<bool> {
        let listed = m.run.result().await.map_err(|e| Refusal::new("panicked", e.to_string()))?;
        let key = Key::Listen("listing".into());
        if listed.ms > SLOW_MS {
            did.push(json!({ "slow": key, "ms": listed.ms }));
        }
        let log: Notices = self.state::<NoticeLog>(notice::notices_id()).await?;
        let listed = match listed.said {
            Ok(listed) => listed,
            Err(said) => {
                if !log.failing.contains_key(&key) {
                    self.submit::<notice::RecordFailed>(notice::Fail { key, said: said.clone() }).await?;
                }
                // Listed again at the next pass, not once the next listing is due.
                self.memory.lock().unwrap().listed_at = None;
                did.push(json!({ "listing": "failed", "said": said }));
                return Ok(true);
            }
        };
        if log.failing.contains_key(&key) {
            self.submit::<notice::RecordListening>(key).await?;
        }
        for m in listed.into_iter().filter(|m| !log.heard.contains(&m.id)) {
            did.extend(self.replied(feishu, m).await?);
        }
        Ok(false)
    }
}

/// The listing of the owner's chat beside the ticks ([`App::list_beside`]).
pub(crate) struct Missing {
    pub(crate) run: Task<Listed>,
}

/// What a listing of the owner's chat answered, and what it took (ms).
pub(crate) struct Listed {
    said: Result<Vec<Message>, String>,
    ms: i64,
}

/// What an answer did, to tell the owner, and the issue it acted on, to follow (ADR 0043).
struct Done {
    said: String,
    followed: Option<IssueRef>,
}

/// Whether `on` is what card `sent` is about: its ask's issue, or a record of its digest's.
fn on_card(sent: &Sent, on: &str) -> bool {
    match &sent.notice {
        Notice::Ask(a) => a.issue.to_string() == on,
        Notice::Digest(d) => d.entries.iter().any(|e| e.id == on),
        _ => false,
    }
}

/// A `lark-cli event consume` listener the daemon keeps running while `feishu_owner` is set.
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
    ready: Vec<&'static str>,
    exited: Vec<(&'static str, String)>,
    unready: Vec<(&'static str, String)>,
}

impl App {
    /// Whether any listener printed what is to be handled now; every one is taken, not only
    /// up to the first that printed something.
    pub(crate) fn any_heard(&self) -> bool {
        self.memory.lock().unwrap().listeners.values_mut().map(Listener::heard).filter(|h| *h).count() > 0
    }

    /// What the listeners printed since last asked, and their standing recorded, into `did`;
    /// each not running started, if `restart` (the tick's, never between ticks).
    async fn supervise(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        restart: bool,
        did: &mut Vec<Value>,
    ) -> Answer<Heard> {
        let heard = self.listened(feishu, restart, settings.ms(Time::ListenBound));
        for (key, said) in heard.exited.iter().chain(&heard.unready) {
            let (log, listen) = (self.state::<NoticeLog>(notice::notices_id()).await?, Key::Listen(key.to_string()));
            let failing = log.failing.contains_key(&listen);
            if heard.exited.iter().any(|(k, _)| k == key) || !failing {
                did.push(json!({ "listener": key, "down": said }));
            }
            if !failing {
                self.submit::<notice::RecordFailed>(notice::Fail { key: listen, said: said.clone() }).await?;
            }
        }
        for key in &heard.ready {
            did.push(json!({ "listener": key, "ready": true }));
            self.submit::<notice::RecordListening>(Key::Listen(key.to_string())).await?;
        }
        Ok(heard)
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

    /// Whether the messages' listener is up: the owner's chat is listed only then.
    fn messages_listening(&self) -> bool {
        self.memory.lock().unwrap().listeners.get(MESSAGES).is_some_and(|l| l.ready)
    }
}
