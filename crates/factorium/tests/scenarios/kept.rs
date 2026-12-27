//! Kept worktrees when the proving tip cannot be read (ADR 0021): what a
//! worktree holds is unknown, so it is held. A start refuses and takes
//! nothing; a worker that ends keeps its worktree; start-over discards it,
//! keeping its branch.

use std::path::PathBuf;

use serde_json::json;

use crate::fixture::{
    BackendCall, CLAUDE, KeptTrace, LOOK, STUCK, TAPS, World, bounded, comments, findings, id, keyed, paused, starts,
    tap, worker, worktree,
};

/// The branch a comment of factorium's names, in backticks, which a git
/// branch of `web` must be.
fn named_branch(w: &World, text: &str) -> String {
    let branch = text.split('`').nth(1).unwrap_or_else(|| panic!("names no branch: {text}"));
    let repo = w.dir.join("repos").join("web");
    assert!(w.git(&repo, &["rev-parse", "--verify", &format!("refs/heads/{branch}")]).is_ok(), "{text}");
    branch.to_string()
}

/// Hides `web`'s remote, so its proving tip cannot be fetched, until `back`.
struct Unreachable {
    at: PathBuf,
    away: PathBuf,
}

impl Unreachable {
    fn web(w: &World) -> Unreachable {
        let at = w.dir.join("remotes").join("web.git");
        let away = w.dir.join("remotes").join("web.git.away");
        std::fs::rename(&at, &away).unwrap();
        Unreachable { at, away }
    }

    fn back(self) {
        std::fs::rename(&self.away, &self.at).unwrap();
    }
}

/// Runs `line` as an abandon of a worktree of `web` keeps its branch: its work is committed, and
/// the abandon has not looked at the worktree again.
fn once_kept(w: &World, line: &str) {
    let hook = w.dir.join("repos/web/.git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let kept = "[ \"$1\" = committed ] && grep -q -- '-abandoned$' || exit 0";
    std::fs::write(&hook, format!("#!/bin/sh\n{kept}\n{line}\n")).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// `web` with issue 1 waiting for a human, its worker's worktree holding `own` commits
/// of its own; answers that worktree.
async fn waiting_for_human(w: &World, own: bool) -> PathBuf {
    let tree = worktree(&w.working(CLAUDE, "t").await);
    if own {
        w.commit(&tree, "kept.txt", "x");
    }
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    tree
}

#[tokio::test]
async fn a_start_with_the_proving_tip_unread_takes_nothing_and_resumes_once_it_reads() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let away = Unreachable::web(&w);
    let refused = starts(&w.app).await.unwrap_err();
    assert_eq!(refused.code, "git", "{refused:?}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "nothing taken");
    assert!(tree.exists(), "the kept worktree stays");

    away.back();
    *w.host.programs.backend.refuse_open.lock().unwrap() = true;
    assert!(starts(&w.app).await.is_err(), "the session does not open");
    *w.host.programs.backend.refuse_open.lock().unwrap() = false;
    let again = w.tick().await.started.unwrap();
    assert_eq!(
        again["worker"],
        json!(factorium_domain::worker_id("web", 1, 3)),
        "attempt 2 was the refused open; the unread tip spent none"
    );
    assert_eq!(again["worktree"], json!(tree), "the attempt that never started kept nothing, the one before did");
}

#[tokio::test]
async fn closing_with_the_proving_tip_unread_removes_the_worktree_and_keeps_its_branch() {
    let w = World::new();
    let tree = worktree(&w.working(CLAUDE, "t").await);
    let away = Unreachable::web(&w);
    let closed = w.app.issue_close("web", 1, "not needed").await.unwrap();
    away.back();
    // It holds nothing of its own, but that cannot be read: its branch is kept.
    assert_eq!(closed["abandoned"], "factorium/web-1-1-abandoned");
    assert!(!tree.exists(), "the worktree is gone");
}

/// A closed issue's worktree that the backend would not remove; answers the
/// worktree, holding a commit and a change of its own.
async fn left_by_a_close(w: &World) -> PathBuf {
    let tree = worktree(&w.working(CLAUDE, "t").await);
    w.commit(&tree, "kept.txt", "x");
    std::fs::write(tree.join("wip.txt"), "half done").unwrap();
    w.host.programs.fault("remove-refused", true);
    let refused = w.app.issue_close("web", 1, "not needed").await.unwrap_err();
    assert_eq!(refused.code, "backend", "{refused:?}");
    w.host.programs.fault("remove-refused", false);
    assert!(tree.exists());
    tree
}

#[tokio::test]
async fn closing_an_issue_removes_its_kept_worktree_and_keeps_its_branch() {
    let w = World::new();
    let tree = worktree(&w.working(CLAUDE, "t").await);
    w.commit(&tree, "kept.txt", "x");
    std::fs::write(tree.join("wip.txt"), "half done").unwrap();
    let closed = w.app.issue_close("web", 1, "superseded").await.unwrap();
    assert_eq!(closed["status"], "closed");
    assert_eq!(closed["discarded"], json!(tree));
    assert!(!tree.exists(), "the worktree is gone");
    let old = "factorium/web-1-1-abandoned";
    assert_eq!(closed["abandoned"], old);
    let repo = w.dir.join("repos").join("web");
    assert_eq!(w.git(&repo, &["show", &format!("{old}:kept.txt")]).unwrap(), "x");
    assert_eq!(w.git(&repo, &["show", &format!("{old}:wip.txt")]).unwrap(), "half done");
    assert!(w.git(&repo, &["rev-parse", "--verify", "factorium/web-1-1"]).is_err(), "only the abandoned one");
    let last = comments(&closed).last().unwrap().clone();
    assert_eq!(last["by"], "factorium", "{last}");
    assert_eq!(named_branch(&w, last["text"].as_str().unwrap()), old, "{last}");
}

#[tokio::test]
async fn closing_an_issue_waiting_for_a_human_removes_the_worktree_it_kept() {
    let w = World::new();
    let tree = waiting_for_human(&w, false).await;
    assert!(tree.exists(), "waiting for a human, it is kept");
    let closed = w.app.issue_close("web", 1, "dropped").await.unwrap();
    assert!(!tree.exists(), "closed, it goes");
    assert_eq!(closed["abandoned"], "factorium/web-1-1-abandoned");
    assert_eq!(comments(&closed).len(), 1, "{closed}");
}

#[tokio::test]
async fn closing_an_issue_with_no_worktree_left_says_nothing_of_one() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let closed = w.app.issue_close("web", 1, "dropped").await.unwrap();
    assert_eq!((closed["abandoned"].clone(), closed["comments"].clone()), (json!(null), json!([])));

    // An issue of a checkout off the list closes all the same.
    w.app.issue_add("web", "u", "body", true, &[]).await.unwrap();
    w.app.checkout_remove("web").await.unwrap();
    assert_eq!(w.app.issue_close("web", 2, "dropped").await.unwrap()["status"], "closed");
}

#[tokio::test]
async fn doctor_finds_a_worktree_no_open_issue_owns_and_discard_fixes_it() {
    let w = World::new();
    let tree = left_by_a_close(&w).await;
    let key = |p: &std::path::Path| format!("worktree:{}", p.display());
    let real = tree.canonicalize().unwrap();
    let found = w.finding(&key(&tree)).await.or(w.finding(&key(&real)).await).expect("doctor names it");
    assert!(found["what"].as_str().unwrap().contains("web#1 is closed"), "{found}");
    assert!(found["fix"].as_str().unwrap().contains("factorium discard"), "{found}");

    w.app.settings_set_given(Some("backend"), Some("factorium-orca")).await.unwrap();
    w.host.ran.lock().unwrap().clear();
    let done = w.run().discard_orphaned(&tree).await.unwrap();
    assert!(w.host.ran.lock().unwrap().iter().any(|l| l.starts_with("factorium-rex worktree remove ")));
    assert_eq!(done["abandoned"], "factorium/web-1-1-abandoned");
    assert!(!tree.exists());
    let repo = w.dir.join("repos").join("web");
    assert_eq!(w.git(&repo, &["show", "factorium/web-1-1-abandoned:wip.txt"]).unwrap(), "half done");
    assert!(w.finding(&key(&tree)).await.is_none() && w.finding(&key(&real)).await.is_none(), "fixed");
    assert!(done["why"].as_str().unwrap().contains("web#1 is closed"), "{done}");
    // The close named the branch before it closed; a closed issue takes no more comments.
    let last = w.comments("web", 1).await.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("`factorium/web-1-1-abandoned`"), "{last}");
}

#[tokio::test]
async fn doctor_leaves_an_open_issue_s_worktrees_and_discard_refuses_them() {
    let w = World::new();
    let live = worktree(&w.working(CLAUDE, "t").await);
    let d = w.app.doctor().await.unwrap();
    let named = !keyed(&d, "worktree:").is_empty();
    assert!(!named, "{d}");
    let refused = w.app.discard_orphaned(&live).await.unwrap_err();
    assert_eq!(refused.code, "not_orphaned");
    assert!(live.exists());

    // An older attempt's worktree, and one of an issue this database does not hold, are no one's.
    let repo = w.dir.join("repos").join("web");
    let tip = w.remote_tip("web", "proving");
    for (name, why) in [
        ("web-1-0", "attempt 0 is neither web#1's last started (1) nor starting"),
        ("web-9-1", "web#9 is not an issue here"),
    ] {
        let at = w.dir.join("worktrees").join(name);
        let branch = format!("factorium/{name}");
        w.git(&repo, &["worktree", "add", "--quiet", "-b", &branch, &at.to_string_lossy(), &tip]).unwrap();
        let d = w.app.doctor().await.unwrap();
        let f = findings(&d).iter().find(|f| f["what"].as_str().unwrap().contains(&branch));
        assert!(f.expect("named")["what"].as_str().unwrap().contains(why), "{d}");
        let done = w.app.discard_orphaned(&at).await.unwrap();
        assert_eq!(done["abandoned"], format!("{branch}-abandoned"));
        assert!(!at.exists());
    }
    // The older attempt's issue is open: a comment names the branch.
    let comments = w.comments("web", 1).await;
    let said: Vec<&str> = comments.iter().map(|c| c["text"].as_str().unwrap()).collect();
    let older = said.iter().find(|t| t.contains("attempt 0")).expect("named");
    assert_eq!(named_branch(&w, older), "factorium/web-1-0-abandoned", "{said:?}");
}

#[tokio::test]
async fn a_kept_worktree_a_later_attempt_resumed_is_that_attempt_s_and_not_orphaned() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["worker"], json!(factorium_domain::worker_id("web", 1, 2)));
    assert_eq!(again["worktree"], json!(tree), "attempt 2 goes on in attempt 1's worktree, on its branch");
    let d = w.app.doctor().await.unwrap();
    assert!(keyed(&d, "worktree:").is_empty(), "{d}");
    let refused = w.app.discard_orphaned(&tree).await.unwrap_err();
    assert_eq!(refused.code, "not_orphaned");
    assert!(tree.exists());
}

#[tokio::test]
async fn a_stop_as_a_later_attempt_resumes_a_kept_worktree_leaves_its_work() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    w.begun().await;
    w.run().issue_wait_for_human("web", 1, "which one?").await.unwrap();
    let ended = w.tick_alone().await.started.expect("the start's end is told");
    assert!(ended["ended"].is_string(), "{ended}");
    crate::fixture::bounded("a removal", w.app.beside_ended()).await;
    assert!(tree.join("kept.txt").exists(), "attempt 1's work stays");
}

#[tokio::test]
async fn starting_over_with_the_proving_tip_unread_discards_the_worktree_and_keeps_its_branch() {
    let w = World::new();
    let tree = waiting_for_human(&w, false).await;
    let away = Unreachable::web(&w);
    let over = w.app.issue_start_over("web", 1, "wrong approach").await.unwrap();
    assert_eq!(over["discarded"], json!(tree));
    assert_eq!(over["abandoned"], "factorium/web-1-1-abandoned");
    assert!(!tree.exists(), "the worktree is gone");
    let said = comments(&over).last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(said.starts_with("Started over: attempt 1's worktree"), "{said}");
    assert_eq!(named_branch(&w, &said), "factorium/web-1-1-abandoned");
    away.back();

    w.app.issue_ready("web", 1).await.unwrap();
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["worktree"], json!(w.dir.join("worktrees").join("web-1-2")), "a new worktree");
}

#[tokio::test]
async fn discarding_an_older_attempt_s_worktree_names_that_attempt_and_its_kept_branch() {
    let w = World::new();
    // Attempt 1 held nothing of its own: attempt 2 starts afresh, and attempt 1's worktree is left behind.
    let old = waiting_for_human(&w, false).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["worker"], json!(factorium_domain::worker_id("web", 1, 2)));
    assert!(old.exists());
    w.app.discard_orphaned(&old).await.unwrap();
    let last = w.comments("web", 1).await.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.starts_with("Discarded attempt 1's worktree"), "{last}");
    assert_eq!(named_branch(&w, &last), "factorium/web-1-1-abandoned");
}

#[tokio::test]
async fn a_start_undone_with_the_proving_tip_unread_leaves_its_worktree_to_doctor() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.begun().await;
    // Its session does not open, and by then the proving tip cannot be read:
    // what its new worktree holds is unknown, so the undone start keeps it.
    let (at, away) = (w.dir.join("remotes").join("web.git"), w.dir.join("remotes").join("web.git.away"));
    let (from, to) = (at.clone(), away.clone());
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        if dir.contains("web-1-") && from.exists() {
            std::fs::rename(&from, &to).unwrap()
        }
    });
    *w.host.programs.backend.refuse_open.lock().unwrap() = true;
    assert!(w.app.tick().await.is_err(), "the session does not open");
    w.host.programs.backend.off(BackendCall::Open);
    std::fs::rename(&away, &at).unwrap();
    let tree = w.dir.join("worktrees").join("web-1-1");
    assert!(tree.exists(), "held");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "the issue is free");

    // No attempt started: doctor names it all the same (factorium#187), and discard fixes it.
    let real = tree.canonicalize().unwrap();
    let found = w.finding(&format!("worktree:{}", real.display())).await;
    let found = found.or(w.finding(&format!("worktree:{}", tree.display())).await).expect("doctor names it");
    assert!(
        found["what"].as_str().unwrap().contains("attempt 1 is neither web#1's last started (none) nor starting"),
        "{found}"
    );
    assert_eq!(w.app.discard_orphaned(&tree).await.unwrap()["abandoned"], "factorium/web-1-1-abandoned");
    assert!(!tree.exists());
}

/// Worker `wk` writes token `n` (`w<n>.txt`) in its worktree, not committed.
fn writes(wk: &serde_json::Value, n: u64) {
    std::fs::write(worktree(wk).join(format!("w{n}.txt")), "x").unwrap();
}

/// Worker `wk` commits what its worktree holds.
fn commits(w: &World, wk: &serde_json::Value) {
    w.git(&worktree(wk), &["add", "-A"]).unwrap();
    w.git(&worktree(wk), &["commit", "--quiet", "-m", "work"]).unwrap();
}

/// A worktree's life, each step recorded as the model's state
/// (models/Worktrees.tla; the gate checks the kept run,
/// models/worktrees-run.jsonl): attempt 1 works, ends kept; attempt 2
/// resumes it, ends; with the tip unread, start-over discards it, keeping
/// its branch; attempt 3 starts afresh and lands, and its worktree goes.
#[tokio::test]
async fn a_worktree_s_life_from_start_to_close_is_a_behaviour_of_its_model() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let mut t = KeptTrace::default();
    w.tick().await;
    t.step(&w, "start").await;
    let first = worker(&w.app).await;
    writes(&first, 1);
    t.step(&w, "edit").await;
    commits(&w, &first);
    t.step(&w, "commit").await;
    writes(&first, 2);
    t.step(&w, "edit").await;
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    t.step(&w, "ends").await;
    w.app.issue_ready("web", 1).await.unwrap();
    t.step(&w, "ready").await;
    let again = w.tick().await.started.unwrap();
    t.step(&w, "start").await;
    assert_eq!(again["worktree"], json!(worktree(&first)), "attempt 2 resumes attempt 1's worktree");
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    t.step(&w, "ends").await;
    let away = Unreachable::web(&w);
    t.step(&w, "tip").await;
    w.app.issue_start_over("web", 1, "wrong approach").await.unwrap();
    t.step(&w, "start-over").await;
    away.back();
    t.step(&w, "tip").await;
    w.app.issue_ready("web", 1).await.unwrap();
    t.step(&w, "ready").await;
    w.tick().await;
    t.step(&w, "start").await;
    let third = worker(&w.app).await;
    writes(&third, 3);
    t.step(&w, "edit").await;
    commits(&w, &third);
    t.step(&w, "commit").await;
    w.app.worker_done(id(&third), None).await.unwrap();
    w.tick().await;
    t.step(&w, "land").await;
    assert!(!worktree(&third).exists(), "landed, it goes");
}

#[tokio::test]
async fn a_start_under_way_is_no_doctor_finding() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    // doctor, as another process, while the start opens its session: its worktree is made, its worker not yet recorded.
    let found = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), std::sync::Arc::downgrade(&w.host), found.clone());
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        let doctor =
            crate::fixture::another(&db, &host.upgrade().unwrap(), |app| async move { app.doctor().await.unwrap() });
        into.lock().unwrap().push(doctor.unwrap());
    });
    w.tick().await.started.unwrap();
    w.host.programs.backend.off(BackendCall::Open);
    let found = found.lock().unwrap();
    assert!(!found.is_empty(), "doctor ran during the start");
    for d in found.iter() {
        assert!(keyed(d, "worktree:").is_empty(), "{d}");
    }
}

#[tokio::test]
async fn a_later_attempt_s_start_is_no_finding_while_under_way_and_one_once_undone() {
    let w = World::new();
    worktree(&w.working(CLAUDE, "t").await);
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    // Attempt 2's session does not open: doctor runs, as another process, while
    // it opens; then the proving tip cannot be read, so its undone start keeps its worktree.
    let found = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), std::sync::Arc::downgrade(&w.host), found.clone());
    let (at, away) = (w.dir.join("remotes").join("web.git"), w.dir.join("remotes").join("web.git.away"));
    let (from, to) = (at.clone(), away.clone());
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        let doctor =
            crate::fixture::another(&db, &host.upgrade().unwrap(), |app| async move { app.doctor().await.unwrap() });
        into.lock().unwrap().push(doctor.unwrap());
        if from.exists() {
            std::fs::rename(&from, &to).unwrap();
        }
    });
    *w.host.programs.backend.refuse_open.lock().unwrap() = true;
    assert!(starts(&w.app).await.is_err(), "the session does not open");
    w.host.programs.backend.off(BackendCall::Open);
    std::fs::rename(&away, &at).unwrap();
    let second = w.dir.join("worktrees").join("web-1-2");
    assert!(second.exists(), "held");
    let named = |d: &serde_json::Value| keyed(d, "worktree:").into_iter().filter(|k| k.ends_with("web-1-2")).count();
    let during = found.lock().unwrap().clone();
    assert!(
        !during.is_empty() && during.iter().all(|d| named(d) == 0),
        "under way, attempt 2's is no finding: {during:?}"
    );
    let d = w.app.doctor().await.unwrap();
    let f = findings(&d).iter().find(|f| f["key"].as_str().unwrap().ends_with("web-1-2")).expect("undone, it is one");
    assert!(f["what"].as_str().unwrap().contains("attempt 2 is neither web#1's last started (1) nor starting"), "{f}");
}

/// Runs one tick of a daemon (its own App, on `w`'s database) that dies
/// between the backend's new worktree and the start's record: its fake backend's
/// hook panics as its terminal opens, `then` run first.
fn a_daemon_dies_mid_start(w: &World, then: impl FnMut() + Send + 'static) {
    let mut then = then;
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        if !dir.contains("web-1-") {
            return;
        }
        then();
        panic!("the daemon dies");
    });
    let (db, host) = (w.db.clone(), w.host.clone());
    let dying = std::thread::spawn(move || {
        let app = factorium::App::open(&db, "owner", host).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(starts(&app))
    });
    assert!(dying.join().is_err(), "it died");
    w.host.programs.backend.off(BackendCall::Open);
}

#[tokio::test]
async fn a_daemon_that_died_mid_start_frees_its_issue_when_it_starts_again() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    a_daemon_dies_mid_start(&w, || {});
    let tree = w.dir.join("worktrees").join("web-1-1");
    assert!(tree.exists(), "its worktree was made");
    assert_ne!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "taken, never started");

    // The daemon starts again: the issue is free, its worktree (holding nothing) goes, and it starts again.
    let restarted = w.run();
    restarted.daemon_start().await.unwrap();
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "the issue is free");
    assert!(!tree.exists(), "it held nothing: it goes");
    let again = starts(&restarted).await.unwrap().started.expect("it starts again");
    assert_eq!(again["worker"], json!(factorium_domain::worker_id("web", 1, 2)));
}

#[tokio::test]
async fn a_daemon_that_died_mid_start_leaves_its_held_worktree_to_doctor() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    // The worktree is made; then the proving tip cannot be read, and the daemon dies.
    let (at, away) = (w.dir.join("remotes").join("web.git"), w.dir.join("remotes").join("web.git.away"));
    let (from, to) = (at.clone(), away.clone());
    a_daemon_dies_mid_start(&w, move || std::fs::rename(&from, &to).unwrap());
    let restarted = w.run();
    restarted.daemon_start().await.unwrap();
    let tree = w.dir.join("worktrees").join("web-1-1");
    assert!(tree.exists(), "with the tip unread, held");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "the issue is free");
    let d = w.app.doctor().await.unwrap();
    let f = findings(&d).iter().find(|f| f["key"].as_str().unwrap().ends_with("web-1-1")).expect("a finding");
    assert!(
        f["what"].as_str().unwrap().contains("attempt 1 is neither web#1's last started (none) nor starting"),
        "{f}"
    );
    std::fs::rename(&away, &at).unwrap();
    assert!(starts(&restarted).await.unwrap().started.is_some(), "it starts again");
}

/// factorium#189, behaviour 1: a tick, as another process, between
/// start-over's read (no worker, a kept worktree) and its act (the
/// worktree's removal). The claim start-over holds keeps the tick from
/// taking the issue, so no worker resumes the worktree it removes; the
/// next tick starts afresh, and the work is on the kept branch.
#[tokio::test]
async fn a_tick_during_a_start_over_starts_no_worker_in_the_worktree_it_removes() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let during = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), w.host.clone(), during.clone());
    w.host.programs.backend.on(BackendCall::Remove, move |_: &str| {
        let started =
            crate::fixture::another(&db, &host, |app| async move { app.tick().await.map(|t| t.started) }).unwrap();
        into.lock().unwrap().push(started.map_err(|r| r.to_string()));
    });
    w.app.issue_start_over("web", 1, "wrong approach").await.unwrap();
    w.host.programs.backend.off(BackendCall::Remove);
    let during = during.lock().unwrap().clone();
    assert!(!during.is_empty(), "a tick ran during the start-over");
    assert!(during.iter().all(|t| matches!(t, Ok(None))), "it started no worker: {during:?}");
    assert!(!tree.exists(), "start-over removed it");
    let next = w.tick().await.started.expect("the next tick starts");
    assert_ne!(next["worktree"], json!(tree), "afresh, not in the removed worktree");
    assert!(PathBuf::from(next["worktree"].as_str().unwrap()).exists());
    let repo = w.dir.join("repos").join("web");
    assert!(w.git(&repo, &["show", "factorium/web-1-1-abandoned:kept.txt"]).is_ok(), "the work is kept");
}

/// The owner's stop during a start: `issue close` or
/// `issue wait-for-human`, as another process, while a tick's start opens
/// its worker's session (its worktree made, its worker not yet recorded).
/// The stop is never refused for the start: it is answered, and the start,
/// once it records its worker, ends it as the stop would have, its
/// worktree kept, its answer saying why. Answers the stop's answer, the
/// tick's start, and the ended worker's worktree.
async fn stopped_during_a_start(stop: &'static str) -> (World, serde_json::Value, serde_json::Value, PathBuf) {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let during = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), w.host.clone(), during.clone());
    // Once: its worker's terminal; the watch's opens too.
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        if !dir.contains("web-1-") || !into.lock().unwrap().is_empty() {
            return;
        }
        let stopped = crate::fixture::another(&db, &host, move |app| async move {
            match stop {
                "close" => app.issue_close("web", 1, "no").await,
                _ => app.issue_wait_for_human("web", 1, "ask").await,
            }
        })
        .unwrap();
        into.lock().unwrap().push(stopped.map_err(|r| (r.code, r.message)));
    });
    let started = w.tick().await.started.expect("the start goes on");
    w.host.programs.backend.off(BackendCall::Open);
    let during = during.lock().unwrap().clone();
    assert_eq!(during.len(), 1, "a {stop} ran during the start");
    let answered = during[0].clone().expect("never refused for a start");
    assert!(w.app.workers(false).await.unwrap()["workers"].as_array().unwrap().is_empty(), "no worker of it is live");
    let tree = PathBuf::from(started["worktree"].as_str().unwrap());
    assert!(tree.exists(), "its worktree is kept");
    (w, answered, started, tree)
}

#[tokio::test]
async fn a_close_during_a_start_wins_and_the_start_ends_its_worker() {
    let (w, answered, started, _) = stopped_during_a_start("close").await;
    assert_eq!(answered["status"], json!("closed"), "{answered}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], json!("closed"));
    assert_eq!(started["ended"], json!("its issue closed: no"), "the tick says why: {started}");
}

#[tokio::test]
async fn a_wait_for_human_during_a_start_wins_and_the_start_ends_its_worker() {
    let (w, answered, started, _) = stopped_during_a_start("wait-for-human").await;
    assert_eq!(answered["status"], json!("waiting_for_human"), "{answered}");
    assert_eq!(started["ended"], json!("its issue waits for a person: ask"), "the tick says why: {started}");
    let shown = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!((shown["status"].clone(), shown["worker"].clone()), (json!("waiting_for_human"), json!(null)));
    assert_eq!(shown["claim"], json!(null), "the start's claim is freed");
    w.app.issue_ready("web", 1).await.unwrap();
    assert!(w.tick().await.started.is_some(), "readied, it starts again");
}

/// `issue close` while a start opens its worker's session,
/// then `discard` of its worktree, as another process, once the worker is
/// recorded started and before the start's last look ends it. A started
/// worker not ended works in it: no finding, so the discard is refused
/// and the worktree stays, until the start ends its worker.
#[tokio::test]
async fn a_discard_between_a_closed_start_s_record_and_its_last_look_leaves_the_worktree() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let (db, host) = (w.db.clone(), w.host.clone());
    // Once: its worker's terminal, the first the start opens.
    let mut once = true;
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        if dir.contains("web-1-") && std::mem::take(&mut once) {
            // A comment after the start read the issue is owed to its worker, typed once it is
            // recorded started (pass_early): the discard runs as it is typed.
            let closed = crate::fixture::another(&db, &host, |app| async move {
                app.issue_comment("web", 1, "mind the edge").await?;
                app.issue_close("web", 1, "no").await
            });
            closed.unwrap().expect("never refused for a start");
        }
    });
    let discards = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), w.host.clone(), discards.clone());
    let at = w.dir.join("worktrees").join("web-1-1");
    w.host.programs.backend.on(BackendCall::Send, move |text: &str| {
        if !text.contains("mind the edge") || !into.lock().unwrap().is_empty() {
            return;
        }
        let tree = at.clone();
        let discarded =
            crate::fixture::another(&db, &host, move |app| async move { app.discard_orphaned(&tree).await }).unwrap();
        into.lock().unwrap().push(discarded.map_err(|r| r.code));
    });
    let started = w.tick().await.started.expect("the start goes on");
    w.host.programs.backend.off(BackendCall::Open);
    w.host.programs.backend.off(BackendCall::Send);
    let discards = discards.lock().unwrap().clone();
    assert_eq!(discards.len(), 1, "a discard ran between the record and the last look");
    assert_eq!(discards[0], Err("not_orphaned".to_string()), "a started worker works in it: {discards:?}");
    assert_eq!(started["ended"], json!("its issue closed: no"), "the start ends its worker: {started}");
    let tree = PathBuf::from(started["worktree"].as_str().unwrap());
    assert!(tree.exists(), "its worktree stays");
    let d = w.app.doctor().await.unwrap();
    assert!(findings(&d).iter().any(|f| f["key"].as_str().unwrap().ends_with("web-1-1")), "ended, doctor finds it");
}

/// A start on an issue closed under it holds no claim: it records its worker, and ends it, while a
/// discard that found the worktree before that record keeps its work.
#[tokio::test]
async fn a_discard_whose_worktree_a_worker_started_in_since_it_began_leaves_it() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let held = w.dir.join("held");
    once_kept(&w, &w.holds(&held));
    let (db, host, tree) = (w.db.clone(), w.host.clone(), w.dir.join("worktrees/web-1-1"));
    let (at, begun) = (tree.clone(), held.join("started"));
    let (says, said) = std::sync::mpsc::channel();
    let mut once = Some(says);
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        let Some(says) = once.take_if(|_| dir.contains("web-1-")) else { return };
        let closed = crate::fixture::another(&db, &host, |app| async move { app.issue_close("web", 1, "no").await });
        closed.unwrap().expect("never refused for a start");
        let (db, host, at) = (db.clone(), host.clone(), at.clone());
        std::thread::spawn(move || {
            let discarded =
                crate::fixture::another(&db, &host, move |app| async move { app.discard_orphaned(&at).await });
            let _ = says.send(discarded.unwrap());
        });
        let since = std::time::Instant::now();
        while !begun.exists() {
            assert!(since.elapsed() < STUCK, "the discard keeps the branch");
            std::thread::sleep(LOOK);
        }
    });
    let started = w.tick().await.started.expect("the start goes on");
    assert_eq!(started["ended"], json!("its issue closed: no"), "no worker works in it now: {started}");
    std::fs::write(tree.join("late.txt"), "the worker's").unwrap();
    std::fs::write(held.join("release"), "").unwrap();
    let refused = said.recv_timeout(STUCK).expect("the discard ends").unwrap_err();
    assert_eq!(refused.code, "started_since", "{refused:?}");
    assert_eq!(std::fs::read_to_string(tree.join("late.txt")).unwrap(), "the worker's", "its worktree stays");
}

/// What writes in a worktree as its close abandons it is not in the commit that keeps its work:
/// the worktree is not moved aside with it, and the close, answered on Feishu, says why.
#[tokio::test]
async fn a_worktree_written_to_after_its_work_was_kept_stays_and_the_close_says_so() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    std::fs::write(tree.join("wip.txt"), "half done").unwrap();
    w.owner_set().await;
    w.tick().await;
    w.tick().await;
    once_kept(&w, &format!("echo late >'{}/late.txt'", tree.display()));
    w.feed(TAPS, &tap("e1", &w.card_of(1), json!({"act": "close", "issue": "web#1"}), None));
    let t = w.tick().await;
    let refused: Vec<_> = t.heard.iter().filter_map(|h| h["refused"].as_str()).collect();
    assert!(refused.len() == 1 && refused[0].contains("changed since its work was committed: it is kept"), "{t:?}");
    assert_eq!(std::fs::read_to_string(tree.join("late.txt")).unwrap(), "late\n", "what came late is where it was");
    let kept = |file: &str| w.git(&w.dir.join("repos/web"), &["show", &format!("factorium/web-1-1-abandoned:{file}")]);
    assert_eq!(kept("wip.txt").unwrap(), "half done", "what was there is kept on the branch");
    assert!(kept("late.txt").is_err(), "and what came late is not");
}

/// `issue close` while a start opens its worker's session,
/// then the daemon dies once the worker is recorded started, before the
/// start's last look ends it. The worker is left at work on a closed
/// issue: no finding while it is; the daemon, starting again, ends it,
/// its worktree kept, and doctor then finds that.
#[tokio::test]
async fn a_daemon_that_died_before_a_closed_start_s_last_look_ends_its_worker_when_it_starts_again() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let (db, host) = (w.db.clone(), w.host.clone());
    let mut once = true;
    w.host.programs.backend.on(BackendCall::Open, move |dir: &str| {
        if dir.contains("web-1-") && std::mem::take(&mut once) {
            let closed = crate::fixture::another(&db, &host, |app| async move {
                app.issue_comment("web", 1, "mind the edge").await?;
                app.issue_close("web", 1, "no").await
            });
            closed.unwrap().expect("never refused for a start");
        }
    });
    w.host.programs.backend.on(BackendCall::Send, move |text: &str| {
        assert!(!text.contains("mind the edge"), "the daemon dies");
    });
    let (db, host) = (w.db.clone(), w.host.clone());
    let died = crate::fixture::another(&db, &host, |app| async move { starts(&app).await });
    assert!(died.is_err(), "it died");
    w.host.programs.backend.off(BackendCall::Open);
    w.host.programs.backend.off(BackendCall::Send);
    let tree = w.dir.join("worktrees").join("web-1-1");
    assert_eq!(w.app.workers(false).await.unwrap()["workers"].as_array().unwrap().len(), 1, "left at work");
    let named = |d: &serde_json::Value| findings(d).iter().any(|f| f["key"].as_str().unwrap().ends_with("web-1-1"));
    assert!(!named(&w.app.doctor().await.unwrap()), "a worker works in it: no finding");
    std::fs::write(tree.join("wip.txt"), "held\n").unwrap();
    let refused = w.app.issue_start_over("web", 1, "fresh").await.expect_err("a worker works in it");
    assert_eq!(refused.code, "worked_in", "{refused}");
    assert!(tree.join("wip.txt").exists(), "abandon refused before touching the worktree");

    let started = w.run().daemon_start().await.unwrap();
    assert_eq!(started["stopped"][0]["ended"], json!("its issue closed: no"), "{started}");
    assert!(w.app.workers(false).await.unwrap()["workers"].as_array().unwrap().is_empty(), "it ended");
    assert!(tree.exists(), "its worktree is kept");
    assert!(named(&w.app.doctor().await.unwrap()), "ended, doctor finds it");
}

/// A start-over that dies between its read and its act leaves its claim:
/// while its process is alive (as far as the tick can tell) the issue
/// starts no worker; once it is gone, the next tick clears the claim and
/// resumes the worktree the start-over never removed.
#[tokio::test]
async fn a_claim_whose_process_died_is_cleared_by_the_next_tick() {
    let w = World::new();
    let tree = waiting_for_human(&w, true).await;
    w.app.issue_ready("web", 1).await.unwrap();
    w.host.programs.backend.on(BackendCall::Remove, |_: &str| panic!("the start-over's process dies"));
    let (db, host) = (w.db.clone(), w.host.clone());
    let died = crate::fixture::another(&db, &host, |app| async move { app.issue_start_over("web", 1, "x").await });
    assert!(died.is_err(), "it died");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["claim"]["by"], json!("start_over"));
    assert_eq!(w.tick().await.started, None, "claimed, it does not start");
    *w.host.gone.lock().unwrap() = true;
    let started = w.tick().await.started.expect("its claim cleared, it starts");
    *w.host.gone.lock().unwrap() = false;
    assert_eq!(started["worktree"], json!(tree), "in the worktree the start-over never removed");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["claim"], json!(null));
}

#[tokio::test]
async fn a_daemon_that_died_mid_start_whose_worktree_is_gone_frees_its_issue_with_none() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    a_daemon_dies_mid_start(&w, || {});
    let tree = w.dir.join("worktrees").join("web-1-1");
    w.git(&w.dir.join("repos").join("web"), &["worktree", "remove", "--force", &tree.to_string_lossy()]).unwrap();

    let restarted = w.run();
    let freed = restarted.daemon_start().await.unwrap()["freed"].clone();
    assert_eq!(freed[0]["issue"], "web#1", "{freed}");
    assert_eq!(freed[0]["worktree"], json!(null), "no worktree left to release: {freed}");
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["worker"], json!(null), "the issue is free");
    assert!(starts(&restarted).await.unwrap().started.is_some(), "it starts again");
}

/// `web` with attempt 1's worktree left behind by attempt 2 (as
/// [`discarding_an_older_attempt_s_worktree_names_that_attempt_and_its_kept_branch`]),
/// holding a git worktree of its own at `.slimfit/out/before`, as slimfit's
/// comparison makes: detached at the proving tip attempt 1 started from.
/// Answers attempt 1's worktree and the nested one.
async fn left_holding_a_comparison(w: &World) -> (PathBuf, PathBuf) {
    let old = waiting_for_human(w, false).await;
    let inner = old.join(".slimfit").join("out").join("before");
    // The repo ignores slimfit's output, as this one's `.gitignore` does.
    let exclude = w.dir.join("repos").join("web").join(".git").join("info").join("exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, ".slimfit/out\n").unwrap();
    w.git(&old, &["worktree", "add", "--quiet", "--detach", &inner.to_string_lossy(), "HEAD"]).unwrap();
    w.app.issue_ready("web", 1).await.unwrap();
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["worker"], json!(factorium_domain::worker_id("web", 1, 2)));
    (old, inner)
}

#[tokio::test]
async fn a_nested_worktree_with_changes_not_committed_is_kept_and_doctor_names_it() {
    let w = World::new();
    let (old, inner) = left_holding_a_comparison(&w).await;
    std::fs::write(inner.join("mine.txt"), "work").unwrap();
    let refused = w.app.discard_orphaned(&old).await.unwrap_err();
    assert_eq!(refused.code, "nested_held", "{refused:?}");
    assert!(refused.message.contains(".slimfit/out/before: it has changes not committed"), "{refused:?}");
    assert!(inner.join("mine.txt").exists() && old.exists(), "nothing is removed");
    let repo = w.dir.join("repos").join("web");
    assert!(
        w.git(&repo, &["rev-parse", "--verify", "refs/heads/factorium/web-1-1-abandoned"]).is_err(),
        "nothing changed"
    );

    let real = old.canonicalize().unwrap();
    let found = w.finding(&format!("worktree:{}", real.display())).await;
    let found = found.or(w.finding(&format!("worktree:{}", old.display())).await).expect("doctor names it");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains(".slimfit/out/before: it has changes not committed"), "{found}");

    // Committed, it is work on no landed line; on a branch, that branch's.
    w.commit(&inner, "mine.txt", "work");
    let refused = w.app.discard_orphaned(&old).await.unwrap_err();
    assert!(refused.message.contains("before: its HEAD is on neither proving nor main"), "{refused:?}");
    w.git(&inner, &["switch", "--quiet", "-c", "mine"]).unwrap();
    let refused = w.app.discard_orphaned(&old).await.unwrap_err();
    assert!(refused.message.contains("before: it is on branch `mine`, not detached"), "{refused:?}");

    // Back at the landed commit, detached and clean, discard goes through in one call.
    w.git(&inner, &["switch", "--quiet", "--detach", "origin/proving"]).unwrap();
    let discarded = w.app.discard_orphaned(&old).await.unwrap();
    assert_eq!(discarded["abandoned"], "factorium/web-1-1-abandoned", "{discarded}");
    assert!(!old.exists() && !inner.exists(), "both go");
    let listed = w.git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!listed.contains(".slimfit"), "git forgets the nested one: {listed}");
}

#[tokio::test]
async fn a_landed_worktree_holding_a_nested_one_with_work_stays_and_doctor_names_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let tree = worktree(&wk);
    let inner = tree.join("before");
    w.git(&tree, &["worktree", "add", "--quiet", "--detach", &inner.to_string_lossy(), "HEAD"]).unwrap();
    std::fs::write(inner.join("mine.txt"), "work").unwrap();
    w.commit(&tree, ".gitignore", "before\n");
    w.app.worker_done(id(&wk), None).await.unwrap();
    w.tick().await;
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["status"], "closed", "landed");
    assert!(inner.join("mine.txt").exists(), "the nested one's work stays, and its worktree with it");
    let keys = w.finding_keys().await;
    let key = keys.iter().find(|k| k.starts_with("worktree:")).expect("doctor names it");
    let found = w.finding(key).await.unwrap();
    assert!(found["what"].as_str().unwrap().contains("before: it has changes not committed"), "{found}");
}

/// `web` with attempt 1's worktree left behind by attempt 2, which started
/// afresh: attempt 1 ended at once (as on a used-up account), holding
/// nothing, and `hold` then puts something in it. Answers its worktree.
async fn left_behind(w: &World, hold: impl FnOnce(&PathBuf)) -> PathBuf {
    let old = waiting_for_human(w, false).await;
    w.app.issue_ready("web", 1).await.unwrap();
    let again = w.tick().await.started.unwrap();
    assert_eq!(again["worker"], json!(factorium_domain::worker_id("web", 1, 2)));
    assert!(old.exists(), "the starting tick leaves it");
    hold(&old);
    old
}

/// Doctor's finding of the worktree at `tree`, if it names it.
async fn orphan_finding(w: &World, tree: &std::path::Path) -> Option<serde_json::Value> {
    let real = tree.canonicalize().unwrap_or_else(|_| tree.to_path_buf());
    let found = w.finding(&format!("worktree:{}", real.display())).await;
    found.or(w.finding(&format!("worktree:{}", tree.display())).await)
}

/// A scan of the current trees, its discard if any and the collecting tick. An earlier
/// scan may already have found the empty tree, in which case its answer comes sooner.
async fn discard_pass(w: &World) -> factorium::Answer<factorium::Tick> {
    let mut t = factorium::Tick::default();
    for _ in 0..3 {
        bounded("the orphan pass ending", w.app.beside_ended()).await;
        w.app.fetch_of_before_tick(|_| true).await?;
        t.then(w.app.tick().await?);
        if !t.discarded.is_empty() {
            break;
        }
    }
    Ok(t)
}

#[tokio::test]
async fn a_slow_orphan_removal_delays_no_tick_and_is_collected_once() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    let (pause, started, release) = paused();
    let mut pause = Some(pause);
    w.host.programs.backend.on(BackendCall::Remove, move |path| {
        if path.ends_with("web-1-1") {
            pause.take().expect("one removal")();
        }
    });
    let daemon = w.run();
    assert!(daemon.tick().await.unwrap().discarded.is_empty());
    bounded("the empty tree found", daemon.beside_ended()).await;
    assert!(bounded("the tick starting the discard", daemon.tick()).await.unwrap().discarded.is_empty());
    bounded("the backend removing the tree", started).await.unwrap();
    assert!(daemon.restart_held(true), "a restart waits for the claim to be freed");
    assert_eq!(w.run().discard_orphaned(&old).await.unwrap_err().code, "claimed");
    w.advance(31);
    let t = bounded("a tick while removal waits", daemon.tick()).await.unwrap();
    assert!(t.watch.is_some() && t.discarded.is_empty(), "{t:?}");
    release.send(()).unwrap();
    bounded("the discard ending", daemon.beside_ended()).await;
    assert!(!daemon.restart_held(false));
    let did = daemon.tick().await.unwrap().discarded;
    assert_eq!(did.len(), 1, "{did:?}");
    assert_eq!(did[0]["abandoned"], "factorium/web-1-1-abandoned");
    assert!(!old.exists());
    assert!(daemon.tick().await.unwrap().discarded.is_empty());
}

#[tokio::test]
async fn a_discard_rechecks_work_added_after_the_scan() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    let daemon = w.run();
    daemon.tick().await.unwrap();
    bounded("the empty tree found", daemon.beside_ended()).await;
    std::fs::write(old.join("mine.txt"), "work").unwrap();
    daemon.tick().await.unwrap();
    bounded("the discard checking again", daemon.beside_ended()).await;
    w.advance(5);
    assert!(daemon.tick().await.unwrap().discarded.is_empty());
    assert_eq!(std::fs::read_to_string(old.join("mine.txt")).unwrap(), "work");
    let key = orphan_finding(&w, &old).await.unwrap()["key"].clone();
    let episode = |v: serde_json::Value| v["episodes"][key.as_str().unwrap()].clone();
    let found = episode(daemon.watch_next().await.unwrap());
    assert!(found.is_object(), "{found}");
    // The next scan sees the file from the start. The daemon has no reason to claim the issue again.
    let claims = w.recorded("IssueClaimed");
    bounded("the scan seeing the work", daemon.beside_ended()).await;
    daemon.tick().await.unwrap();
    bounded("the next pass ending", daemon.beside_ended()).await;
    assert_eq!(w.recorded("IssueClaimed"), claims);
    w.advance(5);
    w.run().tick().await.unwrap();
    assert_eq!(episode(daemon.watch_next().await.unwrap()), found, "a restart keeps the finding until it scans");
}

#[tokio::test]
async fn a_discard_pass_skips_a_tree_the_operator_removed_after_the_scan() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    let daemon = w.run();
    daemon.tick().await.unwrap();
    bounded("the empty tree found", daemon.beside_ended()).await;
    w.app.discard_orphaned(&old).await.unwrap();
    assert!(!old.exists());
    daemon.tick().await.unwrap();
    bounded("the discard checking again", daemon.beside_ended()).await;
    let did = daemon.tick().await.unwrap().discarded;
    assert!(did.is_empty(), "the operator's removal is no failure of the daemon: {did:?}");
}

#[tokio::test]
async fn a_discard_stops_the_tick_on_a_store_failure_and_reports_a_backend_failure_on_the_worktree() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    w.disk_refuses("IssueClaimed", true);
    let failed = discard_pass(&w).await.expect_err("the store cannot record the discard's claim");
    assert_eq!(failed.code, "store", "{failed}");
    assert!(old.exists(), "the discard needs the claim");

    w.disk_refuses("IssueClaimed", false);
    w.host.programs.fault("remove-refused", true);
    let discarded = discard_pass(&w).await.unwrap().discarded;
    assert_eq!(discarded.len(), 1, "{discarded:?}");
    let path = PathBuf::from(discarded[0]["discarded"].as_str().unwrap());
    assert_eq!(path.canonicalize().unwrap(), old.canonicalize().unwrap());
    assert!(discarded[0]["error"].as_str().unwrap().starts_with("backend:"), "{discarded:?}");

    w.host.programs.fault("remove-refused", false);
    w.disk_refuses("IssueCommented", true);
    let failed = discard_pass(&w).await.expect_err("a store failure on the comment is the tick's, not one worktree's");
    assert_eq!(failed.code, "store", "{failed}");
    w.disk_refuses("IssueCommented", false);
    assert!(!old.exists(), "it was removed before the comment");
}

#[tokio::test]
async fn the_tick_leaves_an_orphaned_worktree_holding_work_and_discards_it_once_empty() {
    let w = World::new();
    let (old, inner) = left_holding_a_comparison(&w).await;
    let what = "attempt 1 is neither web#1's last started (2) nor starting";
    type Step = fn(&World, &PathBuf);
    let holds: [(&str, Step, Step); 3] = [
        (
            "a file not tracked",
            |_, at| std::fs::write(at.join("new.txt"), "new").unwrap(),
            |_, at| std::fs::remove_file(at.join("new.txt")).unwrap(),
        ),
        (
            "a change not committed",
            |_, at| std::fs::write(at.join("README"), "changed").unwrap(),
            |w, at| {
                w.git(at, &["checkout", "--", "README"]).unwrap();
            },
        ),
        (
            "a commit",
            |w, at| w.commit(at, "mine.txt", "work"),
            |w, at| {
                w.git(at, &["reset", "--hard", "HEAD~1"]).unwrap();
            },
        ),
    ];
    for (name, hold, clear) in holds {
        hold(&w, &old);
        let did = discard_pass(&w).await.unwrap();
        assert!(did.discarded.is_empty(), "{name}: {:?}", did.discarded);
        assert!(old.exists(), "{name}: it stays");
        let found = orphan_finding(&w, &old).await.unwrap_or_else(|| panic!("{name}: doctor names it"));
        assert!(found["what"].as_str().unwrap().contains(what), "{name}: {found}");
        assert!(found["fix"].as_str().unwrap().contains("factorium discard"), "{name}: {found}");
        clear(&w, &old);
    }

    // A nested worktree holding work keeps the outer one too; clean, both go.
    std::fs::write(inner.join("mine.txt"), "work").unwrap();
    let did = discard_pass(&w).await.unwrap();
    assert!(did.discarded.is_empty(), "nested with work: {:?}", did.discarded);
    assert!(old.exists() && inner.join("mine.txt").exists(), "both stay");
    let found = orphan_finding(&w, &old).await.expect("nested with work: doctor names it");
    assert!(found["what"].as_str().unwrap().contains(".slimfit/out/before: it has changes not committed"), "{found}");

    std::fs::remove_file(inner.join("mine.txt")).unwrap();
    let did = discard_pass(&w).await.unwrap();
    assert!(!old.exists() && !inner.exists(), "both go once empty: {:?}", did.discarded);
    assert_eq!(did.discarded.len(), 1, "{:?}", did.discarded);
    assert_eq!(did.discarded[0]["abandoned"], "factorium/web-1-1-abandoned", "{:?}", did.discarded);
    assert!(orphan_finding(&w, &old).await.is_none(), "doctor does not list it");
    let last = w.comments("web", 1).await.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.starts_with("Discarded attempt 1's worktree"), "{last}");
}

#[tokio::test]
async fn the_tick_discards_an_orphaned_worktree_holding_only_what_the_gate_regenerates() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    w.land_by_hand("web", "factorium.toml", "[gate]\nfast = \"true\"\nregenerated = [\"rec/*.json\"]\n");
    std::fs::create_dir_all(old.join("rec")).unwrap();
    std::fs::write(old.join("rec").join("gen.json"), "regenerated\n").unwrap();
    // Origin's proving as last fetched is read: the daemon fetches a checkout with nothing to do once a minute.
    w.advance(2);
    let did = discard_pass(&w).await.unwrap();
    assert!(!old.exists(), "{:?}", did.discarded);
}

#[tokio::test]
async fn the_tick_discards_an_orphaned_worktree_gone_from_disk_that_holds_nothing() {
    let w = World::new();
    let old = left_behind(&w, |_| ()).await;
    let live = worktree(&worker(&w.app).await);
    std::fs::remove_dir_all(&old).unwrap();
    let did = discard_pass(&w).await.unwrap();
    assert_eq!(did.discarded.len(), 1, "{:?}", did.discarded);
    assert_eq!(did.discarded[0]["abandoned"], "factorium/web-1-1-abandoned", "{:?}", did.discarded);
    let keys = w.finding_keys().await;
    assert!(!keys.iter().any(|k| k.starts_with("worktree:")), "{keys:?}");
    let listed = w.git(&w.dir.join("repos/web"), &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!listed.contains("factorium/web-1-1"), "git forgets it: {listed}");
    assert!(live.exists() && listed.contains("refs/heads/factorium/web-1-2"), "the other stays: {listed}");
    assert!(discard_pass(&w).await.unwrap().discarded.is_empty(), "nothing is left to retry");
}

#[tokio::test]
async fn discarding_a_worktree_gone_from_disk_keeps_its_commits_and_the_other_worktrees_records() {
    let w = World::new();
    w.working(CLAUDE, "t").await;
    let repo = w.dir.join("repos").join("web");
    let tip = w.remote_tip("web", "proving");
    let add = |name: &str| {
        let at = w.dir.join("worktrees").join(name);
        w.git(&repo, &["worktree", "add", "--quiet", "-b", name, &at.to_string_lossy(), &tip]).unwrap();
        at
    };
    // Another's, gone from disk too (a volume not mounted): its record is not this discard's to drop.
    let (gone, other) = (add("factorium/web-1-0"), add("other"));
    w.commit(&gone, "mine.txt", "work");
    let held = w.git(&gone, &["rev-parse", "HEAD"]).unwrap();
    let listed_as = gone.canonicalize().unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    std::fs::remove_dir_all(&other).unwrap();

    assert!(discard_pass(&w).await.unwrap().discarded.is_empty(), "it holds a commit: the tick leaves it");
    assert!(orphan_finding(&w, &listed_as).await.is_some(), "doctor names it");
    let done = w.app.discard_orphaned(&gone).await.unwrap();
    assert_eq!(done["discarded"], json!(gone), "{done}");
    assert_eq!(done["abandoned"], "factorium/web-1-0-abandoned", "{done}");
    assert_eq!(w.git(&repo, &["rev-parse", "factorium/web-1-0-abandoned"]).unwrap(), held);
    let listed = w.git(&repo, &["worktree", "list", "--porcelain"]).unwrap();
    assert!(!listed.contains("factorium/web-1-0"), "git forgets it: {listed}");
    assert!(listed.contains("refs/heads/other"), "the other's record stays: {listed}");
    assert!(listed.contains("refs/heads/factorium/web-1-1"), "the live one's stays: {listed}");
}
