//! A start's worktree is made beside the ticks (ADR 0021): git may write a large one for a minute.
//! Its issue is taken meanwhile, and a later tick takes the start up from there.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

use factorium_domain::worker_id;
use serde_json::{Value, json};

use crate::fixture::{BackendCall, STUCK, World, bounded, refused, starts};
use crate::work_dirs::backend_held;

/// `web` with its kit and `n` ready issues.
async fn ready(w: &World, n: usize) {
    w.checkout("web").await;
    w.kit().await;
    for _ in 0..n {
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    }
}

/// #1's start begun by a tick, the backend in the middle of its `worktree create` until sent on.
async fn making(w: &World) -> (Receiver<String>, Sender<()>) {
    let (creates, release) = backend_held(w, BackendCall::Create, "web-1-1");
    let t = bounded("the tick that begins the start", w.tick_alone()).await;
    assert_eq!(t.started, None, "{t:?}");
    creates.recv_timeout(STUCK).expect("its worktree is being made");
    (creates, release)
}

fn tree(w: &World, attempt: u32) -> PathBuf {
    w.dir.join("worktrees").join(format!("web-1-{attempt}"))
}

async fn issue(w: &World) -> Value {
    w.app.issue_show("web", 1).await.unwrap()
}

/// How many terminals the backend opened for `web`#1's workers.
fn opened(w: &World) -> usize {
    w.host.programs.backend.terminals.lock().unwrap().values().filter(|t| t.title == "web#1").count()
}

/// `web`#1's branch of `attempt`, if git has it.
fn branch(w: &World, attempt: u32) -> bool {
    let name = format!("refs/heads/factorium/web-1-{attempt}");
    w.git(&w.dir.join("repos/web"), &["rev-parse", "--verify", "--quiet", &name]).is_ok()
}

/// Seen 2026-12-26: a tick took 66 s, 61 of them writing a worktree of 56,056 files.
#[tokio::test]
async fn ticks_stay_quick_while_a_worktree_takes_a_minute_and_its_worker_starts_once_it_is_there() {
    let w = World::new();
    ready(&w, 2).await;
    let since = w.app_now();
    let (creates, release) = making(&w).await;
    assert_eq!(issue(&w).await["worker"], json!(worker_id("web", 1, 1)), "taken as its worktree is made");
    for _ in 0..3 {
        w.clock.advance(20_000);
        let t = bounded("a tick meanwhile", w.tick_alone()).await;
        assert!(!t.slow && t.took_ms < 1_000, "{t:?}");
        assert_eq!(t.started, None, "{t:?}");
    }
    assert_eq!(creates.try_recv().ok(), None, "one start at a time, none twice");
    let doctor = w.doctor().await;
    assert_eq!(doctor["starting"][0]["issue"], "web#1", "{}", doctor["starting"]);
    assert_eq!(doctor["starting"][0]["since"], since, "{}", doctor["starting"]);
    assert_eq!(doctor["starting"].as_array().unwrap().len(), 1);
    assert_eq!(doctor["slow_tick"], Value::Null);
    assert!(w.holds_a_swap().await.contains("the start of web#1"));

    release.send(()).unwrap();
    assert!(bounded("its worktree", w.app.start_made()).await);
    let t = w.tick_alone().await;
    let started = t.started.as_ref().expect("the next tick takes it up");
    assert_eq!(started["issue"], "web#1");
    assert_eq!(started["worktree"], json!(tree(&w, 1)));
    assert!(!t.slow, "{t:?}");
    assert_eq!(w.doctor().await["starting"], json!([]));
    let next = w.tick_starts().await.started.expect("then the next issue");
    assert_eq!(next["issue"], "web#2");
}

/// The worker whose worktree is being made counts for its checkout's cap, as a live one does, and
/// no command abandons that worktree.
#[tokio::test]
async fn a_start_under_way_counts_for_the_cap_and_holds_its_issue() {
    let w = World::new();
    ready(&w, 2).await;
    w.app.settings_set(Some("workers_per_checkout"), Some(1)).await.unwrap();
    let (_creates, release) = making(&w).await;
    let capped = w.doctor().await["capped"].clone();
    assert_eq!((&capped[0]["live"], &capped[0]["waiting"]), (&json!(1), &json!(["web#2"])), "{capped}");
    refused(w.run().issue_start_over("web", 1, "afresh").await, "claimed");
    drop(release);
    assert!(bounded("its worktree", w.app.start_made()).await);
    assert!(w.tick_alone().await.started.is_some());
    assert_eq!(w.tick_starts().await.started, None, "at its cap still");
}

/// A checkout whose one worker is being started is busy: its landing waits for the next to be
/// promoted with it, as while a worker works.
#[tokio::test]
async fn a_start_under_way_keeps_its_checkout_busy_so_no_promotion_goes_early() {
    let w = World::new();
    ready(&w, 1).await;
    w.tick().await;
    w.done(&w.worker_on("web", 1).await, "a", "x").await;
    w.app.issue_add("web", "next", "body", false, &[]).await.unwrap();
    let (creates, release) = backend_held(&w, BackendCall::Create, "web-2-1");
    let t = w.until_landed().await;
    assert!(!t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    w.until(async || {
        w.tick_alone().await;
        creates.try_recv().is_ok()
    })
    .await;
    for _ in 0..5 {
        let t = w.tick_fetched().await;
        assert!(t.started.is_none() && t.lines.is_empty(), "{t:?}");
    }
    let base = w.remote_tip("web", "main");
    assert_ne!(base, w.remote_tip("web", "proving"), "landed, not promoted");
    drop(release);
    assert!(bounded("its worktree", w.app.start_made()).await);
    assert_eq!(w.tick_alone().await.started.expect("it starts")["issue"], "web#2");
}

/// A person's stop wins: no session opens, and the worktree nobody worked in goes.
#[tokio::test]
async fn a_stop_while_its_worktree_is_made_ends_the_start_before_a_session_opens() {
    for close in [false, true] {
        let w = World::new();
        ready(&w, 1).await;
        let (_creates, release) = making(&w).await;
        let person = w.run();
        if close {
            person.issue_close("web", 1, "not needed").await.unwrap();
        } else {
            person.issue_wait_for_human("web", 1, "which one?").await.unwrap();
        }
        release.send(()).unwrap();
        assert!(bounded("its worktree", w.app.start_made()).await);
        let started = w.tick_alone().await.started.expect("the start's end is told");
        assert!(started["ended"].is_string(), "{started}");
        bounded("its worktree's removal", w.app.beside_ended()).await;
        assert_eq!(opened(&w), 0, "no session opened");
        assert!(!tree(&w, 1).exists() && !branch(&w, 1), "the worktree nobody worked in goes");
        let i = issue(&w).await;
        assert_eq!(i["status"], if close { "closed" } else { "waiting_for_human" }, "{i}");
        assert_eq!((&i["worker"], &i["claim"]), (&Value::Null, &Value::Null), "{i}");
        assert_eq!(w.tick_starts().await.started, None);
        assert_eq!(w.doctor().await["starting"], json!([]));
    }
}

/// The tick after a worktree that failed says why, its issue free for the next start.
#[tokio::test]
async fn a_worktree_that_fails_frees_its_issue_and_the_next_start_is_another_attempt() {
    let w = World::new();
    ready(&w, 1).await;
    let (_creates, release) = making(&w).await;
    // Its branch is there already: git refuses the worktree.
    w.git(&w.dir.join("repos/web"), &["branch", "factorium/web-1-1", "main"]).unwrap();
    release.send(()).unwrap();
    assert!(bounded("its worktree failing", w.app.start_made()).await);
    let failed = w.app.tick().await.expect_err("the tick that takes it up says why");
    assert_eq!(failed.code, "backend", "{failed:?}");
    assert!(failed.message.contains("git worktree add failed"), "{failed:?}");
    let i = issue(&w).await;
    assert_eq!((&i["worker"], &i["claim"], &i["status"]), (&Value::Null, &Value::Null, &json!("ready")), "{i}");
    assert_eq!(opened(&w), 0);
    let again = starts(&w.app).await.unwrap().started.expect("it starts again");
    assert_eq!(again["worker"], json!(worker_id("web", 1, 2)));
}

/// What `git worktree add` leaves when it is killed: its branch, git's record of the worktree
/// locked as it initializes, and some of its files, the rest deleted as git's status reads it.
fn half_written(w: &World, at: &Path) {
    let repo = w.dir.join("repos/web");
    let path = at.to_string_lossy();
    w.git(&repo, &["worktree", "add", "-q", "--no-checkout", "-b", "factorium/web-1-1", &path, "origin/proving"])
        .unwrap();
    std::fs::write(at.join("README"), "ha").unwrap();
    std::fs::write(repo.join(".git/worktrees/web-1-1/locked"), "initializing").unwrap();
}

#[tokio::test]
async fn a_daemon_that_dies_as_a_worktree_is_half_written_frees_its_issue_and_the_worktree_goes() {
    let w = World::new();
    ready(&w, 1).await;
    let (_creates, release) = backend_held(&w, BackendCall::Create, "web-1-1");
    let dead = w.run();
    dead.tick().await.unwrap();
    w.until(async || issue(&w).await["worker"].is_string()).await;
    half_written(&w, &tree(&w, 1));

    // The dead daemon's own call never answers it.
    let new = w.run();
    new.daemon_start().await.unwrap();
    bounded("its removal", new.beside_ended()).await;
    let i = issue(&w).await;
    assert_eq!((&i["worker"], &i["claim"], &i["status"]), (&Value::Null, &Value::Null, &json!("ready")), "{i}");
    assert!(!tree(&w, 1).exists(), "half written, nobody worked in it");
    assert!(!branch(&w, 1), "and its branch");
    let listed = w.git(&w.dir.join("repos/web"), &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!listed.contains("web-1-1"), "and git's record of it: {listed}");
    let again = starts(&new).await.unwrap().started.expect("it starts again");
    assert_eq!(again["worker"], json!(worker_id("web", 1, 2)));
    drop(release);
}

/// The time the daemon saw the host sleep is not the backend's, as its own doctor counts it.
#[tokio::test]
async fn a_worktree_in_the_making_as_the_host_slept_is_no_finding_of_the_daemon() {
    let w = World::new();
    ready(&w, 1).await;
    let (_creates, release) = making(&w).await;
    w.clock.advance_wall(20 * 60_000);
    w.tick_alone().await;
    let doctor = w.app.doctor().await.unwrap();
    assert_eq!(doctor["starting"][0]["issue"], "web#1", "{}", doctor["starting"]);
    assert!(!crate::fixture::finding_keys(&doctor).contains(&"start:web#1".to_string()), "{doctor}");
    drop(release);
}

/// Nothing times the backend: one that hangs holds every start, and doctor says so.
#[tokio::test]
async fn a_worktree_ten_minutes_in_the_making_is_a_finding() {
    let w = World::new();
    ready(&w, 1).await;
    let (_creates, release) = making(&w).await;
    w.advance(9);
    assert!(w.finding("start:web#1").await.is_none());
    w.advance(2);
    let what = w.finding("start:web#1").await.expect("a finding")["what"].to_string();
    assert!(what.contains("web#1 has been making its worktree for 11 min"), "{what}");
    drop(release);
    assert!(bounded("its worktree", w.app.start_made()).await);
    assert!(w.tick_alone().await.started.is_some());
    assert!(w.finding("start:web#1").await.is_none());
}

/// Doctor is another process than the daemon that saw the host sleep: it reads the time awake too.
#[tokio::test]
async fn doctor_as_its_own_process_counts_a_start_by_its_time_awake() {
    let w = World::new();
    ready(&w, 1).await;
    let (_creates, _release) = making(&w).await;
    w.clock.advance_wall(20 * 60_000);
    w.tick_alone().await;
    assert_eq!(w.finding("start:web#1").await, None, "asleep 20 min, awake none");
    w.advance(11);
    let what = w.finding("start:web#1").await.expect("a finding")["what"].to_string();
    assert!(what.contains("web#1 has been making its worktree for 11 min"), "{what}");
}
