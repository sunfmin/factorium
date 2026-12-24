//! The host's processes, as `ps` lists them, each with the worker it runs
//! for: the `FACTORIUM_WORKER` its environment holds.

use std::collections::HashMap;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::fork::Alone;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// Percent of one core.
    pub cpu: f64,
    /// Resident memory, in KiB.
    pub rss_kib: u64,
    /// The command, as `ps` shows it.
    pub command: String,
    /// The worker it runs for, when its environment names one.
    pub worker: Option<String>,
    /// It has ended and its parent has not reaped it yet (`ps` state `Z`).
    #[serde(default)]
    pub zombie: bool,
    /// The CPU time it has used since it started, in hundredths of a second.
    #[serde(default)]
    pub cpu_cs: u64,
    /// How long ago it started, in seconds.
    #[serde(default)]
    pub elapsed_s: u64,
    /// What its standard input is (`pipe`, `socket`, `file`), read only for
    /// a process a worker's environment names and those beneath it; `None`
    /// when closed or not read.
    #[serde(default)]
    pub stdin: Option<String>,
    /// Its standard input is a pipe or a socket something may still write
    /// to ([`stdin_open`]), read with `stdin`.
    #[serde(default)]
    pub stdin_open: bool,
}

const TAG: &str = "FACTORIUM_WORKER=";

/// Every process of this user; for each a worker's environment names, and
/// each beneath one, what its standard input is. `ps -E` shows no
/// environment of a platform binary (`/bin/zsh`, `/usr/bin/python3`,
/// `grep`), so a worker's own commands are found by their parents.
pub fn list() -> Vec<Proc> {
    let user = std::env::var("USER").unwrap_or_default();
    let mut ps = Command::new("ps");
    ps.args(["-ww", "-E", "-o", "pid=,ppid=,stat=,pcpu=,rss=,time=,etime=,command="]);
    if user.is_empty() {
        ps.arg("-ax")
    } else {
        ps.args(["-U", &user])
    };
    let Ok(out) = ps.output_alone() else { return Vec::new() };
    let mut procs: Vec<Proc> = String::from_utf8_lossy(&out.stdout).lines().filter_map(parse).collect();
    let read = beneath(&procs, |p| p.worker.is_some());
    for p in procs.iter_mut().filter(|p| read.contains(&p.pid) && !p.zombie) {
        p.stdin = stdin_of(p.pid);
        p.stdin_open = stdin_open(p.pid);
    }
    procs
}

fn parse(line: &str) -> Option<Proc> {
    let mut words = line.split_whitespace();
    let pid = words.next()?.parse().ok()?;
    let ppid = words.next()?.parse().ok()?;
    let zombie = words.next()?.starts_with('Z');
    let cpu = words.next()?.parse().ok()?;
    let rss_kib = words.next()?.parse().ok()?;
    let cpu_cs = clock(words.next()?, 100)?;
    let elapsed_s = clock(words.next()?, 1)?;
    let rest: Vec<&str> = words.collect();
    let worker = rest.iter().find_map(|w| w.strip_prefix(TAG)).map(str::to_string);
    let command = rest.iter().take_while(|w| !w.contains('=') || !w.chars().next().is_some_and(char::is_uppercase));
    let command = command.copied().collect::<Vec<_>>().join(" ");
    Some(Proc { pid, ppid, cpu, rss_kib, command, worker, zombie, cpu_cs, elapsed_s, stdin: None, stdin_open: false })
}

/// The pids of the processes of `all` that `root` picks, and of every one beneath them.
pub fn beneath(all: &[Proc], root: impl Fn(&Proc) -> bool) -> std::collections::BTreeSet<u32> {
    let mut pids: std::collections::BTreeSet<u32> = all.iter().filter(|p| root(p)).map(|p| p.pid).collect();
    while let Some(p) = all.iter().find(|p| pids.contains(&p.ppid) && !pids.contains(&p.pid)) {
        pids.insert(p.pid);
    }
    pids
}

/// A time as `ps` shows it, `[[dd-]hh:]mm:ss[.cc]`, in `per_s`ths of a second.
fn clock(said: &str, per_s: u64) -> Option<u64> {
    let (days, rest) = match said.split_once('-') {
        Some((d, rest)) => (d.parse::<u64>().ok()?, rest),
        None => (0, said),
    };
    let (whole, frac) = rest.split_once('.').unwrap_or((rest, ""));
    let s = days * 86_400 + whole.split(':').try_fold(0, |acc, part| Some(acc * 60 + part.parse::<u64>().ok()?))?;
    let cs: u64 = frac.get(..2).unwrap_or(frac).parse().unwrap_or(0);
    Some(s * per_s + cs * per_s / 100)
}

/// What `pid`'s descriptor 0 is: `pipe`, `socket` or `file` (a terminal among them).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn stdin_of(pid: u32) -> Option<String> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut fds = [libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; 256];
    let size = libc::c_int::try_from(size_of_val(&fds)).ok()?;
    // SAFETY: proc_pidinfo writes at most `size` bytes into `fds`.
    let wrote = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size) };
    let n = usize::try_from(wrote).ok()? / size_of::<libc::proc_fdinfo>();
    let zero = fds.get(..n)?.iter().find(|f| f.proc_fd == 0)?;
    let kind = match zero.proc_fdtype as libc::c_int {
        libc::PROX_FDTYPE_PIPE => "pipe",
        libc::PROX_FDTYPE_SOCKET => "socket",
        _ => "file",
    };
    Some(kind.into())
}

/// What `pid`'s descriptor 0 is: `pipe`, `socket` or `file` (a terminal among them).
#[cfg(not(target_os = "macos"))]
fn stdin_of(pid: u32) -> Option<String> {
    let to = std::fs::read_link(format!("/proc/{pid}/fd/0")).ok()?;
    let kind = match to.to_string_lossy().split_once(':') {
        Some(("pipe", _)) => "pipe",
        Some(("socket", _)) => "socket",
        _ => "file",
    };
    Some(kind.into())
}

/// Whether `pid`'s descriptor 0 is a pipe or a socket whose other end is
/// open: a read of it waits, where one whose writer is gone is at its end
/// (`echo script | python3 -`, its script read whole). Read at the offsets
/// of `<sys/proc_info.h>`'s `pipe_fdinfo` and `socket_fdinfo`, which libc
/// does not declare.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn stdin_open(pid: u32) -> bool {
    /// `PROC_PIDFDPIPEINFO`, its size, and where its `pipe_peerhandle` is: 0 once the peer is closed.
    const PIPE: (libc::c_int, usize, usize) = (6, 184, 168);
    /// `PROC_PIDFDSOCKETINFO`, its size, and where its `soi_state` is.
    const SOCKET: (libc::c_int, usize, usize) = (3, 792, 192);
    /// `SOI_S_CANTRCVMORE`: its peer sends no more.
    const CANT_RECEIVE: u8 = 0x20;
    let Ok(pid) = libc::c_int::try_from(pid) else { return false };
    let read = |(flavor, size, at): (libc::c_int, usize, usize)| {
        let mut info = [0u8; 1024];
        // SAFETY: proc_pidfdinfo writes at most the 1024 bytes of `info`.
        let wrote = unsafe { libc::proc_pidfdinfo(pid, 0, flavor, info.as_mut_ptr().cast(), 1024) };
        (usize::try_from(wrote) == Ok(size)).then(|| info[at..at + 8].to_vec())
    };
    read(PIPE).is_some_and(|peer| peer.iter().any(|b| *b != 0))
        || read(SOCKET).is_some_and(|state| state[0] & CANT_RECEIVE == 0)
}

/// Never on Linux, where `/proc` does not say whether a pipe's other end is open.
#[cfg(not(target_os = "macos"))]
pub fn stdin_open(_: u32) -> bool {
    false
}

/// Raises this process's soft open-files limit to its hard one, capped on
/// macOS at `kern.maxfilesperproc` (a soft limit above it is refused), and
/// never lowers it: what it starts inherits it. launchd starts a service with
/// a soft limit of 256, which a daemon's tick of parallel fetches and backend
/// calls ran past (`Too many open files`, 2026-12-15). A limit it cannot
/// read or raise is left as it was.
#[allow(unsafe_code)]
pub fn open_files_raised() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit writes only `limit`.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return;
    }
    let want = per_process_most().map_or(limit.rlim_max, |most| limit.rlim_max.min(most));
    if limit.rlim_cur < want {
        limit.rlim_cur = want;
        // SAFETY: setrlimit only reads `limit`.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
    }
}

/// The most open files the kernel lets one process have: `kern.maxfilesperproc`
/// on macOS; elsewhere the hard limit says it.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn per_process_most() -> Option<libc::rlim_t> {
    let (mut most, mut len) = (0 as libc::c_int, size_of::<libc::c_int>());
    // SAFETY: sysctlbyname writes at most `len` bytes into `most`, and `len`.
    let read = unsafe {
        libc::sysctlbyname(c"kern.maxfilesperproc".as_ptr(), (&raw mut most).cast(), &mut len, std::ptr::null_mut(), 0)
    };
    (read == 0 && most > 0).then_some(most as libc::rlim_t)
}

#[cfg(not(target_os = "macos"))]
fn per_process_most() -> Option<libc::rlim_t> {
    None
}

/// Every process on the host, any user's, with its parent.
pub fn parents() -> HashMap<u32, u32> {
    // The system ps, not one first on PATH: a test counts the ticks by that one.
    let Ok(out) = Command::new("/bin/ps").args(["-ax", "-o", "pid=,ppid="]).output_alone() else {
        return HashMap::new();
    };
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
    };
    String::from_utf8_lossy(&out.stdout).lines().filter_map(row).collect()
}

/// Reaps every child this process has as it calls this, each on a thread of
/// its own that waits for it to end: called first thing by a process that
/// `exec`ed into being, before it starts any child itself, since then every
/// child it has was started by the image it replaced, which held the only
/// handles to wait on them (a daemon's listeners and gates, when it swaps to
/// a new binary). Unreaped, each would stay a zombie as long as this process
/// lives.
#[allow(unsafe_code)]
pub fn reap_inherited() {
    let me = std::process::id();
    for pid in parents().into_iter().filter(|(_, parent)| *parent == me).map(|(pid, _)| pid as libc::pid_t) {
        // SAFETY: waitpid writes only the status it is handed; `pid` is a
        // child of this process no handle of its own waits on.
        std::thread::spawn(move || unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) });
    }
}

/// When `pid` started, seconds since the epoch, if it is there: asked of `ps`, which tells it of
/// any user's process.
pub fn began(pid: u32) -> Option<i64> {
    let mut ps = Command::new("ps");
    ps.args(["-o", "lstart=", "-p", &pid.to_string()]).env("TZ", "UTC").env("LC_ALL", "C");
    let said =
        String::from_utf8_lossy(&ps.output_alone().ok()?.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    let at = jiff::civil::DateTime::strptime("%a %b %d %H:%M:%S %Y", said).ok()?;
    Some(at.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_second())
}

/// The live processes of session `session`: what a run started in a
/// session of its own, however its processes regrouped (`setpgid`) or were
/// reparented since; only `setsid` leaves it. Zombies are left out: they
/// are ended, only not yet reaped. Read with `getsid`, as neither `ps`'s
/// `sess` nor a process's environment is readable on macOS 27.
pub fn in_session(session: u32) -> Vec<u32> {
    let me = std::process::id();
    let Ok(out) = Command::new("ps").args(["-ax", "-o", "pid=,stat="]).output_alone() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid: u32 = words.next()?.parse().ok()?;
            let live = !words.next()?.starts_with('Z');
            (live && pid != me && session_of(pid) == Some(session)).then_some(pid)
        })
        .collect()
}

/// Sends `signal` to each live process of session `session` not yet in
/// `signalled`, and adds it there; answers how many live processes the
/// session has, signalled now or before. Each is checked again to be in that
/// session just before, and this process's own session is never signalled
/// (it answers 0): a wrong listing cannot reach past the session (a mutant
/// of `in_session` that matched every other session once signalled all the
/// owner's processes).
#[allow(unsafe_code)]
pub fn signal_session(session: u32, signal: libc::c_int, signalled: &mut std::collections::BTreeSet<u32>) -> usize {
    if session <= 1 || session_of(std::process::id()) == Some(session) {
        return 0;
    }
    let live: Vec<u32> = in_session(session).into_iter().filter(|p| session_of(*p) == Some(session)).collect();
    for &pid in &live {
        let Ok(id) = libc::pid_t::try_from(pid) else { continue };
        if signalled.contains(&pid) {
            continue;
        }
        // SAFETY: kill only signals a process; no memory is shared.
        if unsafe { libc::kill(id, signal) } == 0 {
            signalled.insert(pid);
        }
    }
    live.len()
}

/// The session `pid` is in, if it lives.
#[allow(unsafe_code)]
pub(crate) fn session_of(pid: u32) -> Option<u32> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: getsid reads the kernel's process table; no memory is shared.
    let sid = unsafe { libc::getsid(pid) };
    u32::try_from(sid).ok()
}

/// Whether `pid` lives (a zombie not yet reaped counts): asked of the kernel
/// with `kill(pid, 0)`, not by starting `kill`, as each waiting heavy
/// command asks it of every entry twice a second (factorium#194).
#[allow(unsafe_code)]
pub fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 only checks that the process exists; none is sent.
    let answered = unsafe { libc::kill(pid, 0) };
    answered == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Sends TERM to `pid` alone; whether it could be signalled.
#[allow(unsafe_code)]
pub fn terminate(pid: u32) -> bool {
    // 0 is this process's own group, not a process.
    let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0) else { return false };
    // SAFETY: kill only signals a process; no memory is shared.
    unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
}

/// Runs `program` in place of this process, as the same pid, handed `args`
/// and this process's environment with `var` set; answers only if it cannot.
/// The environment it hands is its own copy: std's `CommandExt::exec` points
/// the process's `environ` at its copy while it tries, under a lock other
/// readers share, and frees it when the exec fails, so a thread starting a
/// program meanwhile read freed memory (a NUL byte in a git argument, or a
/// crash). A failed exec here leaves the process as it was.
#[allow(unsafe_code)]
pub fn exec(
    program: &std::path::Path,
    args: impl IntoIterator<Item = std::ffi::OsString>,
    var: (&str, &str),
) -> std::io::Error {
    use std::ffi::{CString, OsString};
    use std::os::unix::ffi::OsStrExt;
    let c = |s: &std::ffi::OsStr| {
        CString::new(s.as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "nul byte found in provided data"))
    };
    let own = std::env::vars_os().filter(|(k, _)| k != var.0);
    let env = own.chain([(var.0.into(), var.1.into())]).map(|(mut k, v): (OsString, OsString)| {
        k.push("=");
        k.push(v);
        c(&k)
    });
    let argv = std::iter::once(program.as_os_str().to_owned()).chain(args).map(|a| c(&a));
    let (argv, env) = match (argv.collect::<Result<Vec<_>, _>>(), env.collect::<Result<Vec<_>, _>>()) {
        (Ok(argv), Ok(env)) => (argv, env),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let pointers = |v: &[CString]| v.iter().map(|s| s.as_ptr()).chain([std::ptr::null()]).collect::<Vec<_>>();
    let (argp, envp) = (pointers(&argv), pointers(&env));
    // SAFETY: each array ends in a null pointer, and the strings they point
    // at live, unchanged, until execve returns: it only returns on failure.
    unsafe { libc::execve(argv[0].as_ptr(), argp.as_ptr(), envp.as_ptr()) };
    std::io::Error::last_os_error()
}

/// Whether `file` stays open in a program this process runs (`exec`s, or
/// starts), as a lock it holds must through an exec; files open closing in
/// them by default. Answers its descriptor.
#[allow(unsafe_code)]
pub fn kept_across_exec(file: &std::fs::File, kept: bool) -> std::io::Result<i32> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let flags = if kept { 0 } else { libc::FD_CLOEXEC };
    // SAFETY: fcntl sets the flags of a descriptor `file` owns.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd)
}

/// The file at `path` this process was handed open as descriptor `fd` by
/// the image it replaced (`kept_across_exec`), if `fd` is open on that very
/// file: then it is this process's to own, and closes in programs it runs.
#[allow(unsafe_code)]
pub fn inherited(fd: i32, path: &std::path::Path) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::MetadataExt;
    let at = std::fs::metadata(path).ok()?;
    // SAFETY: fstat writes only into `st`, which it is handed. A descriptor
    // not open leaves it zeroed, which no file's device and inode are.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    unsafe { libc::fstat(fd, &raw mut st) };
    // `dev_t` is i32 on macOS, where the conversion does work, and u64 on
    // Linux, where clippy calls it useless.
    #[allow(clippy::useless_conversion)]
    let dev = u64::try_from(st.st_dev).ok()?;
    if dev != at.dev() || st.st_ino != at.ino() {
        return None;
    }
    // SAFETY: `fd` is open on `path`'s file, which nothing else in this
    // process opened as it: it came through the exec, and is owned here.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    kept_across_exec(&file, false).ok()?;
    Some(file)
}
