//! One path through the heavy-command queue: every heavy command, gate runs
//! and cuts included, is held to the hold bound, and the daemon's tick asks
//! the queue once and goes on rather than waiting on it.

use crate::fixture::WorkerCommands;
use std::path::Path;

use factorium::host::Reading;
use serde_json::json;

use crate::fixture::{CLAUDE, OPENS_ONCE, POLL, STUCK, World, bounded, finding_keys, id, until_file, worker};

#[tokio::test]
async fn a_gate_run_holding_others_up_past_the_hold_bound_is_ended() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let started = w.dir.join("gate-started");
    let toml = format!("[gate]\nfast = \"if [ ! -e {s} ]; then touch {s} && sleep 30; fi\"\n", s = started.display());
    w.done(&worker(&w.app).await, "factorium.toml", &toml).await;
    // No room for a second heavy command beside the gate.
    w.host.reading.lock().unwrap().cpu_busy = 99;

    let cli = w.run();
    let waiter = cli.worker_exclusive(None, &w.dir, "echo after");
    let others = async {
        until_file(&started).await;
        let mut waiter = std::pin::pin!(waiter);
        let queued = w.until_queued("echo after");
        tokio::select! { _ = &mut waiter => panic!("it ran past the gate"), _ = queued => {} }
        w.advance(31);
        // The gate ended, the waiter asks again.
        let again = async {
            w.gone("fast gate of web").await;
            w.poll(1).await;
        };
        tokio::join!(waiter, again).0
    };
    // The gate runs beside the ticks: ended by the hold bound, it leaves no red verdict on its
    // tree, the waiter runs, and the next tick asks for the gate again and lands it.
    let ticks = async {
        let mut t = w.tick_alone().await;
        while t.landed.is_empty() {
            tokio::time::sleep(crate::fixture::LOOK).await;
            t = w.tick_alone().await;
        }
        t
    };
    let (t, after) =
        tokio::time::timeout(STUCK, async { tokio::join!(ticks, others) }).await.expect("the gate is ended");
    assert_eq!(after.unwrap()["ok"], true, "the waiting command runs once the gate is ended");
    assert_eq!(t.landed[0]["landed"], "web#1", "retried and landed after hold_bound end: {:?}", t.landed);
    assert_eq!(w.recorded("LayerRed"), 0, "hold_bound end is not red of the branch");
    assert_eq!(w.recorded("LayerEnded"), 1, "hold_bound end is recorded as ended");
    assert_eq!(w.recorded("GateRan"), 1, "only the completed run records a gate verdict");
}

#[tokio::test]
async fn a_cut_waits_its_turn_without_holding_the_tick_and_is_made_next_tick() {
    let w = World::new();
    // #2 keeps working all along: the checkout is never idle.
    w.two_at_work().await;
    let one = w.worker_on("web", 1).await;
    w.done(&one, "a", "x").await;
    assert_eq!(w.tick().await.landed.len(), 1);
    assert!(w.app.promote("web").await.unwrap()["promoted"] == "web");

    let t = w
        .while_busy(async {
            w.advance(24 * 60 + 1);
            w.tick().await
        })
        .await;
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "the cut waits its turn: {:?}", t.lines);
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("the cut is made next tick");
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
}

#[tokio::test]
async fn a_queued_gate_no_longer_due_leaves_the_queue() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "a", "x").await;
    w.while_busy(async {
        assert_eq!(w.tick().await.landed, Vec::<serde_json::Value>::new(), "the landing's gate waits its turn");
        assert_eq!(w.queued().await.len(), 2, "the busy command and the landing's gate");
        // Held, the landing is no longer asked for: its place goes.
        w.app.hold("web", Some("by hand"), false, None).await.unwrap();
        w.tick().await;
        assert_eq!(w.queued().await.len(), 1, "only the busy command");
    })
    .await;
    assert_eq!(w.queued().await, Vec::<String>::new());
    let next = tokio::time::timeout(STUCK, w.run().worker_exclusive(None, &w.dir, "echo next")).await;
    assert_eq!(next.expect("nothing stale waits ahead of it").unwrap()["ok"], json!(true));
}

/// Seen 2026-11-19 (factorium#112): the daemon queued a slow gate, then
/// execed the binary its own cut installed, as the same pid. The new process
/// never asked for the gate again nor ended it, so it held the queue's head.
/// The swap forgets the work dir a waiting promotion's gate waits in, and the next binary makes it
/// anew beside its ticks: the gate keeps its place in the queue until it is asked for again there.
#[tokio::test]
async fn a_promotion_s_waiting_gate_keeps_its_place_while_a_swapped_daemon_makes_its_work_dir_anew() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.push_by_hand("web", "proving", "next", "x");
    w.while_busy(async {
        w.tick().await;
        let queued = w.queued_entry("slow gate of web").await;
        assert!(queued["started_at"].is_null(), "{queued}");
        let swapped = w.run();
        swapped.daemon_start().await.unwrap();
        for _ in 0..4 {
            w.advance(1);
            swapped.tick().await.unwrap();
            let now = w.queued_entry("slow gate of web").await;
            assert_eq!((&now["id"], &now["queued_at"]), (&queued["id"], &queued["queued_at"]), "{now}");
            bounded("what runs beside the tick", swapped.beside_ended()).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_daemon_swapped_in_place_ends_its_queued_job_no_longer_due() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "a", "x").await;
    w.while_busy(async {
        assert_eq!(w.tick().await.landed, Vec::<serde_json::Value>::new(), "the landing's gate waits its turn");
        assert_eq!(w.queued().await.len(), 2, "the busy command and the landing's gate");
        // The swap: a new process, the same pid, none of the old one's memory.
        let swapped = w.run();
        swapped.daemon_start().await.unwrap();
        w.app.hold("web", Some("by hand"), false, None).await.unwrap();
        // Its first tick starts web's fetch, and judges web not: the gate keeps its place.
        swapped.tick().await.unwrap();
        assert_eq!(w.queued().await.len(), 2, "web is not judged while it fetches");
        // The next judges web, held, and asks for no gate.
        bounded("web's fetch", swapped.fetch_of_before_tick(|_| true)).await.unwrap();
        swapped.tick().await.unwrap();
        assert_eq!(w.queued().await.len(), 1, "only the busy command");
    })
    .await;
    assert_eq!(w.queued().await, Vec::<String>::new());
    let next = tokio::time::timeout(STUCK, w.run().worker_exclusive(None, &w.dir, "echo next")).await;
    assert_eq!(next.expect("nothing stale waits ahead of it").unwrap()["ok"], json!(true));
}

#[tokio::test]
async fn a_landing_waiting_out_a_long_heavy_command_keeps_one_entry_and_starts_next_tick() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "a", "x").await;
    // Stacked on the first tick, its merge made then: later ticks ask again for its gate.
    let stacked = w.app_now() / 1000;
    w.while_busy(async {
        for _ in 0..3 {
            assert_eq!(w.tick().await.landed, Vec::<serde_json::Value>::new(), "the landing waits its turn");
            let gates = w.queued().await.into_iter().filter(|h| h == "fast gate of web").count();
            assert_eq!(gates, 1, "one entry for the landing, however many ticks ask");
            w.clock.advance(1000);
        }
    })
    .await;
    let landed = w.tick().await.landed[0].clone();
    assert_eq!(landed["landed"], "web#1", "its gate starts on the next tick");
    assert_eq!(w.queued().await, Vec::<String>::new());
    // The merge is dated by the app's clock, not by git's.
    let remote = w.dir.join("remotes/web.git");
    let dates = w.git(&remote, &["show", "-s", "--format=%at %ct", landed["commit"].as_str().unwrap()]).unwrap();
    assert_eq!(dates, format!("{stacked} {stacked}"));
}

#[tokio::test]
async fn a_landing_whose_gate_runs_long_is_no_stall() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let gate = w.dir.join("gate");
    let toml = format!("[gate]\nfast = \"{}\"\n", w.holds(&gate));
    let (started, release) = (gate.join("started"), gate.join("release"));
    w.done(&worker(&w.app).await, "factorium.toml", &toml).await;
    let me = id(&worker(&w.app).await);
    let looks = async {
        until_file(&started).await;
        w.advance(11);
        let d = w.run().doctor().await.unwrap();
        std::fs::write(&release, "").unwrap();
        d
    };
    let (t, d) = tokio::time::timeout(STUCK, async { tokio::join!(w.tick(), looks) }).await.expect("the gate ends");
    let keys = finding_keys(&d);
    assert!(!keys.contains(&format!("landing:{me}")), "its gate runs: {keys:?}");
    assert_eq!(t.landed[0]["landed"], "web#1");
}

#[tokio::test]
async fn promote_by_hand_waits_out_a_busy_queue_and_then_promotes() {
    let w = World::new();
    // #2 keeps working all along: the checkout is never idle, so no tick promotes.
    w.two_at_work().await;
    let one = w.worker_on("web", 1).await;
    w.done(&one, "a", "x").await;
    let t = w.tick().await;
    assert_eq!(t.landed.len(), 1);
    assert_eq!(t.lines, Vec::<serde_json::Value>::new(), "landed, not promoted");

    let dir = w.dir.join("busy");
    let line = w.holds(&dir);
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let cli = w.run();
    let busy = cli.worker_exclusive(None, &dir, &line);
    let promoting = async {
        until_file(&dir.join("started")).await;
        let mut promote = std::pin::pin!(w.app.promote("web"));
        let queued = w.until_queued("slow gate of web");
        tokio::select! {
            p = &mut promote => panic!("promote answered while the queue was busy: {}", p.unwrap()),
            _ = queued => {}
        }
        w.host.reading.lock().unwrap().cpu_busy = 10;
        std::fs::write(dir.join("release"), "").unwrap();
        w.gone(&line).await;
        w.poll(1).await;
        promote.await
    };
    let (held, promoted) =
        tokio::time::timeout(STUCK, async { tokio::join!(busy, promoting) }).await.expect("promote gets its turn");
    assert_eq!(held.unwrap()["ok"], true);
    assert_eq!(promoted.unwrap()["promoted"], "web");
    assert_eq!(w.app.promote("web").await.unwrap()["why"], "nothing to promote");
}

/// `web` busy with #2 at work, and #1 landed: answers the landed commit.
async fn busy_with_one_landed(w: &World) -> String {
    w.two_at_work().await;
    w.lands("web", 1, "a").await.commit
}

#[tokio::test]
async fn a_busy_checkout_queues_its_slow_gate_a_hold_bound_early_and_promotes_within_the_bound() {
    let w = World::new();
    let landed = busy_with_one_landed(&w).await;
    // Promotion bound 60 min, hold bound 30 min: due however busy at 30 min.
    w.advance(29);
    assert!(w.tick().await.lines.is_empty(), "busy, within the bound less the lead");
    let t = w
        .while_busy(async {
            w.advance(2);
            let t = w.tick().await;
            assert!(w.queued().await.contains(&"slow gate of web".to_string()), "queued a hold bound early");
            // The heavy command runs on, within its hold bound, to just short of the promotion bound.
            w.advance(27);
            let keys = w.finding_keys().await;
            assert!(!keys.iter().any(|k| k.starts_with("unpromoted:") || k.starts_with("queue:")), "{keys:?}");
            t
        })
        .await;
    assert!(!t.lines.iter().any(|l| l["promoted"] == "web"), "the slow gate waited its turn: {:?}", t.lines);
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "promoted within the bound: {:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), landed);
    assert_eq!(w.finding_keys().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_busy_checkout_queues_its_cut_a_hold_bound_early_and_cuts_within_the_bound() {
    let w = World::new();
    busy_with_one_landed(&w).await;
    assert!(w.app.promote("web").await.unwrap()["promoted"] == "web");
    // Cut bound 24 h, hold bound 30 min: due however busy at 23 h 30 min.
    w.advance(24 * 60 - 31);
    assert!(!w.tick().await.lines.iter().any(|l| l["cut"] == "web"), "busy, within the bound less the lead");
    let t = w
        .while_busy(async {
            // Due at the minute the bound less the lead is reached, not after.
            w.advance(1);
            let t = w.tick().await;
            assert_eq!(w.queued().await.len(), 2, "the busy command and the cut, queued a hold bound early");
            w.advance(28);
            let keys = w.finding_keys().await;
            assert!(!keys.iter().any(|k| k.starts_with("uncut:") || k.starts_with("queue:")), "{keys:?}");
            t
        })
        .await;
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "the cut waited its turn: {:?}", t.lines);
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("cut within the bound");
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
    assert_eq!(w.finding_keys().await, Vec::<String>::new());
}

/// A factorium.toml whose slow gate holds in `dir` and counts its runs
/// there, in `dir/runs`.
fn holding_slow_gate(w: &World, dir: &Path) -> String {
    let line = format!("echo run >> {}/runs; {}", dir.display(), w.holds(dir));
    format!("[gate]\nfast = \"true\"\nslow = \"{line}\"\n")
}

/// How many times the slow gate holding in `dir` started.
fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs")).map_or(0, |s| s.lines().count())
}

#[tokio::test]
async fn promote_by_hand_while_the_daemons_promotion_runs_is_refused_and_leaves_it_be() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    let gate = w.dir.join("slow");
    w.done(&worker(&w.app).await, "factorium.toml", &holding_slow_gate(&w, &gate)).await;
    let by_hand = async {
        until_file(&gate.join("started")).await;
        let refused = w.run().promote("web").await.unwrap();
        std::fs::write(gate.join("release"), "").unwrap();
        refused
    };
    let (t, refused) = tokio::time::timeout(STUCK, async { tokio::join!(w.tick(), by_hand) }).await.expect("ends");
    assert_eq!(refused["promoted"], json!(null), "{refused}");
    let why = refused["why"].as_str().unwrap();
    assert!(why.contains("a promotion of web runs: the daemon's promotion of "), "{why}");
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "the running one goes on: {:?}", t.lines);
    assert_eq!(runs(&gate), 1, "one slow gate ran");
}

#[tokio::test]
async fn a_promotion_whose_lock_is_held_and_says_nothing_yet_is_refused_as_another() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    // Locked by one that has not yet written what it is.
    let lock = w.data().promotion_lock("web");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = std::fs::File::create(&lock).unwrap();
    held.try_lock().unwrap();
    w.done(&worker(&w.app).await, "a.txt", "a\n").await;
    // Landed; the daemon's promotion is refused as well.
    let t = w.tick().await;
    assert!(!t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let refused = w.run().promote("web").await.unwrap();
    assert_eq!(refused, json!({ "promoted": null, "why": "a promotion of web runs: another promotion" }));
}

#[tokio::test]
async fn the_daemon_starts_no_promotion_while_promote_by_hand_runs() {
    let w = World::new();
    // #2 keeps working all along: the daemon promotes only once the bound passed.
    w.two_at_work().await;
    let one = w.worker_on("web", 1).await;
    let gate = w.dir.join("slow");
    w.done(&one, "factorium.toml", &holding_slow_gate(&w, &gate)).await;
    assert_eq!(w.tick().await.landed.len(), 1);
    let cli = w.run();
    let by_hand = cli.promote("web");
    let ticks = async {
        until_file(&gate.join("started")).await;
        // Past the promotion bound: the daemon's promotion is due.
        w.advance(31);
        let t = w.tick().await;
        std::fs::write(gate.join("release"), "").unwrap();
        t
    };
    let (promoted, t) = tokio::time::timeout(STUCK, async { tokio::join!(by_hand, ticks) }).await.expect("ends");
    assert!(!t.lines.iter().any(|l| l["promoted"] == "web" || l["promotion"] == "web"), "{:?}", t.lines);
    assert_eq!(promoted.unwrap()["promoted"], "web");
    assert_eq!(runs(&gate), 1, "one slow gate ran");
    assert!(!w.tick().await.lines.iter().any(|l| l["promoted"] == "web"), "nothing left to promote");
}

/// Three `worker exclusive` asked in the same second beside a running entry,
/// all on readings that cannot yet show each other's load (factorium#102):
/// they start in one pass while their costs fit, 4 cores each with no run to
/// learn from, and the next once a reading shows those before it.
#[tokio::test]
async fn beside_what_runs_asks_in_one_second_start_while_their_costs_fit() {
    let w = World::new();
    w.running_on().await;
    // 18 cores 45% busy leave 8.1 under the bound: two of them, not three.
    let r = *w.host.reading.lock().unwrap();
    *w.host.reading.lock().unwrap() = Reading { cpu_busy: 45, cpu_over_ms: 5_000, cores: 18, load: 300, ..r };
    w.clock.advance(5_001);
    let dirs: Vec<_> = (0..3).map(|k| w.dir.join(format!("ask{k}"))).collect();
    let lines: Vec<_> = dirs.iter().map(|d| w.holds(d)).collect();
    let clis: Vec<_> = (0..3).map(|_| w.run()).collect();
    let ask = |k: usize| clis[k].worker_exclusive(None, &w.dir, &lines[k]);
    let asks = async { tokio::join!(ask(0), ask(1), ask(2)) };
    let looks = async {
        // Each look waits until the three asked at the time they woke at
        // (each asleep again, waiting or running), and answers how many of
        // them started.
        let after = async || {
            w.until(async || w.clock.asleep() == 3).await;
            w.heavy().await.iter().filter(|e| !e["started_at"].is_null()).count() - 1
        };
        // One that asked before its turn asks again a poll later, the reading's window still reaching back.
        after().await;
        for _ in 0..3 {
            w.clock.advance(POLL);
            after().await;
        }
        assert_eq!(after().await, 2, "the third's cost is past what the two leave");
        // The reading does not show them, in a test: their room is free again.
        w.clock.advance(5_001);
        assert_eq!(after().await, 3, "a reading taken after their start counts them no more");
        for d in &dirs {
            std::fs::write(d.join("release"), "").unwrap();
        }
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(asks, looks) }).await.expect("all three run");
    for r in [ran.0, ran.1, ran.2] {
        assert_eq!(r.unwrap()["ok"], true);
    }
}

/// A command learns its cost in its own checkout. Five short runs of a different
/// command let that one alone pass a full line.
#[tokio::test]
async fn commands_learn_cost_and_short_runs_by_checkout_and_command() {
    let w = World::new();
    let wk = id(&w.working(CLAUDE, "a").await);
    let held = w.dir.join("held");
    let spins = format!(
        "perl -e 'while (times() < 0.3) {{}}'; test ! -e {0}/on || {{ {1}; }}",
        w.dir.display(),
        w.holds(&held)
    );
    let run = async |worker| w.run().worker_exclusive(worker, &w.dir, &spins).await.unwrap();
    assert_eq!(run(Some(wk)).await["ok"], true, "the run that teaches the cost");
    std::fs::write(w.dir.join("on"), "").unwrap();
    for (worker, learned) in [(Some(wk), true), (None, false)] {
        let body = async {
            until_file(&held.join("started")).await;
            let entry = w.queued_entry(&spins).await;
            std::fs::write(held.join("release"), "").unwrap();
            entry
        };
        let (_, entry) = tokio::time::timeout(STUCK, async { tokio::join!(run(worker), body) }).await.expect("it runs");
        let cost = entry["cost"].as_u64();
        assert_eq!(cost.is_some_and(|c| (5..=110).contains(&c)), learned, "cost for {worker:?}: {entry}");
        for f in ["started", "release"] {
            std::fs::remove_file(held.join(f)).unwrap();
        }
    }

    let run = async |line: &'static str| w.run().worker_exclusive(Some(wk), &w.dir, line).await.unwrap();
    for n in 1..=5 {
        assert_eq!(run("echo short").await["ok"], true, "short run {n}");
    }
    // The line is full: something runs, and the CPU leaves no room.
    w.running_on().await;
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let ran = tokio::time::timeout(STUCK, run("echo short")).await.expect("it starts at once");
    assert_eq!(ran["ok"], true, "the sixth short run");

    let mut other = std::pin::pin!(run("echo other"));
    tokio::select! {
        _ = &mut other => panic!("one with no runs to learn from waits its turn"),
        () = w.until_queued("echo other") => {}
    }
    let other = w.queued_entry("echo other").await;
    assert!(other["started_at"].is_null(), "the unlearned command: {other}");

    let shown = w.app.issue_show_steps("web", 1).await.unwrap();
    let heavy = &shown["spent"]["attempts"][0]["steps"]["heavy"];
    let runs: Vec<_> = heavy.as_array().unwrap().iter().filter(|r| r["what"] == "echo short").collect();
    assert_eq!(runs.len(), 6, "all short runs: {heavy}");
    let passed: Vec<_> = runs.iter().filter(|r| r["bypassed"] == true).collect();
    let [last] = passed.as_slice() else { panic!("the sixth alone passed the line: {heavy}") };
    assert_eq!(last["queued_ms"], 0, "the pass waited: {last}");
}

#[tokio::test]
async fn with_nothing_running_the_oldest_starts_at_once_however_recent_the_last_start() {
    let w = World::new();
    // No room: nothing running is reason enough.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    for line in ["echo one", "echo two"] {
        let ran = tokio::time::timeout(STUCK, w.run().worker_exclusive(None, &w.dir, line)).await;
        assert_eq!(ran.expect("starts at once").unwrap()["ok"], true, "{line}");
    }
}

/// Seen 2026-11-18 (factorium#106): two `worker exclusive` of binaries older
/// than the one installed started 3 ms apart beside a running entry, under
/// the rules they were built with, which lacked #102's one start per reading.
/// Refused, a waiter execs the binary Homebrew links now in its place. The
/// rules are the daemon's: a newer waiter that asks sets none (factorium#241).
#[tokio::test]
async fn a_waiter_under_rules_a_newer_binary_replaced_does_not_start() {
    let w = World::new();
    let (busy, old, new) = (w.dir.join("busy"), w.dir.join("old"), w.dir.join("new"));
    let lines = [w.holds(&busy), w.holds(&old), w.holds(&new)];
    // No room beside what runs: both wait.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let (b, o, n) = (w.run(), w.run().under_rules("1.0.0"), w.run().under_rules("1.0.1"));
    // The old one was started from Homebrew's 0.0.9; Homebrew links a newer one since: refused,
    // the waiter finds the link from the binary it noted as it began to wait (factorium#193).
    let (bin, link) = w.installed("factorium");
    o.started_from(&bin);
    w.links_newer("factorium", OPENS_ONCE);
    let runs = async {
        let held = b.worker_exclusive(None, &w.dir, &lines[0]);
        let waits = async {
            until_file(&busy.join("started")).await;
            let older = async {
                let r = o.worker_exclusive(None, &w.dir, &lines[1]).await;
                std::fs::write(w.dir.join("old-asked"), "").unwrap();
                r
            };
            let newer = async {
                // Queued after the old one, so it waits behind it.
                w.until(async || w.queued().await.len() >= 2).await;
                n.worker_exclusive(None, &w.dir, &lines[2]).await
            };
            tokio::join!(older, newer)
        };
        tokio::join!(held, waits)
    };
    let looks = async {
        // The busy one runs, both wait: all three asleep on the clock.
        w.until(async || w.queued().await.len() >= 3 && w.clock.asleep() == 3).await;
        // The upgrade: the daemon runs the new binary; a reading with room.
        w.run().under_rules("1.0.1").daemon_start().await.unwrap();
        w.host.reading.lock().unwrap().cpu_busy = 10;
        w.clock.advance(30_000);
        until_file(&w.dir.join("old-asked")).await;
        // The new one, if it asked behind the old one, asks again.
        w.poll(2).await;
        until_file(&new.join("started")).await;
        assert!(!old.join("started").exists(), "the old waiter never starts");
        for d in [&new, &busy] {
            std::fs::write(d.join("release"), "").unwrap();
        }
    };
    let ((held, (older, newer)), ()) =
        tokio::time::timeout(STUCK, async { tokio::join!(runs, looks) }).await.expect("the newer one runs");
    assert_eq!(held.unwrap()["ok"], true);
    assert_eq!(newer.unwrap()["ok"], true);
    let refused = older.expect_err("refused under replaced rules");
    assert_eq!(refused.code, "stale", "{refused}");
    let exec = format!("and exec {}: Permission denied", link.display());
    assert!(refused.message.contains(&exec), "it execs the binary Homebrew links now: {refused}");
    assert!(w.queued().await.is_empty(), "the refused waiter left the queue");
}

/// A worker's `brew upgrade` of formulae none of which is outdated builds nothing: it answers at
/// once, with no entry, while the host has no room. Any other brew that may build waits its turn.
#[tokio::test]
async fn a_brew_upgrade_with_nothing_to_upgrade_never_enters_the_queue() {
    let w = World::new();
    // Nothing heavy starts, so no line here reaches the real brew.
    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    w.host.reading.lock().unwrap().memory_used_mib = 61_441;
    {
        let mut brew = w.host.programs.brew.lock().unwrap();
        for (formula, installed, tap) in
            [("a/tap/new", "0.2.0", "0.2.0"), ("b", "1", "1"), ("a/tap/old", "0.1.0", "0.2.0")]
        {
            brew.installed.insert(formula.into(), installed.into());
            brew.tap.insert(formula.into(), tap.into());
        }
        brew.tap.insert("absent".into(), "1".into());
        brew.installed.insert("keg-only".into(), "1".into());
    }
    for line in ["brew upgrade a/tap/new", "brew upgrade a/tap/new b"] {
        let cli = w.run();
        let ran = tokio::time::timeout(STUCK, cli.worker_exclusive(None, &w.dir, line)).await;
        let ran = ran.unwrap_or_else(|_| panic!("{line} waits in the queue")).unwrap();
        assert_eq!((&ran["ok"], &ran["code"]), (&json!(true), &json!(0)), "{ran}");
        assert!(ran["tail"].as_str().unwrap().contains("nothing to upgrade"), "{ran}");
        assert_eq!(w.queued().await, Vec::<String>::new(), "{line}");
    }
    for line in [
        "brew upgrade a/tap/old",
        "brew upgrade a/tap/new a/tap/old",
        "brew upgrade",
        // Brew refuses it, and its refusal is the worker's to read.
        "brew upgrade absent",
        // The question fails.
        "brew upgrade unknown",
        "brew upgrade keg-only",
        "brew upgrade --fetch-HEAD b",
        "brew upgrade b; make",
        "brew install b",
        "brew reinstall b",
    ] {
        let cli = w.run();
        let waits = cli.worker_exclusive(None, &w.dir, line);
        let queued = tokio::time::timeout(STUCK, w.until_queued(line));
        tokio::select! { r = waits => panic!("{line} did not wait: {r:?}"), q = queued => q.expect(line) };
    }
}

/// Seen 2026-12-13 (watch round 957): a checkout that owes a move is fetched every other tick, and
/// skipped by the lines while it fetches. Two checkouts fetched in alternate ticks, each with a
/// cut past its bound: each cut, asked fresh in its tick, waited behind the other's, older and
/// unasked that tick, and the queue started nothing for 25 min with room.
#[tokio::test]
async fn two_overdue_cuts_of_checkouts_fetched_in_alternate_ticks_do_not_hold_each_other() {
    let w = World::new();
    for c in ["web", "api"] {
        w.checkout(c).await;
    }
    w.kit().await;
    w.app.settings_set(Some("silent_bound"), Some(1_000_000)).await.unwrap();
    // #2 of each keeps working all along: neither checkout is idle, and its cut waits for its bound.
    for c in ["web", "api"] {
        for title in ["a", "b"] {
            w.app.issue_add(c, title, "body", false, &[]).await.unwrap();
        }
    }
    for _ in 0..4 {
        w.tick().await;
    }
    for c in ["web", "api"] {
        w.lands(c, 1, "a").await;
        assert_eq!(w.app.promote(c).await.unwrap()["promoted"], c);
    }
    w.while_busy(async {
        // Past the cut bound of 24 h: each cut is a line move past its bound.
        w.advance(24 * 60 + 1);
        // Their fetches, their work dirs' making, then both are asked: each cut waits for room.
        bounded("both cuts queued", async {
            while cuts(&w).await != ["cut of api", "cut of web"] {
                later(&w).await;
            }
        })
        .await;
        // api's fetch a tick early: from now on api is asked in the ticks web fetches in, and back.
        bounded("api's fetch", w.app.fetch_of_before_tick(|c| c == "api")).await.unwrap();
        for _ in 0..3 {
            later(&w).await;
            assert_eq!(cuts(&w).await, ["cut of api", "cut of web"], "a cut skipped while it fetches keeps its entry");
        }
        // doctor says why each waits: the second behind the first, the first for the CPU.
        let whys: Vec<String> =
            w.heavy().await.iter().filter_map(|e| e["held_why"].as_str().map(String::from)).collect();
        let behind =
            |y: &String| y.starts_with("waits for host behind `cut of ") && y.ends_with("a line move past its bound");
        assert!(whys.iter().any(behind), "{whys:?}");
        assert!(whys.iter().any(|y| y.starts_with("cpu: ")), "{whys:?}");
    })
    .await;
    // Nothing runs, and the host has room: the first of the line starts within two ticks (one it
    // fetches in, one it is asked in), then the other.
    let mut made = Vec::new();
    for _ in 0..6 {
        let t = later(&w).await;
        made.extend(t.lines.iter().filter_map(|l| l["cut"].as_str().map(String::from)));
        if made.len() == 2 {
            break;
        }
    }
    made.sort();
    assert_eq!(made, ["api", "web"], "both cuts made within six ticks");
}

/// A tick, 17 s after the last, as the daemon ticked that day: each entry queued in a tick of
/// its own is queued at a time of its own. Let the fetches finish between ticks so
/// their order follows the scenario even when one git process takes longer.
async fn later(w: &World) -> factorium::Tick {
    w.clock.advance(17_000);
    let t = w.tick_alone().await;
    bounded("the tick's fetches and cuts ending", w.app.beside_ended()).await;
    t
}

/// The cuts in the heavy queue, by name.
async fn cuts(w: &World) -> Vec<String> {
    let mut cuts: Vec<String> = w.queued().await.into_iter().filter(|q| q.starts_with("cut of")).collect();
    cuts.sort();
    cuts
}
