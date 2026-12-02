//! What a control-center terminal session tells the owner on Feishu (docs/adr/0044):
//! `owner tell` queues it at once and the daemon's tick sends it as a card through the
//! stand-in `lark-cli`, split as the owner chat's replies are; a question is marked so; an
//! owner chat's own session sends nothing; with no `feishu_owner` nothing is sent and the
//! command still answers; what fails is a finding past `notice_bound`; and the owner's reply
//! quoting one goes to the owner chat with the quoted text first.

use serde_json::{Value, json};

use crate::fixture::{OWNER, World};
use crate::owner_chat::{answers, chat, chatting, terminal};

const MESSAGES: &str = "im.message.receive_v1";

async fn owner_set(w: &World) {
    w.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
}

/// Each card delivered, oldest first, as its message_id and every text it shows.
fn cards(w: &World) -> Vec<(String, String)> {
    let shown = w.host.lark.lock().unwrap().shown.clone();
    shown.into_iter().map(|(id, c)| (id, text(&c))).collect()
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => o.values().map(text).collect::<Vec<_>>().join("\n"),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// The owner's message `id`, quoting message `quoted` if any, fed to the listener.
fn say(w: &World, id: &str, text: &str, at: i64, quoted: Option<&str>) {
    let mut m = json!({
        "type": MESSAGES, "message_id": id, "sender_id": OWNER, "sender_type": "user",
        "chat_id": "oc_owner", "chat_type": "p2p", "message_type": "text", "content": text,
        "create_time": at.to_string(),
    });
    if let Some(q) = quoted {
        (m["parent_id"], m["root_id"]) = (json!(q), json!(q));
    }
    assert!(w.host.lark.lock().unwrap().listeners.lock().unwrap().feed(MESSAGES, &m.to_string()));
}

#[tokio::test]
async fn a_tell_is_queued_at_once_and_the_tick_sends_it_as_one_card_counted_in_doctor() {
    let w = World::new();
    owner_set(&w).await;
    let told = w.app.owner_tell("sess-1", "## 做完了\n\n合进 proving 了。", false).await.unwrap();
    assert_eq!((told["queued"].clone(), told["parts"].clone()), (json!(true), json!(1)), "{told}");
    assert!(cards(&w).is_empty(), "the command sends nothing itself: {told}");

    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("合进 proving 了。"), "{}", sent[0].1);
    assert!(!sent[0].1.contains("在问你"), "not a question: {}", sent[0].1);
    w.tick().await;
    assert_eq!(cards(&w).len(), 1, "sent once");
    assert_eq!(w.doctor().await["notices"]["sent"], json!(1));
}

#[tokio::test]
async fn a_long_tell_is_split_as_the_owner_chat_s_replies_are() {
    let w = World::new();
    owner_set(&w).await;
    let (first, second) = ("a".repeat(15_000), "b".repeat(10_000));
    let told = w.app.owner_tell("sess-1", &format!("{first}\n{second}"), false).await.unwrap();
    assert_eq!(told["parts"], json!(2), "{told}");
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].1.contains(&first) && sent[1].1.contains(&second));
}

#[tokio::test]
async fn a_question_is_sent_marked_as_one_and_says_where_he_can_answer() {
    let w = World::new();
    owner_set(&w).await;
    w.app.owner_tell("sess-1", "先合 A 还是 B？", true).await.unwrap();
    w.tick().await;
    let (_, card) = &cards(&w)[0];
    assert!(card.contains("在问你"), "{card}");
    assert!(card.contains("先合 A 还是 B？"), "{card}");
    assert!(card.contains("终端里回答") && card.contains("回复这条"), "{card}");
}

#[tokio::test]
async fn with_no_owner_set_nothing_is_sent_and_it_answers_why() {
    let w = World::new();
    let told = w.app.owner_tell("sess-1", "好了", false).await.unwrap();
    assert_eq!(told["queued"], json!(false), "{told}");
    assert!(told["why"].as_str().unwrap().contains("feishu_owner is not set"), "{told}");
    owner_set(&w).await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "nothing kept to send later");
}

#[tokio::test]
async fn empty_text_sends_nothing_and_answers_why() {
    let w = World::new();
    owner_set(&w).await;
    let told = w.app.owner_tell("sess-1", " \n", false).await.unwrap();
    assert_eq!((told["queued"].clone(), told["why"].is_string()), (json!(false), true), "{told}");
    w.tick().await;
    assert!(cards(&w).is_empty());
}

#[tokio::test]
async fn an_owner_chat_s_own_session_sends_nothing_its_answer_is_replied_already() {
    let (w, dir) = chatting().await;
    say(&w, "om_m1", "看看", 1_000, None);
    w.tick().await;
    answers(&w, &dir, "看过了").await;
    w.tick().await;
    let session = chat(&w).await["session"].as_str().unwrap().to_string();
    let told = w.app.owner_tell(&session, "看过了", false).await.unwrap();
    assert_eq!((told["queued"].clone(), told["skipped"].clone()), (json!(false), json!("owner_chat")), "{told}");
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
}

#[tokio::test]
async fn a_tell_that_fails_is_tried_each_tick_and_past_its_bound_is_a_finding() {
    let w = World::new();
    w.app.settings_set_given(Some("feishu_owner"), Some("ou_nobody")).await.unwrap();
    w.app.owner_tell("sess-1", "好了", false).await.unwrap();
    w.tick().await;
    assert!(w.findings().await.iter().all(|f| !f["key"].as_str().unwrap().starts_with("notice:tell:")), "not yet");
    w.advance(35);
    w.tick().await;
    let found = w.findings().await;
    assert!(found.iter().any(|f| f["key"].as_str().unwrap().starts_with("notice:tell:")), "{found:?}");
}

#[tokio::test]
async fn the_owner_s_reply_quoting_a_tell_goes_to_the_owner_chat_with_the_quoted_text_first() {
    let (w, _dir) = chatting().await;
    w.app.owner_tell("sess-ctl", "要不要把 v2 也发了？", true).await.unwrap();
    w.tick().await;
    let (card, _) = cards(&w)[0].clone();

    say(&w, "om_r1", "发吧", 2_000, Some(&card));
    w.tick().await;
    let handle = chat(&w).await["terminal"].as_str().expect("a chat terminal opened").to_string();
    let typed = terminal(&w, &handle).sent.last().cloned().expect("a prompt typed");
    assert!(typed.starts_with("回复你在终端里说的："), "{typed}");
    let (quoted, his) = (typed.find("要不要把 v2 也发了？").unwrap(), typed.find("发吧").unwrap());
    assert!(quoted < his, "the quoted text first: {typed}");
}

#[tokio::test]
async fn with_no_owner_chat_a_reply_quoting_a_tell_is_told_to_answer_in_the_terminal() {
    let w = World::new();
    owner_set(&w).await;
    w.tick().await;
    w.tick().await;
    w.app.owner_tell("sess-ctl", "先合哪个？", true).await.unwrap();
    w.tick().await;
    let (card, _) = cards(&w)[0].clone();
    say(&w, "om_r1", "A", 2_000, Some(&card));
    w.tick().await;
    let replies = w.host.lark.lock().unwrap().replies.clone();
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(replies[0].0 == "om_r1" && replies[0].1.contains("请在终端里回答"), "{replies:?}");
}
