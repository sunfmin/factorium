//! Admission, the heavy-command queue, hot workers, failed sessions, and the
//! disk floor: decided from the host's readings alone.

use crate::fixture::WorkerCommands;
use factorium_host::fork::Alone as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use factorium::host::Proc;
use serde_json::json;

use crate::fixture::{CLAUDE, GIB, STUCK, World, id, until_file, worker};

async fn ready(w: &World) {
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
}

#[tokio::test]
async fn nothing_starts_while_the_host_has_no_room_and_a_long_hold_goes_to_the_watch() {
    let w = World::new();
    ready(&w).await;
    w.host.reading.lock().unwrap().memory_free = 5;
    let t = w.tick().await;
    assert!(t.started.is_none());
    assert!(t.held.unwrap().starts_with("memory"));
    w.advance(29);
    w.tick().await;
    assert_eq!(w.findings().await, Vec::<serde_json::Value>::new(), "not held long yet");
    w.advance(2);
    w.tick().await;
    let found = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(found.contains("admission held") && found.contains("memory"), "{found}");

    w.host.reading.lock().unwrap().memory_free = 60;
    assert!(w.tick().await.started.is_some());
    assert_eq!(w.findings().await, Vec::<serde_json::Value>::new(), "the hold ended");
}

#[tokio::test]
async fn memory_and_disk_each_hold_admission() {
    let w = World::new();
    ready(&w).await;
    w.host.reading.lock().unwrap().memory_free = 5;
    assert!(w.tick().await.held.unwrap().starts_with("memory"));
    *w.host.reading.lock().unwrap() = factorium::host::Reading {
        cpu_over_ms: 0,
        cores: 18,
        cpu_busy: 10,
        load: 0,
        memory_free: 60,
        memory_used_mib: 0,
        disk_free: 5 * GIB,
    };
    assert!(w.tick().await.held.unwrap().starts_with("disk"));
    let used = |mib: u64| w.host.reading.lock().unwrap().memory_used_mib = mib;
    w.host.reading.lock().unwrap().disk_free = 500 * GIB;
    used(63_540);
    assert!(w.tick().await.started.is_some(), "room in both, and no bound on memory used by default: it starts");

    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    used(61_441);
    assert_eq!(w.tick().await.held.unwrap(), "memory: 61441 MiB used, over 61440 MiB");
    used(61_440);
    let t = w.tick().await;
    assert!(t.held.is_none() && t.started.is_some(), "at the bound it starts: {t:?}");
}

#[tokio::test]
async fn one_worker_starts_per_tick_and_none_while_stablehand_keeps_no_order() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    assert!(w.tick().await.held.unwrap().starts_with("kit"));
    w.kit().await;
    assert!(w.tick().await.started.is_some());
    assert_eq!(w.workers().await.len(), 1);
    assert!(w.tick().await.started.is_some());
    assert_eq!(w.workers().await.len(), 2);
}

#[tokio::test]
async fn what_a_worker_runs_in_its_heavy_slot_does_not_count_against_its_share() {
    let w = World::new();
    ready(&w).await;
    w.tick().await;
    // One worker: admission would start the other issue beside its slot's load.
    w.app.issue_wait_for_human("web", 2, "one worker here").await.unwrap();
    let wk = worker(&w.app).await;
    let cores = std::thread::available_parallelism().unwrap().get() as f64;
    let tag = Some(wk["worker"].as_str().unwrap().to_string());
    // The worker's `worker exclusive` is this process; its command runs under it.
    let mutants = Proc {
        pid: 77,
        ppid: std::process::id(),
        cpu: 90.0 * cores,
        rss_kib: 10,
        command: "cargo mutants".into(),
        worker: tag,
        ..Proc::default()
    };
    let dir = w.dir.join("slot");
    let line = &w.holds(&dir);
    let body = async {
        until_file(&dir.join("started")).await;
        *w.host.procs.lock().unwrap() = vec![mutants.clone()];
        w.host.reading.lock().unwrap().cpu_busy = 95;
        w.tick().await;
        w.advance(3);
        w.tick().await;
        assert_eq!(worker(&w.app).await["status"], "working", "its load is the heavy slot's");
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let cli = w.run();
    let ran = async { tokio::join!(cli.worker_exclusive(Some(id(&wk)), &dir, line), body) };
    let (held, ()) = tokio::time::timeout(STUCK, ran).await.expect("the slot's command ends");
    assert_eq!(held.unwrap()["ok"], true);
    // The same load outside the slot is the worker's own.
    w.tick().await;
    w.advance(3);
    w.tick().await;
    let hot = worker(&w.app).await;
    assert!(hot["status"] == "waiting" && hot["why"].as_str().unwrap().starts_with("hot: cpu"), "{hot}");
}

/// A worker's start is no heavy command: the queue bounds what loads the
/// host, so neither its wait nor the CPU nor the load holds a start
/// (docs/adr/0058-admission-holds-a-start-only-on-what-it-takes.md).
#[tokio::test]
async fn a_ready_issue_starts_however_long_a_heavy_command_waits_and_however_busy_the_host() {
    let w = World::new();
    ready(&w).await;
    let cores = std::thread::available_parallelism().unwrap().get() as f64;
    let dir = w.dir.join("slot");
    let line = &w.holds(&dir);
    let (holder, waiter) = (w.run(), w.run());
    let body = async {
        until_file(&dir.join("started")).await;
        // Every core busy, outside any slot, with workers' own processes.
        *w.host.procs.lock().unwrap() =
            vec![Proc { pid: 77, ppid: 1, cpu: 100.0 * cores, worker: Some("x".into()), ..Default::default() }];
        w.host.reading.lock().unwrap().cpu_busy = 100;
        w.host.reading.lock().unwrap().load = 300;
        let mut next = std::pin::pin!(waiter.worker_exclusive(None, &w.dir, "echo next"));
        tokio::select! { _ = &mut next => panic!("it started beside a busy host"), () = w.until_queued("echo next") => {} }
        w.clock.advance(301_000);
        let doctor = w.doctor().await;
        assert!(doctor.get("unstarted").is_none(), "nothing holds the ready issues: {doctor}");
        assert_eq!(doctor["reading"]["cpu_busy"], 100, "the host as it reads: {doctor}");
        let t = w.tick().await;
        assert!(t.started.is_some(), "a worker's start is not heavy: {:?}", t.held);
        std::fs::write(dir.join("release"), "").unwrap();
        w.gone(line).await;
        // With nothing running, the waiter starts whatever the CPU and the load.
        assert_eq!(w.polled(next).await.unwrap()["ok"], true);
    };
    let ran = async { tokio::join!(holder.worker_exclusive(None, &dir, line), body) };
    let (held, ()) = tokio::time::timeout(STUCK, ran).await.expect("both commands end");
    assert_eq!(held.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_worker_s_hot_clock_survives_a_restart_and_stops_once_it_is_back_within_its_share() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let cores = std::thread::available_parallelism().unwrap().get() as f64;
    let tag = Some(wk["worker"].as_str().unwrap().to_string());
    let busy = Proc {
        pid: 77,
        ppid: 1,
        cpu: 60.0 * cores,
        rss_kib: 10,
        command: "cargo build".into(),
        worker: tag,
        ..Proc::default()
    };
    let idle = Proc { cpu: 0.0, ..busy.clone() };
    *w.host.procs.lock().unwrap() = vec![busy.clone()];
    w.host.reading.lock().unwrap().cpu_busy = 95;
    w.tick().await;
    *w.host.procs.lock().unwrap() = vec![idle];
    w.advance(3);
    w.tick().await;
    *w.host.procs.lock().unwrap() = vec![busy];
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "its clock started again when it went over again");
    // The daemon restarts: a new run on the same database keeps the clock.
    let again = w.run();
    w.advance(3);
    again.tick().await.unwrap();
    let hot = worker(&again).await;
    assert!(hot["status"] == "waiting" && hot["why"].as_str().unwrap().starts_with("hot: cpu"), "{hot}");
}

#[tokio::test]
async fn a_heavy_command_runs_with_its_exit_code_and_leaves_the_queue_empty() {
    let w = World::new();
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let dir = w.dir.clone();
    let ok = w.app.worker_exclusive(None, &dir, "echo built").await.unwrap();
    assert_eq!(
        (ok["ok"].clone(), ok["code"].clone()),
        (json!(true), json!(0)),
        "with nothing running it starts, room or not"
    );
    assert!(ok["tail"].as_str().unwrap().contains("built"));
    let bad = w.app.worker_exclusive(None, &dir, "exit 3").await.unwrap();
    assert_eq!(bad["code"], 3);
}

#[tokio::test]
async fn a_working_worker_with_an_open_turn_is_not_silent_and_one_idle_past_the_bound_is() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let cwd = wk["worktree"].as_str().unwrap().to_string();
    let now = (w.app_now() / 1000) as u64;
    w.claude_session(&cwd, true, now);
    w.advance(45);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "its turn is open");
    w.claude_session(&cwd, false, now + 60);
    w.tick().await;
    let silent = w.worker_on("web", 1).await;
    assert!(silent["why"].as_str().unwrap().starts_with("silent"), "{silent}");
}

/// A checkout, a kit and one worker at work; answers its terminal.
async fn one_working(w: &World) -> String {
    w.working(CLAUDE, "a").await["terminal"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_backend_failing_to_answer_is_no_gone_terminal() {
    let w = World::new();
    let terminal = one_working(&w).await;
    *w.host.programs.backend.down.lock().unwrap() = Some("factorium-rex: rex server unreachable".into());
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "nothing is known of its terminal");
    *w.host.programs.backend.down.lock().unwrap() = None;
    w.kill_terminal(&terminal);
    w.tick().await;
    let gone = worker(&w.app).await;
    assert_eq!(gone["why"], "its session's terminal is gone", "the backend says it exited");
    assert_eq!(gone["status"], "waiting", "it waits for the watch");
}

#[tokio::test]
async fn a_terminal_the_backend_no_longer_knows_is_gone() {
    let w = World::new();
    let terminal = one_working(&w).await;
    // The backend restarted: it no longer knows the handle.
    w.host.programs.backend.terminals.lock().unwrap().remove(&terminal);
    w.tick().await;
    let gone = worker(&w.app).await;
    assert_eq!(
        (gone["status"].clone(), gone["why"].clone()),
        (json!("waiting"), json!("its session's terminal is gone"))
    );
}

#[tokio::test]
async fn settings_list_each_with_its_unit_refuse_an_unknown_name_and_bound_in_their_unit() {
    let w = World::new();
    let all = w.app.settings_set(None, None).await.unwrap();
    let all = all.as_array().unwrap();
    let briefing = all.iter().find(|s| s["name"] == "moontractor").unwrap();
    assert_eq!(
        (&briefing["unit"], &briefing["default"], &briefing["value"]),
        (&json!("text"), &json!("off"), &json!("off"))
    );
    assert_eq!(all.len(), 47, "every setting is listed, the text ones among them");
    let unsaid: Vec<_> = all.iter().filter(|s| s["what"].as_str().is_none_or(str::is_empty)).collect();
    assert!(unsaid.is_empty(), "every setting says what it bounds: {unsaid:?}");
    let held = all.iter().find(|s| s["name"] == "held_for").unwrap();
    assert_eq!((&held["unit"], &held["default"], &held["value"]), (&json!("seconds"), &json!(1800), &json!(1800)));
    let cpu = all.iter().find(|s| s["name"] == "cpu_busy_max").unwrap();
    assert_eq!((&cpu["unit"], &cpu["default"]), (&json!("percent"), &json!(90)));

    let gone =
        ["workers_cpu_share", "heavy_settle", "heavy_settle_idle", "load_max", "inbox_quiet"].map(|name| (name, None));
    for (name, value) in [("held_fr", None), ("held_fr", Some(1))].into_iter().chain(gone) {
        let no = w.app.settings_set(Some(name), value).await.unwrap_err();
        assert_eq!(no.code, "no_setting", "no such setting: refused, not a panic");
    }

    // A time set in seconds bounds in seconds; a share in percent.
    ready(&w).await;
    w.app.settings_set(Some("held_for"), Some(120)).await.unwrap();
    w.host.reading.lock().unwrap().memory_free = 10;
    assert!(w.tick().await.started.is_none());
    w.advance(1);
    w.tick().await;
    assert_eq!(w.findings().await, Vec::<serde_json::Value>::new(), "held 60 of 120 seconds");
    w.advance(1);
    w.tick().await;
    let found = w.findings().await[0]["what"].as_str().unwrap().to_string();
    assert!(found.contains("admission held"), "{found}");
    w.app.settings_set(Some("memory_free_min"), Some(10)).await.unwrap();
    assert!(w.tick().await.started.is_some(), "10% is not under 10%");
}

#[tokio::test]
async fn silence_counts_from_the_end_of_the_last_turn() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let cwd = wk["worktree"].as_str().unwrap().to_string();
    w.advance(20);
    let closed = (w.app_now() / 1000) as u64;
    w.claude_session(&cwd, false, closed);
    w.advance(30);
    w.tick().await;
    let it = w.worker_on("web", 1).await;
    assert_eq!(it["status"], "working", "30 minutes since its turn ended: at the bound");
    w.advance(1);
    w.tick().await;
    let silent = w.worker_on("web", 1).await;
    assert!(silent["why"].as_str().unwrap().starts_with("silent for 31 min"), "{silent}");
}

#[tokio::test]
async fn a_worker_whose_heavy_entry_waits_or_runs_is_not_silent_until_the_bound_after_it_ended() {
    let w = World::new();
    // A run that takes longer than the silent bound, within the hold bound.
    w.app.settings_set(Some("hold_bound"), Some(7200)).await.unwrap();
    let wk = w.working(CLAUDE, "a").await;
    let cwd = wk["worktree"].as_str().unwrap().to_string();
    let closed = (w.app_now() / 1000) as u64;
    w.claude_session(&cwd, false, closed);
    let (first, mine) = (w.dir.join("first"), w.dir.join("mutants"));
    let (first_line, line) = (&w.holds(&first), &w.holds(&mine));
    let cli = w.run();
    let queued = async {
        until_file(&first.join("started")).await;
        w.host.reading.lock().unwrap().cpu_busy = 99;
        cli.worker_exclusive(Some(id(&wk)), &mine, line).await
    };
    let body = async {
        until_file(&first.join("started")).await;
        w.until(async || w.heavy().await.iter().any(|e| e["what"] == line.as_str() && e["started_at"].is_null())).await;
        w.tick().await;
        w.advance(20);
        w.tick().await;
        let it = worker(&w.app).await;
        assert_eq!(it["status"], "working", "its own heavy entry waits in the queue: {it}");
        std::fs::write(first.join("release"), "").unwrap();
        w.gone(first_line).await;
        w.poll(1).await;
        until_file(&mine.join("started")).await;
        w.tick().await;
        w.advance(45);
        w.tick().await;
        let it = worker(&w.app).await;
        assert_eq!(it["status"], "working", "its turn ended 65 min ago, its own heavy entry runs: {it}");
        std::fs::write(mine.join("release"), "").unwrap();
    };
    let ran = async { tokio::join!(cli.worker_exclusive(None, &first, first_line), queued, body) };
    let (_, held, ()) = tokio::time::timeout(STUCK, ran).await.expect("the heavy commands end");
    assert_eq!(held.unwrap()["ok"], true);
    // Its silence counts from when its entry ended.
    w.tick().await;
    w.advance(30);
    w.tick().await;
    let it = worker(&w.app).await;
    assert_eq!(it["status"], "working", "30 minutes since its entry ended: at the bound: {it}");
    w.advance(1);
    w.tick().await;
    let silent = worker(&w.app).await;
    assert!(silent["why"].as_str().unwrap().starts_with("silent for 31 min"), "{silent}");
}

#[tokio::test]
async fn a_worker_whose_heavy_entry_runs_past_the_hold_bound_is_silent_the_bound_after() {
    let w = World::new();
    w.app.settings_set(Some("hold_bound"), Some(1800)).await.unwrap();
    let wk = w.working(CLAUDE, "a").await;
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    let mine = w.dir.join("mutants");
    let line = &w.holds(&mine);
    let cli = w.run();
    let body = async {
        until_file(&mine.join("started")).await;
        w.tick().await;
        w.advance(31);
        w.tick().await;
        w.advance(31);
        w.tick().await;
        let it = worker(&w.app).await;
        std::fs::write(mine.join("release"), "").unwrap();
        it
    };
    let ran = async { tokio::join!(cli.worker_exclusive(Some(id(&wk)), &mine, line), body) };
    let (_, it) = tokio::time::timeout(STUCK, ran).await.expect("the heavy command ends");
    let why = it["why"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("silent for 31 min"),
        "its silence counts from when its entry, still running, passed the 30 min hold bound: {it}"
    );
}

#[tokio::test]
async fn a_worker_that_declared_a_wait_is_not_silent_within_it_and_is_past_it_with_what_it_said() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let cwd = wk["worktree"].as_str().unwrap().to_string();
    let closed = (w.app_now() / 1000) as u64;
    w.claude_session(&cwd, false, closed);
    let said = w.app.worker_waiting(id(&wk), "the model weights downloading", 60 * 60_000).await.unwrap();
    assert_eq!(said["minutes"], 60, "{said}");
    let shown = w.app.issue_show("web", 1).await.unwrap();
    let texts: Vec<_> = shown["comments"].as_array().unwrap().iter().map(|c| c["text"].clone()).collect();
    assert!(texts.contains(&json!("waits 60 min for: the model weights downloading")), "{shown}");
    w.advance(30);
    w.tick().await;
    w.advance(1);
    w.tick().await;
    assert_eq!(w.worker_on("web", 1).await["status"], "working", "31 min, within the 60 it declared");
    let doctor = w.doctor().await;
    assert_eq!(doctor["waiting"][0]["why"], "the model weights downloading", "{doctor}");
    w.advance(29);
    w.tick().await;
    assert_eq!(w.worker_on("web", 1).await["status"], "working", "at its bound, not past it");
    w.advance(1);
    assert_eq!(w.doctor().await["waiting"], json!([]), "past it, before the tick that finds it silent");
    w.tick().await;
    let silent = w.worker_on("web", 1).await;
    let why = silent["why"].as_str().unwrap();
    assert!(why.starts_with("silent for 61 min"), "{silent}");
    assert!(why.ends_with("past the 60 min wait it declared for: the model weights downloading"), "{silent}");
    assert_eq!(w.doctor().await["waiting"], json!([]), "it waits for the watch now");
}

#[tokio::test]
async fn a_declared_wait_past_the_cap_is_held_to_two_hours() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let cwd = wk["worktree"].as_str().unwrap().to_string();
    let closed = (w.app_now() / 1000) as u64;
    w.claude_session(&cwd, false, closed);
    let said = w.app.worker_waiting(id(&wk), "a long download", 5 * 60 * 60_000).await.unwrap();
    assert_eq!(said["minutes"], 120, "{said}");
    w.advance(120);
    w.tick().await;
    assert_eq!(w.worker_on("web", 1).await["status"], "working", "at the cap");
    w.advance(1);
    w.tick().await;
    let silent = w.worker_on("web", 1).await;
    assert!(silent["why"].as_str().unwrap().contains("past the 120 min wait it declared"), "{silent}");
    let no = w.app.worker_waiting(id(&wk), "more", 60_000).await.unwrap_err();
    assert_eq!(no.code, "waiting", "a worker waiting for the watch declares nothing");
}

#[tokio::test]
async fn doctor_says_why_nothing_starts_and_what_stablehand_s_pick_answers() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    // 18.5 GiB free under the floor of 20, and memory under its own: each named, in its setting's unit;
    // the CPU, over the queue's limit, is not.
    *w.host.reading.lock().unwrap() = factorium::host::Reading {
        cpu_over_ms: 0,
        cores: 18,
        cpu_busy: 90,
        load: 300,
        memory_free: 5,
        memory_used_mib: 0,
        disk_free: 18 * GIB + GIB / 2,
    };
    assert!(w.tick().await.started.is_none());
    let d = w.doctor().await;
    let unstarted = d["unstarted"].as_array().unwrap();
    assert_eq!(
        unstarted[..2],
        [json!("disk: 18.5 GiB free, under the floor of 20 GiB"), json!("memory: 5% free, under 15%")]
    );
    let kit = unstarted[2].as_str().unwrap();
    assert!(kit.starts_with("kit: stablehand picks none (") && kit.ends_with("(no_order))"), "no order to walk: {d}");
    assert!(w.finding("stablehand").await.is_none(), "an order not kept is no fault of stablehand's: {d}");

    // stablehand walking an order, the host alone holds it.
    w.kit().await;
    let d = w.doctor().await;
    assert_eq!(d["unstarted"], json!(["disk: 18.5 GiB free, under the floor of 20 GiB", "memory: 5% free, under 15%"]));

    // An issue could start: no such field.
    *w.host.reading.lock().unwrap() = factorium::host::Reading {
        cpu_over_ms: 0,
        cores: 18,
        cpu_busy: 10,
        load: 0,
        memory_free: 60,
        memory_used_mib: 0,
        disk_free: 500 * GIB,
    };
    assert!(w.doctor().await.get("unstarted").is_none());
    assert!(w.tick().await.started.is_some());
    // Nothing ready: none either, however full the host.
    w.host.reading.lock().unwrap().memory_free = 5;
    assert!(w.doctor().await.get("unstarted").is_none());
}

#[tokio::test]
async fn a_ready_issue_that_waits_for_a_blocker_is_no_reason() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    let blocker = factorium_domain::issue::Blocker::Here(1);
    w.app
        .issue_add("web", "b", "body", false, &[factorium_domain::issue::Wait::new(blocker, "needs a")])
        .await
        .unwrap();
    w.app.issue_wait_for_human("web", 1, "not yet").await.unwrap();
    assert!(w.doctor().await.get("unstarted").is_none(), "web#2 waits for web#1");
}

/// Each way the host's reading lacks room is its own kind of hold on the
/// heavy queue: what `held` and `by_reason` name it by.
#[test]
fn each_reason_the_reading_gives_is_its_own_kind_of_hold() {
    use factorium_domain::heavy::queue::Held;
    use factorium_domain::start::Reading;
    let room = |host: &Reading| factorium_domain::heavy::Reading { host: *host, ..Default::default() }.room();
    let ok = Reading { cpu_busy: 10, memory_free: 50, disk_free: 500 * GIB, ..Reading::default() };
    let cases = [
        (Reading { disk_free: 0, ..ok }, Held::Disk),
        (Reading { cpu_busy: 99, ..ok }, Held::Cpu),
        (Reading { memory_free: 0, ..ok }, Held::Memory),
    ];
    assert!(room(&ok).is_ok());
    for (r, kind) in cases {
        assert_eq!(room(&r).unwrap_err().0, kind, "{r:?}");
    }
    // Reasons kept before costs were learned are read as those that took their place.
    let kept: Vec<Held> = serde_json::from_value(json!(["settle", "load"])).unwrap();
    assert_eq!(json!(kept), json!(["room", "cpu"]));
}

/// A worker's session as `ps` lists it: the shell that launched it, its
/// engine, a harness's own git shell holding a daemon, a helper the engine
/// keeps, and one background command, `python3 -` in a shell, reading
/// stdin; `busy` says how much CPU time the reader has used. Only the
/// launcher and the engine show the worker's environment: `ps` shows none
/// of a platform binary.
fn session(tag: &str, busy: u64) -> Vec<Proc> {
    session_at(tag, busy, 0)
}

/// [`session`] with `more` added to each pid.
fn session_at(tag: &str, busy: u64, more: u32) -> Vec<Proc> {
    let p = |pid: u32, ppid: u32, command: &str| Proc {
        pid: pid + more,
        ppid: if ppid == 1 { 1 } else { ppid + more },
        command: command.into(),
        worker: (pid <= 101).then(|| tag.into()),
        elapsed_s: 7200,
        stdin: Some("pipe".into()),
        ..Proc::default()
    };
    vec![
        p(100, 1, "/bin/sh -c . secrets.sh && exec claude"),
        p(101, 100, "claude --dangerously-skip-permissions"),
        p(102, 101, "/bin/sh -c exec 3<&0; \"$@\" & watcher=$! sh /usr/bin/git fsmonitor--daemon run"),
        p(103, 102, "/usr/bin/git fsmonitor--daemon run"),
        p(104, 101, "caffeinate -i -t 300"),
        p(105, 101, "/bin/zsh -c source ~/.claude/shell-snapshots/snapshot.sh && eval 'python3 - 2>/dev/null'"),
        Proc { cpu_cs: busy, ..p(106, 105, "python3 -") },
    ]
}

/// While a listing is held, ticks (including the watch's look) still run.
/// The last listing alone cannot show that a background tree held still.
#[tokio::test]
async fn a_slow_process_listing_delays_no_tick_and_each_sample_counts_once() {
    use crate::fixture::{bounded, paused};
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    *w.host.procs.lock().unwrap() = session(wk["worker"].as_str().unwrap(), 5);
    *w.host.slow_procs.lock().unwrap() = true;
    w.tick_alone().await;
    bounded("the first listing", w.app.beside_ended()).await;

    let (hold, starts, end) = paused();
    let reads = Arc::new(AtomicU32::new(0));
    let (next, mut hold) = (reads.clone(), Some(hold));
    *w.host.reading_procs.lock().unwrap() = Some(Box::new(move || {
        next.fetch_add(1, Ordering::Relaxed);
        if let Some(pause) = hold.take() {
            pause();
        }
    }));
    bounded("the tick collecting the first listing", w.tick_alone()).await;
    bounded("the second listing starting", starts).await.unwrap();
    w.advance(31); // Past both the stall and silence bounds.
    let t = bounded("a tick during the second listing", w.tick_alone()).await;
    assert!(t.watch.is_some() && t.seen.is_empty(), "{t:?}");
    assert_eq!(worker(&w.app).await["status"], "working");
    assert!(!w.app.restart_held(false));

    end.send(()).unwrap();
    bounded("the second listing ending", w.app.beside_ended()).await;
    assert_eq!(reads.load(Ordering::Relaxed), 1, "no listing started over the second");
    w.tick_alone().await;
    let stuck = worker(&w.app).await;
    assert!(stuck["why"].as_str().unwrap().starts_with("stuck: "), "{stuck}");
}

#[tokio::test]
async fn an_idle_worker_whose_background_command_gains_no_cpu_is_stuck_before_its_declared_wait_ends() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_waiting(id(&wk), "the model weights downloading", 120 * 60_000).await.unwrap();
    let mut both = session(&tag, 5);
    both.extend(session_at("another-worker", 5, 100));
    *w.host.procs.lock().unwrap() = both;
    w.tick().await;
    w.advance(9);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "9 min still, within the 10 min stall bound");
    w.advance(1);
    w.tick().await;
    let stuck = worker(&w.app).await;
    let why = stuck["why"].as_str().unwrap();
    assert_eq!(stuck["status"], "waiting", "{stuck}");
    assert!(why.starts_with("stuck: its turn closed 10 min ago"), "{why}");
    assert!(why.contains("pid 105 (up 120 min, stdin a pipe): /bin/zsh -c source"), "{why}");
    assert!(why.ends_with("pid 106 (up 120 min, stdin a pipe): python3 -"), "{why}");
    assert!(!why.contains("pid 205 ") && !why.contains("pid 206 "), "another worker's commands are not its: {why}");
    for other in ["pid 100 ", "pid 101 ", "pid 102 ", "pid 103 ", "pid 104 "] {
        assert!(
            !why.contains(other),
            "the engine, its launcher, its helper and the harness's own git shell are not its commands: {why}"
        );
    }
    let found = w.finding(&format!("worker:{}", id(&wk))).await.expect("a finding for the watch's round");
    assert!(found["what"].as_str().unwrap().contains("pid 106 (up 120 min, stdin a pipe): python3 -"), "{found}");
}

#[tokio::test]
async fn an_idle_worker_whose_background_command_gains_cpu_is_not_stuck_and_silent_names_what_is_still() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_waiting(id(&wk), "a long run", 60 * 60_000).await.unwrap();
    // Beside the reader, the shell pipes into a `tail` that only waits.
    let reading = |busy| {
        let mut procs = session(&tag, busy);
        procs.push(Proc { pid: 107, cpu_cs: 1, command: "tail -20".into(), ..procs[6].clone() });
        procs
    };
    for t in 0..6 {
        *w.host.procs.lock().unwrap() = reading(5 + t);
        w.tick().await;
        w.advance(10);
    }
    *w.host.procs.lock().unwrap() = reading(99);
    w.advance(1);
    w.tick().await;
    let silent = worker(&w.app).await;
    let why = silent["why"].as_str().unwrap();
    assert!(why.starts_with("silent for 61 min"), "the reader moved each tick, no early episode: {silent}");
    assert!(
        why.ends_with(
            "its background processes that gained no CPU time for 10 min: pid 107 (up 120 min, stdin a pipe): tail -20"
        ),
        "the shell's tree moves with the reader beneath it; the tail does not: {why}"
    );
}

/// [`session`], its background command `command` reading `stdin`, whose
/// other end is open (`open`) or not.
fn session_reading(tag: &str, command: &str, stdin: &str, open: bool) -> Vec<Proc> {
    let mut procs = session(tag, 5);
    procs[6] = Proc { command: command.into(), stdin: Some(stdin.into()), stdin_open: open, ..procs[6].clone() };
    procs
}

/// A background command whose first line reads a stdin that never closes:
/// a real shell, its stdin a socket held open, as Claude Code's are.
#[tokio::test]
async fn a_stdin_reader_stuck_in_a_worker_s_shell_is_ended_and_its_worker_told_with_no_watch_round() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    let rest = w.dir.join("rest");
    let (_ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut shell = std::process::Command::new("/bin/sh")
        .args(["-c", "cat >/dev/null; echo ran > \"$0\"; exit 0", rest.to_str().unwrap()])
        .stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(theirs)))
        .spawn_alone()
        .unwrap();
    let cat = loop {
        let all = factorium::host::procs::parents();
        if let Some((pid, _)) = all.into_iter().find(|(_, up)| *up == shell.id()) {
            break pid;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let mut procs = session_reading(&tag, "cat", "socket", true);
    (procs[5].pid, procs[6].ppid, procs[6].pid) = (shell.id(), shell.id(), cat);
    *w.host.procs.lock().unwrap() = procs;
    *w.host.real.lock().unwrap() = vec![shell.id(), cat];
    w.tick().await;
    w.advance(9);
    w.tick().await;
    assert!(w.host.terminated.lock().unwrap().is_empty(), "9 min still, within the 10 min stall bound");
    w.advance(1);
    let at = w.app_now();
    w.tick().await;
    assert_eq!(*w.host.terminated.lock().unwrap(), [cat]);
    assert!(shell.wait().unwrap().success());
    assert_eq!(std::fs::read_to_string(&rest).unwrap(), "ran\n", "the rest of its shell ran");

    let said = worker(&w.app).await;
    assert_eq!(said["status"], "working", "no watch round: {said}");
    assert_eq!(w.finding(&format!("worker:{}", id(&wk))).await, None);
    let told = w.app.outbox_of(Some(id(&wk))).await.unwrap().to_string();
    assert!(told.contains(&format!("factorium: ended `cat` (pid {cat})")), "{told}");
    let when = factorium_domain::when::utc(at);
    let issue = w.app.issue_show("web", 1).await.unwrap()["comments"].to_string();
    assert!(issue.contains(&format!("Ended `cat` (pid {cat}) at {when}")), "{issue}");
    let doctor = w.app.doctor().await.unwrap();
    let ended = &doctor["readers_ended"][0];
    assert_eq!((&ended["pid"], &ended["command"], &ended["utc"]), (&json!(cat), &json!("cat"), &json!(when)));
}

#[tokio::test]
async fn a_tree_still_unmoved_a_bound_after_its_reader_was_ended_goes_to_the_watch() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    // The reader takes the signal and stays.
    *w.host.procs.lock().unwrap() = session_reading(&tag, "python3 -", "pipe", true);
    w.tick().await;
    for minutes in [10, 9] {
        w.advance(minutes);
        w.tick().await;
        assert_eq!(worker(&w.app).await["status"], "working");
        assert_eq!(*w.host.terminated.lock().unwrap(), [106], "ended once");
    }
    w.advance(1);
    w.tick().await;
    let stuck = worker(&w.app).await;
    assert_eq!(stuck["status"], "waiting", "{stuck}");
    assert!(stuck["why"].as_str().unwrap().starts_with("stuck: "), "{stuck}");
    assert_eq!(*w.host.terminated.lock().unwrap(), [106], "not signalled again");
}

#[tokio::test]
async fn a_process_given_the_reader_s_pid_before_its_signal_is_let_be() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    *w.host.procs.lock().unwrap() = session_reading(&tag, "cat", "socket", true);
    w.tick().await;
    w.advance(10);
    // The tick judges what it reads first; by its next read the pid is another's, and a
    // reader of someone else's waits beside it.
    let mut reused = session_reading(&tag, "node server.js", "socket", true);
    reused.push(Proc { pid: 900, ppid: 1, command: "cat".into(), ..reused[6].clone() });
    let (host, reads) = (Arc::downgrade(&w.host), AtomicU32::new(0));
    *w.host.reading_procs.lock().unwrap() = Some(Box::new(move || {
        if reads.fetch_add(1, Ordering::Relaxed) == 1 {
            *host.upgrade().unwrap().procs.lock().unwrap() = reused.clone();
        }
    }));
    w.tick().await;
    assert_eq!(w.host.procs.lock().unwrap().len(), 8, "read again before the signal");
    assert!(w.host.terminated.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_stuck_process_that_waits_on_no_open_stdin_is_left_to_the_watch() {
    // The last: `cat script | python3 -`, its script read whole, runs on.
    for (command, stdin, open) in
        [("node server.js", "socket", true), ("cat", "file", false), ("python3 -", "pipe", false)]
    {
        let w = World::new();
        let wk = w.working(CLAUDE, "a").await;
        let tag = wk["worker"].as_str().unwrap().to_string();
        w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
        *w.host.procs.lock().unwrap() = session_reading(&tag, command, stdin, open);
        w.tick().await;
        w.advance(10);
        w.tick().await;
        assert!(w.host.terminated.lock().unwrap().is_empty(), "{command} on a {stdin}");
        assert_eq!(worker(&w.app).await["status"], "waiting", "{command} on a {stdin}");
    }
}

#[test]
fn a_command_reads_stdin_only_when_it_names_no_file() {
    use factorium_domain::health::reads_stdin;
    for command in [
        "cat",
        "/bin/cat -n",
        "cat -",
        "python3 -",
        "/usr/bin/python3.13 -u - arg",
        "/x/Python.app/Contents/MacOS/Python -",
        "grep -qx -x notes.txt",
        "grep -A 3 x",
        "grep -e x",
        "egrep --color=auto x -",
        "tail",
        "tail -n 20",
        "tail -20",
    ] {
        assert!(reads_stdin(command), "{command}");
    }
    for command in [
        "",
        "cat notes.txt",
        "cat - notes.txt",
        "cat --help",
        "python3",
        "python3 run.py -",
        "python3 -c x -",
        "python3 -m x -",
        "pythonic -",
        "grep x notes.txt",
        "grep -e x notes.txt",
        "grep -r x",
        "grep --recursive x",
        "grep",
        "tail -f",
        "tail -n 20 notes.txt",
        "sleep 600",
        "catalog",
    ] {
        assert!(!reads_stdin(command), "{command}");
    }
}

/// As seen of a worker running `slimfit check` under a mutation runner: a
/// background shell waits on its `worker exclusive`, run past the hold
/// bound, whose runner spends none of its own CPU time and works through
/// children a few seconds old. The shell's tree moves,
/// though no long-lived process in it does: it is not stuck.
#[tokio::test]
async fn an_idle_worker_whose_background_command_works_through_short_lived_children_is_not_stuck() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let tag = wk["worker"].as_str().unwrap().to_string();
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    w.app.worker_waiting(id(&wk), "a mutation run", 120 * 60_000).await.unwrap();
    // The shell's `worker exclusive` is this process; the runner is beneath it.
    let exclusive = std::process::id();
    let reading = |t: u32| {
        let mut procs = session(&tag, 5);
        procs.truncate(6);
        let p =
            |pid, ppid, command: &str, cpu_cs| Proc { pid, ppid, command: command.into(), cpu_cs, ..procs[5].clone() };
        procs.extend([
            p(exclusive, 105, "factorium worker exclusive -- slimfit check", 17),
            p(300, exclusive, "turtles", 340),
            Proc { elapsed_s: 4, ..p(1000 + t, 300, "moon test --test-failure-json", 300) },
        ]);
        procs
    };
    let dir = w.dir.join("slot");
    let line = &w.holds(&dir);
    let body = async {
        until_file(&dir.join("started")).await;
        for t in 0..25 {
            *w.host.procs.lock().unwrap() = reading(t);
            w.tick().await;
            w.advance(2);
        }
        let seen = worker(&w.app).await;
        std::fs::write(dir.join("release"), "").unwrap();
        seen
    };
    let cli = w.run();
    let ran = async { tokio::join!(cli.worker_exclusive(Some(id(&wk)), &dir, line), body) };
    let (_, seen) = tokio::time::timeout(STUCK, ran).await.expect("the slot's command ends");
    assert_eq!(
        seen["status"], "working",
        "the shell's tree moved each tick, 50 min, its slot past the hold bound: {seen}"
    );
}
