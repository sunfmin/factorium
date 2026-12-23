//! The owner's answers on Feishu (docs/adr/0041): his taps on the cards and his replies
//! quoting them, heard by the stand-in `lark-cli event consume` listeners the daemon keeps
//! running, applied as his commands against each issue's or record's standing now, each once,
//! and the tapped card answered through its token.

use factorium::host::Clock;
use serde_json::{Value, json};

use crate::fixture::{MESSAGES, OWNER, TAPS, World, bounded, message, paused, tap, tap_by};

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

/// Ends the stand-in's listener of `key`: what is fed from now is lost.
fn end(w: &World, key: &str) {
    w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().end(key);
}

/// The card of message `msg`, as the owner sees it now.
fn card(w: &World, msg: &str) -> Value {
    w.host.programs.lark.lock().unwrap().cards[msg].clone()
}

/// The last tap answered through its token: the token and the card it shows.
fn answered(w: &World) -> (String, String) {
    let (token, card) = w.host.programs.lark.lock().unwrap().answered.last().cloned().expect("a tap answered");
    (token, card.to_string())
}

async fn issue(w: &World, n: u64) -> Value {
    w.app.issue_show("web", n).await.unwrap()
}

/// The texts of issue `n`'s comments.
async fn comments(w: &World, n: u64) -> Vec<String> {
    let shown = issue(w, n).await;
    shown["comments"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn the_asks_acts_tapped_run_the_owner_s_commands_and_answer_the_card_with_its_outcome() {
    let (w, msgs) = World::asking(
        &[
            ("Go", "Shall I go on?"),
            ("Drop", "Is this still wanted?"),
            ("Tell", "How shall I name it?"),
            ("Pick", "Keep it? A) keep the flag  B) drop it"),
        ],
        false,
    )
    .await;
    assert!(w.feed(TAPS, &tap("e1", &msgs[0], json!({"act": "ready", "issue": "web#1"}), None)));
    w.feed(TAPS, &tap("e2", &msgs[1], json!({"act": "close", "issue": "web#2"}), None));
    w.feed(TAPS, &tap("e3", &msgs[2], json!({"act": "comment_ready", "issue": "web#3"}), Some("call it --fast")));
    w.feed(TAPS, &tap("e4", &msgs[3], json!({"act": "choose", "issue": "web#4", "option": "B"}), None));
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
    let first = w.host.programs.lark.lock().unwrap().answered[0].1.to_string();
    assert!(first.contains("✓ 已处理 · web#1：做"), "{first}");
    assert!(card(&w, &msgs[1]).to_string().contains("✓ 已处理 · web#2"), "settled by the replacement too");

    // On a settled card: a comment, then a refile of the closed one with the owner's text.
    w.feed(TAPS, &tap("e5", &msgs[0], json!({"act": "comment", "issue": "web#1"}), Some("and test it")));
    let mut line: Value =
        serde_json::from_str(&tap("e6", &msgs[1], json!({"act": "refile", "issue": "web#2"}), None)).unwrap();
    (line["action_tag"], line["input_value"]) = (json!("input"), json!("it is wanted after all"));
    w.feed(TAPS, &line.to_string());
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
    w.feed(TAPS, &again.to_string());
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
    w.owner_set().await;
    w.tick().await;
    w.tick().await;
    let msg = w.cards()[0].0.clone();
    w.feed(TAPS, &tap("e1", &msg, json!({"act": "choose", "decided": "D1", "option": "A"}), None));
    w.feed(TAPS, &tap("e2", &msg, json!({"act": "overrule", "decided": "D2"}), Some("do not wait")));
    w.feed(TAPS, &tap("e3", &msg, json!({"act": "choose", "decided": "D1", "option": "C"}), None));
    w.feed(MESSAGES, &message("om_both", OWNER, Some(&msg), "change it", 4));
    let t = w.tick().await;
    let why = "这张卡片有 2 条决定，请写在要推翻的那条下面的「推翻」表单里";
    assert!(w.replies().contains(&("om_both".into(), why.into())), "{:?}", w.replies());
    let one = comments(&w, 1).await;
    assert!(one.len() == 1 && one[0].starts_with("Felix overrules D1: 改选 A) every survivor"), "{one:?}");
    assert!(comments(&w, 2).await[0].starts_with("Felix overrules D2: do not wait"));
    let refused: Vec<_> = t.heard.iter().filter_map(|h| h["refused"].as_str()).collect();
    assert_eq!(refused, ["没有做：D1 没有选项 C", why], "a label the record does not hold: {:?}", t.heard);
    let (token, shown) = answered(&w);
    assert!(token == "c-e3" && shown.contains("没有做：D1 没有选项 C") && shown.contains("已推翻"), "{shown}");
}

#[tokio::test]
async fn another_operator_a_repeated_event_an_unknown_act_and_a_stale_button_change_nothing() {
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?"), ("Other", "And this one?")], false).await;
    let ready = json!({"act": "ready", "issue": "web#1"});
    w.feed(TAPS, &tap_by("ou_someone", "e0", &msgs[0], 1, ready.clone(), None));
    w.feed(TAPS, &tap("e1", &msgs[0], json!({"act": "merge", "issue": "web#1"}), None));
    // A known act on one card naming an issue another card holds.
    w.feed(TAPS, &tap("e9", &msgs[0], json!({"act": "ready", "issue": "web#2"}), None));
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
    w.feed(TAPS, &tap_by(OWNER, "e3", &msgs[0], 20, ready.clone(), None));
    w.feed(TAPS, &tap_by(OWNER, "e2", &msgs[0], 10, json!({"act": "close", "issue": "web#1"}), None));
    let t = w.tick().await;
    assert_eq!(issue(&w, 1).await["status"], "closed");
    let (token, shown) = answered(&w);
    assert!(token == "c-e3" && shown.contains("没有做：这件事已经关了"), "{shown}");
    assert!(shown.contains("✓ 已处理 · web#1：不做了"), "the card as it stands now: {shown}");
    assert!(t.heard.iter().any(|h| h["refused"].is_string()), "{:?}", t.heard);

    // The same event again: handled once.
    w.feed(TAPS, &tap("e2", &msgs[0], json!({"act": "close", "issue": "web#1"}), None));
    let answers = w.host.programs.lark.lock().unwrap().answered.len();
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["ignored"] == "handled already"), "{:?}", t.heard);
    assert_eq!(w.host.programs.lark.lock().unwrap().answered.len(), answers, "not answered again");

    // A step that fails after another ran: what ran is said before why the rest did not.
    w.disk_refuses("IssueReadied", true);
    w.feed(TAPS, &tap("e4", &msgs[1], json!({"act": "comment_ready", "issue": "web#2"}), Some("go on")));
    let t = w.tick().await;
    w.disk_refuses("IssueReadied", false);
    let refused: Vec<_> = t.heard.iter().filter_map(|h| h["refused"].as_str()).collect();
    assert!(
        refused.len() == 1 && refused[0].starts_with("没有做：已转给 web#2；") && refused[0].contains("disk"),
        "{refused:?}"
    );
    assert_eq!(
        (issue(&w, 2).await["status"].clone(), comments(&w, 2).await),
        (json!("waiting_for_human"), vec!["go on".into()])
    );
}

#[tokio::test]
async fn a_listener_that_exits_is_started_again_and_one_down_past_the_bound_is_a_finding() {
    let (w, _) = World::asking(&[("Go", "Shall I go on?")], false).await;
    let starts = || w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().of[TAPS].starts;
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
    w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().unready.push(TAPS.into());
    end(&w, TAPS);
    w.tick().await;
    w.advance(6);
    w.tick().await;
    let found = w.findings().await;
    let f = found.iter().find(|f| f["key"] == format!("notice:listen:{TAPS}")).expect("a finding");
    assert!(f["what"].as_str().unwrap().contains("not heard"), "{f}");
    w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().unready.clear();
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
    w.owner_set().await;
    w.tick().await;
    w.app.issue_add("web", "Go", "Shall I go on?", true, &[]).await.unwrap();
    w.tick().await;
    let (digest, ask) = (w.cards()[0].0.clone(), w.cards()[1].0.clone());
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&ask), "好的，这个先不做了吧", 1));
    w.feed(MESSAGES, &message("om_m2", OWNER, Some(&digest), "do not wait", 2));
    w.feed(MESSAGES, &message("om_m3", OWNER, None, "close web#1", 3));
    w.feed(MESSAGES, &message("om_m4", "ou_someone", Some(&ask), "ready it", 4));
    w.tick().await;
    assert_eq!(issue(&w, 2).await["status"], "ready", "the worker reads it and does what it says");
    assert_eq!(comments(&w, 2).await, vec!["好的，这个先不做了吧".to_string()]);
    assert!(comments(&w, 1).await[0].starts_with("Felix overrules D1: do not wait"));
    let replied = w.replies();
    assert_eq!(replied.len(), 3, "none to another sender: {replied:?}");
    assert_eq!(replied[2], ("om_m3".into(), "引用一张卡片回复，我才知道是哪件事".into()), "never a command");
    assert!(replied[0].1.starts_with("已收到"), "{replied:?}");
}

#[tokio::test]
async fn a_message_sent_while_no_listener_ran_is_handled_once_after_the_next_start() {
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?"), ("Name", "How shall I name it?")], false).await;
    let at = w.clock.now();
    end(&w, MESSAGES);
    assert!(!w.feed(MESSAGES, &message("om_m1", OWNER, Some(&msgs[0]), "go on", at + 1)), "none heard it");
    // A rich-text ("post") reply's runs are joined into its text.
    let mut rich = listed("om_m1", Some(&msgs[0]), "", at + 1);
    rich["msg_type"] = json!("post");
    rich["body"]["content"] = json!(
        json!({ "title": "", "content": [[
            { "tag": "text", "text": "go" },
            { "tag": "at", "user_id": "ou_1" },
            { "tag": "text", "text": "on" },
        ]] })
        .to_string()
    );
    w.host.programs.lark.lock().unwrap().messages.push(rich);
    w.tick().await;
    assert_eq!(issue(&w, 1).await["status"], "waiting_for_human", "started again, not ready yet");
    w.tick().await;
    assert_eq!((issue(&w, 1).await["status"].clone(), comments(&w, 1).await), (json!("ready"), vec!["go on".into()]));

    // Heard by the listener and listed too: handled once.
    w.feed(MESSAGES, &message("om_m2", OWNER, Some(&msgs[1]), "call it --fast", at + 2));
    w.host.programs.lark.lock().unwrap().messages.push(listed("om_m2", Some(&msgs[1]), "call it --fast", at + 2));
    w.tick().await;
    w.advance(6);
    w.tick().await;
    assert_eq!(comments(&w, 2).await, vec!["call it --fast".to_string()]);
    assert_eq!(comments(&w, 1).await.len(), 1);
    assert_eq!(w.replies().len(), 2, "{:?}", w.replies());
}

/// How many times the owner's chat was listed: each listing first reads the chat of a card.
fn listings(w: &World) -> usize {
    w.host.ran.lock().unwrap().iter().filter(|r| r.starts_with("lark-cli api GET /open-apis/im/v1/messages/")).count()
}

#[tokio::test]
async fn a_listing_feishu_holds_holds_no_tick_and_the_answer_it_lists_is_handled_once_it_answers() {
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?")], false).await;
    let at = w.clock.now();
    w.host.programs.lark.lock().unwrap().messages.push(listed("om_m1", Some(&msgs[0]), "go on", at + 1));
    let (hold, starts, end) = paused();
    let clock = w.clock.clone();
    w.host.programs.lark.lock().unwrap().during = Some(Box::new(move || {
        hold();
        clock.advance(6_000);
    }));
    let before = listings(&w);
    w.advance(6);
    for _ in 0..3 {
        bounded("a tick while Feishu holds the listing", w.tick_alone()).await;
    }
    bounded("the listing beside the ticks", starts).await.unwrap();
    let what = w.holds_a_swap().await;
    assert!(what.contains("the listing of the owner's chat"), "{what}");
    assert_eq!(listings(&w) - before, 1, "one listing at a time");
    assert_eq!(issue(&w, 1).await["status"], "waiting_for_human", "not handled before it answers");

    end.send(()).unwrap();
    bounded("the listing's end", w.app.held_ended()).await;
    let t = w.tick().await;
    let slow = t.heard.iter().find(|h| h["slow"].is_string()).expect("the slow listing logged");
    assert_eq!(slow, &json!({ "slow": "listen:listing", "ms": 6_000 }));
    assert_eq!((issue(&w, 1).await["status"].clone(), comments(&w, 1).await), (json!("ready"), vec!["go on".into()]));
    w.advance(6);
    w.tick().await;
    assert_eq!(comments(&w, 1).await.len(), 1, "handled once");
    assert_eq!(w.replies().len(), 1, "{:?}", w.replies());
}

#[tokio::test]
async fn a_listing_feishu_refuses_is_listed_again_at_the_next_tick_and_is_a_finding_until_one_answers() {
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?")], false).await;
    let at = w.clock.now();
    w.host.programs.lark.lock().unwrap().messages.push(listed("om_m1", Some(&msgs[0]), "go on", at + 1));
    // The chat is read off the card: one Feishu does not hold refuses the listing.
    let held = w.host.programs.lark.lock().unwrap().cards.remove(&msgs[0]).unwrap();
    let found = async || w.findings().await.into_iter().find(|f| f["key"] == "notice:listen:listing");
    w.advance(6);
    for again in ["the listing due", "no time later, though the next is due in 5 min"] {
        let before = listings(&w);
        let t = w.tick().await;
        let failed = t.heard.iter().find(|h| h["listing"] == "failed").expect(again);
        assert!(failed["said"].as_str().unwrap().contains(&msgs[0]), "what Feishu said: {failed}");
        assert_eq!(listings(&w) - before, 1, "{again}");
    }
    assert_eq!(found().await, None, "within `listen_bound`");
    w.advance(6);
    let f = found().await.expect("a finding past `listen_bound`");
    assert!(f["what"].as_str().unwrap().contains(&msgs[0]), "{f}");

    w.host.programs.lark.lock().unwrap().cards.insert(msgs[0].clone(), held);
    w.tick().await;
    assert_eq!((issue(&w, 1).await["status"].clone(), comments(&w, 1).await), (json!("ready"), vec!["go on".into()]));
    assert_eq!(found().await, None, "answered: cleared");
}

#[tokio::test]
async fn a_tap_applied_whose_answer_feishu_refuses_stands_and_is_not_applied_again() {
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?"), ("Reply", "Shall I go on?")], false).await;
    w.host.programs.fault("answer-refused", true);
    w.host.programs.fault("reply-refused", true);
    w.feed(TAPS, &tap("e1", &msgs[0], json!({"act": "comment_ready", "issue": "web#1"}), Some("go on")));
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&msgs[1]), "go on", 1));
    let t = w.tick().await;
    let heard = t.heard.iter().find(|h| h["tap"] == "e1").expect("the tap heard");
    assert!(heard["did"].is_string(), "tap applied: {heard}");
    assert!(t.notices.iter().any(|h| h["failed"] == "ack:e1"), "its answer fails, kept to try again: {:?}", t.notices);
    assert_eq!(
        (issue(&w, 1).await["status"].clone(), comments(&w, 1).await),
        (json!("ready"), vec!["go on".into()]),
        "tap applied to web#1"
    );
    assert!(w.host.programs.lark.lock().unwrap().answered.is_empty(), "tap not answered while refused");
    let reply_heard = t.heard.iter().find(|h| h["message"] == "om_m1").expect("the reply heard");
    assert!(reply_heard["did"].is_string(), "quoted reply applied: {reply_heard}");
    assert!(
        t.notices.iter().any(|h| h["failed"] == "ack:om_m1"),
        "its reply fails, kept to try again: {:?}",
        t.notices
    );
    assert_eq!(
        (issue(&w, 2).await["status"].clone(), comments(&w, 2).await),
        (json!("ready"), vec!["go on".into()]),
        "quoted reply applied to web#2"
    );
    assert!(w.replies().is_empty(), "quoted reply not replied while refused");

    // Both redelivered once Feishu answers: handled already, each comment made once.
    w.host.programs.fault("answer-refused", false);
    w.host.programs.fault("reply-refused", false);
    w.feed(TAPS, &tap("e1", &msgs[0], json!({"act": "comment_ready", "issue": "web#1"}), Some("go on")));
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&msgs[1]), "go on", 1));
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["tap"] == "e1" && h["ignored"] == "handled already"), "{:?}", t.heard);
    assert_eq!(comments(&w, 1).await, vec!["go on".to_string()], "tap applied once");
    assert_eq!(w.host.programs.lark.lock().unwrap().answered.len(), 1, "its answer sent once Feishu takes it");
    assert_eq!(comments(&w, 2).await, vec!["go on".to_string()], "quoted reply applied once");
    assert_eq!(w.replies().len(), 1, "its reply sent once Feishu takes it: {:?}", w.replies());
}

/// A tap the running daemon hears between its ticks is applied, and its card answered, at
/// once: in the wait after its first tick, before any second.
#[tokio::test]
async fn a_tap_heard_between_ticks_is_applied_and_answered_before_the_next_tick() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (w, msgs) = World::asking(&[("Go", "Shall I go on?")], false).await;
    w.app.settings_set(Some("tick_every"), Some(600)).await.unwrap();
    let stop = AtomicBool::new(false);
    let between = async {
        // Its first tick done, it waits, asleep on the clock; the tap comes then.
        w.until(async || w.clock.asleep() == 1).await;
        assert!(w.feed(TAPS, &tap("e1", &msgs[0], json!({"act": "ready", "issue": "web#1"}), None)));
        // A slice of the wait on, far short of the next tick.
        w.clock.advance(100);
        w.until(async || !w.host.programs.lark.lock().unwrap().answered.is_empty()).await;
        stop.store(true, Ordering::Relaxed);
        // Its card answered inside the hearing, it sleeps a slice before it reads the stop:
        // the clock moves once that sleep began, or the sleep starts past it and never ends.
        w.until(async || w.clock.asleep() == 1).await;
        w.clock.advance(100);
    };
    let (ran, ()) =
        tokio::time::timeout(crate::fixture::STUCK, async { tokio::join!(w.app.run(&stop, None), between) })
            .await
            .expect("the tap is heard between ticks");
    assert_eq!(ran.unwrap()["ticks"], 1, "no tick came after the one before the tap");
    assert_eq!(issue(&w, 1).await["status"], "ready");
    let (token, shown) = answered(&w);
    assert_eq!(token, "c-e1");
    assert!(shown.contains("✓ 已处理 · web#1"), "{shown}");
}
