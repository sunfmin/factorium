//! A swap's proof (factorium#141) beside the ticks, on a copy a writer does
//! not restart (factorium#241): seen 2026-11-22, the daemon's proof of
//! 0.1.80_1 made one tick take 118764 ms, 107864 ms of it proving, in an
//! online backup of the live 340 MB database that restarted on each write.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use factorium::Tick;
use serde_json::Value;

use crate::fixture::{CLAUDE, LOOK, NEEDS_NEWER, OPENS, STUCK, World, bounded, program, proved};

/// A binary whose `doctor` holds in `dir` ([`World::holds`]) until the scenario releases it, then
/// runs `answers`: its proof is as slow as the scenario needs, however loaded the host. A tick
/// that returns before the release did not wait on the proof; one that waits is red past
/// [`STUCK`], as `started` never coming, since the tick never returned to look.
fn held(w: &World, dir: &Path, answers: &str) -> String {
    let holds = w.holds(dir);
    format!("#!/bin/sh\necho \"$2\" >> \"$(dirname \"$0\")/proved\"\n({holds}) || exit 1\n{answers}\n")
}

/// What a [`held`] binary that opens the database answers, as [`OPENS`].
const OPENED: &str = r#"echo '{"findings": []}'"#;

/// What a [`held`] binary that cannot open the database answers, as [`NEEDS_NEWER`].
const NEEDED_NEWER: &str = "echo 'Error: no such column: handed_back'; exit 1";

/// Ticks until one asks for the restart onto the newer binary. A
/// tick that blocks on a proof cannot be timed out on its own runtime: past
/// [`STUCK`] a watchdog ends the run, red, so it never holds the heavy queue
/// (factorium#241's old copy never ended).
async fn ticks_until_restart(w: &World) {
    let (_done, watched) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = watched.recv_timeout(STUCK) {
            eprintln!("a tick blocked past {}s: the proof does not run beside the ticks", STUCK.as_secs());
            std::process::exit(101);
        }
    });
    let begun = Instant::now();
    while w.tick_alone().await.restart.is_none() {
        assert!(begun.elapsed() < STUCK, "the proof ends within its bound");
        tokio::time::sleep(LOOK).await;
    }
}

#[tokio::test]
async fn a_swaps_proof_of_a_slow_binary_runs_beside_the_ticks() {
    let w = World::new();
    w.running_as(&w.app, "web");
    let dir = w.dir.join("proof");
    w.links_newer("web", &held(&w, &dir, OPENED));
    assert_eq!(w.ticks_to(&dir.join("started")).await.restart, None, "the ticks only started it");
    assert_eq!(w.tick_alone().await.restart, None, "it swaps once proven");
    std::fs::write(dir.join("release"), "").unwrap();
    ticks_until_restart(&w).await;
}

#[tokio::test]
async fn a_proof_on_a_database_written_to_all_the_time_ends_within_its_bound() {
    let w = World::new();
    w.running_as(&w.app, "web");
    // 64 MB to copy, written to every 5 ms (a busy host's every process writes it): an online
    // backup starts over on each write from another connection, and never ends.
    let ballast = "CREATE TABLE ballast(b BLOB); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
                   WHERE i < 16000) INSERT INTO ballast SELECT randomblob(4096) FROM n;";
    rusqlite::Connection::open(&w.db).unwrap().execute_batch(ballast).unwrap();
    let (stop, db) = (Arc::new(AtomicBool::new(false)), w.db.clone());
    let writes = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let c = rusqlite::Connection::open(db).unwrap();
            c.busy_timeout(Duration::from_secs(5)).unwrap();
            while !stop.load(Ordering::Relaxed) {
                c.execute("INSERT INTO ballast VALUES (randomblob(16))", []).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    w.links_newer("web", OPENS);
    // Copied in one read, it ends; started over on each write, it is still running past STUCK.
    ticks_until_restart(&w).await;
    stop.store(true, Ordering::Relaxed);
    writes.join().unwrap();
}

/// Homebrew links `version` of `formula`, a binary that is `script`.
fn links(w: &World, formula: &str, version: &str, script: &str) {
    let keg = w.dir.join("brew/Cellar").join(formula).join(version);
    program(&keg.join("bin/factorium"), script);
    let opt = w.dir.join("brew/opt").join(formula);
    std::fs::remove_file(&opt).unwrap();
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
}

#[tokio::test]
async fn a_binary_proven_failing_on_the_host_leaves_the_next_version_to_be_proven() {
    let w = World::new();
    w.running_as(&w.app, "web");
    links(&w, "web", "0.1.0", NEEDS_NEWER);
    // Its proof fails, kept on the host: no tick swaps to it.
    let kept = || {
        std::fs::read_dir(w.data().proofs())
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "json"))
    };
    let begun = Instant::now();
    while !kept() {
        assert_eq!(w.tick().await.restart, None);
        assert!(begun.elapsed() < STUCK, "the proof ends");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(w.tick().await.restart, None, "not to a binary that cannot open the database");
    assert_eq!(proved(&w, "web", "0.1.0").len(), 1);
    // The next version is a binary of its own: proven, and swapped to.
    links(&w, "web", "0.1.1", OPENS);
    ticks_until_restart(&w).await;
    assert_eq!(proved(&w, "web", "0.1.1").len(), 1);
}

/// Lands, promotes and cuts one change of `web`, whose cut installs the
/// daemon's own formula, its binary [`held`], then `answers`: ticks until its
/// proof runs; one more tick, the proof held, records nothing; released, the
/// line's moves end with the proof, and the tick after records the cut.
/// Answers the cut as recorded, and the restart that tick asks for.
async fn cut_proven_beside_the_ticks(w: &World, answers: &str) -> (Value, Option<String>) {
    w.running_as(&w.app, "web");
    let dir = w.dir.join("proof");
    w.next_binary("web", &held(w, &dir, answers));
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let cut = |t: &Tick| t.lines.iter().find(|l| l["cut"] == "web").cloned();
    let t = w.ticks_to(&dir.join("started")).await;
    assert!(cut(&t).is_none(), "not before its proof ends: {:?}", t.lines);
    let t = w.tick_alone().await;
    assert!(cut(&t).is_none() && w.app.moves_run(), "a tick while it is proven records nothing: {:?}", t.lines);
    std::fs::write(dir.join("release"), "").unwrap();
    bounded("its proof's end", w.app.held_ended()).await;
    let t = w.tick_alone().await;
    (cut(&t).expect("the tick after its proof ended records the cut"), t.restart)
}

/// Seen in factorium#241: a cut's proof ran in the tick that finished the
/// cut, and a `doctor` of the new binary has up to 120 s, past half the hang
/// bound (factorium#242).
#[tokio::test]
async fn a_cuts_proof_of_a_slow_binary_runs_beside_the_ticks_and_the_cut_is_then_made() {
    let w = World::new();
    let (cut, restart) = cut_proven_beside_the_ticks(&w, OPENED).await;
    assert!(cut["failed"].is_null() && cut["installed"] == "web" && cut["version"] == "v0.1.0", "{cut}");
    assert_eq!(w.recorded("CutMade"), 1);
    assert!(restart.is_some(), "the tick that records it swaps to the proven binary");
}

#[tokio::test]
async fn a_cuts_proof_of_a_slow_binary_that_fails_records_the_cut_failed_with_the_proofs_reason() {
    let w = World::new();
    let (cut, restart) = cut_proven_beside_the_ticks(&w, NEEDED_NEWER).await;
    let why = cut["failed"].as_str().expect("the cut fails");
    assert!(why.contains("installed web, but") && why.contains("no such column: handed_back"), "{why}");
    assert_eq!(restart, None, "the old binary runs on");
    let finding = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(finding.contains("cutting v0.1.0 failed"), "{finding}");
}
