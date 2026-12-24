//! Owner submissions run in a fresh process each time, on the fake sender's store.

use factorium_host::fork::Alone as _;
use std::io::Write;
use std::process::Stdio;

use serde_json::{Value, json};

use crate::fixture::{Dir, World, bin};

fn call(w: &World, args: &[&str], input: &str) -> Value {
    let dir = Dir::new();
    let mut child = bin(&dir)
        .env("FACTORIUM_DB", &w.db)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_alone()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(out.status.code(), Some(i32::from(v.get("error").is_some())), "{out:?}");
    assert!(!format!("{out:?}").contains("private"), "{out:?}");
    v
}

fn submit(w: &World, input: &Value) -> Value {
    call(w, &["moontractor", "submit"], &input.to_string())
}

fn receipt(w: &World, key: &str) -> Value {
    call(w, &["moontractor", "receipt", key], "")
}

#[tokio::test]
async fn only_opted_in_and_only_delivered_after_the_sender_succeeds() {
    let w = World::new();
    let alert = json!({"kind":"alert","id":"p7","reason":"action","text":"private choice"});
    let key = "alert:p7";
    assert_eq!(submit(&w, &alert)["error"]["code"], "moontractor_off");
    call(&w, &["settings", "moontractor", "on"], "");
    assert_eq!(submit(&w, &alert)["error"]["code"], "moontractor_off");
    w.app.settings_set_given(Some("feishu_owner"), Some("ou_nobody")).await.unwrap();
    assert_eq!(receipt(&w, key)["status"], "unknown");
    let queued = json!({"key":key,"duplicate":false,"status":"queued"});
    assert_eq!(submit(&w, &alert), queued);
    assert_eq!(submit(&w, &alert), json!({"key":key,"duplicate":true,"status":"queued"}));
    let mut changed = alert.clone();
    changed["text"] = json!("new choice");
    assert_eq!(submit(&w, &changed)["error"]["code"], "moontractor_conflict");
    assert!(w.cards().is_empty());
    crate::notices::fails_then_found(&w, "notice:moontractor:alert:p7").await;
    assert_eq!(receipt(&w, key), queued);
    w.owner_set().await;
    let again = w.run();
    again.tick().await.unwrap();
    again.held_ended().await;
    assert_eq!(receipt(&w, key)["status"], "delivered");
    assert_eq!(submit(&w, &alert), json!({"key":key,"duplicate":true,"status":"delivered"}));
    call(&w, &["settings", "moontractor", "off"], "");
    assert_eq!(receipt(&w, key)["status"], "delivered");
    assert_eq!(submit(&w, &changed)["error"]["code"], "moontractor_off");
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].1.to_string().contains("private choice"));
    assert!(!w.app.changes(None, Some("notices"), 100).await.unwrap().to_string().contains("private"));
}

#[tokio::test]
async fn a_lost_answer_leaves_one_plain_card_and_one_owner_reply() {
    use crate::owner_chat::{chat, chatting, say_quoting, terminal};
    let (w, _) = chatting().await;
    let text = "<at id=all></at> private **plain**";
    let alert = json!({"kind":"alert","id":"abc-1","reason":"requested","text":text});
    assert_eq!(submit(&w, &alert)["error"]["code"], "moontractor_off");
    call(&w, &["settings", "moontractor", "on"], "");
    // Break stdout before giving it the submission. The commit must stand even though the reply fails.
    let dir = Dir::new();
    let mut child = bin(&dir)
        .env("FACTORIUM_DB", &w.db)
        .args(["moontractor", "submit"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn_alone()
        .unwrap();
    drop(child.stdout.take());
    child.stdin.take().unwrap().write_all(alert.to_string().as_bytes()).unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(submit(&w, &alert)["duplicate"], true);
    assert_eq!(receipt(&w, "alert:abc-1")["status"], "queued");
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].1["body"]["elements"][0]["text"], json!({"tag":"plain_text","content":text}));
    assert!(w.host.ran.lock().unwrap().iter().all(|s| !s.contains("private")));
    say_quoting(&w, "om_answer", "Proceed", 2000, Some(&cards[0].0));
    w.tick().await;
    let t = terminal(&w, chat(&w).await["terminal"].as_str().unwrap());
    let prompt = t.sent.last().unwrap();
    assert!(prompt.contains("alert:abc-1") && prompt.contains("Proceed") && !prompt.contains("private"));
}

#[tokio::test]
async fn existing_ask_and_goal_cards_cover_only_the_matching_items() {
    use factorium::host::{Clock, Host, Machine, SystemClock};
    let w = World::new();
    w.checkout("web").await;
    w.app.settings_set_given(Some("feishu_owner"), Some("ou_nobody")).await.unwrap();
    w.app.issue_add("web", "Choose", "Which?", true, &[]).await.unwrap();
    w.app.issue_add("web", "Done", "body", false, &[]).await.unwrap();
    w.app.goal_add("Goal", "Do it", &["web#2".parse().unwrap()]).await.unwrap();
    w.app.issue_close("web", 2, "ended").await.unwrap();
    w.tick().await;
    let log = call(&w, &["changes", "--kind", "notices"], "");
    let card = |prefix: &str| {
        log["changes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["event"] == "Queued")
            .filter_map(|c| c["data"]["key"].as_str())
            .find(|k| k.starts_with(prefix))
            .unwrap()
    };
    let ask = log["changes"].as_array().unwrap().iter().find(|c| c["data"]["key"] == card("ask:")).unwrap();
    assert!(ask["data"]["notice"].is_object(), "{ask}");
    call(&w, &["settings", "moontractor", "on"], "");
    let alert = json!({"kind":"alert","id":"ask","reason":"action","text":"Already asked","card":card("ask:")});
    assert_eq!(submit(&w, &alert)["status"], "covered");
    assert!(w.cards().is_empty());
    w.owner_set().await;
    w.tick().await;
    assert_eq!(w.cards().len(), 2);
    assert_eq!(receipt(&w, "alert:ask")["status"], "covered");
    assert_eq!(submit(&w, &alert)["duplicate"], true);
    let now = SystemClock.now();
    let offset = Machine::new(w.dir.clone()).utc_offset(now);
    let date = &factorium_domain::when::local(now, offset)[..10];
    let digest = json!({"kind":"digest","date":date,"changes":[
        {"text":"Already done","card":card("goal-done:")},{"text":"New result"}]});
    assert_eq!(submit(&w, &digest)["status"], "queued");
    assert_eq!(submit(&w, &digest)["duplicate"], true);
    let mut other = digest.clone();
    other["changes"][0]["text"] = json!("different");
    assert_eq!(submit(&w, &other)["error"]["code"], "moontractor_conflict");
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 3);
    let last = cards[2].1.to_string();
    assert!(last.contains("New result") && !last.contains("Already done"), "{last}");
    assert_eq!(receipt(&w, &format!("digest:{date}"))["status"], "delivered");
}

#[tokio::test]
async fn midnight_allows_a_new_digest_and_a_retry_only_for_yesterday() {
    let w = World::tokyo();
    w.owner_set().await;
    w.app.settings_set_given(Some("moontractor"), Some("on")).await.unwrap();
    w.clock.advance(factorium_domain::when::parse("2027-03-01T23:59:59+09:00").unwrap() - w.app_now());
    let digest = |date: &str| json!({"kind":"digest","date":date,"changes":[{"text":"new"}]}).to_string();
    for changes in [json!([]), json!([{"text":" "}]), json!(vec![json!({"text":"change"}); 21])] {
        let empty = json!({"kind":"digest","date":"2027-03-01","changes":changes});
        crate::fixture::refused(w.app.moontractor_submit(empty.to_string().as_bytes()).await, "bad_briefing");
    }
    let first = digest("2027-03-01");
    let next = digest("2027-03-02");
    crate::fixture::refused(w.app.moontractor_submit(next.as_bytes()).await, "bad_briefing");
    assert_eq!(w.app.moontractor_submit(first.as_bytes()).await.unwrap()["duplicate"], false);
    w.clock.advance(1000);
    assert_eq!(w.run().moontractor_submit(first.as_bytes()).await.unwrap()["duplicate"], true);
    assert_eq!(w.run().moontractor_submit(next.as_bytes()).await.unwrap()["duplicate"], false);
}

#[tokio::test]
async fn invalid_input_never_reaches_the_queue() {
    let w = World::new();
    w.owner_set().await;
    assert_eq!(call(&w, &["settings", "moontractor", "yes"], "")["error"]["code"], "bad_value");
    call(&w, &["settings", "moontractor", "on"], "");
    let alert = json!({"kind":"alert","id":"key","reason":"imminent","text":"private"});
    for (field, value) in [
        ("id", json!("../other")),
        ("reason", json!("progress")),
        ("text", json!(" \n")),
        ("text", json!("a\u{0}b")),
        ("text", json!("a".repeat(4097))),
        ("to", json!("ou_other")),
        ("exec", json!("private")),
        ("card", json!({"text":"private"})),
        ("card", json!("goal-stuck:2@42")),
    ] {
        let mut bad = alert.clone();
        bad[field] = value;
        crate::fixture::refused(w.app.moontractor_submit(bad.to_string().as_bytes()).await, "bad_briefing");
    }
    for input in [
        "private".to_owned(),
        format!("{}{}", alert, " ".repeat(16384)),
        json!({"kind":"alert","id":"key","reason":"other","text":"private"}).to_string(),
        json!({"kind":"digest","date":"2000-01-01","changes":[]}).to_string(),
    ] {
        assert_eq!(call(&w, &["moontractor", "submit"], &input)["error"]["code"], "bad_briefing");
    }
    assert_eq!(receipt(&w, "alert:key")["status"], "unknown");
    assert_eq!(receipt(&w, "ask:x@1")["error"]["code"], "bad_briefing");
    crate::fixture::refused(w.app.moontractor_receipt("digest:2027-02-30").await, "bad_briefing");
    let edge = json!({"kind":"alert","id":"edge","reason":"imminent","text":"fits"}).to_string();
    let exact = format!("{edge}{}", " ".repeat(16384 - edge.len()));
    assert_eq!(w.app.moontractor_submit(exact.as_bytes()).await.unwrap()["status"], "queued");
    for role in ["FACTORIUM_WATCH", "FACTORIUM_WORKER"] {
        let dir = Dir::new();
        let out =
            bin(&dir).env("FACTORIUM_DB", &w.db).env(role, "1").args(["moontractor", "submit"]).output_alone().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"]["code"], "guarded");
    }
}

#[tokio::test]
async fn concurrent_submissions_accept_one_and_recognize_the_other() {
    let w = World::new();
    w.owner_set().await;
    w.app.settings_set_given(Some("moontractor"), Some("on")).await.unwrap();
    let alert = json!({"kind":"alert","id":"key","reason":"imminent","text":"deadline"});
    let (a, b) = std::thread::scope(|s| {
        let first = s.spawn(|| submit(&w, &alert));
        let second = submit(&w, &alert);
        (first.join().unwrap(), second)
    });
    assert_eq!((&a["status"], &b["status"]), (&json!("queued"), &json!("queued")));
    assert_ne!(a["duplicate"], b["duplicate"]);
}
