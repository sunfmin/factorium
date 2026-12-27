//! Notices to the owner on Feishu (docs/adr/0040): each ask and human item
//! sent once as a card through the stand-in `lark-cli`, the Decided records
//! in a daily digest, each ask's card replaced as it settles, and what fails
//! a finding past `notice_bound`.

use serde_json::{Value, json};

use crate::fixture::{CLAUDE, OWNER, World, bounded, id, paused, refused};

/// Every act a card may carry.
const ACTS: [&str; 7] = ["ready", "close", "comment_ready", "comment", "refile", "overrule", "choose"];

/// The `lark-cli` commands run that send or replace a card, oldest first: not the listeners
/// nor their listings of the owner's chat.
fn lark_runs(w: &World) -> Vec<String> {
    let ran = w.host.ran.lock().unwrap();
    let sends = |r: &&String| r.starts_with("lark-cli im +messages-send") || r.starts_with("lark-cli api PATCH");
    ran.iter().filter(sends).cloned().collect()
}

/// Every value of a callback in `v`, wherever it is in the card.
fn acts(v: &Value) -> Vec<Value> {
    let mut found = Vec::new();
    match v {
        Value::Object(o) => {
            if let Some(Value::Array(bs)) = o.get("behaviors") {
                found.extend(bs.iter().map(|b| b["value"].clone()));
            }
            for (k, x) in o {
                if k != "behaviors" {
                    found.extend(acts(x));
                }
            }
        }
        Value::Array(a) => found.extend(a.iter().flat_map(acts)),
        _ => {}
    }
    found
}

/// Every text a card shows, as one string.
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            o.iter().filter(|(k, _)| *k != "behaviors").map(|(_, x)| text(x)).collect::<Vec<_>>().join("\n")
        }
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Each act is one of [`ACTS`] and names an issue or a record.
fn acts_named(card: &Value) {
    for v in acts(card) {
        assert!(ACTS.contains(&v["act"].as_str().unwrap_or_default()), "{v}");
        assert!(v["issue"].is_string() != v["decided"].is_string(), "one issue or one record: {v}");
    }
}

#[tokio::test]
async fn with_no_owner_set_nothing_is_sent_and_doctor_says_why() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.app.issue_add("web", "Pick one", "Which name?", true, &[]).await.unwrap();
    let t = w.tick().await;
    assert!(t.notices.is_empty() && lark_runs(&w).is_empty(), "{:?}", t.notices);
    let notices = w.doctor().await["notices"].clone();
    assert_eq!(notices["to"], Value::Null);
    assert!(notices["why"].as_str().unwrap().contains("feishu_owner is not set"), "{notices}");
}

#[tokio::test]
async fn the_settings_take_an_open_id_and_a_time_of_day_and_refuse_others() {
    let w = World::tokyo();
    refused(w.app.settings_set_given(Some("feishu_owner"), Some("felix")).await, "bad_value");
    refused(w.app.settings_set_given(Some("digest_at"), Some("25:00")).await, "bad_value");
    refused(w.app.settings_set_given(Some("tick_every"), Some("soon")).await, "bad_value");
    let at = w.app.settings_set_given(Some("digest_at"), None).await.unwrap();
    assert_eq!((at["value"].clone(), at["unit"].clone()), (json!("08:30"), json!("text")), "its default");
    let set = w.app.settings_set_given(Some("digest_at"), Some("07:15")).await.unwrap();
    assert_eq!(set["value"], "07:15");
    w.owner_set().await;
    let all = w.app.settings_set_given(None, None).await.unwrap();
    assert!(all.as_array().unwrap().iter().any(|s| s["name"] == "feishu_owner" && s["value"] == OWNER), "{all}");
    let unset = w.app.settings_set_given(Some("feishu_owner"), Some("")).await.unwrap();
    assert_eq!(unset["value"], Value::Null, "an empty value unsets it");
    let n = w.app.settings_set_given(Some("notice_bound"), Some("60")).await.unwrap();
    assert_eq!(n["value"], 60);
}

#[tokio::test]
async fn an_ask_is_sent_once_as_a_card_and_a_restart_sends_it_no_second_time() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.owner_set().await;
    w.app.issue_add("web", "Name it", "Based on proving 1a2b.\n\nWhat do we call the flag?", true, &[]).await.unwrap();
    let t = w.tick().await;
    let sent: Vec<_> = t.notices.iter().filter(|n| n["sent"].is_string()).collect();
    assert_eq!(sent.len(), 1, "{:?}", t.notices);
    let cards = w.cards();
    let (id, card) = &cards[0];
    assert_eq!(sent[0]["message_id"], id.as_str());
    assert_eq!(card["config"]["update_multi"], true);
    assert_eq!(card["schema"], "2.0");
    assert!(card["header"]["title"]["content"].as_str().unwrap().contains("web#1"), "{card}");
    assert_eq!(card["header"]["subtitle"]["content"], "Name it");
    assert!(text(card).contains("What do we call the flag?"), "the question: {card}");
    let values = acts(card);
    let issue = json!("web#1");
    for act in ["ready", "close", "comment_ready"] {
        assert!(values.iter().any(|v| v["act"] == act && v["issue"] == issue), "{act}: {values:?}");
    }
    acts_named(card);
    let run = &lark_runs(&w)[0];
    assert!(run.contains(&format!("--user-id {OWNER}")) && run.contains("--idempotency-key "), "{run}");
    w.tick().await;
    let again = w.run();
    again.tick().await.unwrap();
    again.held_ended().await;
    assert_eq!(lark_runs(&w).len(), 1, "sent once, across a restart: {:?}", lark_runs(&w));
    assert_eq!(w.doctor().await["notices"]["sent"], 1);
}

/// The ask web#1, its send to Feishu taken and its answer held until the sender returned is
/// sent; the call takes 6 s of the world's clock.
async fn ask_held() -> (World, std::sync::mpsc::Sender<()>) {
    let w = World::tokyo();
    w.checkout("web").await;
    w.kit().await;
    w.owner_set().await;
    let (hold, starts, end) = paused();
    let clock = w.clock.clone();
    w.host.programs.lark.lock().unwrap().during = Some(Box::new(move || {
        hold();
        clock.advance(6_000);
    }));
    w.app.issue_add("web", "Name it", "What do we call the flag?", true, &[]).await.unwrap();
    let t = bounded("a tick", w.tick_alone()).await;
    assert!(!t.notices.iter().any(|n| n["sent"].is_string()), "the tick sends nothing itself: {:?}", t.notices);
    bounded("the send beside the ticks", starts).await.unwrap();
    assert_eq!(w.cards().len(), 1, "Feishu took it");
    assert_eq!(w.doctor().await["notices"]["sent"], 0, "its answer not come");
    (w, end)
}

#[tokio::test]
async fn a_lark_cli_that_does_not_answer_holds_no_tick_and_its_notice_is_sent_once_it_answers() {
    let (w, end) = ask_held().await;
    w.app.issue_add("web", "Go", "Based on proving 1a2b.\n\nRename the flag.", false, &[]).await.unwrap();
    let mut started = None;
    for _ in 0..3 {
        let t = bounded("a tick while Feishu does not answer", w.tick_starts()).await;
        assert!(!t.notices.iter().any(|n| n["sent"].is_string()), "{:?}", t.notices);
        started = started.or(t.started);
    }
    assert!(started.is_some(), "a worker starts while Feishu does not answer");
    let what = w.holds_a_swap().await;
    assert!(what.contains("the notices to the owner on Feishu"), "{what}");
    assert_eq!(lark_runs(&w).len(), 1, "one sender at a time: {:?}", lark_runs(&w));

    end.send(()).unwrap();
    bounded("the sender's end", w.app.held_ended()).await;
    let t = w.tick().await;
    let ask = |k: &Value| k.as_str().is_some_and(|k| k.starts_with("ask:web#1@"));
    let sent: Vec<_> = t.notices.iter().filter(|n| ask(&n["sent"])).collect();
    assert_eq!(sent.len(), 1, "{:?}", t.notices);
    let slow = t.notices.iter().find(|n| n["slow"].is_string()).expect("the slow call logged");
    assert!(ask(&slow["slow"]) && slow["ms"] == 6_000, "{slow}");
    assert_eq!(w.doctor().await["notices"]["sent"], 1);
    w.tick().await;
    assert_eq!((w.cards().len(), lark_runs(&w).len()), (1, 1), "sent once: {:?}", lark_runs(&w));
}

#[tokio::test]
async fn a_daemon_that_restarts_between_a_send_and_its_record_sends_no_second_message() {
    let (w, end) = ask_held().await;
    // The daemon that sent it is gone before it recorded the send; the next sends it again.
    let again = w.run();
    again.tick().await.unwrap();
    bounded("the next daemon's sender", again.held_ended()).await;
    let runs = lark_runs(&w);
    assert_eq!(runs.len(), 2, "sent again, its answer unrecorded: {runs:?}");
    let key = |r: &str| r.split("--idempotency-key ").nth(1).map(str::to_string);
    assert_eq!(key(&runs[0]), key(&runs[1]), "under the same key: {runs:?}");
    assert_eq!(w.cards().len(), 1, "no second message");
    assert_eq!(w.doctor().await["notices"]["sent"], 1);

    // The first's answer, late: it records nothing more, and nothing is sent again.
    end.send(()).unwrap();
    bounded("the first daemon's sender", w.app.held_ended()).await;
    again.tick().await.unwrap();
    bounded("the next daemon's sender", again.held_ended()).await;
    assert_eq!((w.cards().len(), lark_runs(&w).len()), (1, 2), "{:?}", lark_runs(&w));
    assert_eq!(w.doctor().await["notices"]["sent"], 1);
}

#[tokio::test]
async fn an_ask_s_card_is_replaced_as_it_settles_its_panel_collapsed_with_the_acts_of_now() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.owner_set().await;
    w.app.issue_add("web", "Pick", "Keep it? A) keep the flag  B) drop it", true, &[]).await.unwrap();
    w.tick().await;
    let (msg, card) = w.cards()[0].clone();
    let choices: Vec<Value> = acts(&card).into_iter().filter(|v| v["act"] == "choose").collect();
    assert_eq!(
        choices,
        [
            json!({"act": "choose", "issue": "web#1", "option": "A"}),
            json!({"act": "choose", "issue": "web#1", "option": "B"})
        ]
    );
    assert!(!acts(&card).iter().any(|v| v["act"] == "ready"), "an option is the doing");

    w.app.issue_ready("web", 1).await.unwrap();
    w.tick().await;
    let now = w.host.programs.lark.lock().unwrap().cards[&msg].clone();
    assert_eq!(now["header"]["template"], "grey");
    assert!(now["header"]["title"]["content"].as_str().unwrap().starts_with("✓ 已处理 · web#1："), "{now}");
    assert!(now["header"]["subtitle"]["content"].as_str().unwrap().starts_with("owner · "), "by whom and when: {now}");
    let panel = &now["body"]["elements"][0];
    assert_eq!((panel["tag"].clone(), panel["expanded"].clone()), (json!("collapsible_panel"), json!(false)));
    assert_eq!(panel["header"]["title"]["content"], "原问题 · 改主意");
    assert!(text(panel).contains("Keep it?"), "the ask itself: {panel}");
    let open: Vec<_> = acts(&now).into_iter().map(|v| v["act"].clone()).collect();
    assert_eq!(open, [json!("close"), json!("comment")], "an open issue's acts");
    acts_named(&now);
    w.tick().await;
    assert_eq!(w.host.programs.lark.lock().unwrap().shown.len(), 2, "replaced once while its outcome stands");

    w.app.issue_close("web", 1, "not needed").await.unwrap();
    w.tick().await;
    let closed = w.host.programs.lark.lock().unwrap().cards[&msg].clone();
    assert!(text(&closed).contains("not needed"), "{closed}");
    let acts_now: Vec<_> = acts(&closed).into_iter().map(|v| v["act"].clone()).collect();
    assert_eq!(acts_now, [json!("refile"), json!("refile")], "a closed issue's: the button and its optional text");
}

#[tokio::test]
async fn an_ask_that_waits_again_gets_a_card_of_its_own_and_the_first_says_so() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.owner_set().await;
    w.app.issue_add("web", "Pick", "Which?", true, &[]).await.unwrap();
    w.tick().await;
    w.app.issue_ready("web", 1).await.unwrap();
    w.advance(1);
    w.app.issue_wait_for_human("web", 1, "still unsure").await.unwrap();
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 2, "a new card for the new wait");
    let first = &cards[0].1;
    assert!(first["header"]["title"]["content"].as_str().unwrap().contains("又在等你"), "{first}");
    assert!(acts(first).is_empty(), "its acts are the new card's");
    assert!(text(&cards[1].1).contains("still unsure"), "the new card says why");
}

#[tokio::test]
async fn the_digest_is_sent_once_a_day_holding_exactly_the_records_since_the_last() {
    let w = World::tokyo();
    w.checkout("web").await;
    let labeled = "Decided (worker, for Felix): KEEP only sampled\nOptions: A) every survivor  B) sampled only\n\
                   Chose: B, because the rest were never judged\nUndo: revert it";
    let bare = "Decided (watch, for Felix): parked it\nOptions: wait, or not\nChose: wait\nUndo: unpark";
    w.app.issue_add("web", "One", labeled, false, &[]).await.unwrap();
    w.app.issue_add("web", "Two", bare, false, &[]).await.unwrap();
    w.owner_set().await;
    // The clock reads 17:00 at +09:00: today's 08:30 passed, so the first digest goes now.
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["parts"] == 1), "{:?}", t.notices);
    let cards = w.cards();
    assert_eq!(cards.len(), 1);
    let digest = &cards[0].1;
    assert!(digest["header"]["title"]["content"].as_str().unwrap().contains("(1/1)"), "{digest}");
    let shown = text(digest);
    assert!(shown.contains("D1") && shown.contains("D2") && shown.contains("web#1"), "{shown}");
    assert!(shown.contains("✓ AI 已选") && shown.contains("B) sampled only"), "the chosen one, marked: {shown}");
    let values = acts(digest);
    let chooses: Vec<_> = values.iter().filter(|v| v["act"] == "choose").collect();
    assert_eq!(chooses, [&json!({"act": "choose", "decided": "D1", "option": "A"})], "a button but for the chosen");
    for d in ["D1", "D2"] {
        assert!(values.contains(&json!({"act": "overrule", "decided": d})), "{d}'s form: {values:?}");
    }
    acts_named(digest);

    w.advance(60);
    w.tick().await;
    assert_eq!(w.cards().len(), 1, "once a day");
    w.app.issue_add("web", "Three", "Decided (worker, for Felix): third\nChose: it", false, &[]).await.unwrap();
    // To 08:30 the next day, local: 15.5 h on.
    w.advance(14 * 60 + 29);
    w.tick().await;
    assert_eq!(w.cards().len(), 1, "not before its time");
    w.advance(1);
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 2);
    let next = text(&cards[1].1);
    assert!(next.contains("D3") && !next.contains("D1") && !next.contains("D2"), "only those since: {next}");
    let d = w.doctor().await["notices"].clone();
    assert_eq!(d["last_digest"]["parts"], 1, "{d}");
    assert!(d["next_digest"].as_str().unwrap().ends_with("23:30:00Z"), "08:30 at +09:00: {d}");
}

#[tokio::test]
async fn a_big_digest_is_split_into_cards() {
    let w = World::tokyo();
    w.checkout("web").await;
    let body: String = (1..=20).map(|i| format!("Decided (worker, for Felix): choice {i}\nChose: it\n\n")).collect();
    w.app.issue_add("web", "Many", &body, false, &[]).await.unwrap();
    w.owner_set().await;
    w.tick().await;
    let cards = w.cards();
    assert_eq!(cards.len(), 2, "15 a card");
    assert!(cards[1].1["header"]["title"]["content"].as_str().unwrap().contains("(2/2)"));
}

#[tokio::test]
async fn a_human_item_of_a_report_is_sent_once() {
    let w = World::tokyo();
    let wk = w.working(CLAUDE, "t").await;
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(&wk), "which API version?").await.unwrap();
    w.watch_session(false);
    w.advance(5);
    w.tick().await;
    w.app.watch_report("The account ran out.", Some("buy more Codex credit")).await.unwrap();
    w.owner_set().await;
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["sent"].as_str().is_some_and(|k| k.starts_with("human:"))), "{:?}", t.notices);
    let human: Vec<_> = w.cards().into_iter().filter(|(_, c)| text(c).contains("buy more Codex credit")).collect();
    assert_eq!(human.len(), 1);
    assert!(acts(&human[0].1).is_empty(), "it names no issue: no act");
    w.tick().await;
    assert_eq!(w.cards().iter().filter(|(_, c)| text(c).contains("buy more Codex credit")).count(), 1);

    // As a binary before each notice was kept (docs/adr/0025): its send by its key alone, never
    // queued. It is read as a human item's card still, and not sent again.
    w.human_notices_kept_before_each_notice_was();
    w.tick().await;
    assert_eq!(w.cards().iter().filter(|(_, c)| text(c).contains("buy more Codex credit")).count(), 1);
    assert_eq!(w.doctor().await["notices"]["sent"], json!(1), "a card, as it was");
}

/// How many times the failing notice whose key opens with `key` was tried, if one fails.
async fn tries(w: &World, key: &str) -> Option<u64> {
    let failing = w.doctor().await["notices"]["failing"].clone();
    failing.as_object()?.iter().find(|(k, _)| k.starts_with(key)).and_then(|(_, f)| f["tries"].as_u64())
}

/// The findings whose key opens with `key`.
async fn found(w: &World, key: &str) -> Vec<Value> {
    w.findings().await.into_iter().filter(|f| f["key"].as_str().unwrap().starts_with(key)).collect()
}

/// What every kind of notice keeps (a card, a tell, a follow's reply, the owner chat's reply):
/// one whose send fails, from the next tick on, is tried once each tick, and past `notice_bound`
/// is a finding, its key opening with `finding` (`notice:<the notice's key>`).
pub(crate) async fn fails_then_found(w: &World, finding: &str) {
    let key = finding.strip_prefix("notice:").unwrap();
    w.tick().await;
    let notices = w.doctor().await["notices"].clone();
    let first = tries(w, key).await.unwrap_or_else(|| panic!("{key} fails: {notices}"));
    assert!(found(w, finding).await.is_empty(), "not yet");
    w.advance(10);
    w.tick().await;
    assert_eq!(tries(w, key).await, Some(first + 1), "tried once a tick");
    w.advance(25);
    w.tick().await;
    let found = found(w, finding).await;
    assert_eq!(found.len(), 1, "past its bound: {found:?}");
    assert!(found[0]["what"].as_str().unwrap().contains("lark-cli answered"), "{found:?}");
}

#[tokio::test]
async fn a_send_that_fails_is_tried_each_tick_and_past_its_bound_is_a_finding() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.app.settings_set_given(Some("feishu_owner"), Some("ou_nobody")).await.unwrap();
    w.app.issue_add("web", "Pick", "Which?", true, &[]).await.unwrap();
    fails_then_found(&w, "notice:ask:web#1@").await;
    assert_eq!(lark_runs(&w).len(), 3, "once a tick");
    let failure = &found(&w, "notice:ask:").await[0];
    assert!(failure["what"].as_str().unwrap().contains("99992351"), "lark-cli's answer");
    let watch = w.app.watch_next().await.unwrap();
    assert!(watch["episodes"][failure["key"].as_str().unwrap()].is_object(), "the watch saw the failure: {watch}");
    w.owner_set().await;
    w.tick().await;
    assert!(w.findings().await.iter().all(|f| !f["key"].as_str().unwrap().starts_with("notice:")), "sent: cleared");
}

#[tokio::test]
async fn a_replacement_that_fails_is_tried_again() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.owner_set().await;
    w.app.issue_add("web", "Pick", "Which?", true, &[]).await.unwrap();
    w.tick().await;
    // The card is gone from Feishu: its replacement is refused.
    let msg = w.cards()[0].0.clone();
    let card = w.host.programs.lark.lock().unwrap().cards.remove(&msg).unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["failed"].as_str().is_some_and(|k| k.ends_with(" settled"))), "{:?}", t.notices);
    w.host.programs.lark.lock().unwrap().cards.insert(msg.clone(), card);
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["settled"].is_string()), "{:?}", t.notices);
    assert!(w.doctor().await["notices"]["failing"].as_object().unwrap().is_empty());
}

#[tokio::test]
async fn a_digest_card_is_replaced_at_each_overrule_of_a_record_on_it() {
    let w = World::tokyo();
    w.checkout("web").await;
    let labeled = "Decided (worker, for Felix): KEEP only sampled\nOptions: A) every survivor  B) sampled only\n\
                   Chose: B, because the rest were never judged\nUndo: revert it";
    w.app.issue_add("web", "One", labeled, false, &[]).await.unwrap();
    w.app
        .issue_add("web", "Two", "Decided (watch, for Felix): parked it\nChose: wait\nUndo: unpark", false, &[])
        .await
        .unwrap();
    w.owner_set().await;
    w.tick().await;
    let (msg, _) = w.cards()[0].clone();
    let shown = || w.host.programs.lark.lock().unwrap().cards[&msg].clone();

    w.app.decided_overrule("D1", "every survivor, after all").await.unwrap();
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["marked"].is_string()), "{:?}", t.notices);
    let card = shown();
    let t1 = text(&card);
    assert!(t1.contains("已推翻</font> **D1**") && !t1.contains("已推翻</font> **D2**"), "{t1}");
    assert!(t1.contains("再推翻"), "it offers another overrule: {t1}");
    assert!(!acts(&card).iter().any(|v| v["act"] == "choose"), "an overruled record's options are no buttons");
    acts_named(&card);
    w.tick().await;
    assert_eq!(w.host.programs.lark.lock().unwrap().shown.len(), 2, "replaced once while its overrules stand");

    // Its issue closed: the overrule files a follow-up, and the card marks it too.
    w.app.issue_close("web", 2, "done").await.unwrap();
    w.app.decided_overrule("D2", "do not wait").await.unwrap();
    w.tick().await;
    let t2 = text(&shown());
    assert!(t2.contains("已推翻</font> **D1**") && t2.contains("已推翻</font> **D2**"), "{t2}");
}

#[tokio::test]
async fn an_overrule_comment_on_another_issue_overrules_the_record_neither_in_doctor_nor_on_the_digest() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.app
        .issue_add("web", "One", "Decided (worker, for Felix): kept v1\nChose: v1\nUndo: use v2", false, &[])
        .await
        .unwrap();
    w.app.issue_add("web", "Two", "body", false, &[]).await.unwrap();
    w.owner_set().await;
    w.tick().await;
    let (msg, _) = w.cards()[0].clone();

    // Written by hand on web#2, not D1's issue nor a follow-up filed for it.
    w.app.issue_comment("web", 2, "Felix overrules D1: use v2").await.unwrap();
    let t = w.tick().await;
    let card = text(&w.host.programs.lark.lock().unwrap().cards[&msg].clone());
    let doctor = w.app.decided_view(false, Some("D1")).await.unwrap();
    assert_eq!(
        (doctor["overruled"].clone(), card.contains("已推翻")),
        (json!([]), false),
        "doctor and the digest agree: {doctor} {card} {:?}",
        t.notices
    );
}

/// Seen 2026-12-18 after a reboot: `round: null` with episodes open did not say the watch was
/// down; doctor says it in plain words, and the owner is told past the bound.
#[tokio::test]
async fn a_watch_not_running_is_said_by_doctor_and_told_the_owner_once() {
    let w = World::tokyo();
    let wk = w.working(CLAUDE, "t").await;
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(&wk), "which API version?").await.unwrap();
    w.owner_set().await;
    let watch = w.app.doctor().await.unwrap()["watch"]["terminal"].as_str().expect("the watch runs").to_string();
    // Its harness falls back to the shell, and every session it is given anew opens there.
    w.set_screen(&watch, &[crate::fixture::SHELL]);
    *w.host.programs.backend.opens_at_shell.lock().unwrap() = true;
    w.advance(5);
    w.tick().await;
    let since = w.app_now();
    let said = w.app.doctor().await.unwrap()["watch"]["not_running"].as_str().unwrap_or_default().to_string();
    assert!(said.starts_with("the watch is not running since ") && said.contains("shell's"), "{said}");
    assert!(!w.cards().iter().any(|(_, c)| text(c).contains("shell's")), "not before the bound");
    for _ in 0..3 {
        w.advance(5);
        w.tick().await;
    }
    let told: Vec<_> = w.cards().into_iter().filter(|(_, c)| text(c).contains("shell's")).collect();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    let still = w.app.doctor().await.unwrap()["watch"]["not_running"].clone();
    assert!(still.as_str().unwrap().contains(&factorium_domain::when::utc(since)), "since the first look: {still}");
}
