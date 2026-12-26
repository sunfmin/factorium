//! A line that stopped: whatever it owes past its bound is a finding with a
//! fix the watch can carry out, and once the watch carries it out the line
//! moves. The stall staged here is a heavy-queue entry whose owner no longer
//! asks for it (as on 2026-11-17, when 119 entries waited and none ran), and
//! a worker hung in an open turn.

use crate::fixture::WorkerCommands;
use std::path::PathBuf;

use factorium::host::Proc;
use factorium_domain::daemon::HeldSwap;
use factorium_domain::declared::Kind;
use factorium_domain::heavy::{Ask, Asker, Entry, LineJob, Queue};
use factorium_domain::issue::IssueRef;
use factorium_domain::line::{Landing, Line, LineEvent, Stalls};
use factum::Uuid;
use serde_json::Value;

use crate::fixture::{CLAUDE, POLL, STUCK, UP, World, id, until_file, worker};

/// Stages an entry at the head of the heavy queue whose owner no longer asks
/// for it: a CLI run's command queued behind a running one, then given up
/// while its process lives on. Answers its id.
async fn forgotten_entry(w: &World) -> Uuid {
    w.while_busy(async {
        let cli = w.run();
        let mut asks = std::pin::pin!(cli.worker_exclusive(None, &w.dir, "echo forgotten"));
        let queued = w.until_queued("echo forgotten");
        tokio::select! { _ = &mut asks => panic!("it ran beside the busy command"), _ = queued => {} }
    })
    .await;
    w.queued_entry("echo forgotten").await["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_heavy_queue_that_starts_nothing_past_the_stall_bound_is_a_finding_until_its_head_is_taken_off() {
    let w = World::new();
    let stale = forgotten_entry(&w).await;
    let key = format!("queue:{stale}");
    w.advance(10);
    assert_eq!(w.finding(&key).await, None, "at the stall bound of 10 min, not past it");
    w.advance(1);
    let found = w.finding(&key).await.expect("nothing runs and its oldest has waited 11 min");
    assert!(
        found["what"].as_str().unwrap().contains("started nothing for 11 min: 1 waiting and nothing runs"),
        "{found}"
    );
    assert!(found["what"].as_str().unwrap().contains("echo forgotten"), "{found}");
    let first = format!(
        "the first of its line, `echo forgotten` (entry {stale}), asked by a program or a `worker exclusive` run outside a worker"
    );
    assert!(found["what"].as_str().unwrap().contains(&first), "{found}");
    assert!(found["fix"].as_str().unwrap().contains("factorium unqueue"), "{found}");

    // The watch's fix.
    assert_eq!(w.run().unqueue(stale).await.unwrap()["unqueued"]["what"], "echo forgotten");
    let next = tokio::time::timeout(STUCK, w.run().worker_exclusive(None, &w.dir, "echo next")).await;
    assert_eq!(next.expect("the queue moves").unwrap()["ok"], true);
    assert_eq!(w.finding(&key).await, None);
    assert_eq!(w.run().unqueue(stale).await.unwrap_err().code, "no_entry");
}

/// Leave a command queued once its first poll has recorded why it waits.
async fn leave_waiting(w: &World, what: &str) -> Uuid {
    let cli = w.run();
    tokio::select! {
        r = cli.worker_exclusive(None, &w.dir, what) => panic!("{what} did not wait: {r:?}"),
        () = w.until(async || w.clock.asleep() == 1) => {}
    }
    w.queued_entry(what).await["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_waiter_records_each_new_head_once_and_only_the_first_reading_that_holds_it() {
    let w = World::new();
    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    w.host.reading.lock().unwrap().memory_used_mib = 61_441;
    let first = leave_waiting(&w, "echo first").await;
    w.clock.advance(POLL);
    let second = leave_waiting(&w, "echo second").await;
    w.clock.advance(POLL);

    let polls = async {
        let asleep = async || w.until(async || w.clock.asleep() == 1).await;
        w.poll(1).await; // Ask again behind the same head.
        for head in [first, second] {
            asleep().await;
            w.app.unqueue(head).await.unwrap();
            w.clock.advance(POLL);
        }
        asleep().await;
        w.host.reading.lock().unwrap().memory_used_mib = 61_442;
        w.clock.advance(POLL);
        asleep().await;
    };
    let cli = w.run();
    tokio::select! {
        r = cli.worker_exclusive(None, &w.dir, "echo last") => panic!("it did not wait: {r:?}"),
        () = polls => {}
    }
    let entry = w.queued_entry("echo last").await;
    let whys: Vec<_> = entry["held"].as_array().unwrap().iter().map(|h| h["why"].as_str().unwrap()).collect();
    assert_eq!(
        whys,
        [
            "waits for host behind `echo first`, queued before it",
            "waits for host behind `echo second`, queued before it",
            "memory: 61441 MiB used, over 61440 MiB",
        ]
    );
}

#[tokio::test]
async fn a_heavy_queue_held_by_what_runs_is_a_finding_only_past_the_hold_bound_and_the_stall_bound() {
    let w = World::new();
    // No room: nothing starts beside what runs.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.running_on().await;
    let waiting = leave_waiting(&w, "echo behind").await;
    let key = format!("queue:{waiting}");
    // The hold bound (30 min) and the stall bound (10 min) after it queued.
    w.advance(40);
    assert_eq!(w.finding(&key).await, None, "what runs may yet end");
    w.advance(1);
    let found = w.finding(&key).await.expect("past both bounds");
    assert!(found["what"].as_str().unwrap().contains("for 41 min: 1 waiting and running: `"), "{found}");
    assert!(found["what"].as_str().unwrap().ends_with(", held: cpu: 99% busy, over 90%"), "{found}");
}

#[tokio::test]
async fn a_landing_no_gate_is_asked_for_past_the_stall_bound_is_a_finding_until_a_tick_gates_it() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let key = format!("landing:{}", id(&wk));
    w.advance(10);
    assert_eq!(w.finding(&key).await, None, "at the stall bound, not past it");
    w.advance(1);
    let found = w.finding(&key).await.expect("landing 11 min and no tick asked for its gate");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("web#1 has waited 11 min to land"), "{found}");
    assert!(found["fix"].as_str().unwrap().contains("daemon.log"), "{found}");
    // Held, its landings wait by the operator's word, not by a stall.
    w.app.hold("web", Some("repairs"), false, None).await.unwrap();
    assert_eq!(w.finding(&key).await, None);
    w.app.hold("web", None, false, None).await.unwrap();

    assert_eq!(w.tick().await.landed[0]["landed"], "web#1", "the line moves");
    assert_eq!(w.finding(&key).await, None);
}

/// As on 2026-12-08 (rounds 783, 785, 787): a landing's gate waits in a long
/// heavy queue past the stall bound, then runs and ends green; doctor looks
/// before the next tick lands it. Its gate's green end moves the line.
#[tokio::test]
async fn a_landing_whose_gate_waited_past_the_stall_bound_and_just_ended_green_is_no_stall() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    let key = format!("landing:{}", id(&wk));
    w.while_busy(async {
        assert!(w.tick_stacked().await.landed.is_empty(), "its gate waits behind the busy command");
        w.advance(11);
        assert_eq!(w.finding(&key).await, None, "its gate waits in the queue");
    })
    .await;
    // The queue moves: a tick starts its gate, which ends green beside the ticks, and the next
    // tick records it green; the landing lands at a later one.
    w.gated().await;
    let t = w.tick_alone().await;
    let d = w.doctor().await;
    assert_eq!(d["landing"][0]["stack"]["gate"], "green", "{t:?}");
    assert!(w.heavy().await.is_empty(), "its gate left the heavy queue");
    assert_eq!(w.finding(&key).await, None, "its gate just ended green: the next tick lands it");
    // No tick past the stall bound after its green end: the line stalls.
    w.advance(11);
    let found = w.finding(&key).await.expect("its gate ended green 11 min ago and no tick landed it");
    assert!(found["what"].as_str().unwrap().contains("its line has not moved for 11 min"), "{found}");
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1", "the line moves");
    assert_eq!(w.finding(&key).await, None);
}

/// Each end of a landing's gate moves its stack by itself: a red waits in the stack while a
/// merge runs beside the ticks, and a layer leaves with no red once its worker's branch moved.
#[test]
fn a_stack_moves_as_a_gate_ends_green_or_red_and_as_a_layer_leaves() {
    use factorium_domain::stack::{Stack, StackEvent, Stacks};
    use factorium_domain::worker::RedKind;
    let (worker, at) = (Uuid::nil(), Some(5));
    for event in [
        StackEvent::LayerGreen { worker, commit: "m".into(), at },
        StackEvent::LayerRed { worker, why: "a test failed".into(), kind: RedKind::PastLimit, at },
        StackEvent::Unstacked { worker, at },
    ] {
        let mut stack = Stack::default();
        <Stacks as factum::Aggregate>::evolve(&mut stack, event);
        assert_eq!(stack.moved, at);
    }
}

/// Seen 2026-12-22 (a watch round of tide-xcode): the first of a line's gate ended red after
/// 18 min, the gate stacked on it with it, and doctor looked before the next tick asked for the
/// second's new gate. A gate's end moves the line whatever its outcome.
#[tokio::test]
async fn a_landing_stacked_on_one_whose_long_gate_just_ended_red_is_no_stall_until_the_stall_bound() {
    use crate::stacked::{all_done, hold, stacked_and_started, until_running};
    let w = World::new();
    let dir = w.dir.join("gates");
    (1..=2).for_each(|k| hold(&dir, k, true));
    let log = all_done(&w, &dir, &[Some("RED"), None]).await;
    let key = format!("landing:{}", id(&w.worker_on("web", 2).await));
    stacked_and_started(&w, &log, 2).await;
    w.advance(18);
    assert_eq!(w.finding(&key).await, None, "the gates run");
    hold(&dir, 1, false);
    until_running(&w, 1).await;
    // The tick that reads #1's gate red takes #2's off the queue with it.
    let told = w.tick_alone().await.landed;
    assert!(told[0]["red"].as_str().is_some_and(|r| r.contains("fast gate is red")), "{told:?}");
    assert!(w.heavy().await.is_empty(), "both gates left the heavy queue, and no new one is asked for");
    assert_eq!(w.finding(&key).await, None, "the line's gates just ended: the next tick gates #2");
    // No tick asks for its gate past the stall bound after that end: the line stalls.
    w.advance(11);
    let found = w.finding(&key).await.expect("#1's gate ended red 11 min ago and no tick gated #2");
    assert!(found["what"].as_str().unwrap().contains("its line has not moved for 11 min"), "{found}");
    w.tick_stacked().await;
    assert_eq!(w.finding(&key).await, None, "its gate is asked for");
}

#[tokio::test]
async fn a_landing_whose_gate_waits_in_a_queue_that_starts_nothing_is_the_queues_finding_alone() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.app.settings_set(Some("silent_bound"), Some(100_000)).await.unwrap();
    let stale = forgotten_entry(&w).await;
    w.done(&wk, "a", "x").await;
    assert!(w.tick().await.landed.is_empty(), "its gate waits behind the forgotten entry");
    w.advance(11);
    w.tick().await;
    let keys = w.finding_keys().await;
    let stalls: Vec<_> = keys.iter().filter(|k| k.starts_with("queue:") || k.starts_with("landing:")).collect();
    assert_eq!(stalls, vec![&format!("queue:{stale}")], "once, and no landing beside it");

    w.run().unqueue(stale).await.unwrap();
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1", "the line moves");
}

#[tokio::test]
async fn a_landing_unpromoted_past_the_promotion_bound_is_a_finding_and_is_promoted_once_the_queue_moves() {
    let w = World::new();
    // #2 keeps working: the checkout is never idle, so only the bound promotes.
    w.two_at_work().await;
    let landed = w.lands("web", 1, "a").await.commit;
    let stale = forgotten_entry(&w).await;
    w.advance(60);
    w.tick().await;
    assert_eq!(w.finding("unpromoted:web").await, None, "at the promotion bound, not past it");
    w.advance(1);
    let t = w.tick().await;
    assert!(t.lines.is_empty(), "its slow gate waits behind the forgotten entry: {:?}", t.lines);
    let found = w.finding("unpromoted:web").await.expect("past the promotion bound and no promotion runs");
    assert!(found["what"].as_str().unwrap().contains("web#1"), "{found}");

    w.run().unqueue(stale).await.unwrap();
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "the line moves: {:?}", t.lines);
    assert_eq!(w.remote_tip("web", "main"), landed);
    assert_eq!(w.finding("unpromoted:web").await, None);
}

#[tokio::test]
async fn a_promotion_uncut_past_the_cut_bound_is_a_finding_and_is_cut_once_the_queue_moves() {
    let w = World::new();
    w.two_at_work().await;
    w.lands("web", 1, "a").await;
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    let stale = forgotten_entry(&w).await;
    w.advance(24 * 60);
    w.tick().await;
    assert_eq!(w.finding("uncut:web").await, None, "at the cut bound, not past it");
    w.advance(1);
    assert!(w.tick().await.lines.is_empty(), "the cut waits behind the forgotten entry");
    let found = w.finding("uncut:web").await.expect("past the cut bound and no cut runs");
    assert!(found["fix"].as_str().unwrap().contains("factorium cut web"), "{found}");

    w.run().unqueue(stale).await.unwrap();
    let t = w.tick().await;
    let cut = t.lines.iter().find(|l| l["cut"] == "web").expect("the line moves");
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
    assert_eq!(w.finding("uncut:web").await, None);
}

/// Doctor knows each line move by the name its heavy command is queued by:
/// a move whose command runs long is no stall, and a landing waiting beside
/// it, with no fast gate running for it, is one. #1 lands `declared`, whose
/// `{long}` runs until the doctor has looked; after `minutes` the tick runs
/// the move (a cut once promoted by hand); and `key` is the move's stall.
async fn runs_long_beside_a_landing(w: &World, declared: &str, minutes: i64, key: &str) -> Vec<Value> {
    // #2 keeps working: the checkout is never idle, so only the bound moves it.
    w.two_at_work().await;
    let dir = w.dir.join("long");
    let long = w.holds(&dir);
    let (started, release) = (dir.join("started"), dir.join("release"));
    w.done(&w.worker_on("web", 1).await, "factorium.toml", &declared.replace("{long}", &long)).await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    if key == "uncut:web" {
        assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    }
    w.advance(minutes);
    let looks = async {
        until_file(&started).await;
        w.done(&w.worker_on("web", 2).await, "b", "x").await;
        w.advance(11);
        let landing = w.finding(&format!("landing:{}", id(&w.worker_on("web", 2).await))).await;
        let stalled = w.finding(key).await;
        std::fs::write(&release, "").unwrap();
        (landing, stalled)
    };
    let (t, (landing, stalled)) =
        tokio::time::timeout(STUCK, async { tokio::join!(w.tick(), looks) }).await.expect("the long command ends");
    assert_eq!(stalled, None, "its command runs");
    let landing = landing.expect("no fast gate runs for #2");
    assert!(landing["what"].as_str().unwrap().contains("web#2"), "{landing}");
    t.lines
}

#[tokio::test]
async fn a_promotion_whose_slow_gate_runs_long_is_no_stall_and_a_landing_beside_it_is_one() {
    let w = World::new();
    let lines = runs_long_beside_a_landing(&w, "[gate]\nslow = \"{long}\"\n", 61, "unpromoted:web").await;
    assert!(lines.iter().any(|l| l["promoted"] == "web"), "{lines:?}");
}

#[tokio::test]
async fn a_cut_that_runs_long_is_no_stall_and_a_landing_beside_it_is_one() {
    let w = World::new();
    let declared = "[cut]\nsteps = [\"{long}\"]\nformula = \"web\"\n";
    let lines = runs_long_beside_a_landing(&w, declared, 24 * 60 + 1, "uncut:web").await;
    assert!(lines.iter().any(|l| l["cut"] == "web"), "{lines:?}");
}

#[tokio::test]
async fn a_worker_hung_in_an_open_turn_past_the_silent_bound_goes_to_the_watch_and_lands_once_restarted() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let (cwd, me, terminal) = (wk["worktree"].as_str().unwrap(), id(&wk), wk["terminal"].as_str().unwrap());
    w.claude_session(cwd, true, 1_800_000_000);
    let cpu = |percent: f64| {
        let worker = Some(me.to_string());
        let p = Proc {
            pid: 7,
            ppid: 1,
            cpu: percent,
            rss_kib: 1 << 20,
            command: "cargo test".into(),
            worker,
            ..Proc::default()
        };
        *w.host.procs.lock().unwrap() = vec![p];
    };
    let status = || async { worker(&w.app).await["status"].as_str().unwrap().to_string() };

    // Busy in its turn: working, however long. 2% of a core is the least
    // that is not idle.
    cpu(2.0);
    w.tick().await;
    w.advance(31);
    w.tick().await;
    assert_eq!(status().await, "working", "its processes use the CPU");
    // Idle, but its screen moves: still working.
    cpu(0.1);
    w.tick().await;
    w.advance(20);
    w.set_screen(terminal, &[UP, "test result: ok. 3 passed"]);
    w.tick().await;
    w.advance(20);
    w.tick().await;
    assert_eq!(status().await, "working", "its screen changed 20 min ago");
    // Idle and its screen still: hung once past the silent bound of 30 min.
    w.advance(10);
    w.tick().await;
    assert_eq!(status().await, "working", "30 min is the bound, not past it");
    w.advance(1);
    w.tick().await;
    let hung = worker(&w.app).await;
    assert_eq!(hung["status"], "waiting");
    assert!(hung["why"].as_str().unwrap().starts_with("hung for 31 min"), "{hung}");
    let found = w.finding(&format!("worker:{me}")).await.expect("doctor answers it");
    assert!(found["what"].as_str().unwrap().contains("hung"), "{found}");

    // The watch's fix: it tells the worker what blocks it.
    w.app
        .watch_restart(me, "your test blocks reading a FIFO nobody writes; end it and fix the test.", false)
        .await
        .unwrap();
    assert_eq!(status().await, "working");
    assert_eq!(w.finding(&format!("worker:{me}")).await, None);
    w.done(&wk, "a", "x").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1", "the line moves");
}

#[tokio::test]
async fn a_promotion_past_when_it_falls_due_goes_ahead_of_workers_waiting_entries_and_one_just_due_keeps_its_place() {
    let w = World::new();
    // #2 keeps working: the checkout is never idle, so only the bound promotes.
    w.two_at_work().await;
    let two = id(&w.worker_on("web", 2).await);
    let landed = w.lands("web", 1, "a").await.commit;
    // It falls due however busy at the promotion bound less the hold bound: 30 min.
    w.advance(29);
    // No room beside what runs: one heavy command at a time.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let dirs: Vec<PathBuf> = ["running", "w1", "w2"].iter().map(|d| w.dir.join(d)).collect();
    let holds: Vec<String> = dirs.iter().map(|d| w.holds(d)).collect();
    let started = |d: &PathBuf| d.join("started").exists();
    let (a, w1, w2) = (w.run(), w.run(), w.run());
    let running = a.worker_exclusive(None, &dirs[0], &holds[0]);
    let line = async {
        until_file(&dirs[0].join("started")).await;
        // Two of #2's entries wait behind what runs, asleep on the clock.
        let one = w1.worker_exclusive(Some(two), &dirs[1], &holds[1]);
        let other = w2.worker_exclusive(Some(two), &dirs[2], &holds[2]);
        let (mut one, mut other) = (std::pin::pin!(one), std::pin::pin!(other));
        let queued = async {
            w.until(async || w.queued().await.len() >= 3 && w.clock.asleep() == 3).await;
        };
        tokio::select! {
            _ = &mut one => panic!("it ran beside what runs"),
            _ = &mut other => panic!("it ran beside what runs"),
            _ = queued => {}
        }
        // What runs ends while the clock stands: nothing asks until it moves.
        std::fs::write(dirs[0].join("release"), "").unwrap();
        w.until(async || w.queued().await.len() <= 2 && w.clock.asleep() == 2).await;
        w.advance(1);
        // Just due, the slow gate keeps its FIFO place: it queues behind the
        // workers' entries, which ask (at the same time) once the tick did.
        assert!(w.tick().await.lines.is_empty(), "just due, a worker's entry starts ahead of it");
        assert!(w.queued().await.contains(&"slow gate of web".to_string()));
        let script = async {
            w.until(async || dirs[1..].iter().any(started)).await;
            let first = dirs[1..].iter().find(|d| started(d)).unwrap().clone();
            let second = dirs[1..].iter().find(|d| **d != first).unwrap().clone();

            // The one started and the one waiting both asleep on the clock: the waiter's ask of
            // the minute it was just due is in, so none lands after the clock moved, decided
            // at that minute, when the slow gate kept its FIFO place behind it.
            w.until(async || w.clock.asleep() == 2).await;
            // Past when it fell due, it goes ahead of the worker's entry still waiting.
            w.advance(1);
            std::fs::write(first.join("release"), "").unwrap();
            // The first's entry gone and the waiter's ask of this minute in, asleep again.
            w.until(async || w.queued().await.len() <= 2 && w.clock.asleep() == 1).await;
            let t = w.tick().await;
            assert!(
                t.lines.iter().any(|l| l["promoted"] == "web"),
                "the slow gate starts next, ahead of the worker's entry: {:?}",
                t.lines
            );
            std::fs::write(second.join("release"), "").unwrap();
            w.poll(1).await;
        };
        let (one, other, ()) = tokio::join!(one, other, script);
        assert_eq!(one.unwrap()["ok"], true);
        assert_eq!(other.unwrap()["ok"], true);
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(running, line) }).await.expect("nothing hangs");
    assert_eq!(ran.unwrap()["ok"], true);
    assert_eq!(w.remote_tip("web", "main"), landed);
    // The kept trace is the queue's own records, not a worker's `HeavyHeld`.
    assert!(w.events_recorded("worker/%", "HeavyHeld") > 0, "a worker's entry was held");
    assert_eq!(w.heavy_trace().lines().count() as i64, w.events_recorded("heavy/%", "%"));
}

/// Three workers on `web` ask to land at once, and their line takes a slow
/// gate's time for each: one lands every 6 min, within the stall bound of
/// 10 min, so the third waits 18 min for its turn.
async fn three_wait_their_turn(w: &World) {
    w.two_at_work().await;
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    for n in 1..=3 {
        w.done(&w.worker_on("web", n).await, &format!("f{n}"), "x").await;
    }
}

/// Doctor's `landing`, in the order the lander takes them: each landing
/// waiting, as (issue, its landing finding's key, place, of).
async fn places(w: &World) -> Vec<(String, String, u64, u64)> {
    let doctor = w.doctor().await;
    let s = |v: &Value| v.as_str().unwrap().to_string();
    let line = doctor["landing"].as_array().unwrap().iter();
    line.map(|l| {
        (
            s(&l["issue"]),
            format!("landing:{}", s(&l["worker"])),
            l["place"].as_u64().unwrap(),
            l["of"].as_u64().unwrap(),
        )
    })
    .collect()
}

#[tokio::test]
async fn a_line_unmoved_past_the_stall_bound_goes_to_the_watch_for_each_landing_and_doctor_shows_each_place() {
    let w = World::new();
    three_wait_their_turn(&w).await;
    let order = places(&w).await;
    let seen: Vec<_> = order.iter().map(|(.., place, of)| (*place, *of)).collect();
    assert_eq!(seen, vec![(1, 3), (2, 3), (3, 3)], "each in its place: {order:?}");
    // No tick asks for a gate of the line.
    w.advance(10);
    let keys = w.finding_keys().await;
    assert!(keys.iter().all(|k| !k.starts_with("landing:")), "at the stall bound, not past it: {keys:?}");
    w.advance(1);
    for (issue, key, ..) in &order {
        let found = w.finding(key).await.expect("its line has not moved for 11 min");
        let what = found["what"].as_str().unwrap();
        assert!(what.contains(issue.as_str()) && what.contains("waited 11 min to land"), "{found}");
        assert!(what.contains("its line has not moved for 11 min"), "{found}");
    }
    // The queue busy, the three are stacked and their gates wait their turn: no stall of the line.
    w.while_busy(async {
        assert!(w.tick().await.landed.is_empty());
        let keys = w.finding_keys().await;
        assert!(keys.iter().all(|k| !k.starts_with("landing:")), "their gates wait in the queue: {keys:?}");
    })
    .await;
    let t = w.tick().await;
    let landed: Vec<_> = t.landed.iter().map(|l| l["landed"].as_str().unwrap().to_string()).collect();
    let issues: Vec<_> = order.iter().map(|(issue, ..)| issue.clone()).collect();
    assert_eq!(landed, issues, "stacked in their places, the line moves in one push: {:?}", t.landed);
    assert_eq!(w.finding(&order[2].1).await, None, "it landed");
    assert_eq!(places(&w).await, vec![]);
}

#[tokio::test]
async fn a_line_snapshot_this_code_kept_is_read_and_one_older_code_kept_is_folded_again() {
    let w = World::new();
    w.two_at_work().await;
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    // #1's tree is gated green already: it lands with no gate run, while the queue is busy and
    // the gates of #2 and #3, stacked on it, wait their turn.
    let one = w.worker_on("web", 1).await;
    w.commit(&crate::fixture::worktree(&one), "f1", "x");
    assert_eq!(w.app.worker_gate(crate::fixture::id(&one)).await.unwrap()["green"], true);
    w.app.worker_done(crate::fixture::id(&one), None).await.unwrap();
    for n in 2..=3 {
        w.advance(1);
        w.done(&w.worker_on("web", n).await, &format!("f{n}"), "x").await;
    }
    w.advance(5);
    w.while_busy(async {
        let t = w.tick().await;
        assert_eq!(t.landed.len(), 1, "{:?}", t.landed);
        // Their gates off the queue, only when the line moved says whether they stall.
        for gate in w.heavy().await.iter().filter(|e| e["what"] == "fast gate of web") {
            w.run().unqueue(gate["id"].as_str().unwrap().parse().unwrap()).await.unwrap();
        }
        w.advance(6);
        check_snapshots(&w).await;
    })
    .await;
}

/// The line moved 6 min ago, and two landings that asked 12 and 11 min ago wait, no gate of theirs queued.
async fn check_snapshots(w: &World) {
    let stalls = async || w.finding_keys().await.into_iter().filter(|k| k.starts_with("landing:")).count();
    assert_eq!(stalls().await, 0, "the line moved 6 min ago");
    // Kept before factorium#222, a snapshot does not say when the line moved: its events do.
    w.line_snapshots_kept_by("2", 0);
    assert_eq!(stalls().await, 0, "folded again, the line moved 6 min ago");
    // Kept by this code, it is read as kept: the line has not moved since 0.
    w.line_snapshots_kept_by(<factorium_domain::line::Lines as factum::Aggregate>::code(), 0);
    assert_eq!(stalls().await, 2, "as kept, the line has not moved since they asked");
}

/// The findings' keys once web#2 has asked to land for 11 min, past the
/// stall bound of 10, the heavy queue, under rules 0.2.0, holding `entries`.
fn landing_beside(entries: Vec<Entry>) -> Vec<String> {
    let queue = Queue { entries, rules: "0.2.0".into(), ..Queue::default() };
    let stalls =
        Stalls { queue: &queue, settings: &Default::default(), now: 11 * 60_000, awake: 11 * 60_000, swap: None };
    let landing = stalls.landing("w", &IssueRef::new("web", 2), 0, None, None);
    stalls.queue().into_iter().chain(landing).map(|f| f.key).collect()
}

/// `checkout`'s gate of `kind`, queued at 0 under rules 0.2.0, started `started` min in.
fn gate(checkout: &str, kind: Kind, started: Option<i64>) -> Entry {
    let job = LineJob::Gate(kind);
    let asker = Asker::Line { checkout: checkout.into(), job, bound_at: None };
    Entry {
        ask: Ask { what: job.label(checkout), asker, rules: "0.2.0".into(), ..Ask::default() },
        started_at: started.map(|m| m * 60_000),
        ..Entry::default()
    }
}

#[test]
fn a_line_job_started_within_the_stall_bound_moves_the_line_and_one_started_before_does_not() {
    let slow = |started| landing_beside(vec![gate("web", Kind::Slow, Some(started))]);
    assert_eq!(slow(5), Vec::<String>::new(), "its line moved 6 min ago");
    assert_eq!(slow(0), vec!["landing:w".to_string()], "its line has not moved for 11 min");
}

#[test]
fn a_landing_whose_fast_gate_waits_behind_what_runs_is_no_stall() {
    let beside = |waits| landing_beside(vec![gate("api", Kind::Slow, Some(0)), waits]);
    let stalled = vec!["landing:w".to_string()];
    assert_eq!(beside(gate("web", Kind::Fast, None)), Vec::<String>::new(), "its gate waits its turn");
    assert_eq!(beside(gate("api", Kind::Fast, None)), stalled, "another checkout's gate is not its own");
    assert_eq!(beside(gate("web", Kind::Slow, None)), stalled, "a promotion's gate lands nothing");
    // The daemon asks each tick under its own rules: an entry under older ones is asked for no more.
    let mut left = gate("web", Kind::Fast, None);
    left.ask.rules = "0.1.0".into();
    assert_eq!(beside(left), stalled, "the queue passes it over, and no finding of the queue's names it");
}

/// A landing the daemon does not stack as it drains for a held swap waits on purpose: its finding
/// names the swap it waits for and starts no watch round, which the swap's own finding starts.
#[test]
fn a_landing_left_unstacked_while_the_daemon_drains_for_a_swap_names_the_swap_and_starts_no_round() {
    let queue = Queue { rules: "0.2.0".into(), ..Queue::default() };
    let swap = held_swap("the landing gate of hoist#3", false);
    let stalls = Stalls {
        queue: &queue,
        settings: &Default::default(),
        now: 16 * 60_000,
        awake: 16 * 60_000,
        swap: Some(&swap),
    };
    let found = stalls.landing("w", &IssueRef::new("web", 2), 0, None, None).expect("it waited 16 min");
    assert_eq!(found.key, "landing:w");
    assert!(found.quiet, "no round: the tick works, {}", found.what);
    let what = &found.what;
    assert!(what.contains("is not stacked while the daemon drains for its swap to factorium 0.1.347"), "{what}");
    assert!(what.contains("held 16 min by the landing gate of hoist#3"), "{what}");
    // The steps of a cut with no `wait` hold no landing back: one not stacked then is a stall.
    let swap = held_swap("the cut of hoist", true);
    let stalls = Stalls { swap: Some(&swap), ..stalls };
    let found = stalls.landing("w", &IssueRef::new("web", 2), 0, None, None).expect("it waited 16 min");
    assert!(!found.quiet && !found.what.contains("drains"), "{}", found.what);
}

/// A swap to 0.1.347 held since 0 by `by`, a cut or not.
fn held_swap(by: &str, cut: bool) -> HeldSwap {
    HeldSwap { runs: "0.1.345".into(), links: "0.1.347".into(), since: 0, since_awake: None, by: vec![by.into()], cut }
}

/// Seen 2026-12-23: a landing gate held a swap 74 min, and two promotions the drain did not start
/// opened a watch round that blamed the heavy queue, which moved. While the daemon drains, whatever
/// holds the swap, an overdue promotion or cut names the swap and starts no round; a swap held
/// within its bound drains nothing, and the finding is as without one.
#[test]
fn an_overdue_promotion_or_cut_names_the_swap_the_daemon_drains_for_and_starts_no_round() {
    let queue = Queue { entries: vec![gate("api", Kind::Fast, None)], rules: "0.2.0".into(), ..Queue::default() };
    let landing = || vec![Landing { number: 2, commit: "a".into(), at: 0 }];
    let day = 24 * 60;
    let unpromoted = (Line { unpromoted: landing(), ..Line::default() }, 90, "unpromoted:web");
    let uncut = (Line { uncut: landing(), ..Line::default() }, day + 1, "uncut:web");
    for (line, now, key) in [unpromoted, uncut] {
        let found = |swap: Option<&HeldSwap>| {
            let stalls =
                Stalls { queue: &queue, settings: &Default::default(), now: now * 60_000, awake: now * 60_000, swap };
            let mut found = Vec::new();
            stalls.moves("web", &line, true, false, &[], &mut found);
            assert_eq!(found.len(), 1, "{key}");
            found.remove(0)
        };
        for (by, cut) in [("the landing gate of tide-xcode#4", false), ("the cut of hoist", true)] {
            let swap = held_swap(by, cut);
            let drained = found(Some(&swap));
            let what = &drained.what;
            assert_eq!(drained.key, key);
            assert!(drained.quiet, "no round: {what}");
            let names = format!("the daemon drains for its swap to factorium 0.1.347, held {now} min by {by}");
            assert!(what.contains(&names), "{what}");
            assert!(!what.contains("heavy queue"), "the queue is not what holds it: {what}");
            assert!(drained.fix.starts_with("nothing: "), "{}", drained.fix);
            assert!(drained.fix.contains("daemon:swap-held:"), "{}", drained.fix);
            let fresh = HeldSwap { since: (now - 1) * 60_000, ..swap };
            let (fresh, without) = (found(Some(&fresh)), found(None));
            assert!(!fresh.quiet && fresh.what.contains("heavy queue"), "{}", fresh.what);
            assert_eq!((fresh.what, fresh.fix), (without.what, without.fix), "it does not drain yet");
        }
    }
}

/// The queue's stall names why the first of its line is held, as it was last held; one held
/// before whys were kept, with none, is named without.
#[test]
fn a_stalled_queue_names_why_its_first_is_held_when_a_why_was_kept() {
    use factorium_domain::heavy::HeldFrom;
    use factorium_domain::heavy::queue::Held;
    let what = |why: &str| {
        let held = vec![HeldFrom { at: 0, kind: Held::Cpu, why: why.into() }];
        let queue = Queue { entries: vec![Entry { held, ..Entry::default() }], ..Queue::default() };
        let stalls =
            Stalls { queue: &queue, settings: &Default::default(), now: 11 * 60_000, awake: 11 * 60_000, swap: None };
        stalls.queue().expect("nothing runs for 11 min").what
    };
    let held = what("cpu: 99% busy");
    assert!(held.ends_with(", held: cpu: 99% busy"), "{held}");
    let unsaid = what("");
    assert!(!unsaid.contains("held:"), "{unsaid}");
}

/// An overdue promotion's finding says how long the queue's oldest has waited, not when it came.
#[test]
fn an_overdue_promotion_names_the_queues_oldest_and_how_long_it_has_waited() {
    let waiting = Entry { queued_at: 17 * 60_000, ..gate("api", Kind::Fast, None) };
    let queue = Queue { entries: vec![waiting], rules: "0.2.0".into(), ..Queue::default() };
    let stalls =
        Stalls { queue: &queue, settings: &Default::default(), now: 90 * 60_000, awake: 90 * 60_000, swap: None };
    let landed = Landing { number: 2, commit: "a".into(), at: 0 };
    let mut found = Vec::new();
    stalls.moves("web", &Line { unpromoted: vec![landed], ..Line::default() }, false, false, &[], &mut found);
    let what = &found[0].what;
    assert!(what.contains("web#2 landed 90 min ago and is not promoted"), "{what}");
    assert!(what.ends_with(", queued 73 min ago"), "{what}");
}

/// Seen 2026-12-18: six workers found hung while their engines' limit held
/// went on by themselves once it reset, and ran done with their work
/// committed; refused as waiting, they sat at their prompts for hours. Its
/// own done is the evidence it is not hung: it lands, no one's hand on it.
/// A wait about its work (it escalated) is still the watch's to end
/// (watch.rs, `a_waiting_worker_s_done_is_refused_…`).
#[tokio::test]
async fn a_worker_found_hung_that_runs_done_with_its_commits_lands_unaided() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let (cwd, me) = (wk["worktree"].as_str().unwrap(), id(&wk));
    w.claude_session(cwd, true, 1_800_000_000);
    w.tick().await;
    w.advance(31);
    w.tick().await;
    let hung = worker(&w.app).await;
    assert!(hung["why"].as_str().unwrap().starts_with("hung for"), "{hung}");

    w.done(&wk, "a", "x").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1", "it lands: {hung}");
    assert_eq!(w.finding(&format!("worker:{me}:done")).await, None, "nothing for the watch");
}

/// Seen 2026-12-19/20, three watch rounds of tide-xcode: the cut queued on the tick its promotion passed the cut
/// bound, and `uncut:` opened a watch round on that same tick, with nothing to fix but a cut that
/// waited for room. A cut that waits its turn, held by room or CPU, is no finding until the stall
/// bound; past it, the finding names what holds it. With no cut queued, it opens at once.
#[test]
fn an_overdue_cut_queued_and_held_by_room_opens_no_finding_until_the_stall_bound() {
    use factorium_domain::heavy::HeldFrom;
    use factorium_domain::heavy::queue::Held;
    let day = 24 * 60;
    let promoted = Landing { number: 2, commit: "a".into(), at: 0 };
    let line = Line { uncut: vec![promoted], ..Line::default() };
    let found = |entries: Vec<Entry>, now: i64| {
        let queue = Queue { entries, rules: "0.2.0".into(), ..Queue::default() };
        let stalls =
            Stalls { queue: &queue, settings: &Default::default(), now: now * 60_000, awake: now * 60_000, swap: None };
        let mut found = Vec::new();
        stalls.moves("web", &line, true, false, &[], &mut found);
        found.into_iter().map(|f| (f.key, f.what)).collect::<Vec<_>>()
    };
    let job = LineJob::Cut;
    let asker = Asker::Line { checkout: "web".into(), job, bound_at: None };
    let held = vec![HeldFrom { at: day * 60_000, kind: Held::Room, why: "room: needs 4.00 cores".into() }];
    let cut = Entry {
        ask: Ask { what: job.label("web"), asker, rules: "0.2.0".into(), ..Ask::default() },
        queued_at: day * 60_000,
        held,
        ..Entry::default()
    };
    assert_eq!(found(vec![cut.clone()], day + 1), vec![], "queued 0 min ago, it waits for room");
    assert_eq!(found(vec![cut.clone()], day + 10), vec![], "within the stall bound");
    let late = found(vec![cut.clone()], day + 11);
    assert_eq!(late.len(), 1, "{late:?}");
    let (key, what) = &late[0];
    assert_eq!(key, "uncut:web");
    assert!(what.contains("`cut of web` (entry "), "{what}");
    assert!(what.contains(", queued 11 min ago, has not started, held: room: needs 4.00 cores"), "{what}");
    let none = found(vec![], day + 1);
    assert_eq!(none.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["uncut:web"], "no cut queued");
    assert!(none[0].1.contains("no cut runs"), "{none:?}");
}

/// Seen 2026-12-24, a watch round of tide-xcode with nothing to fix: a failed cut held `uncut:` back,
/// a newer promotion cleared it, and the landing, long past the cut bound, opened it before a tick
/// could start the cut. The time a tick has for it counts from that promotion; past the stall
/// bound with none started, it opens, and says the landing's age as before.
#[tokio::test]
async fn a_cut_owed_again_by_a_newer_promotion_is_no_finding_until_a_tick_had_time_to_start_it() {
    let w = World::new();
    w.two_at_work().await;
    // A third keeps working: the checkout is never idle, so only the bound cuts.
    w.app.issue_add("web", "c", "body", false, &[]).await.unwrap();
    w.tick().await;
    let fails = "[cut]\nsteps = [\"[ -e b ]\"]\nformula = \"web\"\n";
    w.done(&w.worker_on("web", 1).await, "factorium.toml", fails).await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    for (minutes, what) in [(24 * 60, "its cut"), (15, "its retry")] {
        w.advance(minutes);
        let t = w.tick().await;
        assert!(t.lines.iter().any(|l| l["cut"] == "web" && !l["failed"].is_null()), "{what} fails: {:?}", t.lines);
    }
    w.advance(1);
    assert!(w.finding("cut:web:v0.1.0").await.is_some(), "it failed for good");
    assert_eq!(w.finding("uncut:web").await, None, "its failure is the finding");

    // #2 holds the fix.
    w.lands("web", 2, "b").await;
    assert_eq!(w.app.promote("web").await.unwrap()["promoted"], "web");
    assert_eq!(w.finding("uncut:web").await, None, "no tick could start its cut yet");
    w.advance(10);
    assert_eq!(w.finding("uncut:web").await, None, "at the stall bound, not past it");
    w.advance(1);
    let found = w.finding("uncut:web").await.expect("no cut started past the stall bound");
    let landed = format!("what landed {} min ago", 24 * 60 + 15 + 1 + 11);
    assert!(found["what"].as_str().unwrap().contains(&landed), "{found}");

    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["cut"] == "web" && l["failed"].is_null()), "the next tick cuts: {:?}", t.lines);
    assert_eq!(w.finding("uncut:web").await, None);
}

/// A landing that waited out a promotion's run, or the red one before it, is overdue as that one
/// ends: it is no finding until a tick had the stall bound to start the next. A promotion
/// that leaves a cut owed as it was gives that cut no new time.
#[test]
fn an_overdue_landing_is_no_finding_until_a_tick_had_time_since_the_promotion_before_it() {
    let min = 60_000;
    let landed = |number, commit: &str, at| LineEvent::Landed { number, commit: commit.into(), at: at * min };
    let promoted = |tip: &str, at| LineEvent::Promoted {
        tip: tip.into(),
        at: at * min,
        gated: None,
        by_hand: None,
        merged: None,
        landed: None,
    };
    let day = 24 * 60;
    let mut line = Line::default();
    let found = |line: &Line, now: i64| {
        let queue = Queue::default();
        let stalls =
            Stalls { queue: &queue, settings: &Default::default(), now: now * min, awake: now * min, swap: None };
        let mut found = Vec::new();
        stalls.moves("web", line, true, false, &[], &mut found);
        found.into_iter().map(|f| (f.key, f.what)).collect::<Vec<_>>()
    };
    line.apply(landed(1, "a", 0));
    line.apply(LineEvent::PromotionRed { tip: "a".into(), why: "a test failed".into() });
    line.apply(landed(2, "b", 5));
    line.apply(promoted("a", 90));
    assert_eq!(found(&line, 100), vec![], "at the stall bound since the promotion before it");
    let late = found(&line, 101);
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!(late[0].0, "unpromoted:web");
    assert!(late[0].1.contains("web#2 landed 96 min ago"), "{}", late[0].1);

    line.apply(promoted("b", day));
    let keys = |now| found(&line, now).into_iter().map(|(key, _)| key).collect::<Vec<_>>();
    assert_eq!(keys(day + 1), ["uncut:web"], "a cut could have started since the first promotion");
}

/// A promotion that starts a cut owed — either onto an empty uncut queue after the landing already
/// passed the cut bound, or clearing a left cut — gives the ticks the stall bound from that
/// promotion before `uncut:` opens.
#[test]
fn a_promotion_that_makes_a_cut_owed_gives_ticks_the_stall_bound_before_uncut_opens() {
    let min = 60_000;
    let landed = |number, commit: &str, at| LineEvent::Landed { number, commit: commit.into(), at: at * min };
    let promoted = |tip: &str, at| LineEvent::Promoted {
        tip: tip.into(),
        at: at * min,
        gated: None,
        by_hand: None,
        merged: None,
        landed: None,
    };
    let day = 24 * 60;
    let mut line = Line::default();
    let keys = |line: &Line, now: i64| {
        let queue = Queue::default();
        let stalls =
            Stalls { queue: &queue, settings: &Default::default(), now: now * min, awake: now * min, swap: None };
        let mut found = Vec::new();
        stalls.moves("web", line, true, false, &[], &mut found);
        found.into_iter().map(|f| f.key).collect::<Vec<_>>()
    };

    // Promoted onto an empty uncut queue when the landing is already past the cut bound.
    line.apply(landed(1, "a", 0));
    line.apply(promoted("a", day + 5));
    assert_eq!(keys(&line, day + 15), Vec::<String>::new(), "at the stall bound since promotion");
    assert_eq!(keys(&line, day + 16), ["uncut:web"], "past the stall bound since promotion");

    // A cut left on another host suppresses `uncut:`; a newer promotion clears it and starts the
    // stall bound anew even though `uncut` was not empty.
    line.apply(LineEvent::CutLeft {
        version: "v0.1.0".into(),
        commit: "a".into(),
        why: "other host".into(),
        at: (day + 20) * min,
    });
    line.apply(landed(2, "b", day + 25));
    line.apply(promoted("b", day + 30));
    assert_eq!(keys(&line, day + 40), Vec::<String>::new(), "at the stall bound since clearing left");
    assert_eq!(keys(&line, day + 41), ["uncut:web"], "past the stall bound since clearing left");
}
