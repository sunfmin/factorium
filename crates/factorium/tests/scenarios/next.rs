//! Which ready issue starts next (ADR 0020): the one whose checkout
//! has the fewest live workers; among those, the one ready longest; then
//! by checkout and number. One checkout with many ready issues takes a
//! start in turn, not every one.

use factorium_domain::issue::{On, Open, Standing};
use factorium_domain::start::{self, Live, Ready, Until};
use factorium_domain::tracker::{Holder, IssueRow};

use serde_json::json;

use crate::fixture::World;

pub(crate) fn ready(checkout: &str, number: u64, ready_at: i64) -> IssueRow {
    IssueRow {
        checkout: checkout.into(),
        number,
        title: String::new(),
        ready_at,
        standing: Standing::default(),
        holder: Holder { taken: false, worker: None },
        urgent: false,
        ahead: false,
        from: None,
        overrules: None,
    }
}

/// `row` as the start reads it, nothing of its own holding it.
pub(crate) fn unheld(row: IssueRow) -> Ready {
    Ready {
        row,
        on: On::default(),
        claim: None,
        blockers: Vec::new(),
        not_before: None,
        by_window: false,
        mutants: false,
    }
}

/// The issues of `rows` in the order the start reads them, `live` holding a worker of each checkout named.
async fn order(rows: Vec<IssueRow>, live: &[&str]) -> Vec<String> {
    let live = Live::of(live.iter().map(|c| (*c, &[][..])));
    let ready = rows.into_iter().map(unheld);
    let asked = async |_: &Ready| Ok::<_, ()>(Vec::new());
    let (reading, settings) = (Default::default(), Default::default());
    let decided = start::decide(ready.collect(), live, u64::MAX, &reading, &settings, (0, None), Until::All, asked);
    let verdicts = decided.await.unwrap();
    verdicts.all.iter().map(|v| v.ready.issue()).collect()
}

#[tokio::test]
async fn the_checkout_with_the_fewest_live_workers_goes_first_then_the_oldest_ready() {
    let rows = || vec![ready("app", 1, 10), ready("app", 2, 20), ready("web", 7, 30), ready("api", 3, 5)];
    assert_eq!(order(rows(), &[]).await, ["api#3", "app#1", "app#2", "web#7"], "none live: the oldest ready first");
    assert_eq!(order(rows(), &["api"]).await, ["app#1", "app#2", "web#7", "api#3"], "api has a worker: it goes last");
    assert_eq!(order(rows(), &["app", "api"]).await, ["web#7", "api#3", "app#1", "app#2"]);
    assert_eq!(order(rows(), &["app", "app", "web", "api"]).await, ["api#3", "web#7", "app#1", "app#2"]);
    // Ready at once: checkout and number decide, so the order is total.
    let same = vec![ready("web", 1, 0), ready("app", 2, 0), ready("app", 1, 0)];
    assert_eq!(order(same, &[]).await, ["app#1", "app#2", "web#1"]);
}

async fn started(w: &World) -> String {
    let t = w.tick().await;
    t.started.as_ref().map(|s| s["issue"].as_str().unwrap().to_string()).unwrap_or_else(|| panic!("a start: {t:?}"))
}

#[tokio::test]
async fn a_checkout_with_one_ready_issue_starts_beside_one_with_three() {
    let w = World::new();
    w.checkout("app").await;
    w.checkout("web").await;
    w.kit().await;
    for title in ["one", "two", "three"] {
        w.app.issue_add("app", title, "body", false, &[]).await.unwrap();
        w.advance(1);
    }
    w.app.issue_add("web", "late", "body", false, &[]).await.unwrap();
    assert_eq!(started(&w).await, "app#1", "the oldest ready, none live");
    assert_eq!(started(&w).await, "web#1", "web has no worker, app has one");
    assert_eq!(started(&w).await, "app#2");
}

#[tokio::test]
async fn within_a_checkout_the_issue_ready_longest_starts_first_whatever_its_number() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "asks first", "body", true, &[]).await.unwrap();
    w.advance(1);
    w.app.issue_add("web", "ready first", "body", false, &[]).await.unwrap();
    w.advance(1);
    w.app.issue_ready("web", 1).await.unwrap();
    assert_eq!(started(&w).await, "web#2", "web#1 became ready after it");
    assert_eq!(started(&w).await, "web#1");
}

/// A tick's start, if any.
async fn start(w: &World) -> Option<String> {
    w.tick().await.started.map(|s| s["issue"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn a_checkout_at_its_cap_starts_no_worker_while_another_checkouts_ready_issue_starts() {
    let w = World::new();
    w.checkout("app").await;
    w.checkout("web").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(2)).await.unwrap();
    for title in ["one", "two", "three"] {
        w.app.issue_add("app", title, "body", false, &[]).await.unwrap();
    }
    assert_eq!(start(&w).await.as_deref(), Some("app#1"));
    assert_eq!(start(&w).await.as_deref(), Some("app#2"));
    // One of its two in landing still counts: app is at its cap.
    w.app.hold("app", Some("a landing waits"), false, None).await.unwrap();
    w.done(&w.worker_on("app", 1).await, "one.txt", "one\n").await;
    w.tick().await;
    assert_eq!(w.worker_on("app", 1).await["status"], "landing");
    assert_eq!(start(&w).await, None, "app#3 waits for app's cap");
    let capped = w.doctor().await["capped"].clone();
    assert_eq!(capped, json!([{ "checkout": "app", "live": 2, "cap": 2, "waiting": ["app#3"] }]));

    w.app.issue_add("web", "late", "body", false, &[]).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("web#1"), "another checkout's ready issue starts");
    assert_eq!(start(&w).await, None);
    // Its cap raised, app starts again, and doctor names no checkout at its cap.
    w.app.settings_set(Some("workers_per_checkout"), Some(3)).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("app#3"));
    assert_eq!(w.doctor().await["capped"], json!([]), "app is at 3 of 3, but nothing waits for it");
}

#[tokio::test]
async fn an_urgent_issue_of_a_checkout_at_its_cap_starts() {
    let w = World::new();
    w.checkout("app").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(1)).await.unwrap();
    w.app.issue_add("app", "one", "body", false, &[]).await.unwrap();
    w.app.issue_add("app", "two", "body", false, &[]).await.unwrap();
    w.app.issue_add("app", "three", "body", false, &[]).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("app#1"));
    assert_eq!(start(&w).await, None, "app is at its cap of 1");
    w.mark_urgent("app", 3, true).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("app#3"), "the cap does not hold an urgent issue");
    assert_eq!(start(&w).await, None, "app#2 still waits");
}

/// Filed `--ahead`, an issue takes the next slot of its checkout before the ordinary ones filed
/// before it, behind the urgent; unlike a promotion's mutants issue, the cap holds it.
#[tokio::test]
async fn an_issue_filed_ahead_takes_the_next_free_slot_behind_the_urgent_and_never_passes_the_cap() {
    let w = World::new();
    w.checkout("app").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(1)).await.unwrap();
    w.app.issue_add("app", "live", "body", false, &[]).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("app#1"));
    let file = async |title: &str, ahead| {
        w.advance(1);
        let open = Open { checkout: "app".into(), title: title.into(), body: "body".into(), ahead, ..Open::default() };
        w.app.issue_file(open, &[], None, None).await.unwrap()
    };
    assert_eq!(file("ordinary", false).await["ahead"], false);
    assert_eq!(file("QA trial", true).await["ahead"], true);
    assert_eq!(file("a later QA trial", true).await["ahead"], true);
    file("now", false).await;

    let list = w.app.issue_list(Some("app"), false).await.unwrap();
    let ahead: Vec<_> = list.as_array().unwrap().iter().map(|i| i["ahead"].clone()).collect();
    assert_eq!(ahead, [false, false, true, true, false]);
    let doctor = w.doctor().await;
    let ready: Vec<_> = doctor["ready"].as_array().unwrap().iter().map(|r| (&r["issue"], &r["ahead"])).collect();
    let (two, three, four, five) = (json!("app#2"), json!("app#3"), json!("app#4"), json!("app#5"));
    let (yes, no) = (json!(true), json!(false));
    assert_eq!(ready, [(&three, &yes), (&four, &yes), (&two, &no), (&five, &no)]);
    let waiting = json!(["app#3", "app#4", "app#2", "app#5"]);
    assert_eq!(doctor["capped"], json!([{ "checkout": "app", "live": 1, "cap": 1, "waiting": waiting }]));
    assert_eq!(start(&w).await, None, "the cap holds it: it waits for a slot");

    w.mark_urgent("app", 5, true).await.unwrap();
    w.app.issue_close("app", 1, "done").await.unwrap();
    for (next, why) in
        [("app#5", "urgent first"), ("app#3", "then ahead"), ("app#4", "oldest first"), ("app#2", "then the rest")]
    {
        assert_eq!(start(&w).await.as_deref(), Some(next), "{why}");
        assert_eq!(start(&w).await, None, "at its cap again");
        let number = next.trim_start_matches("app#").parse().unwrap();
        w.app.issue_close("app", number, "done").await.unwrap();
    }
}

#[tokio::test]
async fn a_checkout_at_its_cap_starts_the_issue_its_parked_worker_waits_for() {
    let w = World::new();
    w.checkout("app").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.app.settings_set(Some("workers_per_checkout"), Some(2)).await.unwrap();
    for title in ["one", "two", "three", "four"] {
        w.app.issue_add("app", title, "body", false, &[]).await.unwrap();
        w.advance(1);
    }
    assert_eq!(start(&w).await.as_deref(), Some("app#1"));
    assert_eq!(start(&w).await.as_deref(), Some("app#2"));
    assert_eq!(start(&w).await, None, "app is at its cap of 2");
    // app#1's worker parked behind app#4: app#4 frees it, so the cap does not hold it.
    w.app.issue_block("app", 1, 4, Some("needs #4's fix"), false).await.unwrap();
    let capped = w.doctor().await["capped"].clone();
    assert_eq!(capped, json!([{ "checkout": "app", "live": 2, "cap": 2, "waiting": ["app#3"] }]), "not app#4");
    assert_eq!(start(&w).await.as_deref(), Some("app#4"), "past the cap, ahead of app#3");
    assert_eq!(start(&w).await, None, "app#3 still waits for the cap");
    assert_eq!(w.doctor().await["capped"][0]["live"], 3, "app#4's worker counts as live");
}

#[tokio::test]
async fn within_a_checkout_the_issue_a_parked_worker_waits_for_starts_first() {
    let w = World::new();
    w.checkout("app").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    for title in ["one", "two", "three"] {
        w.app.issue_add("app", title, "body", false, &[]).await.unwrap();
        w.advance(1);
    }
    assert_eq!(start(&w).await.as_deref(), Some("app#1"));
    w.app.issue_block("app", 1, 3, Some("needs #3's fix"), false).await.unwrap();
    assert_eq!(start(&w).await.as_deref(), Some("app#3"), "app#1's worker waits for it, nothing for app#2");
    assert_eq!(start(&w).await.as_deref(), Some("app#2"));
}
