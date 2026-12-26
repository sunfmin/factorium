//! The `TMPDIR` each run factorium starts has of its own (ADR 0078): new and empty, in the data
//! directory, gone once the run has ended, however it ended; one a dead process left is swept; a
//! worker's session has one as long as its worktree.

use std::path::{Path, PathBuf};

use crate::fixture::{WorkerCommands, World, id, until_file, worker, worktree};

/// What a run does here: says its `TMPDIR` in the file `said` and how many entries it found in
/// it, then leaves in it what a plain delete cannot remove: a file in a directory not writable.
fn leaves(said: &Path) -> String {
    format!(
        "echo $TMPDIR $(ls -A $TMPDIR | wc -l) >> {} && mkdir -p $TMPDIR/a/b && touch $TMPDIR/a/b/c && chmod 555 $TMPDIR/a/b",
        said.display()
    )
}

/// Each `TMPDIR` the runs said in `said`, all of them found empty.
fn said(said: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(said).unwrap_or_default();
    let line = |l: &str| {
        let (dir, entries) = l.split_once(' ').unwrap_or_else(|| panic!("a TMPDIR and a count: {l:?}"));
        assert_eq!(entries.trim(), "0", "{dir} is new and empty");
        PathBuf::from(dir)
    };
    text.lines().map(line).collect()
}

/// What is in the directory of the runs' own.
fn left(w: &World) -> Vec<PathBuf> {
    std::fs::read_dir(w.data().tmp()).into_iter().flatten().map(|e| e.unwrap().path()).collect()
}

/// `dirs`, `n` runs' own: each another, in the data directory, and gone.
fn own_and_gone(w: &World, dirs: &[PathBuf], n: usize) {
    assert_eq!(dirs.len(), n, "{dirs:?}");
    for (i, d) in dirs.iter().enumerate() {
        assert_eq!(d.parent(), Some(w.data().tmp().as_path()), "{d:?}");
        assert!(!dirs[..i].contains(d), "each run has its own: {dirs:?}");
        assert!(!d.exists(), "{d:?} is gone with its run");
    }
}

#[tokio::test]
async fn every_gate_cut_and_idle_run_has_a_tmpdir_of_its_own_gone_once_it_ends() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    let at = |run: &str| w.dir.join(run);
    let step = |run: &str| leaves(&at(run));
    let toml = format!(
        "[gate]\nfast = \"{}\"\nslow = \"{}\"\n\n[cut]\nsteps = [\"{}\"]\n\n[idle]\nsteps = [\"{}\"]\nevery = 3600\nlimit = 60\n",
        step("fast"),
        step("slow"),
        step("cut"),
        step("idle"),
    );
    w.land_by_hand("web", "factorium.toml", &toml);
    w.app.issue_add("web", "work", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk = worker(&w.app).await;
    w.commit(&worktree(&wk), "b", "y");
    w.app.worker_done(id(&wk), None).await.unwrap();
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["failed"].is_null()), "{t:?}");
    for _ in 0..3 {
        w.app.beside_ended().await;
        w.tick().await;
    }
    let dirs: Vec<PathBuf> = ["fast", "slow", "cut", "idle"].iter().flat_map(|run| said(&at(run)).pop()).collect();
    own_and_gone(&w, &dirs, 4);
}

#[tokio::test]
async fn a_command_by_hand_has_its_own_tmpdir_green_red_ended_by_its_limit_or_beside_another() {
    let w = World::new();
    let wk = w.working(crate::fixture::CLAUDE, "a").await;
    let file = w.dir.join("said");
    let does = leaves(&file);
    // Beside the others, one that holds on until they ended.
    let (first, slot) = (w.dir.join("first"), w.dir.join("slot"));
    let held = format!("{} && ({}) && touch $TMPDIR/still", leaves(&first), w.holds(&slot));
    let cli = w.run();
    let others = async {
        until_file(&slot.join("started")).await;
        let green = w.app.heavy_run_as(&w.dir, &does, Default::default()).await.unwrap();
        assert_eq!(green["ok"], true, "{green}");
        let red = w.app.worker_exclusive(Some(id(&wk)), &w.dir, &format!("{does}; exit 3")).await.unwrap();
        assert_eq!(red["code"], 3, "{red}");
        assert!(said(&first)[0].exists(), "the one that runs keeps its own");
        w.tick().await;
        assert!(said(&first)[0].exists(), "a sweep leaves it");
        std::fs::write(slot.join("release"), "").unwrap();
    };
    let (ran, ()) = tokio::join!(cli.worker_exclusive(None, &w.dir, &held), others);
    assert_eq!(ran.unwrap()["ok"], true, "its TMPDIR was there to the end");
    // A gate past its limit is ended, with KILL where TERM does not.
    let tree = worktree(&wk);
    w.commit(&tree, "factorium.toml", &format!("[gate]\nfast = \"trap '' TERM; {does}; sleep 60\"\nfast_limit = 1\n"));
    let gate = w.app.worker_gate(id(&wk)).await.unwrap();
    assert_eq!(gate["green"], false, "{gate}");
    own_and_gone(&w, &[said(&file), said(&first)].concat(), 4);
}

#[tokio::test]
async fn a_tmpdir_whose_run_died_is_swept_and_a_worker_s_goes_with_its_worktree() {
    let w = World::new();
    let wk = w.working(crate::fixture::CLAUDE, "a").await;
    let its = w.data().worker_tmp("web-1-1");
    assert!(its.is_dir(), "a worker's session has one");
    let line = w
        .host
        .ran
        .lock()
        .unwrap()
        .iter()
        .find(|l| l.contains("terminal open") && l.contains("--title web#1"))
        .cloned()
        .unwrap();
    assert!(line.contains(&format!("TMPDIR='{}'", its.display())), "{line}");
    // A process killed in the middle of its run left one; its pid, this one's, says nothing of it.
    let dead = w.data().tmp().join(format!("{}-999999999", std::process::id()));
    std::fs::create_dir_all(dead.join("x")).unwrap();
    // A start that failed left a worker's: no attempt holds it.
    let failed = w.data().worker_tmp("web-1-7");
    std::fs::create_dir_all(&failed).unwrap();
    // Not factorium's to judge: no run's name, one that starts as a run's does too.
    let others = ["123-notes", "notes"].map(|name| w.data().tmp().join(name));
    others.iter().for_each(|other| std::fs::create_dir_all(other).unwrap());
    let t = w.tick().await;
    assert!(!dead.exists() && !failed.exists(), "{t:?}");
    assert!(its.exists() && others.iter().all(|other| other.exists()), "{t:?}");

    w.done(&wk, "a.txt", "a\n").await;
    for _ in 0..3 {
        w.tick().await;
    }
    assert!(!worktree(&wk).exists());
    let mut left = left(&w);
    left.sort();
    assert_eq!(left, others, "the worker's went with its worktree");
}

#[tokio::test]
async fn an_ended_worker_s_tmpdir_stays_as_long_as_its_kept_worktree() {
    let w = World::new();
    let tree = worktree(&w.working(crate::fixture::CLAUDE, "a").await);
    let its = w.data().worker_tmp("web-1-1");
    w.app.issue_wait_for_human("web", 1, "later").await.unwrap();
    let t = w.tick().await;
    assert!(w.workers().await.is_empty(), "its worker ended");
    assert!(tree.exists() && its.exists(), "{t:?}");

    w.app.issue_close("web", 1, "not needed").await.unwrap();
    let t = w.tick().await;
    assert!(!tree.exists() && !its.exists(), "{t:?}");
}
