//! The start's verdicts: every reason that holds a ready issue holds the
//! tick's start of it, and doctor names that same reason for it (its
//! `ready`); the held finding keys on the reason's kind, never its text.

use std::sync::{Arc, Mutex};

use factorium::host::Host;
use factorium_domain::issue::{Blocker, On, Wait};
use serde_json::{Value, json};

use crate::fixture::{BackendCall, CLAUDE, FakeHost, GIB, World, another, worktree};

/// The tick does not start `issue`, and doctor's verdict on it names `kind`.
async fn held_by(w: &World, issue: &str, kind: &str) {
    let t = w.tick().await;
    assert!(t.started.as_ref().is_none_or(|s| s["issue"] != issue), "{issue} started: {t:?}");
    let d = w.doctor().await;
    let ready = d["ready"].as_array().unwrap_or_else(|| panic!("no ready: {d}"));
    let v = ready.iter().find(|v| v["issue"] == issue).unwrap_or_else(|| panic!("no verdict on {issue}: {d}"));
    let kinds: Vec<&Value> = v["holds"].as_array().unwrap().iter().map(|h| &h["kind"]).collect();
    assert!(kinds.contains(&&json!(kind)), "{issue} held by {kind}: {v}");
    let why = v["holds"].as_array().unwrap().iter().find(|h| h["kind"] == kind).unwrap()["why"].as_str().unwrap();
    assert!(why.starts_with(&format!("{}: ", kind.replace('_', " "))), "said as its kind: {why}");
}

async fn one_ready(w: &World) {
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
}

#[tokio::test]
async fn memory_disk_and_the_kit_each_hold_the_tick_and_doctor_names_them() {
    let w = World::new();
    one_ready(&w).await;
    w.host.reading.lock().unwrap().memory_free = 5;
    held_by(&w, "web#1", "memory").await;
    w.host.reading.lock().unwrap().memory_free = 60;
    w.host.reading.lock().unwrap().disk_free = GIB;
    held_by(&w, "web#1", "disk").await;

    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    held_by(&w, "web#1", "kit").await;
}

#[tokio::test]
async fn a_blocker_its_time_and_the_cap_each_hold_the_tick_and_doctor_names_them() {
    let w = World::new();
    one_ready(&w).await;
    w.app.issue_wait_for_human("web", 1, "not yet").await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[Wait::new(Blocker::Here(1), "needs a")]).await.unwrap();
    held_by(&w, "web#2", "blocker").await;
    let at = w.app_now() + 3_600_000;
    w.app.issue_add("web", "c", "body", false, &[Wait { by: Blocker::NotBefore(at), why: None }]).await.unwrap();
    held_by(&w, "web#3", "not_before").await;
    assert_eq!(w.doctor().await["not_before"][0]["issue"], "web#3", "doctor's not_before, from the same verdicts");

    let w = World::new();
    one_ready(&w).await;
    w.app.settings_set(Some("workers_per_checkout"), Some(1)).await.unwrap();
    assert!(w.tick().await.started.is_some());
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    held_by(&w, "web#2", "cap").await;
    assert_eq!(w.doctor().await["capped"][0]["waiting"], json!(["web#2"]));
}

#[tokio::test]
async fn a_claim_and_a_lacking_role_each_hold_the_tick_and_doctor_names_them() {
    let w = World::new();
    claimed(&w, 1).await;
    held_by(&w, "web#1", "claim").await;

    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let role = w.host.home().join("roles").join("ios");
    std::fs::create_dir_all(&role).unwrap();
    std::fs::write(role.join("rolesmith.toml"), "[[role]]\nname = \"coder\"\n").unwrap();
    let role = role.to_string_lossy().into_owned();
    w.host.programs.rolesmith.lock().unwrap().lacks_entry(&role, "apple-id");
    let on = On { role: Some(role), account: None, model: None };
    w.app.issue_add_on("web", "a", "body", None, &[], on).await.unwrap();
    // Its check runs beside the first tick; the next reads what it found.
    w.tick().await;
    crate::fixture::bounded("the role's check", w.app.beside_ended()).await;
    held_by(&w, "web#1", "role").await;
}

/// `web#n`, readied with its worker's worktree kept, then claimed by a
/// start-over whose process died with it (this process, alive).
async fn claimed(w: &World, n: u64) {
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    kept(w, n).await;
    claim(w, n);
}

/// `web#n` started, its worktree holding a commit, waiting for a person, readied again.
async fn kept(w: &World, n: u64) {
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.commit(&worktree(&w.worker_on("web", n).await), "kept.txt", "x");
    w.app.issue_wait_for_human("web", n, "later").await.unwrap();
    w.app.issue_ready("web", n).await.unwrap();
}

/// A start-over of `web#n` that dies while it removes the worktree, its claim left.
fn claim(w: &World, n: u64) {
    claim_on(&w.db, &w.host, n);
}

fn claim_on(db: &std::path::Path, host: &Arc<FakeHost>, n: u64) {
    host.programs.backend.on(BackendCall::Remove, |_: &str| panic!("the start-over's process dies"));
    let died = another(db, host, move |app| async move { app.issue_start_over("web", n, "x").await });
    assert!(died.is_err(), "it died");
}

/// Two issues each claimed between the tick's read and its take: one held
/// episode, keyed on the kind, not on which issue.
#[tokio::test]
async fn a_held_finding_for_two_different_claimed_issues_has_one_key() {
    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    kept(&w, 1).await;
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    kept(&w, 2).await;
    w.advance(1);
    w.app.issue_ready("web", 1).await.unwrap();
    // web#2 ready longest, it is read first.
    for n in [2, 1] {
        // The second pick of the tick is the start's own, after the verdicts read the kit.
        let picks = Arc::new(Mutex::new(0));
        let (db, host) = (w.db.clone(), w.host.clone());
        w.host.programs.stablehand.lock().unwrap().during = Some(Box::new(move || {
            let mut p = picks.lock().unwrap();
            *p += 1;
            if *p == 2 {
                claim_on(&db, &host, n);
            }
        }));
        let t = w.tick().await;
        w.host.programs.stablehand.lock().unwrap().during = None;
        assert!(t.started.is_none(), "{t:?}");
        assert!(t.held.as_deref().unwrap().starts_with(&format!("claim: web#{n}: ")), "{t:?}");
    }
    w.advance(31);
    let held: Vec<String> = w.finding_keys().await.into_iter().filter(|k| k.starts_with("held:")).collect();
    assert_eq!(held, ["held:claim"]);
}
