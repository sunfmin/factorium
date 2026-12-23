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
    assert_eq!(backend.remove_listed("/w", Changes::Discard), Ok(()));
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
