//! A resource that dies under its holders: seen 2026-12-04, host Docker's VM
//! died twice while colima said `Running`, and each time a gate's or a worker's red was the
//! first sign. A resource declares a probe and a repair; each tick probes it, one down holds
//! what asks for it, and its repair runs once three probes in a row have failed (one past its
//! limit may be a busy host, seen 2026-12-07) while nothing holds it, else doctor leaves it to
//! the watch.

use std::path::Path;

use factorium::{App, Exclusive};
use factorium_domain::settings::Resource;
use serde_json::Value;

use crate::fixture::{LOOK, STUCK, World, finding_keys, until_file};

/// Declares `docker`, up while `dir/up` exists; its repair holds until `dir/go/release`, notes
/// `dir/repaired` and brings it up.
async fn declare(w: &World, dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let d = dir.display();
    let probe = format!("test -e {d}/up || {{ echo 'Cannot connect to the Docker daemon'; exit 1; }}");
    let repair = format!("({}) && touch {d}/repaired {d}/up", w.holds(&dir.join("go")));
    let docker = Resource { slots: 4, probe: Some(probe), repair: Some(repair), ..Resource::default() };
    w.app.resource_declare("docker", Some(docker), false).await.unwrap();
}

/// Doctor's finding keyed `key`, if it has one.
async fn finding(w: &World, key: &str) -> Option<String> {
    let d = w.doctor().await;
    let found = d["findings"].as_array().unwrap().iter().find(|f| f["key"] == key).cloned();
    found.map(|f| f["what"].as_str().unwrap().to_string())
}

/// Ticks, a minute apart, until `done` holds of a tick's `probed`.
async fn ticking(w: &World, what: &str, mut done: impl AsyncFnMut(&[Value]) -> bool) {
    let ticks = async {
        loop {
            w.advance(1);
            if done(&w.tick_alone().await.probed).await {
                return;
            }
            tokio::time::sleep(LOOK).await;
        }
    };
    tokio::time::timeout(STUCK, ticks).await.unwrap_or_else(|_| panic!("{what}"))
}

/// Ticks until one's `probed` says `key` of docker: answers what all of them said.
async fn ticks_until(w: &World, key: &str) -> Vec<Value> {
    let mut all = Vec::new();
    ticking(w, key, async |p| {
        all.extend(p.iter().cloned());
        has(p, key)
    })
    .await;
    all
}

fn has(probed: &[Value], key: &str) -> bool {
    probed.iter().any(|p| p[key] == "docker")
}

/// Two more ticks of `app`, a minute apart, whose probes fail: the second starts the repair.
async fn fails_twice_more(w: &World, app: &App) {
    w.advance(1);
    let probed = app.tick().await.unwrap().probed;
    assert!(!has(&probed, "repairing"), "two failed probes repair nothing: {probed:?}");
    w.advance(1);
    let probed = app.tick().await.unwrap().probed;
    assert!(has(&probed, "repairing"), "the third does: {probed:?}");
}

#[tokio::test]
async fn a_probe_that_fails_twice_and_then_passes_runs_no_repair_and_what_waits_for_it_starts() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("go/release"), "").unwrap();
    let probed = w.tick_alone().await.probed;
    assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
    // A command asks for docker while it is down, and waits.
    let ran = w.dir.join("ran");
    let line = format!("touch {}", ran.display());
    let how = Exclusive { resources: vec!["docker".into()], ..Exclusive::default() };
    let cli = w.run();
    let asks = cli.worker_exclusive_as(None, &w.dir, &line, how);
    let looks = async {
        w.until_queued(&line).await;
        w.advance(1);
        let probed = w.tick_alone().await.probed;
        assert!(!has(&probed, "repairing"), "{probed:?}");
        let what = finding(&w, "resource:docker:down").await.expect("still down");
        assert!(what.contains("2 so far") && what.contains("1 waiting for it"), "{what}");
        assert!(!ran.exists(), "it waits while docker is down");
        // Slow, not dead: the third probe passes.
        std::fs::write(dir.join("up"), "").unwrap();
        let probed = ticks_until(&w, "up").await;
        assert!(!has(&probed, "repairing"), "{probed:?}");
        // The command, asleep on the clock, asks again and starts.
        w.poll(1).await;
        w.gone(&line).await;
    };
    let (ran_ok, ()) = tokio::time::timeout(STUCK, async { tokio::join!(asks, looks) }).await.expect("it runs");
    assert_eq!(ran_ok.unwrap()["ok"], true);
    assert!(ran.exists(), "what waited for docker ran once it was up");
    assert!(!dir.join("repaired").exists(), "no repair");
    // Down again, the count starts again.
    std::fs::remove_file(dir.join("up")).unwrap();
    w.advance(1);
    assert!(!has(&w.tick_alone().await.probed, "repairing"));
    let what = finding(&w, "resource:docker:down").await.expect("down again");
    assert!(what.contains("1 so far"), "{what}");
}

#[tokio::test]
async fn three_failed_probes_in_a_row_run_the_repair_once() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    assert!(has(&w.tick_alone().await.probed, "down"));
    fails_twice_more(&w, &w.app).await;
    let what = finding(&w, "resource:docker:down").await.expect("down");
    assert!(what.contains("its repair runs"), "{what}");
    std::fs::write(dir.join("go/release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    let probed = ticks_until(&w, "up").await;
    assert!(!has(&probed, "repairing"), "once: {probed:?}");
    assert!(probed.iter().any(|p| p["repaired"] == "docker" && p["ok"] == true), "{probed:?}");
}

#[tokio::test]
async fn the_count_of_failed_probes_survives_a_restart_of_the_daemon() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("go/release"), "").unwrap();
    assert!(has(&w.tick_alone().await.probed, "down"));
    w.advance(1);
    assert!(!has(&w.tick_alone().await.probed, "repairing"));
    // The daemon starts again: its third failed probe starts the repair.
    let restarted = w.run();
    restarted.daemon_start().await.unwrap();
    w.advance(1);
    let probed = restarted.tick().await.unwrap().probed;
    assert!(has(&probed, "repairing"), "the third failed probe, across the restart: {probed:?}");
    tokio::time::timeout(STUCK, restarted.held_ended()).await.expect("the repair ends");
    assert!(dir.join("repaired").exists());
}

#[tokio::test]
async fn a_gate_asking_for_a_resource_down_waits_while_its_repair_runs_and_lands_once_it_is_up() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    // The gate is red whenever it runs with docker down.
    let (log, d) = (dir.join("log"), dir.display());
    let gate = format!("if [ -e {d}/up ]; then echo green >> {d}/log; else echo red >> {d}/log; exit 1; fi");
    w.checkout("web").await;
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    let toml = format!("[gate]\nfast = \"{gate}\"\nresources = [\"docker\"]\n");
    w.push_by_hand("web", "proving", "factorium.toml", &toml);
    w.app.issue_add("web", "t1", "body", false, &[]).await.unwrap();
    // The first tick finds docker down, before any gate asks; the third failed probe starts its
    // repair: nothing holds it.
    let probed = w.tick_alone().await.probed;
    assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
    let what = finding(&w, "resource:docker:down").await.expect("doctor names it");
    assert!(what.contains("its repair waits for 3 failed probes in a row, 1 so far"), "{what}");
    fails_twice_more(&w, &w.app).await;
    let what = finding(&w, "resource:docker:down").await.expect("still named");
    assert!(what.contains("Cannot connect to the Docker daemon") && what.contains("its repair runs"), "{what}");
    let wk = w.worker_on("web", 1).await;
    w.done(&wk, "f1", "x").await;
    // Its landing's gate asks, and waits for docker.
    let waits_for = async |_: &[Value]| {
        let heavy = w.doctor().await["heavy"].as_array().cloned().unwrap();
        heavy.iter().any(|e| e["waits_for"] == "docker")
    };
    ticking(&w, "the gate waits for docker", waits_for).await;
    let what = finding(&w, "resource:docker:down").await.expect("still named");
    assert!(what.contains("1 waiting for it"), "{what}");
    assert!(!log.exists(), "no gate ran while docker was down");
    // The repair ends: the next tick collects it, probes docker up, and the gate runs green.
    std::fs::write(dir.join("go/release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    let probed = ticks_until(&w, "up").await;
    assert!(probed.iter().any(|p| p["repaired"] == "docker" && p["ok"] == true), "{probed:?}");
    assert!(finding(&w, "resource:docker:down").await.is_none());
    let green = async |_: &[Value]| std::fs::read_to_string(&log).unwrap_or_default().contains("green");
    ticking(&w, "the gate runs once docker is up", green).await;
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "green\n", "never red");
}

#[tokio::test]
async fn a_resource_down_under_a_holder_is_left_to_the_watch_and_repaired_once_it_ends() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("up"), "").unwrap();
    std::fs::write(dir.join("go/release"), "").unwrap();
    assert!(w.tick_alone().await.probed.is_empty(), "up: nothing to say");
    // A program holds docker; then its VM dies.
    let held = w.dir.join("held");
    let line = w.holds(&held);
    let how = Exclusive { resources: vec!["docker".into()], ..Exclusive::default() };
    let cli = w.run();
    let holder = cli.worker_exclusive_as(None, &w.dir, &line, how);
    let looks = async {
        until_file(&held.join("started")).await;
        std::fs::remove_file(dir.join("up")).unwrap();
        let probed = w.tick_alone().await.probed;
        assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
        for _ in 0..2 {
            w.advance(1);
            let probed = w.tick_alone().await.probed;
            assert!(!has(&probed, "repairing"), "held: no repair after three failures: {probed:?}");
        }
        let what = finding(&w, "resource:docker:down").await.expect("doctor names it for the watch");
        assert!(what.contains("its repair waits, as `") && what.contains("holds it"), "{what}");
        assert!(!dir.join("repaired").exists());
        std::fs::write(held.join("release"), "").unwrap();
        w.gone(&line).await;
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(holder, looks) }).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);
    // Its holder gone, the next tick repairs it.
    ticks_until(&w, "repairing").await;
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    ticks_until(&w, "up").await;
    assert!(dir.join("repaired").exists());
    assert!(!finding_keys(&w.doctor().await).iter().any(|k| k.starts_with("resource:docker")));
}
