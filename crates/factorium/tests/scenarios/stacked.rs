//! A checkout's landings stack (docs/adr/0019-stacked-landing-gates.md): each worker that asks
//! to land is merged onto the one below, the first onto the proving tip, their fast gates run at
//! once as the heavy queue has room, and proving moves in one push to the deepest merge whose
//! gate and every gate below it are green.

use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use factorium_domain::settings::Resource;
use serde_json::{Value, json};

use factorium::Tick;

use crate::fixture::{BackendCall, LOOK, STUCK, World, bounded};

/// `web`, whose proving declares a fast gate that logs `start <files>` and `end <files>` (the
/// `f<n>` files of the tree it runs on) to `dir/log`; on a tree of `k` such files (the `k`th of a
/// stack), holds while [`hold`] holds it; and is red then on a tree that holds `RED`. A worker for each of `extra`, #1 up, each commits `f<n>` (and `extra[n-1]`, if any)
/// and is done. Answers the log.
pub async fn all_done(w: &World, dir: &Path, extra: &[Option<&str>]) -> PathBuf {
    all_done_with(w, dir, extra, "").await
}

/// [`all_done`], `more` added to its `[gate]`.
async fn all_done_with(w: &World, dir: &Path, extra: &[Option<&str>], more: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let (log, d) = (dir.join("log"), dir.display());
    let log = log.display();
    // `$k` is the shell's: the `k`th's hold is `dir/h<k>`.
    let held = w.holds(&dir.join("h$k"));
    let gate = format!(
        "k=$(ls f[0-9]* | wc -l | tr -d ' '); f=$(ls f[0-9]* | tr '\\\\n' ' '); echo \\\"start $f\\\" >> {log}; \
         echo \\\"$f$FACTORIUM_MERGED_ONTO\\\" >> {d}/onto; \
         if [ -d {d}/h$k ]; then ({held}) || exit 1; fi; [ -e RED ] && exit 1; echo \\\"end $f\\\" >> {log}"
    );
    w.checkout("web").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.land_by_hand("web", "factorium.toml", &format!("[gate]\nfast = \"{gate}\"\n{more}"));
    for n in 1..=extra.len() {
        w.app.issue_add("web", &format!("t{n}"), "body", false, &[]).await.unwrap();
    }
    for _ in 0..extra.len() {
        w.tick().await;
    }
    for n in 1..=extra.len() as u64 {
        let wk = w.worker_on("web", n).await;
        if let Some(file) = extra[n as usize - 1] {
            w.commit(&crate::fixture::worktree(&wk), file, "x");
        }
        w.done(&wk, &format!("f{n}"), "x").await;
        w.advance(1);
    }
    dir.join("log")
}

/// Holds the gate of the `k`th of a stack, `on`, or lets it go.
pub fn hold(dir: &Path, k: usize, on: bool) {
    let held = dir.join(format!("h{k}"));
    if on { std::fs::create_dir_all(held).unwrap() } else { std::fs::write(held.join("release"), "").unwrap() }
}

/// What the gates logged, line by line.
fn logged(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
}

/// Ticks, each a minute on, until `n` of web landed or `stop` says so: what each tick landed.
async fn ticks_until(w: &World, n: usize) -> Vec<Vec<Value>> {
    let mut ticks = Vec::new();
    tokio::time::timeout(STUCK, async {
        while ticks.iter().map(|t: &Vec<Value>| t.len()).sum::<usize>() < n {
            w.advance(1);
            let landed: Vec<Value> =
                w.tick_alone().await.landed.into_iter().filter(|l| l["landed"].is_string()).collect();
            if !landed.is_empty() {
                ticks.push(landed);
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{n} land: {ticks:?}"));
    ticks
}

/// The first parent of `commit` on web's remote.
fn parent(w: &World, commit: &str) -> String {
    w.git(&w.dir.join("remotes/web.git"), &["rev-parse", &format!("{commit}^1")]).unwrap()
}

/// The files of `commit` on web's remote.
fn files(w: &World, commit: &str) -> String {
    w.git(&w.dir.join("remotes/web.git"), &["ls-tree", "--name-only", commit]).unwrap()
}

fn issues(landed: &[Value]) -> Vec<&str> {
    landed.iter().map(|l| l["landed"].as_str().unwrap()).collect()
}

/// Until the gates logged `n` starts.
async fn until_started(w: &World, log: &Path, n: usize) {
    tokio::time::timeout(STUCK, async {
        while logged(log).iter().filter(|l| l.starts_with("start")).count() < n {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{n} gates start: {:?}", logged(log)));
}

/// Until at most `n` of web's landing tasks run, the `n` gates held: every other one ended, its
/// result left for the next tick to read.
pub async fn until_running(w: &World, n: usize) {
    w.until(async || w.app.landing_motion(Some("web")).running() <= n).await
}

/// A tick, a minute on, and until no more than `held` of web's landing tasks run
/// ([`until_running`]): what it started ended, and the next tick reads it.
async fn settled_tick(w: &World, held: usize) -> Tick {
    w.advance(1);
    let t = w.tick_alone().await;
    until_running(w, held).await;
    t
}

/// Settled ticks ([`settled_tick`]), `held` gates held, until what they landed or told is
/// `enough`: at most `n`, for the state is reached by ticks, not within a window of time.
async fn settled_until(w: &World, held: usize, n: usize, what: &str, enough: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let mut landed = Vec::new();
    for _ in 0..n {
        landed.extend(settled_tick(w, held).await.landed);
        if enough(&landed) {
            return landed;
        }
    }
    panic!("{what} in {n} settled ticks: {landed:?}")
}

/// Ticks, a minute on, each once its merges ended, until web's stack holds `n` layers, each
/// gate started (or ended): at most ten. Then until the gates logged `n` starts.
pub async fn stacked_and_started(w: &World, log: &Path, n: usize) {
    let gated = |l: &Value| l["stack"]["gate"].as_str().is_some_and(|g| !g.starts_with("its gate waits"));
    let mut doctor = Value::Null;
    for _ in 0..10 {
        w.advance(1);
        w.tick_stacked().await;
        doctor = w.doctor().await;
        if doctor["landing"].as_array().unwrap().iter().filter(|l| gated(l)).count() == n {
            break;
        }
    }
    let landing = doctor["landing"].as_array().unwrap();
    assert_eq!(landing.iter().filter(|l| gated(l)).count(), n, "{n} stacked and gated in ten ticks: {doctor}");
    until_started(w, log, n).await;
}

/// Three landings gate at once; the upper two, let go first, end green and wait for #1's gate;
/// once it ends, proving moves in one push to the third merge.
#[tokio::test]
async fn three_landings_gate_at_once_the_upper_green_first_wait_and_proving_moves_once_to_the_third_merge() {
    let w = World::new();
    let dir = w.dir.join("gates");
    (1..=3).for_each(|k| hold(&dir, k, true));
    let log = all_done(&w, &dir, &[None, None, None]).await;
    until_started(&w, &log, 3).await;
    let mut starts: Vec<_> = logged(&log).into_iter().filter(|l| l.starts_with("start")).collect();
    starts.sort();
    assert_eq!(starts, ["start f1 ", "start f1 f2 ", "start f1 f2 f3 "], "each merged onto the one below");
    assert!(!logged(&log).iter().any(|l| l.starts_with("end")), "all three run at once: {:?}", logged(&log));
    let doctor = w.doctor().await;
    let stack: Vec<_> = doctor["landing"].as_array().unwrap().iter().map(|l| l["stack"]["depth"].clone()).collect();
    assert_eq!(stack, [Value::from(1), Value::from(2), Value::from(3)], "{doctor}");
    // #2's and #3's gates end green while #1's still runs.
    (2..=3).for_each(|k| hold(&dir, k, false));
    tokio::time::timeout(STUCK, async {
        while !logged(&log).contains(&"end f1 f2 f3 ".to_string()) {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("#2's and #3's gates end green");
    // Each tick once #2's and #3's gate tasks ended, #1's held: the first reads them green.
    until_running(&w, 1).await;
    for _ in 0..3 {
        assert!(settled_tick(&w, 1).await.landed.is_empty(), "they wait for #1's gate");
    }
    let doctor = w.doctor().await;
    let gates: Vec<_> = doctor["landing"].as_array().unwrap().iter().map(|l| l["stack"]["gate"].clone()).collect();
    let waits = Value::from("green, waits for the gates below it");
    assert_eq!(gates, [Value::from("its gate runs"), waits.clone(), waits], "{doctor}");
    hold(&dir, 1, false);
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("#1's gate ends");
    until_running(&w, 0).await;
    // Settled ticks, at most ten, until the three landed: what each tick landed.
    let mut ticks: Vec<Vec<Value>> = Vec::new();
    for _ in 0..10 {
        let landed: Vec<Value> =
            settled_tick(&w, 0).await.landed.into_iter().filter(|l| l["landed"].is_string()).collect();
        if !landed.is_empty() {
            ticks.push(landed);
        }
        if ticks.iter().map(Vec::len).sum::<usize>() >= 3 {
            break;
        }
    }
    assert_eq!(ticks.len(), 1, "one tick, one push: they land with #1: {ticks:?}");
    let landed = &ticks[0];
    assert_eq!(issues(landed), ["web#1", "web#2", "web#3"]);
    let commit = |i: usize| landed[i]["commit"].as_str().unwrap().to_string();
    assert_eq!(w.remote_tip("web", "proving"), commit(2), "proving is the third merge");
    assert_eq!((parent(&w, &commit(2)), parent(&w, &commit(1))), (commit(1), commit(0)), "stacked as gated");
    for n in 1..=3 {
        let shown = w.app.issue_show("web", n).await.unwrap();
        assert_eq!(shown["status"], "closed", "web#{n} lands and closes: {shown}");
    }
}

#[tokio::test]
async fn the_second_of_three_red_the_first_lands_and_the_third_is_gated_again_without_it() {
    let w = World::new();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    hold(&dir, 3, true);
    let log = all_done(&w, &dir, &[None, Some("RED"), None]).await;
    stacked_and_started(&w, &log, 3).await;
    // #2's gate is red at once; #3's, stacked on it, still runs: neither is told while #1's runs.
    // Each tick once #2's gate ended, #1's and #3's held: the first reads it red.
    until_running(&w, 2).await;
    for _ in 0..3 {
        assert!(settled_tick(&w, 2).await.landed.is_empty(), "nothing is told before #1's gate ends");
    }
    let doctor = w.doctor().await;
    let gates: Vec<_> = doctor["landing"].as_array().unwrap().iter().map(|l| l["stack"]["gate"].clone()).collect();
    let red = Value::from("red, told once the gates below it are green");
    let runs = Value::from("its gate runs");
    assert_eq!(gates, [runs.clone(), red, runs], "{doctor}");
    hold(&dir, 1, false);
    until_running(&w, 1).await;
    // #1 lands; #2 is told red; #3, red only on #2, leaves the stack, its gate that runs ended,
    // and is stacked again. The first tick reads #1's gate green and tells #2 red; #3's gate,
    // taken off the queue, is ended by the next tick's look: it alone may run on.
    let mut told = settled_tick(&w, 1).await.landed;
    told.extend(settled_until(&w, 0, 10, "#1 lands and #2 is red", |t| t.iter().any(|l| l["landed"] == "web#1")).await);
    let red: Vec<_> = told.iter().filter(|l| l["red"].is_string()).collect();
    assert!(red[0]["red"].as_str().unwrap().contains("fast gate is red"), "{red:?}");
    assert_eq!(w.worker_on("web", 2).await["status"], "working", "#2 is told, back to work");
    assert_eq!(w.worker_on("web", 3).await["status"], "landing", "#3 is not told");
    let one = w.app.issue_show("web", 1).await.unwrap();
    assert_eq!(one["status"], "closed", "#1 landed: {one}");
    let lands = |t: &[Value]| t.iter().any(|l| l["landed"].is_string());
    let landed: Vec<Value> =
        settled_until(&w, 0, 10, "#3 lands", lands).await.into_iter().filter(|l| l["landed"].is_string()).collect();
    assert_eq!(issues(&landed), ["web#3"]);
    let (one, three) = (
        w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "proving^1"]).unwrap(),
        landed[0]["commit"].as_str().unwrap(),
    );
    assert_eq!(parent(&w, three), one, "#3 merged again onto #1's");
    assert!(files(&w, &one).contains("f1"), "{}", files(&w, &one));
    assert!(!files(&w, three).contains("RED") && !files(&w, three).contains("f2"), "{}", files(&w, three));
    assert!(logged(&log).contains(&"start f1 f3 ".to_string()), "gated again on T+A+C: {:?}", logged(&log));
    let onto = logged(&dir.join("onto"));
    assert!(onto.contains(&format!("f1 f3 {one}")), "and told #1's merge as what it is on: {onto:?}");
    // Held still, #3's first gate ran on only were it not ended as #3 left the stack: once
    // every landing task ended, the next tick reads it, and none is left beside the ticks.
    bounded("web's landing tasks ending", w.app.landing_motion(Some("web")).ended()).await;
    w.advance(1);
    w.tick_alone().await;
    assert!(!w.app.moves_run(), "#3's first gate is ended with its layer");
    assert!(!logged(&log).contains(&"end f1 f2 f3 ".to_string()), "{:?}", logged(&log));
}

/// Seen 2026-12-24: a red landing's stacked gates took 82 s to end, and the tick that ended them
/// waited for them. Told to stop in one tick, they end beside the ticks: meanwhile the landings are
/// stacked again elsewhere and land, and the tick after they ended removes their work dirs.
#[tokio::test]
async fn the_gates_stacked_on_a_red_one_end_beside_the_ticks_their_work_dirs_let_be_until_then() {
    let w = World::new();
    let dir = w.dir.join("gates");
    (1..=3).for_each(|k| hold(&dir, k, true));
    let log = all_done(&w, &dir, &[Some("RED"), None, None]).await;
    stacked_and_started(&w, &log, 3).await;
    let ends = w.host.programs.backend.hold_ends();
    hold(&dir, 1, false);
    until_running(&w, 2).await;
    // This tick tells #1 red and takes the gates above it off the queue; the next ends them.
    w.advance(1);
    assert!(w.tick_alone().await.landed.iter().any(|l| l["red"].is_string()), "#1 is red");
    w.advance(1);
    bounded("the tick that ends them", w.tick_alone()).await;
    w.until(async || ends.told().len() == 2).await;
    let old = ends.told();
    (2..=3).for_each(|k| hold(&dir, k, false));
    let landed = ticks_until(&w, 2).await.concat();
    assert_eq!(issues(&landed), ["web#2", "web#3"], "stacked again without #1");
    for at in &old {
        assert!(at.join(".git").exists() && at.join("RED").exists(), "{} is as its gate left it", at.display());
    }
    drop(ends);
    bounded("the gates ending", w.app.landing_motion(Some("web")).ended()).await;
    w.advance(1);
    w.tick_alone().await;
    assert!(!w.app.landing_motion(Some("web")).active(), "collected");
    assert!(old.iter().all(|at| !at.exists()), "their work dirs are removed: {old:?}");
}

/// A landing whose branch moved by an empty commit merges to the tree its gate, told to stop, still
/// runs on: it is stacked in another work dir, and that tree gated again once the first gate ended.
#[tokio::test]
async fn a_tree_whose_gate_is_still_ending_is_gated_again_once_it_ended() {
    let w = World::new();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let log = all_done(&w, &dir, &[None]).await;
    stacked_and_started(&w, &log, 1).await;
    let merge = stack_of(&w, "web#1").await["merge"].as_str().unwrap().to_string();
    let ends = w.host.programs.backend.hold_ends();
    let tree = crate::fixture::worktree(&w.worker_on("web", 1).await);
    w.git(&tree, &["commit", "--allow-empty", "-m", "again"]).unwrap();
    w.until(async || {
        w.advance(1);
        bounded("a tick", w.tick_alone()).await;
        !ends.told().is_empty()
    })
    .await;
    for _ in 0..3 {
        w.advance(1);
        w.tick_stacked().await;
    }
    assert_eq!(stack_of(&w, "web#1").await["depth"], 1, "stacked again");
    let head = w.git(&ends.told()[0], &["rev-parse", "HEAD"]).unwrap();
    assert!(head.starts_with(&merge), "the first gate's work dir is not given to the new merge: {head}, {merge}");
    assert_eq!(logged(&log), ["start f1 "], "its gate waits for the first to end");
    drop(ends);
    hold(&dir, 1, false);
    assert_eq!(issues(&ticks_until(&w, 1).await.concat()), ["web#1"]);
    assert_eq!(logged(&log), ["start f1 ", "start f1 ", "end f1 "]);
}

/// Two stacked, each gate writing what it is told it was merged onto: the first the proving tip,
/// the second the first's merge. The first lands as an amended commit, its record regenerated, so
/// the second is merged again and its gate told that commit. A promotion's gate is told none,
/// whatever the environment factorium itself runs in holds.
#[tokio::test]
async fn a_stacked_gate_is_told_what_it_was_merged_onto_again_once_merged_again_and_a_promotions_is_told_none() {
    let w = World::new();
    w.two_at_work().await;
    let (onto, first, second) = (w.dir.join("onto"), w.dir.join("first"), w.dir.join("second"));
    let says = |who: &str| format!("echo \"{who} ${{FACTORIUM_MERGED_ONTO-none}}\" >> {}", onto.display());
    let fast = format!(
        "if [ -e two.txt ]; then {} && ({}); else {} && ({}); fi && git log -1 --format=%P > rec/gen.json",
        says("second"),
        w.holds(&second),
        says("first"),
        w.holds(&first)
    );
    let toml = format!("[gate]\nfast = {fast:?}\nslow = {:?}\nregenerated = [\"rec/*.json\"]\n", says("promotion"));
    w.land_by_hand("web", "factorium.toml", &toml);
    std::fs::create_dir_all(w.dir.join("by-hand/rec")).unwrap();
    w.land_by_hand("web", "rec/gen.json", "start\n");
    let tip = w.remote_tip("web", "proving");
    let wk = w.worker_on("web", 1).await;
    std::fs::create_dir_all(crate::fixture::worktree(&wk).join("rec")).unwrap();
    w.done(&wk, "rec/gen.json", "mine\n").await;
    w.advance(1);
    w.done(&w.worker_on("web", 2).await, "two.txt", "x").await;

    let told = |who: &str| -> Vec<String> {
        logged(&onto).iter().filter_map(|l| l.strip_prefix(&format!("{who} "))).map(str::to_string).collect()
    };
    w.tick_stacked().await;
    w.until(async || told("first").len() + told("second").len() == 2).await;
    let merge = stack_of(&w, "web#1").await["merge"].as_str().unwrap().to_string();
    assert_eq!(told("first"), [tip.as_str()], "the lowest, the proving tip");
    assert_eq!(told("second").len(), 1);
    assert!(told("second")[0].starts_with(&merge), "the one above, the merge below it, {merge}: {:?}", told("second"));

    std::fs::write(first.join("release"), "").unwrap();
    until_running(&w, 1).await;
    ticks_until(&w, 1).await;
    let landed = w.remote_tip("web", "proving");
    assert!(!landed.starts_with(&merge), "#1 landed amended");
    let again = async {
        while told("second").len() < 2 {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    };
    bounded("#2's gate on its new merge", again).await;
    assert_eq!(told("second")[1], landed, "merged again, the new tip");

    std::fs::write(second.join("release"), "").unwrap();
    ticks_until(&w, 1).await;
    bounded("the promotion's gate", async {
        while told("promotion").is_empty() {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    assert!(told("promotion").iter().all(|on| on == "none"), "it holds no one change: {:?}", told("promotion"));
}

/// Two stacked, the upper green first: one push lands both. Its run is the line's kept trace
/// (`models/line.sh trace`).
#[tokio::test]
async fn two_stacked_the_upper_green_first_land_in_one_push() {
    let w = World::new();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let log = all_done(&w, &dir, &[None, None]).await;
    until_started(&w, &log, 2).await;
    tokio::time::timeout(STUCK, async {
        while !logged(&log).contains(&"end f1 f2 ".to_string()) {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("#2's gate ends green");
    w.advance(1);
    assert!(w.tick_alone().await.landed.is_empty(), "#2 waits for #1's gate");
    hold(&dir, 1, false);
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("#1's gate ends");
    let ticks = ticks_until(&w, 2).await;
    assert_eq!(ticks.len(), 1, "one push: {ticks:?}");
    assert_eq!(issues(&ticks[0]), ["web#1", "web#2"]);
    assert_eq!(w.remote_tip("web", "proving"), ticks[0][1]["commit"].as_str().unwrap());
}

#[tokio::test]
async fn a_host_with_room_for_one_gate_runs_one_stacked_gate_at_a_time_and_lands_them_in_order() {
    let w = World::new();
    let dir = w.dir.join("gates");
    let log = all_done(&w, &dir, &[None, None, None]).await;
    // No room beside what runs: one start at a time, each once nothing runs.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let landed: Vec<Value> = ticks_until(&w, 3).await.concat();
    assert_eq!(issues(&landed), ["web#1", "web#2", "web#3"]);
    let lines = logged(&log);
    for pair in lines.chunks(2) {
        assert!(pair[0].starts_with("start") && pair[1].starts_with("end"), "one at a time: {lines:?}");
    }
    assert_eq!(w.remote_tip("web", "proving"), landed[2]["commit"].as_str().unwrap());
}

#[tokio::test]
async fn stacked_gates_holding_a_one_slot_resource_run_in_turn_and_the_wait_is_not_their_limit() {
    let w = World::new();
    w.app.resource_declare("MAC", Some(Resource { slots: 1, ..Resource::default() }), false).await.unwrap();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let limit = Duration::from_secs(3);
    let more = format!("fast_limit = {}\nresources = [\"MAC\"]\n", limit.as_secs());
    let log = all_done_with(&w, &dir, &[None, None], &more).await;
    until_started(&w, &log, 1).await;
    // #2 stacked on #1, its gate asked: it waits for MAC, which #1's gate holds.
    let waits = tokio::time::timeout(STUCK, async {
        loop {
            w.advance(1);
            w.tick_alone().await;
            let doctor = w.doctor().await;
            let waiting = doctor["heavy"].as_array().unwrap().iter().find(|e| e["waits_for"] == "MAC").cloned();
            if let Some(e) = waiting {
                return (Instant::now(), e, doctor);
            }
            tokio::time::sleep(LOOK).await;
        }
    });
    let (since, entry, doctor) = waits.await.expect("#2's gate waits for MAC");
    assert_eq!((entry["started_at"].clone(), entry["resources"].clone()), (Value::Null, json!(["host", "MAC"])));
    let gates: Vec<_> = doctor["landing"].as_array().unwrap().iter().map(|l| l["stack"]["gate"].clone()).collect();
    assert_eq!(gates, [json!("its gate runs"), json!("its gate waits for MAC")], "{doctor}");
    assert_eq!(logged(&log), ["start f1 "], "the second has not started");
    hold(&dir, 1, false);
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("#1's gate ends");
    // #2's gate has waited longer than its limit before it may start.
    tokio::time::sleep((since + limit + Duration::from_millis(500)).saturating_duration_since(Instant::now())).await;
    let landed: Vec<Value> = ticks_until(&w, 2).await.concat();
    assert_eq!(issues(&landed), ["web#1", "web#2"], "neither ended by its limit");
    assert_eq!(logged(&log), ["start f1 ", "end f1 ", "start f1 f2 ", "end f1 f2 "], "one after the other");
}

/// A landing whose work dir cannot be made fails its checkout's landings each time it is tried;
/// the gate below it that waits its turn keeps its place in the queue, its work dir and its layer.
#[tokio::test]
async fn a_gate_waiting_its_turn_keeps_its_place_while_the_landing_above_it_has_no_work_dir() {
    let w = World::new();
    w.app.resource_declare("MAC", Some(Resource { slots: 1, ..Resource::default() }), false).await.unwrap();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let log = all_done_with(&w, &dir, &[None, None, None], "resources = [\"MAC\"]\n").await;
    let taken = w.names_taken("landing-web-3");
    until_started(&w, &log, 1).await;
    let waits = async || {
        let doctor = w.doctor().await;
        let entry = doctor["heavy"].as_array().unwrap().iter().find(|e| e["waits_for"] == "MAC").cloned();
        let second = doctor["landing"].as_array().unwrap().iter().find(|l| l["issue"] == "web#2").cloned();
        (entry.expect("#2's gate waits for MAC")["id"].clone(), second.unwrap()["stack"]["merge"].clone())
    };
    let first = waits().await;
    assert!(first.0.is_string() && first.1.is_string(), "{first:?}");
    let mut failed = 0;
    for _ in 0..6 {
        let t = w.tick_stacked().await;
        failed += t.failed.iter().filter(|f| f.checkout == "web" && f.kind == "landing").count();
        assert_eq!(waits().await, first, "the same entry, the same merge");
    }
    assert!(failed > 1, "#3 was tried, and failed, again and again: {failed}");
    std::fs::remove_dir_all(&taken).unwrap();
    hold(&dir, 1, false);
    let landed: Vec<Value> = ticks_until(&w, 3).await.concat();
    assert_eq!(issues(&landed), ["web#1", "web#2", "web#3"]);
}

/// A stacking that failed is doctor's finding while its next try runs, and no longer once no try
/// runs or once that next try worked, though the gate below runs on, and the checkout's next fetch
/// with it.
#[tokio::test]
async fn a_failed_stacking_is_no_finding_once_the_next_one_worked_though_a_gate_still_runs() {
    let w = World::new();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let log = all_done(&w, &dir, &[None, None]).await;
    let taken = w.names_taken("landing-web-2");
    until_started(&w, &log, 1).await;
    w.until(async || {
        w.tick_stacked().await;
        w.finding("failing:web").await.is_some()
    })
    .await;
    // Holding landings stops retrying #2: with no stacking or push running and no stacking
    // finishing, #1's running gate alone does not keep the finding standing.
    w.app.hold("web", Some("pause"), false, None).await.unwrap();
    let t = w.tick_fetched().await;
    assert!(t.failed.is_empty(), "{:?}", t.failed);
    assert!(!logged(&log).iter().any(|l| l == "end f1 "), "#1's gate runs still: {:?}", logged(&log));
    assert_eq!(w.finding("failing:web").await, None, "a running gate alone keeps no landing failure");
    w.app.hold("web", None, false, None).await.unwrap();
    w.until(async || {
        w.tick_stacked().await;
        w.finding("failing:web").await.is_some()
    })
    .await;
    std::fs::remove_dir_all(&taken).unwrap();
    let merge = dir.join("merge");
    let hook = w.dir.join("repos/web/.git/hooks/pre-merge-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(&merge))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.ticks_to(&merge.join("started")).await;
    w.tick_fetched().await;
    assert!(w.finding("failing:web").await.is_some(), "it stands while its next try runs");
    std::fs::write(merge.join("release"), "").unwrap();
    bounded("the next try ending", w.app.landing_motion(Some("web")).until_stacked()).await;
    let t = w.tick_alone().await;
    assert!(t.failed.is_empty(), "{:?}", t.failed);
    assert!(!logged(&log).iter().any(|l| l == "end f1 "), "#1's gate runs still: {:?}", logged(&log));
    assert_eq!(w.finding("failing:web").await, None, "its next try worked");
    hold(&dir, 1, false);
}

/// A landing's stacking, its merge onto the top of its stack, runs beside the ticks: while git
/// holds the merge (a hook that waits), the next tick runs its other steps, its landings' pass
/// under a second, and stacks nothing; the tick after the merge ended stacks it and asks for its
/// gate, and it lands.
#[tokio::test]
async fn a_held_merge_does_not_hold_the_tick_and_the_tick_after_it_ended_stacks_it() {
    let w = World::new();
    let dir = w.dir.join("gates");
    let log = all_done(&w, &dir, &[None]).await;
    let merge = dir.join("merge");
    let hook = w.dir.join("repos/web/.git/hooks/pre-merge-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(&merge))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.tick_fetched().await;
    tokio::time::timeout(STUCK, async {
        while !merge.join("started").exists() {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("its merge starts beside the ticks");
    w.advance(1);
    let t = w.tick_alone().await;
    assert!(t.landed.is_empty(), "{t:?}");
    let landings = t.moves.iter().find(|m| m.step == "the landings of web");
    assert!(landings.is_none_or(|m| m.ms < 1_000), "its landings' pass waits for no merge: {:?}", t.moves);
    let doctor = w.doctor().await;
    let landing = doctor["landing"].as_array().unwrap();
    assert!(landing.len() == 1 && landing[0]["stack"].is_null(), "nothing stacked while it merges: {doctor}");
    assert!(logged(&log).is_empty(), "no gate while it merges: {:?}", logged(&log));
    std::fs::write(merge.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its merge ends");
    until_started(&w, &log, 1).await;
    let t = w.until_landed().await;
    assert_eq!(issues(&t.landed), ["web#1"], "{t:?}");
}

/// A stacking's work dir is named by its slot as the backend makes it, then shown as its landing's: a
/// tick's sweep between the two leaves the second landing's to the stacking, and the second is
/// stacked on the first, in the asks' order.
#[tokio::test]
async fn a_sweep_while_a_stacking_names_a_work_dir_leaves_it_and_the_stack_keeps_the_asks_order() {
    let w = World::new();
    let dir = w.dir.join("gates");
    hold(&dir, 1, true);
    let log = all_done(&w, &dir, &[None, None]).await;
    let (reached, at) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let mut once = Some((reached, wait));
    w.host.programs.backend.on(BackendCall::Name, move |wt: &str| {
        if wt.ends_with("landing-web-2")
            && let Some((reached, wait)) = once.take()
        {
            reached.send(()).unwrap();
            let _ = wait.recv();
        }
    });
    w.tick_fetched().await;
    tokio::time::timeout(STUCK, async {
        while at.try_recv().is_err() {
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("#2's work dir is made and not yet named");
    // The sweep runs while the stacking names #2's work dir.
    w.advance(1);
    w.tick_alone().await;
    go.send(()).unwrap();
    until_started(&w, &log, 2).await;
    let doctor = w.doctor().await;
    let stack: Vec<_> = doctor["landing"].as_array().unwrap().iter().map(|l| l["stack"].clone()).collect();
    assert_eq!((stack[0]["depth"].clone(), stack[1]["depth"].clone()), (json!(1), json!(2)), "{doctor}");
    assert_eq!(stack[1]["on"], stack[0]["merge"], "#2 merged onto #1's: {doctor}");
}

/// `web` with `n` workers at work, its gate red on a tree that holds `RED`, and MAC, which a branch
/// may add to its gate's resources ([`NEEDS_MAC`]), held by the last of them.
async fn mac_held(w: &World, n: u64, gate: &str) -> Vec<Value> {
    w.app.resource_declare("MAC", Some(Resource { slots: 1, ..Resource::default() }), false).await.unwrap();
    w.checkout("web").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    w.land_by_hand("web", "factorium.toml", gate);
    for n in 1..=n {
        w.app.issue_add("web", &format!("t{n}"), "body", false, &[]).await.unwrap();
    }
    let mut workers = Vec::new();
    for n in 1..=n {
        w.tick().await;
        workers.push(w.worker_on("web", n).await);
    }
    let last = crate::fixture::id(workers.last().unwrap());
    w.app.worker_hold(last, &["MAC".into()], 160 * 60_000, None).await.unwrap();
    workers
}

const NEEDS_MAC: &str = "[gate]\nfast = \"[ ! -e RED ]\"\nresources = [\"MAC\"]\n";

/// The one landing gate of web that waits in the heavy queue: its id and place.
async fn waiting_gate(w: &World) -> (Value, Value) {
    let queued = w.heavy().await;
    let mut waits = queued.iter().filter(|e| e["what"] == "fast gate of web" && e["started_at"].is_null());
    let gate = waits.next().unwrap_or_else(|| panic!("a gate waits: {queued:?}"));
    assert!(waits.next().is_none(), "one gate waits: {queued:?}");
    (gate["id"].clone(), gate["queued_at"].clone())
}

/// A tick, a minute on, and once the merges it started ended: one, where [`World::tick_stacked`]
/// ticks on for as long as each starts another.
async fn tick_merged(w: &World) {
    w.advance(1);
    w.tick_fetched().await;
    bounded("its merges ending", w.app.landing_motion(Some("web")).until_stacked()).await;
}

/// Counts the work dirs `slug` made from now on, one for each merge there.
fn merges_in(w: &World, slug: &'static str) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    let made = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = made.clone();
    w.host.programs.backend.on(BackendCall::Name, move |wt: &str| {
        if wt.ends_with(slug) {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    made
}

/// `issue`'s place in its stack, as doctor shows it.
async fn stack_of(w: &World, issue: &str) -> Value {
    let doctor = w.doctor().await;
    let row = doctor["landing"].as_array().unwrap().iter().find(|l| l["issue"] == issue).cloned();
    row.unwrap_or_else(|| panic!("{issue} waits to land: {doctor}"))["stack"].take()
}

/// A landing that conflicts with the one stacked below it, its merge held across ticks: the lower
/// one's gate, waiting for room, keeps its place. Once that merge ended, it is not merged again
/// while the lower one stays, and is stacked once that one left.
#[tokio::test]
async fn a_waiting_gate_keeps_its_place_while_a_conflicting_landing_merges_once_until_the_lower_one_leaves() {
    let w = World::new();
    let wk = mac_held(&w, 2, NEEDS_MAC).await;
    w.commit(&crate::fixture::worktree(&wk[0]), "RED", "x");
    w.done(&wk[0], "README", "one\n").await;
    w.tick_stacked().await;
    let (place, ended) = (waiting_gate(&w).await, w.recorded("HeavyEnded"));

    let (reached, at) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    w.host.programs.backend.on(BackendCall::Name, move |wt: &str| {
        if wt.ends_with("landing-web-2") {
            reached.send(()).unwrap();
            let _ = wait.recv();
        }
    });
    w.done(&wk[1], "README", "two\n").await;
    w.tick_fetched().await;
    w.until(async || at.try_recv().is_ok()).await;
    for _ in 0..3 {
        w.advance(1);
        w.tick_alone().await;
        assert_eq!(waiting_gate(&w).await, place, "it keeps its place while #2 merges");
    }
    go.send(()).unwrap();
    bounded("#2's merge ending", w.app.landing_motion(Some("web")).until_stacked()).await;
    let merges = merges_in(&w, "landing-web-2");
    for _ in 0..4 {
        tick_merged(&w).await;
        assert_eq!(waiting_gate(&w).await, place, "it keeps its place after #2's merge");
    }
    assert_eq!(merges.load(std::sync::atomic::Ordering::SeqCst), 0, "#2 is not merged again: nothing below it changed");
    assert_eq!(w.recorded("HeavyEnded"), ended, "no entry left the queue");
    assert!(stack_of(&w, "web#2").await.is_null(), "#2 waits");

    w.app.worker_release(crate::fixture::id(&wk[1]), "MAC").await.unwrap();
    let landed = settled_until(&w, 0, 10, "#2 lands", |t| t.iter().any(|l| l["landed"] == "web#2")).await;
    assert!(landed.iter().any(|l| l["worker"] == wk[0]["worker"] && l["red"].is_string()), "#1 left red: {landed:?}");
}

/// A landing that waits for one it conflicts with is merged again as its branch moves.
#[tokio::test]
async fn a_landing_that_waits_for_one_below_it_is_merged_again_once_its_branch_moved() {
    let w = World::new();
    let wk = mac_held(&w, 2, NEEDS_MAC).await;
    w.done(&wk[0], "README", "one\n").await;
    w.advance(1);
    w.done(&wk[1], "README", "two\n").await;
    let merges = merges_in(&w, "landing-web-2");
    for _ in 0..4 {
        tick_merged(&w).await;
    }
    assert!(stack_of(&w, "web#2").await.is_null(), "#2 conflicts with #1");
    assert_eq!(merges.load(std::sync::atomic::Ordering::SeqCst), 1, "merged once while its branch stays");
    w.commit(&crate::fixture::worktree(&wk[1]), "README", "one\n");
    for _ in 0..2 {
        tick_merged(&w).await;
    }
    assert_eq!(stack_of(&w, "web#2").await["depth"], 2, "#2 is stacked on #1");
}

/// The push of the stack's green bottom held across ticks: the gate above it, waiting for room,
/// keeps its place.
#[tokio::test]
async fn a_waiting_gate_keeps_its_place_while_the_landing_below_it_is_pushed() {
    let w = World::new();
    let wk = mac_held(&w, 2, "[gate]\nfast = \"true\"\n").await;
    let push = w.dir.join("push");
    let hook = w.dir.join("remotes/web.git/hooks/post-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(&push))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.done(&wk[0], "one", "x").await;
    w.advance(1);
    w.done(&wk[1], "factorium.toml", NEEDS_MAC).await;
    w.tick_stacked().await;
    let place = waiting_gate(&w).await;
    until_running(&w, 0).await;
    w.tick_alone().await;
    w.until(async || push.join("started").exists()).await;
    for _ in 0..3 {
        w.advance(1);
        w.tick_alone().await;
        assert_eq!(waiting_gate(&w).await, place, "it keeps its place while #1 is pushed");
    }
    std::fs::write(push.join("release"), "").unwrap();
    let landed = settled_until(&w, 0, 10, "#1 lands", |t| t.iter().any(|l| l["landed"] == "web#1")).await;
    assert_eq!(issues(&landed), ["web#1"]);
    assert_eq!(waiting_gate(&w).await, place, "and once it landed");
}

/// An urgent landing that conflicts with the bottom one, whose gate runs, waits for it: the gate
/// that waits above the bottom is not taken off the stack for it again and again.
#[tokio::test]
async fn an_urgent_landing_that_conflicts_with_a_running_one_leaves_the_waiting_gate_its_place() {
    let w = World::new();
    let dir = w.dir.join("gate");
    let wk = mac_held(&w, 3, &format!("[gate]\nfast = \"{}\"\n", w.holds(&dir))).await;
    w.done(&wk[0], "README", "one\n").await;
    w.advance(1);
    w.done(&wk[1], "factorium.toml", NEEDS_MAC).await;
    w.tick_stacked().await;
    w.until(async || dir.join("started").exists()).await;
    w.mark_urgent("web", 3, true).await.unwrap();
    w.done(&wk[2], "README", "three\n").await;
    // The first takes #2 off for it, the second stacks #2 again: #3 is found to conflict with #1.
    for _ in 0..2 {
        tick_merged(&w).await;
    }
    let (place, stacked) = (waiting_gate(&w).await, w.recorded("Stacked"));
    for _ in 0..3 {
        tick_merged(&w).await;
        assert_eq!(w.recorded("Stacked"), stacked, "#2 is not stacked again for #3");
        assert_eq!(waiting_gate(&w).await, place, "#2 stays stacked while #3 waits for #1");
    }
    std::fs::write(dir.join("release"), "").unwrap();
    bounded("#1's gate ending", w.app.held_ended()).await;
}
