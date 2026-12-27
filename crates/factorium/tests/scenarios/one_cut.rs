//! One cut of a checkout at a time, across processes: a cut holds the
//! checkout's cut lock from before it reads its line until it is recorded, so
//! `factorium cut` and the daemon's cut never run at once in its clone. A
//! promotion by hand leaves its cut to a cut by hand until the cut bound.

use std::path::Path;

use factorium::host::Clock;
use serde_json::json;

use crate::fixture::{STUCK, World, id, until_file, worker};

/// How many times the cut step holding in `dir` started.
fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs")).map_or(0, |s| s.lines().count())
}

/// A factorium.toml whose cut commits its version, then holds in `dir`,
/// counting its runs there.
fn holding_cut(w: &World, dir: &Path) -> String {
    let version = "git -c user.name=f -c user.email=f@f commit -q --allow-empty -m version";
    let long = format!("echo run >> {}/runs; {}", dir.display(), w.holds(dir));
    format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"{version}\", \"{long}\"]\n")
}

#[tokio::test]
async fn cut_by_hand_while_the_daemons_cut_runs_is_refused_and_one_version_commit_is_tagged() {
    let w = World::new();
    let dir = w.dir.join("long");
    w.checkout("web").await;
    w.kit().await;
    w.land_by_hand("web", "factorium.toml", &holding_cut(&w, &dir));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    w.done(&worker(&w.app).await, "a", "x").await;
    w.gated().await;
    // Lands #1 and promotes it, each pushed beside the ticks, idle: the daemon's cut starts beside them.
    let t = w.ticks_to(&dir.join("started")).await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let refused = w.run().cut("web").await.unwrap();
    assert_eq!(refused["cut"], json!(null), "{refused}");
    let why = refused["why"].as_str().unwrap();
    assert!(why.starts_with("a cut of web runs: the daemon's cut, pid "), "{why}");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    // The tick that starts its finish (the tag) beside the ticks, and the one that records it.
    let mut t = w.tick_alone().await;
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its finish ends");
    t.then(w.tick_alone().await);
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("the cut: {:?}", t.lines));
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
    assert_eq!(runs(&dir), 1, "one cut ran its steps");
    let remote = w.dir.join("remotes/web.git");
    assert_eq!(w.git(&remote, &["log", "-1", "--format=%s", "v0.1.0"]).unwrap().trim(), "version", "tagged on it");
    assert_eq!(w.git(&remote, &["rev-list", "--count", "main..v0.1.0"]).unwrap().trim(), "1", "one version commit");
}

#[tokio::test]
async fn the_daemon_starts_no_cut_while_cut_by_hand_runs() {
    let w = World::new();
    // #2 keeps working all along: the daemon cuts only once the bound passed.
    w.two_at_work().await;
    let dir = w.dir.join("long");
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &holding_cut(&w, &dir)).await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    let cli = w.run();
    let by_hand = cli.cut("web");
    let ticks = async {
        until_file(&dir.join("started")).await;
        // Past the cut bound: the daemon's cut is due however busy.
        w.advance(24 * 60 + 1);
        let t = w.tick().await;
        std::fs::write(dir.join("release"), "").unwrap();
        t
    };
    let (cut, t) = tokio::time::timeout(STUCK, async { tokio::join!(by_hand, ticks) }).await.expect("ends");
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "{:?}", t.lines);
    assert_eq!(cut.unwrap()["version"], "v0.1.0");
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("nothing runs on");
    assert_eq!(runs(&dir), 1, "one cut ran its steps");
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "nothing left to cut");
}

#[tokio::test]
async fn after_a_promotion_by_hand_the_daemon_leaves_the_cut_to_one_by_hand_until_the_cut_bound() {
    let w = World::new();
    w.two_at_work().await;
    let dir = w.dir.join("long");
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &holding_cut(&w, &dir)).await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    // #2 waits for the watch: the checkout is idle, the promotion by hand's.
    w.app.worker_escalate(id(&w.worker_on("web", 2).await), "which way?").await.unwrap();
    w.advance(1);
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "the gap is left to the hand");
    assert_eq!(runs(&dir), 0);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("release"), "").unwrap();
    assert_eq!(w.run().cut("web").await.unwrap()["version"], "v0.1.0");
    assert_eq!(runs(&dir), 1, "the cut by hand is the one that ran");
}

#[tokio::test]
async fn a_promotion_by_hand_left_uncut_is_cut_by_the_daemon_at_the_cut_bound() {
    let w = World::new();
    w.two_at_work().await;
    w.done(&w.worker_on("web", 1).await, "a", "x").await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    w.app.worker_escalate(id(&w.worker_on("web", 2).await), "which way?").await.unwrap();
    w.advance(1);
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "left to the hand");
    w.advance(24 * 60);
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("cut at the bound: {:?}", t.lines));
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
}

/// Seen 2026-12-14 on slimfit: another cut tagged slimfit's base v0.1.199, then this host's
/// cut of that same base made v0.1.200 and ran its steps again, late, beside the other's
/// v0.1.201. A base a version is already tagged on, or past, is not cut again: the cut installs
/// that version, and runs no steps. Seen 2026-12-15 on dockhand: that version's release run was
/// still queued at GitHub when the install gave up, and the cut was a finding. Its formula is
/// waited for.
#[tokio::test]
async fn a_base_another_cut_tagged_is_finished_at_that_version_not_cut_again() {
    let w = World::new();
    w.two_at_work().await;
    let dir = w.dir.join("long");
    let toml = holding_cut(&w, &dir) + "formula = \"web\"\n";
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &toml).await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    let remote = w.dir.join("remotes/web.git");
    w.git(&remote, &["tag", "v0.1.0", "main"]).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("release"), "").unwrap();
    w.host.programs.brew.lock().unwrap().behind = 1;
    let early = w.run().cut("web").await.unwrap();
    assert!(early["why"].as_str().is_some_and(|y| y.contains("v0.1.0 is tagged on origin")), "{early}");
    assert!(w.findings().await.is_empty(), "{:?}", w.findings().await);
    let cut = w.run().cut("web").await.unwrap();
    assert_eq!((&cut["version"], &cut["failed"], &cut["installed"]), (&json!("v0.1.0"), &json!(null), &json!("web")));
    assert_eq!(runs(&dir), 0, "no steps ran");
    assert_eq!(w.git(&remote, &["tag", "--list", "v*"]).unwrap().trim(), "v0.1.0", "no newer version made");
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
}

/// #1 of web landed, its base owed a cut whose step counts its runs, lets another host tag its
/// own version commit of v0.1.0 on origin, then ends as `ends` says. Homebrew has web 0.0.9, and
/// its tap nothing newer until the scenario says. Answers the other host's commit, once tagged.
async fn another_host_tags_as_it_cuts(w: &World, ends: &str) -> String {
    w.checkout("web").await;
    w.kit().await;
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("web".into(), "0.0.9".into());
        brew.behind = u32::MAX;
    }
    let remote = w.dir.join("remotes/web.git");
    let other = format!(
        "git -C {0} tag $FACTORIUM_VERSION $(git -C {0} -c user.name=o -c user.email=o@o commit-tree -p main -m other main^{{tree}})",
        remote.display()
    );
    let step = format!("echo run >> {}/runs; {other} && {ends}", w.dir.display());
    let toml = format!("[gate]\nfast = \"true\"\n\n[cut]\nsteps = [{step:?}]\nformula = \"web\"\n");
    w.land_by_hand("web", "factorium.toml", &toml);
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.done(&worker(&w.app).await, "a", "x").await;
    let t = w.tick().await;
    assert!(t.lines.iter().all(|l| l["failed"].is_null()), "no failed cut: {:?}", t.lines);
    assert_eq!(runs(&w.dir), 1, "its steps ran until the tag was seen");
    w.git(&remote, &["rev-parse", "v0.1.0^{commit}"]).unwrap()
}

/// Ticks once a minute for `minutes`: no cut is recorded, made or failed, and nothing is found.
async fn quiet_for(w: &World, minutes: i64) {
    for minute in 1..=minutes {
        w.advance(1);
        let t = w.tick().await;
        assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "minute {minute}: {:?}", t.lines);
        assert!(w.findings().await.is_empty(), "minute {minute}: {:?}", w.findings().await);
    }
}

/// Seen 2026-12-15 on factorium: two hosts cut v0.1.365 at once. The other's tag was on origin 25
/// min before its formula was in the tap; this host's cut failed at the tag, then failed again
/// waiting 90 s for the formula. A version another host tagged is left to it, whether this
/// host's step or its own tag met that tag, and installed once Homebrew has it.
#[tokio::test]
async fn a_version_another_host_tagged_is_left_to_it_and_installed_once_its_formula_comes() {
    let w = World::new();
    let theirs = another_host_tags_as_it_cuts(&w, "true").await;
    quiet_for(&w, 25).await;
    waited_for_by_hand(&w).await;
    installed_late(&w, &theirs).await;
}

/// A cut by hand of the version the other host tagged waits for its formula, and says so.
async fn waited_for_by_hand(w: &World) {
    let by_hand = w.run().cut("web").await.unwrap();
    let why = by_hand["why"].as_str().unwrap_or_else(|| panic!("it waits: {by_hand}"));
    assert!(why.contains("v0.1.0 is tagged on origin") && why.contains("not 0.1.0"), "{why}");
}

/// Homebrew has the formula now: the next tick installs the version on their commit `theirs`,
/// building nothing, and nothing is found.
async fn installed_late(w: &World, theirs: &str) {
    w.host.programs.brew.lock().unwrap().behind = 0;
    w.advance(1);
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("installed: {:?}", t.lines));
    assert_eq!((&cut["version"], &cut["commit"]), (&json!("v0.1.0"), &json!(theirs)), "{cut}");
    assert_eq!((&cut["installed"], &cut["failed"]), (&json!("web"), &json!(null)), "{cut}");
    assert_eq!(w.host.programs.brew.lock().unwrap().installed["web"], "0.1.0");
    assert_eq!(runs(&w.dir), 1, "not built again");
    assert!(w.findings().await.is_empty(), "{:?}", w.findings().await);
}

#[tokio::test]
async fn a_version_another_host_tagged_whose_formula_never_comes_is_one_finding_past_the_formula_bound() {
    let w = World::new();
    w.app.settings_set(Some("formula_bound"), Some(1800)).await.unwrap();
    // The promotion waits past its cut bound too: that is the same wait, no finding of its own.
    w.app.settings_set(Some("cut_bound"), Some(600)).await.unwrap();
    let theirs = another_host_tags_as_it_cuts(&w, "exit 1").await;
    let since = factorium_domain::when::utc(w.clock.now());
    // Homebrew is asked once a minute, not on every tick.
    let updates = || w.host.brewed().iter().filter(|b| b.starts_with("update")).count();
    w.advance(1);
    w.tick().await;
    let before = updates();
    w.tick().await;
    assert_eq!(updates(), before, "asked again within the minute");
    let dirs = || w.host.ran.lock().unwrap().iter().filter(|r| r.contains("worktree create")).count();
    let held = (w.recorded("HeavyQueued"), dirs());
    quiet_for(&w, 14).await;
    // Homebrew refuses the install: tried again each minute all the same.
    w.host.programs.fault("upgrade-refused", true);
    let before = updates();
    quiet_for(&w, 15).await;
    assert_eq!(updates(), before + 15, "once a minute");
    assert_eq!((w.recorded("HeavyQueued"), dirs()), held, "it took a heavy turn or a work dir");
    w.advance(1);
    w.tick().await;
    let found = w.findings().await;
    assert_eq!(found.len(), 1, "{found:?}");
    let what = found[0]["what"].as_str().unwrap();
    for said in ["v0.1.0 is tagged on origin", &theirs, &since, "its formula is not", "curl"] {
        assert!(what.contains(said), "it says `{said}`: {what}");
    }
    assert_eq!(runs(&w.dir), 1);
    // Come late, it is installed, and the finding clears.
    w.host.programs.fault("upgrade-refused", false);
    waited_for_by_hand(&w).await;
    installed_late(&w, &theirs).await;
}

/// A release that fails takes its tag back: the version is nobody's, and this host's to cut.
#[tokio::test]
async fn a_version_whose_tag_the_other_host_took_back_is_cut_here() {
    let w = World::new();
    another_host_tags_as_it_cuts(&w, "true").await;
    let remote = w.dir.join("remotes/web.git");
    w.advance(1);
    // Taken back once fetched: the tick that still finds it does not push it again.
    w.app.fetch_of_before_tick(|_| true).await.unwrap();
    w.git(&remote, &["tag", "-d", "v0.1.0"]).unwrap();
    let asked = w.host.brewed().len();
    w.tick_alone().await;
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its install ends");
    assert!(w.host.brewed().len() > asked, "that tick found the tag");
    assert_eq!(w.git(&remote, &["tag", "--list", "v*"]).unwrap().trim(), "", "pushed again");
    // The tick that records it, and the next that asks, a minute later.
    w.tick().await;
    assert_eq!(runs(&w.dir), 1);
    w.advance(1);
    w.tick().await;
    assert_eq!(runs(&w.dir), 2, "its steps run again");
}

/// Seen 2026-12-18 (watch round 1389, factorium 0.1.402): the daemon's cut of agent-xcode
/// waited its turn in the heavy queue between ticks, its lock let go and its work dir kept for
/// its next ask. `factorium cut` took the lock, made a branch for its own work dir, and failed
/// on the daemon's dir. A cut by hand in another process answers who waits instead, touching
/// neither the entry nor the dir; once the queue has room, the daemon's cut is the one that runs.
#[tokio::test]
async fn cut_by_hand_while_the_daemons_cut_waits_in_the_queue_names_it_and_one_cut_runs() {
    let w = World::new();
    w.two_at_work().await;
    let dir = w.dir.join("long");
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &holding_cut(&w, &dir)).await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert_eq!(w.run().promote("web").await.unwrap()["promoted"], "web");
    let repo = w.dir.join("repos/web");
    let branches = || w.git(&repo, &["branch", "--list", "factorium-line/*"]).unwrap();
    let dirs = || w.host.ran.lock().unwrap().iter().filter(|r| r.contains("worktree create")).count();
    w.while_busy(async {
        // Past the cut bound: the daemon's cut is due, and waits for the CPU.
        w.advance(24 * 60 + 1);
        for _ in 0..4 {
            if w.queued().await.iter().any(|q| q == "cut of web") {
                break;
            }
            w.clock.advance(17_000);
            w.tick_fetched().await;
            crate::fixture::bounded("its work dir made", w.app.held_ended()).await;
        }
        let queued = w.queued_entry("cut of web").await;
        assert!(queued["started_at"].is_null(), "{queued}");
        let held = (branches(), dirs());
        let (db, host) = (w.db.clone(), w.host.clone());
        // Bounded where it runs: a cut by hand that waits for the queue fails here, and does not hang.
        let by_hand = crate::fixture::another(&db, &host, |app| async move {
            tokio::time::timeout(STUCK, app.cut("web")).await.expect("it answers, waiting for no turn").unwrap()
        })
        .expect("the cut by hand answers");
        assert_eq!(by_hand["cut"], json!(null), "{by_hand}");
        let why = by_hand["why"].as_str().unwrap();
        assert!(why.starts_with("a cut of web waits its turn in the heavy queue: "), "{why}");
        assert!(why.contains(", pid "), "{why}");
        let after = w.queued_entry("cut of web").await;
        assert_eq!((&after["id"], &after["queued_at"]), (&queued["id"], &queued["queued_at"]), "its place kept");
        assert_eq!((branches(), dirs()), held, "no branch or work dir made");
        // Asked again by the daemon, its own entry holds it back no more than before.
        w.clock.advance(17_000);
        w.tick_alone().await;
        let again = w.queued_entry("cut of web").await;
        assert_eq!(again["id"], queued["id"], "the daemon asks with the same entry");
    })
    .await;
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("release"), "").unwrap();
    let mut made = Vec::new();
    for _ in 0..6 {
        w.clock.advance(17_000);
        let t = w.tick_alone().await;
        tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("what runs beside the ticks ends");
        made.extend(t.lines.iter().filter(|l| l["cut"] == "web").map(|l| l["version"].clone()));
        if !made.is_empty() {
            break;
        }
    }
    assert_eq!(made, [json!("v0.1.0")], "the daemon's cut is made");
    assert_eq!(runs(&dir), 1, "one cut ran its steps");
}
