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

/// Checkouts `web`, `app` and `api`, a kit, and a worker on web#1 and on
/// app#1: answers their ids.
async fn two_workers(w: &World) -> (factum::Uuid, factum::Uuid) {
    for c in ["web", "app", "api"] {
        w.checkout(c).await;
    }
    w.kit().await;
    w.app.issue_add("web", "bump lib", "body", false, &[]).await.unwrap();
    w.app.issue_add("app", "bump lib", "body", false, &[]).await.unwrap();
    assert_eq!(started(&w.tick().await).as_deref(), Some("app#1"));
    assert_eq!(started(&w.tick().await).as_deref(), Some("web#1"));
    let id = |v: &serde_json::Value| crate::fixture::id(v);
    (id(&w.worker_on("web", 1).await), id(&w.worker_on("app", 1).await))
}

/// The numbers a `maybe_duplicate` lists, read as `issue add --help` says
/// a program reads them: the N after `#` on each line starting `- `.
fn listed(message: &str) -> Vec<u64> {
    let n = |l: &str| l.split_once('#')?.1.split(' ').next()?.parse().ok();
    message.lines().filter(|l| l.starts_with("- ")).map(|l| n(l).expect(l)).collect()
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
        .worker_file(web, "api", "Cargo.toml templates", "cargo fails on lib f63040c", Default::default())
        .await
        .unwrap();

    let again = w.app.worker_file(docs, "api", "templates break cargo", "the same errors", Default::default()).await;
    let r = again.unwrap_err();
    assert_eq!(r.code, "maybe_duplicate", "{r}");
    assert_eq!(listed(&r.message), [1], "{}", r.message);
    for said in ["api#1", "Cargo.toml templates", "web#1", "cargo fails on lib f63040c", "--same-as", "--distinct-from"]
    {
        assert!(r.message.contains(said), "{said} not in: {}", r.message);
    }

    let waits = w.app.worker_same_as(docs, "api", 1, "templates break cargo", "the same errors").await.unwrap();
    assert_eq!(waits["blocked_across"], json!(["api#1"]));
    let open: Vec<_> = w.app.issue_list(Some("api"), true).await.unwrap().as_array().unwrap().clone();
    assert_eq!(open.len(), 1, "one issue on lib: {open:?}");
    let on_lib = texts(&w.comments("api", 1).await);
    assert_eq!(on_lib[1], "also seen at app#1: templates break cargo\n\nthe same errors");
    assert!(
        texts(&w.comments("app", 1).await)
            .contains(&"waits on api#1 instead of filing \"templates break cargo\"".to_string())
    );

    refused(w.app.worker_same_as(docs, "api", 9, "x", "y").await, "no_issue");

    // The issue can close between the duplicate warning and the worker's answer.
    w.app.issue_close("api", 1, "fixed elsewhere").await.unwrap();
    let before = w.comments("api", 1).await;
    let r = w.app.worker_same_as(docs, "api", 1, "still broken", "another example").await.unwrap_err();
    assert_eq!(r.code, "closed");
    assert!(r.message.contains("api#1 is closed: file yours"), "{r}");
    assert_eq!(w.comments("api", 1).await, before, "no new observation on a closed issue");
}

/// Filing with each listed issue named distinct, each with its why, files
/// as before and keeps the whys on the new issue (`--distinct-from "N: why"`,
/// its `#` and spaces read past); one left unnamed, or
/// named without a why, is refused; issues filed from the filer's own
/// issue, and those older than `duplicate_window`, are not listed.
#[tokio::test]
async fn naming_each_listed_issue_distinct_files_and_keeps_the_whys() {
    let w = World::new();
    let (web, docs) = two_workers(&w).await;
    w.app.worker_file(web, "api", "first", "body", Default::default()).await.unwrap();
    w.app.worker_file(web, "api", "second", "its own filings are not listed", Default::default()).await.unwrap();

    let distinct = |s: &str| s.parse::<Distinct>();
    let one = [distinct("1: another crate").unwrap()];
    let r = w.app.worker_file(docs, "api", "mine", "body", Filing { distinct: &one, ..Default::default() }).await;
    let r = r.unwrap_err();
    assert_eq!(r.code, "maybe_duplicate", "{r}");
    assert_eq!(listed(&r.message), [2], "only the unnamed one listed: {}", r.message);
    let blank = [Distinct { number: 1, why: " ".into() }, Distinct { number: 2, why: "x".into() }];
    refused(
        w.app.worker_file(docs, "api", "mine", "body", Filing { distinct: &blank, ..Default::default() }).await,
        "maybe_duplicate",
    );

    for bad in ["2 not a cargo error", "two: not a cargo error"] {
        assert!(distinct(bad).unwrap_err().contains("name it as N: why"), "{bad} is refused");
    }
    let both = [one[0].clone(), distinct(" #2 :  not a cargo error ").unwrap()];
    let filed =
        w.app.worker_file(docs, "api", "mine", "body", Filing { distinct: &both, ..Default::default() }).await.unwrap();
    assert_eq!(filed["number"], json!(3));
    let said = texts(&w.comments("api", 3).await);
    assert_eq!(said[1], "distinct from api#1: another crate\ndistinct from api#2: not a cargo error");

    w.advance(6 * 60);
    w.app.worker_file(web, "api", "later", "at the window's edge", Default::default()).await.unwrap();
}

/// An issue a person filed, whose first comment is a worker's note (here
/// "also seen at …"), was not filed by a worker: it is not listed.
#[tokio::test]
async fn an_issue_a_person_filed_is_not_listed_whoever_comments_first() {
    let w = World::new();
    let (web, docs) = two_workers(&w).await;
    w.app.issue_add("api", "templates", "filed by a person", false, &[]).await.unwrap();
    w.app.worker_same_as(docs, "api", 1, "templates break cargo", "the same errors").await.unwrap();
    w.app.worker_file(web, "api", "another", "body", Default::default()).await.unwrap();
}
