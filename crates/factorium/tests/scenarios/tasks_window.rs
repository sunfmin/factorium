//! Idle work's issues start only at night (ADR 0014): one
//! that lists its tasks starts only within `tasks_window`, 00:00-08:00 in
//! the host's local time by default, after the other ready ones. Outside it
//! the issue stays ready, held by the window, which doctor names with when
//! it opens and which is no finding. Not held: an urgent one, one an open
//! issue the window does not hold waits for, and any issue without tasks.
//! The overdue tasks line waits for the window too.

use factorium_domain::heavy::queue::Held;
use factorium_domain::heavy::{Ask, Asker, Entry, HeldFrom, Queue, Window};
use factorium_domain::idle::{Idle, Late, Run};
use factorium_domain::issue::Blocker;
use factorium_domain::start::{self, Live, Ready, Until};
use serde_json::{Value, json};

use crate::fixture::{World, worker};
use crate::idle::{ended, finds_tasks, finds_tasks_every, next};
use crate::next::{ready, unheld};

/// The world's clock opens at 08:00 UTC, the host's local time: this many
/// minutes on is noon.
const TO_NOON: i64 = 4 * 60;

/// A checkout `web` with a kit, whose idle work by hand files its one issue
/// of tasks, web#1.
async fn tasks_filed(w: &World) {
    let answer = finds_tasks(w).await;
    w.kit().await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["filed"], json!([1]), "{run}");
}

/// A checkout `web` with a kit and an issue of one task for each of `files`,
/// numbered from 1, as the version before the list filed them: the only
/// issues of idle work's a checkout holds several of.
async fn singles_filed(w: &World, files: &[&str]) {
    w.checkout("web").await;
    w.kit().await;
    for file in files {
        w.app.issue_add("web", file, "body", false, &[]).await.unwrap();
    }
    w.single_tasks_as_code_before_the_list_filed_them("deepen");
}

/// The issue the tick starts, if one.
async fn starts(w: &World) -> Option<Value> {
    w.tick().await.started.map(|s| s["issue"].clone())
}

/// What holds each ready issue, as doctor's `ready` lists them, by kind.
fn held_by(d: &Value) -> Vec<(String, Vec<String>)> {
    let kinds = |v: &Value| v["holds"].as_array().unwrap().iter().map(|h| h["kind"].as_str().unwrap().into()).collect();
    d["ready"].as_array().unwrap().iter().map(|v| (v["issue"].as_str().unwrap().into(), kinds(v))).collect()
}

#[tokio::test]
async fn a_tasks_issue_is_held_at_noon_and_starts_at_midnight_after_the_others() {
    let w = World::new();
    w.advance(TO_NOON);
    tasks_filed(&w).await;
    let d = w.run().doctor().await.unwrap();
    assert_eq!(held_by(&d), [("web#1".to_string(), vec!["window".to_string()])], "{d}");
    let why = d["ready"][0]["holds"][0]["why"].as_str().unwrap();
    assert!(why.contains("00:00-08:00") && why.contains("2027-01-16 00:00 +00:00"), "names when it opens: {why}");
    assert!(d.get("unstarted").is_none(), "{d}");
    let found: Vec<&Value> =
        d["findings"].as_array().unwrap().iter().filter(|f| f.to_string().contains("web#1")).collect();
    assert_eq!(found, Vec::<&Value>::new(), "the window is no finding");
    assert_eq!(starts(&w).await, None, "held at noon");

    w.app.issue_add("web", "by hand", "body", false, &[]).await.unwrap();
    assert_eq!(starts(&w).await, Some(json!("web#2")), "an issue without a task is never held");
    w.advance(12 * 60 - 1);
    assert_eq!(starts(&w).await, None, "a minute before midnight");
    w.advance(1);
    w.app.issue_add("web", "later", "body", false, &[]).await.unwrap();
    let d = w.run().doctor().await.unwrap();
    let order: Vec<String> = held_by(&d).into_iter().map(|(i, _)| i).collect();
    assert_eq!(order, ["web#3", "web#1"], "inside the window the task's issue starts after the others: {d}");
    assert_eq!(starts(&w).await, Some(json!("web#3")));
    assert_eq!(starts(&w).await, Some(json!("web#1")), "at midnight it starts");
}

#[tokio::test]
async fn a_host_ahead_of_utc_is_told_when_the_window_opens_in_its_own_time() {
    // 2027-01-15 08:00 UTC, 17:00 in Tokyo.
    let at = (1_800_000_000_000, Some(Window { from: 0, to: 8 * 60, offset: 9 * 60 }));
    let held = vec![Ready { by_window: true, ..unheld(ready("web", 1, 0)) }];
    let (live, reading, settings) = (Live::of([]), Default::default(), Default::default());
    let asked = async |_: &Ready| Ok::<_, ()>(Vec::new());
    let decided = start::decide(held, live, u64::MAX, &reading, &settings, at, Until::All, asked).await.unwrap();
    let why = &decided.all[0].holds[0].why;
    assert!(why.ends_with("it opens at 2027-01-16 00:00 +09:00"), "{why}");
}

#[tokio::test]
async fn a_window_may_cross_midnight_and_off_holds_nothing() {
    let w = World::new();
    w.advance(TO_NOON);
    for bad in ["22:00", "22:00-22:00", "night", "25:00-07:00"] {
        let refused = w.app.settings_set_given(Some("tasks_window"), Some(bad)).await.unwrap_err();
        assert!(refused.message.contains("off"), "{bad}: {}", refused.message);
    }
    let set = w.app.settings_set_given(Some("tasks_window"), Some("22:00-02:00")).await.unwrap();
    assert_eq!(set["value"], "22:00-02:00", "{set}");
    assert!(set["what"].as_str().unwrap().contains("`off`"), "{set}");
    singles_filed(&w, &["a.rs", "b.rs"]).await;
    assert_eq!(starts(&w).await, None, "held at noon");
    w.advance(10 * 60 - 1);
    assert_eq!(starts(&w).await, None, "21:59");
    w.advance(1);
    assert_eq!(starts(&w).await, Some(json!("web#1")), "22:00, before midnight");
    w.advance(4 * 60);
    assert_eq!(starts(&w).await, None, "02:00: it closed");
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
    assert_eq!(starts(&w).await, Some(json!("web#2")), "off holds nothing");
}

#[tokio::test]
async fn an_urgent_tasks_issue_and_one_another_waits_for_start_at_noon() {
    let w = World::new();
    w.advance(TO_NOON);
    singles_filed(&w, &["a.rs", "b.rs", "c.rs"]).await;
    // web#4 waits for web#2, and web#3 for web#1: only web#4 is not held by the window.
    w.app.issue_add("web", "needs b", "body", false, &[]).await.unwrap();
    w.app.issue_block("web", 4, Blocker::Here(2), Some("needs it"), false).await.unwrap();
    w.app.issue_block("web", 3, Blocker::Here(1), Some("needs it"), false).await.unwrap();
    assert_eq!(starts(&w).await, Some(json!("web#2")), "one an open issue not held waits for");
    assert_eq!(starts(&w).await, None, "web#1: only a held issue waits for it");
    w.mark_urgent("web", 1, true).await.unwrap();
    assert_eq!(starts(&w).await, Some(json!("web#1")), "urgent");
}

#[tokio::test]
async fn a_worker_live_when_the_window_closes_goes_on() {
    let w = World::new();
    w.advance(24 * 60 - 1);
    tasks_filed(&w).await;
    assert_eq!(starts(&w).await, Some(json!("web#1")), "07:59");
    w.advance(1);
    w.tick().await;
    let wk = worker(&w.app).await;
    assert_eq!((wk["number"].clone(), wk["status"].clone()), (json!(1), json!("working")), "08:00: {wk}");
}

#[tokio::test]
async fn the_overdue_tasks_line_waits_for_the_window() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    // No room on the host, ever: it is never idle.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.advance(TO_NOON);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "overdue at noon, the window closed");
    let overdue = w.app.doctor().await.unwrap()["idle"][0]["overdue"].clone();
    let held = "starts only within `tasks_window` 00:00-08:00: it opens at 2027-01-16 00:00 +00:00";
    assert_eq!(overdue, json!({ "since": null, "utc": null, "held": held }), "never run, and held by the window");
    w.advance(12 * 60);
    let run = ended(&w).await;
    assert_eq!(run["filed"], json!([1]), "at midnight it runs: {run}");
}

/// A run that falls due minutes after the window closes starts in that window, not a day later.
#[tokio::test]
async fn a_tasks_line_due_while_the_window_is_closed_starts_in_the_window_before() {
    let w = World::new();
    let answer = finds_tasks_every(&w, 4 * 3600).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    // 04:36: it runs, and falls due at 08:36 the day after, `every` and `tasks_bound` (a day) on.
    w.advance(20 * 60 + 36);
    assert_eq!(ended(&w).await["green"], true);
    // No room on the host, ever: it is never idle.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.advance(3 * 60 + 23);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "07:59, within `every`");
    w.advance(16 * 60);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "23:59, the window closed");
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["overdue"], json!(null), "not due yet");
    w.advance(1);
    assert_eq!(ended(&w).await["green"], true, "it starts as the next night's window opens");
}

/// Due within an open window, the tasks line waits until then for an idle host; and one missed (the
/// daemon stopped) is overdue in doctor, since when and held by what.
#[test]
fn a_tasks_line_due_while_the_window_is_open_starts_then_and_a_missed_one_is_overdue() {
    let hour = |h: i64| h * 3_600_000;
    let ran = |at: i64| Idle { last: Some(Run { at: hour(at), ..Run::default() }) };
    let late = Late { every: hour(4), bound: hour(24), window: Some(Window { from: 0, to: 8 * 60, offset: 0 }) };
    let starts = |at: i64, now: i64| ran(at).starts_late(&late, hour(now));
    // Hours since a midnight: last at 00:00, due at 04:00 the day after.
    assert_eq!([24, 27, 28].map(|now| starts(0, now)), [false, false, true], "due within the window");
    assert_eq!([23, 24, 31, 32].map(|now| starts(4, now)), [false, true, true, false], "due as it closes");
    assert_eq!([24, 31, 47, 48].map(|now| starts(20, now)), [false, false, false, true], "due as it opens");
    let short = Late { bound: hour(1), ..late };
    let within = |now: i64| ran(3).starts_late(&short, hour(now));
    assert_eq!([6, 7].map(within), [false, true], "due at 08:00, as it closes, but never within `every`");
    let missed = ran(0).overdue("web", &late, &Queue::default(), hour(33)).unwrap();
    assert_eq!(missed.since, Some(hour(28)));
    assert!(missed.held.contains("00:00-08:00") && missed.held.contains("1970-01-03 00:00"), "{}", missed.held);
    assert_eq!(ran(0).overdue("web", &late, &Queue::default(), hour(28) - 1), None);
    let at_due = |entries| ran(0).overdue("web", &late, &Queue { entries, ..Queue::default() }, hour(28)).unwrap().held;
    let idle_entry = |checkout: &str, held| Entry {
        ask: Ask {
            what: format!("idle work of {checkout}"),
            asker: Asker::Idle { checkout: checkout.into() },
            ..Ask::default()
        },
        held,
        ..Entry::default()
    };
    assert_eq!(at_due(vec![]), "waits for a tick of the daemon that finds each resource it asks for free");
    assert_eq!(
        at_due(vec![idle_entry("web", vec![HeldFrom { at: hour(28), kind: Held::Cpu, why: "cpu 99%".into() }])]),
        "waits in the heavy queue: cpu 99%"
    );
    assert_eq!(
        at_due(vec![idle_entry("web", vec![HeldFrom { at: hour(28), kind: Held::Cpu, why: String::new() }])]),
        "waits in the heavy queue"
    );
    let other = idle_entry("other", vec![]);
    let named = other.named();
    assert_eq!(at_due(vec![other]), format!("waits for {named}: the host runs one idle run at a time"));
}
