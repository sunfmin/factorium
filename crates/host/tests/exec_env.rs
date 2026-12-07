//! An exec that fails, beside threads that read the environment: in a
//! process of its own, as an exec touches what the whole process shares.

use factorium_host::procs::exec;

/// An exec that fails leaves this process as it was: the environment the
/// other threads read meanwhile (each program they start is handed a copy)
/// is the process's own throughout, never an exec's that is freed when it
/// fails. std's `CommandExt::exec` points the process's `environ` at its own
/// while it tries, under a lock that lets readers in, so a copy read then held
/// freed memory: a NUL byte in a git argument (`nul byte found in provided
/// data`), or a crash.
#[test]
fn an_exec_that_fails_leaves_the_environment_others_read_whole() {
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    let own: Vec<_> = std::env::vars_os().collect();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let execs = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut failed = 0;
            while !stop.load(Ordering::Relaxed) {
                let e =
                    exec(std::path::Path::new("/nonexistent/factorium"), Vec::new(), ("FACTORIUM_PLACE", "a place"));
                assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}");
                failed += 1;
            }
            failed
        })
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut read = 0;
    while std::time::Instant::now() < until {
        let now: Vec<_> = std::env::vars_os().collect();
        // Named, never their values: an environment holds secrets.
        let nul: Vec<_> = now.iter().filter(|(k, v)| k.as_bytes().contains(&0) || v.as_bytes().contains(&0)).collect();
        assert!(nul.is_empty(), "read {read}: a NUL in {} variables", nul.len());
        let other: Vec<_> = now.iter().filter(|kv| !own.contains(kv)).map(|(k, _)| k).collect();
        assert!(now.len() == own.len() && other.is_empty(), "read {read}: not the process's own: {other:?}");
        read += 1;
    }
    stop.store(true, Ordering::Relaxed);
    assert!(execs.join().unwrap() > 0, "an exec was tried");
}
