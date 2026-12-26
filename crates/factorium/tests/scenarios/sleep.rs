//! Host OS sleep vs awake time: bounds judge awake time
//! (`CLOCK_UPTIME_RAW` / `CLOCK_MONOTONIC`), not wall-clock sleep time; when
//! the host sleeps while work is under way, doctor says so in one finding
//! (`host:sleep`), naming since when and on what power, in place of the
//! findings that follow from it.

use std::io::Write as _;

use factorium::Audience;
use factorium::host::{Clock, Proc};
use factorium_domain::daemon::{Probe, down, format_ticked, parse_ticked};
use factorium_domain::heavy::{Ask, Asker, Entry, Queue, Reading, Seen};
use factorium_domain::settings::Settings;
use factorium_domain::watch::{Found, Look, LookNow, Watch, Watches};
use factorium_domain::when::utc;
use factum::{Aggregate, By, Command, Instant, Uuid};
use serde_json::json;

use crate::fixture::{CLAUDE, World, finding_keys, findings, forgotten_entry, id, room, worker};

/// Acceptance: a daemon whose last tick is older than the bound by the wall
/// clock, and younger by time awake, is not said to hang; one that missed its
/// ticks while the host was awake is still said to hang.
#[tokio::test]
async fn a_daemon_sleeping_past_the_wall_bound_does_not_hang_while_an_awake_one_still_does() {
    // Domain check: wall jumps 10 min (> 2 min hang bound), awake moves 30 s.
    let probe = Probe { pid: Some(7), locked: true, ticked: Some(1_000), ticked_awake: Some(1_000) };
    assert_eq!(down(&probe, 10_000, 601_000, 31_000), None, "sleeping past wall bound is not hung");
    let hung = down(&probe, 10_000, 122_000, 122_000).expect("awake past hang bound hangs");
    assert!(hung.contains("not ticked for 121 s: it hangs"), "{hung}");
    // Reboot fallback: awake < ticked_awake falls back to wall clock.
    assert!(down(&probe, 10_000, 601_000, 500).is_some(), "reboot resets awake clock, falls back to wall");
    assert_eq!(parse_ticked(&format_ticked(10, 20, 30)), (Some(10), Some(20), Some(30)));
    assert_eq!(parse_ticked("10"), (Some(10), None, None), "legacy single-number tick file");

    // End-to-end check through App::daemon_down() and doctor(probe_daemon: true).
    let w = World::new();
    let pid_path = w.data().pid();
    std::fs::create_dir_all(pid_path.parent().unwrap()).unwrap();
    let mut pid = std::fs::File::create(&pid_path).unwrap();
    pid.try_lock().unwrap();
    write!(pid, "{}", std::process::id()).unwrap();
    let tick = format_ticked(w.clock.now(), w.clock.awake(), w.clock.monotonic());
    std::fs::write(w.data().ticked(), tick).unwrap();

    // Host sleeps 10 minutes (clamshell sleep) and wakes for 15 seconds.
    w.clock.advance_wall(600_000);
    w.clock.advance(15_000);
    assert_eq!(w.app.daemon_down().await, None, "sleeping daemon is not down");
    let doctor = w.app.diagnose(Audience::Operator { probe_daemon: true }).await.unwrap();
    assert!(!finding_keys(&doctor).contains(&"daemon:none".to_string()), "{doctor}");

    // Host stays awake past the 2-minute hang bound with no new tick: now it hangs.
    w.clock.advance(110_000);
    let why = w.app.daemon_down().await.expect("awake daemon with no ticks hangs");
    assert!(why.contains("not ticked for 125 s: it hangs"), "{why}");
    let doctor = w.app.diagnose(Audience::Operator { probe_daemon: true }).await.unwrap();
    let first = &findings(&doctor)[0];
    assert_eq!(first["key"], "daemon:none", "{doctor}");
    assert!(first["what"].as_str().unwrap().contains("it hangs"), "{doctor}");
}

/// Acceptance: a watch round is not ended past its bound for time the host
/// slept; once the host is awake past the bound, it ends and the next episode
/// starts its round.
#[tokio::test]
async fn a_round_is_not_ended_past_its_bound_for_time_the_host_slept() {
    let w = World::new();
    let wk1 = w.working(CLAUDE, "first").await;
    w.watch_session(false);
    w.claude_session(wk1["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(&wk1), "which API version?").await.unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["round"]["n"], 1);

    // A second episode waits behind round 1.
    w.app.issue_add("web", "second", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk2 = w.worker_on("web", 2).await;
    w.claude_session(wk2["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(&wk2), "second question").await.unwrap();

    // Host sleeps 2 hours (twice the 1-hour round_bound) and wakes briefly for 5 min.
    w.clock.advance_wall(2 * 3_600_000);
    w.clock.advance(5 * 60_000);
    w.tick().await;
    assert_eq!(w.app.watch_next().await.unwrap()["round"]["n"], 1, "round 1 must not end past its bound for OS sleep");

    // Staying awake past the 1-hour round_bound (61 min total awake) ends round 1
    // and starts round 2 on the next episode.
    w.clock.advance(56 * 60_000);
    w.tick().await;
    let next = w.app.watch_next().await.unwrap();
    assert_eq!(next["round"]["n"], 2, "awake past round_bound ends round 1: {next}");
    assert!(next["episode"]["what"].as_str().unwrap().contains("second question"), "{next}");
}

/// Workers gone quiet (open turn), silent (closed turn), or with a background
/// process gaining no CPU time during host sleep are not flagged hung, silent,
/// or stuck; genuine awake silence still flags them.
#[tokio::test]
async fn a_worker_is_not_found_hung_silent_or_stuck_for_time_the_host_slept() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let (terminal, tree, tag) = (
        wk["terminal"].as_str().unwrap().to_string(),
        wk["worktree"].as_str().unwrap().to_string(),
        wk["worker"].as_str().unwrap().to_string(),
    );
    // Open turn, quiet CPU, unchanged screen: starts the hung clock.
    w.set_busy(&terminal, true, true);
    w.claude_session(&tree, true, (w.app_now() / 1000) as u64);
    w.tick().await;
    // Host sleeps 45 minutes (> 30 min silent_bound) and wakes for 5 min.
    w.clock.advance_wall(45 * 60_000);
    w.clock.advance(5 * 60_000);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "sleep must not flag worker hung");

    // Turn closes with a background process that gains no CPU time while sleeping.
    w.set_busy(&terminal, false, false);
    w.claude_session(&tree, false, (w.app_now() / 1000) as u64);
    *w.host.procs.lock().unwrap() = vec![
        Proc { pid: 100, ppid: 1, command: "claude".into(), worker: Some(tag.clone()), ..Proc::default() },
        Proc { pid: 101, ppid: 100, command: "sh -c build".into(), worker: Some(tag.clone()), ..Proc::default() },
        Proc {
            pid: 102,
            ppid: 101,
            cpu_cs: 10,
            elapsed_s: 3600,
            command: "cargo test".into(),
            worker: Some(tag.clone()),
            ..Proc::default()
        },
    ];
    w.tick().await;
    // Host sleeps 45 minutes (> 30 min silent_bound and > 10 min stall_bound).
    w.clock.advance_wall(45 * 60_000);
    w.clock.advance(5 * 60_000);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "sleep must not flag worker silent or stuck");

    // Awake for 31 more minutes with no background processes -> genuinely silent!
    w.host.procs.lock().unwrap().clear();
    w.clock.advance(31 * 60_000);
    w.tick().await;
    let wk_now = worker(&w.app).await;
    assert_eq!(wk_now["status"], "waiting", "genuine awake silence still flags worker: {wk_now}");
    assert!(wk_now["why"].as_str().unwrap().contains("silent for"), "{wk_now}");
}

/// A turn that closes partway through a sleep is silent from its close on, for
/// the time awake alone: neither the part of the sleep before it closed is
/// taken off its silence, nor the part after it added.
#[tokio::test]
async fn a_worker_whose_turn_closed_partway_through_a_sleep_is_silent_for_its_awake_time_since() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let tree = wk["worktree"].as_str().unwrap();
    // Awake 20 min in its turn, so its start is past the 30 min silent_bound at the checks below.
    w.claude_session(tree, true, (w.app_now() / 1000) as u64);
    w.clock.advance(20 * 60_000);
    w.tick().await;
    // Sleeps 45 min; its turn closes 30 min in.
    w.clock.advance_wall(30 * 60_000);
    w.claude_session(tree, false, (w.app_now() / 1000) as u64);
    w.clock.advance_wall(15 * 60_000);
    w.tick().await;

    w.clock.advance(29 * 60_000);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "awake 29 min since its turn closed");
    w.clock.advance(2 * 60_000);
    w.tick().await;
    let now = worker(&w.app).await;
    assert_eq!(now["status"], "waiting", "awake 31 min since its turn closed: {now}");
    assert!(now["why"].as_str().unwrap().contains("silent for 31 min"), "{now}");
}

/// An episode no round was started for has waited the time awake since it
/// opened, not the time asleep.
#[test]
fn an_episode_waits_for_its_round_by_time_awake_since_it_opened() {
    let mut s = Watch::default();
    let look = Look {
        found: vec![Found::new("worker:a".into(), "it waits".into(), "answer it")],
        bound: 1_000,
        again: 0,
        rounds_max: 3,
        ready: false,
        running: Default::default(),
        awake: Some(1_000),
    };
    let events = LookNow::decide(&s, &look, &By::Principal("test".into()), Instant(10_000)).unwrap().events;
    events.into_iter().for_each(|e| Watches::evolve(&mut s, e));
    // An hour by the wall clock, five minutes of it awake.
    assert_eq!(s.unheard_awake_ms(3_610_000, 301_000, 0, 3), Some(300_000));
}

/// Heavy holds: neither `hold_bound` (`Queue::ends` / `overheld_at`) nor a
/// named resource's declared hold (`Seen::resources`) counts OS sleep against
/// the holder; awake overrun still ends/flags it.
#[test]
fn a_heavy_hold_is_not_cut_short_or_flagged_overdue_for_time_the_host_slept() {
    let holder_id = Uuid::from_u128(1);
    let waiter_id = Uuid::from_u128(2);
    let holder = Entry {
        ask: Ask { id: holder_id, what: "fast gate of web".into(), ..Ask::default() },
        queued_at: 0,
        queued_awake: Some(0),
        started_at: Some(0),
        started_awake: Some(0),
        ..Entry::default()
    };
    let waiter = Entry {
        ask: Ask { id: waiter_id, what: "slow gate of api".into(), ..Ask::default() },
        queued_at: 0,
        queued_awake: Some(0),
        ..Entry::default()
    };
    let q = Queue { entries: vec![holder, waiter], ..Queue::default() };
    let bound = 1_800_000;
    // Wall clock jumped 1 hour during sleep, awake only 5 minutes -> not overheld.
    let at_sleep = Reading { awake: Some(300_000), ..room(3_600_000, u64::MAX) };
    assert_eq!(q.ends(holder_id, 3_600_000, bound, false, &at_sleep), None);
    // Awake past hold_bound -> overheld and ended.
    let at_awake = Reading { awake: Some(bound + 1), ..room(3_600_000 + bound, u64::MAX) };
    assert_eq!(
        q.ends(holder_id, 3_600_000 + bound, bound, false, &at_awake),
        Some(factorium_domain::heavy::Ends::Held)
    );

    // Named resource hold declared for 30 min: sleeping 1 hour does not make it overdue;
    // awake 35 min does.
    let hold_id = Uuid::from_u128(3);
    let wk_id = Uuid::from_u128(4);
    let res_hold = Entry {
        ask: Ask {
            id: hold_id,
            what: "hold of phone".into(),
            resources: vec!["phone".into()],
            asker: Asker::Hold { worker: wk_id, hold_for: 1_800_000, window: None },
            ..Ask::default()
        },
        queued_at: 0,
        queued_awake: Some(0),
        started_at: Some(0),
        started_awake: Some(0),
        ..Entry::default()
    };
    let q = Queue { entries: vec![res_hold], ..Queue::default() };
    let seen = Seen { queue: &q, holders_gone: Vec::new(), given_back_ended: Vec::new() };
    let mut found = Vec::new();
    seen.resources(&Settings::default(), 3_600_000, 300_000, &mut found);
    assert!(found.is_empty(), "sleeping hold is not overdue: {found:?}");
    seen.resources(&Settings::default(), 3_600_000, 2_100_000, &mut found);
    assert_eq!(found.len(), 1, "awake past declared hold is a finding: {found:?}");
    assert_eq!(found[0].key, format!("resource:{hold_id}"));
}

/// When the host sleeps while work is under way, doctor reports it in one
/// finding (`host:sleep`) naming since when and on what power, in place of
/// findings that follow from sleep (such as overdue promotions or stalled
/// queues), while keeping unrelated findings (such as an escalated worker).
/// When no work is under way, or once the host stays awake, `host:sleep` clears.
#[tokio::test]
async fn doctor_reports_host_sleep_with_since_and_power_in_place_of_sleep_derived_findings() {
    let w = World::new();
    w.host.programs.pmset.lock().unwrap().battery("95%");

    // Idle host with no work under way: sleeping raises no `host:sleep` finding.
    w.tick().await;
    w.clock.advance_wall(20 * 60_000);
    w.tick().await;
    assert_eq!(finding_keys(&w.doctor().await), Vec::<String>::new(), "no work under way -> no sleep finding");

    // Stay awake 6 minutes so the idle sleep episode clears before work starts.
    w.clock.advance(6 * 60_000);
    w.tick().await;

    // Start work: one landing that becomes overdue for promotion while sleeping,
    // plus a worker that escalates (unrelated to sleep).
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "x").await;
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    let wk2 = w.worker_on("web", 2).await;
    w.claude_session(wk2["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_escalate(id(&wk2), "need a decision").await.unwrap();

    // Laptop lid closes on battery: sleeps 35 min, wakes briefly (tick runs on wake,
    // stays awake 15 s), then sleeps another 40 min — past promotion_bound + stall_bound.
    let sleep_started = w.app_now();
    w.clock.advance_wall(35 * 60_000);
    w.tick().await;
    w.clock.advance(15_000);
    w.clock.advance_wall(40 * 60_000);
    w.tick().await;

    let d = w.doctor().await;
    let keys = finding_keys(&d);
    assert!(keys.contains(&"host:sleep".to_string()), "expected host:sleep in {keys:?}");
    assert!(!keys.contains(&"unpromoted:web".to_string()), "unpromoted:web should be replaced by host:sleep: {keys:?}");
    let worker_key = format!("worker:{}", wk2["worker"].as_str().unwrap());
    assert!(keys.contains(&worker_key), "unrelated escalation finding must stay: {keys:?}");

    let sleep_found = findings(&d).iter().find(|f| f["key"] == "host:sleep").unwrap();
    let what = sleep_found["what"].as_str().unwrap();
    assert!(what.contains(&utc(sleep_started)), "names since when ({}): {what}", utc(sleep_started));
    assert!(what.contains("75 min asleep"), "accumulated asleep span: {what}");
    assert!(what.contains("on battery (95%)"), "names power source: {what}");
    assert_eq!(sleep_found["key"], json!("host:sleep"));

    // Once the host stays awake for 5+ minutes, `host:sleep` clears.
    w.clock.advance(5 * 60_000);
    w.tick().await;
    let d_awake = w.doctor().await;
    assert!(!finding_keys(&d_awake).contains(&"host:sleep".to_string()), "{d_awake}");

    // Short sleep (< 60 s) when `pmset` is unavailable formats seconds and unknown power.
    w.host.missing.lock().unwrap().push("pmset".into());
    w.clock.advance_wall(30_000);
    w.tick().await;
    let d_short = w.doctor().await;
    let short_what = findings(&d_short).iter().find(|f| f["key"] == "host:sleep").unwrap()["what"].as_str().unwrap();
    assert!(short_what.contains("30 s asleep") && short_what.contains("on unknown power"), "{short_what}");
}

/// A command running in the heavy queue is work under way by itself: with no
/// worker and no round, a sleep over it is said, until it ended.
#[tokio::test]
async fn doctor_reports_a_sleep_over_a_running_command_alone_until_it_ended() {
    let w = World::new();
    w.tick().await;
    w.while_busy(async {
        w.clock.advance_wall(20 * 60_000);
        w.tick().await;
        assert_eq!(w.workers().await, Vec::<serde_json::Value>::new());
        assert_eq!(w.heavy().await.len(), 1, "the command runs, and none waits");
        assert_eq!(w.finding_keys().await, ["host:sleep"]);
    })
    .await;
    assert_eq!(w.finding_keys().await, Vec::<String>::new(), "it ended: nothing is under way");
}

/// A command waiting in the heavy queue is work under way by itself: with no
/// worker and no round, a sleep over it is said.
#[tokio::test]
async fn doctor_reports_a_sleep_over_a_queued_command_alone() {
    let w = World::new();
    forgotten_entry(&w).await;
    w.tick().await;
    w.clock.advance_wall(20 * 60_000);
    w.tick().await;
    assert_eq!(w.workers().await, Vec::<serde_json::Value>::new());
    assert_eq!(w.heavy().await.len(), 1, "the command still waits");
    assert_eq!(w.finding_keys().await, ["host:sleep"]);
}

/// A finding that follows from the sleep is told as the sleep even when
/// nothing else is under way: no worker, no round, nothing queued.
#[tokio::test]
async fn doctor_reports_a_sleep_in_place_of_a_finding_it_caused_alone() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.host.reading.lock().unwrap().memory_free = 5;
    assert!(w.tick().await.held.unwrap().starts_with("memory"));
    w.advance(29);
    w.tick().await;
    w.clock.advance_wall(20 * 60_000);
    w.tick().await;
    assert_eq!(w.finding_keys().await, Vec::<String>::new(), "held 29 min awake: no finding, so no round");
    // Past the 30 min held_for, before a tick could open a round on it.
    w.advance(2);
    assert_eq!(w.finding_keys().await, ["host:sleep"], "in place of `held:memory`");
    // Awake 5 min, the sleep is over: the finding stands as itself.
    w.advance(3);
    assert_eq!(w.finding_keys().await, ["held:memory"]);
}
