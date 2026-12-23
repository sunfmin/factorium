//! A resource that dies under its holders: seen 2026-12-04, host Docker's VM
//! died twice while colima said `Running`, and each time a gate's or a worker's red was the
//! first sign. A resource declares a probe and a repair; each tick probes it, one down holds
//! what asks for it, and its repair runs once three probes in a row have failed (one past its
//! limit may be a busy host, seen 2026-12-07) while something waiting asks for it and nothing
//! holds it. Held, doctor leaves it to the watch; with nobody asking, it stays down quietly
//! within `down_bound`, so the owner can turn it off a while. Past the bound it is repaired and
//! named with nobody asking: seen 2026-12-12, Docker down 17 h while idle runs and a worker's
//! own tests, which never ask, ran against it.

use std::future::Future;
use std::path::Path;

use factorium::host::Clock;
use factorium::{App, Exclusive};
use factorium_domain::heavy::Down;
use factorium_domain::settings::Resource;
use factum::Uuid;
use serde_json::{Value, json};

use crate::fixture::{LOOK, POLL, STUCK, World, finding_keys, until_file};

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

/// A tick a minute on, whose probe fails: whether it started the repair.
async fn repairs(w: &World, app: &App) -> bool {
    w.advance(1);
    has(&app.tick().await.unwrap().probed, "repairing")
}

/// Runs `during` while a command asking for docker, down, waits for it. `during` leaves docker
/// up, and the command, which notes `docker/ran`, then starts.
async fn while_asked(w: &World, during: impl Future<Output = ()>) {
    let ran = w.dir.join("docker/ran");
    let line = format!("touch {}", ran.display());
    let how = Exclusive { resources: vec!["docker".into()], ..Exclusive::default() };
    let cli = w.run();
    // On the heap: a scenario that holds docker too, one wait inside the other, overflows a test's stack.
    let asks = Box::pin(cli.worker_exclusive_as(None, &w.dir, &line, how));
    let during = Box::pin(during);
    let looks = async {
        w.until_queued(&line).await;
        during.await;
        // Asleep on the clock, it asks again and starts.
        w.until(async || {
            if w.clock.asleep() > 0 {
                w.clock.advance(POLL);
            }
            !w.queued().await.contains(&line)
        })
        .await;
    };
    let (ended, ()) = tokio::time::timeout(STUCK, async { tokio::join!(asks, looks) }).await.expect("it runs");
    assert_eq!(ended.unwrap()["ok"], true);
    assert!(ran.exists(), "what waited for docker ran once it was up");
}

#[tokio::test]
async fn a_resource_down_with_nobody_asking_stays_down_quietly_until_an_entry_asks_for_it() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    assert!(has(&w.tick_alone().await.probed, "down"));
    for _ in 0..5 {
        assert!(finding(&w, "resource:docker:down").await.is_none(), "nobody asks: nothing to say");
        assert!(!repairs(&w, &w.app).await, "nobody asks: no repair");
    }
    while_asked(&w, async {
        let what = finding(&w, "resource:docker:down").await.expect("asked for, doctor names it");
        assert!(what.contains("its repair starts at the next tick; 1 waiting for it"), "{what}");
        assert!(repairs(&w, &w.app).await, "its probes failed long ago: the next tick repairs it");
        assert!(!dir.join("ran").exists(), "what asked waits for the repair");
        std::fs::write(dir.join("go/release"), "").unwrap();
        tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
        ticks_until(&w, "up").await;
    })
    .await;
    // Turned off by hand and not asked for, it stays off.
    std::fs::remove_file(dir.join("up")).unwrap();
    for _ in 0..4 {
        assert!(!repairs(&w, &w.app).await, "nobody asks again");
    }
    assert!(finding(&w, "resource:docker:down").await.is_none());
}

#[tokio::test]
async fn an_entry_outside_its_window_asks_for_no_repair_until_it_opens() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("go/release"), "").unwrap();
    assert!(has(&w.tick_alone().await.probed, "down"));
    // The scenario's host keeps UTC: a window opening in an hour, for two.
    let opens = (w.clock.now() / 60_000 + 60).rem_euclid(24 * 60) as u32;
    let (cli, docker) = (w.run(), ["docker".to_string()]);
    let night = cli.worker_hold(Uuid::now_v7(), &docker, 60_000, Some((opens, (opens + 120) % (24 * 60))));
    let looks = async {
        w.until(async || w.queued().await.len() == 1).await;
        for _ in 0..4 {
            assert!(!repairs(&w, &w.app).await, "its window is closed: no repair");
            assert!(finding(&w, "resource:docker:down").await.is_none());
        }
        w.advance(60);
        assert!(has(&w.tick_alone().await.probed, "repairing"), "its window is open: the next tick repairs it");
        tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
        ticks_until(&w, "up").await;
        w.advance(1);
    };
    let (held, ()) = tokio::time::timeout(STUCK, async { tokio::join!(night, looks) }).await.expect("it holds docker");
    held.unwrap();
}

#[tokio::test]
async fn a_probe_that_fails_twice_and_then_passes_runs_no_repair_and_what_waits_for_it_starts() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("go/release"), "").unwrap();
    let probed = w.tick_alone().await.probed;
    assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
    while_asked(&w, async {
        assert!(!repairs(&w, &w.app).await, "two failed probes repair nothing");
        let what = finding(&w, "resource:docker:down").await.expect("still down");
        assert!(what.contains("2 so far") && what.contains("1 waiting for it"), "{what}");
        assert!(!dir.join("ran").exists(), "it waits while docker is down");
        // Slow, not dead: the third probe passes.
        std::fs::write(dir.join("up"), "").unwrap();
        let probed = ticks_until(&w, "up").await;
        assert!(!has(&probed, "repairing"), "{probed:?}");
    })
    .await;
    assert!(!dir.join("repaired").exists(), "no repair");
    // Down again, the count starts again.
    std::fs::remove_file(dir.join("up")).unwrap();
    assert!(!repairs(&w, &w.app).await);
    while_asked(&w, async {
        let what = finding(&w, "resource:docker:down").await.expect("down again");
        assert!(what.contains("1 so far"), "{what}");
        std::fs::write(dir.join("up"), "").unwrap();
        ticks_until(&w, "up").await;
    })
    .await;
}

#[tokio::test]
async fn three_failed_probes_in_a_row_run_the_repair_once() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    assert!(has(&w.tick_alone().await.probed, "down"));
    while_asked(&w, async {
        assert!(!repairs(&w, &w.app).await, "two failed probes repair nothing");
        assert!(repairs(&w, &w.app).await, "the third does");
        let what = finding(&w, "resource:docker:down").await.expect("down");
        assert!(what.contains("its repair runs"), "{what}");
        let what = w.holds_a_swap().await;
        assert!(what.contains("the repair of docker"), "{what}");
        std::fs::write(dir.join("go/release"), "").unwrap();
        tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
        let probed = ticks_until(&w, "up").await;
        assert!(!has(&probed, "repairing"), "once: {probed:?}");
        assert!(probed.iter().any(|p| p["repaired"] == "docker" && p["ok"] == true), "{probed:?}");
    })
    .await;
}

#[tokio::test]
async fn the_count_of_failed_probes_survives_a_restart_of_the_daemon() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    std::fs::write(dir.join("go/release"), "").unwrap();
    assert!(has(&w.tick_alone().await.probed, "down"));
    assert!(!repairs(&w, &w.app).await, "two failed probes repair nothing");
    // The daemon starts again: its third failed probe starts the repair.
    let restarted = w.run();
    restarted.daemon_start().await.unwrap();
    while_asked(&w, async {
        assert!(repairs(&w, &restarted).await, "the third failed probe, across the restart");
        tokio::time::timeout(STUCK, restarted.held_ended()).await.expect("the repair ends");
        assert!(dir.join("repaired").exists());
        w.advance(1);
        let probed = restarted.tick().await.unwrap().probed;
        assert!(has(&probed, "up"), "{probed:?}");
    })
    .await;
}

/// A resource recorded down before its failed probes were counted had failed one: two more make
/// its repair due.
#[test]
fn a_resource_down_from_before_the_count_was_kept_has_failed_one_probe() {
    let mut down: Down = serde_json::from_value(json!({ "since": 0, "why": "dead" })).unwrap();
    down.failed_again("dead".into());
    assert!(!down.repair_due(), "two failed probes");
    down.failed_again("dead".into());
    assert!(down.repair_due(), "three failed probes");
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
    // Only the gate's asking repairs it here, however long the worker takes to start.
    w.app.settings_set(Some("down_bound"), Some(1_000_000)).await.unwrap();
    let toml = format!("[gate]\nfast = \"{gate}\"\nresources = [\"docker\"]\n");
    w.land_by_hand("web", "factorium.toml", &toml);
    w.app.issue_add("web", "t1", "body", false, &[]).await.unwrap();
    // Docker is down before any gate asks for it, and nothing repairs it.
    let probed = w.tick_alone().await.probed;
    assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
    for _ in 0..2 {
        assert!(!repairs(&w, &w.app).await, "no gate asks yet");
    }
    let wk = w.worker_on("web", 1).await;
    w.done(&wk, "f1", "x").await;
    // Its landing's gate asks, which starts the repair, and waits for docker.
    ticks_until(&w, "repairing").await;
    let heavy = w.doctor().await["heavy"].as_array().cloned().unwrap();
    assert!(heavy.iter().any(|e| e["waits_for"] == "docker"), "{heavy:?}");
    let what = finding(&w, "resource:docker:down").await.expect("doctor names it");
    assert!(what.contains("Cannot connect to the Docker daemon") && what.contains("its repair runs"), "{what}");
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
    let holder = Box::pin(cli.worker_exclusive_as(None, &w.dir, &line, how));
    let looks = async {
        until_file(&held.join("started")).await;
        std::fs::remove_file(dir.join("up")).unwrap();
        let probed = w.tick_alone().await.probed;
        assert!(has(&probed, "down") && !has(&probed, "repairing"), "{probed:?}");
        let what = finding(&w, "resource:docker:down").await.expect("its holder may be using it: the watch's");
        assert!(what.contains("0 waiting for it"), "{what}");
        while_asked(&w, async {
            for _ in 0..2 {
                assert!(!repairs(&w, &w.app).await, "held: no repair after three failures");
            }
            let what = finding(&w, "resource:docker:down").await.expect("doctor names it for the watch");
            assert!(what.contains("its repair waits, as `") && what.contains("holds it"), "{what}");
            assert!(!dir.join("repaired").exists());
            std::fs::write(held.join("release"), "").unwrap();
            w.gone(&line).await;
            // Its holder gone, the next tick repairs it for what waits.
            assert!(repairs(&w, &w.app).await);
            tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
            ticks_until(&w, "up").await;
        })
        .await;
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(holder, looks) }).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);
    assert!(dir.join("repaired").exists());
    assert!(!finding_keys(&w.doctor().await).iter().any(|k| k.starts_with("resource:docker")));
}

#[tokio::test]
async fn a_resource_its_repair_leaves_down_or_that_declares_none_is_named_so_and_repaired_at_most_once() {
    let w = World::new();
    let dir = w.dir.join("docker");
    std::fs::create_dir_all(&dir).unwrap();
    let (up, repairs) = (dir.join("up"), dir.join("repairs"));
    let noted = format!("echo ran >> {}", repairs.display());
    for (repair, says) in [
        (
            Some(format!("{noted}; echo 'colima: no such VM'; exit 1")),
            "its repair ran 2 min ago and failed, exit 1: colima: no such VM, and it is still down",
        ),
        (Some(noted.clone()), "its repair ran 2 min ago and exited 0, and it is still down"),
        (None, "it declares no repair"),
    ] {
        let repaired = usize::from(repair.is_some());
        let _ = std::fs::remove_file(&repairs);
        let docker =
            Resource { slots: 4, probe: Some(format!("test -e {}", up.display())), repair, ..Resource::default() };
        w.app.resource_declare("docker", Some(docker), false).await.unwrap();
        assert!(has(&w.tick_alone().await.probed, "down"));
        while_asked(&w, async {
            // The third failed probe starts the repair, if it declares one; two ticks more start none.
            for _ in 0..4 {
                w.advance(1);
                w.tick().await;
            }
            let what = finding(&w, "resource:docker:down").await.expect("the watch's");
            assert!(what.contains(says), "{says}: {what}");
            let ran = std::fs::read_to_string(&repairs).unwrap_or_default().lines().count();
            assert_eq!(ran, repaired, "{says}");
            std::fs::write(&up, "").unwrap();
            ticks_until(&w, "up").await;
        })
        .await;
        std::fs::remove_file(&up).unwrap();
        std::fs::remove_file(dir.join("ran")).unwrap();
    }
}

/// Ticks a minute apart, `n` of them, none starting a repair nor making doctor name docker.
async fn quiet_ticks(w: &World, n: usize, why: &str) {
    for _ in 0..n {
        assert!(!repairs(w, &w.app).await, "{why}: no repair");
        assert!(finding(w, "resource:docker:down").await.is_none(), "{why}: no finding");
    }
}

#[tokio::test]
async fn a_resource_down_past_the_down_bound_with_nobody_asking_is_named_and_repaired_once() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    w.app.settings_set(Some("down_bound"), Some(600)).await.unwrap();
    assert!(has(&w.tick_alone().await.probed, "down"));
    quiet_ticks(&w, 9, "nobody asks, within the bound").await;
    // Ten minutes down: doctor names it before the tick that repairs it.
    w.advance(1);
    let what = finding(&w, "resource:docker:down").await.expect("down past the bound: the watch's");
    assert!(what.contains("Cannot connect to the Docker daemon"), "{what}");
    assert!(what.contains("its repair starts at the next tick; 0 waiting for it"), "{what}");
    assert!(has(&w.tick_alone().await.probed, "repairing"), "past the bound, nobody asking: repaired");
    let what = finding(&w, "resource:docker:down").await.expect("still down while its repair runs");
    assert!(what.contains("its repair runs"), "{what}");
    std::fs::write(dir.join("go/release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    let probed = ticks_until(&w, "up").await;
    assert!(probed.iter().filter(|p| p["repairing"] == "docker").count() == 0, "once: {probed:?}");
    assert!(finding(&w, "resource:docker:down").await.is_none());
}

#[tokio::test]
async fn a_repair_past_the_down_bound_that_leaves_it_down_runs_once_in_the_episode() {
    let w = World::new();
    let dir = w.dir.join("docker");
    std::fs::create_dir_all(&dir).unwrap();
    let repairs_log = dir.join("repairs");
    let repair = format!("echo ran >> {}; echo 'colima: no such VM'; exit 1", repairs_log.display());
    let probe = format!("test -e {}/up", dir.display());
    let docker = Resource { slots: 4, probe: Some(probe), repair: Some(repair), ..Resource::default() };
    w.app.resource_declare("docker", Some(docker), false).await.unwrap();
    w.app.settings_set(Some("down_bound"), Some(600)).await.unwrap();
    assert!(has(&w.tick_alone().await.probed, "down"));
    quiet_ticks(&w, 9, "within the bound").await;
    assert!(repairs(&w, &w.app).await, "past the bound: repaired");
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
    for _ in 0..5 {
        assert!(!repairs(&w, &w.app).await, "one repair in an episode");
    }
    let ran = std::fs::read_to_string(&repairs_log).unwrap().lines().count();
    assert_eq!(ran, 1);
    let what = finding(&w, "resource:docker:down").await.expect("repaired and still down: the watch's");
    assert!(what.contains("and failed, exit 1: colima: no such VM, and it is still down"), "{what}");
}

#[tokio::test]
async fn a_resource_down_past_the_down_bound_under_a_holder_is_not_repaired_until_it_ends() {
    let w = World::new();
    let dir = w.dir.join("docker");
    declare(&w, &dir).await;
    w.app.settings_set(Some("down_bound"), Some(600)).await.unwrap();
    std::fs::write(dir.join("up"), "").unwrap();
    std::fs::write(dir.join("go/release"), "").unwrap();
    let held = w.dir.join("held");
    let line = w.holds(&held);
    let how = Exclusive { resources: vec!["docker".into()], ..Exclusive::default() };
    let cli = w.run();
    let holder = Box::pin(cli.worker_exclusive_as(None, &w.dir, &line, how));
    let looks = async {
        until_file(&held.join("started")).await;
        std::fs::remove_file(dir.join("up")).unwrap();
        assert!(has(&w.tick_alone().await.probed, "down"));
        for _ in 0..15 {
            assert!(!repairs(&w, &w.app).await, "held: no repair, past the bound too");
        }
        let what = finding(&w, "resource:docker:down").await.expect("held: the watch's");
        assert!(what.contains("its repair waits, as `") && what.contains("0 waiting for it"), "{what}");
        std::fs::write(held.join("release"), "").unwrap();
        w.gone(&line).await;
        assert!(repairs(&w, &w.app).await, "its holder gone, past the bound: repaired with nobody asking");
        tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("the repair ends");
        ticks_until(&w, "up").await;
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(holder, looks) }).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);
    assert!(dir.join("repaired").exists());
}
