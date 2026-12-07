//! The host's memory guard (ADR 0056): a root job of the host's that
//! kills the largest process past its bound on used memory and says so in
//! the host's log. A red run it killed names the kill; doctor shows each kill
//! as a finding; and, with `memory_used_max_mib` set, nothing heavy starts
//! while the host's memory used is past it.

use factorium::host::{Clock, memguard};

use crate::fixture::{CLAUDE, STUCK, World, until_file, worker};

/// The guard's line for a kill at `at` (ms, the host in UTC), as `log show --style compact` prints it.
fn kill_line(at: i64, pid: u32) -> String {
    let t = memguard::local(at, 0);
    format!(
        "{t}.240 Df logger[70848:7f75647] {t} 总占用 63540 MB > 61440 MB，杀掉最大的员工进程 PID {pid}（felix，3750 MB）：\
         /Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/swift-frontend -frontend -c \
         /Users/felix/orca/workspaces/imealagent/imealagent-73-1/apps/Account.swift"
    )
}

/// The host's log holds the guard's kills at each of `at`.
fn logs(w: &World, kills: &[(i64, u32)]) {
    let lines: Vec<String> = kills.iter().map(|&(at, pid)| kill_line(at, pid)).collect();
    *w.host.log.lock().unwrap() = format!("Timestamp               Ty Process[PID:TID]\n{}\n", lines.join("\n"));
}

#[tokio::test]
async fn a_red_run_names_each_kill_the_guard_made_as_it_ran_and_none_from_before() {
    let w = World::new();
    let now = w.clock.now();
    logs(&w, &[(now - 3_600_000, 111), (now, 63919)]);
    let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
    let tail = ran["tail"].as_str().unwrap();
    let said = format!(
        "the host's memory guard killed, as this ran: {} pid 63919 swift-frontend (3750 MB; the host 63540 MB used)",
        &memguard::local(now, 0)[11..]
    );
    assert!(tail.contains(&said), "{tail}");
    assert!(!tail.contains("pid 111"), "a kill before the run is not its: {tail}");

    // A green run says nothing of it.
    let green = w.run().worker_exclusive(None, &w.dir, "true").await.unwrap();
    assert!(!green["tail"].as_str().unwrap().contains("memory guard"), "{green}");
}

#[tokio::test]
async fn a_red_landing_names_the_kill_in_its_red() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "factorium.toml", "[gate]\nfast = \"exit 2\"\n").await;
    logs(&w, &[(w.clock.now(), 26488)]);
    let ticks = async {
        let mut t = w.tick_alone().await;
        while t.landed.is_empty() {
            tokio::time::sleep(crate::fixture::LOOK).await;
            t = w.tick_alone().await;
        }
        t
    };
    let t = tokio::time::timeout(STUCK, ticks).await.expect("the gate ends");
    let red = t.landed[0]["red"].as_str().unwrap();
    assert!(
        red.contains("the host's memory guard killed, as this ran:") && red.contains("pid 26488 swift-frontend"),
        "{red}"
    );
}

#[tokio::test]
async fn doctor_shows_each_kill_of_the_last_hour_with_what_it_killed() {
    let w = World::new();
    let now = w.clock.now();
    let (recent, old) = (now - 600_000, now - 2 * 3_600_000);
    logs(&w, &[(old, 111), (recent, 63919)]);
    let d = w.doctor().await;
    let found = d["findings"].as_array().unwrap();
    let kill = found.iter().find(|f| f["key"] == format!("memguard:{recent}:63919"));
    let what = kill.unwrap_or_else(|| panic!("no finding for the kill: {found:?}"))["what"].as_str().unwrap();
    assert!(what.contains("the host's memory guard killed") && what.contains("swift-frontend (3750 MB"), "{what}");
    assert!(what.contains("imealagent-73-1"), "its command names what ran: {what}");
    assert!(!found.iter().any(|f| f["key"] == format!("memguard:{old}:111")), "an old kill is no finding: {found:?}");
    assert!(what.ends_with("run still: []"), "no heavy command ran: {what}");

    // A heavy command that ran at the kill and runs still is named.
    let dir = w.dir.join("held");
    let line = w.holds(&dir);
    let cli = w.run();
    let body = async {
        until_file(&dir.join("started")).await;
        logs(&w, &[(w.clock.now(), 4242)]);
        let d = w.doctor().await;
        std::fs::write(dir.join("release"), "").unwrap();
        d
    };
    let (_, d) = tokio::time::timeout(STUCK, async { tokio::join!(cli.worker_exclusive(None, &dir, &line), body) })
        .await
        .expect("it runs");
    let what = d["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"].as_str().unwrap().ends_with(":4242"))
        .unwrap()["what"]
        .to_string();
    assert!(what.contains("run still: [`touch "), "{what}");
}

#[tokio::test]
async fn a_refused_read_of_the_log_is_said_in_a_red_and_one_finding_not_as_no_kills() {
    let w = World::new();
    *w.host.log_refused.lock().unwrap() = true;
    for _ in 0..2 {
        let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
        let tail = ran["tail"].as_str().unwrap();
        assert!(
            tail.contains("the host's memory guard's kills could not be read: log: Could not open local log store: Operation not permitted"),
            "{tail}"
        );
    }
    let d = w.doctor().await;
    let found = d["findings"].as_array().unwrap();
    let unread: Vec<_> = found.iter().filter(|f| f["key"].as_str().unwrap().starts_with("memguard")).collect();
    assert_eq!(unread.len(), 1, "one finding while it lasts, not one per red: {found:?}");
    assert_eq!(unread[0]["key"], "memguard:unread");
    assert!(unread[0]["what"].as_str().unwrap().contains("Operation not permitted"), "{:?}", unread[0]);

    // Read again, with no kill: nothing said.
    *w.host.log_refused.lock().unwrap() = false;
    let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
    assert!(!ran["tail"].as_str().unwrap().contains("memory guard"), "{ran}");
    let d = w.doctor().await;
    assert!(
        !d["findings"].as_array().unwrap().iter().any(|f| f["key"].as_str().unwrap().starts_with("memguard")),
        "{d}"
    );
}

#[tokio::test]
async fn a_host_with_no_log_program_says_nothing_of_the_guard() {
    let w = World::new();
    w.host.missing.lock().unwrap().push("log".into());
    *w.host.log_refused.lock().unwrap() = true;
    let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
    assert!(!ran["tail"].as_str().unwrap().contains("memory guard"), "{ran}");
    let d = w.doctor().await;
    assert!(
        !d["findings"].as_array().unwrap().iter().any(|f| f["key"].as_str().unwrap().starts_with("memguard")),
        "{d}"
    );
}

#[tokio::test]
async fn past_memory_used_max_no_worker_starts_and_off_by_default() {
    /// A world with one ready issue, its host reading `used` MiB used.
    async fn ready(used: u64) -> World {
        let w = World::new();
        w.checkout("web").await;
        w.kit().await;
        w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
        w.host.reading.lock().unwrap().memory_used_mib = used;
        w
    }
    let off = ready(63_540).await;
    assert_eq!(off.tick().await.held, None, "off by default");
    let w = ready(0).await;
    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    w.host.reading.lock().unwrap().memory_used_mib = 61_441;
    assert_eq!(w.tick().await.held.unwrap(), "memory: 61441 MiB used, over 61440 MiB");
    w.host.reading.lock().unwrap().memory_used_mib = 61_440;
    let t = w.tick().await;
    assert!(t.held.is_none() && t.started.is_some(), "at the bound it starts");
}

#[tokio::test]
async fn past_memory_used_max_no_heavy_command_starts_even_alone() {
    let w = World::new();
    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    w.host.reading.lock().unwrap().memory_used_mib = 61_441;
    let cli = w.run();
    let mut waiter = std::pin::pin!(cli.worker_exclusive(None, &w.dir, "echo ran"));
    let held = async {
        w.until_queued("echo ran").await;
        for _ in 0..3 {
            w.poll(1).await;
        }
    };
    tokio::select! { r = &mut waiter => panic!("it ran past the bound: {r:?}"), _ = held => {} }
    assert_eq!(w.run().heavy_depth().await.unwrap()["running"], 0, "nothing runs");
    w.host.reading.lock().unwrap().memory_used_mib = 61_440;
    let ran = tokio::time::timeout(STUCK, async {
        let (ran, ()) = tokio::join!(waiter, w.poll(1));
        ran
    });
    assert_eq!(ran.await.expect("it starts under the bound").unwrap()["ok"], true);
}
