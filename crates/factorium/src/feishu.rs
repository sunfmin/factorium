//! Feishu, the one channel notices reach the owner by (ADR 0040): every
//! Feishu-specific line is here. A [`Notice`] goes in and is sent as an
//! interactive card (card JSON 2.0) by `lark-cli` on PATH, as the bot, to
//! the owner's open_id; an ask's card is replaced by a settled one once it
//! stops waiting. Each button and form names one act and the issue or
//! record it is about ([`act`]). The owner's answers come back as lines of
//! `lark-cli event consume` ([`tap`], [`message`]) or from his chat's
//! listing; what is done with them is [`crate::answers`]'s.

use std::time::Duration;

use factorium_domain::decided::{Labeled, chosen, labeled};
use factorium_domain::goal::{Cause, News, Stuck, Told};
use factorium_domain::issue::Status;
use factorium_domain::notice::{
    Act, Ask, Digest, Entry, Human, Inbox, Look, New, Notice, Outcome, Sent, Shown, Tell, Waiting,
};
use factorium_domain::notice::{Briefing, BriefingReason};
use factorium_domain::settings::{Settings, Text};
use factorium_domain::when;
use factorium_host::{Followed, Programs};
use serde_json::{Value, json};

/// The program every call runs.
const LARK: &str = "lark-cli";
/// How long one call may take before it is ended and tried again next tick.
const LIMIT: Duration = Duration::from_secs(30);
/// The most a card's JSON holds (Feishu takes 30 KB): a digest is split below it.
const CARD_BYTES: usize = 25_000;
/// The most records one digest card holds (Feishu takes 200 components a card).
const CARD_RECORDS: usize = 15;

/// A callback's value: act `act` on the issue (`checkout#n`) or the record (`D<n>`) `on` names.
fn act(act: Act, on: &str) -> Value {
    let key = if on.starts_with('D') { "decided" } else { "issue" };
    json!({ "act": act.name(), key: on })
}

/// The act choosing option `label` of `on`.
fn choose(on: &str, label: &str) -> Value {
    let mut v = act(Act::Choose, on);
    v["option"] = json!(label);
    v
}

/// The event a tap on a card arrives as.
pub(crate) const TAPS: &str = "card.action.trigger";
/// The event a message to the bot arrives as.
pub(crate) const MESSAGES: &str = "im.message.receive_v1";
/// What lark-cli prints on stderr once its listener is ready.
const READY: &str = "[event] ready";

/// The owner's tap on a card, as `lark-cli event consume card.action.trigger` prints it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tap {
    pub event_id: String,
    pub operator: String,
    pub message_id: String,
    /// When it was delivered (ms): taps are applied in its order.
    pub at: i64,
    /// What updates its card at once (30 min, twice).
    pub token: Option<String>,
    /// The act its button names, unless it names none of [`Act`]'s.
    pub act: Option<Act>,
    /// The issue (`checkout#n`) or the record (`D<n>`) it is about.
    pub on: String,
    pub label: Option<String>,
    /// What the owner wrote: a form's input, or a standalone one's.
    pub text: Option<String>,
    /// Its value as the card carried it.
    pub value: String,
}

/// Line `line` as a tap, if it is one.
pub(crate) fn tap(line: &str) -> Option<Tap> {
    let v: Value = serde_json::from_str(line).ok()?;
    let s = |k: &str| v[k].as_str().map(str::to_string);
    let value = s("action_value").unwrap_or_default();
    let a: Value = serde_json::from_str(&value).unwrap_or_default();
    let on = a["issue"].as_str().or(a["decided"].as_str()).unwrap_or_default().to_string();
    let form: Value = s("form_value").and_then(|f| serde_json::from_str(&f).ok()).unwrap_or_default();
    let written = form.as_object().and_then(|o| o.values().find_map(Value::as_str)).map(str::to_string);
    Some(Tap {
        event_id: s("event_id")?,
        operator: s("operator_id").unwrap_or_default(),
        message_id: s("message_id").unwrap_or_default(),
        at: s("timestamp").and_then(|t| t.parse().ok()).unwrap_or_default(),
        token: s("token"),
        act: a["act"].as_str().and_then(Act::named),
        on,
        label: a["option"].as_str().map(str::to_string),
        text: s("input_value").or(written).filter(|t| !t.trim().is_empty()),
        value,
    })
}

/// A message to the bot: from the event stream, or from the owner's chat as listed.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Message {
    pub id: String,
    /// The chat it is in.
    pub chat: String,
    pub sender: String,
    /// The messages it quotes: the one it replies to, and its thread's root.
    pub quoted: Vec<String>,
    pub text: String,
    /// When it was sent (ms).
    pub at: i64,
}

/// Line `line` as a message, if it is one.
pub(crate) fn message(line: &str) -> Option<Message> {
    let v: Value = serde_json::from_str(line).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let quoted = ["reply_to", "parent_id", "root_id"].iter().map(|k| s(k)).filter(|q| !q.is_empty()).collect();
    let id = v["message_id"].as_str().or(v["id"].as_str())?.to_string();
    let at = s("create_time").parse().unwrap_or_default();
    Some(Message { id, sender: s("sender_id"), chat: s("chat_id"), quoted, text: s("content"), at })
}

/// A message of the chat's listing (`GET /open-apis/im/v1/messages`): its content is JSON.
fn listed(v: &Value) -> Option<Message> {
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let quoted = ["parent_id", "root_id"].iter().map(|k| s(k)).filter(|q| !q.is_empty()).collect();
    let content: Value = v["body"]["content"].as_str().and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
    let at = s("create_time").parse().unwrap_or_default();
    let sender = v["sender"]["id"].as_str().unwrap_or_default().to_string();
    Some(Message {
        id: v["message_id"].as_str()?.to_string(),
        sender,
        chat: s("chat_id"),
        quoted,
        text: texts(&content),
        at,
    })
}

/// Every text a message's content holds, joined: a text message's, or a rich one's runs.
fn texts(v: &Value) -> String {
    match v {
        Value::Object(o) => match o.get("text") {
            Some(Value::String(t)) => t.clone(),
            _ => o.values().map(texts).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "),
        },
        Value::Array(a) => a.iter().map(texts).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// Whether stderr line `line` says its listener is ready.
pub(crate) fn ready(line: &str) -> bool {
    line.starts_with(READY)
}

/// The owner on Feishu, reached through `programs`; times shown on a clock
/// `offset` seconds ahead of UTC, the host's.
pub struct Feishu<'a> {
    pub programs: &'a dyn Programs,
    pub owner: &'a str,
    pub offset: i64,
    pub now: i64,
}

impl Feishu<'_> {
    /// Sends `notice`, `key` its idempotency key (at most 50 characters): a card to the owner,
    /// a reply in a message's thread, a tap's answer through its token, or a reaction. Answers the
    /// message it is (none for a tap's answer or a reaction), or lark-cli's answer.
    pub fn send(&self, notice: &Notice, key: &str) -> Result<String, String> {
        let id = |out: &Value| {
            [&out["data"]["message_id"], &out["message_id"]].into_iter().find_map(Value::as_str).map(str::to_string)
        };
        match notice {
            Notice::Reply(r) => {
                let as_ = if r.markdown { "--markdown" } else { "--text" };
                let args = ["im", "+messages-reply", "--as", "bot", "--message-id", &r.to, as_, &r.text];
                Ok(id(&self.call(&[&args[..], &["--idempotency-key", key]].concat())?).unwrap_or_default())
            }
            Notice::Tap(t) => {
                let data = json!({ "token": t.token, "card": t.card }).to_string();
                self.call(&["api", "POST", "/open-apis/interactive/v1/card/update", "--as", "bot", "--data", &data])?;
                Ok(String::new())
            }
            Notice::React(r) => {
                self.react(&r.to, &r.emoji)?;
                Ok(String::new())
            }
            _ => {
                let card = self.card(notice, None).to_string();
                let args =
                    ["im", "+messages-send", "--as", "bot", "--user-id", self.owner, "--msg-type", "interactive"];
                let private = matches!(notice, Notice::Moontractor(_));
                let content = if private { "-" } else { &card };
                let send = [&args[..], &["--content", content, "--idempotency-key", key]].concat();
                if private {
                    // A refusal may echo its input into the daemon log and doctor's findings.
                    let said = self.programs.run_with_input(LARK, &send, LIMIT, card.clone());
                    return Self::answer(said)
                        .ok()
                        .and_then(|out| id(&out))
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| "lark-cli did not confirm the private briefing".to_string());
                }
                let out = self.call(&send)?;
                id(&out).ok_or_else(|| format!("lark-cli answered no message_id: {out}"))
            }
        }
    }

    /// Replaces card `sent` by one showing `shown`.
    pub fn replace(&self, sent: &Sent, shown: &Shown) -> Result<(), String> {
        self.patch(&sent.message_id, &self.card(&sent.notice, Some(shown)))
    }

    /// Puts reaction `emoji` (an `emoji_type`, e.g. `OnIt`) on message `id`.
    pub fn react(&self, id: &str, emoji: &str) -> Result<(), String> {
        let data = json!({ "reaction_type": { "emoji_type": emoji } }).to_string();
        self.call(&["im", "reactions", "create", "--as", "bot", "--message-id", id, "--data", &data]).map(drop)
    }

    /// The messages sent in the chat message `id` is in since `from` (ms), oldest first.
    pub fn since(&self, id: &str, from: i64) -> Result<Vec<Message>, String> {
        let got = self.call(&["api", "GET", &format!("/open-apis/im/v1/messages/{id}"), "--as", "bot"])?;
        let chat = got["data"]["items"][0]["chat_id"].as_str().ok_or_else(|| format!("no chat_id: {got}"))?;
        let params = json!({
            "container_id_type": "chat",
            "container_id": chat,
            "start_time": (from / 1000).to_string(),
            "sort_type": "ByCreateTimeAsc",
            "page_size": 50,
        });
        let listed =
            self.call(&["api", "GET", "/open-apis/im/v1/messages", "--as", "bot", "--params", &params.to_string()])?;
        Ok(listed["data"]["items"].as_array().into_iter().flatten().filter_map(self::listed).collect())
    }

    /// Starts the listener for event `key`.
    pub fn listen(&self, key: &str) -> Box<dyn Followed> {
        self.programs.follow(LARK, &["event", "consume", key, "--as", "bot"])
    }

    pub fn patch(&self, id: &str, card: &Value) -> Result<(), String> {
        let data = json!({ "content": card.to_string() }).to_string();
        let path = format!("/open-apis/im/v1/messages/{id}");
        self.call(&["api", "PATCH", &path, "--as", "bot", "--data", &data]).map(drop)
    }

    /// Runs lark-cli; answers its JSON when it says `ok`, else what it said:
    /// a refusal is JSON on stderr.
    fn call(&self, args: &[&str]) -> Result<Value, String> {
        Self::answer(self.programs.run_within(LARK, args, LIMIT))
    }

    fn answer(said: Option<factorium_host::Said>) -> Result<Value, String> {
        let Some(said) = said else {
            return Err(format!("lark-cli did not answer within {}s", LIMIT.as_secs()));
        };
        let out: Value = serde_json::from_str(&said.out).unwrap_or(Value::Null);
        if said.ok && out["ok"] != json!(false) {
            return Ok(out);
        }
        let refused: Value = serde_json::from_str(&said.err).unwrap_or(out);
        let e = &refused["error"];
        Err(match e["message"].as_str() {
            Some(m) => format!("{} (code {})", m, e["code"]),
            None => format!("{} {}", said.out.trim(), said.err.trim()).trim().to_string(),
        })
    }

    /// The card of `notice`, showing `shown` of it now: what became of an ask, the records of a
    /// digest part overruled. A card of another kind shows what it was sent with.
    pub fn card(&self, notice: &Notice, shown: Option<&Shown>) -> Value {
        match notice {
            Notice::Ask(a) => match shown {
                Some(Shown::Outcome(o)) => self.settled(a, o),
                _ => self.ask(a),
            },
            Notice::Human(h) => self.human(h),
            Notice::Digest(d) => match shown {
                Some(Shown::Overruled(overruled)) => self.digest(d, overruled),
                _ => self.digest(d, &[]),
            },
            Notice::Tell(t) => tell(t),
            Notice::Inbox(i) => self.inbox(i),
            Notice::Look(l) => self.look(l),
            Notice::Goal(t) => self.goal(t),
            Notice::Moontractor(b) => {
                let title = match b {
                    Briefing::Digest { .. } => "今日变化",
                    Briefing::Alert { reason: BriefingReason::Action, .. } => "需要你决定或处理",
                    Briefing::Alert { reason: BriefingReason::Imminent, .. } => "风险或期限临近",
                    Briefing::Alert { reason: BriefingReason::Requested, .. } => "你要求的提醒",
                };
                let items = b.uncovered().map(|text| json!({"tag":"div","text":{"tag":"plain_text","content":text}}));
                card(header(&format!("Moon Tractor · {title}"), &b.key(), "blue"), items.collect())
            }
            Notice::WatchDown(d) => self.watch_down(d),
            Notice::Reply(_) | Notice::Tap(_) | Notice::React(_) => Value::Null,
        }
    }

    fn ask(&self, a: &Ask) -> Value {
        let i = &a.issue.to_string();
        let mut els = vec![md(&self.asked(a))];
        let options = labeled(&a.question);
        if options.is_empty() {
            els.push(button("做", "primary_filled", act(Act::Ready, i)));
        }
        for o in &options {
            els.push(button(&option(o), "primary", choose(i, &o.label)));
        }
        els.push(button("不做", "danger", act(Act::Close, i)));
        els.push(form("answer", "text", "要怎么做，写在这里", "改成这样", act(Act::CommentReady, i)));
        card(header(&format!("等你决定 · {i}"), &a.title, "orange"), els)
    }

    /// What an ask's card says of it: its question, why, since when and who left it so.
    fn asked(&self, a: &Ask) -> String {
        let hours = (self.now - a.since) / 3_600_000;
        let by = a.by.map(factorium_domain::named).unwrap_or_default();
        let mut lines = vec![format!("**{}**", esc(&a.question))];
        lines.extend(a.why.as_deref().map(|w| format!("<font color='grey'>为什么</font>　{}", esc(w))));
        lines.push(format!("<font color='grey'>等你</font>　自 {}（{hours} 小时）· {by}", self.at(a.since)));
        lines.join("\n")
    }

    fn human(&self, h: &Human) -> Value {
        let text = format!("{}\n<font color='grey'>{} · {}</font>", esc(&h.text), esc(&h.episode), self.at(h.at));
        card(header(&format!("watch 留给你 · 第 {} 轮", h.round), "只有你能做的事", "orange"), vec![md(&text)])
    }

    /// The card of digest part `d`, the records `overruled` marked so.
    fn digest(&self, d: &Digest, overruled: &[String]) -> Value {
        let mut els = Vec::new();
        let mut checkout = "";
        for e in &d.entries {
            if e.checkout != checkout {
                checkout = &e.checkout;
                els.push(md(&format!("### {}", esc(checkout))));
            }
            els.extend(entry(e, overruled.contains(&e.id)));
        }
        let title = format!("决定摘要 · {} ({}/{})", &self.at(d.until)[..10], d.part + 1, d.of);
        let sub = format!("{} 条 AI 替你做的决定", d.entries.len());
        card(header(&title, &sub, "blue"), els)
    }

    /// The card an ask's is replaced by once it stopped waiting: what became of
    /// it, by whom and when, and, collapsed, the ask and the acts its issue takes now.
    fn settled(&self, a: &Ask, o: &Outcome) -> Value {
        let i = &a.issue.to_string();
        let done = match o.status {
            Status::Ready => "做".to_string(),
            Status::Closed => format!("不做了（{}）", cut(o.reason.as_deref().unwrap_or("closed"), 60)),
            Status::WaitingForHuman => "又在等你，见新卡片".to_string(),
        };
        let mut inner = vec![md(&self.asked(a))];
        match o.status {
            Status::Ready => {
                inner.push(button("不做", "danger", act(Act::Close, i)));
                inner.push(input("补一句（回车发出）", act(Act::Comment, i)));
            }
            Status::Closed => {
                inner.push(button("还是要做", "primary", act(Act::Refile, i)));
                inner.push(input("还是要做，补一句（可不填，回车发出）", act(Act::Refile, i)));
            }
            Status::WaitingForHuman => {}
        }
        let panel = json!({
            "tag": "collapsible_panel",
            "expanded": false,
            "header": { "title": { "tag": "plain_text", "content": "原问题 · 改主意" } },
            "elements": inner,
        });
        let sub = format!("{} · {}", o.by, self.at(o.at));
        card(header(&format!("✓ 已处理 · {i}：{done}"), &sub, "grey"), vec![panel])
    }

    /// The daily inbox card (ADR 0055): a line for each project, what is new in it; no picture and
    /// no link, which a phone cannot open.
    fn inbox(&self, i: &Inbox) -> Value {
        let line = |w: &Waiting| format!("**{}**　{}", esc(&w.project), new(w.new));
        let mut lines: Vec<String> = i.lines.iter().map(line).collect();
        lines.push(OPEN.into());
        let sub = format!("{} 个项目", i.lines.len());
        let title = format!("lightbox 有新内容 · {}", &self.at(i.at)[..10]);
        card(header(&title, &sub, "purple"), vec![md(&lines.join("\n"))])
    }

    /// The card of a review an agent waits on (ADR 0055), sent at once.
    fn look(&self, l: &Look) -> Value {
        let a = &l.awaited;
        let mut text = vec![
            format!("agent 在等你看 batch {}（review {}）", a.batch, a.review),
            format!("<font color='grey'>自</font>　{}（{}）", self.at(a.since), waited(self.now - a.since)),
        ];
        text.extend(l.new.any().then(|| format!("<font color='grey'>这个项目</font>　{}", new(l.new))));
        text.push(OPEN.into());
        card(header("待验收 · agent 在等", &l.project, "orange"), vec![md(&text.join("\n"))])
    }

    /// The card of a goal (ADR 0069): done, what the owner sees now and how long it took; or not
    /// moving, each issue that does not and why.
    fn goal(&self, t: &Told) -> Value {
        let (title, color, lines) = match &t.news {
            News::Done { sees, unlanded, took } => {
                let mut lines: Vec<String> = sees.iter().map(|(_, s)| format!("- {}", esc(s))).collect();
                lines.extend((!unlanded.is_empty()).then(|| "<font color='grey'>没做就关了的</font>".to_string()));
                lines.extend(unlanded.iter().map(|(i, why)| format!("- {i}：{}", esc(&cut(why, 200)))));
                lines.push(format!("<font color='grey'>用时</font>　{}", waited(*took)));
                ("目标完成，可以用了", "green", lines)
            }
            News::Stuck { stuck, done, of, since } => {
                let line = |s: &Stuck| format!("- **{}** {}：{}", s.issue, esc(&s.title), esc(&cause(&s.cause)));
                let mut lines: Vec<String> = stuck.iter().map(line).collect();
                let stood = waited(self.now - since);
                lines.push(format!("<font color='grey'>自</font>　{}（{stood}）· 已完成 {done}/{of}", self.at(*since)));
                ("目标没有进展", "orange", lines)
            }
        };
        card(header(title, &t.name, color), vec![md(&lines.join("\n"))])
    }

    /// The watch not running: since when, and why.
    fn watch_down(&self, d: &factorium_domain::watch::Down) -> Value {
        let text = format!("自 {}（{}）\n{}", self.at(d.since), waited(self.now - d.since), esc(&d.why));
        card(header("watch 没在运行", "没有人处理发现的问题", "red"), vec![md(&text)])
    }

    fn at(&self, ms: i64) -> String {
        when::local(ms, self.offset)
    }
}

/// Why an issue of a goal does not move, as a card says it.
fn cause(c: &Cause) -> String {
    match c {
        Cause::Unlanded { on, reason } => format!("在等 {on}，它没做就关了（{}）", cut(reason, 200)),
        Cause::Removed { on } => format!("在等 {on}，它的 checkout {} 已不在列表中", on.checkout),
        Cause::Person { on, why } => {
            let why = why.as_ref().map(|w| format!("（{}）", cut(w, 200))).unwrap_or_default();
            format!("在等 {on}，它在等你决定{why}")
        }
        Cause::Circle { on } => format!("和 {on} 互相等"),
        Cause::Circled { on, through } => format!("在等 {on}，{on} 和 {through} 互相等"),
        Cause::CutHeld { checkout, held } => {
            format!("{checkout} 的新版本在等 {}，它在等你决定（{}）", held.on, cut(&held.why, 200))
        }
        Cause::Uncut { checkout, why } => format!("{checkout} 发不出新版本（{why}）"),
        Cause::Long { ms, longest, landings } => {
            format!(
                "已经做了 {} 分钟，最近 {landings} 次最长的也只用了 {} 分钟",
                when::minutes(*ms),
                when::minutes(*longest)
            )
        }
    }
}

/// Where the owner looks at what waits: on his computer, as no phone opens lightbox's page.
const OPEN: &str = "回到电脑上 `lightbox open`";

/// What is new in a project, as a card says it: each part only when there is some.
fn new(n: New) -> String {
    let acted = (n.acted > 0).then(|| format!("你提的意见改好了 {} 处", n.acted));
    let changed = (n.changed > 0).then(|| format!("已对齐的画面变了 {} 处", n.changed));
    let texts = (n.texts > 0).then(|| format!("{} 条文字等你选", n.texts));
    [acted, changed, texts].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// How long `ms` is, as a card says it: in hours under two days, else in days.
fn waited(ms: i64) -> String {
    let hours = ms.max(0) / 3_600_000;
    if hours < 48 { format!("{hours} 小时") } else { format!("{} 天", hours / 24) }
}

/// The card of tell `t`'s part: its markdown as told; a question marked so, and where he answers it.
fn tell(t: &Tell) -> Value {
    let of = if t.of > 1 { format!(" ({}/{})", t.part + 1, t.of) } else { String::new() };
    let sub = format!("会话 {}", cut(&t.session, 40));
    let mut els = vec![md(&esc(&t.text))];
    if !t.question {
        return card(header(&format!("控制中心终端{of}"), &sub, "blue"), els);
    }
    els.push(md("<font color='grey'>在终端里回答，或引用回复这条消息（交给飞书会话处理）</font>"));
    card(header(&format!("控制中心终端在问你{of}"), &sub, "orange"), els)
}

/// `entries`, grouped by checkout and in order, in as few digest parts as
/// Feishu's card size allows.
pub(crate) fn pack(mut entries: Vec<Entry>) -> Vec<Vec<Entry>> {
    entries.sort_by(|a, b| (&a.checkout, number(&a.id)).cmp(&(&b.checkout, number(&b.id))));
    let mut parts: Vec<Vec<Entry>> = Vec::new();
    let mut bytes = 0;
    for e in entries {
        let size: usize = entry(&e, false).iter().map(|v| v.to_string().len()).sum::<usize>() + 200;
        match parts.last_mut() {
            Some(p) if p.len() < CARD_RECORDS && bytes + size <= CARD_BYTES => {
                bytes += size;
                p.push(e);
            }
            _ => {
                bytes = size + 1_000;
                parts.push(vec![e]);
            }
        }
    }
    parts
}

fn number(id: &str) -> u64 {
    factorium_domain::decided::parse(id).unwrap_or_default()
}

/// A record as the digest shows it: what, Chose and Undo; a button per
/// option but the one chosen, marked; and the form that overrules it. One
/// `overruled` is marked so, with no option to choose, and its form overrules it again.
fn entry(e: &Entry, overruled: bool) -> Vec<Value> {
    let (issue, what) = (esc(&e.issue.to_string()), esc(&e.what));
    let head = match overruled {
        true => format!("<font color='red'>已推翻</font> **{}** · {issue}　~~{what}~~", e.id),
        false => format!("**{}** · {issue}　{what}", e.id),
    };
    let mut lines = vec![head];
    lines.extend(e.chose.as_deref().map(|c| format!("<font color='grey'>Chose</font>　{}", esc(c))));
    lines.extend(e.undo.as_deref().map(|u| format!("<font color='grey'>Undo</font>　{}", esc(u))));
    let mut els = vec![md(&lines.join("\n"))];
    let options = if overruled { Vec::new() } else { e.options.as_deref().map(labeled).unwrap_or_default() };
    let chosen = e.chose.as_deref().and_then(|c| chosen(c, &options));
    for o in &options {
        els.push(match chosen.as_deref() == Some(o.label.as_str()) {
            true => md(&format!("<font color='green'>✓ AI 已选</font>　{}", esc(&option(o)))),
            false => button(&option(o), "default", choose(&e.id, &o.label)),
        });
    }
    let (name, input) = (format!("f_{}", e.id), format!("text_{}", e.id));
    let submit = if overruled { "再推翻" } else { "推翻" };
    els.push(form(&name, &input, "别的答案，写在这里", submit, act(Act::Overrule, &e.id)));
    els
}

fn option(o: &Labeled) -> String {
    cut(&format!("{}) {}", o.label, o.text), 90)
}

fn card(header: Value, elements: Vec<Value>) -> Value {
    json!({
        "schema": "2.0",
        "config": { "update_multi": true },
        "header": header,
        "body": { "elements": elements },
    })
}

fn header(title: &str, subtitle: &str, template: &str) -> Value {
    json!({
        "title": { "tag": "plain_text", "content": cut(title, 100) },
        "subtitle": { "tag": "plain_text", "content": cut(subtitle, 100) },
        "template": template,
    })
}

fn md(text: &str) -> Value {
    json!({ "tag": "markdown", "content": text })
}

fn button(text: &str, kind: &str, act: Value) -> Value {
    json!({
        "tag": "button",
        "text": { "tag": "plain_text", "content": text },
        "type": kind,
        "behaviors": [{ "type": "callback", "value": act }],
    })
}

/// A form: one input, `input`, and its submit button, whose callback names `act`.
fn form(name: &str, input: &str, placeholder: &str, submit: &str, act: Value) -> Value {
    json!({
        "tag": "form",
        "name": name,
        "elements": [
            { "tag": "input", "name": input, "placeholder": { "tag": "plain_text", "content": placeholder } },
            {
                "tag": "button",
                "name": format!("{name}_submit"),
                "text": { "tag": "plain_text", "content": submit },
                "type": "primary",
                "form_action_type": "submit",
                "behaviors": [{ "type": "callback", "value": act }],
            },
        ],
    })
}

/// An input standing alone, which calls back on its own as it is sent: a
/// collapsible panel holds no form.
fn input(placeholder: &str, act: Value) -> Value {
    json!({
        "tag": "input",
        "placeholder": { "tag": "plain_text", "content": placeholder },
        "behaviors": [{ "type": "callback", "value": act }],
    })
}

/// `text` for a card's markdown: its angle brackets as text, not tags.
fn esc(text: &str) -> String {
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// `text` within `max` characters.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max.saturating_sub(1)) {
        Some((i, _)) if text.chars().count() > max => format!("{}…", &text[..i]),
        _ => text.to_string(),
    }
}

/// `card` with `note` above all it shows: what an answer did, or, `refused`, why it did nothing.
pub(crate) fn noted(mut card: Value, note: &str, refused: bool) -> Value {
    let color = if refused { "red" } else { "green" };
    let line = md(&format!("<font color='{color}'>{}</font>", esc(note)));
    if let Some(els) = card["body"]["elements"].as_array_mut() {
        els.insert(0, line);
    }
    card
}

impl crate::App {
    /// The owner on Feishu for this pass, built once and handed to each of its owner-side
    /// steps; none while `feishu_owner` is unset.
    pub(crate) fn feishu<'a>(&'a self, settings: &'a Settings) -> Option<Feishu<'a>> {
        let owner = settings.text(Text::FeishuOwner)?;
        let now = self.now();
        Some(Feishu { programs: self.host.programs(), owner, offset: self.host.utc_offset(now), now })
    }
}
