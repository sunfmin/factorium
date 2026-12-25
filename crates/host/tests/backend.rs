//! Backend terminal sessions through an executable script (ADR 0070).

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use factorium_host::{Backend, Priority, System, TerminalRun, end};

fn spec<'a>(dir: &'a Path, command: &'a str, env: &'a [(String, String)], priority: Priority) -> TerminalRun<'a> {
    TerminalRun {
        dir,
        title: "fast gate of web",
        group: "factorium:web",
        command,
        env,
        limit: Duration::from_secs(30),
        timeout_secs: 30,
        priority,
        kept: None,
    }
}

#[test]
fn terminal_run_executes_real_backend_script_and_propagates_stop_and_session_end() {
    let dir = std::env::temp_dir().join(format!("factorium-host-backend-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // A real executable backend stub that parses `--dir` and `--command`, runs the
    // command in `--dir`, and emits the ADR 0070 JSON envelope.
    let script = dir.join("fake-backend");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
shift 2
dir=""
cmd=""
while [ $# -gt 0 ]; do
    case "$1" in
        --dir) dir="$2"; shift 2 ;;
        --command) cmd="$2"; shift 2 ;;
        --title|--group|--timeout) shift 2 ;;
        *) shift ;;
    esac
done
out=$(cd "$dir" && sh -c "$cmd" 2>&1) && code=0 || code=$?
out_esc=$(printf '%s' "$out" | tr '\n' ' ')
printf '{"exit_code":%s,"timed_out":false,"output":"%s"}\n' "$code" "$out_esc"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Preserves env, background priority (`nice -n 10`), and reports session pid.
    let backend = Backend::new(&System, script.to_string_lossy().into_owned());
    let env = vec![("FACTORIUM_VERSION".into(), "9.8.7".into())];
    let pid = AtomicU32::new(0);
    let ran = backend.terminal_run(
        spec(&dir, "echo $FACTORIUM_VERSION $(ps -o nice= -p $$)", &env, Priority::Background),
        &|p| pid.store(p, Ordering::Relaxed),
        &|| false,
    );
    assert!(ran.ok && ran.code == Some(0) && pid.load(Ordering::Relaxed) > 0, "{ran:?}");
    let parts: Vec<&str> = ran.tail.split_whitespace().collect();
    assert_eq!(parts[0], "9.8.7", "{ran:?}");
    let nice: i32 = parts[1].parse().expect("nice value");
    assert!(nice >= 10, "background nice should be >= 10, got {nice}: {ran:?}");

    // Propagates `stop()` cancellation to the backend's session and descendants.
    let up = dir.join("up");
    let sleep_cmd = format!("sleep 30 & echo $! > {}; wait", up.display());
    let ran = backend.terminal_run(spec(&dir, &sleep_cmd, &[], Priority::Normal), &|_| {}, &|| up.exists());
    let sleep_pid: u32 = std::fs::read_to_string(&up).unwrap().trim().parse().unwrap();
    assert!(!ran.ok && !ran.timed_out && ran.ended.as_deref() == Some("stopped") && ran.took_ms < 10_000, "{ran:?}");
    assert!(!factorium_host::procs::alive(sleep_pid), "descendant of cancelled terminal run is gone");

    // External `end(session)` (as `unqueue` does from another process) ends it cleanly with its signal.
    let _ = std::fs::remove_file(&up);
    let ran = backend.terminal_run(
        spec(&dir, &sleep_cmd, &[], Priority::Normal),
        &|s| {
            let up = up.clone();
            std::thread::spawn(move || {
                while !up.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                end(s);
            });
        },
        &|| false,
    );
    assert!(
        !ran.ok && !ran.timed_out && ran.tail.is_empty() && ran.ended.as_deref().is_some_and(|e| e.contains("signal")),
        "{ran:?}"
    );

    // Missing backend binary returns a clean failure.
    let missing = Backend::new(&System, "factorium-no-such-backend-5").terminal_run(
        spec(&dir, "true", &[], Priority::Normal),
        &|_| {},
        &|| false,
    );
    assert!(!missing.ok && missing.tail.contains("factorium-no-such-backend-5"), "{missing:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A backend that runs the command in a session of its own, as a terminal server does, and once
/// told to end (TERM) only hangs up the command's process group (HUP), as Rex does.
const SERVER: &str = r#"#!/usr/bin/perl
use POSIX;
my %a = @ARGV[2 .. $#ARGV];
my $pid = fork;
if (!$pid) { setsid; chdir $a{"--dir"}; open STDOUT, ">/dev/null"; open STDERR, ">/dev/null"; exec "/bin/sh", "-c", $a{"--command"} }
$SIG{TERM} = sub { kill "HUP", -$pid; print '{"exit_code":null,"timed_out":false,"output":""}'; exit 143 };
waitpid $pid, 0;
my $code = $? & 127 ? "null" : $? >> 8;
print qq({"exit_code":$code,"timed_out":false,"output":""});
"#;

/// The writer a run starts, in a process group of its own and ignoring HUP; its pid in `up`.
fn writes(dir: &Path) -> String {
    let writer = "(trap '' HUP; for i in $(seq 300); do sleep 0.1; done) & echo $! > up.part; mv up.part up";
    let _ = std::fs::remove_file(dir.join("up"));
    format!("set -m; {writer}")
}

fn server(name: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("factorium-host-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("server");
    std::fs::write(&script, SERVER).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, script.to_string_lossy().into_owned())
}

fn pid_in(up: &Path) -> u32 {
    std::fs::read_to_string(up).unwrap().trim().parse().unwrap()
}

/// What a run started in the terminal server's session is ended with it: by its waiter, by one that
/// has only the session the queue notes, and when it ended red by itself.
#[test]
fn a_run_ended_leaves_no_process_in_the_terminals_session() {
    use factorium_host::procs::alive;
    let (dir, script) = server("server");
    let (backend, up) = (Backend::new(&System, script), dir.join("up"));

    let line = format!("{}; wait", writes(&dir));
    let ran = backend.terminal_run(spec(&dir, &line, &[], Priority::Normal), &|_| {}, &|| up.exists());
    assert!(!ran.ok && !alive(pid_in(&up)), "ended by its waiter: {ran:?}");

    let line = format!("{}; wait", writes(&dir));
    let told = std::sync::Mutex::new(Vec::new());
    let ended = AtomicU32::new(0);
    let ran =
        backend.terminal_run(spec(&dir, &line, &[], Priority::Normal), &|s| told.lock().unwrap().push(s), &|| {
            let last = told.lock().unwrap().last().copied().unwrap();
            if up.exists() && told.lock().unwrap().len() == 2 && ended.swap(1, Ordering::Relaxed) == 0 {
                end(last);
                assert!(!alive(pid_in(&up)), "ended by the session told last");
            }
            false
        });
    assert!(!ran.ok && ended.load(Ordering::Relaxed) == 1, "{ran:?}");

    let line = format!("{}; exit 3", writes(&dir));
    let ran = backend.terminal_run(spec(&dir, &line, &[], Priority::Normal), &|_| {}, &|| false);
    assert!(ran.code == Some(3) && !alive(pid_in(&up)), "red by itself: {ran:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A kept run no daemon waits for any more is ended whole too, and one whose shell's number is
/// from another time is left alone.
#[test]
fn a_kept_run_left_by_its_daemon_is_ended_in_the_terminals_session() {
    use factorium_host::procs::{alive, began};
    let (dir, script) = server("server-kept");
    let (kept, up) = (dir.join("kept"), dir.join("up"));
    std::fs::create_dir_all(&kept).unwrap();
    let line = format!("{}; wait", writes(&dir));
    let ran = Backend::new(&System, script).terminal_run(
        TerminalRun { kept: Some(&kept), ..spec(&dir, &line, &[], Priority::Normal) },
        &|session| {
            let (kept, up) = (kept.clone(), up.clone());
            std::thread::spawn(move || {
                while !up.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let shell = kept.join("shell");
                let at = std::fs::metadata(&shell).unwrap().modified().unwrap();
                let set = |at| std::fs::File::options().write(true).open(&shell).unwrap().set_modified(at).unwrap();
                set(at - Duration::from_secs(60));
                factorium_host::end_kept(&kept, 0, None);
                assert!(alive(pid_in(&up)), "another's");
                set(at);
                factorium_host::end_kept(&kept, session, began(session));
            });
        },
        &|| false,
    );
    assert!(!ran.ok && !alive(pid_in(&up)), "{ran:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

struct Reply<'a>(&'a str, &'a str);

impl factorium_host::Programs for Reply<'_> {
    fn run(&self, _: &str, _: &[&str]) -> factorium_host::Said {
        factorium_host::Said { ok: false, out: self.0.into(), err: self.1.into() }
    }
}

#[test]
fn terminal_run_reports_the_backend_error_then_stderr_then_stdout() {
    for (out, err, detail) in [
        (r#"{"error":"no terminal"}"#, "noise", "no terminal"),
        ("usage", " unknown command\n", "unknown command"),
        (" crash\n", " ", "crash"),
        (" ", "", "unreadable answer"),
    ] {
        let ran = Backend::new(&Reply(out, err), "rex").terminal_run(
            spec(Path::new("."), "gate", &[], Priority::Normal),
            &|_| {},
            &|| false,
        );
        assert!(!ran.ok && !ran.timed_out && ran.code == Some(1));
        assert_eq!(ran.said, format!("rex terminal run: {detail}"));
    }
}

/// A backend that notes each call's arguments and answers as `answer` does to them.
struct Noted<F>(std::sync::Mutex<Vec<String>>, F);

impl<F: Fn(&[&str]) -> factorium_host::Said + Send + Sync> factorium_host::Programs for Noted<F> {
    fn run(&self, _: &str, args: &[&str]) -> factorium_host::Said {
        self.0.lock().unwrap().push(args.join(" "));
        (self.1)(args)
    }
}

fn answered(ok: bool, out: &str) -> factorium_host::Said {
    factorium_host::Said { ok, out: out.into(), err: String::new() }
}

#[test]
fn a_screen_missing_lines_or_with_an_unknown_status_is_unreadable() {
    for (out, why) in [(r#"{"status":"running"}"#, "no lines"), (r#"{"status":"starting"}"#, "unknown status")] {
        let rex = Noted(Default::default(), |_: &[&str]| answered(true, out));
        assert_eq!(
            Backend::new(&rex, "rex").screen("worker"),
            factorium_host::Term::Unreadable(format!("rex terminal screen gave {why}: {out}"))
        );
    }
}

#[test]
fn a_worktree_is_removed_with_force_only_when_its_changes_are_discarded() {
    use factorium_host::Changes;
    // As factorium-rex: a remove without `--force` of a worktree holding changes is refused.
    let rex = Noted(Default::default(), |args: &[&str]| match args.contains(&"--force") {
        true => answered(true, r#"{"ok":true}"#),
        false => answered(false, r#"{"error":"/w has uncommitted changes: a","faults":[{"code":"dirty"}]}"#),
    });
    let backend = Backend::new(&rex, "factorium-rex");
    let kept = backend.remove(Path::new("/w"), Changes::Keep);
    assert_eq!(kept, Err("factorium-rex worktree remove: /w has uncommitted changes: a".into()));
    assert_eq!(backend.remove(Path::new("/w"), Changes::Discard), Ok(()));
    assert_eq!(*rex.0.lock().unwrap(), ["worktree remove --path /w", "worktree remove --path /w --force"]);

    // As factorium-orca, which takes no `--force` (and discards): asked again without it.
    let orca = Noted(Default::default(), |args: &[&str]| match args.contains(&"--force") {
        true => answered(
            false,
            r#"{"error":"unexpected argument '--force' found","faults":[{"code":"usage","message":"unexpected argument '--force' found; run `factorium-orca --help`"}]}"#,
        ),
        false => answered(true, r#"{"ok":true}"#),
    });
    assert_eq!(Backend::new(&orca, "factorium-orca").remove(Path::new("/w"), Changes::Discard), Ok(()));
    assert_eq!(*orca.0.lock().unwrap(), ["worktree remove --path /w --force", "worktree remove --path /w"]);

    // Any other refusal of a forced remove is its answer, never retried.
    let refusing = Noted(Default::default(), |_: &[&str]| {
        answered(false, r#"{"error":"permission denied","faults":[{"code":"usage","message":"no --path"}]}"#)
    });
    let refused = Backend::new(&refusing, "b").remove(Path::new("/w"), Changes::Discard);
    assert_eq!(refused, Err("b worktree remove: permission denied".into()));
    assert_eq!(refusing.0.lock().unwrap().len(), 1);
}

struct Canned(factorium_host::SessionRan);

impl factorium_host::Programs for Canned {
    fn run(&self, _: &str, _: &[&str]) -> factorium_host::Said {
        self.0.said.clone()
    }

    fn run_session(
        &self,
        _: &str,
        _: &[&str],
        _: Duration,
        _: &dyn Fn(u32),
        _: &dyn Fn() -> bool,
    ) -> factorium_host::SessionRan {
        self.0.clone()
    }
}

#[test]
fn terminal_run_tells_ended_runs_from_failed_and_timed_out_ones() {
    use factorium_host::{Said, SessionRan};
    let run = |sr| {
        Backend::new(&Canned(sr), "rex").terminal_run(
            spec(Path::new("."), "g", &[], Priority::Normal),
            &|_| {},
            &|| false,
        )
    };

    // No exit code, no signal, no output: backend run went away with no answer.
    let gone = run(SessionRan::default());
    assert!(!gone.ok && !gone.timed_out && gone.code.is_none());
    assert_eq!(gone.ended.as_deref(), Some("the backend's run went away with no answer"));

    // Killed by a signal before printing JSON (named and unnamed).
    let sig = run(SessionRan { signal: Some(libc::SIGKILL), ..SessionRan::default() });
    assert_eq!(sig.ended.as_deref(), Some("killed by signal 9 (SIGKILL)"));
    let other_sig = run(SessionRan { signal: Some(libc::SIGUSR1), ..SessionRan::default() });
    assert_eq!(other_sig.ended.as_deref(), Some(format!("killed by signal {}", libc::SIGUSR1)).as_deref());

    // Timed out before printing JSON is still timed_out, never ended.
    let raw_to = run(SessionRan { timed_out: true, ended: true, ..SessionRan::default() });
    assert!(!raw_to.ok && raw_to.timed_out && raw_to.ended.is_none());

    // Stopped by caller's stop().
    let stopped = run(SessionRan { ended: true, signal: Some(libc::SIGTERM), ..SessionRan::default() });
    assert_eq!(stopped.ended.as_deref(), Some("stopped"));

    // Backend JSON with null exit_code and timed_out false (killed inside terminal).
    let null_code = run(SessionRan {
        said: Said { ok: true, out: r#"{"exit_code":null,"timed_out":false,"output":""}"#.into(), err: String::new() },
        code: Some(0),
        ..SessionRan::default()
    });
    assert!(null_code.ended.as_deref().is_some_and(|e| e.contains("signal")));

    // Non-zero exit with no output is failed, never ended.
    let fail_quiet = run(SessionRan {
        said: Said { ok: true, out: r#"{"exit_code":7,"timed_out":false,"output":""}"#.into(), err: String::new() },
        code: Some(0),
        ..SessionRan::default()
    });
    assert!(!fail_quiet.ok && !fail_quiet.timed_out && fail_quiet.code == Some(7) && fail_quiet.ended.is_none());

    // Timed out is timed_out, never ended.
    let timed_out = run(SessionRan {
        said: Said {
            ok: true,
            out: r#"{"exit_code":null,"timed_out":true,"output":"slow"}"#.into(),
            err: String::new(),
        },
        code: Some(0),
        timed_out: true,
        ended: true,
        ..SessionRan::default()
    });
    assert!(!timed_out.ok && timed_out.timed_out && timed_out.ended.is_none());
}
