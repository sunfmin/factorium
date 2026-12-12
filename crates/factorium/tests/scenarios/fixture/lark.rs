//! Feishu messages and event listeners as lark-cli answers them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use factorium::host::{Followed, Printed, Said};
use serde_json::{Value, json};

use super::{During, FakeHost, StandIn, flag};

/// The Feishu open_id the stand-in lark-cli delivers to: the owner's, as a scenario sets him.
pub const OWNER: &str = "ou_owner";

/// The chat the stand-in lark-cli's cards and the owner's messages are in.
pub const OWNER_CHAT: &str = "oc_owner";

/// The failures the stand-in lark-cli answers when asked (truefit.toml's
/// lark-cli `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as
/// Feishu refuses (exit 1, its refusal on stderr): `answer-refused`, every
/// tap answered through its token refused, as Feishu refuses a token past
/// its time; `reply-refused`, every reply refused, and `react-refused`,
/// every reaction refused, as Feishu refuses either on a message it does
/// not hold.
pub const LARK_FAULTS: [&str; 3] = ["answer-refused", "reply-refused", "react-refused"];

/// lark-cli as factorium runs it, as its bot (lark-cli 1.0.100): `im
/// +messages-send` delivers a card to the owner alone, the same message for
/// the same idempotency key, and `api PATCH /open-apis/im/v1/messages/<id>`
/// replaces a card it delivered; `api POST /open-apis/interactive/v1/card/update`
/// answers a tap through its token; `im +messages-reply` replies to a message, its text or
/// markdown; `im reactions create` puts a reaction on one;
/// `api GET /open-apis/im/v1/messages/<id>` answers a card's chat and `api GET
/// /open-apis/im/v1/messages` the owner's messages in it from `start_time`; `event
/// consume <key>` runs a listener ([`Listeners`]); anything else is refused as Feishu
/// refuses it, on stderr, exit 1 (lark-cli 1.0.100 prints a refusal there).
#[derive(Default)]
pub struct FakeLark {
    /// After the next call takes effect, before its answer reaches the app.
    pub during: During,
    /// Each card delivered, by message_id: what it shows now.
    pub cards: BTreeMap<String, Value>,
    /// The message_id of each idempotency key.
    keys: BTreeMap<String, String>,
    /// Each card delivered or replaced, oldest first: its message_id and the card.
    pub shown: Vec<(String, Value)>,
    /// Each tap answered through its token, oldest first: the token and the card.
    pub answered: Vec<(String, Value)>,
    /// Each reply sent, oldest first: the message replied to and the text, or the markdown.
    pub replies: Vec<(String, String)>,
    /// Each reaction put on a message, oldest first: the message and the emoji_type.
    pub reactions: Vec<(String, String)>,
    /// The owner's messages in his chat, as the listing answers them (`im/v1/messages` items).
    pub messages: Vec<Value>,
    /// The listeners: what each event's consumers print.
    pub listeners: Arc<Mutex<Listeners>>,
    /// The failures of [`LARK_FAULTS`] it answers now.
    faults: std::collections::BTreeSet<String>,
}

/// Each event's listener as the stand-in runs it: started by `event consume`, it says it is
/// ready on stderr (`[event] ready event_key=<key>`) unless told not to, prints each line fed
/// while it runs, and exits when ended. A line fed while none runs is lost, as Feishu loses it.
#[derive(Default)]
pub struct Listeners {
    /// By event: whether one runs, how many started, and the lines fed it not yet printed.
    pub of: BTreeMap<String, Listening>,
    /// The events whose listeners never say they are ready.
    pub unready: Vec<String>,
    /// The message_id of every line fed: messages Feishu holds.
    pub ids: std::collections::BTreeSet<String>,
}

#[derive(Default)]
pub struct Listening {
    pub running: bool,
    pub starts: usize,
    pub fed: Vec<String>,
    /// It exits (code 1) when next looked at ([`Listeners::end`]).
    ending: bool,
}

impl Listeners {
    /// Ends the listener of `key`: from now it hears nothing, and it exits (code 1) when next
    /// looked at.
    pub fn end(&mut self, key: &str) {
        let l = self.of.entry(key.into()).or_default();
        (l.running, l.ending) = (false, true);
    }

    /// Feeds `line` to the listener of `key`: lost if none runs. Whether one ran.
    pub fn feed(&mut self, key: &str, line: &str) -> bool {
        let fed: Value = serde_json::from_str(line).unwrap_or_default();
        self.ids.extend(fed["message_id"].as_str().map(String::from));
        let l = self.of.entry(key.into()).or_default();
        if l.running {
            l.fed.push(line.into());
        }
        l.running
    }
}

/// A listener of the stand-in's, as factorium follows it.
struct FakeFollowed {
    key: String,
    listeners: Arc<Mutex<Listeners>>,
    told_ready: bool,
    exited: bool,
}

impl Followed for FakeFollowed {
    fn take(&mut self) -> Printed {
        let mut all = self.listeners.lock().unwrap();
        let unready = all.unready.contains(&self.key);
        let l = all.of.entry(self.key.clone()).or_default();
        let mut p = Printed { out: std::mem::take(&mut l.fed), err: Vec::new() };
        if !self.told_ready && !unready && !self.exited {
            self.told_ready = true;
            p.err.push(format!("[event] ready event_key={}", self.key));
        }
        p
    }

    fn exited(&mut self) -> Option<Option<i32>> {
        let mut all = self.listeners.lock().unwrap();
        let l = all.of.entry(self.key.clone()).or_default();
        if l.ending {
            (l.ending, l.running, self.exited) = (false, false, true);
        }
        self.exited.then_some(Some(1))
    }
}

impl Drop for FakeFollowed {
    fn drop(&mut self) {
        if !self.exited {
            self.listeners.lock().unwrap().of.entry(self.key.clone()).or_default().running = false;
        }
    }
}

impl FakeLark {
    /// Sets, or clears, the failure `name` (one of [`LARK_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        assert!(LARK_FAULTS.contains(&name), "no lark-cli fault {name}: {LARK_FAULTS:?}");
        if on {
            self.faults.insert(name.into());
        } else {
            self.faults.remove(name);
        }
    }

    fn answer(&mut self, args: &[&str]) -> Said {
        let refused = |code: u64, message: &str| {
            let error =
                json!({ "type": "api", "subtype": "unknown", "code": code, "message": message, "log_id": "<log>" });
            Said {
                ok: false,
                out: String::new(),
                err: json!({ "ok": false, "identity": "bot", "error": error }).to_string(),
            }
        };
        match args {
            ["im", "+messages-send", ..] => {
                if flag(args, "--user-id") != OWNER {
                    return refused(
                        99992351,
                        "Refer to the documentation to fix the error: https://open.feishu.cn/document/uAjLw4CM/ugTN1YjL4UTN24CO1UjN/trouble-shooting/how-to-obtain-openid",
                    );
                }
                let Ok(card) = serde_json::from_str::<Value>(flag(args, "--content")) else {
                    return refused(230001, "invalid message content");
                };
                let next = format!("om_{}", self.cards.len() + 1);
                let id = self.keys.entry(flag(args, "--idempotency-key").to_string()).or_insert(next).clone();
                if !self.cards.contains_key(&id) {
                    self.cards.insert(id.clone(), card.clone());
                    self.shown.push((id.clone(), card));
                }
                let data = json!({ "message_id": id, "chat_id": "oc_owner", "create_time": "0" });
                Said {
                    ok: true,
                    out: json!({ "ok": true, "identity": "bot", "data": data }).to_string(),
                    err: String::new(),
                }
            }
            ["api", "PATCH", path, ..] => {
                let id = path.strip_prefix("/open-apis/im/v1/messages/").unwrap_or_default();
                let content: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let card: Option<Value> = content["content"].as_str().and_then(|c| serde_json::from_str(c).ok());
                match (self.cards.get_mut(id), card) {
                    (Some(shown), Some(card)) => {
                        *shown = card.clone();
                        self.shown.push((id.to_string(), card));
                        Said {
                            ok: true,
                            out: json!({ "ok": true, "identity": "bot", "data": {} }).to_string(),
                            err: String::new(),
                        }
                    }
                    _ => refused(99992354, &no_message(id)),
                }
            }
            ["api", "POST", "/open-apis/interactive/v1/card/update", ..] => {
                let data: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let token = data["token"].as_str().filter(|t| t.starts_with("c-"));
                match (token.filter(|_| !self.faults.contains("answer-refused")), data.get("card")) {
                    (Some(token), Some(card)) => {
                        self.answered.push((token.into(), card.clone()));
                        ok(json!({}))
                    }
                    _ => refused(300030, "msg: [update token exceed time err], code: 300030"),
                }
            }
            ["im", "+messages-reply", ..] => {
                let id = flag(args, "--message-id");
                if !self.holds(id) || self.faults.contains("reply-refused") {
                    return refused(99992354, &no_message(id));
                }
                let text = if args.contains(&"--markdown") { flag(args, "--markdown") } else { flag(args, "--text") };
                self.replies.push((flag(args, "--message-id").into(), text.into()));
                ok(json!({ "message_id": format!("om_reply_{}", self.replies.len()), "chat_id": OWNER_CHAT }))
            }
            ["im", "reactions", "create", ..] => {
                let id = flag(args, "--message-id");
                if !self.holds(id) || self.faults.contains("react-refused") {
                    return refused(99992354, &no_message(id));
                }
                let data: Value = serde_json::from_str(flag(args, "--data")).unwrap_or_default();
                let emoji = data["reaction_type"]["emoji_type"].as_str().unwrap_or_default();
                self.reactions.push((flag(args, "--message-id").into(), emoji.into()));
                ok(
                    json!({ "reaction_id": format!("r_{}", self.reactions.len()), "reaction_type": { "emoji_type": emoji } }),
                )
            }
            ["api", "GET", "/open-apis/im/v1/messages", ..] => {
                let params: Value = serde_json::from_str(flag(args, "--params")).unwrap_or_default();
                let from: i64 =
                    params["start_time"].as_str().and_then(|t| t.parse::<i64>().ok()).unwrap_or_default() * 1000;
                let at = |m: &Value| m["create_time"].as_str().and_then(|t| t.parse::<i64>().ok()).unwrap_or_default();
                let items: Vec<Value> = self.messages.iter().filter(|m| at(m) >= from).cloned().collect();
                ok(json!({ "has_more": false, "items": items }))
            }
            ["api", "GET", path, ..] => {
                let id = path.strip_prefix("/open-apis/im/v1/messages/").unwrap_or_default();
                match self.cards.contains_key(id) {
                    true => {
                        ok(json!({ "items": [{ "message_id": id, "chat_id": OWNER_CHAT, "msg_type": "interactive" }] }))
                    }
                    false => refused(99992354, &no_message(id)),
                }
            }
            _ => refused(0, "no stand-in for this lark-cli command"),
        }
    }

    /// Whether Feishu holds message `id`: a card delivered, or one of the owner's, fed or listed.
    fn holds(&self, id: &str) -> bool {
        let listed = self.messages.iter().any(|m| m["message_id"] == id);
        self.cards.contains_key(id) || listed || self.listeners.lock().unwrap().ids.contains(id)
    }

    /// `event consume <key> --as bot`: a listener of event `key`.
    fn follow(&self, args: &[&str]) -> Box<dyn Followed> {
        let key = args.get(2).copied().unwrap_or_default().to_string();
        let mut all = self.listeners.lock().unwrap();
        let l = all.of.entry(key.clone()).or_default();
        (l.running, l.starts, l.ending) = (true, l.starts + 1, false);
        Box::new(FakeFollowed { key, listeners: self.listeners.clone(), told_ready: false, exited: false })
    }
}

/// Feishu's refusal of message `id`, which does not exist.
fn no_message(id: &str) -> String {
    format!(
        "The request you send is not a valid {{open_message_id}} or not exists, and the example value is {{om_da5****************dfe}}. Invalid ids: [{id}] . Please see field_violations for details and refer to API documentation to correct accordingly and resubmit"
    )
}

/// lark-cli's answer `data`, as it prints one that went well.
fn ok(data: Value) -> Said {
    Said { ok: true, out: json!({ "ok": true, "identity": "bot", "data": data }).to_string(), err: String::new() }
}

impl StandIn for Mutex<FakeLark> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let mut lark = self.lock().unwrap();
        let said = lark.answer(args);
        let hook = lark.during.take();
        drop(lark);
        if let Some(run) = hook {
            run();
        }
        said
    }

    fn follow(&self, args: &[&str]) -> Box<dyn Followed> {
        assert_eq!(args.first(), Some(&"event"));
        self.lock().unwrap().follow(args)
    }
}
