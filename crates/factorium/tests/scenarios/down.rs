//! A resource that dies under its holders: seen 2026-12-04, host Docker's VM
//! died twice while colima said `Running`, and each time a gate's or a worker's red was the
//! first sign. A resource declares a probe and a repair; each tick probes it, one down holds
//! what asks for it, and its repair runs while nothing holds it, else doctor leaves it to the
//! watch.

use std::path::Path;

use factorium::Exclusive;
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

/// Ticks, a minute apart, until `done` says so of a tick's `probed`: answers each tick's.
async fn ticks_until(w: &World, what: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let mut all = Vec::new();
    tokio::time::timeout(STUCK, async {
        loop {
            w.advance(1);
            let probed = w.tick_alone().await.probed;
            all.extend(probed.iter().cloned());
            if done(&probed) {
                return;
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: {all:?}"));
    all
}

fn has(probed: &[Value], key: &str) -> bool {
    probed.iter().any(|p| p[key] == "docker")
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
    // The first tick finds docker down, before any gate asks, and starts its repair: nothing holds it.
    let probed = w.tick_alone().await.probed;
    assert!(has(&probed, "down") && has(&probed, "repairing"), "{probed:?}");
    let what = finding(&w, "resource:docker:down").await.expect("doctor names it");
    assert!(what.contains("Cannot connect to the Docker daemon") && what.contains("its repair runs"), "{what}");
    let wk = w.worker_on("web", 1).await;
    w.done(&wk, "f1", "x").await;
    // Its landing's gate asks, and waits for docker.
    let waits = tokio::time::timeout(STUCK, async {
        loop {
            w.advance(1);
            w.tick_alone().await;
            let doctor = w.doctor().await;
            if doctor["heavy"].as_array().unwrap().iter().any(|e| e["waits_for"] == "docker") {
                return finding(&w, "resource:docker:down").await;
            }
            tokio::time::sleep(LOOK).await;
        }
    });
    let what = waits.await.expect("the gate waits for docker").expect("still named");
    assert!(what.contains("1 waiting for it"), "{what}");
    assert!(!log.exists(), "no gate ran while docker was down");
    // The repair ends: the next tick collects it, probes docker up, and the gate runs green.
    std::fs::write(dir.join("go/release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    let probed = ticks_until(&w, "docker up", |p| has(p, "up")).await;
    assert!(probed.iter().any(|p| p["repaired"] == "docker" && p["ok"] == true), "{probed:?}");
    assert!(finding(&w, "resource:docker:down").await.is_none());
    tokio::time::timeout(STUCK, async {
        while !std::fs::read_to_string(&log).unwrap_or_default().contains("green") {
            w.advance(1);
            w.tick_alone().await;
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("the gate runs once docker is up");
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
        assert!(has(&probed, "down") && !has(&probed, "repairing"), "held: no repair: {probed:?}");
        let what = finding(&w, "resource:docker:down").await.expect("doctor names it for the watch");
        assert!(what.contains("its repair waits, as `") && what.contains("holds it"), "{what}");
        assert!(!dir.join("repaired").exists());
        std::fs::write(held.join("release"), "").unwrap();
        w.gone(&line).await;
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(holder, looks) }).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);
    // Its holder gone, the next tick repairs it.
    let probed = ticks_until(&w, "repairing", |p| has(p, "repairing")).await;
    assert!(has(&probed, "repairing"), "{probed:?}");
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    ticks_until(&w, "docker up", |p| has(p, "up")).await;
    assert!(dir.join("repaired").exists());
    assert!(!finding_keys(&w.doctor().await).iter().any(|k| k.starts_with("resource:docker")));
}
