//! The daemon: a run of failing ticks and a program missing at start are
//! findings; as a launchd service it is installed, and stopped through
//! launchd.

use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use factorium::{Answer, Audience, Session, Tick};
use factorium_domain::daemon::{Daemon, DaemonEvent, Daemons, Probe, Refused, SlowTick, Step, Steps, down, slow};
use factum::Aggregate;

use crate::fixture::{
    BackendCall, CLAUDE, LOOK, NEEDS_NEWER, OPENS, OPENS_ONCE, World, bounded, installing, program, unlinked,
};

#[tokio::test]
async fn ticks_failing_in_a_row_past_the_bound_are_a_finding_and_a_round() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    // Its remote is gone: every start's fetch fails.
    let remote = w.dir.join("remotes/web.git");
    let away = w.dir.join("remotes/away.git");
    std::fs::rename(&remote, &away).unwrap();

    for n in 1..=3 {
        w.advance(5);
        let failed = w.app.tick().await.expect_err("the start cannot fetch");
        assert_eq!(failed.code, "git");
        let found = w.finding("daemon:ticks").await;
        assert_eq!(found.is_some(), n == 3, "tick {n}: {found:?}");
    }
    let found = w.finding("daemon:ticks").await.unwrap();
    assert!(found["what"].as_str().unwrap().contains("last 3 ticks failed: git:"), "{found}");
    w.advance(5);
    w.app.tick().await.unwrap_err();
    let episodes = w.app.watch_next().await.unwrap()["episodes"].clone();
    assert!(episodes.get("daemon:ticks").is_some(), "the watch looked though the tick failed: {episodes}");

    std::fs::rename(&away, &remote).unwrap();
    w.advance(5);
    w.tick().await;
    assert_eq!(w.finding("daemon:ticks").await, None, "a tick that works ends the run");
}

/// A checkout whose origin cannot be read fails its own landing, not the tick: doctor names it,
/// and git's error, from that tick until one that lands it.
#[tokio::test]
async fn a_landing_that_cannot_fetch_is_its_checkouts_finding_and_the_tick_does_its_work() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.done(&wk, "a.txt", "a\n").await;
    let (remote, away) = (w.dir.join("remotes/web.git"), w.dir.join("remotes/away.git"));
    std::fs::rename(&remote, &away).unwrap();
    for _ in 1..=4 {
        w.advance(5);
        w.tick_fetched().await;
        let found = w.finding("failing:web").await.expect("doctor names web");
        let what = found["what"].as_str().unwrap();
        assert!(what.contains("landing: git: git fetch") && what.contains("web.git"), "{what}");
        assert_eq!(what.matches("landing: ").count(), 1, "its error once: {what}");
    }
    assert_eq!(w.finding("daemon:ticks").await, None, "no tick failed");
    std::fs::rename(&away, &remote).unwrap();
    w.advance(5);
    assert_eq!(w.tick().await.landed[0]["landed"], "web#1");
    assert_eq!(w.finding("failing:web").await, None);
}

#[tokio::test]
async fn a_program_missing_at_start_is_a_finding() {
    let w = World::new();
    w.kit().await;
    *w.host.missing.lock().unwrap() = vec!["factorium-rex".into(), "claude".into()];
    let ran = w.app.run(&AtomicBool::new(true), None).await.unwrap();
    assert_eq!(ran["ticks"], 0);
    for program in ["factorium-rex", "claude"] {
        let found = w.finding(&format!("missing:{program}")).await.expect(program);
        assert!(found["what"].as_str().unwrap().contains("on its PATH"), "{found}");
    }
    assert_eq!(w.finding("missing:git").await, None, "git is found");

    w.host.missing.lock().unwrap().clear();
    assert_eq!(w.app.daemon_start().await.unwrap()["missing"], json!([]));
    assert_eq!(w.finding("missing:factorium-rex").await, None, "a start that finds it clears it");
}

/// Homebrew has the backend unlinked as it installs it: neither a daemon that starts then, nor the
/// ticks whose line moves miss it, makes a finding of it, until it stays missing.
#[tokio::test]
async fn the_backend_missing_as_brew_installs_it_is_a_finding_only_once_it_stays_missing() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    w.done(&wk, "a", "a").await;
    unlinked(&w.dir, "factorium-rex");
    let _lock = installing(&w.dir, "factorium-rex");
    w.host.missing.lock().unwrap().push("factorium-rex".into());
    assert_eq!(w.app.daemon_start().await.unwrap()["missing"], json!([]));
    let mut missed = 0;
    while w.finding("failing:web").await.is_none() {
        missed += w.tick_alone().await.failed.len().min(1);
        assert!(missed < 20, "never a finding");
    }
    assert_eq!(missed, 11, "found only past its tries");
}

#[tokio::test]
async fn the_service_is_installed_for_launchd_and_stop_unloads_it() {
    let w = World::new();
    assert_eq!(w.app.stop().await.unwrap()["stopped"], false);
    let installed = w.app.service_install(None).unwrap();
    assert_eq!(installed["session"], "background", "{installed}");
    let file = std::path::PathBuf::from(installed["installed"].as_str().unwrap());
    assert!(file.starts_with(w.dir.join("home/Library/LaunchAgents")), "{}", file.display());
    let plist = std::fs::read_to_string(&file).unwrap();
    assert!(plist.contains(&format!("<string>{}</string>", w.db.display())), "its database: {plist}");
    assert!(w.host.loaded() && !w.host.loaded_in("gui"), "loaded in user/<uid> alone");

    // Installed again: the loaded one is replaced, and one a desktop login
    // loaded into the GUI domain goes.
    let gui = w.host.service_target("gui");
    w.host.programs.launchd.lock().unwrap().service.push(gui.clone());
    let again = w.app.service_install(None).unwrap();
    assert_eq!(again["session"], "background", "{again}");
    assert!(w.host.loaded());
    assert!(!w.host.loaded_in("gui"), "no second daemon in gui/<uid>");

    let stopped = w.app.stop().await.unwrap();
    assert_eq!(stopped["service"], "com.github.sunfmin.factorium", "{stopped}");
    // Loaded, stopped and installed in this user's own domain.
    let ran = w.host.ran.lock().unwrap().clone();
    let user = w.host.service_target("user");
    let domain = user.rsplit_once('/').unwrap().0.to_string();
    for (call, named) in [("print", &user), ("bootout", &user), ("bootstrap", &domain)] {
        let line = format!("launchctl {call} {named}");
        assert!(ran.iter().any(|r| r.starts_with(&line)), "{line}: {ran:?}");
    }
    assert!(!w.host.loaded(), "launchd will not start it again");

    w.app.service_install(None).unwrap();
    w.app.service_remove().unwrap();
    assert!(!file.exists() && !w.host.loaded());
}

#[tokio::test]
async fn the_service_supports_the_login_session_switching_hand_edited_plists_and_absent_gui() {
    let w = World::new();
    let user = w.host.service_target("user");
    let gui = w.host.service_target("gui");

    // Install into the login session: writes Aqua, bootstraps gui/<uid>, user/<uid> holds none.
    let installed = w.app.service_install(Some(Session::Login)).unwrap();
    assert_eq!(installed["session"], "login", "{installed}");
    let file = std::path::PathBuf::from(installed["installed"].as_str().unwrap());
    let plist = std::fs::read_to_string(&file).unwrap();
    assert!(plist.contains("<string>Aqua</string>"), "{plist}");
    assert!(w.host.loaded_in("gui") && !w.host.loaded_in("user"), "gui/<uid> alone");
    assert_eq!(w.app.service_show(None).unwrap()["session"], "login");
    assert_eq!(w.app.service_show(Some(Session::Background)).unwrap()["session"], "background");

    // Doctor's no-daemon finding names gui/<uid> when loaded there.
    let doctor = w.app.diagnose(Audience::Operator { probe_daemon: true }).await.unwrap();
    let fix = doctor["findings"][0]["fix"].as_str().unwrap();
    assert!(fix.contains(&format!("`launchctl print {gui}`")), "{fix}");

    // Plain install over a running login service (live daemon pid) is not refused and stays login.
    std::fs::write(w.data().pid(), std::process::id().to_string()).unwrap();
    let kept = w.app.service_install(None).unwrap();
    assert_eq!(kept["session"], "login", "{kept}");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![gui.clone()]);

    // Switch login -> background: boots out gui/<uid> before bootstrapping user/<uid>, one domain only.
    w.host.ran.lock().unwrap().clear();
    let switched = w.app.service_install(Some(Session::Background)).unwrap();
    assert_eq!(switched["session"], "background", "{switched}");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![user.clone()]);
    let ran = w.host.ran.lock().unwrap().clone();
    let bootout = ran.iter().position(|r| r == &format!("launchctl bootout {gui}")).unwrap();
    let bootstrap = ran.iter().position(|r| r.starts_with("launchctl bootstrap user/")).unwrap();
    assert!(bootout < bootstrap, "old domain booted out first: {ran:?}");

    // Plain install over a running background service is not refused and stays background.
    let kept_bg = w.app.service_install(None).unwrap();
    assert_eq!(kept_bg["session"], "background", "{kept_bg}");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![user.clone()]);

    // Doctor's no-daemon finding names user/<uid> when loaded there.
    let _ = std::fs::remove_file(w.data().pid());
    let doctor = w.app.diagnose(Audience::Operator { probe_daemon: true }).await.unwrap();
    let fix = doctor["findings"][0]["fix"].as_str().unwrap();
    assert!(fix.contains(&format!("`launchctl print {user}`")), "{fix}");

    // Installing --session login with no desktop login refuses naming the cause and leaves background running.
    w.host.programs.launchd.lock().unwrap().no_gui = true;
    let e = w.app.service_install(Some(Session::Login)).unwrap_err();
    assert_eq!(e.code, "launchctl", "{e}");
    assert!(e.message.contains("no desktop login") && e.message.contains("gui/"), "{e}");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![user.clone()]);
    w.host.programs.launchd.lock().unwrap().no_gui = false;

    // Switch background -> login: boots out user/<uid> before bootstrapping gui/<uid>.
    w.host.ran.lock().unwrap().clear();
    let back = w.app.service_install(Some(Session::Login)).unwrap();
    assert_eq!(back["session"], "login", "{back}");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![gui.clone()]);
    let ran = w.host.ran.lock().unwrap().clone();
    let bootout = ran.iter().position(|r| r == &format!("launchctl bootout {user}")).unwrap();
    let bootstrap = ran.iter().position(|r| r.starts_with("launchctl bootstrap gui/")).unwrap();
    assert!(bootout < bootstrap, "old domain booted out first: {ran:?}");

    // Stop on a login service unloads gui/<uid>; revive does not reload it; install brings it back.
    let stopped = w.app.stop().await.unwrap();
    assert_eq!(stopped["stopped"], true);
    assert_eq!(stopped["service"], "com.github.sunfmin.factorium");
    assert!(!w.host.loaded_in("gui") && !w.host.loaded_in("user"));
    assert_eq!(w.app.service_revive().unwrap(), None, "stopped on purpose");
    let revived = w.app.service_install(None).unwrap();
    assert_eq!(revived["session"], "login");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![gui.clone()]);

    // Login installed, unloaded, and gui/<uid> absent: revive does not load in user/<uid> and names the cause.
    w.host.programs.launchd.lock().unwrap().service.clear();
    w.host.programs.launchd.lock().unwrap().no_gui = true;
    w.host.ran.lock().unwrap().clear();
    let e = w.app.service_revive().unwrap_err();
    assert_eq!(e.code, "launchctl", "{e}");
    assert!(e.message.contains("no desktop login") && e.message.contains("gui/"), "{e}");
    assert!(!w.host.loaded_in("user") && !w.host.loaded_in("gui"));
    let ran = w.host.ran.lock().unwrap().clone();
    assert!(!ran.iter().any(|r| r.starts_with("launchctl bootstrap user/")), "never loads user/<uid>: {ran:?}");
    w.host.programs.launchd.lock().unwrap().no_gui = false;

    // Hand-edited plist (LimitLoadToSessionType removed): treated as login by show, revive, install, stop, remove.
    let edited = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n", "");
    assert!(!edited.contains("<key>LimitLoadToSessionType</key>"));
    std::fs::write(&file, &edited).unwrap();
    assert_eq!(w.app.service_show(None).unwrap()["session"], "login");
    assert_eq!(w.app.service_revive().unwrap(), Some(gui.clone()));
    assert!(w.host.loaded_in("gui") && !w.host.loaded_in("user"));
    std::fs::write(w.data().pid(), std::process::id().to_string()).unwrap();
    let reinstalled = w.app.service_install(None).unwrap();
    assert_eq!(reinstalled["session"], "login");
    assert_eq!(w.host.programs.launchd.lock().unwrap().service, vec![gui.clone()]);
    std::fs::write(&file, &edited).unwrap();
    let stopped = w.app.stop().await.unwrap();
    assert_eq!(stopped["service"], "com.github.sunfmin.factorium");
    assert!(!w.host.loaded_in("gui"));
    // Load it again as a hand-edited login agent and remove it: nothing loaded and file gone.
    let _ = std::fs::remove_file(w.data().stopped());
    let _ = std::fs::remove_file(w.data().pid());
    assert_eq!(w.app.service_revive().unwrap(), Some(gui.clone()));
    let removed = w.app.service_remove().unwrap();
    assert_eq!(removed["removed"], true);
    assert!(!file.exists() && !w.host.loaded_in("gui") && !w.host.loaded_in("user"));

    // With no service loaded and a daemon running by hand, install is still refused `running`.
    std::fs::write(w.data().pid(), std::process::id().to_string()).unwrap();
    let e = w.app.service_install(None).unwrap_err();
    assert_eq!(e.code, "running", "{e}");
}

/// A boot loads no Background agent from ~/Library/LaunchAgents, at boot or
/// at a login (factorium#287): a command run with the agent installed,
/// launchd not holding it and no daemon running loads it again, unless
/// `factorium stop` stopped it; `service install` undoes that stop.
#[tokio::test]
async fn a_command_loads_the_installed_service_launchd_lost_unless_it_was_stopped() {
    let w = World::new();
    assert_eq!(w.app.service_revive().unwrap(), None, "none installed: nothing to load");
    w.app.service_install(None).unwrap();
    assert_eq!(w.app.service_revive().unwrap(), None, "loaded: nothing to load");

    w.host.programs.launchd.lock().unwrap().service.clear(); // the machine rebooted
    let user = w.host.service_target("user");
    assert_eq!(w.app.service_revive().unwrap(), Some(user.clone()));
    assert!(w.host.loaded(), "loaded again");

    w.app.stop().await.unwrap();
    assert_eq!(w.app.service_revive().unwrap(), None, "stopped on purpose");
    assert!(!w.host.loaded());
    w.host.programs.launchd.lock().unwrap().service.clear();
    assert_eq!(w.app.service_revive().unwrap(), None, "stopped, and rebooted since");

    w.app.service_install(None).unwrap();
    w.host.programs.launchd.lock().unwrap().service.clear();
    assert_eq!(w.app.service_revive().unwrap(), Some(user), "install undid the stop");

    w.host.programs.launchd.lock().unwrap().service.clear();
    w.host.missing.lock().unwrap().push("launchctl".into());
    let e = w.app.service_revive().unwrap_err();
    assert_eq!(e.code, "launchctl", "{e}");
}

/// launchd refuses the bootstrap once `service install` wrote the agent's
/// new file and booted out the loaded one (`bootstrap-refused`): the install
/// is refused with launchctl's words, the new file stays, nothing is
/// loaded, and the next command loads that file once launchd takes it.
#[test]
fn an_install_whose_bootstrap_launchd_refuses_keeps_the_new_file_and_a_command_loads_it() {
    let w = World::new();
    w.app.service_install(None).unwrap();
    let file = w.dir.join("home/Library/LaunchAgents/com.github.sunfmin.factorium.plist");
    std::fs::write(&file, "an older definition").unwrap();

    w.host.programs.fault("bootstrap-refused", true);
    let e = w.app.service_install(None).unwrap_err();
    assert_eq!(e.code, "launchctl", "{e}");
    assert!(e.message.contains("Input/output error"), "launchctl's words: {e}");
    assert!(!w.host.loaded(), "the old one booted out, the new one not loaded");
    let plist = std::fs::read_to_string(&file).unwrap();
    assert!(plist.contains(&format!("<string>{}</string>", w.db.display())), "the new definition: {plist}");
    assert!(w.app.service_revive().is_err(), "launchd still refuses it");

    w.host.programs.fault("bootstrap-refused", false);
    assert_eq!(w.app.service_revive().unwrap(), Some(w.host.service_target("user")));
    assert!(w.host.loaded(), "loaded from the file the install wrote");
}

#[test]
fn install_bootstraps_once_launchd_has_dropped_the_agent_it_booted_out() {
    let w = World::new();
    w.app.service_install(None).unwrap();
    // launchd still finds the booted-out agent for three prints.
    w.host.programs.launchd.lock().unwrap().lingers = 3;
    w.pass_waits();
    let start = w.app_now();
    w.host.ran.lock().unwrap().clear();
    w.app.service_install(None).unwrap();
    assert!(w.host.loaded(), "loaded again");
    let ran = w.host.ran.lock().unwrap().clone();
    let at = |call: &str| ran.iter().position(|r| r.starts_with(call)).unwrap();
    let bootstraps = ran.iter().filter(|r| r.starts_with("launchctl bootstrap")).count();
    assert_eq!(bootstraps, 1, "{ran:?}");
    let user = w.host.service_target("user");
    let after = &ran[at("launchctl bootout")..at("launchctl bootstrap")];
    let prints = after.iter().filter(|r| **r == format!("launchctl print {user}")).count();
    assert_eq!(prints, 4, "three that find it, one that does not: {ran:?}");
    assert_eq!(w.app_now() - start, 300, "three tenths before launchd drops it");
}

#[test]
fn install_fails_naming_the_agent_launchd_never_drops_and_does_not_bootstrap() {
    let w = World::new();
    w.app.service_install(None).unwrap();
    w.host.programs.launchd.lock().unwrap().lingers = usize::MAX;
    w.pass_waits();
    let start = w.app_now();
    w.host.ran.lock().unwrap().clear();
    let e = w.app.service_install(None).unwrap_err();
    let user = w.host.service_target("user");
    assert_eq!(e.code, "launchctl", "{e}");
    assert!(e.message.contains(&user), "names the job: {e}");
    assert!(e.message.contains(" 10 s "), "names the bound: {e}");
    let ran = w.host.ran.lock().unwrap().clone();
    assert!(!ran.iter().any(|r| r.starts_with("launchctl bootstrap")), "{ran:?}");
    assert_eq!(w.app_now() - start, 10_000, "within the bound");
}

#[test]
fn the_service_runs_homebrews_link_not_the_versioned_keg() {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium");
    let plist = w.app.service_show(None).unwrap()["plist"].as_str().unwrap().to_string();
    assert!(plist.contains(&format!("<string>{}</string>", link.display())), "the opt link: {plist}");
    assert!(!plist.contains("Cellar"), "{plist}");
}

#[tokio::test]
async fn a_program_of_a_command_stablehand_keeps_is_missing_at_start() {
    let w = World::new();
    w.kit_of(&["claude-code=claude", "codex=codex --x"]).await;
    *w.host.missing.lock().unwrap() = vec!["codex".into()];
    assert_eq!(w.app.daemon_start().await.unwrap()["missing"], json!(["codex"]));
}

#[tokio::test]
async fn a_daemon_that_restarted_as_its_own_pid_is_no_other_daemon() {
    let w = World::new();
    // A daemon that runs a newly installed binary keeps its pid, and its file.
    std::fs::write(w.data().pid(), std::process::id().to_string()).unwrap();
    let ran = w.app.run(&AtomicBool::new(true), None).await.unwrap();
    assert_eq!(ran, json!({ "stopped": true, "ticks": 0 }));
}

/// Zombie children of the daemon, past a few, are a finding: each is a child
/// it started and never reaped, holding a pid for as long as it runs.
#[tokio::test]
async fn a_daemon_with_more_than_a_few_zombie_children_is_a_finding() {
    let w = World::new();
    let daemon = std::process::id();
    std::fs::write(w.data().pid(), daemon.to_string()).unwrap();
    let child = |pid: u32, ppid: u32, zombie: bool| factorium_host::Proc { pid, ppid, zombie, ..Default::default() };
    // Its children running, and zombies of another parent, are none of its.
    let mut procs = vec![child(10, daemon, false), child(11, 4242, true), child(12, 4242, true)];
    procs.extend((20..23).map(|pid| child(pid, daemon, true)));
    *w.host.procs.lock().unwrap() = procs;
    assert_eq!(w.finding("daemon:zombies").await, None, "3 is a few");
    w.host.procs.lock().unwrap().push(child(23, daemon, true));
    let found = w.finding("daemon:zombies").await.expect("4 zombies of the daemon are a finding");
    assert!(found["what"].as_str().unwrap().contains("4 zombie children"), "{found}");
}

/// The pid file, locked as a daemon locks it while it runs, saying `said`.
/// A scenario beside this one forks the test process to start a step, and
/// until that child execs it holds a copy of each open file, with the lock
/// of one just dropped: the lock is taken once that copy is gone.
async fn held_saying(pid: &std::path::Path, said: &str) -> std::fs::File {
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(pid).unwrap();
    let taken = async {
        while let Err(e) = f.try_lock() {
            assert!(matches!(e, std::fs::TryLockError::WouldBlock), "{e}");
            tokio::time::sleep(LOOK).await;
        }
    };
    bounded("the pid file's lock", taken).await;
    std::fs::write(pid, said).unwrap();
    f
}

#[tokio::test]
async fn a_second_daemon_is_refused_while_the_first_holds_the_lock_whatever_its_file_says() {
    let w = World::new();
    let pid = w.data().pid();
    // Its pid not yet written, or a pid no process has (macOS gives at most 99998).
    for said in ["", "999999"] {
        let held = held_saying(&pid, said).await;
        let e = w.app.run(&AtomicBool::new(true), None).await.unwrap_err();
        assert_eq!(e.code, "running", "{said:?}: {e}");
        assert!(e.message.starts_with("a daemon runs already, a daemon holds "), "{said:?}: {e}");
        assert_eq!(std::fs::read_to_string(&pid).unwrap(), said, "the refused one leaves its file");
        drop(held);
    }
    // Once the holder ends, however it ends, the next one runs: refused only
    // while a fork beside it holds the dropped lock (see `held_saying`).
    let runs = async {
        loop {
            match w.app.run(&AtomicBool::new(true), None).await {
                Err(e) if e.code == "running" => tokio::time::sleep(LOOK).await,
                ran => return ran,
            }
        }
    };
    assert_eq!(bounded("a run once the holder ended", runs).await.unwrap(), json!({ "stopped": true, "ticks": 0 }));
    assert!(!pid.exists());
}

#[tokio::test]
async fn two_daemons_started_together_one_runs_the_other_is_refused() {
    let w = World::new();
    w.app.settings_set(Some("tick_every"), Some(600)).await.unwrap();
    let stop = AtomicBool::new(false);
    let second = async {
        // The first ticked, and waits for its next tick, holding its lock.
        w.until(async || w.clock.asleep() == 1).await;
        let refused = w.app.run(&AtomicBool::new(true), None).await;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        w.advance(10);
        refused
    };
    let (first, second) =
        tokio::time::timeout(crate::fixture::STUCK, async { tokio::join!(w.app.run(&stop, None), second) })
            .await
            .expect("the first one stops");
    let e = second.unwrap_err();
    assert_eq!(e.code, "running");
    assert_eq!(e.message, format!("a daemon runs already, as pid {}", std::process::id()));
    assert_eq!(first.unwrap()["stopped"], true);
}

#[tokio::test]
async fn a_run_ended_by_its_stop_flag_answers_its_ticks() {
    let w = World::new();
    w.app.settings_set(Some("tick_every"), Some(1)).await.unwrap();
    // Stopped during its first tick: it waits for no next one.
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let during = stop.clone();
    let stopping = move || during.store(true, std::sync::atomic::Ordering::Relaxed);
    *w.host.reading_procs.lock().unwrap() = Some(Box::new(stopping));
    assert_eq!(w.app.run(&stop, None).await.unwrap()["ticks"], 1);
}

/// The daemon waits between ticks on the app's clock: the next tick comes
/// when the clock is moved past it, in no real time.
#[tokio::test]
async fn the_daemon_waits_between_ticks_on_the_apps_clock() {
    use factorium::host::Clock;
    let w = World::new();
    w.app.settings_set(Some("tick_every"), Some(600)).await.unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    // Stopped during the tick that comes once the clock passed its wait.
    let (during, clock) = (stop.clone(), w.clock.clone());
    let next = w.app_now() + 600_000;
    let stopping = move || {
        if clock.now() >= next {
            during.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    *w.host.reading_procs.lock().unwrap() = Some(Box::new(stopping));
    let moves = async {
        // Its first tick done, it waits, asleep on the clock.
        w.until(async || w.clock.asleep() == 1).await;
        w.advance(10);
    };
    let (ran, ()) = tokio::time::timeout(crate::fixture::STUCK, async { tokio::join!(w.app.run(&stop, None), moves) })
        .await
        .expect("the clock moved, it ticks");
    assert_eq!(ran.unwrap()["ticks"], 2);
}

/// A daemon whose binary Homebrew has since replaced execs the new one
/// between ticks; if that cannot run, it goes on as it is.
#[tokio::test]
async fn a_daemon_that_cannot_exec_the_binary_homebrew_links_now_goes_on() {
    let w = World::new();
    w.app.settings_set(Some("tick_every"), Some(1)).await.unwrap();
    w.running_as(&w.app, "factorium");
    // Homebrew links a newer one since, which opens the database, then may not be run.
    w.links_newer("factorium", OPENS_ONCE);
    swaps(&w.app).await;
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let during = stop.clone();
    let stopping = move || during.store(true, std::sync::atomic::Ordering::Relaxed);
    *w.host.reading_procs.lock().unwrap() = Some(Box::new(stopping));
    assert_eq!(w.app.run(&stop, None).await.unwrap(), json!({ "stopped": true, "ticks": 1 }));
}

/// The restart `app`'s ticks ask for, once the proof the first started
/// beside them (factorium#241) passed.
async fn swaps(app: &factorium::App) -> String {
    let begun = std::time::Instant::now();
    loop {
        if let Some(restart) = app.tick().await.unwrap().restart {
            return restart;
        }
        assert!(begun.elapsed() < crate::fixture::STUCK, "the proof ends");
        tokio::time::sleep(crate::fixture::LOOK).await;
    }
}

/// Homebrew links `version` of the formula `factorium` (the `running_as`
/// one): answers its binary, canonical.
pub(crate) fn link(w: &World, version: &str) -> std::path::PathBuf {
    let bin = w.dir.join("brew/Cellar/factorium").join(version).join("bin");
    program(&bin.join("factorium"), &binary(version));
    let opt = w.dir.join("brew/opt/factorium");
    std::fs::remove_file(&opt).unwrap();
    std::os::unix::fs::symlink(bin.parent().unwrap(), &opt).unwrap();
    bin.join("factorium").canonicalize().unwrap()
}

/// A binary of `version` that opens the database.
fn binary(version: &str) -> String {
    format!("{OPENS}# {version}\n")
}

/// The binary kept to go back to: its version, and what it holds.
fn kept(w: &World) -> Vec<(String, String)> {
    let Ok(versions) = std::fs::read_dir(w.data().binary()) else { return Vec::new() };
    let binary = |v: &std::path::Path| std::fs::read_to_string(v.join("bin/factorium")).unwrap();
    versions.flatten().map(|v| (v.file_name().to_string_lossy().into_owned(), binary(&v.path()))).collect()
}

/// The new binary's store cannot read the database (0.1.42 on 2026-11-20):
/// the events are not where it looks.
fn unreadable(w: &World, unreadable: bool) {
    let (from, to) = if unreadable { ("events", "events_away") } else { ("events_away", "events") };
    w.migrate(&format!("ALTER TABLE {from} RENAME TO {to}"));
}

#[tokio::test]
async fn a_new_binary_whose_ticks_all_fail_goes_back_to_the_kept_one() {
    let w = World::new();
    let link0 = w.running_as(&w.app, "factorium");
    assert!(kept(&w).is_empty(), "nothing is kept before a tick goes well");
    assert_eq!(w.tick().await.restart, None);
    assert_eq!(kept(&w), [("0.0.9".into(), OPENS.into())], "the first good tick keeps it");
    let new = link(&w, "0.1.0");
    assert_eq!(swaps(&w.app).await, link0.to_string_lossy());

    // The swapped-in binary, as the same pid: it cannot read the database.
    let swapped = w.run();
    swapped.runs_as(&new);
    unreadable(&w, true);
    for n in 1..=3 {
        w.advance(5);
        swapped.tick().await.expect_err("its store cannot read the database");
        assert_eq!(swapped.fallback().is_some(), n == 3, "tick {n}");
    }
    let back = swapped.fallback().unwrap();
    assert!(back.starts_with(w.data().binary().canonicalize().unwrap()), "{}", back.display());
    assert_eq!(kept(&w), [("0.0.9".into(), OPENS.into())], "a binary that never ticked well is not kept");

    // The kept binary, exec'd as the same pid, reads it.
    unreadable(&w, false);
    let old = w.run();
    old.runs_as(&back);
    w.advance(5);
    assert_eq!(old.tick().await.unwrap().restart, None, "not to 0.1.0 again while the link names it");
    let found = w.finding("daemon:rollback").await.expect("the rollback is a finding");
    let what = found["what"].as_str().unwrap();
    assert!(what.contains("from factorium 0.1.0 to 0.0.9") && what.contains("events"), "{what}");
    w.advance(5);
    assert_eq!(old.tick().await.unwrap().restart, None);
    assert!(w.finding("daemon:rollback").await.is_some(), "the kept binary does not end it");
    let episodes = w.app.watch_next().await.unwrap()["episodes"].clone();
    assert!(episodes.get("daemon:rollback").is_some(), "the next look's episode: {episodes}");

    // A newer one linked: the kept binary swaps to it, whose good first tick ends the rollback.
    let newer = link(&w, "0.1.1");
    w.advance(5);
    assert_eq!(swaps(&old).await, link0.to_string_lossy());
    let swapped = w.run();
    swapped.runs_as(&newer);
    w.advance(5);
    swapped.tick().await.unwrap();
    assert_eq!(w.finding("daemon:rollback").await, None);
    assert_eq!(kept(&w), [("0.1.1".into(), binary("0.1.1"))], "the one to go back to, alone");
    // Its ticks failing later go back to nothing: it is the kept one's version.
    unreadable(&w, true);
    for _ in 1..=4 {
        w.advance(5);
        swapped.tick().await.unwrap_err();
    }
    assert_eq!(swapped.fallback(), None);
}

/// v0.1.83 linked, a CLI call of it wrote `DecidedNumbered` before the
/// daemon, on 0.1.82, swapped; its store could not read it, so every tick
/// failed, and the swap, a step of the tick, never came (factorium#252).
/// A failed tick still swaps once the linked binary is proven.
#[tokio::test]
async fn a_daemon_whose_ticks_fail_on_an_event_a_newer_binary_wrote_still_swaps_to_it() {
    let w = World::new();
    let link0 = w.running_as(&w.app, "factorium");
    w.checkout("web").await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    assert_eq!(w.tick().await.restart, None);
    // The newer binary linked, and one of its CLI calls writes first.
    link(&w, "0.1.0");
    w.an_event_a_newer_binary_wrote("FromANewerVersion");
    let begun = std::time::Instant::now();
    let restart = loop {
        w.advance(5);
        let ticked = w.app.tick().await;
        let why = ticked.as_ref().expect_err("its store cannot read the event").to_string();
        assert!(why.contains("FromANewerVersion"), "{why}");
        // It ticks on, and does not go back to the kept binary of its own version.
        if let Some(to) = w.app.after(&ticked) {
            break to;
        }
        assert!(begun.elapsed() < crate::fixture::STUCK, "the proof ends");
        tokio::time::sleep(crate::fixture::LOOK).await;
    };
    assert_eq!(restart, link0, "it swaps to the linked binary by itself");
}

/// `app`'s failed ticks on a tracker a newer binary built, until `done` answers.
async fn refused_until<T>(w: &World, app: &factorium::App, done: impl Fn(&Answer<Tick>) -> Option<T>) -> T {
    let begun = std::time::Instant::now();
    loop {
        w.advance(5);
        let ticked = app.tick().await;
        if let Some(t) = done(&ticked) {
            return t;
        }
        assert_eq!(ticked.expect_err("refused").code, "newer_version");
        assert!(begun.elapsed() < crate::fixture::STUCK, "the proof ends");
        tokio::time::sleep(crate::fixture::LOOK).await;
    }
}

/// A CLI call of the newer binary linked rebuilt the tracker before the
/// daemon swapped: the daemon leaves it as built, and hands over.
#[tokio::test]
async fn a_daemon_leaves_the_tracker_a_newer_binary_built_and_swaps_to_it() {
    let w = World::new();
    let link0 = w.running_as(&w.app, "factorium");
    w.checkout("web").await;
    w.tick().await;
    link(&w, "0.1.0");
    w.a_newer_binary_built_the_tracker();
    let newer = w.tracker_version();
    assert_eq!(refused_until(&w, &w.app, |t| w.app.after(t)).await, link0);
    assert_eq!(w.tracker_version(), newer, "not rebuilt by the older one");
}

/// The newer binary fails its proof, after a CLI call of it rebuilt the
/// tracker: nothing takes over, so the daemon rebuilds the tracker as its
/// own code does, ticks on, and puts the link back.
#[tokio::test]
async fn a_daemon_that_refuses_the_newer_binary_rebuilds_the_tracker_it_built() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    w.checkout("web").await;
    w.tick().await;
    let own = w.tracker_version();
    w.links_newer("factorium", NEEDS_NEWER);
    w.a_newer_binary_built_the_tracker();
    let good = |t: &Answer<Tick>| {
        assert_eq!(w.app.after(t), None, "not to a binary that fails its proof");
        t.is_ok().then_some(())
    };
    refused_until(&w, &w.app, good).await;
    assert_eq!(w.tracker_version(), own);
    assert_eq!(w.app.checkout_list().await.unwrap()[0]["name"], "web", "its rows are built again");
    // Its ticks go well again, so one records the refusal and puts the link back.
    let begun = std::time::Instant::now();
    while w.finding("daemon:refused:0.1.0").await.is_none() {
        assert!(begun.elapsed() < crate::fixture::STUCK, "a good tick records the refusal");
        w.advance(5);
        assert_eq!(w.tick().await.restart, None);
        tokio::time::sleep(LOOK).await;
    }
    assert!(w.dir.join("brew/opt/factorium").canonicalize().unwrap().ends_with("0.0.9"), "linked back");
}

/// The kept binary a rollback execs meets the tracker the one it replaces
/// built: it starts and ticks on it, rebuilt, and again when a CLI call of
/// the version still linked built it anew.
#[tokio::test]
async fn a_rollback_rebuilds_the_tracker_the_newer_binary_built() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    w.checkout("web").await;
    w.tick().await;
    let own = w.tracker_version();
    let new = link(&w, "0.1.0");
    let swapped = w.run();
    swapped.runs_as(&new);
    unreadable(&w, true);
    for _ in 1..=3 {
        w.advance(5);
        swapped.tick().await.unwrap_err();
    }
    unreadable(&w, false);
    w.a_newer_binary_built_the_tracker();
    let old = w.run();
    old.runs_as(&swapped.fallback().unwrap());
    old.daemon_start().await.unwrap();
    assert_eq!(w.tracker_version(), own, "rebuilt as it starts");
    w.a_newer_binary_built_the_tracker();
    w.advance(5);
    old.tick().await.unwrap();
    assert_eq!(w.tracker_version(), own, "and at a tick");
    assert!(w.finding("daemon:rollback").await.is_some());
}

/// The daemon's run execs the kept binary once its ticks all failed: here
/// the kept one cannot run (not executable), so it goes on as it is.
#[tokio::test]
async fn a_run_whose_ticks_all_fail_execs_the_kept_binary() {
    let w = World::new();
    w.running_as(&w.app, "factorium");
    w.tick().await;
    // Kept, it may not be run after: the exec fails, as this process must go on.
    let kept_bin = w.data().binary().join("0.0.9/bin/factorium");
    std::fs::set_permissions(&kept_bin, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    let new = link(&w, "0.1.0");
    let swapped = w.run();
    swapped.runs_as(&new);
    unreadable(&w, true);
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let moves = async {
        // Each wait between ticks, until one tick went back and the exec was tried.
        loop {
            w.until(async || w.clock.asleep() == 1).await;
            if swapped.fallback().is_some() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            w.advance(60);
            if swapped.fallback().is_some() {
                break;
            }
            w.until(async || w.clock.asleep() != 1).await;
        }
    };
    let (ran, ()) =
        tokio::time::timeout(crate::fixture::STUCK, async { tokio::join!(swapped.run(&stop, None), moves) })
            .await
            .expect("it ticks as the clock moves");
    assert_eq!(ran.unwrap()["ticks"], 3, "the third failed tick went back");
}

#[tokio::test]
async fn a_pid_file_that_does_not_open_refuses_the_run_as_io() {
    let w = World::new();
    let pid = w.data().pid();
    std::fs::create_dir_all(&pid).unwrap();
    let e = w.app.run(&AtomicBool::new(true), None).await.unwrap_err();
    assert_eq!(e.code, "io", "{e}");
    assert!(e.message.contains("does not open"), "{e}");
}

#[tokio::test]
async fn stop_leaves_the_file_of_a_daemon_that_holds_its_lock_and_has_not_written_its_pid() {
    let w = World::new();
    let pid = w.data().pid();
    let held = held_saying(&pid, "").await;
    assert_eq!(w.app.stop().await.unwrap()["why"], "no daemon runs");
    assert!(pid.exists(), "its holder keeps it");
    drop(held);
}

/// A tick names each completed fetch and each move that took 100 ms or more.
#[tokio::test]
async fn a_tick_names_each_fetch_of_a_line_with_work_and_each_slow_move() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let t = w.tick_alone().await;
    assert!(t.fetched.is_empty() && t.moves.is_empty(), "no line has work: {:?} {:?}", t.fetched, t.moves);
    // The landing's tick ends the worker: its terminal's close takes 2 s.
    let clock = w.clock.clone();
    w.host.programs.backend.on(BackendCall::Close, move |_: &str| clock.advance(2_000));
    w.done(&wk, "a.txt", "a\n").await;
    let t = w.tick().await;
    assert!(!t.landed.is_empty(), "{t:?}");
    assert!(t.fetched.iter().any(|f| f.checkout == "web" && f.error.is_none()), "{:?}", t.fetched);
    assert!(t.moves.iter().any(|m| m.step.ends_with(" of web") && m.ms >= 2_000), "{:?}", t.moves);
    assert!(t.moves.iter().all(|m| m.ms >= 100), "{:?}", t.moves);
}

/// factorium#231: each tick is timed by its steps. One past half the hang
/// bound is a finding naming the step it spent most in. It
/// stands while ticks are slow, resolved by five quick ones in a row and
/// raised afresh by the next slow one; doctor's `slow_tick` keeps it as history.
#[tokio::test]
async fn a_tick_past_half_the_hang_bound_is_a_finding_naming_its_longest_step() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    let quick = w.tick_alone().await;
    assert!(quick.took_ms < 60_000 && !quick.longest.step.is_empty(), "{quick:?}");
    let slow_tick = |wk: Value, file: &'static str| {
        let w = &w;
        async move {
            // The landing's tick ends the worker: its terminal's close takes 70 s.
            let clock = w.clock.clone();
            w.host.programs.backend.on(BackendCall::Close, move |_: &str| clock.advance(70_000));
            w.done(&wk, file, "a\n").await;
            let t = w.tick().await;
            assert!(!t.landed.is_empty(), "{t:?}");
            w.host.programs.backend.off(BackendCall::Close);
        }
    };
    slow_tick(wk, "a.txt").await;
    let doctor = w.app.doctor().await.unwrap();
    let found: Vec<&str> = crate::fixture::findings(&doctor).iter().filter_map(|f| f["key"].as_str()).collect();
    assert!(found.contains(&"daemon:slow-tick:the lines' moves"), "{found:?}");
    assert!(doctor["slow_tick"]["took_ms"].as_i64().unwrap() >= 70_000, "{}", doctor["slow_tick"]);
    let slow = |doctor: &Value| {
        crate::fixture::findings(doctor).iter().any(|f| f["key"].as_str().unwrap().starts_with("daemon:slow"))
    };
    // The landing's ticks after the slow one may be quick already: count from the record.
    let quick_since = |doctor: &Value| doctor["slow_tick"]["quick_since"].as_u64().unwrap();
    let mut doctor = doctor;
    while quick_since(&doctor) < 4 {
        assert!(slow(&doctor), "after {} quick ticks, it stands", quick_since(&doctor));
        assert!(!w.tick_alone().await.slow);
        doctor = w.app.doctor().await.unwrap();
    }
    assert!(slow(&doctor), "after four quick ticks, it stands");
    assert!(!w.tick_alone().await.slow);
    let doctor = w.app.doctor().await.unwrap();
    assert_eq!(quick_since(&doctor), 5, "{}", doctor["slow_tick"]);
    assert!(!slow(&doctor), "five quick ticks in a row resolve it");
    assert!(doctor["slow_tick"]["took_ms"].as_i64().unwrap() >= 70_000, "kept as history: {}", doctor["slow_tick"]);
    let first = doctor["slow_tick"]["at"].as_i64().unwrap();
    w.clock.advance(2 * 60 * 60_000);
    w.tick_alone().await;
    assert!(!slow(&w.app.doctor().await.unwrap()), "it is not raised again");

    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
    w.tick().await;
    slow_tick(w.worker_on("web", 2).await, "b.txt").await;
    let doctor = w.app.doctor().await.unwrap();
    assert!(slow(&doctor), "a new slow tick raises it afresh");
    assert!(doctor["slow_tick"]["at"].as_i64() > Some(first), "a newer slow tick: {}", doctor["slow_tick"]);
}

/// A tick whose pass fails charges the time it spent up to the
/// failure to the step it failed in, not to proving the binary after it; the slow
/// tick's finding names that step and quotes the tick's error.
#[tokio::test]
async fn a_slow_tick_whose_pass_fails_names_the_step_it_failed_in_and_its_error() {
    let w = World::new();
    let wk = w.working(CLAUDE, "t").await;
    w.done(&wk, "a.txt", "a\n").await;
    w.gated().await;
    // Its push runs beside the ticks; the tick that records it landed ends the worker.
    assert!(w.app.tick().await.unwrap().landed.is_empty());
    w.app.held_ended().await;
    // The landing's tick ends the worker: its terminal's close takes 70 s, and then
    // the disk refuses to record it landed.
    let clock = w.clock.clone();
    w.host.programs.backend.on(BackendCall::Close, move |_: &str| clock.advance(70_000));
    w.disk_refuses("WorkerLanded", true);
    let failed = w.app.tick().await.expect_err("the landing cannot be recorded");
    assert!(failed.to_string().contains("disk I/O error"), "{failed}");
    let doctor = w.app.doctor().await.unwrap();
    let slow = &doctor["slow_tick"];
    assert_eq!(slow["longest"]["step"], "the lines' moves (failed)", "{slow}");
    assert!(slow["longest"]["ms"].as_i64().unwrap() >= 70_000, "{slow}");
    let found = crate::fixture::findings(&doctor)
        .iter()
        .find(|f| f["key"] == "daemon:slow-tick:the lines' moves (failed)")
        .unwrap_or_else(|| panic!("{doctor}"));
    let what = found["what"].as_str().unwrap();
    assert!(
        what.contains("in the lines' moves (failed); the tick failed: ") && what.contains("disk I/O error"),
        "{what}"
    );
}

/// OS sleep mid-tick advances wall-clock `now()` without advancing awake time:
/// the tick is not marked slow and raises no `daemon:slow-tick` finding, while
/// `at` stays on wall-clock epoch ms. A genuine awake stall past half the hang
/// bound still raises `daemon:slow-tick:<step>`.
#[tokio::test]
async fn os_sleep_mid_tick_does_not_raise_slow_tick_while_awake_stall_still_does() {
    use factorium::host::Clock;
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();

    // Simulated OS sleep mid-tick: wall-clock jumps 70 s during `starting a worker`,
    // while awake time stays still.
    let before = w.clock.now();
    let clock = w.clock.clone();
    let once = AtomicBool::new(false);
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        if !once.swap(true, std::sync::atomic::Ordering::Relaxed) {
            clock.advance_wall(70_000);
        }
    });
    let slept = w.tick_alone().await;
    w.host.programs.backend.off(BackendCall::Open);
    assert!(slept.started.is_some(), "{slept:?}");
    assert_eq!(slept.at, before, "tick `at` is wall-clock epoch ms at start");
    assert_eq!(w.clock.now(), before + 70_000, "wall-clock jumped across sleep");
    assert!(!slept.slow && slept.took_ms == 0, "sleep is not charged to tick duration: {slept:?}");
    let doctor = w.app.doctor().await.unwrap();
    let found: Vec<&str> = crate::fixture::findings(&doctor).iter().filter_map(|f| f["key"].as_str()).collect();
    assert!(!found.iter().any(|k| k.starts_with("daemon:slow")), "OS sleep must not raise slow-tick: {found:?}");
    assert!(doctor["slow_tick"].is_null(), "{}", doctor["slow_tick"]);

    // Genuine awake stall past half the hang bound still raises `daemon:slow-tick:<step>`,
    // and keeps `at` on wall-clock epoch ms (including the earlier sleep jump).
    let before_stall = w.clock.now();
    let clock = w.clock.clone();
    let once = AtomicBool::new(false);
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        if !once.swap(true, std::sync::atomic::Ordering::Relaxed) {
            clock.advance(70_000);
        }
    });
    let stalled = w.tick_alone().await;
    w.host.programs.backend.off(BackendCall::Open);
    assert!(stalled.started.is_some(), "{stalled:?}");
    assert!(stalled.slow && stalled.took_ms >= 70_000, "{stalled:?}");
    assert_eq!(stalled.at, before_stall, "tick `at` stays on wall-clock epoch ms");
    let doctor = w.app.doctor().await.unwrap();
    let found: Vec<&str> = crate::fixture::findings(&doctor).iter().filter_map(|f| f["key"].as_str()).collect();
    assert!(found.contains(&"daemon:slow-tick:starting a worker"), "{found:?}");
    assert!(doctor["slow_tick"]["took_ms"].as_i64().unwrap() >= 70_000, "{}", doctor["slow_tick"]);
    assert_eq!(doctor["slow_tick"]["at"].as_i64(), Some(before_stall + 70_000), "{}", doctor["slow_tick"]);
}

/// A tick's line in daemon.log says when it started, every step's ms in order,
/// and how many live workers it watched, so a step past its bound is read from the log alone,
/// not bounded by the tick's total less its longest; a process's first tick is logged always.
#[tokio::test]
async fn a_tick_line_has_its_time_every_steps_ms_and_the_live_workers_it_watched() {
    use factorium::host::Clock;
    let w = World::new();
    let first = w.tick_alone().await;
    assert!(first.first && first.line().is_some(), "{first:?}");
    w.working(CLAUDE, "t").await;
    let at = w.clock.now();
    let t = w.tick_alone().await;
    assert!(!t.first, "{t:?}");
    // Its line, whether or not this quick tick is logged.
    let line: Value = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
    assert_eq!((line["at"].as_i64(), line["live"].as_u64()), (Some(at), Some(1)), "{line}");
    let steps: Vec<&str> = line["steps"].as_array().unwrap().iter().map(|s| s["step"].as_str().unwrap()).collect();
    assert_eq!(steps.first(), Some(&"settling the store"), "{steps:?}");
    assert!(steps.contains(&"watching workers") && steps.last() == Some(&"proving the binary"), "{steps:?}");
    assert!(line["steps"].as_array().unwrap().iter().all(|s| s["ms"].is_i64()), "{line}");
    assert!(line["longest"]["step"].is_string() && line["slow"] == false, "doctor's reading stays: {line}");
}

/// daemon.log has each tick that did something, and each slow one, with its
/// time; a quick tick that did nothing it leaves out.
#[test]
fn a_tick_is_logged_once_it_did_something_or_was_slow() {
    use factorium::Tick;
    let one = || vec![json!({})];
    assert_eq!(Tick::default().line(), None, "quick, with nothing done");
    assert!(
        Tick { slow: true, ..Tick::default() }.line().is_some_and(|l| l.contains("\"slow\":true")),
        "slow, with nothing done"
    );
    let did = [
        Tick { first: true, ..Tick::default() },
        Tick { started: Some(json!({})), ..Tick::default() },
        Tick { landed: one(), ..Tick::default() },
        Tick { lines: one(), ..Tick::default() },
        Tick { seen: one(), ..Tick::default() },
        Tick { idle: one(), ..Tick::default() },
        Tick { resumed: one(), ..Tick::default() },
        Tick { upgrade: Some(json!({})), ..Tick::default() },
        Tick { global_sync: Some(json!({})), ..Tick::default() },
    ];
    for t in did {
        assert!(t.line().is_some(), "{t:?}");
    }
}

#[test]
fn a_daemon_is_down_without_a_live_pid_its_lock_or_a_tick_within_the_bound() {
    let running = Probe { pid: Some(7), locked: true, ticked: Some(0) };
    assert_eq!(down(&running, 10_000, 120_000), None, "the two-minute floor");
    assert!(down(&running, 10_000, 120_001).unwrap().contains("not ticked for 120 s: it hangs"));
    let later = Probe { ticked: Some(5_000), ..running.clone() };
    assert_eq!(down(&later, 10_000, 125_000), None, "silence counts from its last tick");
    assert!(down(&later, 10_000, 125_001).is_some());
    assert_eq!(down(&running, 60_000, 300_000), None, "five ticks, past the floor");
    assert!(down(&Probe::default(), 10_000, 0).unwrap().contains("names no live process"));
    assert!(down(&Probe { locked: false, ..running.clone() }, 10_000, 0).unwrap().contains("its lock"));
    assert_eq!(down(&Probe { ticked: None, ..running }, 10_000, i64::MAX / 2), None, "an older binary runs");
}

#[test]
fn a_refused_swap_stands_until_a_link_names_another() {
    let mut s = Daemon::default();
    let r = Refused { version: "0.1.1".into(), why: "doctor failed".into(), back: None };
    Daemons::evolve(&mut s, DaemonEvent::SwapRefused(Some(r.clone())));
    Daemons::evolve(&mut s, DaemonEvent::TickDone);
    assert_eq!(s.refused, Some(r));
    Daemons::evolve(&mut s, DaemonEvent::SwapRefused(None));
    assert_eq!(s.refused, None);
}

#[test]
fn a_ticks_longest_step_is_the_first_that_took_longest() {
    let mut s = Steps::at(100);
    s.ended("a", 100);
    assert_eq!(s.longest(), Step { step: "a".into(), ms: 0 }, "a first step, however short");
    s.ended("b", 130);
    s.ended("c", 160);
    s.ended("d", 170);
    assert_eq!(s.longest(), Step { step: "b".into(), ms: 30 }, "the first of two as long");
    let ms: Vec<_> = s.all.iter().map(|s| (s.step.as_str(), s.ms)).collect();
    assert_eq!(ms, [("a", 0), ("b", 30), ("c", 30), ("d", 10)], "every step's ms, in order");
}

/// A step named as it begins ends when the next begins, or as failed when its work
/// returns an error: its time is its own, not the next step's to end.
#[test]
fn a_step_named_as_it_begins_is_charged_its_time_and_its_failure() {
    let mut s = Steps::at(100);
    s.begin("a", 100);
    s.begin("b", 110);
    s.failed(250);
    s.begin("c", 250);
    s.end(260);
    s.end(270);
    s.failed(280);
    let ms: Vec<_> = s.all.iter().map(|s| (s.step.as_str(), s.ms)).collect();
    assert_eq!(ms, [("a", 10), ("b (failed)", 140), ("c", 10)], "nothing runs after an end: {ms:?}");
    assert_eq!(s.longest().step, "b (failed)");
}

#[test]
fn a_tick_past_half_the_hang_bound_is_slow_and_kept_until_a_slower_one() {
    assert!(!slow(60_000, 10_000) && slow(60_001, 10_000), "half the two-minute floor");
    assert!(!slow(150_000, 60_000) && slow(150_001, 60_000), "half of five ticks");
    let mut s = Daemon::default();
    let step = Step { step: "lines".into(), ms: 90_000 };
    let slow = SlowTick { at: 5, took_ms: 95_000, longest: step.clone(), error: None, quick_since: 0 };
    Daemons::evolve(&mut s, DaemonEvent::TickSlow(slow.clone()));
    Daemons::evolve(&mut s, DaemonEvent::TickDone);
    assert_eq!(s.slow, Some(slow), "a later tick does not clear it");
}

/// daemon.log, 2026-11-26 ~12:17 JST: a tick spent 55 s watching 18 workers, as their screens
/// were read one after another and the backend was slow to answer. They are read
/// at once, so ten slow reads cost the tick one; a read past its limit is
/// given up, and that worker gets no verdict that tick, as an unreadable
/// screen does.
#[tokio::test]
async fn watching_ten_workers_whose_screens_the_backend_reads_slowly_takes_one_read_and_one_past_the_limit_has_no_verdict()
 {
    use crate::fixture::{SHELL, id};
    use factorium::host::READ_WAIT;
    use std::time::{Duration, Instant};

    let w = World::new();
    w.checkout("web").await;
    w.kit_of(&[CLAUDE]).await;
    // Ten on one checkout: past its default cap of live workers.
    w.app.settings_set(Some("workers_per_checkout"), Some(10)).await.unwrap();
    for n in 1..=10 {
        w.app.issue_add("web", &format!("Build part {n}"), "body", false, &[]).await.unwrap();
        w.tick().await;
    }
    let mut workers = Vec::new();
    for n in 1..=10 {
        let wk = w.worker_on("web", n).await;
        let handle = wk["terminal"].as_str().unwrap().to_string();
        // Its harness went back to the shell, long enough ago to be a verdict.
        w.set_screen(&handle, &[SHELL]);
        let read = if n == 10 { READ_WAIT * 4 } else { Duration::from_secs(1) };
        w.host.programs.backend.terminals.lock().unwrap().get_mut(&handle).unwrap().reads_take = Some(read);
        workers.push((id(&wk), handle));
    }
    w.advance(6);

    let started = Instant::now();
    let seen = w.tick_alone().await.seen;
    let took = started.elapsed();
    eprintln!("the tick that watched 10 slowly read workers took {} ms", took.as_millis());
    assert!(took < READ_WAIT + Duration::from_secs(3), "one read's time, not ten: {took:?}");
    let judged: Vec<String> = seen.iter().map(|s| s["worker"].as_str().unwrap().to_string()).collect();
    // In the order the live workers are listed, by id, as before.
    let mut fast: Vec<String> = workers[..9].iter().map(|(wk, _)| wk.to_string()).collect();
    fast.sort();
    assert_eq!(judged, fast, "each read in time, in order, and not the one past the limit: {seen:?}");
    assert!(seen.iter().all(|s| s["waits"].as_str().unwrap().contains("not up 6 min")), "{seen:?}");

    // Read in time again, it is judged as the others were.
    w.host.programs.backend.terminals.lock().unwrap().get_mut(&workers[9].1).unwrap().reads_take = None;
    let seen = w.tick_alone().await.seen;
    assert_eq!(seen.iter().map(|s| s["worker"].clone()).collect::<Vec<_>>(), vec![json!(workers[9].0.to_string())]);
}

/// An unrelated success must not clear a quiet line's failure. Its minute starts
/// when the result is collected, even when the fetch itself took a minute.
#[tokio::test]
async fn a_quiet_line_keeps_its_fetch_error_until_its_own_next_fetch() {
    let w = World::new();
    w.checkout("web").await;
    let remote = w.dir.join("remotes/web.git");
    let away = w.dir.join("away.git");
    std::fs::rename(&remote, &away).unwrap();
    w.tick_alone().await;
    bounded("web's fetch", w.app.beside_ended()).await;
    w.advance(1);
    let failed = w.tick_alone().await;
    assert!(failed.fetched[0].error.is_some());
    std::fs::rename(&away, &remote).unwrap();
    w.checkout("api").await;
    let other = w.tick_fetched().await;
    assert_eq!(other.fetched.len(), 1);
    assert_eq!(other.fetched[0].checkout, "api");
    assert!(other.fetched[0].error.is_none());
    w.clock.advance(59_999);
    let quiet = w.tick_alone().await;
    assert!(quiet.failed.iter().any(|f| f.checkout == "web" && f.error.contains("git fetch")));
    w.app.beside_ended().await;
    assert!(w.tick_alone().await.fetched.is_empty());
    w.clock.advance(1);
    let retry = w.tick_fetched().await;
    assert!(retry.fetched.iter().any(|f| f.checkout == "web" && f.error.is_none()));
    assert!(retry.failed.is_empty(), "{retry:?}");
}
