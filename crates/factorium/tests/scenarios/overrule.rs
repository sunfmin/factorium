//! `decided D<n> --overrule`: the owner undoes a Decided record. Its issue
//! open, a comment that reaches its live worker; closed, a ready follow-up
//! that keeps the overrule as the owner's comment. `decided D<n>` reads each overrule back from
//! the issue's comments.

use serde_json::{Value, json};

use crate::fixture::{CLAUDE, World, id};

const RECORD: &str = "Decided (worker, for Felix): keep the v1 API\nOptions: A) v1  B) v2\nChose: A, because v2 is unreleased\nUndo: move the calls to v2";

/// A world whose issue web#1 holds record D1.
async fn recorded() -> World {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.app.issue_comment("web", 1, RECORD).await.unwrap();
    w
}

/// The last message of a worker's outbox.
async fn last(w: &World, wk: &Value) -> Value {
    let outbox = w.app.outbox_of(Some(id(wk))).await.unwrap();
    outbox["messages"].as_array().unwrap().last().cloned().expect("a message")
}

#[tokio::test]
async fn an_overrule_on_an_open_issue_comments_as_the_owner_and_reaches_its_live_worker() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.app.issue_comment("web", 1, RECORD).await.unwrap();
    w.advance(1);
    let said = w.app.decided_overrule("D1", "use v2: it shipped today").await.unwrap();
    assert_eq!((said["id"].clone(), said["commented"].clone()), (json!("D1"), json!("web#1")), "{said}");
    assert!(matches!(said["delivery"].as_str(), Some("submitted" | "queued")), "{said}");
    let m = last(&w, &wk).await;
    assert!(matches!(m["outcome"]["outcome"].as_str(), Some("submitted" | "queued")), "{m}");
    let shown = w.app.issue_show("web", 1).await.unwrap();
    let comment = shown["comments"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(comment["by"], "owner");
    assert_eq!(
        comment["text"],
        "Felix overrules D1: use v2: it shipped today\n\nThe decision it overrules:\n> keep the v1 API\n> Undo: move the calls to v2",
    );
    assert_eq!(comment.get("decided"), None, "an overrule is no record of its own");

    let one = w.app.decided_view(false, Some("D1")).await.unwrap();
    let at = w.app_now();
    assert_eq!(
        one["overruled"],
        json!([{ "at": at, "utc": factorium_domain::when::utc(at), "text": "use v2: it shipped today", "commented": "web#1" }]),
        "{one}"
    );
}

#[tokio::test]
async fn an_overrule_of_an_issue_waiting_for_a_person_readies_it() {
    let w = recorded().await;
    w.app.issue_wait_for_human("web", 1, "which API?").await.unwrap();
    let said = w.app.decided_overrule("1", "use v2").await.unwrap();
    assert_eq!((said["commented"].clone(), said["delivery"].clone()), (json!("web#1"), json!("none")), "{said}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], "ready");
}

#[tokio::test]
async fn an_overrule_of_a_closed_issue_files_a_ready_follow_up_that_keeps_it() {
    let w = recorded().await;
    w.app.goal_add("a page", "make it", &["web#1: the page".parse().unwrap()]).await.unwrap();
    w.app.issue_close("web", 1, "landed").await.unwrap();
    w.advance(1);
    let said = w.app.decided_overrule("D1", "use v2\nit shipped today").await.unwrap();
    assert_eq!(said, json!({ "id": "D1", "filed": "web#2", "on": "web#1" }));

    let filed = w.app.issue_show("web", 2).await.unwrap();
    assert_eq!(filed["title"], "Overrule D1: use v2");
    assert_eq!(filed["status"], "ready", "{filed}");
    assert_eq!(filed["goal"], json!({ "goal": 1, "name": "a page", "sees": "the page" }), "the same part of its goal");
    let tip = w.remote_tip("web", "proving");
    assert_eq!(
        filed["body"],
        format!(
            "Based on web origin/proving {tip}.\n\nThe owner overrules D1, a decision made in web#1, which has closed:\n\n> Decided by worker: keep the v1 API\n> Options: A) v1  B) v2\n> Chose: A, because v2 is unreleased\n> Undo: move the calls to v2\n\nThe owner's text:\n\n> use v2\n> it shipped today\n\nUndo the decision as its Undo line says, then do what the owner's text says.\n"
        )
    );
    assert_eq!(filed["decided"], json!([]), "the record quoted is no record of its own");

    // A closed issue takes no comment: the follow-up keeps the overrule.
    let closed = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(closed["comments"].as_array().unwrap().len(), 1, "{closed}");
    let comment = filed["comments"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(comment["by"], "owner");
    assert_eq!(
        comment["text"],
        "Felix overrules D1: use v2\nit shipped today\n\nIts issue had closed: this issue carries it out."
    );
    let one = w.app.decided_view(false, Some("D1")).await.unwrap();
    assert_eq!(one["overruled"][0]["filed"], "web#2", "{one}");
    assert_eq!(one["overruled"][0]["text"], "use v2\nit shipped today", "{one}");
    assert_eq!(one["overruled"][0].get("commented"), None, "{one}");
}

#[tokio::test]
async fn an_overrule_of_no_record_or_with_no_text_is_refused_and_changes_nothing() {
    let w = recorded().await;
    let none = w.app.decided_overrule("D9", "use v2").await.unwrap_err();
    assert_eq!(none.code, "no_record", "{none:?}");
    let empty = w.app.decided_overrule("D1", "  \n").await.unwrap_err();
    assert_eq!(empty.code, "no_text", "{empty:?}");
    assert!(empty.message.contains("--overrule"), "names its fix: {empty:?}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["comments"].as_array().unwrap().len(), 1);
    assert_eq!(w.app.decided_view(false, Some("D1")).await.unwrap()["overruled"], json!([]));
}

#[tokio::test]
async fn a_follow_up_filed_before_links_were_kept_is_read_from_its_title_and_body() {
    let w = recorded().await;
    w.app.issue_close("web", 1, "landed").await.unwrap();
    // As an overrule's follow-up was filed before the tracker kept what it was filed from.
    let body =
        "Based on web origin/proving abc.\n\nThe owner overrules D1, a decision made in web#1, which has closed:\n";
    w.app.issue_add("web", "Overrule D1: use v2", body, false, &[]).await.unwrap();
    w.app
        .issue_comment("web", 2, "Felix overrules D1: use v2\n\nIts issue had closed: this issue carries it out.")
        .await
        .unwrap();
    let one = w.app.decided_view(false, Some("D1")).await.unwrap();
    assert_eq!(
        (one["overruled"][0]["filed"].clone(), one["overruled"][0]["text"].clone()),
        (json!("web#2"), json!("use v2")),
        "{one}"
    );
}
