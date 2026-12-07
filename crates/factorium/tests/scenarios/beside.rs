//! A line's promotion gate and cut run beside the daemon's ticks
//! (factorium#216): while one runs, workers start and are watched, and the
//! tick after its steps end records how it ended. A checkout's landing,
//! promotion and cut run apart (docs/adr/0018-a-checkout-s-moves-run-apart.md): its workers
//! land while its promotion's gate or its cut runs, no second promotion or cut starts beside the
//! first, and its landings stack (docs/adr/0019-stacked-landing-gates.md).

use std::path::Path;

use serde_json::Value;

use factorium::Tick;

use crate::fixture::{LOOK, STUCK, World, link_bin, until_file, worker};

/// `web`, whose proving declares `toml` (`{long}` a command that holds until
/// `dir/release`), and a kit; #1 done with a change. Answers #1's worker.
async fn declares(w: &World, dir: &Path, toml: &str) -> Value {
    w.checkout("web").await;
    w.kit().await;
    w.push_by_hand("web", "proving", "factorium.toml", &toml.replace("{long}", &w.holds(dir)));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_alone().await;
    let one = worker(&w.app).await;
    w.done(&one, "a", "x").await;
    one
}

/// The ticks that land #1: from the one after its fast gate, which runs beside
/// the ticks too, ended, until its push answered.
async fn lands_alone(w: &World) -> Tick {
    w.gated().await;
    w.until_landed().await
}

/// The tick after a move's steps ended, which starts its finish beside the ticks (a push, a cut's
/// tag and install), and the one after that ended, which records it: what they did, as one.
async fn finished(w: &World) -> Tick {
    let mut t = w.tick_alone().await;
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its finish ends");
    t.then(w.tick_alone().await);
    t
}

/// While the move's `{long}` holds, issue #2 becomes ready: the next tick
/// starts its worker, and three more ticks find the move running on. Then
/// it ends, and the tick after records it, `kind`; answers what that tick
/// said of the lines.
async fn starts_while_it_runs(w: &World, dir: &Path, kind: &str) -> Vec<Value> {
    until_file(&dir.join("started")).await;
    assert!(w.app.moves_run(), "the move runs beside the ticks");
    assert_eq!(w.recorded(kind), 0);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    let t = w.tick_alone().await;
    let started = t.started.expect("the worker starts on the next tick, before the move ends");
    assert_eq!(started["issue"], "web#2", "{started}");
    for _ in 0..3 {
        w.advance(1);
        let t = w.tick_alone().await;
        assert!(t.lines.is_empty(), "the move runs on: {:?}", t.lines);
    }
    assert!(w.app.moves_run() && !dir.join("release").exists());
    assert_eq!(w.recorded(kind), 0, "not before its steps end");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    let t = finished(w).await;
    assert_eq!(w.recorded(kind), 1, "the ticks after its steps ended record it: {:?}", t.lines);
    assert!(!w.app.moves_run());
    t.lines
}

#[tokio::test]
async fn a_worker_starts_while_a_cut_runs_beside_the_ticks_and_the_cut_is_then_made() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"{long}\"]\n").await;
    // Lands #1 and promotes it (no slow gate); idle, the cut starts beside the ticks.
    let mut t = lands_alone(&w).await;
    t.then(w.ticks_to(&dir.join("started")).await);
    assert_eq!(t.landed[0]["landed"], "web#1", "{t:?}");
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "it runs on: {:?}", t.lines);
    let lines = starts_while_it_runs(&w, &dir, "CutMade").await;
    let cut = lines.iter().find(|l| l["cut"] == "web").expect("the cut is recorded");
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
    assert!(cut["failed"].is_null(), "{cut}");
    assert!(w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "v0.1.0"]).is_ok(), "tagged");
}

#[tokio::test]
async fn a_worker_starts_while_a_promotions_slow_gate_runs_beside_the_ticks_and_it_then_promotes() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\nslow = \"{long}\"\n").await;
    let main = w.remote_tip("web", "main");
    let t = lands_alone(&w).await;
    let landed = t.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    assert!(t.lines.is_empty(), "the slow gate runs on: {:?}", t.lines);
    let lines = starts_while_it_runs(&w, &dir, "Promoted").await;
    assert!(lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == landed.as_str()), "{lines:?}");
    assert_ne!(main, landed);
    assert_eq!(w.remote_tip("web", "main"), landed);
}

/// Issues `titles` of `web`, numbered from `first`, become ready, and ticks start a worker on
/// each; each commits and is done.
async fn done_while_it_runs(w: &World, first: u64, titles: &[&str]) {
    for t in titles {
        w.app.issue_add("web", t, "body", false, &[]).await.unwrap();
    }
    for _ in titles {
        assert!(w.tick_alone().await.started.is_some(), "a worker starts while the move runs");
    }
    for (n, t) in (first..).zip(titles) {
        w.done(&w.worker_on("web", n).await, t, "x").await;
    }
}

/// Ticks, each a minute on, until `n` landings of web landed: what each landed, in order. Each
/// landing's fast gate runs beside the ticks, and the next tick finishes it.
async fn land_while_it_runs(w: &World, n: usize) -> Vec<Value> {
    let mut landed = Vec::new();
    tokio::time::timeout(STUCK, async {
        while landed.len() < n {
            w.advance(1);
            landed.extend(w.tick_alone().await.landed.into_iter().filter(|l| l["landed"].is_string()));
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{n} land while the move runs: {landed:?}"));
    landed
}

/// What web asks of the heavy queue, waiting or running.
async fn queued_of_web(w: &World) -> Vec<String> {
    w.queued().await.into_iter().filter(|q| q.ends_with(" web")).collect()
}

#[tokio::test]
async fn a_worker_lands_while_a_promotions_slow_gate_runs_and_the_base_moves_to_the_tip_it_read() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\nslow = \"{long}\"\n").await;
    let main = w.remote_tip("web", "main");
    let read = lands_alone(&w).await.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    until_file(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    let landed = land_while_it_runs(&w, 1).await;
    assert_eq!(landed[0]["landed"], "web#2", "#2 lands while the slow gate of #1's tip runs");
    let two = landed[0]["commit"].as_str().unwrap().to_string();
    assert_eq!(w.remote_tip("web", "proving"), two);
    assert_eq!(w.remote_tip("web", "main"), main, "the base waits for the slow gate");
    assert_eq!(queued_of_web(&w).await, ["slow gate of web"], "no second promotion of web starts beside it");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its gate ends");
    let t = finished(&w).await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == read.as_str()), "{:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), read, "the base moves to the tip it read, not past it");
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == two.as_str()), "then #2's: {:?}", t.lines);
}

#[tokio::test]
async fn two_workers_land_while_a_cut_waits_on_its_remote_step_and_their_promotion_is_cut_next() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"{long}\"]\n").await;
    let one = lands_alone(&w).await.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    w.ticks_to(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b", "c"]).await;
    let landed = land_while_it_runs(&w, 2).await;
    let mut issues: Vec<_> = landed.iter().map(|l| l["landed"].as_str().unwrap()).collect();
    issues.sort();
    assert_eq!(issues, ["web#2", "web#3"], "both land while the cut runs");
    let last = landed[1]["commit"].as_str().unwrap().to_string();
    // And are promoted, the host idle, its push beside the ticks.
    tokio::time::timeout(STUCK, async {
        while w.remote_tip("web", "main") != last {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("and are promoted, the host idle");
    assert!(w.app.moves_run() && !dir.join("release").exists(), "the cut runs on");
    assert_eq!(queued_of_web(&w).await, ["cut of web"], "no second cut of web starts beside it");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    let t = finished(&w).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("the cut: {:?}", t.lines));
    assert_eq!((&cut["version"], &cut["commit"]), (&"v0.1.0".into(), &one.as_str().into()), "of the base it read");
    let t = w.tick().await;
    let next = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("owed a cut: {:?}", t.lines));
    assert_eq!((&next["version"], &next["commit"]), (&"v0.1.1".into(), &last.as_str().into()), "{next}");
}

#[tokio::test]
async fn a_promotion_whose_gate_ends_while_a_cut_runs_its_steps_leaves_the_cut_its_lock_and_both_are_made() {
    let w = World::new();
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    // Only #2's promotion holds in its slow gate: #1's passes at once, and is cut.
    let slow = format!("if test -e b; then {}; fi", w.holds(&g));
    declares(&w, &dir, &format!("[gate]\nfast = \"true\"\nslow = \"{slow}\"\n\n[cut]\nsteps = [\"{{long}}\"]\n")).await;
    let one = lands_alone(&w).await.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    tick_until(&w, &dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    let two = land_while_it_runs(&w, 1).await[0]["commit"].as_str().unwrap().to_string();
    tick_until(&w, &g.join("started")).await;
    let mut both = queued_of_web(&w).await;
    both.sort();
    assert_eq!(both, ["cut of web", "slow gate of web"], "each runs beside the other");
    std::fs::write(g.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, async {
        while w.remote_tip("web", "main") != two {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("#2 is promoted while the cut runs");
    assert_eq!(queued_of_web(&w).await, ["cut of web"], "no second cut of web starts beside it");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    let t = finished(&w).await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("the cut: {:?}", t.lines));
    assert_eq!((&cut["version"], &cut["commit"]), (&"v0.1.0".into(), &one.as_str().into()), "of the base it read");
}

#[tokio::test]
async fn while_a_landing_runs_beside_the_ticks_the_next_of_its_checkout_stacks_on_it_and_another_checkouts_lands() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"{long}\"\n").await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.advance(1);
    w.tick_stacked().await;
    // Another checkout's worker starts, and is done while web's landing runs.
    w.checkout("api").await;
    w.app.issue_add("api", "a", "body", false, &[]).await.unwrap();
    assert!(w.tick_alone().await.started.is_some());
    w.done(&w.worker_on("api", 1).await, "a", "x").await;
    let mut landed = Vec::new();
    tokio::time::timeout(STUCK, async {
        while landed.is_empty() {
            w.advance(1);
            landed.extend(w.tick_alone().await.landed);
            assert_eq!(queued_of_web(&w).await, ["fast gate of web"; 2], "#2 stacked on #1, its gate asked");
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("api lands");
    assert_eq!(landed[0]["landed"], "api#1", "api's line moves beside web's landing: {landed:?}");
    std::fs::write(dir.join("release"), "").unwrap();
    let issues: Vec<_> =
        land_while_it_runs(&w, 2).await.iter().map(|l| l["landed"].as_str().unwrap().to_string()).collect();
    assert_eq!(issues, ["web#1", "web#2"], "then each of web, in its order");
}

/// Homebrew has `web` 0.0.9 installed, its keg's one program `tool`, linked on PATH.
fn links_tool(w: &World) {
    let bin = w.dir.join("brew/Cellar/web/0.0.9/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("tool"), "#!/bin/sh\n").unwrap();
    let opt = w.dir.join("brew/opt/web");
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(bin.parent().unwrap(), &opt).unwrap();
    link_bin(&w.dir, "web");
    w.host.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
}

/// A gate step that, in a tree holding `b`, the first time holds (in `g`) until the cut's install
/// releases it, then finds `tool` missing; else passes. Each run in such a tree is logged in
/// `g/runs`.
fn spoilt_once(w: &World, g: &Path) -> String {
    red_once_saying(w, g, "tool")
}

/// [`spoilt_once`], its red saying `program` is not found.
fn red_once_saying(w: &World, g: &Path, program: &str) -> String {
    let (hold, d) = (w.holds(g), g.display());
    format!(
        "if test -e b; then echo run >> {d}/runs; fi; if test -e b && ! test -e {d}/rerun; then touch {d}/rerun; \
         ({hold}); echo './gate.sh: line 74: {program}: command not found'; exit 127; fi"
    )
}

/// Ticks, a minute apart, until `path` is there.
async fn tick_until(w: &World, path: &Path) {
    tokio::time::timeout(STUCK, async {
        while !path.exists() {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} is there", path.display()));
}

/// The cut's install, once it starts, releases the gate holding in `g`; the cut's steps, held
/// in `dir`, are released, and ticks run until it installs.
async fn installs_under(w: &World, dir: &Path, g: &Path) {
    let release = g.join("release");
    let touch = release.clone();
    *w.host.while_upgrading.lock().unwrap() = Some(Box::new(move || std::fs::write(touch, "").unwrap()));
    std::fs::write(dir.join("release"), "").unwrap();
    tick_until(w, &release).await;
}

/// Homebrew unlinks a formula's keg before it links the new one: a landing's gate that runs
/// the formula's program in that moment finds it missing. Its red, on `tool: command not found`
/// while the cut installed `tool`, is the install's, not the change's: the gate runs again, and
/// the worker is never told red.
#[tokio::test]
async fn a_gate_red_on_a_program_a_cut_installed_as_it_ran_runs_again_and_its_worker_is_not_told_red() {
    let w = World::new();
    links_tool(&w);
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    let toml =
        format!("[gate]\nfast = \"{}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n", spoilt_once(&w, &g));
    declares(&w, &dir, &toml).await;
    assert_eq!(lands_alone(&w).await.landed[0]["landed"], "web#1");
    w.ticks_to(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.advance(1);
    assert!(w.tick_stacked().await.landed.is_empty(), "#2's gate runs beside the ticks");
    until_file(&g.join("started")).await;
    installs_under(&w, &dir, &g).await;
    let landed = land_while_it_runs(&w, 1).await;
    assert_eq!(landed[0]["landed"], "web#2", "{landed:?}");
    assert_eq!(std::fs::read_to_string(g.join("runs")).unwrap().lines().count(), 2, "its gate ran again");
    assert_eq!(w.recorded("LayerRed"), 0, "its worker is never told red");
}

/// A gate red as a cut installs `tool`, on another program not found, is its tree's: it is not
/// run again, and its worker is told red.
#[tokio::test]
async fn a_gate_red_on_a_program_no_cut_installed_is_red_though_a_cut_installed_as_it_ran() {
    let w = World::new();
    links_tool(&w);
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    let toml = format!(
        "[gate]\nfast = \"{}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n",
        red_once_saying(&w, &g, "other")
    );
    declares(&w, &dir, &toml).await;
    assert_eq!(lands_alone(&w).await.landed[0]["landed"], "web#1");
    w.ticks_to(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.advance(1);
    assert!(w.tick_stacked().await.landed.is_empty(), "#2's gate runs beside the ticks");
    until_file(&g.join("started")).await;
    installs_under(&w, &dir, &g).await;
    tokio::time::timeout(STUCK, async {
        while w.recorded("LayerRed") == 0 {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("its worker is told red");
    assert_eq!(std::fs::read_to_string(g.join("runs")).unwrap().lines().count(), 1, "its gate ran once");
}

/// A gate that starts once the cut's install of `tool` ended, red on `tool` not found, is its
/// tree's: the install no longer runs, so it is not run again, and its worker is told red.
#[tokio::test]
async fn a_gate_red_on_a_program_a_cut_installed_before_it_started_is_red() {
    let w = World::new();
    links_tool(&w);
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    std::fs::create_dir_all(&g).unwrap();
    let d = g.display();
    let red = format!(
        "if test -e b; then echo run >> {d}/runs; fi; if test -e b && ! test -e {d}/rerun; then touch {d}/rerun; \
         echo './gate.sh: line 74: tool: command not found'; exit 127; fi"
    );
    let toml = format!("[gate]\nfast = \"{red}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n");
    declares(&w, &dir, &toml).await;
    assert_eq!(lands_alone(&w).await.landed[0]["landed"], "web#1");
    w.ticks_to(&dir.join("started")).await;
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    finished(&w).await;
    assert_eq!(w.recorded("CutMade"), 1, "the cut, its install ended, is made");
    w.advance(1);
    done_while_it_runs(&w, 2, &["b"]).await;
    tokio::time::timeout(STUCK, async {
        while w.recorded("LayerRed") == 0 {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("its worker is told red");
    assert_eq!(std::fs::read_to_string(g.join("runs")).unwrap().lines().count(), 1, "its gate ran once");
}

/// The same for a promotion's slow gate: not recorded red, it is gated again and the base moves.
#[tokio::test]
async fn a_promotions_gate_red_on_a_program_a_cut_installed_as_it_ran_runs_again_and_promotes() {
    let w = World::new();
    links_tool(&w);
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    let slow = spoilt_once(&w, &g);
    let toml =
        format!("[gate]\nfast = \"true\"\nslow = \"{slow}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n");
    declares(&w, &dir, &toml).await;
    assert_eq!(lands_alone(&w).await.landed[0]["landed"], "web#1");
    tick_until(&w, &dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    let two = land_while_it_runs(&w, 1).await[0]["commit"].as_str().expect("#2 lands").to_string();
    tick_until(&w, &g.join("started")).await;
    installs_under(&w, &dir, &g).await;
    let mut lines = Vec::new();
    tokio::time::timeout(STUCK, async {
        while w.remote_tip("web", "main") != two {
            w.advance(1);
            lines.extend(w.tick_alone().await.lines);
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("#2's tip is promoted: {lines:?}"));
    assert!(lines.iter().all(|l| l["red"].is_null()), "never recorded red: {lines:?}");
    assert_eq!(std::fs::read_to_string(g.join("runs")).unwrap().lines().count(), 2, "its gate ran again");
}
