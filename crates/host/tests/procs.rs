//! The host's processes as `ps` lists them: a worker's process, and one
//! beneath it, with what each has spent and what its standard input is.

use std::io::Read;
use std::process::{Command, Stdio};

use factorium_host::procs;

/// Run by the test below as a worker's process: starts `cat` on its own
/// stdin, a platform binary whose environment `ps` does not show, and
/// waits for it.
#[test]
#[ignore = "the worker's process a_worker_s_process_and_one_beneath_it_are_listed_with_their_cpu_time_age_and_stdin runs"]
fn worker_process() {
    let mut cat = Command::new("cat").stdout(Stdio::null()).spawn().expect("cat starts");
    cat.wait().unwrap();
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}

#[test]
fn a_worker_s_process_and_one_beneath_it_are_listed_with_their_cpu_time_age_and_stdin() {
    let tag = format!("procs-test-{}", std::process::id());
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "worker_process", "--test-threads=1"])
        .env("FACTORIUM_WORKER", &tag)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("the worker's process starts");
    let pid = worker.id();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let listed = procs::list();
    let me = listed.iter().find(|p| p.pid == pid).cloned();
    let cat = listed.iter().find(|p| p.ppid == pid && p.command == "cat").cloned();
    drop(worker.stdin.take());
    worker.wait().unwrap();
    let me = me.expect("the worker's process is listed");
    assert_eq!(me.worker.as_deref(), Some(tag.as_str()), "{me:?}");
    assert_eq!(me.stdin.as_deref(), Some("pipe"), "{me:?}");
    assert!((1..60).contains(&me.elapsed_s), "started over a second ago: {me:?}");
    let cat = cat.expect("cat beneath it is listed");
    assert_eq!(cat.worker, None, "ps shows no environment of a platform binary: {cat:?}");
    assert_eq!(cat.stdin.as_deref(), Some("pipe"), "read as it is beneath a worker's process: {cat:?}");
    assert!(cat.cpu_cs < 100, "it only waits: {cat:?}");
}
