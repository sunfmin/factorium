//! The owner's answers on Feishu (docs/adr/0041): his taps on the cards and his replies
//! quoting them, heard by the stand-in `lark-cli event consume` listeners the daemon keeps
//! running, applied as his commands against each issue's or record's standing now, each once,
//! and the tapped card answered through its token.

use factorium::host::Clock;
use serde_json::{Value, json};

use crate::fixture::{OWNER, World};

const TAPS: &str = "card.action.trigger";
const MESSAGES: &str = "im.message.receive_v1";

async fn owner_set(w: &World) {
    w.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
}

/// A tap line as `lark-cli event consume card.action.trigger` prints one: event `event` on
/// message `msg`, delivered at `at`, by `operator`, its button's `value`, and a form's text.
fn tap_by(operator: &str, event: &str, msg: &str, at: i64, value: Value, text: Option<&str>) -> String {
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

fn tap(event: &str, msg: &str, value: Value, text: Option<&str>) -> String {
    tap_by(OWNER, event, msg, 1, value, text)
}

/// A message line as `lark-cli event consume im.message.receive_v1` prints one.
fn message(id: &str, sender: &str, quoting: Option<&str>, text: &str, at: i64) -> String {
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

/// The same message as the owner's chat lists it (`GET /open-apis/im/v1/messages`).
fn listed(id: &str, quoting: Option<&str>, text: &str, at: i64) -> Value {
    let mut m = json!({
        "message_id": id, "chat_id": "oc_owner", "chat_type": "p2p", "msg_type": "text",
        "create_time": at.to_string(), "body": { "content": json!({ "text": text }).to_string() },
        "sender": { "id": OWNER, "id_type": "open_id", "sender_type": "user" },
    });
    if let Some(q) = quoting {
        (m["parent_id"], m["root_id"]) = (json!(q), json!(q));
    }
    m
}

/// Feeds `line` to the stand-in's listener of `key`; whether one ran to hear it.
fn feed(w: &World, key: &str, line: &str) -> bool {
    w.host.lark.lock().unwrap().listeners.lock().unwrap().feed(key, line)
}

/// Ends the stand-in's listener of `key`: what is fed from now is lost.
fn end(w: &World, key: &str) {
    w.host.lark.lock().unwrap().listeners.lock().unwrap().end(key);
}

/// Each card delivered, as it shows now, by message_id, oldest first.
fn cards(w: &World) -> Vec<(String, Value)> {
    let lark = w.host.lark.lock().unwrap();
    let mut sent: Vec<_> = lark.cards.clone().into_iter().collect();
    sent.sort_by_key(|(id, _)| id.trim_start_matches("om_").parse::<u64>().unwrap_or_default());
    sent
}

/// The card of message `msg`, as the owner sees it now.
fn card(w: &World, msg: &str) -> Value {
    w.host.lark.lock().unwrap().cards[msg].clone()
}

/// The last tap answered through its token: the token and the card it shows.
fn answered(w: &World) -> (String, String) {
    let (token, card) = w.host.lark.lock().unwrap().answered.last().cloned().expect("a tap answered");
    (token, card.to_string())
}

/// The replies the bot sent, oldest first.
fn replies(w: &World) -> Vec<(String, String)> {
    w.host.lark.lock().unwrap().replies.clone()
}

async fn issue(w: &World, n: u64) -> Value {
    w.app.issue_show("web", n).await.unwrap()
}

/// The texts of issue `n`'s comments.
async fn comments(w: &World, n: u64) -> Vec<String> {
    let shown = issue(w, n).await;
    shown["comments"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap().to_string()).collect()
}

/// A world with checkout web, the owner set, and asks `asks` (title, body) sent: their cards'
/// message_ids, in order; the listeners started and ready.
async fn asked(asks: &[(&str, &str)]) -> (World, Vec<String>) {
    let w = World::new();
    w.checkout("web").await;
    owner_set(&w).await;
    for (title, body) in asks {
        w.app.issue_add("web", title, body, true, &[]).await.unwrap();
    }
    w.tick().await;
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["ready"] == true), "{:?}", t.heard);
    let of = |n: usize| {
        let title =
            |c: &Value| c["header"]["title"]["content"].as_str().unwrap_or_default().ends_with(&format!("web#{n}"));
        cards(&w).into_iter().find(|(_, c)| title(c)).expect("its card").0
    };
    let msgs = (1..=asks.len()).map(of).collect();
    (w, msgs)
}

#[tokio::test]
async fn the_asks_acts_tapped_run_the_owner_s_commands_and_answer_the_card_with_its_outcome() {
    let (w, msgs) = asked(&[
        ("Go", "Shall I go on?"),
        ("Drop", "Is this still wanted?"),
        ("Tell", "How shall I name it?"),
        ("Pick", "Keep it? A) keep the flag  B) drop it"),
    ])
    .await;
    assert!(feed(&w, TAPS, &tap("e1", &msgs[0], json!({"act": "ready", "issue": "web#1"}), None)));
    feed(&w, TAPS, &tap("e2", &msgs[1], json!({"act": "close", "issue": "web#2"}), None));
    feed(&w, TAPS, &tap("e3", &msgs[2], json!({"act": "comment_ready", "issue": "web#3"}), Some("call it --fast")));
    feed(&w, TAPS, &tap("e4", &msgs[3], json!({"act": "choose", "issue": "web#4", "option": "B"}), None));
    let t = w.tick().await;
    assert_eq!(t.heard.iter().filter(|h| h["did"].is_string()).count(), 4, "{:?}", t.heard);
    assert_eq!(issue(&w, 1).await["status"], "ready");
    assert_eq!(issue(&w, 2).await["status"], "closed");
    assert_eq!(
        (issue(&w, 3).await["status"].clone(), comments(&w, 3).await),
        (json!("ready"), vec!["call it --fast".into()])
    );
    assert_eq!(
        (issue(&w, 4).await["status"].clone(), comments(&w, 4).await),
        (json!("ready"), vec!["改选 B) drop it".into()])
    );
    let (token, shown) = answered(&w);
    assert_eq!(token, "c-e4");
    assert!(shown.contains("已收到") && shown.contains("✓ 已处理 · web#4"), "the card shows it took: {shown}");
    let first = w.host.lark.lock().unwrap().answered[0].1.to_string();
    assert!(first.contains("✓ 已处理 · web#1：做"), "{first}");
    assert!(card(&w, &msgs[1]).to_string().contains("✓ 已处理 · web#2"), "settled by the replacement too");

    // On a settled card: a comment, then a refile of the closed one with the owner's text.
    feed(&w, TAPS, &tap("e5", &msgs[0], json!({"act": "comment", "issue": "web#1"}), Some("and test it")));
    let mut line: Value =
        serde_json::from_str(&tap("e6", &msgs[1], json!({"act": "refile", "issue": "web#2"}), None)).unwrap();
    (line["action_tag"], line["input_value"]) = (json!("input"), json!("it is wanted after all"));
    feed(&w, TAPS, &line.to_string());
    let t = w.tick().await;
    assert_eq!(t.heard.iter().filter(|h| h["did"].is_string()).count(), 2, "{:?}", t.heard);
    assert_eq!(comments(&w, 1).await, vec!["and test it".to_string()]);
    let filed = issue(&w, 5).await;
    assert_eq!((filed["title"].clone(), filed["status"].clone()), (json!("Drop"), json!("ready")), "{filed}");
    let body = filed["body"].as_str().unwrap();
    assert!(body.starts_with("Based on web origin/proving "), "{body}");
    assert!(body.contains("Is this still wanted?") && body.contains("it is wanted after all"), "{body}");
    assert!(body.contains("Felix reversed this issue's close.\nFiled again from web#2, closed"), "{body}");

    // Tapped again: filed once.
    let mut again = line.clone();
    again["event_id"] = json!("e7");
    feed(&w, TAPS, &again.to_string());
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["refused"] == "没有做：已经重开过了：web#5"), "{:?}", t.heard);
}

#[tokio::test]
async fn a_record_s_overrule_and_choice_tapped_on_the_digest_overrule_it() {
    let w = World::new();
    w.checkout("web").await;
    let labeled = "Decided (worker, for Felix): KEEP only sampled\nOptions: A) every survivor  B) sampled only\n\
                   Chose: B, because the rest were never judged\nUndo: revert it";
    let bare = "Decided (watch, for Felix): parked it\nChose: wait\nUndo: unpark";
    w.app.issue_add("web", "One", labeled, false, &[]).await.unwrap();
    w.app.issue_add("web", "Two", bare, false, &[]).await.unwrap();
    owner_set(&w).await;
    w.tick().await;
    w.tick().await;
    let msg = cards(&w)[0].0.clone();
    feed(&w, TAPS, &tap("e1", &msg, json!({"act": "choose", "decided": "D1", "option": "A"}), None));
    feed(&w, TAPS, &tap("e2", &msg, json!({"act": "overrule", "decided": "D2"}), Some("do not wait")));
    feed(&w, TAPS, &tap("e3", &msg, json!({"act": "choose", "decided": "D1", "option": "C"}), None));
    let t = w.tick().await;
    let one = comments(&w, 1).await;
    assert!(one.len() == 1 && one[0].starts_with("Felix overrules D1: 改选 A) every survivor"), "{one:?}");
    assert!(comments(&w, 2).await[0].starts_with("Felix overrules D2: do not wait"));
    let refused: Vec<_> = t.heard.iter().filter_map(|h| h["refused"].as_str()).collect();
    assert_eq!(refused, ["没有做：D1 没有选项 C"], "a label the record does not hold: {:?}", t.heard);
    let (token, shown) = answered(&w);
    assert!(token == "c-e3" && shown.contains("没有做：D1 没有选项 C") && shown.contains("已推翻"), "{shown}");
}

#[tokio::test]
async fn another_operator_a_repeated_event_an_unknown_act_and_a_stale_button_change_nothing() {
    let (w, msgs) = asked(&[("Go", "Shall I go on?"), ("Other", "And this one?")]).await;
    let ready = json!({"act": "ready", "issue": "web#1"});
    feed(&w, TAPS, &tap_by("ou_someone", "e0", &msgs[0], 1, ready.clone(), None));
    feed(&w, TAPS, &tap("e1", &msgs[0], json!({"act": "merge", "issue": "web#1"}), None));
    // A known act on one card naming an issue another card holds.
    feed(&w, TAPS, &tap("e9", &msgs[0], json!({"act": "ready", "issue": "web#2"}), None));
    let t = w.tick().await;
    assert_eq!(issue(&w, 1).await["status"], "waiting_for_human");
    assert_eq!(issue(&w, 2).await["status"], "waiting_for_human");
    assert!(t.heard.iter().any(|h| h["refused"] == "没有做：web#2 不在这张卡片上"), "{:?}", t.heard);
    assert!(
        t.heard.iter().any(|h| h["ignored"].as_str().is_some_and(|i| i.contains("not the owner"))),
        "{:?}",
        t.heard
    );
    assert!(t.heard.iter().any(|h| h["refused"] == "没有做：不认识这个操作"), "{:?}", t.heard);

    // Taps of one card seconds apart, delivered out of order, apply in their order, each
    // against the standing the one before left: the close first, then the ready refused.
    feed(&w, TAPS, &tap_by(OWNER, "e3", &msgs[0], 20, ready.clone(), None));
    feed(&w, TAPS, &tap_by(OWNER, "e2", &msgs[0], 10, json!({"act": "close", "issue": "web#1"}), None));
    let t = w.tick().await;
    assert_eq!(issue(&w, 1).await["status"], "closed");
    let (token, shown) = answered(&w);
    assert!(token == "c-e3" && shown.contains("没有做：这件事已经关了"), "{shown}");
    assert!(shown.contains("✓ 已处理 · web#1：不做了"), "the card as it stands now: {shown}");
    assert!(t.heard.iter().any(|h| h["refused"].is_string()), "{:?}", t.heard);

    // The same event again: handled once.
    feed(&w, TAPS, &tap("e2", &msgs[0], json!({"act": "close", "issue": "web#1"}), None));
    let answers = w.host.lark.lock().unwrap().answered.len();
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["ignored"] == "handled already"), "{:?}", t.heard);
    assert_eq!(w.host.lark.lock().unwrap().answered.len(), answers, "not answered again");
}

#[tokio::test]
async fn a_listener_that_exits_is_started_again_and_one_down_past_the_bound_is_a_finding() {
    let (w, _) = asked(&[("Go", "Shall I go on?")]).await;
    let starts = || w.host.lark.lock().unwrap().listeners.lock().unwrap().of[TAPS].starts;
    assert_eq!(starts(), 1);
    end(&w, TAPS);
    let t = w.tick().await;
    assert!(
        t.heard.iter().any(|h| h["listener"] == TAPS && h["down"].as_str().unwrap().contains("exit 1")),
        "{:?}",
        t.heard
    );
    assert_eq!(starts(), 2, "started again");
    w.tick().await;
    assert!(w.findings().await.iter().all(|f| !f["key"].as_str().unwrap().starts_with("notice:listen:")));

    // One that never says it is ready, past `listen_bound`: the watch hears of it.
    w.host.lark.lock().unwrap().listeners.lock().unwrap().unready.push(TAPS.into());
    end(&w, TAPS);
    w.tick().await;
    w.advance(6);
    w.tick().await;
    let found = w.findings().await;
    let f = found.iter().find(|f| f["key"] == format!("notice:listen:{TAPS}")).expect("a finding");
    assert!(f["what"].as_str().unwrap().contains("not heard"), "{f}");
    w.host.lark.lock().unwrap().listeners.lock().unwrap().unready.clear();
    end(&w, TAPS);
    w.tick().await;
    w.tick().await;
    assert!(
        w.findings().await.iter().all(|f| !f["key"].as_str().unwrap().starts_with("notice:listen:")),
        "ready: cleared"
    );
}

#[tokio::test]
async fn a_quoted_reply_answers_its_card_and_any_other_message_gets_told_how() {
    let w = World::new();
    w.checkout("web").await;
    w.app
        .issue_add("web", "One", "Decided (worker, for Felix): parked it\nChose: wait\nUndo: unpark", false, &[])
        .await
        .unwrap();
    owner_set(&w).await;
    w.tick().await;
    w.app.issue_add("web", "Go", "Shall I go on?", true, &[]).await.unwrap();
    w.tick().await;
    let (digest, ask) = (cards(&w)[0].0.clone(), cards(&w)[1].0.clone());
    feed(&w, MESSAGES, &message("om_m1", OWNER, Some(&ask), "好的，这个先不做了吧", 1));
    feed(&w, MESSAGES, &message("om_m2", OWNER, Some(&digest), "do not wait", 2));
    feed(&w, MESSAGES, &message("om_m3", OWNER, None, "close web#1", 3));
    feed(&w, MESSAGES, &message("om_m4", "ou_someone", Some(&ask), "ready it", 4));
    w.tick().await;
    assert_eq!(issue(&w, 2).await["status"], "ready", "the worker reads it and does what it says");
    assert_eq!(comments(&w, 2).await, vec!["好的，这个先不做了吧".to_string()]);
    assert!(comments(&w, 1).await[0].starts_with("Felix overrules D1: do not wait"));
    let replied = replies(&w);
    assert_eq!(replied.len(), 3, "none to another sender: {replied:?}");
    assert_eq!(replied[2], ("om_m3".into(), "引用一张卡片回复，我才知道是哪件事".into()), "never a command");
    assert!(replied[0].1.starts_with("已收到"), "{replied:?}");
}

#[tokio::test]
async fn a_message_sent_while_no_listener_ran_is_handled_once_after_the_next_start() {
    let (w, msgs) = asked(&[("Go", "Shall I go on?"), ("Name", "How shall I name it?")]).await;
    let at = w.clock.now();
    end(&w, MESSAGES);
    assert!(!feed(&w, MESSAGES, &message("om_m1", OWNER, Some(&msgs[0]), "go on", at + 1)), "none heard it");
    w.host.lark.lock().unwrap().messages.push(listed("om_m1", Some(&msgs[0]), "go on", at + 1));
    w.tick().await;
    assert_eq!(issue(&w, 1).await["status"], "waiting_for_human", "started again, not ready yet");
    w.tick().await;
    assert_eq!((issue(&w, 1).await["status"].clone(), comments(&w, 1).await), (json!("ready"), vec!["go on".into()]));

    // Heard by the listener and listed too: handled once.
    feed(&w, MESSAGES, &message("om_m2", OWNER, Some(&msgs[1]), "call it --fast", at + 2));
    w.host.lark.lock().unwrap().messages.push(listed("om_m2", Some(&msgs[1]), "call it --fast", at + 2));
    w.tick().await;
    w.advance(6);
    w.tick().await;
    assert_eq!(comments(&w, 2).await, vec!["call it --fast".to_string()]);
    assert_eq!(comments(&w, 1).await.len(), 1);
    assert_eq!(replies(&w).len(), 2, "{:?}", replies(&w));
}
