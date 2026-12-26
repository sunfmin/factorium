//! The daemon has stablehand read, each hour, the accounts a start can pick, beside the ticks;
//! doctor finds one whose reading is over a day old (docs/adr/0009).

use serde_json::Value;

use crate::fixture::{World, bounded, paused};

const FIX: &str = "GET /usage answered HTTP 401: log it in with `CODEX_HOME=/x codex login`";

/// stablehand walking claude-code and codex, an account of each: `claude-code`, `codex`; and, no
/// start's to pick, `resting` (off) and `moon` (kimi: not in the order, pinned by no checkout).
async fn world() -> World {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&["claude-code=claude", "codex=codex"]).await;
    let mut books = w.host.programs.stablehand.lock().unwrap();
    books.portable("resting", "claude-code", "sk-off");
    books.accounts.get_mut("resting").unwrap().off = true;
    books.portable("moon", "kimi", "sk-moon");
    drop(books);
    w
}

/// The accounts stablehand was asked to read since the last asking, oldest first.
fn reads(w: &World) -> Vec<String> {
    let mut ran = w.host.ran.lock().unwrap();
    let reads = ran.iter().filter_map(|r| r.strip_prefix("stablehand read ")).map(str::to_string).collect();
    ran.retain(|r| !r.starts_with("stablehand read"));
    reads
}

/// A tick, what it started beside it ended, and the tick that collects that: what each
/// reading came to.
async fn read(w: &World) -> Vec<Value> {
    let mut t = w.tick().await;
    bounded("the readings ending", w.app.beside_ended()).await;
    t.then(w.tick().await);
    t.accounts_read
}

#[tokio::test]
async fn each_account_a_start_can_pick_is_read_as_the_daemon_starts_and_an_hour_later() {
    let w = world().await;
    let done = read(&w).await;
    assert_eq!(reads(&w), ["claude-code", "codex"], "never one off, nor one no start picks");
    assert_eq!(done.len(), 2, "{done:?}");
    assert!(done.iter().all(|r| r["outcome"] == "read"), "{done:?}");
    w.advance(59);
    read(&w).await;
    assert!(reads(&w).is_empty(), "not due yet");

    // A checkout's pin brings its engine in, though the order does not walk it.
    w.app.kit_pin("web", Some("kimi")).await.unwrap();
    w.advance(1);
    let done = read(&w).await;
    assert_eq!(reads(&w), ["claude-code", "codex", "moon"]);
    assert!(done.iter().all(|r| r["outcome"] == "read"), "an hour on, none waits: {done:?}");

    // A daemon started anew reads at once; stablehand keeps its hour.
    let again = w.run();
    again.tick().await.unwrap();
    bounded("the readings ending", again.beside_ended()).await;
    assert_eq!(reads(&w), ["claude-code", "codex", "moon"]);
    let done = again.tick().await.unwrap().accounts_read;
    assert!(done.iter().all(|r| r["outcome"] == "waits"), "{done:?}");
}

#[tokio::test]
async fn a_reading_that_hangs_or_fails_delays_no_tick_and_no_start_and_is_tried_again() {
    let w = world().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let (hook, starts, end) = paused();
    {
        let mut books = w.host.programs.stablehand.lock().unwrap();
        books.during_read = Some(hook);
        books.hung = Some("claude-code".into());
        books.accounts.get_mut("codex").unwrap().engine_says = Some(("failed", FIX.into()));
    }
    let t = bounded("the tick that starts the readings", w.tick_starts()).await;
    bounded("a reading starting", starts).await.unwrap();
    assert!(t.started.is_some(), "a worker starts while a reading hangs: {t:?}");
    w.advance(61);
    let t = bounded("a tick while a reading hangs", w.tick_alone()).await;
    assert!(t.accounts_read.is_empty(), "{t:?}");
    assert_eq!(reads(&w), ["claude-code"], "one at a time, none started over it");
    assert!(!w.app.restart_held(false), "a restart does not wait for it");

    end.send(()).unwrap();
    bounded("the readings ending", w.app.beside_ended()).await;
    let done = w.tick().await.accounts_read;
    assert_eq!(reads(&w), ["codex"], "the one that hung is ended, the next read");
    assert!(done[0]["error"].as_str().unwrap().contains("no answer in 180 s"), "{done:?}");
    assert_eq!((&done[1]["outcome"], done[1]["error"].as_str()), (&"failed".into(), Some(FIX)), "{done:?}");

    w.host.programs.stablehand.lock().unwrap().hung = None;
    w.advance(60);
    let done = read(&w).await;
    assert_eq!(reads(&w), ["claude-code", "codex"], "both tried again at the next hour");
    assert_eq!(done[0]["outcome"], "read", "{done:?}");

    // stablehand failing whole: said, and tried again too.
    w.host.programs.stablehand.lock().unwrap().fault = Some("its books are locked".into());
    w.advance(60);
    let done = read(&w).await;
    assert!(done[0]["error"].as_str().unwrap().contains("its books are locked"), "{done:?}");
    w.host.programs.stablehand.lock().unwrap().fault = None;
    w.advance(60);
    assert_eq!(read(&w).await.len(), 2);
}

#[tokio::test]
async fn doctor_finds_each_account_whose_reading_is_old_until_it_is_read() {
    let w = world().await;
    let now = w.app_now();
    {
        let mut books = w.host.programs.stablehand.lock().unwrap();
        for a in books.accounts.values_mut() {
            a.read_at = Some(now - (4 * 24 + 15) * 3_600_000);
        }
        books.accounts.get_mut("codex").unwrap().engine_says = Some(("failed", FIX.into()));
        books.accounts.get_mut("claude-code").unwrap().read_at = None;
    }
    assert_eq!(w.finding_keys().await, ["account:claude-code:unread", "account:codex:unread"]);
    let never = w.finding("account:claude-code:unread").await.unwrap();
    assert!(never["what"].as_str().unwrap().contains("never read"), "{never}");
    assert!(never["fix"].as_str().unwrap().contains("`stablehand read claude-code`"), "{never}");

    read(&w).await;
    assert_eq!(w.finding_keys().await, ["account:codex:unread"], "one read is found no more");
    let old = w.finding("account:codex:unread").await.unwrap();
    assert!(old["what"].as_str().unwrap().contains("4d 15h"), "{old}");
    assert!(old["fix"].as_str().unwrap().contains(FIX), "stablehand's own fix: {old}");

    w.host.programs.stablehand.lock().unwrap().accounts.get_mut("codex").unwrap().engine_says = None;
    w.advance(60);
    read(&w).await;
    assert!(w.finding_keys().await.is_empty(), "{:?}", w.findings().await);
}
