//! The owner on Feishu, as the stand-in `lark-cli` shows him to factorium:
//! the lines its listeners print for his taps and messages, fed to them,
//! and the cards and replies the bot sent him.

use serde_json::{Value, json};

use super::{OWNER, World};

/// The event a tap on a card arrives as.
pub const TAPS: &str = "card.action.trigger";
/// The event a message to the bot arrives as.
pub const MESSAGES: &str = "im.message.receive_v1";

/// A tap line as `lark-cli event consume card.action.trigger` prints one: event `event` on
/// message `msg`, delivered at `at`, by `operator`, its button's `value`, and a form's text.
pub fn tap_by(operator: &str, event: &str, msg: &str, at: i64, value: Value, text: Option<&str>) -> String {
    let mut line = json!({
        "type": TAPS, "event_id": event, "operator_id": operator, "message_id": msg,
        "chat_id": "oc_owner", "host": "im_message", "token": format!("c-{event}"),
        "action_tag": "button", "action_value": value.to_string(), "timestamp": at.to_string(),
    });
    if let Some(t) = text {
        line["action_name"] = json!("submit");
        line["form_value"] = json!(json!({ "text": t }).to_string());
    }
    line.to_string()
}

/// The owner's tap: [`tap_by`] him, delivered at 1.
pub fn tap(event: &str, msg: &str, value: Value, text: Option<&str>) -> String {
    tap_by(OWNER, event, msg, 1, value, text)
}

/// A message line as `lark-cli event consume im.message.receive_v1` prints one.
pub fn message(id: &str, sender: &str, quoting: Option<&str>, text: &str, at: i64) -> String {
    let mut m = json!({
        "type": MESSAGES, "message_id": id, "sender_id": sender, "sender_type": "user",
        "chat_id": "oc_owner", "chat_type": "p2p", "message_type": "text", "content": text,
        "create_time": at.to_string(),
    });
    if let Some(q) = quoting {
        (m["reply_to"], m["root_id"]) = (json!(q), json!(q));
    }
    m.to_string()
}

impl World {
    /// The owner's open_id set: notices go to him, and his answers are heard.
    pub async fn owner_set(&self) {
        self.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
    }

    /// Feeds `line` to the stand-in's listener of `key`; whether one ran to hear it.
    pub fn feed(&self, key: &str, line: &str) -> bool {
        self.host.programs.lark.lock().unwrap().listeners.lock().unwrap().feed(key, line)
    }

    /// Each card delivered, as it shows now, by message_id, oldest first.
    pub fn cards(&self) -> Vec<(String, Value)> {
        let lark = self.host.programs.lark.lock().unwrap();
        let mut sent: Vec<_> = lark.cards.clone().into_iter().collect();
        sent.sort_by_key(|(id, _)| id.trim_start_matches("om_").parse::<u64>().unwrap_or_default());
        sent
    }

    /// The message_id of the card asking issue `n` of web.
    pub fn card_of(&self, n: u64) -> String {
        let title =
            |c: &Value| c["header"]["title"]["content"].as_str().unwrap_or_default().ends_with(&format!("web#{n}"));
        self.cards().into_iter().rev().find(|(_, c)| title(c)).expect("its card").0
    }

    /// The replies the bot sent, oldest first: the message replied to, and the text.
    pub fn replies(&self) -> Vec<(String, String)> {
        self.host.programs.lark.lock().unwrap().replies.clone()
    }
}

impl World {
    /// A world with checkout web, a kit when `kit`, the owner set, and asks `asks` (title,
    /// body) sent as web#1, web#2, …: their cards' message_ids, in order; the listeners ready.
    pub async fn asking(asks: &[(&str, &str)], kit: bool) -> (World, Vec<String>) {
        let w = World::new();
        w.checkout("web").await;
        if kit {
            w.kit().await;
        }
        w.owner_set().await;
        for (title, body) in asks {
            w.app.issue_add("web", title, body, true, &[]).await.unwrap();
        }
        let mut t = w.tick().await;
        t.then(w.tick().await);
        assert!(t.heard.iter().any(|h| h["ready"] == true), "{:?}", t.heard);
        let msgs = (1..=asks.len() as u64).map(|n| w.card_of(n)).collect();
        (w, msgs)
    }
}
