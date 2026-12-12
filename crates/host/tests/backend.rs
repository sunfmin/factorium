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

    let _ = std::fs::remove_dir_all(&dir);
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
