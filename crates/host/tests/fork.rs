//! What a program this process starts copies of it: nothing a thread beside it holds.

use std::process::Command;
use std::time::Duration;

use factorium_host::Lock;
use factorium_host::fork::Alone;

/// Threads that each start programs that run on, and between them read the output of one that
/// ends: it is read to its end though the others run still.
#[test]
fn a_program_s_output_ends_with_it_whatever_else_was_started_meanwhile() {
    let (ended, all) = std::sync::mpsc::channel();
    for _ in 0..THREADS {
        let ended = ended.clone();
        std::thread::spawn(move || {
            let mut on = Vec::new();
            for _ in 0..16 {
                on.push(Command::new("sleep").arg("60").spawn_alone().unwrap());
                (0..4).for_each(|_| assert!(Command::new("true").output_alone().unwrap().status.success()));
            }
            ended.send(on).unwrap();
        });
    }
    let read: Vec<_> = (0..THREADS).map_while(|_| all.recv_timeout(Duration::from_secs(20)).ok()).collect();
    let threads = read.len();
    for mut on in read.into_iter().flatten() {
        on.kill().unwrap();
        on.wait().unwrap();
    }
    assert_eq!(threads, THREADS, "threads whose programs' outputs ended");
}

const THREADS: usize = 12;

/// A child forked while a lock was held has a copy of its file until it execs, as `copy` is here.
#[test]
fn a_lock_let_go_is_free_though_a_copy_of_its_file_is_open() {
    let path = std::env::temp_dir().join(format!("factorium-host-lock-{}", std::process::id()));
    let file = std::fs::File::create(&path).unwrap();
    file.try_lock().unwrap();
    let (copy, lock) = (file.try_clone().unwrap(), Lock(file));
    assert!(factorium_host::held(&path));
    drop(lock);
    assert!(!factorium_host::held(&path));
    std::fs::File::open(&path).unwrap().try_lock().unwrap();
    drop(copy);
    std::fs::remove_file(&path).unwrap();
}
