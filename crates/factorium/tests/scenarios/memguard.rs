//! The host's memory guard (ADR 0056): a root job of the host's that
//! kills the largest process past its bound on used memory and says so in
//! the host's log. A red run it killed names the kill; doctor shows its run
//! of kills as one finding (ADR 0074); and, with `memory_used_max_mib` set, nothing heavy starts
//! while the host's memory used is past it.

use crate::fixture::WorkerCommands;
use factorium::host::{Clock, Memguard};
use serde_json::json;

use crate::fixture::{CLAUDE, STUCK, World, until_file, worker};

const SWIFT: &str = "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/swift-frontend \
                     -frontend -c /Users/felix/orca/workspaces/imealagent/imealagent-73-1/apps/Account.swift";

/// The guard's line for a kill at `at` (ms, the host in UTC) of `pid`, `mib` large, running `command`, as `log show
/// --style compact` prints it.
fn kill_line(at: i64, pid: u32, mib: u64, command: &str) -> String {
    let t = Memguard::local(at, 0);
    format!(
        "{t}.240 Df logger[70848:7f75647] {t} 总占用 63540 MB > 61440 MB，杀掉最大的员工进程 PID {pid}（felix，{mib} MB）：{command}"
    )
}

/// The host's log holds the guard's kills at each of `at`.
fn logs(w: &World, kills: &[(i64, u32)]) {
    let lines: Vec<String> = kills.iter().map(|&(at, pid)| kill_line(at, pid, 3750, SWIFT)).collect();
    log_lines(w, &lines);
}

fn log_lines(w: &World, lines: &[String]) {
    w.host.programs.log.lock().unwrap().kept =
        format!("Timestamp               Ty Process[PID:TID]\n{}\n", lines.join("\n"));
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
        &Memguard::local(now, 0)[11..]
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
async fn doctor_shows_the_run_of_kills_standing_with_what_it_killed() {
    let w = World::new();
    let now = w.clock.now();
    let (recent, old) = (now - 600_000, now - 2 * 3_600_000);
    logs(&w, &[(old, 111), (recent, 63919)]);
    let d = w.doctor().await;
    let found = d["findings"].as_array().unwrap();
    let kill = found.iter().find(|f| f["key"] == "memguard:kills:swift-frontend");
    let what = kill.unwrap_or_else(|| panic!("no finding for the kill: {found:?}"))["what"].as_str().unwrap();
    assert!(
        what.contains("the host's memory guard killed 1 times since")
            && what.contains("pid 63919 swift-frontend (3750 MB"),
        "{what}"
    );
    assert!(what.contains("imealagent-73-1"), "its command names what ran: {what}");
    assert!(!what.contains("pid 111"), "a kill of a run that ended is not this run's: {what}");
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
    let what = d["findings"].as_array().unwrap().iter().find(|f| f["key"] == "memguard:kills:swift-frontend").unwrap()
        ["what"]
        .to_string();
    assert!(what.contains("run still: [`touch "), "{what}");
}

/// The guard's 50 lines naming one process its kill never ended, 10 s apart, as macOS's XProtect lives through it;
/// a checkout and a kit, so the watch starts.
async fn xprotect(w: &World) {
    w.checkout("web").await;
    w.kit().await;
    let x = "/Library/Apple/System/Library/CoreServices/XProtect.app/Contents/MacOS/XProtectRemediatorPirrit";
    let now = w.clock.now();
    let lines: Vec<String> =
        (0..50).map(|i| kill_line(now - (49 - i) * 10_000, 68717, 2151 + i as u64 * 64, x)).collect();
    log_lines(w, &lines);
}

#[tokio::test]
async fn a_process_the_guard_names_again_is_one_line_whose_kill_did_not_take_and_starts_no_round() {
    let w = World::new();
    xprotect(&w).await;
    let d = w.doctor().await;
    let found: Vec<_> = d["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["key"].as_str().unwrap().starts_with("memguard"))
        .collect();
    assert_eq!(found.len(), 1, "one finding for the run: {found:?}");
    assert_eq!(found[0]["key"], "memguard:kills:XProtectRemediatorPirrit");
    assert_eq!(found[0]["quiet"], true, "it touches nothing of factorium's: {:?}", found[0]);
    let what = found[0]["what"].as_str().unwrap();
    let (first, last) = (&Memguard::local(w.clock.now() - 490_000, 0)[11..], &Memguard::local(w.clock.now(), 0)[11..]);
    assert!(what.contains(&format!("{first} pid 68717 XProtectRemediatorPirrit (2151 MB;")), "its first kill: {what}");
    assert!(
        what.contains(&format!("named 50 times until {last}, to 5287 MB: the guard's kill did not take")),
        "its count, span and size: {what}"
    );

    // The watch keeps it as one episode, and starts no round for it.
    w.watch_session(false);
    for _ in 0..3 {
        w.advance(5);
        let look = w.tick().await.watch.unwrap();
        assert!(look["watch"].is_string(), "the watch is up: {look}");
        assert_eq!((look["episodes"].clone(), look["round"].clone()), (json!(1), json!(null)), "{look}");
    }
}

#[tokio::test]
async fn a_kill_of_a_new_kind_touching_a_heavy_command_opens_a_round() {
    let w = World::new();
    xprotect(&w).await;
    w.watch_session(false);
    w.advance(1); // The heavy command starts after XProtect's last kill: that one touches it not.
    let dir = w.dir.join("held");
    let line = w.holds(&dir);
    let cli = w.run();
    let body = async {
        until_file(&dir.join("started")).await;
        let mut lines: Vec<String> =
            w.host.programs.log.lock().unwrap().kept.lines().skip(1).map(String::from).collect();
        lines.push(kill_line(w.clock.now(), 4242, 3750, SWIFT));
        log_lines(&w, &lines);
        w.advance(5);
        let look = w.tick().await.watch.unwrap();
        std::fs::write(dir.join("release"), "").unwrap();
        look
    };
    let (_, look) = tokio::time::timeout(STUCK, async { tokio::join!(cli.worker_exclusive(None, &dir, &line), body) })
        .await
        .expect("it runs");
    assert_eq!(look["episodes"], 1, "the run's finding, now of two kinds: {look}");
    assert_eq!(look["round"]["episode"], "memguard:kills:XProtectRemediatorPirrit,swift-frontend", "{look}");
}

/// A process of factorium's, `program` in a worktree of web's.
fn ours(program: &str) -> String {
    format!("/usr/bin/{program} /Users/felix/.local/share/factorium-rex/worktrees/web/web-1-1/src/main.rs")
}

/// On 2026-12-15 the guard killed 17 of factorium's processes in 3.5 h, its
/// cause unchanged throughout, and each was a watch round. A run of kills is
/// one finding, its count and list kept on it, and one round; a new round
/// opens only when something changes: a new kind of process killed, the
/// setting `memory_used_max_mib` given, the rate doubled.
#[tokio::test]
async fn a_run_of_kills_is_one_finding_and_one_round_until_something_changes() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.watch_session(false);
    w.app.settings_set(Some("look_every"), Some(60)).await.unwrap();
    let mut lines: Vec<String> = Vec::new();
    let mut rounds: Vec<String> = Vec::new();
    let mut pid = 5000;
    let start = w.clock.now();
    let mut kill = async |w: &World, lines: &mut Vec<String>, rounds: &mut Vec<String>, program: &str| {
        pid += 1;
        w.advance(1);
        lines.push(kill_line(w.clock.now(), pid, 3750, &ours(program)));
        log_lines(w, lines);
        let look = w.tick().await.watch.unwrap();
        if let Some(episode) = look["round"]["episode"].as_str() {
            rounds.push(episode.to_string());
            w.app.watch_report("the owner's to give", None).await.unwrap();
        }
    };
    // Six an hour for 100 min: one round.
    for _ in 0..11 {
        kill(&w, &mut lines, &mut rounds, "swiftc").await;
        w.advance(9);
    }
    assert_eq!(rounds, ["memguard:kills:swiftc"], "one round for the run");
    let d = w.doctor().await;
    let what = d["findings"].as_array().unwrap().iter().find(|f| f["key"] == "memguard:kills:swiftc").unwrap()["what"]
        .as_str()
        .unwrap()
        .to_string();
    let first = &Memguard::local(start + 60_000, 0)[11..];
    assert!(what.contains(&format!("killed 11 times since {first} (6 in the last hour)")), "{what}");
    assert!(what.contains(&format!("{first} pid 5001 swiftc")) && what.contains("pid 5011 swiftc"), "{what}");

    // A new kind of process: a round.
    kill(&w, &mut lines, &mut rounds, "rustc").await;
    assert_eq!(rounds.last().unwrap(), "memguard:kills:rustc,swiftc");
    // The setting given: a round.
    w.app.settings_set(Some("memory_used_max_mib"), Some(61_440)).await.unwrap();
    kill(&w, &mut lines, &mut rounds, "rustc").await;
    assert_eq!(rounds.last().unwrap(), "memguard:kills:rustc,swiftc:bound61440");
    assert_eq!(rounds.len(), 3, "{rounds:?}");
    // The rate doubled, twelve in an hour: a round.
    for _ in 0..8 {
        kill(&w, &mut lines, &mut rounds, "swiftc").await;
    }
    assert_eq!(rounds.last().unwrap(), "memguard:kills:rustc,swiftc:rate2x:bound61440", "{rounds:?}");
    assert_eq!(rounds.len(), 4, "{rounds:?}");
}

#[tokio::test]
async fn a_refused_read_of_the_log_is_said_in_a_red_and_one_finding_not_as_no_kills() {
    let w = World::new();
    w.host.programs.fault("log-refused", true);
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
    w.host.programs.fault("log-refused", false);
    let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
    assert!(!ran["tail"].as_str().unwrap().contains("memory guard"), "{ran}");
    let d = w.doctor().await;
    assert!(
        !d["findings"].as_array().unwrap().iter().any(|f| f["key"].as_str().unwrap().starts_with("memguard")),
        "{d}"
    );
}

/// The log refused is the owner's alone to mend: its episode starts one
/// round, none again while it stands (the watch rounded it three times, to
/// no end, on 2026-12-14), and doctor still shows it, unresolved.
#[tokio::test]
async fn a_refused_read_of_the_log_starts_one_round_and_stays_in_doctor() {
    let w = World::new();
    w.host.programs.fault("log-refused", true);
    w.checkout("web").await;
    w.kit().await;
    w.watch_session(false);
    w.advance(5);
    let look = w.tick().await.watch.unwrap();
    assert_eq!(look["round"]["episode"], "memguard:unread", "{look}");
    w.app.watch_report("the owner's to give", None).await.unwrap();
    for _ in 0..13 {
        w.advance(5);
        let look = w.tick().await.watch.unwrap();
        assert_eq!(look["round"], json!(null), "no round again: {look}");
    }
    let d = w.doctor().await;
    assert!(d["findings"].as_array().unwrap().iter().any(|f| f["key"] == "memguard:unread"), "{d}");
    let unresolved = d["unresolved"].as_array().unwrap();
    assert!(unresolved.iter().any(|u| u["key"] == "memguard:unread" && u["rounds"] == 1), "{d}");
}

/// An owner-only finding that clears and comes back in the same words after
/// its round was reported starts no second round; doctor still shows it in
/// findings and unresolved while it stands, and a red gate still names it.
#[tokio::test]
async fn a_refused_read_that_clears_and_returns_starts_no_second_round_and_stays_in_doctor_and_reds() {
    let w = World::new();
    w.host.programs.fault("log-refused", true);
    w.checkout("web").await;
    w.kit().await;
    w.watch_session(false);
    w.advance(5);
    let look = w.tick().await.watch.unwrap();
    assert_eq!(look["round"]["episode"], "memguard:unread", "{look}");
    w.app.watch_report("the owner's to give", None).await.unwrap();

    // A good read clears the episode.
    w.host.programs.fault("log-refused", false);
    w.advance(5);
    let look = w.tick().await.watch.unwrap();
    assert_eq!((look["episodes"].clone(), look["round"].clone()), (json!(0), json!(null)), "{look}");
    let cleared = w.doctor().await;
    assert!(!cleared["findings"].as_array().unwrap().iter().any(|f| f["key"] == "memguard:unread"), "{cleared}");
    assert_eq!(cleared["unresolved"], json!([]), "{cleared}");

    // Refused again in the same words: no second round, immediately or past round_again.
    w.host.programs.fault("log-refused", true);
    for step in [5, 35] {
        w.advance(step);
        let look = w.tick().await.watch.unwrap();
        assert_eq!((look["episodes"].clone(), look["round"].clone()), (json!(1), json!(null)), "{look}");
    }
    let d = w.doctor().await;
    assert!(d["findings"].as_array().unwrap().iter().any(|f| f["key"] == "memguard:unread"), "{d}");
    let unresolved = d["unresolved"].as_array().unwrap();
    assert!(
        unresolved.iter().any(|u| {
            u["key"] == "memguard:unread" && u["rounds"] == 1 && u["last_report"] == "the owner's to give"
        }),
        "{d}"
    );
    let ran = w.run().worker_exclusive(None, &w.dir, "exit 2").await.unwrap();
    let tail = ran["tail"].as_str().unwrap();
    assert!(
        tail.contains(
            "the host's memory guard's kills could not be read: log: Could not open local log store: Operation not permitted"
        ),
        "{tail}"
    );
}

#[tokio::test]
async fn a_host_with_no_log_program_says_nothing_of_the_guard() {
    let w = World::new();
    w.host.missing.lock().unwrap().push("log".into());
    w.host.programs.fault("log-refused", true);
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
    let ran = tokio::time::timeout(STUCK, w.polled(waiter)).await;
    assert_eq!(ran.expect("it starts under the bound").unwrap()["ok"], true);
}

#[test]
fn kills_reads_local_timestamps_at_a_non_zero_utc_offset() {
    struct Log(String);
    impl factorium::host::Programs for Log {
        fn run(&self, _program: &str, _args: &[&str]) -> factorium::host::Said {
            factorium::host::Said { ok: true, out: self.0.clone(), err: String::new() }
        }
        fn found(&self, program: &str) -> bool {
            program == "log"
        }
    }
    let at = 1_700_000_000_000_i64;
    for offset_min in [480, -300] {
        let t = Memguard::local(at, offset_min);
        let out = format!(
            "Timestamp               Ty Process[PID:TID]\n\
             {t}.240 Df logger[70848:7f75647] {t} 总占用 63540 MB > 61440 MB，杀掉最大的员工进程 PID 63919（felix，3750 MB）：{SWIFT}\n"
        );
        let kills = Memguard(&Log(out)).kills(at - 1_000, at + 1_000, offset_min).unwrap();
        assert_eq!(kills.len(), 1, "offset_min={offset_min}");
        assert_eq!(kills[0].at, at, "offset_min={offset_min}");
        assert_eq!(kills[0].time, &t[11..], "offset_min={offset_min}");
    }
}
