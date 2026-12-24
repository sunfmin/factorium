//! The real programs, as the daemon looks for those of stablehand's commands at its start: a
//! file that may be run, found by its path or by its name on `PATH`.

use factorium_host::fork::Alone as _;
use std::os::unix::fs::PermissionsExt;

use factorium_host::shell::{Priority, Programs, System, run};

#[test]
fn a_program_is_found_only_as_a_file_that_may_be_run() {
    let dir = std::env::temp_dir().join(format!("factorium-host-found-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("adir")).unwrap();
    let file = |name: &str, mode: u32| {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path.to_string_lossy().into_owned()
    };
    let (runs, kept) = (file("runs", 0o755), file("kept", 0o644));
    assert!(System.found(&runs), "by its path");
    assert!(!System.found(&kept), "not to be run");
    assert!(!System.found(&dir.join("adir").to_string_lossy()), "a directory");
    assert!(!System.found(&dir.join("absent").to_string_lossy()));
    assert!(System.found("sh"), "by its name, on PATH");
    assert!(!System.found("factorium-no-such-program"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A command whose directory is gone (a worktree removed under a step)
/// never starts: it fails, says why, and nothing ran.
#[test]
fn a_command_in_a_missing_directory_fails_and_says_it_could_not_start() {
    let gone = std::path::Path::new("/nonexistent/factorium-host-gone");
    let ran = run(gone, "true", &[], std::time::Duration::from_secs(5), Priority::Normal, &|_| {}, &|| false);
    assert!(!ran.ok && ran.code.is_none() && !ran.timed_out, "{ran:?}");
    assert!(ran.tail.starts_with("cannot start sh: "), "{}", ran.tail);
}

/// A run that ignores TERM is ended all the same: once the grace is over,
/// what is left of its session is KILLed.
#[test]
fn a_run_that_ignores_term_is_killed_after_the_grace() {
    let dir = std::env::temp_dir().join(format!("factorium-host-term-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let up = dir.join("up");
    let line = format!("trap '' TERM; sleep 30 & echo $! > {}; wait", up.display());
    let limit = std::time::Duration::from_secs(60);
    let ran = run(&dir, &line, &[], limit, Priority::Normal, &|_| {}, &|| up.exists());
    let sleep: u32 = std::fs::read_to_string(&up).unwrap().trim().parse().unwrap();
    assert!(!ran.ok && ran.took_ms >= 2000 && ran.took_ms < 30_000, "{ran:?}");
    assert!(!factorium_host::procs::alive(sleep), "the sleep that ignored TERM is gone");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A run that ignores TERM and keeps starting children, each in a process group of its own (as a
/// TERMed swift-build starts compilers), is ended whole: what it starts while it is being ended
/// gets that round's signal too, and nothing of it outlives `end`.
#[test]
fn a_run_that_keeps_starting_children_in_groups_of_their_own_is_ended_whole() {
    use factorium_host::procs::in_session;
    use factorium_host::shell::end;
    let dir = std::env::temp_dir().join(format!("factorium-host-spawns-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let up = dir.join("up");
    let line = format!("trap '' TERM; set -m; touch {}; while :; do sleep 30 & sleep 0.05; done", up.display());
    let (tell, told) = std::sync::mpsc::channel();
    let (at, limit) = (dir.clone(), std::time::Duration::from_secs(60));
    let runs = std::thread::spawn(move || {
        run(&at, &line, &[], limit, Priority::Normal, &|s| tell.send(s).unwrap(), &|| false)
    });
    let session = told.recv().unwrap();
    while !up.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    end(session);
    let left = in_session(session);
    end(session);
    assert!(left.is_empty(), "outlived end: {left:?}");
    assert!(!runs.join().unwrap().ok);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What is left of a run whose waiter died is ended only while its session is the run's: not one
/// whose number a process that started at another time has, nor one from before the host started.
#[test]
fn a_session_number_used_again_is_left_alone_and_a_runs_own_is_ended() {
    use factorium_host::procs::{alive, began, in_session};
    use factorium_host::shell::end_left;
    let dir = std::env::temp_dir().join(format!("factorium-host-left-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let start = |line: &str| {
        let (tell, told) = std::sync::mpsc::channel();
        let (dir, line) = (dir.clone(), line.to_string());
        let limit = std::time::Duration::from_secs(60);
        let runs = std::thread::spawn(move || {
            run(&dir, &line, &[], limit, Priority::Normal, &|s| tell.send(s).unwrap(), &|| false)
        });
        (told.recv().unwrap(), runs)
    };
    let (session, runs) = start("sleep 30; true");
    let at = began(session).expect("it runs");
    for other in [None, Some(at - 60), Some(at + 60)] {
        end_left(session, other);
        assert!(alive(session) && !runs.is_finished(), "another's, for {other:?}");
    }
    end_left(session, Some(at));
    assert!(in_session(session).is_empty(), "the run's own");
    assert!(!runs.join().unwrap().ok);

    // Its leader gone, what it left in its session is still the run's.
    let (session, runs) = start("sleep 30 & true");
    runs.join().unwrap();
    assert!(began(session).is_none() && in_session(session).len() == 1, "only what it left");
    let boot = began(1).expect("pid 1 runs");
    for other in [None, Some(boot - 60)] {
        end_left(session, other);
        assert_eq!(in_session(session).len(), 1, "from before the host started, for {other:?}");
    }
    end_left(session, Some(at));
    assert!(in_session(session).is_empty(), "what the run left");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Ending a session never reaches launchd's nor the caller's own.
#[test]
fn no_session_but_a_runs_own_is_signalled() {
    use factorium_host::procs::signal_session;
    // SAFETY: getsid(0) only reads this process's session.
    #[allow(unsafe_code)]
    let mine = u32::try_from(unsafe { libc::getsid(0) }).unwrap();
    let mut signalled = std::collections::BTreeSet::new();
    assert_eq!(signal_session(1, 0, &mut signalled), 0);
    assert_eq!(signal_session(mine, 0, &mut signalled), 0);
    assert!(signalled.is_empty());
}

/// Whether a process lives, asked of the kernel: this one does, so does one
/// of another user's that may not be signalled (launchd), and a child that
/// exited and was reaped does not.
#[test]
fn alive_answers_for_live_processes_and_another_user_s_and_not_for_a_reaped_one() {
    use factorium_host::procs::alive;
    assert!(alive(std::process::id()), "this process");
    assert!(alive(1), "pid 1, not ours to signal");
    let mut child = std::process::Command::new("true").spawn_alone().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert!(!alive(pid), "a reaped child is gone");
}

#[test]
fn a_program_run_within_a_limit_answers_in_time_or_is_ended_at_it() {
    use std::time::{Duration, Instant};
    let input = "private".repeat(20000);
    let echoed = System.run_with_input("cat", &[], Duration::from_secs(5), input.clone()).unwrap();
    assert_eq!(echoed.out, input);
    let said = System.run_within("sh", &["-c", "echo out; echo err >&2; exit 3"], Duration::from_secs(5)).unwrap();
    assert_eq!((said.ok, said.out.as_str(), said.err.as_str()), (false, "out\n", "err\n"));
    let at = Instant::now();
    assert_eq!(System.run_within("tail", &["-f", "/dev/null"], Duration::from_millis(200)), None);
    assert!(at.elapsed() < Duration::from_secs(2), "ended at its limit: {:?}", at.elapsed());
    let missing = System.run_within("no-such-program-363", &[], Duration::from_secs(1)).unwrap();
    assert!(!missing.ok && missing.err.contains("no-such-program-363"), "{missing:?}");
}

#[test]
fn a_program_run_in_a_session_reports_success_and_output() {
    use std::time::Duration;
    let ran = System.run_session("sh", &["-c", "echo out; echo err >&2"], Duration::from_secs(5), &|_| {}, &|| false);
    assert!(ran.said.ok && ran.code == Some(0) && !ran.ended && !ran.timed_out, "{ran:?}");
    assert_eq!((ran.said.out.as_str(), ran.said.err.as_str()), ("out\n", "err\n"));

    let failed = System.run_session("sh", &["-c", "echo out; exit 3"], Duration::from_secs(5), &|_| {}, &|| false);
    assert!(!failed.said.ok && failed.code == Some(3) && !failed.ended, "a nonzero exit is not ok: {failed:?}");
}

#[test]
fn a_kept_run_reports_a_nonzero_exit_as_a_failure() {
    let dir = factorium_host::Scratch::new(&std::env::temp_dir()).unwrap();
    let limit = std::time::Duration::from_secs(5);
    let ran = System.run_kept("sh", &["-c", "echo failed >&2; exit 3"], dir.path(), limit, &|_| {}, &|| false);
    assert!(!ran.said.ok && ran.code == Some(3) && !ran.ended, "{ran:?}");
    assert_eq!(ran.said.err, "failed\n");
}

/// A stand-in that answers at once needs no way of its own to run within a
/// limit: it answers what it runs, even at no limit at all; without its own
/// stdin handling, `run_with_input` does not pretend it confirmed private input.
#[test]
fn a_stand_in_that_answers_at_once_answers_within_any_limit() {
    use factorium_host::shell::Said;
    struct AtOnce;
    impl Programs for AtOnce {
        fn run(&self, program: &str, args: &[&str]) -> Said {
            Said { ok: true, out: format!("{program} {}", args.join(" ")), err: String::new() }
        }
    }
    let said = AtOnce.run_within("brew", &["outdated"], std::time::Duration::ZERO);
    assert_eq!(said, Some(Said { ok: true, out: "brew outdated".into(), err: String::new() }));
    assert_eq!(
        AtOnce.run_with_input("lark-cli", &["--content", "-"], std::time::Duration::ZERO, "secret".into()),
        None
    );
}
