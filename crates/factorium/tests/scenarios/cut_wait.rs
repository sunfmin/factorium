//! A cut's `wait`: the part that only waits for a release made elsewhere runs off the heavy
//! queue, bounded by the cut's own `limit`. Seen 2026-12-16 on dockhand: its cut, its build long
//! done and its tag pushed, waited for a run GitHub had no runner for, held the host's queue
//! meanwhile, and was ended by the hold bound.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use crate::fixture::{LOOK, WorkerCommands, World, bounded, worker};

const VERSION: &str = "echo run >> $RUNS; git -c user.name=f -c user.email=f@f commit -q --allow-empty -m version";
const TAGS: &str = "git push -q origin HEAD:refs/tags/$FACTORIUM_VERSION";

/// #1 of web landed on a host with room for one heavy command, its base owed a cut that `cut`
/// declares, of a formula Homebrew has at 0.0.9; ticked until `to` is there.
async fn cutting(w: &World, cut: &str, to: &Path) {
    w.checkout("web").await;
    w.kit().await;
    w.installed("web");
    let cut = cut.replace("$RUNS", &w.dir.join("runs").display().to_string());
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = \"true\"\n\n[cut]\nformula = \"web\"\n{cut}"));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_alone().await;
    w.done(&worker(&w.app).await, "a", "x").await;
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.ticks_to(to).await;
}

/// Ticks until web's cut is recorded: what it did.
async fn recorded(w: &World) -> Value {
    bounded("the cut's record", async {
        loop {
            if let Some(cut) = w.tick_alone().await.lines.into_iter().find(|l| l["cut"] == "web") {
                return cut;
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
}

fn runs(w: &World) -> usize {
    std::fs::read_to_string(w.dir.join("runs")).map_or(0, |s| s.lines().count())
}

#[tokio::test]
async fn a_cut_waiting_past_the_hold_bound_for_its_release_holds_no_one_up_and_is_made() {
    let w = World::new();
    let dir = w.dir.join("release-run");
    let cut = format!("limit = 7200\nsteps = [\"{VERSION}\"]\nwait = \"{TAGS}; {}\"\n", w.holds(&dir));
    cutting(&w, &cut, &dir.join("started")).await;
    for _ in 0..2 {
        assert_eq!(w.queued().await, Vec::<String>::new(), "the wait holds nothing of the host");
        let after = bounded("another's command", w.run().worker_exclusive(None, &w.dir, "echo after")).await;
        assert_eq!(after.unwrap()["ok"], true);
        w.advance(31);
        assert!(!w.tick_alone().await.lines.iter().any(|l| l["cut"] == "web"), "it waits on");
    }
    let doctor = w.doctor().await;
    assert_eq!((&doctor["moving"][0]["move"], &doctor["moving"][0]["phase"]), (&json!("cut"), &json!("releasing")));
    std::fs::write(dir.join("release"), "").unwrap();
    let made = recorded(&w).await;
    assert_eq!(
        (&made["version"], &made["installed"], &made["failed"]),
        (&json!("v0.1.0"), &json!("web"), &json!(null))
    );
    assert_eq!(runs(&w), 1);
}

/// The same wait, as a step: it has the host, and holds the others up.
#[tokio::test]
async fn a_cut_whose_step_hangs_holding_others_up_past_the_hold_bound_is_ended() {
    let w = World::new();
    let dir = w.dir.join("hangs");
    let cut = format!("steps = [\"{VERSION}\", \"{}\"]\nwait = \"touch {}/waited\"\n", w.holds(&dir), w.dir.display());
    cutting(&w, &cut, &dir.join("started")).await;
    let cli = w.run();
    let ended = async {
        w.until_queued("echo after").await;
        w.advance(31);
        let failed = recorded(&w).await;
        w.poll(1).await;
        failed
    };
    let after = cli.worker_exclusive(None, &w.dir, "echo after");
    let (failed, after) = bounded("the cut ended", async { tokio::join!(ended, after) }).await;
    let why = failed["failed"].as_str().unwrap_or_else(|| panic!("it failed: {failed}"));
    assert!(why.contains("ended: it held others up past the hold bound of 1800s"), "{why}");
    assert_eq!(after.unwrap()["ok"], true, "the one held up runs");
    assert!(!w.dir.join("waited").exists(), "a failed step's cut waits for no release");
}

/// Ended by its `limit` with its tag on origin, its release may yet be made: the version is
/// waited for, as one another host tagged, not cut again.
#[tokio::test]
async fn a_cut_whose_wait_is_ended_by_its_limit_leaves_a_version_the_next_ticks_wait_for() {
    let w = World::new();
    let dir = w.dir.join("release-run");
    let cut = format!("limit = 2700\nsteps = [\"{VERSION}\"]\nwait = \"{TAGS}; {}\"\n", w.holds(&dir));
    w.host.programs.brew.lock().unwrap().behind = u32::MAX;
    cutting(&w, &cut, &dir.join("started")).await;
    w.advance(46);
    bounded("its limit", w.app.held_ended()).await;
    for _ in 0..3 {
        let t = w.tick().await;
        assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "no cut failed: {:?}", t.lines);
        assert_eq!(w.finding_keys().await, Vec::<String>::new());
        w.advance(1);
    }
    let waits = w.run().cut("web").await.unwrap();
    assert!(waits["why"].as_str().is_some_and(|y| y.contains("v0.1.0 is tagged on origin")), "{waits}");
    w.host.programs.brew.lock().unwrap().behind = 0;
    w.advance(1);
    let made = recorded(&w).await;
    assert_eq!(
        (&made["version"], &made["installed"], &made["failed"]),
        (&json!("v0.1.0"), &json!("web"), &json!(null))
    );
    assert_eq!(runs(&w), 1, "not cut again");
}

/// Seen otherwise by nobody: the wait is in no queue a later process could end it from.
#[tokio::test]
async fn a_daemon_that_ends_ends_its_cuts_wait() {
    let w = World::new();
    let (dir, pid) = (w.dir.join("release-run"), w.dir.join("pid"));
    let cut = format!("steps = [\"{VERSION}\"]\nwait = \"echo $$ > {}; {}\"\n", pid.display(), w.holds(&dir));
    cutting(&w, &cut, &dir.join("started")).await;
    let pid: u32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(factorium::host::procs::alive(pid));
    bounded("the daemon's end", w.app.run(&AtomicBool::new(true), None)).await.unwrap();
    assert!(!factorium::host::procs::alive(pid), "its wait runs on");
}
