//! The follow of the owner's answers on Feishu (docs/adr/0043): each answer that acted on an
//! issue is followed on it, and replied to in its thread with who took the issue, the
//! worker's first comment, and how it ended, or that none took it; each once, across a
//! restart too.

use factorium_domain::issue::{Blocker, Wait};
use serde_json::{Value, json};

use crate::fixture::{BackendCall, MESSAGES, OWNER, TAPS, World, bounded, id, message, paused, tap};

/// [`World::asking`] web#1 alone: its card's message_id.
async fn asked(kit: bool) -> (World, String) {
    let (w, mut cards) = World::asking(&[("Go", "Shall I go on?")], kit).await;
    let card = cards.remove(0);
    (w, card)
}

/// The texts the bot replied to message `msg`, oldest first.
fn replied_to(w: &World, msg: &str) -> Vec<String> {
    w.replies().into_iter().filter(|(m, _)| m == msg).map(|(_, t)| t).collect()
}

/// Ticks until a worker holds web#`n`: it, as the CLI lists it.
async fn taken(w: &World, n: u64) -> Value {
    for _ in 0..3 {
        w.tick().await;
        let on = w.workers().await.into_iter().find(|wk| wk["number"] == n);
        if let Some(wk) = on {
            return wk;
        }
    }
    panic!("no worker took web#{n}: {:?}", w.workers().await)
}

#[tokio::test]
async fn a_quoted_reply_is_followed_to_its_worker_its_comment_and_its_landing_each_once_across_a_restart() {
    let (w, card) = asked(true).await;
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&card), "go on", 1));
    w.tick().await;
    assert!(replied_to(&w, "om_m1")[0].starts_with("已收到："), "the receipt, as before: {:?}", w.replies());
    let wk = taken(&w, 1).await;
    w.tick().await;
    let said = replied_to(&w, "om_m1");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1].starts_with("web#1 由 worker ") && said[1].contains("claude"),
        "which worker, its engine: {said:?}"
    );

    // A restart between: nothing sent twice, and the follow goes on.
    let again = w.run();
    again.tick().await.unwrap();
    again.held_ended().await;
    assert_eq!(replied_to(&w, "om_m1").len(), 2, "{:?}", w.replies());

    // Feishu refuses the reply of the worker's first comment; then the issue lands.
    w.host.programs.fault("reply-refused", true);
    again.worker_comment(id(&wk), "on it: renaming the flag first").await.unwrap();
    again.worker_comment(id(&wk), "and a second word").await.unwrap();
    again.tick().await.unwrap();
    again.held_ended().await;
    // Bounded: the reply that waits starts no sender tick after tick, which would hold a restart.
    let landed = bounded("the ticks while a reply waits", Box::pin(w.lands("web", 1, "a.txt"))).await;
    bounded("the next tick", w.tick()).await;
    assert!(!w.app.restart_held(false), "a restart waits for no reply that fails");
    let notices = w.doctor().await["notices"].clone();
    let failing: Vec<_> = notices["failing"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(failing, ["follow:om_m1/answer"], "the landing's is not tried before it: {notices}");

    w.host.programs.fault("reply-refused", false);
    w.tick().await;
    w.tick().await;
    let said = replied_to(&w, "om_m1");
    assert_eq!(said.len(), 4, "the second comment is not sent, and both go in order: {said:?}");
    assert!(said[2].contains("on it: renaming the flag first") && said[2].contains("factorium issue show web 1"));
    let short: String = landed.commit.chars().take(10).collect();
    assert!(said[3].starts_with(&format!("web#1 已落地：{short} ")), "in order: {said:?}");
    let notices = w.doctor().await["notices"].clone();
    assert_eq!(notices["follows"], json!({ "open": 0, "replies": 3 }), "{notices}");
}

/// A start takes the issue, then makes its worktree, for a minute: nothing says who took it until a
/// worker is recorded started, as its engine, account and model are not known before. One whose
/// start failed never took it.
#[tokio::test]
async fn who_took_it_is_said_once_its_worker_started_and_never_of_a_start_that_failed() {
    let (w, card) = asked(true).await;
    let (hold, mut making, release) = paused();
    let mut hold = Some(hold);
    w.host.programs.backend.on(BackendCall::Create, move |_: &str| {
        if let Some(hold) = hold.take() {
            hold();
        }
    });
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&card), "go on", 1));
    w.until(async || {
        w.tick_alone().await;
        making.try_recv().is_ok()
    })
    .await;
    let taken_by = w.app.issue_show("web", 1).await.unwrap()["worker"].clone();
    assert!(taken_by.is_string() && w.workers().await.is_empty(), "taken, not started: {taken_by}");
    w.tick_alone().await;

    // Its branch is there already: git refuses the worktree, and the next start is another worker.
    w.git(&w.dir.join("repos/web"), &["branch", "factorium/web-1-1", "main"]).unwrap();
    release.send(()).unwrap();
    assert!(bounded("its worktree failing", w.app.start_made()).await);
    w.app.tick().await.expect_err("the start failed");
    let wk = taken(&w, 1).await;
    assert_ne!(wk["worker"], taken_by);
    w.tick().await;
    let said = replied_to(&w, "om_m1");
    let short: String = wk["worker"].as_str().unwrap().chars().take(8).collect();
    assert_eq!(said.len(), 2, "the receipt, and who took it: {said:?}");
    assert!(said[1].starts_with(&format!("web#1 由 worker {short}（")) && said[1].contains("claude"), "{said:?}");
}

#[tokio::test]
async fn a_follow_kept_with_a_count_starts_after_exactly_those_events() {
    let (w, card) = asked(true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let wk = taken(&w, 1).await;
    w.app.worker_comment(id(&wk), "before the answer").await.unwrap();
    w.feed(TAPS, &tap("e1", &card, json!({"act": "comment", "issue": "web#1"}), Some("what next?")));
    w.tick().await;
    assert!(replied_to(&w, &card)[0].contains("由 worker"));

    // Same clock throughout. The old binary counted every event on web#1,
    // including the owner's comment, before the next worker comment.
    let db = rusqlite::Connection::open(&w.db).unwrap();
    let after: String = db
        .query_row("SELECT json_extract(data, '$.follow.after') FROM events WHERE kind = 'Followed'", [], |r| r.get(0))
        .unwrap();
    assert!(after.parse::<factum::Uuid>().is_ok(), "{after}");
    w.migrate(
        "UPDATE events SET data = json_remove(json_set(data, '$.follow.from',
         (SELECT count(*) FROM events e WHERE e.stream LIKE 'issue/%' AND e.seq < events.seq)),
         '$.follow.after') WHERE kind = 'Followed';
         DELETE FROM snapshots;",
    );
    let again = w.run();
    again.worker_comment(id(&wk), "after the answer").await.unwrap();
    again.tick().await.unwrap();
    again.held_ended().await;
    let said = replied_to(&w, &card);
    assert!(said.len() == 2 && said[1].contains("after the answer"), "{said:?}");
}

#[tokio::test]
async fn notices_and_follows_kept_before_each_notice_was_are_read_as_they_were() {
    let (w, card) = asked(true).await;
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&card), "go on", 1));
    w.tick().await;
    let wk = taken(&w, 1).await;
    w.tick().await;
    assert_eq!(replied_to(&w, "om_m1").len(), 2, "the receipt and who took it");

    // As a binary before this one kept them (docs/adr/0025): an ask's card by its ask alone, a
    // follow's reply by its key alone and never queued, a follow by `follow:<answer>`; no snapshot to read.
    let db = rusqlite::Connection::open(&w.db).unwrap();
    let mut changed = 0;
    for old in [
        "UPDATE events SET data = json_remove(json_set(data, '$.sent.ask', json(json_extract(data, \
         '$.sent.notice.Ask'))), '$.sent.notice') WHERE kind = 'NoticeSent' AND json_extract(data, \
         '$.sent.notice.Ask') IS NOT NULL",
        "UPDATE events SET data = json_remove(data, '$.sent.notice') WHERE kind = 'NoticeSent' AND \
         json_extract(data, '$.key') LIKE 'follow:%'",
        "DELETE FROM events WHERE kind = 'Queued' AND json_extract(data, '$.key') LIKE 'follow:%'",
        "UPDATE events SET data = json_set(data, '$.key', 'follow:' || json_extract(data, '$.key')) WHERE kind = \
         'Followed'",
    ] {
        let n = db.execute(old, []).unwrap();
        assert!(n > 0, "{old}");
        changed += n;
    }
    db.execute("DELETE FROM snapshots", []).unwrap();
    assert_eq!(changed, 4, "the card, the reply and its queueing, the follow");

    let again = w.run();
    again.tick().await.unwrap();
    again.held_ended().await;
    assert_eq!(replied_to(&w, "om_m1").len(), 2, "nothing sent twice: {:?}", w.replies());
    again.worker_comment(id(&wk), "on it").await.unwrap();
    again.tick().await.unwrap();
    again.held_ended().await;
    let said = replied_to(&w, "om_m1");
    assert!(said.len() == 3 && said[2].contains("on it"), "the follow goes on: {said:?}");
    let notices = w.doctor().await["notices"].clone();
    assert_eq!((notices["sent"].clone(), notices["follows"].clone()), (json!(1), json!({ "open": 1, "replies": 2 })));
    // The ask's card is still an ask's: a tap on it is applied.
    w.feed(TAPS, &tap("e1", &card, json!({"act": "comment", "issue": "web#1"}), Some("one more")));
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["did"].as_str().is_some_and(|d| d.contains("web#1"))), "{:?}", t.heard);
}

#[tokio::test]
async fn a_notices_snapshot_kept_before_each_notice_was_is_folded_again_from_the_events() {
    let (w, card) = asked(true).await;
    w.notices_snapshot_kept_before_each_notice_was();
    let doctor = w.doctor().await;
    assert!(doctor.get("unreadable").is_none(), "{doctor}");
    assert_eq!(doctor["notices"]["sent"], json!(1), "{doctor}");
    // The ask's card is still an ask's: a close tap on it is applied and opens no follow.
    w.feed(TAPS, &tap("e1", &card, json!({"act": "close", "issue": "web#1"}), None));
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["did"].as_str().is_some_and(|d| d.contains("web#1"))), "{:?}", t.heard);
    w.advance(40);
    w.tick().await;
    assert!(w.replies().is_empty(), "{:?}", w.replies());
    assert_eq!(w.doctor().await["notices"]["follows"], json!({ "open": 0, "replies": 0 }));
}

#[tokio::test]
async fn an_answer_no_worker_takes_within_the_bound_gets_one_not_taken_reply_with_its_status_and_waits() {
    let w = World::new();
    w.checkout("web").await;
    w.owner_set().await;
    w.app.issue_add("web", "First", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "Go", "Shall I go on?", true, &[Wait::new(Blocker::Here(1), "needs it")]).await.unwrap();
    w.tick().await;
    w.tick().await;
    let card = w.card_of(2);
    w.feed(TAPS, &tap("e1", &card, json!({"act": "ready", "issue": "web#2"}), None));
    w.tick().await;
    w.advance(20);
    w.tick().await;
    assert!(w.replies().is_empty(), "not yet: {:?}", w.replies());
    w.advance(11);
    w.tick().await;
    w.advance(30);
    w.tick().await;
    let said = replied_to(&w, &card);
    assert_eq!(said.len(), 1, "once: {said:?}");
    assert!(said[0].contains("还没有 worker 接手") && said[0].contains("ready") && said[0].contains("#1"), "{said:?}");
}

#[tokio::test]
async fn an_issue_that_waits_for_the_owner_again_gets_one_line_to_the_new_card_and_the_follow_ends() {
    let (w, card) = asked(true).await;
    w.feed(TAPS, &tap("e1", &card, json!({"act": "ready", "issue": "web#1"}), None));
    w.tick().await;
    let wk = taken(&w, 1).await;
    w.app.worker_comment(id(&wk), "the flag has two names").await.unwrap();
    w.advance(5);
    w.app.issue_wait_for_human("web", 1, "which name?").await.unwrap();
    w.tick().await;
    w.tick().await;
    let said = replied_to(&w, &card);
    assert_eq!(said.len(), 3, "taken, its comment, then the new ask: {said:?}");
    assert!(said[2].contains("又在等你回答"), "{said:?}");
    assert_ne!(w.card_of(1), card, "the new ask's card is sent as asks are");
    w.app.issue_comment("web", 1, "a worker's later word").await.unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    w.tick().await;
    assert_eq!(replied_to(&w, &card).len(), 3, "the follow ended");
}

#[tokio::test]
async fn an_overrule_that_filed_an_issue_is_followed_on_it() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let record = "Decided (worker, for Felix): parked it\nChose: wait\nUndo: unpark";
    w.app.issue_add("web", "One", record, true, &[]).await.unwrap();
    w.app.issue_close("web", 1, "done").await.unwrap();
    w.owner_set().await;
    w.tick().await;
    w.tick().await;
    let digest = w.cards().into_iter().find(|(_, c)| c.to_string().contains("D1")).expect("the digest").0;
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&digest), "do not wait", 1));
    w.tick().await;
    assert!(replied_to(&w, "om_m1")[0].contains("web#2"), "{:?}", w.replies());
    taken(&w, 2).await;
    w.tick().await;
    let said = replied_to(&w, "om_m1");
    assert!(said.len() == 2 && said[1].starts_with("web#2 由 worker "), "{said:?}");
}

#[tokio::test]
async fn a_follow_reply_that_fails_is_tried_each_tick_counted_in_doctor_and_past_its_bound_a_finding() {
    let (w, card) = asked(false).await;
    w.feed(MESSAGES, &message("om_m1", OWNER, Some(&card), "go on", 1));
    w.tick().await;
    // The owner's message recalled: Feishu refuses a reply to it.
    w.host.programs.lark.lock().unwrap().listeners.lock().unwrap().ids.remove("om_m1");
    w.advance(31);
    w.tick().await;
    let notices = w.doctor().await["notices"].clone();
    let failing: Vec<_> = notices["failing"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(failing, ["follow:om_m1/not_taken"], "{notices}");
    assert_eq!(notices["follows"], json!({ "open": 1, "replies": 0 }));
    crate::notices::fails_then_found(&w, "notice:follow:om_m1/not_taken").await;
}
