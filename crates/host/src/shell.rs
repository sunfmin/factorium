//! Shell commands under a limit. A command runs in a session of its own,
//! so ending it ends everything it started, even what left its process
//! group or its parent.

use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::fork::Alone;

/// How a command ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub ok: bool,
    /// The exit code; `None` when it was ended or killed by a signal.
    pub code: Option<i32>,
    /// The last lines it printed, both streams interleaved.
    pub tail: String,
    /// Everything it printed, as `tail` is of it.
    pub said: String,
    pub took_ms: u64,
    /// The CPU time it and every process it started and waited for took;
    /// none for one ended before its time, whose processes' time is lost.
    pub cpu_ms: Option<u64>,
    /// It ran past its limit and was ended.
    pub timed_out: bool,
    /// Why it was ended without a verdict (stopped, killed by a signal, or the
    /// backend's run went away with no answer); none when it exited with a
    /// code, ran past its limit, or failed to start.
    pub ended: Option<String>,
}

impl Ran {
    /// One that never started, and why.
    pub fn failed(why: String) -> Ran {
        Ran {
            ok: false,
            code: None,
            tail: why.clone(),
            said: why,
            took_ms: 0,
            cpu_ms: None,
            timed_out: false,
            ended: None,
        }
    }
}

/// Human-readable description of a terminating Unix signal.
pub(crate) fn signal_said(sig: i32) -> String {
    let name = match sig {
        libc::SIGHUP => Some("SIGHUP"),
        libc::SIGINT => Some("SIGINT"),
        libc::SIGQUIT => Some("SIGQUIT"),
        libc::SIGILL => Some("SIGILL"),
        libc::SIGABRT => Some("SIGABRT"),
        libc::SIGKILL => Some("SIGKILL"),
        libc::SIGSEGV => Some("SIGSEGV"),
        libc::SIGPIPE => Some("SIGPIPE"),
        libc::SIGALRM => Some("SIGALRM"),
        libc::SIGTERM => Some("SIGTERM"),
        _ => None,
    };
    match name {
        Some(n) => format!("killed by signal {sig} ({n})"),
        None => format!("killed by signal {sig}"),
    }
}

/// The CPU a command's whole process tree gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// As any other process: a gate, and any heavy command whose time a
    /// gate compares, so both measure at the same priority.
    Normal,
    /// Below a gate: heavy work whose time no gate compares (a cut, idle
    /// work, a mutation run). A gate running beside it gets the CPU first;
    /// when the host has room it runs at full speed, on every core and at
    /// full disk. Inherited by every process it starts.
    Background,
}

impl Priority {
    /// The program and arguments that start `sh` at this priority.
    fn launcher(self) -> &'static [&'static str] {
        match self {
            Priority::Normal => &[],
            // A nice of 10 alone: the scheduler gives a normal-priority
            // gate the CPU first when they compete, and leaves room below
            // (a background command's own heavy commands go lower still).
            // Not Darwin's background band (`taskpolicy -b`): it holds
            // the tree to the efficiency cores and throttles its disk even
            // when nothing else needs them.
            Priority::Background => &["nice", "-n", "10"],
        }
    }
}

/// How many of its last lines a run keeps.
pub const TAIL_LINES: usize = 60;

/// The heavy entry a waiter that execs the installed binary keeps: its own,
/// never a step's.
pub const PLACE: &str = "FACTORIUM_HEAVY_PLACE";

/// What tells a landing's gate the commit its layer was merged onto: that gate's own, never
/// inherited by a run started from inside one.
pub const MERGED_ONTO: &str = "FACTORIUM_MERGED_ONTO";

/// How long an ended run's processes get to exit after TERM before KILL.
pub const GRACE: Duration = Duration::from_secs(2);

/// Runs `line` with `sh -c` in `dir` at `priority`, with `env` added, in a
/// session of its own, ending it after `limit`. `started` is told the
/// session as it starts; `stop` is asked every 20ms whether to end it
/// early.
pub fn run(
    dir: &Path,
    line: &str,
    env: &[(String, String)],
    limit: Duration,
    priority: Priority,
    started: &dyn Fn(u32),
    stop: &dyn Fn() -> bool,
) -> Ran {
    let at = Instant::now();
    let log = std::env::temp_dir().join(format!("factorium-run-{}-{:?}", std::process::id(), at));
    let file = match std::fs::File::create(&log) {
        Ok(f) => f,
        Err(e) => return Ran::failed(format!("cannot make {}: {e}", log.display())),
    };
    let mut cmd = match priority.launcher() {
        [] => Command::new("sh"),
        [program, args @ ..] => {
            let mut c = Command::new(program);
            c.args(args).arg("sh");
            c
        }
    };
    cmd.arg("-c").arg(format!("exec 2>&1; {line}")).current_dir(dir).stdin(Stdio::null());
    cmd.stdout(file);
    in_own_session(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = match cmd.spawn_alone() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&log);
            return Ran::failed(format!("cannot start sh: {e}"));
        }
    };
    started(child.id());
    let (waited, timed_out, ended) = wait_session(child.id(), at, limit, stop);
    let said = read_lossy(&log);
    let _ = std::fs::remove_file(&log);
    let code = waited.and_then(|(status, _)| status.code());
    let signal = waited.and_then(|(status, _)| status.signal());
    let cpu_ms = waited.filter(|_| !ended).map(|(_, cpu_ms)| cpu_ms);
    let took_ms = at.elapsed().as_millis() as u64;
    let ended_why = if timed_out {
        None
    } else if ended {
        Some("stopped".into())
    } else if let Some(sig) = signal {
        Some(signal_said(sig))
    } else if code.is_none() {
        Some("ended with no exit code".into())
    } else {
        None
    };
    Ran { ok: !ended && code == Some(0), code, tail: tail(&said), said, took_ms, cpu_ms, timed_out, ended: ended_why }
}

/// Polls session leader `pid` until it exits, ending its session at `limit`
/// or when `stop` says so.
fn wait_session(
    pid: u32,
    at: Instant,
    limit: Duration,
    stop: &dyn Fn() -> bool,
) -> (Option<(ExitStatus, u64)>, bool, bool) {
    let (mut timed_out, mut ended) = (false, false);
    let waited = loop {
        match reaped(pid) {
            Ok(Some(waited)) => break Some(waited),
            Ok(None) => {}
            Err(_) => break None,
        }
        if !ended && (at.elapsed() >= limit || stop()) {
            timed_out = at.elapsed() >= limit;
            ended = true;
            end(pid);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    (waited, timed_out, ended)
}

/// The child `pid`, if it ended: how, and the CPU time, ms, it and its
/// descendants took, but those nobody waited for.
#[allow(unsafe_code)]
fn reaped(pid: u32) -> std::io::Result<Option<(ExitStatus, u64)>> {
    let (mut status, mut used) = (0, unsafe { std::mem::zeroed::<libc::rusage>() });
    // SAFETY: wait4 writes one status and one rusage into the two given it.
    match unsafe { libc::wait4(pid as libc::pid_t, &mut status, libc::WNOHANG, &mut used) } {
        -1 => Err(std::io::Error::last_os_error()),
        0 => Ok(None),
        _ => {
            // Only tv_usec's type differs between macOS and Linux.
            #[allow(clippy::unnecessary_cast)]
            let ms = |t: libc::timeval| t.tv_sec as u64 * 1000 + t.tv_usec as u64 / 1000;
            Ok(Some((ExitStatus::from_raw(status), ms(used.ru_utime) + ms(used.ru_stime))))
        }
    }
}

/// Starts `cmd` as the leader of a new session (and so of a new process
/// group): every process it starts stays in that session, whatever group
/// or parent it moves to, unless it starts a session of its own. It inherits neither [`PLACE`]
/// nor [`MERGED_ONTO`].
#[allow(unsafe_code)]
fn in_own_session(cmd: &mut Command) {
    cmd.env_remove(PLACE).env_remove(MERGED_ONTO);
    // SAFETY: setsid is async-signal-safe and touches no memory of the
    // parent: it may run between fork and exec. One line: the child's
    // coverage is lost at exec, so a line of its own would read uncovered.
    let start = || if unsafe { libc::setsid() } == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    unsafe { cmd.pre_exec(start) };
}

/// The last lines of `said`.
pub fn tail(said: &str) -> String {
    let lines: Vec<&str> = said.lines().collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

/// What [`Programs::run_kept`] runs: the program, its streams and its exit code in files of `$1`,
/// the code last and whole, before this shell, its session's leader, ends.
const KEEPS: &str =
    r#"d=$1; shift; "$@" >"$d/out" 2>"$d/err"; c=$?; echo $c >"$d/code.part"; mv "$d/code.part" "$d/code"; exit $c"#;

fn read_lossy(path: &Path) -> String {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Waits for the kept run in `session` ([`Programs::run_kept`], its files in `kept`), a child of
/// this process, though a program it ran before started it: ended after `limit` or once `stop`.
pub fn rejoin(kept: &Path, session: u32, limit: Duration, stop: &dyn Fn() -> bool) -> SessionRan {
    let at = Instant::now();
    // Its status is read from its file: who waited for it may have been replaced since.
    let (waited, timed_out, ended) = wait_session(session, at, limit, stop);
    let (out, err) = (read_lossy(&kept.join("out")), read_lossy(&kept.join("err")));
    let code = std::fs::read_to_string(kept.join("code")).ok().and_then(|c| c.trim().parse().ok());
    let signal = waited.and_then(|(status, _)| status.signal());
    let said = Said { ok: !ended && code == Some(0), out, err };
    SessionRan { said, code, signal, took_ms: at.elapsed().as_millis() as u64, timed_out, ended, spawn_err: None }
}

/// Ends every process of session `session`, a run's: TERM, then KILL what
/// is left once they had [`GRACE`] to exit, and answers once they are gone
/// (a killed one that will not go is waited for no longer than that again).
/// Each round signals, at every look, what the session holds that it has not
/// signalled yet: a process started meanwhile (a TERMed swift-build goes on
/// starting compilers, each in a group of its own) gets the round's signal
/// too, and none outlives the KILL round.
/// The one way a run is ended, whoever ends it: its limit, its stop (the
/// hold bound, the host no longer idle), an unqueue from another process, or
/// whoever finds its waiter dead ([`end_left`]).
pub fn end(session: u32) {
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        let (deadline, mut signalled) = (Instant::now() + GRACE, std::collections::BTreeSet::new());
        while crate::procs::signal_session(session, signal, &mut signalled) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Ends what is left of a run whose waiter died: session `session`, whose
/// leader started at `began` ([`crate::procs::began`]), if it is that run's
/// still. Nobody waited for the run, so its number may since be another's:
/// one whose leader started at another time is left alone. Its leader gone,
/// what is in it is the run's, as no process takes a number a live session
/// has, unless the host started since.
pub fn end_left(session: u32, began: Option<i64>) {
    use crate::procs::began as start_of;
    let own = match start_of(session) {
        Some(leader) => began == Some(leader),
        None => began.zip(start_of(1)).is_some_and(|(run, host)| run >= host),
    };
    if own {
        end(session);
    }
}

/// What a program answered: whether it succeeded, and what it printed on
/// each stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl Said {
    /// What it printed, or why it failed (`program args: stderr`).
    pub fn result(self, program: &str, args: &[&str]) -> Result<String, String> {
        match self.ok {
            true => Ok(self.out),
            false => Err(format!("{program} {}: {}", args.join(" "), self.err.trim())),
        }
    }
}

/// launchd jobs as launchctl sees them. A failed print means the job is absent.
pub struct Launchctl<'a>(pub &'a dyn Programs);

impl Launchctl<'_> {
    pub fn loaded(&self, target: &str) -> bool {
        self.0.run("launchctl", &["print", target]).ok
    }

    pub fn bootout(&self, target: &str) -> Result<(), String> {
        self.0.run("launchctl", &["bootout", target]).result("launchctl", &["bootout", target]).map(drop)
    }

    pub fn bootstrap(&self, domain: &str, file: &Path) -> Result<(), String> {
        let path = file.to_string_lossy();
        let args = ["bootstrap", domain, &path];
        self.0.run("launchctl", &args).result("launchctl", &args).map(drop)
    }
}

/// How a program run in its own session ended ([`Programs::run_session`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionRan {
    pub said: Said,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub took_ms: u64,
    pub timed_out: bool,
    pub ended: bool,
    pub spawn_err: Option<String>,
}

/// Running a program to its end and reading its answer: the one way the app
/// reaches the backend, brew and stablehand. A scenario stands in here with recorded
/// answers, so what the app makes of them runs as it does for real.
pub trait Programs: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Said;

    /// As [`Programs::run`], with each `(name, value)` of `env` set in its
    /// environment. A stand-in that reads no environment needs no other way.
    fn run_env(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Said {
        let _ = env;
        self.run(program, args)
    }

    /// As [`Programs::run`], but answers by `limit`: `None` when the
    /// program had not ended by then, and it is ended. One whose answers
    /// come at once (a stand-in that holds none up) needs no other way.
    fn run_within(&self, program: &str, args: &[&str], limit: Duration) -> Option<Said> {
        let _ = limit;
        Some(self.run(program, args))
    }

    /// Like run_within, with private input on stdin instead of the command line.
    fn run_with_input(&self, _program: &str, _args: &[&str], _limit: Duration, _input: String) -> Option<Said> {
        None
    }

    /// Runs `program` with `args` in a session of its own (never inheriting
    /// [`PLACE`]), ending it after `limit` or when `stop` returns `true`.
    /// `started` is told the session pid as it starts.
    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        let _ = (limit, started, stop);
        let said = self.run(program, args);
        let code = said.ok.then_some(0).or(Some(1));
        SessionRan { said, code, ..SessionRan::default() }
    }

    /// As [`Programs::run_session`], but what it prints and how it ends go to files in the directory
    /// `kept`, not to this process: it runs on through an exec of another program in this one's
    /// place, which [`rejoin`]s it.
    fn run_kept(
        &self,
        program: &str,
        args: &[&str],
        kept: &Path,
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", KEEPS, "sh"]).arg(kept).arg(program).args(args);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        in_own_session(&mut cmd);
        match cmd.spawn_alone() {
            Ok(child) => {
                started(child.id());
                rejoin(kept, child.id(), limit, stop)
            }
            Err(e) => SessionRan { spawn_err: Some(format!("sh: {e}")), ..SessionRan::default() },
        }
    }

    /// Starts `program` to run on beside the app, its stdin held open, each line it prints
    /// read as it comes ([`crate::follow`]): a listener.
    fn follow(&self, program: &str, args: &[&str]) -> Box<dyn crate::Followed> {
        crate::follow::start(program, args)
    }

    /// Whether `program` is found on `PATH`: a file there that may be run.
    fn found(&self, program: &str) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let runnable = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if program.contains('/') {
            return runnable(Path::new(program));
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).any(|d| runnable(&d.join(program)))
    }
}

/// The real programs, found on `PATH`.
pub struct System;

impl Programs for System {
    fn run(&self, program: &str, args: &[&str]) -> Said {
        self.run_env(program, args, &[])
    }

    fn run_env(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Said {
        match Command::new(program).args(args).envs(env.iter().copied()).stdin(Stdio::null()).output_alone() {
            Ok(out) => Said {
                ok: out.status.success(),
                out: String::from_utf8_lossy(&out.stdout).into_owned(),
                err: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(e) => Said { ok: false, out: String::new(), err: format!("{program}: {e}") },
        }
    }

    fn run_within(&self, program: &str, args: &[&str], limit: Duration) -> Option<Said> {
        self.run_with_input(program, args, limit, String::new())
    }

    fn run_with_input(&self, program: &str, args: &[&str], limit: Duration, input: String) -> Option<Said> {
        let (mut child, out, err) = match spawn_piped(program, args, false, input) {
            Ok(started) => started,
            Err(e) => return Some(Said { ok: false, out: String::new(), err: e }),
        };
        let at = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if at.elapsed() < limit => std::thread::sleep(Duration::from_millis(5)),
                _ => break None,
            }
        };
        let Some(status) = status else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        Some(collect(status.success(), out, err))
    }

    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        let at = Instant::now();
        let (child, out, err) = match spawn_piped(program, args, true, String::new()) {
            Ok(started) => started,
            Err(e) => {
                let took_ms = at.elapsed().as_millis() as u64;
                return SessionRan { spawn_err: Some(e), took_ms, ..SessionRan::default() };
            }
        };
        started(child.id());
        let (waited, timed_out, ended) = wait_session(child.id(), at, limit, stop);
        let code = waited.and_then(|(status, _)| status.code());
        let signal = waited.and_then(|(status, _)| status.signal());
        let took_ms = at.elapsed().as_millis() as u64;
        let said = collect(!ended && code == Some(0), out, err);
        SessionRan { said, code, signal, took_ms, timed_out, ended, spawn_err: None }
    }
}

type Pipes = (std::process::Child, std::thread::JoinHandle<String>, std::thread::JoinHandle<String>);

/// Spawns `program` with piped stdout/stderr and drain threads, optionally in a
/// session of its own without inheriting [`PLACE`].
fn spawn_piped(program: &str, args: &[&str], own_session: bool, input: String) -> Result<Pipes, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if own_session {
        in_own_session(&mut cmd);
    }
    let mut child = cmd.spawn_alone().map_err(|e| format!("{program}: {e}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        // A program that never reads must still be ended at its limit.
        std::thread::spawn(move || {
            let _ = pipe.write_all(input.as_bytes());
        });
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    Ok((child, out, err))
}

fn collect(ok: bool, out: std::thread::JoinHandle<String>, err: std::thread::JoinHandle<String>) -> Said {
    let text = |t: std::thread::JoinHandle<String>| t.join().unwrap_or_default();
    Said { ok, out: text(out), err: text(err) }
}

/// Reads `stream` to its end on a thread of its own, so a full pipe never
/// holds its program up.
fn drain<R: Read + Send + 'static>(stream: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut r) = stream {
            let _ = r.read_to_string(&mut text);
        }
        text
    })
}
