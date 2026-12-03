//! A worker that meets a defect an open issue already covers waits on it
//! instead of filing another (docs/adr/0047-a-worker-meeting-an-open-issue-s-defect-waits-on-it.md):
//! `worker file` refuses `maybe_duplicate`, listing the open issues other
//! workers filed on that checkout within `duplicate_window`.

use serde_json::json;

use factorium::{Distinct, Filing};

use crate::fixture::{World, refused};

/// The issue the tick started, if any.
fn started(t: &factorium::Tick) -> Option<String> {
    t.started.as_ref().map(|s| s["issue"].as_str().unwrap().to_string())
}

/// Checkouts `web`, `docs` and `lib`, a kit, and a worker on web#1 and on
/// docs#1: answers their ids.
async fn two_workers(w: &World) -> (factum::Uuid, factum::Uuid) {
    for c in ["web", "docs", "lib"] {
        w.checkout(c).await;
    }
    w.kit().await;
    w.app.issue_add("web", "bump lib", "body", false, &[]).await.unwrap();
    w.app.issue_add("docs", "bump lib", "body", false, &[]).await.unwrap();
    assert_eq!(started(&w.tick().await).as_deref(), Some("docs#1"));
    assert_eq!(started(&w.tick().await).as_deref(), Some("web#1"));
    let id = |v: &serde_json::Value| crate::fixture::id(v);
    (id(&w.worker_on("web", 1).await), id(&w.worker_on("docs", 1).await))
}

fn texts(c: &[serde_json::Value]) -> Vec<String> {
    c.iter().map(|c| c["text"].as_str().unwrap().to_string()).collect()
}

/// Two workers of two checkouts file the same follow-up on a third, one
/// after the other: the second is refused with the first listed, and
/// waiting on it leaves one issue, a block on it, and the comment.
#[tokio::test]
async fn a_second_worker_meeting_the_same_defect_waits_on_the_first_issue() {
    let w = World::new();
    let (web, docs) = two_workers(&w).await;
    w.app
        .worker_file(web, "lib", "Cargo.toml templates", "cargo fails on lib f63040c", Default::default())
        .await
        .unwrap();

    let again = w.app.worker_file(docs, "lib", "templates break cargo", "the same errors", Default::default()).await;
    let r = again.unwrap_err();
    assert_eq!(r.code, "maybe_duplicate", "{r}");
    for said in ["lib#1", "Cargo.toml templates", "web#1", "cargo fails on lib f63040c", "--same-as", "--distinct-from"]
    {
        assert!(r.message.contains(said), "{said} not in: {}", r.message);
    }

    let waits = w.app.worker_same_as(docs, "lib", 1, "templates break cargo", "the same errors").await.unwrap();
    assert_eq!(waits["blocked_across"], json!(["lib#1"]));
    let open: Vec<_> = w.app.issue_list(Some("lib"), true).await.unwrap().as_array().unwrap().clone();
    assert_eq!(open.len(), 1, "one issue on lib: {open:?}");
    let on_lib = texts(&w.comments("lib", 1).await);
    assert_eq!(on_lib[1], "also seen at docs#1: templates break cargo\n\nthe same errors");
    assert!(
        texts(&w.comments("docs", 1).await)
            .contains(&"waits on lib#1 instead of filing \"templates break cargo\"".to_string())
    );

    refused(w.app.worker_same_as(docs, "lib", 9, "x", "y").await, "no_issue");
}

/// Filing with each listed issue named distinct, each with its why, files
/// as before and keeps the whys on the new issue; one left unnamed, or
/// named without a why, is refused; issues filed from the filer's own
/// issue, and those older than `duplicate_window`, are not listed.
#[tokio::test]
async fn naming_each_listed_issue_distinct_files_and_keeps_the_whys() {
    let w = World::new();
    let (web, docs) = two_workers(&w).await;
    w.app.worker_file(web, "lib", "first", "body", Default::default()).await.unwrap();
    w.app.worker_file(web, "lib", "second", "its own filings are not listed", Default::default()).await.unwrap();

    let one = [Distinct { number: 1, why: "another crate".into() }];
    refused(
        w.app.worker_file(docs, "lib", "mine", "body", Filing { distinct: &one, ..Default::default() }).await,
        "maybe_duplicate",
    );
    let blank = [Distinct { number: 1, why: " ".into() }, Distinct { number: 2, why: "x".into() }];
    refused(
        w.app.worker_file(docs, "lib", "mine", "body", Filing { distinct: &blank, ..Default::default() }).await,
        "maybe_duplicate",
    );

    let both = [one[0].clone(), Distinct { number: 2, why: "not a cargo error".into() }];
    let filed =
        w.app.worker_file(docs, "lib", "mine", "body", Filing { distinct: &both, ..Default::default() }).await.unwrap();
    assert_eq!(filed["number"], json!(3));
    let said = texts(&w.comments("lib", 3).await);
    assert_eq!(said[1], "distinct from lib#1: another crate\ndistinct from lib#2: not a cargo error");

    w.advance(6 * 60 + 1);
    w.app.worker_file(web, "lib", "later", "past the window", Default::default()).await.unwrap();
}
