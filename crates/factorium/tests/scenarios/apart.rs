//! One change is one issue (docs/adr/0068-one-change-is-one-issue.md): an
//! issue that would wait for one of its own checkout no worker has started
//! is refused `not_apart`, unless told why they are apart.

use factorium::{Apart, Filing};
use factorium_domain::issue::{Blocker, Open, Wait};
use serde_json::{Value, json};

use crate::fixture::{World, refused};

fn wait(s: &str) -> Wait {
    Wait::new(s.parse::<Blocker>().unwrap(), "needs its change")
}

fn open(title: &str, blocked_by: &[Wait]) -> Open {
    let (checkout, title, body) = ("web".into(), title.into(), "body".into());
    Open { checkout, title, body, blocked_by: blocked_by.to_vec(), ..Open::default() }
}

fn sooner() -> Apart {
    "sooner: the owner uses the list before its filter".parse().unwrap()
}

const KEPT: &str = "apart from what it waits for, sooner: the owner uses the list before its filter";

fn last(issue: &Value) -> &str {
    issue["comments"].as_array().unwrap().last().unwrap()["text"].as_str().unwrap()
}

/// `web`, with #1 under way and #2 "the list" not started, and
/// `api` with #1 not started: answers
/// web#1's worker and web's repo.
async fn under_way(w: &World) -> (factum::Uuid, std::path::PathBuf) {
    let web = w.checkout("web").await;
    w.checkout("api").await;
    w.kit().await;
    w.app.issue_add("web", "under way", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.app.issue_add("web", "the list", "body", false, &[]).await.unwrap();
    w.app.issue_add("api", "its API", "body", false, &[]).await.unwrap();
    (crate::fixture::id(&w.worker_on("web", 1).await), web)
}

#[tokio::test]
async fn an_issue_waiting_for_an_unstarted_one_of_its_checkout_is_filed_only_with_a_reason() {
    let w = World::new();
    let (worker, _) = under_way(&w).await;
    for on in ["2", "web#2"] {
        let r = w.app.issue_file(open("its filter", &[wait("1"), wait(on)]), &[], None, None).await.unwrap_err();
        assert_eq!(r.code, "not_apart", "{r}");
        for said in ["web#2 \"the list\"", "issue edit web 2", "--apart", "parallel|sooner|must"] {
            assert!(r.message.contains(said), "{said} not in: {}", r.message);
        }
        assert!(!r.message.contains("web#1"), "one under way is not named: {}", r.message);
    }
    let filed = w.app.issue_file(open("its filter", &[wait("2")]), &[], Some(&sooner()), None).await.unwrap();
    assert_eq!((filed["number"].clone(), filed["blocked_by"].clone()), (json!(3), json!([2])));
    assert_eq!(last(&filed), KEPT);

    let on = [wait("2")];
    let how = || Filing { blocked_by: &on, ..Default::default() };
    let r = w.app.worker_file(worker, "web", "its sort", "body", how()).await.unwrap_err();
    assert_eq!(r.code, "not_apart", "{r}");
    assert!(r.message.contains("--into 2"), "a worker edits no issue: {}", r.message);
    let filed = w.app.worker_file(worker, "web", "its sort", "body", Filing { apart: Some(&sooner()), ..how() }).await;
    let filed = filed.unwrap();
    assert_eq!((filed["blocked_by"].clone(), last(&filed)), (json!([2, 1]), KEPT));
}

#[tokio::test]
async fn a_wait_for_one_under_way_elsewhere_closed_or_for_a_cut_needs_no_reason() {
    let w = World::new();
    let (worker, _) = under_way(&w).await;
    for on in ["1", "api#1", "web#2@cut"] {
        w.app.issue_file(open(on, &[wait(on)]), &[], None, None).await.unwrap();
        let on = [wait(on)];
        let how = Filing { blocked_by: &on, distinct: &[], independent: true, apart: None, goal: None };
        w.app.worker_file(worker, "web", "follow-up", "body", how).await.unwrap_or_else(|r| panic!("{on:?}: {r}"));
        w.advance(6 * 60);
    }
    // Its own wait for the filer's issue.
    let own = w.app.worker_file(worker, "web", "builds on it", "body", Default::default()).await.unwrap();
    assert_eq!(own["blocked_by"], json!([1]));
    w.advance(6 * 60);
    let at = Wait { by: Blocker::NotBefore(w.app_now() + 60_000), why: None };
    w.app.issue_file(open("later", &[at]), &[], None, None).await.unwrap();
    w.app.issue_close("web", 2, "not wanted").await.unwrap();
    w.app.issue_file(open("after a closed one", &[wait("2")]), &[], None, None).await.unwrap();
}

#[tokio::test]
async fn issue_block_asks_for_the_same_reason() {
    let w = World::new();
    under_way(&w).await;
    w.app.issue_add("web", "its filter", "body", false, &[]).await.unwrap();
    let block = |by: &str, why: &'static str, apart: Option<Apart>| {
        let (app, by) = (&w.app, by.parse::<Blocker>().unwrap());
        async move { app.issue_block_apart("web", 3, by, Some(why), apart.as_ref()).await }
    };
    let r = block("2", "its rows", None).await.unwrap_err();
    assert_eq!(r.code, "not_apart", "{r}");
    for said in ["web#2 \"the list\"", "issue edit web 2", "close web#3"] {
        assert!(r.message.contains(said), "{said} not in: {}", r.message);
    }
    refused(block("3", "itself", None).await, "blocks_itself");
    for on in ["1", "api#1", "web#2@cut"] {
        block(on, "needs its change", None).await.unwrap();
    }
    let blocked = block("2", "its rows", Some(sooner())).await.unwrap();
    assert_eq!((blocked["blocked_by"].clone(), last(&blocked)), (json!([1, 2]), KEPT));
    // Waiting for it already, its why is replaced with no reason asked again.
    let again = block("2", "its columns", None).await.unwrap();
    assert!(again["waits"].as_array().unwrap().iter().any(|w| w["why"] == "its columns"), "{again}");
}

/// A worker puts its part in the unstarted issue: nothing is filed, and
/// both issues keep it. One a worker has started takes no more.
#[tokio::test]
async fn a_worker_puts_its_part_in_the_unstarted_issue() {
    let w = World::new();
    let (worker, _) = under_way(&w).await;
    let into = w.app.worker_into(worker, "web", 2, "its filter", "by name").await.unwrap();
    assert_eq!(into["number"], json!(2));
    assert_eq!(last(&into), "a part of this issue too, from web#1: its filter\n\nby name");
    assert_eq!(last(&w.app.issue_show("web", 1).await.unwrap()), "put \"its filter\" in web#2");
    refused(w.app.issue_show("web", 3).await, "no_issue");
    refused(w.app.worker_into(worker, "web", 1, "its filter", "by name").await, "started");
}

#[test]
fn a_reason_is_one_of_three_and_a_sentence() {
    for bad in ["sooner", "sooner: ", "smaller: it is easier to review", ""] {
        let said = bad.parse::<Apart>().unwrap_err();
        assert!(said.contains("parallel, sooner, must"), "{said}");
    }
}

/// A body with no "Based on" line is filed after one naming origin's
/// proving tip, the last fetched where origin does not answer; one that has
/// its own, and an empty one, are left as given.
#[tokio::test]
async fn a_filed_body_names_the_proving_tip_it_is_based_on() {
    let w = World::new();
    let (worker, repo) = under_way(&w).await;
    let tip = w.remote_tip("web", "proving");
    let based = format!("Based on web origin/proving {tip}.\n\nbody");
    assert_eq!(w.app.issue_file(open("a", &[]), &[], None, None).await.unwrap()["body"], json!(based));
    w.git(&repo, &["remote", "set-url", "origin", "/nowhere"]).unwrap();
    let filed = w.app.worker_file(worker, "web", "b", "body", Default::default()).await.unwrap();
    assert_eq!(filed["body"], json!(based));
    w.advance(6 * 60);
    let own = Open { body: "Seen.\nBased on web 1a2b.".into(), ..open("c", &[]) };
    assert_eq!(w.app.issue_file(own.clone(), &[], None, None).await.unwrap()["body"], json!(own.body));
    refused(w.app.issue_file(Open { body: " ".into(), ..own }, &[], None, None).await, "no_body");
}
