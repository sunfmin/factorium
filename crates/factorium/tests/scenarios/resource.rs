//! Resources, one queue each (factorium#284): seen 2026-11-24, rollmind
//! ordered its issues with `issue block` for one phone, and 13 of its 18
//! ready issues waited on one 2.5 h soak, though most needed the phone only
//! for their last step. `host` is the heavy queue as it was (its scenarios
//! in `queue.rs` and the rest run unchanged); a named one has slots.

use crate::fixture::WorkerCommands;
use std::path::Path;

use factorium::Exclusive;
use factorium::host::Clock;
use factorium_domain::settings::Resource;
use factum::Uuid;
use serde_json::Value;

use crate::fixture::{CLAUDE, LOOK, POLL, STUCK, World, escaped, escaping, finding_keys, id, until_file, worker};

/// Declares the host's resources `names`, one slot each.
async fn declare(w: &World, names: &[&str]) {
    for name in names {
        let note = Some(format!("{name}, as the owner names it"));
        w.app.resource_declare(name, Some(Resource { slots: 1, note, ..Resource::default() }), false).await.unwrap();
    }
}

/// Asking for `names`, all at once.
fn on(names: &[&str]) -> Exclusive {
    Exclusive { resources: names.iter().map(|n| n.to_string()).collect(), ..Exclusive::default() }
}

/// Doctor's view of resource `name`.
async fn resource(w: &World, name: &str) -> Value {
    let d = w.doctor().await;
    let all = d["resources"].as_array().cloned().unwrap_or_default();
    all.into_iter().find(|r| r["name"] == name).unwrap_or_else(|| panic!("{name} is not shown: {}", d["resources"]))
}

/// The `what` of each of `list`'s holdings.
fn whats(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|h| h["what"].as_str().unwrap().to_string()).collect()
}

/// Until `dir`'s holding command started, moving the clock a poll on each look.
async fn until_started(w: &World, dir: &Path) {
    while !dir.join("started").exists() {
        w.clock.advance(POLL);
        tokio::time::sleep(LOOK).await;
    }
}

/// The finding keyed `key`'s text, as doctor says it.
async fn finding(w: &World, key: &str) -> String {
    let d = w.doctor().await;
    let found = d["findings"].as_array().unwrap().iter().find(|f| f["key"] == key).cloned();
    found.unwrap_or_else(|| panic!("no finding {key}: {}", d["findings"]))["what"].as_str().unwrap().into()
}

#[tokio::test]
async fn two_asking_for_one_slot_run_one_after_the_other_while_a_third_with_none_runs_beside() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    // No room on the host: the third starts because nothing else holds the host.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let dirs = [w.dir.join("first"), w.dir.join("second"), w.dir.join("third")];
    let lines = dirs.clone().map(|d| w.holds(&d));
    let clis: [_; 3] = std::array::from_fn(|_| w.run());
    let first = clis[0].worker_exclusive_as(None, &w.dir, &lines[0], on(&["FMGG"]));
    let rest = async {
        until_file(&dirs[0].join("started")).await;
        let second = clis[1].worker_exclusive_as(None, &w.dir, &lines[1], on(&["FMGG"]));
        let third = async {
            w.until(async || w.queued().await.len() == 2).await;
            clis[2].worker_exclusive(None, &w.dir, &lines[2]).await
        };
        let looks = async {
            until_file(&dirs[2].join("started")).await;
            w.until(async || w.clock.asleep() == 3).await;
            w.clock.advance(POLL);
            w.until(async || w.clock.asleep() == 3).await;
            assert!(!dirs[1].join("started").exists(), "the second waits for FMGG");
            let fmgg = resource(&w, "FMGG").await;
            assert_eq!(fmgg["rule"], serde_json::json!({ "slots": 1 }), "{fmgg}");
            assert_eq!(whats(&fmgg["holders"]), [lines[0].clone()], "{fmgg}");
            assert_eq!(whats(&fmgg["waiting"]), [lines[1].clone()], "{fmgg}");
            assert_eq!(whats(&resource(&w, "host").await["holders"]), [lines[2].clone()]);
            let keys = finding_keys(&w.doctor().await);
            assert!(!keys.iter().any(|k| k.starts_with("queue:")), "waiting for FMGG is no stall: {keys:?}");
            std::fs::write(dirs[0].join("release"), "").unwrap();
            w.gone(&lines[0]).await;
            until_started(&w, &dirs[1]).await;
            for d in [&dirs[1], &dirs[2]] {
                std::fs::write(d.join("release"), "").unwrap();
            }
        };
        tokio::join!(second, third, looks)
    };
    let (first, (second, third, ())) =
        tokio::time::timeout(STUCK, async { tokio::join!(first, rest) }).await.expect("all three run");
    for r in [first, second, third] {
        assert_eq!(r.unwrap()["ok"], true);
    }
}

#[tokio::test]
async fn one_asking_for_two_resources_never_holds_one_while_it_waits_for_the_other() {
    let w = World::new();
    declare(&w, &["FMGG", "MAC"]).await;
    let dirs = [w.dir.join("phone"), w.dir.join("both"), w.dir.join("mac")];
    let lines = dirs.clone().map(|d| w.holds(&d));
    let clis: [_; 3] = std::array::from_fn(|_| w.run());
    let phone = clis[0].worker_exclusive_as(None, &w.dir, &lines[0], on(&["FMGG"]));
    let rest = async {
        until_file(&dirs[0].join("started")).await;
        let both = clis[1].worker_exclusive_as(None, &w.dir, &lines[1], on(&["FMGG", "MAC"]));
        let mac = async {
            w.until(async || w.queued().await.len() == 2).await;
            clis[2].worker_exclusive_as(None, &w.dir, &lines[2], on(&["MAC"])).await
        };
        let looks = async {
            // MAC is free, but the one asking for both waits for FMGG: the later one takes MAC.
            until_file(&dirs[2].join("started")).await;
            assert!(!dirs[1].join("started").exists());
            assert_eq!(whats(&resource(&w, "MAC").await["holders"]), [lines[2].clone()]);
            assert_eq!(whats(&resource(&w, "FMGG").await["waiting"]), [lines[1].clone()]);
            std::fs::write(dirs[0].join("release"), "").unwrap();
            w.gone(&lines[0]).await;
            w.clock.advance(POLL);
            w.until(async || w.clock.asleep() == 2).await;
            assert!(!dirs[1].join("started").exists(), "FMGG free, MAC held: it still holds neither");
            assert!(resource(&w, "FMGG").await["holders"].as_array().unwrap().is_empty());
            std::fs::write(dirs[2].join("release"), "").unwrap();
            w.gone(&lines[2]).await;
            until_started(&w, &dirs[1]).await;
            std::fs::write(dirs[1].join("release"), "").unwrap();
        };
        tokio::join!(both, mac, looks)
    };
    let (phone, (both, mac, ())) =
        tokio::time::timeout(STUCK, async { tokio::join!(phone, rest) }).await.expect("all three run");
    for r in [phone, both, mac] {
        assert_eq!(r.unwrap()["ok"], true);
    }
}

#[tokio::test]
async fn a_declared_long_hold_is_not_cut_short_at_the_hold_bound_and_past_its_until_is_a_finding() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let (me, other) = (Uuid::now_v7(), Uuid::now_v7());
    let held = w.app.worker_hold(me, &["FMGG".into()], 160 * 60_000, None).await.unwrap();
    let entry = held["held"]["entry"].as_str().unwrap().to_string();
    assert_eq!(held["held"]["until"].as_i64().unwrap() - held["held"]["since"].as_i64().unwrap(), 160 * 60_000);
    // The holder's own command runs inside its hold; another's waits for it.
    let cli = w.run();
    let mine = tokio::time::timeout(STUCK, cli.worker_exclusive_as(Some(me), &w.dir, "echo mine", on(&["FMGG"])));
    assert_eq!(mine.await.expect("it runs inside its hold").unwrap()["ok"], true);
    let dir = w.dir.join("other");
    let line = w.holds(&dir);
    let cli = w.run();
    let waits = cli.worker_exclusive_as(Some(other), &w.dir, &line, on(&["FMGG"]));
    let looks = async {
        w.until_queued(&line).await;
        // Past the hold bound, with another waiting for it: it is held on.
        w.advance(31);
        w.tick_alone().await;
        w.poll(1).await;
        w.until(async || w.clock.asleep() == 1).await;
        assert!(!dir.join("started").exists(), "FMGG is held still");
        assert!(!finding_keys(&w.doctor().await).contains(&format!("resource:{entry}")));
        let workers = w.app.workers(false).await.unwrap()["workers"].take();
        assert!(workers.as_array().unwrap().is_empty(), "no live worker in this world: {workers}");
        // Past its until: a finding for the watch, and still held.
        w.advance(130);
        let what = finding(&w, &format!("resource:{entry}")).await;
        assert!(what.contains("past the time it declared, by 1 min") && what.contains("1 waiting"), "{what}");
        w.app.worker_release(me, "FMGG").await.unwrap();
        until_started(&w, &dir).await;
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let (waited, ()) = tokio::time::timeout(STUCK, async { tokio::join!(waits, looks) }).await.expect("it runs");
    assert_eq!(waited.unwrap()["ok"], true);
    let again = w.app.worker_release(me, "FMGG").await.expect_err("released already");
    assert_eq!(again.code, "not_held");
}

#[tokio::test]
async fn a_dead_holders_command_is_ended_and_its_resource_then_given_back() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let (first, second) = (w.dir.join("first"), w.dir.join("second"));
    let lines = [escaping(&w, &first), w.holds(&second)];
    let (a, b) = (w.run(), w.run());
    let mut holds = Box::pin(a.worker_exclusive_as(None, &w.dir, &lines[0], on(&["FMGG"])));
    let pids = tokio::select! { _ = &mut holds => panic!("it holds"), pids = escaped(&first) => pids };
    let noted = w.until(async || w.queued_entry(&lines[0]).await["session"].is_u64());
    tokio::select! { _ = &mut holds => panic!("it holds"), () = noted => {} }
    let waits = b.worker_exclusive_as(None, &w.dir, &lines[1], on(&["FMGG"]));
    let looks = async {
        w.until(async || w.queued().await.len() == 2 && w.clock.asleep() == 1).await;
        let entry = w.queued_entry(&lines[0]).await["id"].as_str().unwrap().to_string();
        // Liveness is current even on the first tick, with no completed process listing.
        *w.host.slow_procs.lock().unwrap() = true;
        // The holder's process reads as dead: doctor says so, and the tick ends what it ran.
        *w.host.gone.lock().unwrap() = true;
        let what = finding(&w, &format!("resource:{entry}")).await;
        assert!(what.contains("its waiter died") && what.contains("the next tick ends what it ran"), "{what}");
        w.tick_alone().await;
        // The second has not asked again since: nothing of the first's is left for it to meet.
        pids.assert_ended();
        *w.host.gone.lock().unwrap() = false;
        let what = finding(&w, &format!("resource:{entry}:FMGG")).await;
        assert!(what.contains("was given back") && what.contains("its waiter died"), "{what}");
        assert!(what.contains("was ended with every process it started"), "{what}");
        until_started(&w, &second).await;
        assert_eq!(whats(&resource(&w, "FMGG").await["holders"]), [lines[1].clone()]);
        std::fs::write(second.join("release"), "").unwrap();
        // An hour on, it is no finding.
        w.advance(61);
        assert!(!finding_keys(&w.doctor().await).contains(&format!("resource:{entry}:FMGG")));
    };
    // Its waiter is killed: it asks no more, and its command runs on.
    drop(holds);
    let (waited, ()) = tokio::time::timeout(STUCK, async { tokio::join!(waits, looks) }).await.expect("it runs");
    assert_eq!(waited.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_hold_whose_worker_ended_is_given_back_and_workers_show_holds() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    declare(&w, &["FMGG", "MAC"]).await;
    let me = id(&worker(&w.app).await);
    w.app.worker_hold(me, &["FMGG".into()], 160 * 60_000, None).await.unwrap();
    w.app.worker_hold(me, &["MAC".into()], 160 * 60_000, None).await.unwrap();
    let shown = worker(&w.app).await;
    assert_eq!(shown["holds"][0]["name"], "FMGG", "{shown}");
    assert_eq!(shown["holds"][0]["holders"][0]["hold"], true, "{shown}");
    w.app.issue_close("web", 1, "left as it is").await.unwrap();
    w.tick_alone().await;
    assert!(resource(&w, "FMGG").await["holders"].as_array().unwrap().is_empty(), "given back");
    assert!(resource(&w, "MAC").await["holders"].as_array().unwrap().is_empty(), "given back");
    // Its worker ended: no one will run them again, so neither is a finding.
    let keys = finding_keys(&w.doctor().await);
    assert!(!keys.iter().any(|k| k.starts_with("resource:")), "{keys:?}");
}

/// `me`'s command on FMGG starts, its waiter dies, and a tick gives FMGG back: the finding's key,
/// which stands. `queued` is polled beside it, once it started: what else waits as it dies.
async fn waiter_dies(w: &World, me: Uuid, queued: impl Future<Output = ()>) -> String {
    let dir = w.dir.join("dies");
    let line = w.holds(&dir);
    let cli = w.run();
    let mut holds = Box::pin(cli.worker_exclusive_as(Some(me), &w.dir, &line, on(&["FMGG"])));
    let up = dir.join("started");
    let ready = async {
        until_file(&up).await;
        queued.await;
    };
    tokio::select! { _ = &mut holds => panic!("it holds"), () = ready => {} }
    drop(holds);
    let entry = w.queued_entry(&line).await["id"].as_str().unwrap().to_string();
    let key = format!("resource:{entry}:FMGG");
    *w.host.gone.lock().unwrap() = true;
    w.tick_alone().await;
    *w.host.gone.lock().unwrap() = false;
    let what = finding(w, &key).await;
    assert!(what.contains("was given back") && what.contains("its waiter died"), "{what}");
    key
}

#[tokio::test]
async fn a_give_back_is_no_finding_once_its_worker_asked_for_the_resource_again() {
    let w = World::new();
    declare(&w, &["FMGG", "MAC"]).await;
    let (me, other) = (Uuid::now_v7(), Uuid::now_v7());
    let key = waiter_dies(&w, me, async {}).await;
    // Another worker's ask for it, or its own for another resource, is not the rerun: still a finding.
    w.app.worker_hold(other, &["FMGG".into()], 60_000, None).await.unwrap();
    w.app.worker_hold(me, &["MAC".into()], 60_000, None).await.unwrap();
    assert!(finding_keys(&w.doctor().await).contains(&key), "its worker did not ask for FMGG again");
    // Its own worker asks for FMGG again, and waits for it: nothing is left to do.
    let cli = w.run();
    let again = cli.worker_exclusive_as(Some(me), &w.dir, "true", on(&["FMGG"]));
    tokio::select! { _ = again => panic!("it waits"), () = w.until_queued("true") => {} }
    assert!(!finding_keys(&w.doctor().await).contains(&key), "its worker asked again");
}

#[tokio::test]
async fn a_give_back_is_no_finding_once_what_its_worker_had_queued_starts() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let me = Uuid::now_v7();
    let dir = w.dir.join("next");
    let line = w.holds(&dir);
    let cli = w.run();
    let next = cli.worker_exclusive_as(Some(me), &w.dir, &line, on(&["FMGG"]));
    let (go, first_runs) = tokio::sync::oneshot::channel();
    let next = async {
        first_runs.await.unwrap();
        next.await
    };
    let looks = async {
        let key = waiter_dies(&w, me, async {
            go.send(()).unwrap();
            w.until_queued(&line).await;
        })
        .await;
        until_started(&w, &dir).await;
        assert!(!finding_keys(&w.doctor().await).contains(&key), "its worker holds FMGG after it");
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(next, looks) }).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_give_back_inside_a_hold_is_no_finding_once_the_hold_is_released() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let me = Uuid::now_v7();
    w.app.worker_hold(me, &["FMGG".into()], 60_000, None).await.unwrap();
    let key = waiter_dies(&w, me, async {}).await;
    w.app.worker_release(me, "FMGG").await.unwrap();
    assert!(!finding_keys(&w.doctor().await).contains(&key), "its worker held FMGG after it");
}

#[tokio::test]
async fn a_hold_answers_itself_and_release_gives_back_only_ones_own() {
    let w = World::new();
    declare(&w, &["FMGG", "MAC"]).await;
    let me = Uuid::now_v7();
    w.app.worker_hold(me, &["MAC".into()], 60_000, None).await.unwrap();
    let held = w.app.worker_hold(me, &["FMGG".into()], 60_000, None).await.unwrap();
    assert_eq!(held["held"]["what"], "hold of FMGG", "the hold it took, not an older one: {held}");
}

#[tokio::test]
async fn releasing_what_another_holds_is_refused_and_leaves_it_held() {
    let w = World::new();
    declare(&w, &["FMGG", "MAC"]).await;
    let (me, other) = (Uuid::now_v7(), Uuid::now_v7());
    w.app.worker_hold(me, &["MAC".into()], 60_000, None).await.unwrap();
    w.app.worker_hold(other, &["FMGG".into()], 60_000, None).await.unwrap();
    let refused = w.app.worker_release(me, "FMGG").await.expect_err("it holds no FMGG");
    assert_eq!(refused.code, "not_held");
    assert_eq!(whats(&resource(&w, "FMGG").await["holders"]), ["hold of FMGG"]);
}

#[tokio::test]
async fn a_hold_at_its_until_is_no_finding_yet() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    use crate::cli::Cli;
    use clap::Parser;

    let me = Uuid::now_v7();
    let line = ["factorium", "worker", "hold", "FMGG", "--for", "60m"];
    let caller = factorium::Caller::Worker(Some(me));
    let held = Box::pin(Cli::try_parse_from(line).unwrap().command.answer(&w.app, &caller)).await.unwrap();
    assert_eq!(held["held"]["worker"], me.to_string(), "the caller's hold: {held}");
    let key = format!("resource:{}", held["held"]["entry"].as_str().unwrap());
    w.advance(60);
    assert!(!finding_keys(&w.doctor().await).contains(&key), "at its until");
    w.clock.advance(1);
    assert!(finding_keys(&w.doctor().await).contains(&key), "past it");
}

#[tokio::test]
async fn a_resource_the_host_does_not_declare_is_refused_and_host_is_not_held() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let refused = w.run().worker_exclusive_as(None, &w.dir, "true", on(&["FMGX"])).await.expect_err("not declared");
    assert_eq!(refused.code, "unknown_resource", "{refused}");
    assert!(
        refused.message.contains("[\"FMGG\"]") && refused.message.contains("--resource FMGX --slots 1"),
        "{refused}"
    );
    let host = w.app.worker_hold(Uuid::now_v7(), &["host".into()], 60_000, None).await.expect_err("host is not held");
    assert_eq!(host.code, "host_hold");
    let declared = w.app.resource_declare("host", Some(Resource { slots: 1, ..Resource::default() }), false).await;
    assert_eq!(declared.expect_err("host is not declared").code, "host_resource");
    assert!(w.queued().await.is_empty(), "nothing was queued");
    let cli = w.run();
    let ran = tokio::time::timeout(STUCK, cli.worker_exclusive_as(None, &w.dir, "echo both", on(&["host", "FMGG"])));
    assert_eq!(ran.await.expect("host and FMGG at once").unwrap()["ok"], true);
}

/// Doctor's waiters of resource `name`, in the order they start.
async fn waiting(w: &World, name: &str) -> Vec<Value> {
    resource(w, name).await["waiting"].as_array().unwrap().clone()
}

/// Until `worker` holds resource `name`, moving the clock a poll on each look.
async fn until_held_by(w: &World, name: &str, worker: Uuid) {
    let me = serde_json::json!(worker);
    while !resource(w, name).await["holders"].as_array().unwrap().iter().any(|h| h["worker"] == me) {
        w.clock.advance(POLL);
        tokio::time::sleep(LOOK).await;
    }
}

// Seen 2026-11-24: rollmind's phone checks of a few minutes each waited
// behind a 2.5 h soak and an overnight run (factorium#286).
#[tokio::test]
async fn a_five_minute_hold_asked_after_a_160_minute_one_takes_the_device_first() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let fmgg = ["FMGG".to_string()];
    let (holder, long, short) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    w.app.worker_hold(holder, &fmgg, 60_000, None).await.unwrap();
    let (a, b) = (w.run(), w.run());
    let long_waits = a.worker_hold(long, &fmgg, 160 * 60_000, None);
    let rest = async {
        w.until(async || w.queued().await.len() == 2).await;
        let short_waits = b.worker_hold(short, &fmgg, 5 * 60_000, None);
        let looks = async {
            w.until(async || w.queued().await.len() == 3 && w.clock.asleep() == 2).await;
            let line = waiting(&w, "FMGG").await;
            let workers: Vec<&Value> = line.iter().map(|h| &h["worker"]).collect();
            assert_eq!(workers, [&serde_json::json!(short), &serde_json::json!(long)], "{line:?}");
            assert_eq!(line[1]["why"], "behind `hold of FMGG`, a 5 min hold", "{line:?}");
            assert_eq!(line[1]["declared"], 160 * 60_000, "{line:?}");
            w.app.worker_release(holder, "FMGG").await.unwrap();
            until_held_by(&w, "FMGG", short).await;
        };
        tokio::join!(short_waits, looks).0
    };
    let (long_held, short_held) = tokio::time::timeout(STUCK, async {
        let rest = async {
            let held = rest.await;
            assert_eq!(waiting(&w, "FMGG").await.len(), 1, "the long one waits on");
            w.app.worker_release(short, "FMGG").await.unwrap();
            until_held_by(&w, "FMGG", long).await;
            held
        };
        tokio::join!(long_waits, rest)
    })
    .await
    .expect("both are held in turn");
    assert_eq!(short_held.unwrap()["held"]["worker"], serde_json::json!(short));
    assert_eq!(long_held.unwrap()["held"]["worker"], serde_json::json!(long));
}

#[tokio::test]
async fn a_hold_with_a_window_waits_for_it_and_starts_inside_it() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    // The scenario's host keeps UTC: a window opening an hour from now, for two.
    let opens_at = (w.clock.now() + 3_600_000 + 59_999) / 60_000 * 60_000;
    let opens = (opens_at / 60_000).rem_euclid(24 * 60) as u32;
    let window = (opens, (opens + 120) % (24 * 60));
    let (cli, fmgg) = (w.run(), ["FMGG".to_string()]);
    let night = cli.worker_hold(Uuid::now_v7(), &fmgg, 600 * 60_000, Some(window));
    let looks = async {
        w.until(async || w.queued().await.len() == 1 && w.clock.asleep() == 1).await;
        let line = waiting(&w, "FMGG").await;
        let from = format!("{:02}:{:02}", opens / 60, opens % 60);
        assert_eq!(line[0]["why"], format!("waits for its window from {from}"), "{line:?}");
        assert!(line[0]["window"].as_str().unwrap().starts_with(&from), "{line:?}");
        w.advance(30);
        w.poll(1).await;
        w.until(async || w.clock.asleep() == 1).await;
        assert!(resource(&w, "FMGG").await["holders"].as_array().unwrap().is_empty(), "outside its window still");
        // A moment before it opens, read in the host's offset: still outside.
        w.clock.advance(opens_at - 1 - POLL - w.clock.now());
        w.poll(1).await;
        w.until(async || w.clock.asleep() == 1).await;
        assert!(resource(&w, "FMGG").await["holders"].as_array().unwrap().is_empty(), "a moment before it opens");
        w.advance(1);
    };
    let (held, ()) = tokio::time::timeout(STUCK, async { tokio::join!(night, looks) }).await.expect("it starts inside");
    assert_eq!(held.unwrap()["held"]["window"].as_str().map(|s| s.len()), Some(11));
}

#[tokio::test]
async fn a_gate_naming_a_resource_the_host_does_not_declare_is_red_with_the_fix() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "factorium.toml", "[gate]\nfast = \"true\"\nresources = [\"MAC\"]\n").await;
    let t = w.tick().await;
    let red = t.landed[0]["red"].as_str().unwrap_or_else(|| panic!("red: {t:?}"));
    assert!(red.contains("[gate] resources: the host declares no resource MAC"), "{red}");
    assert!(red.contains("factorium settings --resource MAC --slots 1"), "{red}");
}

/// `slots = n` across a release (ADR 0011): the worker's own commands inside its hold took no
/// slot of their own, so the hold keeps its slot until the last of them ends.
#[tokio::test]
async fn a_release_while_own_commands_run_inside_the_hold_keeps_its_slot_until_the_last_ends() {
    let w = World::new();
    declare(&w, &["FMGG"]).await;
    let (me, other) = (Uuid::now_v7(), Uuid::now_v7());
    w.app.worker_hold(me, &["FMGG".into()], 60 * 60_000, None).await.unwrap();
    let dirs = [w.dir.join("first"), w.dir.join("second")];
    let lines = dirs.clone().map(|d| w.holds(&d));
    let clis: [_; 2] = std::array::from_fn(|_| w.run());
    let first = clis[0].worker_exclusive_as(Some(me), &w.dir, &lines[0], on(&["FMGG"]));
    let second = clis[1].worker_exclusive_as(Some(me), &w.dir, &lines[1], on(&["FMGG"]));
    let looks = async {
        for d in &dirs {
            until_file(&d.join("started")).await;
        }
        let released = w.app.worker_release(me, "FMGG").await.unwrap();
        assert_eq!(whats(&resource(&w, "FMGG").await["holders"]), ["hold of FMGG"], "one holder");
        let mut waits = released["waits_for"].as_array().map(|c| whats(&Value::Array(c.clone()))).unwrap_or_default();
        waits.sort();
        let mut both = lines.to_vec();
        both.sort();
        assert_eq!(waits, both, "it is releasing, waiting for both: {released}");
        std::fs::write(dirs[0].join("release"), "").unwrap();
        w.gone(&lines[0]).await;
        assert_eq!(whats(&resource(&w, "FMGG").await["holders"]), ["hold of FMGG"], "held for the second");
        std::fs::write(dirs[1].join("release"), "").unwrap();
        w.gone(&lines[1]).await;
        assert!(resource(&w, "FMGG").await["holders"].as_array().unwrap().is_empty(), "the slot is free");
        let held = w.app.worker_hold(other, &["FMGG".into()], 60_000, None).await.unwrap();
        assert_eq!(held["held"]["worker"], other.to_string(), "{held}");
    };
    let (first, second, ()) =
        tokio::time::timeout(STUCK, async { tokio::join!(first, second, looks) }).await.expect("both end");
    for r in [first, second] {
        assert_eq!(r.unwrap()["ok"], true);
    }
}

#[tokio::test]
async fn settings_declares_reads_and_removes_a_named_resource() {
    use crate::cli::Cli;
    use clap::Parser;
    use serde_json::json;

    let w = World::new();
    let settings = |args: &[&str]| {
        let line = ["factorium", "settings", "--resource", "lab"].iter().chain(args);
        Box::pin(Cli::try_parse_from(line).unwrap().command.answer(&w.app, &factorium::Caller::Owner))
    };
    let args = ["--slots", "2", "--note", "shared", "--probe", "check", "--repair", "reset"];
    let declared = settings(&args).await.unwrap();
    assert_eq!(
        declared["resources"]["lab"],
        json!({"slots": 2, "note": "shared", "probe": "check", "repair": "reset"})
    );
    assert_eq!(settings(&[]).await.unwrap(), declared);
    assert_eq!(settings(&["--remove"]).await.unwrap()["resources"], json!({}));
}

/// Seen 2026-12-17, `simhangar` declared at 22:44Z was missing
/// from doctor's `resources` for minutes, until an ask carried the new slots
/// to the queue; doctor takes each declared rule from the settings.
#[tokio::test]
async fn doctor_shows_a_declared_resource_and_its_rule_with_no_ask_since() {
    use serde_json::json;

    let w = World::new();
    let slots = |n| Some(Resource { slots: n, ..Resource::default() });
    let shown = async || -> Vec<Value> { w.doctor().await["resources"].as_array().cloned().unwrap_or_default() };
    w.app.resource_declare("x", slots(2), false).await.unwrap();
    assert_eq!(resource(&w, "x").await["rule"], json!({"slots": 2}));
    w.app.resource_declare("x", slots(1), false).await.unwrap();
    assert_eq!(resource(&w, "x").await["rule"], json!({"slots": 1}));
    w.app.resource_declare("x", None, true).await.unwrap();
    assert!(shown().await.iter().all(|r| r["name"] != "x"), "x is removed");
}
