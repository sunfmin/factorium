//! A move's finish beside the daemon's ticks: seen 2026-12-06, finishing the cut of factorium
//! (its tag pushed, `brew upgrade` waiting for the tap) took 78.3 s of one tick, and the landings'
//! pushes held others. The tick that finds a move's steps ended only starts its finish; the tick
//! that finds that ended records it, and no other move of its kind of that checkout starts between.

use std::time::Instant;

use factorium::Tick;

use crate::fixture::{CLAUDE, LOOK, STUCK, World, bounded, paused};

/// One tick, within [`STUCK`]: a finish is held at least that long unless the scenario ends it, so
/// a tick that waited on one takes past it, and one a loaded host stalls does not.
async fn tick_quick(w: &World) -> Tick {
    let at = Instant::now();
    let t = w.tick_alone().await;
    assert!(at.elapsed() < STUCK, "the tick waited on a finish: {:?}", at.elapsed());
    t
}

/// Ticks, each within [`STUCK`], until `done` holds.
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
    w.host.programs.brew.lock().unwrap().during = Some(hook);
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let cut = |t: &Tick, name: &str| t.lines.iter().find(|l| l["cut"] == name).cloned();
    ticks_until(&w, "the cut's install starting", |t| {
        assert!(cut(t, "web").is_none(), "not before its install answers: {:?}", t.lines);
        starts.try_recv().is_ok()
    })
    .await;
    // A second checkout finishes its cut on the same tick so a store failure keeps both for the next.
    let api = w.checkout("api").await;
    let hold = w.dir.join("api-tag");
    let hook = w.dir.join("remotes/api.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = format!("#!/bin/sh\nread _ _ r\ncase \"$r\" in refs/tags/*) {} ;; esac\n", w.holds(&hold));
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    w.git(&api, &["checkout", "-B", "main", "origin/main"]).unwrap();
    let cfg = std::fs::read_to_string(api.join("factorium.toml")).unwrap().replace("formula = \"web\"\n", "");
    std::fs::write(api.join("factorium.toml"), cfg).unwrap();
    w.git(&api, &["add", "factorium.toml"]).unwrap();
    w.git(&api, &["commit", "-qm", "no formula"]).unwrap();
    w.git(&api, &["push", "-q", "origin", "main"]).unwrap();
    ticks_until(&w, "the second cut's tag starting", |t| {
        assert!(cut(t, "web").is_none(), "its install runs on: {:?}", t.lines);
        hold.join("started").exists()
    })
    .await;
    for _ in 0..3 {
        w.advance(1);
        let t = tick_quick(&w).await;
        assert!(cut(&t, "web").is_none(), "its install runs on: {:?}", t.lines);
    }
    assert_eq!(w.recorded("CutMade"), 0, "not before its install answers");
    assert!(w.app.moves_run(), "its finish runs beside the ticks");
    let tags = w.git(&w.dir.join("remotes/web.git"), &["tag"]).unwrap();
    assert_eq!(tags, "v0.1.0", "one cut, its tag pushed: no second starts while it finishes");
    end.send(()).unwrap();
    std::fs::write(hold.join("release"), "").unwrap();
    bounded("their finishes ending", w.app.held_ended()).await;
    // A store failure while recording keeps both ended finishes for the next tick.
    w.migrate(
        "CREATE TRIGGER fail_cut BEFORE INSERT ON events WHEN NEW.kind = 'CutMade' \
         BEGIN SELECT RAISE(ABORT, 'store busy'); END;",
    );
    let failed = w.app.tick().await.expect_err("the store refused CutMade");
    assert_eq!(failed.code, "store", "{failed}");
    assert_eq!(w.recorded("CutMade"), 0, "neither cut recorded while the store failed");
    assert!(w.app.moves_run(), "both ended finishes stay queued for the next tick");
    w.migrate("DROP TRIGGER fail_cut;");
    let t = tick_quick(&w).await;
    let web_cut = cut(&t, "web").expect("the tick after its install answered records the cut");
    assert!(
        web_cut["failed"].is_null() && web_cut["installed"] == "web" && web_cut["version"] == "v0.1.0",
        "{web_cut}"
    );
    let api_cut = cut(&t, "api").expect("the second ended cut was kept across the store failure too");
    assert!(api_cut["failed"].is_null() && api_cut["version"] == "v0.1.0", "{api_cut}");
    assert_eq!(w.recorded("CutMade"), 2);
    assert!(!w.app.moves_run());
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
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), listing.to_string());
    // slimfit's listing runs until the scenario lets it end.
    let (hook, mut starts, end) = paused();
    w.host.programs.slimfit.lock().unwrap().during = Some(hook);
    let held = "[[suite]]\nname = \"rust\"\npreset = \"rust\"\n\n[check]\nmutants_target = \"origin/main\"\n";
    w.done(&wk, "slimfit.toml", held).await;
    ticks_until(&w, "its listing starting", |_| starts.try_recv().is_ok()).await;
    w.advance(61);
    assert_eq!(moving(&w).await, [("promote".to_string(), "listing".to_string())]);
    let keys = w.finding_keys().await;
    assert!(!keys.contains(&"unpromoted:web".to_string()), "its promotion lists its mutants: {keys:?}");
    end.send(()).unwrap();
    bounded("its listing ending", w.app.held_ended()).await;
    let t = w.tick_fetched().await;
    assert!(t.lines.iter().any(|l| l["mutants"] == "web#2"), "its listing read, the issue filed: {:?}", t.lines);
    assert_eq!(moving(&w).await, []);
}

#[tokio::test]
async fn a_cut_finishing_past_its_bound_is_in_flight_for_doctor_and_no_uncut_finding() {
    let w = World::new();
    w.installed("web");
    let (hook, mut starts, end) = paused();
    w.host.programs.brew.lock().unwrap().during = Some(hook);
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

#[tokio::test]
async fn a_pushed_promotion_keeps_its_lock_and_result_until_the_store_takes_it() {
    let w = World::new();
    w.two_at_work().await;
    let landed = w.lands("web", 1, "a").await;
    let hold = w.dir.join("push");
    pushes_held(&w, &hold);
    w.advance(61);
    w.ticks_to(&hold.join("started")).await;
    std::fs::write(hold.join("release"), "").unwrap();
    bounded("the push ending", w.app.held_ended()).await;
    assert_eq!(w.remote_tip("web", "main"), landed.commit);
    w.migrate(
        "CREATE TRIGGER fail_promotion BEFORE INSERT ON events WHEN NEW.kind = 'Promoted' \
         BEGIN SELECT RAISE(ABORT, 'store busy'); END;",
    );
    assert_eq!(w.app.tick().await.unwrap_err().code, "store");
    assert_eq!(w.recorded("Promoted"), 0);
    assert_eq!(moving(&w).await, [("promote".into(), "pushing".into())]);
    w.migrate("DROP TRIGGER fail_promotion;");
    let t = w.tick_alone().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == landed.commit), "{:?}", t.lines);
    assert_eq!(w.recorded("Promoted"), 1);
    assert!(moving(&w).await.is_empty());
}

/// Hold a real fetch at origin, first through another checkout's landing, then through
/// a retry. Even though the old refs are readable, web needs a good fetch to stack.
#[tokio::test]
async fn a_slow_fetch_leaves_other_lines_moving_and_its_result_is_collected_once() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let w = World::new();
    let web = w.working(CLAUDE, "a").await;
    w.checkout("api").await;
    w.app.issue_add("api", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.done(&web, "a", "x").await;
    w.done(&w.worker_on("api", 1).await, "b", "y").await;

    let hold = w.dir.join("fetch");
    let upload = w.dir.join("upload-pack");
    let script = format!(
        "#!/bin/sh\necho fetch >> {0}/calls\n({1}) || exit 1\n[ -e {0}/ok ] || exit 1\nexec git upload-pack \"$@\"\n",
        hold.display(),
        w.holds(&hold)
    );
    fs::write(&upload, script).unwrap();
    fs::set_permissions(&upload, fs::Permissions::from_mode(0o755)).unwrap();
    w.git(&w.dir.join("repos/web"), &["config", "remote.origin.uploadpack", upload.to_str().unwrap()]).unwrap();

    let before = Instant::now();
    let first = tick_quick(&w).await;
    let elapsed = before.elapsed();
    assert!(first.fetched.is_empty());
    crate::fixture::until_file(&hold.join("started")).await;
    ticks_until(&w, "api landing while web waits", |t| {
        assert!(!w.app.landing_motion(Some("web")).active());
        assert!(t.fetched.iter().all(|f| f.checkout != "web"));
        t.landed.iter().any(|l| l["landed"] == "api#1")
    })
    .await;
    assert_eq!(fs::read_to_string(hold.join("calls")).unwrap(), "fetch\n");
    fs::write(hold.join("release"), "").unwrap();
    bounded("the failed fetch ending", w.app.beside_ended()).await;
    let failed = tick_quick(&w).await;
    let entry = |t: &Tick| {
        let log: serde_json::Value = serde_json::from_str(&t.line().expect("fetch logged")).unwrap();
        let mut web = log["fetched"].as_array().unwrap().iter().filter(|f| f["checkout"] == "web");
        let f = web.next().unwrap().clone();
        assert!(web.next().is_none());
        f
    };
    let bad = entry(&failed);
    eprintln!("first tick {elapsed:?}, held fetch {} ms", bad["ms"]);
    assert!(bad["ms"].as_u64().unwrap() > 0);
    let error = bad["error"].as_str().unwrap();
    assert!(failed.failed.iter().any(|f| f.checkout == "web" && f.kind == "landing" && f.error.contains(error)));
    assert!(!w.app.landing_motion(Some("web")).active());

    fs::remove_file(hold.join("release")).unwrap();
    fs::remove_file(hold.join("started")).unwrap();
    fs::write(hold.join("ok"), "").unwrap();
    tick_quick(&w).await;
    crate::fixture::until_file(&hold.join("started")).await;
    tick_quick(&w).await;
    assert!(w.finding("failing:web").await.is_some());
    assert!(!w.app.landing_motion(Some("web")).active());
    fs::write(hold.join("release"), "").unwrap();
    bounded("the good fetch ending", w.app.beside_ended()).await;
    let good = entry(&tick_quick(&w).await);
    assert!(good["ms"].is_u64() && good["error"].is_null(), "{good}");
    assert!(w.app.landing_motion(Some("web")).active(), "the collecting tick starts the merge");
    assert!(w.tick().await.landed.iter().any(|l| l["landed"] == "web#1"));
    assert!(w.finding("failing:web").await.is_none());
}

/// Seen 2026-12-24, a watch round of tide-xcode with nothing to fix: a landing promoted while a cut ran
/// was past the cut bound as that cut was made, and opened `uncut:` before a tick could start its own.
#[tokio::test]
async fn a_landing_past_the_cut_bound_as_the_cut_before_it_is_made_is_no_uncut_finding_and_is_cut_next() {
    let w = World::new();
    w.two_at_work().await;
    w.app.settings_set(Some("cut_bound"), Some(3600)).await.unwrap();
    // A third keeps working: the checkout is never idle, so only the bound cuts.
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    let hold = w.dir.join("cut");
    let declared = format!("[cut]\nsteps = [\"{}\"]\nformula = \"web\"\n", w.holds(&hold));
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &declared).await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    w.advance(31);
    let cut = |t: &Tick| t.lines.iter().find(|l| l["cut"] == "web").cloned();
    ticks_until(&w, "its cut's steps starting", |_| hold.join("started").exists()).await;

    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    ticks_until(&w, "#2 landing beside the cut", |t| t.landed.iter().any(|l| l["landed"] == "web#2")).await;
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    w.advance(61);
    assert_eq!(w.finding("uncut:web").await, None, "a cut runs");
    std::fs::write(hold.join("release"), "").unwrap();
    let made = ticks_until(&w, "the first cut made", |t| cut(t).is_some()).await;
    assert_eq!(cut(&made).unwrap()["version"], "v0.1.0", "{:?}", made.lines);
    assert_eq!(w.finding("uncut:web").await, None, "no tick could start the next cut yet");
    let next = ticks_until(&w, "the next cut made", |t| cut(t).is_some()).await;
    assert_eq!(cut(&next).unwrap()["version"], "v0.1.1", "{:?}", next.lines);
    assert_eq!(w.finding("uncut:web").await, None);
}

#[tokio::test]
async fn a_failed_cuts_read_back_blocking_in_homebrew_runs_beside_the_ticks_and_records_once_it_answers() {
    let w = World::new();
    w.installed("web");
    w.host.programs.fault("upgrade-refused", true);
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let t = w.tick().await;
    let failed = t.lines.iter().find(|l| l["cut"] == "web").expect("a cut ran");
    assert!(failed["failed"].is_string(), "{failed}");
    assert!(w.finding("cut:web:v0.1.0").await.is_some());
    assert!(!w.app.moves_run(), "no read-back started on the tick the cut failed");

    // Homebrew now has v0.1.0, but `brew list --versions` blocks until the scenario releases it.
    w.host.programs.fault("upgrade-refused", false);
    let (hook, mut starts, end) = paused();
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        brew.installed.insert("web".into(), "0.1.0".into());
        brew.during_list = Some(hook);
    }
    let lists = || w.host.brewed().iter().filter(|b| *b == "list --versions web").count();
    let before_lists = lists();
    let cut = |t: &Tick| t.lines.iter().find(|l| l["cut"] == "web").cloned();
    ticks_until(&w, "read-back calling Homebrew", |t| {
        assert!(cut(t).is_none(), "not recorded before Homebrew answers: {:?}", t.lines);
        starts.try_recv().is_ok()
    })
    .await;
    assert!(w.app.moves_run(), "read-back runs beside the ticks");
    for _ in 0..2 {
        let t = tick_quick(&w).await;
        assert!(cut(&t).is_none(), "read-back still runs: {:?}", t.lines);
    }
    assert_eq!(w.recorded("CutMade"), 0, "not recorded before read-back finishes");
    assert_eq!(lists(), before_lists + 1, "no second read-back started while one runs");

    end.send(()).unwrap();
    bounded("read-back ending", w.app.held_ended()).await;
    let t = tick_quick(&w).await;
    let read = cut(&t).expect("the tick after read-back ends records the cut");
    assert_eq!(
        (&read["version"], &read["read_back"], &read["installed"]),
        (&serde_json::json!("v0.1.0"), &serde_json::json!(true), &serde_json::json!("web"))
    );
    assert_eq!(w.recorded("CutMade"), 1);
    assert_eq!(w.finding("cut:web:v0.1.0").await, None);
    assert!(!w.app.moves_run());
}

#[tokio::test]
async fn a_failed_cuts_read_back_blocking_in_binary_proof_runs_beside_the_ticks_and_records_once_it_proves() {
    let w = World::new();
    w.installed("web");
    w.host.programs.fault("upgrade-refused", true);
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["failed"].is_string()), "{:?}", t.lines);
    assert!(w.finding("cut:web:v0.1.0").await.is_some());

    // Homebrew installs v0.1.0 whose binary proof blocks until `dir/release` is written.
    w.host.programs.fault("upgrade-refused", false);
    let dir = w.dir.join("proof");
    let script = format!("#!/bin/sh\n{} || exit 1\necho '{{\"findings\": []}}'\n", w.holds(&dir));
    w.links_version("web", "0.1.0", &script);
    crate::fixture::link_bin(&w.dir, "web", w.app_now());
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.1.0".into());

    let cut = |t: &Tick| t.lines.iter().find(|l| l["cut"] == "web").cloned();
    ticks_until(&w, "read-back proving the binary", |t| {
        assert!(cut(t).is_none(), "not recorded before proof ends: {:?}", t.lines);
        dir.join("started").exists()
    })
    .await;
    assert!(w.app.moves_run(), "read-back runs beside the ticks");
    let t = tick_quick(&w).await;
    assert!(cut(&t).is_none(), "tick returns while proof runs: {:?}", t.lines);
    // It holds the daemon's own swap, and doctor names it.
    w.running_as(&w.app, "factorium");
    w.links_newer("factorium", crate::fixture::OPENS);
    let held = w.swap_held("0.1.0").await;
    assert!(held.contains("waits for the cut of web"), "{held}");
    assert_eq!(w.recorded("CutMade"), 0);

    std::fs::write(dir.join("release"), "").unwrap();
    bounded("read-back proof ending", w.app.held_ended()).await;
    let t = tick_quick(&w).await;
    let read = cut(&t).expect("the tick after proof ends records the cut");
    assert_eq!(
        (&read["version"], &read["read_back"], &read["installed"]),
        (&serde_json::json!("v0.1.0"), &serde_json::json!(true), &serde_json::json!("web"))
    );
    assert_eq!(w.recorded("CutMade"), 1);
    assert_eq!(w.finding("cut:web:v0.1.0").await, None);
    assert!(!w.app.moves_run());
}
