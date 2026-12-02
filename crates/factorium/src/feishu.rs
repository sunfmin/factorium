//! Feishu, the one channel notices reach the owner by (ADR 0040): every
//! Feishu-specific line is here. A [`Notice`] goes in and is sent as an
//! interactive card (card JSON 2.0) by `lark-cli` on PATH, as the bot, to
//! the owner's open_id; an ask's card is replaced by a settled one once it
//! stops waiting. Each button and form names one act and the issue or
//! record it is about ([`Act`]); the owner's answers come back only from
//! those, never from text sent to the bot.

use std::time::Duration;

use factorium_domain::decided::Labeled;
use factorium_domain::issue::Status;
use factorium_domain::notice::{Ask, Digest, Entry, Human, Notice, Outcome};
use factorium_domain::when;
use factorium_host::Programs;
use serde_json::{Value, json};

/// The program every call runs.
const LARK: &str = "lark-cli";
/// How long one call may take before it is ended and tried again next tick.
const LIMIT: Duration = Duration::from_secs(30);
/// The most a card's JSON holds (Feishu takes 30 KB): a digest is split below it.
const CARD_BYTES: usize = 25_000;
/// The most records one digest card holds (Feishu takes 200 components a card).
const CARD_RECORDS: usize = 15;

/// What a button or a form asks for, with the issue or the record it names.
#[derive(Clone, Copy)]
enum Act<'a> {
    Ready(&'a str),
    Close(&'a str),
    CommentReady(&'a str),
    Comment(&'a str),
    Refile(&'a str),
    Overrule(&'a str),
    /// An option of an ask's question (`issue`) or of a record (`decided`), by label.
    Choose {
        issue: Option<&'a str>,
        decided: Option<&'a str>,
        option: &'a str,
    },
}

impl Act<'_> {
    /// The value its callback carries.
    fn value(self) -> Value {
        match self {
            Act::Ready(i) => json!({ "act": "ready", "issue": i }),
            Act::Close(i) => json!({ "act": "close", "issue": i }),
            Act::CommentReady(i) => json!({ "act": "comment_ready", "issue": i }),
            Act::Comment(i) => json!({ "act": "comment", "issue": i }),
            Act::Refile(i) => json!({ "act": "refile", "issue": i }),
            Act::Overrule(d) => json!({ "act": "overrule", "decided": d }),
            Act::Choose { issue: Some(i), option, .. } => json!({ "act": "choose", "issue": i, "option": option }),
            Act::Choose { decided, option, .. } => json!({ "act": "choose", "decided": decided, "option": option }),
        }
    }
}

/// The owner on Feishu, reached through `programs`; times shown on a clock
/// `offset` seconds ahead of UTC, the host's.
pub(crate) struct Feishu<'a> {
    pub programs: &'a dyn Programs,
    pub owner: &'a str,
    pub offset: i64,
    pub now: i64,
}

impl Feishu<'_> {
    /// Sends `notice` as a card, `key` its idempotency key; answers its message_id, or lark-cli's answer.
    pub fn send(&self, notice: &Notice, key: &str) -> Result<String, String> {
        let card = self.card(notice).to_string();
        let args = ["im", "+messages-send", "--as", "bot", "--user-id", self.owner, "--msg-type", "interactive"];
        let args = [&args[..], &["--content", &card, "--idempotency-key", key]].concat();
        let out = self.call(&args)?;
        let id = [&out["data"]["message_id"], &out["message_id"]].into_iter().find_map(Value::as_str);
        id.map(str::to_string).ok_or_else(|| format!("lark-cli answered no message_id: {out}"))
    }

    /// Replaces the card of message `id`, the ask `ask`, by one showing `outcome`.
    pub fn settle(&self, id: &str, ask: &Ask, outcome: &Outcome) -> Result<(), String> {
        self.patch(id, &self.settled(ask, outcome))
    }

    /// Replaces the card of message `id`, the digest part `d`, by one showing
    /// the records `overruled` overruled.
    pub fn mark(&self, id: &str, d: &Digest, overruled: &[String]) -> Result<(), String> {
        self.patch(id, &self.digest(d, overruled))
    }

    fn patch(&self, id: &str, card: &Value) -> Result<(), String> {
        let data = json!({ "content": card.to_string() }).to_string();
        let path = format!("/open-apis/im/v1/messages/{id}");
        self.call(&["api", "PATCH", &path, "--as", "bot", "--data", &data]).map(drop)
    }

    /// Runs lark-cli; answers its JSON when it says `ok`, else what it said:
    /// a refusal is JSON on stderr.
    fn call(&self, args: &[&str]) -> Result<Value, String> {
        let Some(said) = self.programs.run_within(LARK, args, LIMIT) else {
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

    fn card(&self, notice: &Notice) -> Value {
        match notice {
            Notice::Ask(a) => self.ask(a),
            Notice::Human(h) => self.human(h),
            Notice::Digest(d) => self.digest(d, &[]),
        }
    }

    fn ask(&self, a: &Ask) -> Value {
        let i = a.issue.as_str();
        let mut els = vec![md(&self.asked(a))];
        if a.options.is_empty() {
            els.push(button("做", "primary_filled", Act::Ready(i)));
        }
        for o in &a.options {
            let choose = Act::Choose { issue: Some(i), decided: None, option: &o.label };
            els.push(button(&option(o), "primary", choose));
        }
        els.push(button("不做", "danger", Act::Close(i)));
        els.push(form("answer", "text", "要怎么做，写在这里", "改成这样", Act::CommentReady(i)));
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
        let i = a.issue.as_str();
        let done = match o.status {
            Status::Ready => "做".to_string(),
            Status::Closed => format!("不做了（{}）", cut(o.reason.as_deref().unwrap_or("closed"), 60)),
            Status::WaitingForHuman => "又在等你，见新卡片".to_string(),
        };
        let mut inner = vec![md(&self.asked(a))];
        match o.status {
            Status::Ready => {
                inner.push(button("不做", "danger", Act::Close(i)));
                inner.push(input("补一句（回车发出）", Act::Comment(i)));
            }
            Status::Closed => {
                inner.push(button("还是要做", "primary", Act::Refile(i)));
                inner.push(input("还是要做，补一句（可不填，回车发出）", Act::Refile(i)));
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

    fn at(&self, ms: i64) -> String {
        when::local(ms, self.offset)
    }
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
    let head = match overruled {
        true => format!("<font color='red'>已推翻</font> **{}** · {}　~~{}~~", e.id, esc(&e.issue), esc(&e.what)),
        false => format!("**{}** · {}　{}", e.id, esc(&e.issue), esc(&e.what)),
    };
    let mut lines = vec![head];
    lines.extend(e.chose.as_deref().map(|c| format!("<font color='grey'>Chose</font>　{}", esc(c))));
    lines.extend(e.undo.as_deref().map(|u| format!("<font color='grey'>Undo</font>　{}", esc(u))));
    let mut els = vec![md(&lines.join("\n"))];
    for o in e.options.iter().filter(|_| !overruled) {
        els.push(match e.chosen.as_deref() == Some(o.label.as_str()) {
            true => md(&format!("<font color='green'>✓ AI 已选</font>　{}", esc(&option(o)))),
            false => button(&option(o), "default", Act::Choose { issue: None, decided: Some(&e.id), option: &o.label }),
        });
    }
    let (name, input) = (format!("f_{}", e.id), format!("text_{}", e.id));
    let submit = if overruled { "再推翻" } else { "推翻" };
    els.push(form(&name, &input, "别的答案，写在这里", submit, Act::Overrule(&e.id)));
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

fn button(text: &str, kind: &str, act: Act) -> Value {
    json!({
        "tag": "button",
        "text": { "tag": "plain_text", "content": text },
        "type": kind,
        "behaviors": [{ "type": "callback", "value": act.value() }],
    })
}

/// A form: one input, `input`, and its submit button, whose callback names `act`.
fn form(name: &str, input: &str, placeholder: &str, submit: &str, act: Act) -> Value {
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
                "behaviors": [{ "type": "callback", "value": act.value() }],
            },
        ],
    })
}

/// An input standing alone, which calls back on its own as it is sent: a
/// collapsible panel holds no form.
fn input(placeholder: &str, act: Act) -> Value {
    json!({
        "tag": "input",
        "placeholder": { "tag": "plain_text", "content": placeholder },
        "behaviors": [{ "type": "callback", "value": act.value() }],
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
