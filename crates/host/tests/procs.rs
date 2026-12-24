//! The host's processes as `ps` lists them: a worker's process, and one
//! beneath it, with what each has spent and what its standard input is.

use factorium_host::fork::Alone as _;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use factorium_host::{Host, Machine, Proc, procs};

/// Run by the tests below as a worker's process: spends a third of a
/// second of CPU time, starts `cat` on its own stdin, a platform binary
/// whose environment `ps` does not show, and waits for it.
#[test]
#[ignore = "the worker's process the tests below run"]
fn worker_process() {
    while cpu_ms() < 330 {
        std::hint::black_box(0);
    }
    let mut cat = Command::new("cat").stdout(Stdio::null()).spawn_alone().expect("cat starts");
    cat.wait().unwrap();
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}

/// The CPU time this process has used, in ms.
#[allow(unsafe_code)]
fn cpu_ms() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage writes one `rusage` into what it is given.
    let usage = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        usage.assume_init()
    };
    let ms = |t: libc::timeval| u64::try_from(t.tv_sec).unwrap() * 1000 + u64::try_from(t.tv_usec).unwrap() / 1000;
    ms(usage.ru_utime) + ms(usage.ru_stime)
}

/// The worker's process run on `stdin` with `tag`, and `cat` beneath it, as listed
/// once both have run a while, and every process listed then; `close` then ends them.
fn listed(tag: &str, stdin: Stdio, close: impl FnOnce()) -> (Proc, Proc, Vec<Proc>) {
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "worker_process", "--test-threads=1"])
        .env("FACTORIUM_WORKER", tag)
        .stdin(stdin)
        .stdout(Stdio::null())
        .spawn_alone()
        .expect("the worker's process starts");
    let pid = worker.id();
    let found = |all: &[Proc]| {
        let me = all.iter().find(|p| p.pid == pid && p.elapsed_s >= 1)?.clone();
        Some((me, all.iter().find(|p| p.ppid == pid && p.command == "cat")?.clone()))
    };
    let mut all = procs::list();
    for _ in 0..300 {
        if found(&all).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        all = procs::list();
    }
    close();
    drop(worker.stdin.take());
    worker.wait().unwrap();
    let (me, cat) = found(&all).expect("the worker's process, up a second, and cat beneath it are listed");
    (me, cat, all)
}

#[test]
fn a_worker_s_process_and_one_beneath_it_are_listed_with_their_cpu_time_age_and_stdin() {
    let tag = format!("procs-test-{}", std::process::id());
    let (me, cat, all) = listed(&tag, Stdio::piped(), || ());
    assert_eq!(me.worker.as_deref(), Some(tag.as_str()), "{me:?}");
    assert_eq!(me.stdin.as_deref(), Some("pipe"), "{me:?}");
    assert!((1..60).contains(&me.elapsed_s), "started over a second ago: {me:?}");
    assert_eq!(cat.worker, None, "ps shows no environment of a platform binary: {cat:?}");
    assert_eq!(cat.stdin.as_deref(), Some("pipe"), "read as it is beneath a worker's process: {cat:?}");
    assert_eq!(cat.stdin_open, cfg!(target_os = "macos"), "its writer lives, told on macOS alone: {cat:?}");
    assert!(cat.cpu_cs < 100, "it only waits: {cat:?}");
    if cfg!(target_os = "macos") {
        assert!((33..1000).contains(&me.cpu_cs), "`ps` shows its third of a second: {me:?}");
    }
    let read = procs::beneath(&all, |p| p.worker.is_some());
    let other = all.iter().filter(|p| !read.contains(&p.pid)).find(|p| p.stdin.is_some());
    assert_eq!(other, None, "no stdin is read of a process beneath no worker's");
}

#[test]
fn a_worker_s_process_reading_a_socket_is_listed_with_stdin_a_socket() {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let stdin = Stdio::from(std::os::fd::OwnedFd::from(theirs));
    let (me, cat, _) = listed(&format!("procs-socket-test-{}", std::process::id()), stdin, || drop(ours));
    assert_eq!((me.stdin.as_deref(), cat.stdin.as_deref()), (Some("socket"), Some("socket")));
}

/// `echo script | python3 -`: what reads a stdin already at its end does not wait on it.
#[test]
fn a_stdin_whose_writer_is_gone_is_not_open() {
    let machine = Machine::new(std::env::temp_dir());
    assert!(!machine.terminate(0), "0 names no process");
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut piped = Command::new("sleep").arg("60").stdin(Stdio::piped()).spawn_alone().unwrap();
    let mut socket =
        Command::new("sleep").arg("60").stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs))).spawn_alone().unwrap();
    let writer = piped.stdin.take().unwrap();
    let open = || (procs::stdin_open(piped.id()), procs::stdin_open(socket.id()));
    let before = open();
    drop((writer, ours));
    // Under load macOS can still report both peers open just after the writers close.
    // Wait for both closures while the readers are still alive.
    let at = Instant::now();
    let mut after = open();
    while after != (false, false) && at.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        after = open();
    }
    for child in [&mut piped, &mut socket] {
        assert!(machine.terminate(child.id()));
        assert!(!child.wait().unwrap().success(), "TERM ended it");
    }
    let told = cfg!(target_os = "macos");
    assert_eq!((before, after), ((told, told), (false, false)));
}
