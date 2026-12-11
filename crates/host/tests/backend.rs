//! Backend `terminal run` contract (ADR 0070): argument formatting, env and
//! background priority wrapping, JSON output parsing, error handling, and real
//! session-based cancellation.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use factorium_host::{Backend, Priority, Programs, Said, SessionRan, System, TerminalRun, end};

struct Stub {
    seen: Mutex<Vec<Vec<String>>>,
    answer: SessionRan,
}

impl Stub {
    fn new(answer: SessionRan) -> Stub {
        Stub { seen: Mutex::new(Vec::new()), answer }
    }
}

impl Programs for Stub {
    fn run(&self, _: &str, _: &[&str]) -> Said {
        unreachable!("terminal_run uses run_session")
    }

    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        _: Duration,
        _: &dyn Fn(u32),
        _: &dyn Fn() -> bool,
    ) -> SessionRan {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().map(|s| (*s).to_string()));
        self.seen.lock().unwrap().push(call);
        self.answer.clone()
    }
}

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
    }
}

fn ok_json(json: &str) -> SessionRan {
    SessionRan {
        said: Said { ok: true, out: json.into(), err: String::new() },
        code: Some(0),
        took_ms: 42,
        ..SessionRan::default()
    }
}

#[test]
fn terminal_run_passes_contract_flags_and_parses_json_into_ran() {
    let stub = Stub::new(ok_json(r#"{"exit_code":0,"timed_out":false,"output":"line1\nline2\n"}"#));
    let dir = Path::new("/tmp/worktree");
    let ran = Backend::new(&stub, "factorium-rex").terminal_run(
        spec(dir, "./gate.sh", &[], Priority::Normal),
        &|_| {},
        &|| false,
    );
    assert!(ran.ok && ran.code == Some(0) && !ran.timed_out && ran.took_ms == 42, "{ran:?}");
    assert_eq!(ran.said, "line1\nline2\n");
    assert_eq!(ran.tail, "line1\nline2");
    assert_eq!(
        stub.seen.lock().unwrap()[0],
        vec![
            "factorium-rex",
            "terminal",
            "run",
            "--dir",
            "/tmp/worktree",
            "--title",
            "fast gate of web",
            "--group",
            "factorium:web",
            "--timeout",
            "30",
            "--command",
            "./gate.sh",
        ]
    );
}

/// A backend named `orca` is an ordinary program: it is asked the contract,
/// and a run goes through its `terminal run`, never a shell of factorium's own.
#[test]
fn a_backend_named_orca_is_asked_the_contract_like_any_program() {
    let stub = Stub::new(ok_json(r#"{"exit_code":0,"timed_out":false,"output":"ran"}"#));
    let ran = Backend::new(&stub, "orca").terminal_run(
        spec(Path::new("/tmp/worktree"), "true", &[], Priority::Normal),
        &|_| {},
        &|| false,
    );
    assert!(ran.ok && ran.tail == "ran", "{ran:?}");
    assert_eq!(stub.seen.lock().unwrap()[0][..3], ["orca", "terminal", "run"]);

    struct Asked(Mutex<Vec<String>>);
    impl Programs for Asked {
        fn run(&self, program: &str, args: &[&str]) -> Said {
            self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            Said { ok: false, out: String::new(), err: "not the contract".into() }
        }
    }
    let asked = Asked(Mutex::default());
    assert_eq!(Backend::new(&asked, "orca").worktrees(), Err("orca worktree list: not the contract".into()));
    assert_eq!(asked.0.lock().unwrap()[..], ["orca worktree list"]);
}

#[test]
fn terminal_run_wraps_env_and_background_priority_and_trims_tail() {
    let long: String = (1..=80).map(|i| format!("l{i}\n")).collect();
    let json = serde_json::json!({ "exit_code": 1, "timed_out": false, "output": long }).to_string();
    let stub = Stub::new(ok_json(&json));
    let env = vec![("FACTORIUM_VERSION".into(), "0.2.0".into())];
    let ran = Backend::new(&stub, "factorium-rex").terminal_run(
        spec(Path::new("/tmp/w"), "echo 'hi' $FACTORIUM_VERSION", &env, Priority::Background),
        &|_| {},
        &|| false,
    );
    assert!(!ran.ok && ran.code == Some(1) && !ran.timed_out, "{ran:?}");
    assert_eq!(ran.tail.lines().count(), 60);
    assert!(ran.tail.starts_with("l21\n") && ran.tail.ends_with("l80"), "{}", ran.tail);
    let args = &stub.seen.lock().unwrap()[0];
    let cmd = args.last().unwrap();
    assert_eq!(cmd, "env 'FACTORIUM_VERSION=0.2.0' nice -n 10 sh -c 'echo '\\''hi'\\'' $FACTORIUM_VERSION'");

    // Normal priority with env wraps with `env ... sh -c` without `nice`.
    let stub2 = Stub::new(ok_json(r#"{"exit_code":0,"timed_out":false,"output":"ok"}"#));
    Backend::new(&stub2, "factorium-rex").terminal_run(
        spec(Path::new("/tmp/w"), "echo $FACTORIUM_VERSION", &env, Priority::Normal),
        &|_| {},
        &|| false,
    );
    assert_eq!(
        stub2.seen.lock().unwrap()[0].last().unwrap(),
        "env 'FACTORIUM_VERSION=0.2.0' sh -c 'echo $FACTORIUM_VERSION'"
    );
}

#[test]
fn terminal_run_handles_timeout_cancel_backend_error_and_unreadable_output() {
    let dir = Path::new("/tmp/w");
    let run_with = |answer: SessionRan| {
        let stub = Stub::new(answer);
        Backend::new(&stub, "factorium-rex").terminal_run(spec(dir, "true", &[], Priority::Normal), &|_| {}, &|| false)
    };

    // Backend-reported timeout.
    let to = run_with(ok_json(r#"{"exit_code":null,"timed_out":true,"output":"still going\n"}"#));
    assert!(!to.ok && to.code.is_none() && to.timed_out && to.tail == "still going", "{to:?}");

    // Cancelled from Rex UI (Ctrl+C / tab closed -> null exit_code, not timed_out).
    let rex_cancel = run_with(ok_json(r#"{"exit_code":null,"timed_out":false,"output":"^C"}"#));
    assert!(
        !rex_cancel.ok && rex_cancel.code.is_none() && !rex_cancel.timed_out && rex_cancel.tail == "^C",
        "{rex_cancel:?}"
    );

    // Backend JSON error object (e.g. Rex server down or older backend lacking `run`).
    let err = run_with(SessionRan {
        said: Said { ok: false, out: r#"{"error":"rex server unreachable"}"#.into(), err: String::new() },
        code: Some(1),
        ..SessionRan::default()
    });
    assert!(!err.ok && err.tail == "factorium-rex terminal run: rex server unreachable", "{err:?}");

    // Non-JSON output (e.g. older backend printing plain usage to stderr).
    let bad = run_with(SessionRan {
        said: Said { ok: false, out: String::new(), err: "unknown subcommand: run\n".into() },
        code: Some(2),
        ..SessionRan::default()
    });
    assert!(!bad.ok && bad.tail == "factorium-rex terminal run: unknown subcommand: run", "{bad:?}");

    // Silent nonzero exit is a backend failure, not a cancellation.
    let silent = run_with(SessionRan { code: Some(1), ..SessionRan::default() });
    assert!(
        !silent.ok && silent.code == Some(1) && silent.tail == "factorium-rex terminal run: unreadable answer",
        "{silent:?}"
    );

    // Unexpected JSON missing required fields falls through to unreadable error.
    let odd = run_with(ok_json(r#"{"unexpected":true}"#));
    assert!(!odd.ok && odd.tail == r#"factorium-rex terminal run: {"unexpected":true}"#, "{odd:?}");

    // Spawn error (missing binary).
    let spawn = run_with(SessionRan { spawn_err: Some("factorium-rex: not found".into()), ..SessionRan::default() });
    assert!(!spawn.ok && spawn.tail == "factorium-rex terminal run: factorium-rex: not found", "{spawn:?}");

    // Ended early by factorium (`stop()`) before backend could print JSON: keeps partial stdout.
    let stopped = run_with(SessionRan { ended: true, ..SessionRan::default() });
    assert!(!stopped.ok && !stopped.timed_out && stopped.tail.is_empty(), "{stopped:?}");
    let partial = run_with(SessionRan {
        ended: true,
        said: Said { ok: false, out: "partial stdout\n".into(), err: String::new() },
        ..SessionRan::default()
    });
    assert!(!partial.ok && !partial.timed_out && partial.tail == "partial stdout", "{partial:?}");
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
    assert!(!ran.ok && !ran.timed_out && ran.took_ms < 10_000, "{ran:?}");
    assert!(!factorium_host::procs::alive(sleep_pid), "descendant of cancelled terminal run is gone");

    // External `end(session)` (as `unqueue` does from another process) ends it cleanly.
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
    assert!(!ran.ok && !ran.timed_out && ran.tail.is_empty(), "{ran:?}");

    // Missing backend binary returns a clean failure.
    let missing = Backend::new(&System, "factorium-no-such-backend-5").terminal_run(
        spec(&dir, "true", &[], Priority::Normal),
        &|_| {},
        &|| false,
    );
    assert!(!missing.ok && missing.tail.contains("factorium-no-such-backend-5"), "{missing:?}");

    // Default `Programs::run_session` delegates to `Programs::run`.
    struct Plain;
    impl Programs for Plain {
        fn run(&self, _: &str, _: &[&str]) -> Said {
            Said { ok: true, out: r#"{"exit_code":0,"timed_out":false,"output":"plain"}"#.into(), err: String::new() }
        }
    }
    let plain =
        Backend::new(&Plain, "factorium-rex")
            .terminal_run(spec(&dir, "true", &[], Priority::Normal), &|_| {}, &|| false);
    assert!(plain.ok && plain.tail == "plain", "{plain:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
