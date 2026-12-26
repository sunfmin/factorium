//! A cut's `wait`: the part that only waits for a release made elsewhere runs off the heavy
//! queue, bounded by the cut's own `limit`. Seen 2026-12-16 on dockhand: its cut, its build long
//! done and its tag pushed, waited for a run GitHub had no runner for, held the host's queue
//! meanwhile, and was ended by the hold bound. A swap leaves it running: on 2026-12-23 two such
//! waits held the daemon's for 54 and 39 min, and no line move started in any checkout.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use factorium_host::fork::Alone as _;
use serde_json::{Value, json};

use crate::fixture::{LOOK, OPENS, OPENS_ONCE, WorkerCommands, World, bounded, until_file, worker};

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
    w.tick_starts().await;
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
    assert!(waits_on(&w));
    // If the run could not be kept, a new binary could not take it over.
    let record = w.data().cut_release("web").join("run.json");
    until_file(&record).await;
    let part = record.with_file_name("run.part");
    std::fs::rename(&record, &part).unwrap();
    assert!(w.app.restart_held(false), "a wait without its record holds the swap");
    std::fs::rename(part, record).unwrap();
    bounded("the daemon's end", w.app.run(&AtomicBool::new(true), None)).await.unwrap();
    assert!(!waits_on(&w), "its wait runs on");
}

/// A daemon Homebrew installed, web's cut in its `wait`: the tag pushed and the release asked for
/// (a line in `asked`), it goes on once `run/release` is there, to what follows the release (a
/// line in `after`), its `TMPDIR` there still. Its pid is in `pid`.
async fn releasing() -> (World, std::path::PathBuf) {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    let (d, dir) = (w.dir.display(), w.dir.join("run"));
    let wait = format!(
        "echo $$ > {d}/pid; {TAGS}; echo x >> {d}/asked; ({}) && test -d $TMPDIR && echo x >> {d}/after",
        w.holds(&dir)
    );
    cutting(&w, &format!("limit = 7200\nsteps = [\"{VERSION}\"]\nwait = \"{wait}\"\n"), &dir.join("started")).await;
    (w, dir)
}

/// The daemon has proven the new binary and asks to swap as its cut waits.
async fn ready_to_swap(w: &World, binary: &str) {
    w.links_newer("factorium", binary);
    bounded("the swap, its proof passed", async {
        while w.tick_alone().await.restart.is_none() {
            assert_eq!(w.finding("daemon:swap-held:0.1.0").await, None, "the wait holds no swap");
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
}

/// The daemon swaps as its cut waits: a new process, the same pid, none of the old one's memory.
async fn swapped(w: &mut World) {
    ready_to_swap(w, OPENS).await;
    w.app = w.run();
}

fn lines(w: &World, file: &str) -> usize {
    std::fs::read_to_string(w.dir.join(file)).map_or(0, |s| s.lines().count())
}

/// Whether the wait whose pid is in `pid` runs. Ended, `ps` may list it a while, exiting (`E`, on
/// macOS) or a zombie: its parent is ended with it, so launchd reaps it, when it gets to it.
fn waits_on(w: &World) -> bool {
    let pid = std::fs::read_to_string(w.dir.join("pid")).unwrap();
    let ps = Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output_alone().unwrap();
    let stat = String::from_utf8(ps.stdout).unwrap();
    !(stat.trim().is_empty() || stat.contains(['E', 'Z']))
}

#[tokio::test]
async fn a_daemon_swaps_as_its_cut_waits_and_the_new_one_makes_that_one_version() {
    let (mut w, dir) = releasing().await;
    let moving = w.doctor().await["moving"][0].clone();
    swapped(&mut w).await;
    assert!(waits_on(&w), "the wait outlives the swap");
    w.advance(5);
    w.app.daemon_start().await.unwrap();
    // A cut by hand briefly holds the lock across the first tick. The daemon
    // must take its wait back on that tick, before the work dir sweep.
    let lock = std::fs::File::create(w.data().cut_lock("web")).unwrap();
    // A real exec drops the old daemon. Here a finishing scan can still hold its App and lock.
    bounded("the old daemon releasing the cut lock", async {
        while let Err(e) = lock.try_lock() {
            assert!(matches!(e, std::fs::TryLockError::WouldBlock), "{e}");
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    tokio::join!(biased; w.tick_alone(), async move {
        tokio::time::sleep(10 * LOOK).await;
        drop(lock);
    });
    let now = w.doctor().await["moving"][0].clone();
    assert_eq!((&now["phase"], &now["since"]), (&json!("releasing"), &moving["since"]), "{now}");
    let by_hand = w.run().cut("web").await.unwrap();
    assert!(by_hand["why"].as_str().is_some_and(|y| y.contains("a cut of web runs")), "{by_hand}");
    std::fs::write(dir.join("release"), "").unwrap();
    let made = recorded(&w).await;
    assert_eq!(
        (&made["version"], &made["installed"], &made["failed"]),
        (&json!("v0.1.0"), &json!("web"), &json!(null))
    );
    w.tick().await;
    assert_eq!((w.recorded("CutMade"), w.recorded("CutFailed")), (1, 0));
    assert_eq!((runs(&w), lines(&w, "asked"), lines(&w, "after")), (1, 1, 1), "each part of the cut ran once");
}

/// The wait ended between the old daemon's last look at it and the new one's first.
#[tokio::test]
async fn a_cuts_wait_that_ended_as_the_daemon_swapped_is_read_by_the_new_one() {
    let (mut w, dir) = releasing().await;
    swapped(&mut w).await;
    std::fs::write(w.data().pid(), std::process::id().to_string()).unwrap();
    assert_eq!(w.run().promote("web").await.unwrap()["why"], "nothing to promote");
    let by_hand = w.run().cut("web").await.unwrap();
    assert!(by_hand["why"].as_str().is_some_and(|y| y.contains("a cut of web runs")), "{by_hand}");
    assert!(waits_on(&w), "a cut by hand leaves it be");
    std::fs::write(dir.join("release"), "").unwrap();
    bounded("the wait's end", async {
        while waits_on(&w) {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    let made = recorded(&w).await;
    assert_eq!((&made["version"], &made["failed"]), (&json!("v0.1.0"), &json!(null)));
    assert_eq!((runs(&w), lines(&w, "asked"), lines(&w, "after")), (1, 1, 1));
}

/// Its limit counts from the wait's start, whichever daemon looks.
#[tokio::test]
async fn a_cuts_wait_across_a_swap_is_ended_by_its_limit() {
    let (mut w, _) = releasing().await;
    w.host.programs.brew.lock().unwrap().behind = u32::MAX;
    w.advance(61);
    swapped(&mut w).await;
    w.tick_alone().await;
    assert!(waits_on(&w), "within its limit");
    w.advance(60);
    bounded("its limit", w.app.held_ended()).await;
    assert!(!waits_on(&w), "past its limit");
    let t = w.tick().await;
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "no cut failed: {:?}", t.lines);
    let waits = w.run().cut("web").await.unwrap();
    assert!(waits["why"].as_str().is_some_and(|y| y.contains("v0.1.0 is tagged on origin")), "{waits}");
}

/// An exec that fails leaves the daemon as it was, its cut's wait with it; a stop ends the wait.
#[tokio::test]
async fn a_daemon_that_cannot_exec_goes_on_with_its_cuts_wait_until_it_is_stopped() {
    let (w, _) = releasing().await;
    ready_to_swap(&w, OPENS_ONCE).await;
    let stop = AtomicBool::new(false);
    let ticks = async {
        // The tick file is written before exec. Only once asleep has the daemon tried it.
        w.until(async || w.clock.asleep() == 1).await;
        w.advance(1);
        w.until(async || w.clock.asleep() == 1).await;
        assert!(waits_on(&w), "the wait goes on");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        w.advance(1);
    };
    let (ran, ()) = bounded("the daemon's end", async { tokio::join!(w.app.run(&stop, None), ticks) }).await;
    assert_eq!(ran.unwrap()["ticks"], 2);
    assert!(!waits_on(&w), "stopped, it ends its cut's wait");
}

/// Stopped before it took the wait over, the new daemon ends it all the same.
#[tokio::test]
async fn a_daemon_stopped_before_its_first_tick_ends_the_wait_the_one_before_left_it() {
    let (mut w, _) = releasing().await;
    swapped(&mut w).await;
    bounded("the daemon's end", w.app.run(&AtomicBool::new(true), None)).await.unwrap();
    assert!(!waits_on(&w), "its wait runs on");
}

/// A daemon that died is not swapped: the next one ends what the wait left running, and finds the
/// tag, as after a stop.
#[tokio::test]
async fn a_dead_daemons_wait_is_ended_by_the_next_which_installs_the_version_tagged() {
    let (mut w, _) = releasing().await;
    w.app = w.run();
    let record = w.data().cut_release("web").join("run.json");
    until_file(&record).await;
    let kept = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, kept.replace(&format!("\"pid\":{}", std::process::id()), "\"pid\":1")).unwrap();
    let made = recorded(&w).await;
    assert!(!waits_on(&w), "ended");
    assert_eq!((&made["version"], &made["failed"]), (&json!("v0.1.0"), &json!(null)));
    assert_eq!((runs(&w), lines(&w, "asked"), lines(&w, "after")), (1, 1, 0));
}
