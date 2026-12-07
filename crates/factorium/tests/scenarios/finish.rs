//! A move's finish beside the daemon's ticks: seen 2026-12-06, finishing the cut of factorium
//! (its tag pushed, `brew upgrade` waiting for the tap) took 78.3 s of one tick, and the landings'
//! pushes held others. The tick that finds a move's steps ended only starts its finish; the tick
//! that finds that ended records it, and no other move of its kind of that checkout starts between.

use std::time::{Duration, Instant};

use factorium::Tick;

use crate::fixture::{CLAUDE, LOOK, World, bounded, paused};

/// A tick of the daemon, bounded: one that waited on a finish takes past it.
const TICK_BOUND: Duration = Duration::from_secs(3);

/// One tick, within [`TICK_BOUND`].
async fn tick_quick(w: &World) -> Tick {
    let at = Instant::now();
    let t = w.tick_alone().await;
    assert!(at.elapsed() < TICK_BOUND, "the tick waited on a finish: {:?}", at.elapsed());
    t
}

/// Ticks, each within [`TICK_BOUND`], until `done` holds.
async fn ticks_until(w: &World, what: &str, mut done: impl FnMut(&Tick) -> bool) -> Tick {
    bounded(what, async {
        loop {
            let t = tick_quick(w).await;
            if done(&t) {
                return t;
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_cut_whose_install_takes_ticks_finishes_beside_them_and_is_made_once_it_answers() {
    let w = World::new();
    // Installed before, so the cut upgrades it; not the daemon's formula, which it would upgrade too.
    w.installed("web");
    // `brew upgrade` runs until the scenario lets it end.
    let (hook, mut starts, end) = paused();
    *w.host.while_upgrading.lock().unwrap() = Some(hook);
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let cut = |t: &Tick| t.lines.iter().find(|l| l["cut"] == "web").cloned();
    ticks_until(&w, "the cut's install starting", |t| {
        assert!(cut(t).is_none(), "not before its install answers: {:?}", t.lines);
        starts.try_recv().is_ok()
    })
    .await;
    for _ in 0..3 {
        w.advance(1);
        let t = tick_quick(&w).await;
        assert!(cut(&t).is_none(), "its install runs on: {:?}", t.lines);
    }
    assert_eq!(w.recorded("CutMade"), 0, "not before its install answers");
    assert!(w.app.moves_run(), "its finish runs beside the ticks");
    let tags = w.git(&w.dir.join("remotes/web.git"), &["tag"]).unwrap();
    assert_eq!(tags, "v0.1.0", "one cut, its tag pushed: no second starts while it finishes");
    end.send(()).unwrap();
    bounded("its install ending", w.app.held_ended()).await;
    let t = tick_quick(&w).await;
    let cut = cut(&t).expect("the tick after its install answered records the cut");
    assert!(cut["failed"].is_null() && cut["installed"] == "web" && cut["version"] == "v0.1.0", "{cut}");
    assert_eq!(w.recorded("CutMade"), 1);
}

#[tokio::test]
async fn a_landing_whose_push_takes_ticks_lands_beside_them_once_it_answers() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    // origin takes a push only once the scenario lets it.
    let hold = w.dir.join("push");
    let hook = w.dir.join("remotes/web.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(&hold))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.done(&wk, "a", "x").await;
    let tip = w.remote_tip("web", "proving");
    let landed = |t: &Tick| t.landed.iter().any(|l| l["landed"] == "web#1");
    ticks_until(&w, "its push starting", |t| {
        assert!(!landed(t), "not before its push answers: {:?}", t.landed);
        hold.join("started").exists()
    })
    .await;
    for _ in 0..3 {
        w.advance(1);
        let t = tick_quick(&w).await;
        assert!(!landed(&t), "its push runs on: {:?}", t.landed);
        assert!(!t.lines.iter().any(|l| l["promoted"] == "web"), "nothing promoted before it lands: {:?}", t.lines);
    }
    assert_eq!(w.remote_tip("web", "proving"), tip, "proving is where it was");
    std::fs::write(hold.join("release"), "").unwrap();
    bounded("its push ending", w.app.held_ended()).await;
    let t = tick_quick(&w).await;
    assert!(landed(&t), "the tick after its push answered lands it: {:?}", t.landed);
    assert_ne!(w.remote_tip("web", "proving"), tip);
}

/// doctor's `moving` of web: each move in flight, as `(move, phase)`.
async fn moving(w: &World) -> Vec<(String, String)> {
    let doctor = w.doctor().await;
    let each = doctor["moving"].as_array().unwrap_or_else(|| panic!("doctor answers `moving`: {doctor}")).clone();
    each.iter()
        .filter(|m| m["checkout"] == "web")
        .map(|m| (m["move"].as_str().unwrap().to_string(), m["phase"].as_str().unwrap().to_string()))
        .collect()
}

/// A pre-receive hook on web's origin that holds each push until `hold` has a `release`.
fn pushes_held(w: &World, hold: &std::path::Path) {
    let hook = w.dir.join("remotes/web.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", w.holds(hold))).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn a_promotion_pushing_past_its_bound_is_in_flight_for_doctor_and_no_unpromoted_finding() {
    let w = World::new();
    // #2 keeps working: the checkout is never idle, so only the bound promotes.
    w.two_at_work().await;
    w.lands("web", 1, "a").await;
    let hold = w.dir.join("push");
    pushes_held(&w, &hold);
    w.advance(61);
    let promoted = |t: &Tick| t.lines.iter().any(|l| l["promoted"] == "web");
    ticks_until(&w, "its push starting", |t| {
        assert!(!promoted(t), "not before its push answers: {:?}", t.lines);
        hold.join("started").exists()
    })
    .await;
    assert_eq!(moving(&w).await, [("promote".to_string(), "pushing".to_string())]);
    let keys = w.finding_keys().await;
    assert!(!keys.contains(&"unpromoted:web".to_string()), "its promotion pushes: {keys:?}");
    std::fs::write(hold.join("release"), "").unwrap();
    bounded("its push ending", w.app.held_ended()).await;
    assert!(promoted(&tick_quick(&w).await), "the tick after its push answered records it");
    assert_eq!(moving(&w).await, []);
}

#[tokio::test]
async fn a_promotion_listing_its_mutants_past_its_bound_is_in_flight_for_doctor_and_no_unpromoted_finding() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let main = w.remote_tip("web", "main");
    let landing = serde_json::json!({ "target": "origin/main", "from": main, "lines": 3, "records": [] });
    let listing = serde_json::json!({ "landing": landing, "candidates": { "rust": [] }, "next": "" });
    w.host.slimfit.lock().unwrap().insert("check".into(), listing.to_string());
    // slimfit's listing runs until the scenario lets it end.
    let (hook, mut starts, end) = paused();
    *w.host.while_listing.lock().unwrap() = Some(hook);
    let held = "[[suite]]\nname = \"rust\"\npreset = \"rust\"\n\n[check]\nmutants_target = \"origin/main\"\n";
    w.done(&wk, "slimfit.toml", held).await;
    ticks_until(&w, "its listing starting", |_| starts.try_recv().is_ok()).await;
    w.advance(61);
    assert_eq!(moving(&w).await, [("promote".to_string(), "listing".to_string())]);
    let keys = w.finding_keys().await;
    assert!(!keys.contains(&"unpromoted:web".to_string()), "its promotion lists its mutants: {keys:?}");
    end.send(()).unwrap();
    bounded("its listing ending", w.app.held_ended()).await;
    let t = tick_quick(&w).await;
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#2"), "its listing read, the issue filed: {:?}", t.lines);
    assert_eq!(moving(&w).await, []);
}

#[tokio::test]
async fn a_cut_finishing_past_its_bound_is_in_flight_for_doctor_and_no_uncut_finding() {
    let w = World::new();
    w.installed("web");
    let (hook, mut starts, end) = paused();
    *w.host.while_upgrading.lock().unwrap() = Some(hook);
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    ticks_until(&w, "the cut's install starting", |_| starts.try_recv().is_ok()).await;
    w.advance(24 * 60 + 1);
    assert_eq!(moving(&w).await, [("cut".to_string(), "finishing".to_string())]);
    let keys = w.finding_keys().await;
    assert!(!keys.contains(&"uncut:web".to_string()), "its cut finishes: {keys:?}");
    end.send(()).unwrap();
    bounded("its install ending", w.app.held_ended()).await;
    assert!(tick_quick(&w).await.lines.iter().any(|l| l["cut"] == "web"), "the tick after records the cut");
    assert_eq!(moving(&w).await, []);
}
