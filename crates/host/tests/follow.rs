//! A followed program, as the daemon runs its listeners: its lines read as it prints them, its
//! stdin held open while it runs (a listener exits at its stdin's end), its exit seen.

use std::time::{Duration, Instant};

use factorium_host::{Followed, Printed, Programs, System};

/// What `f` printed until `done` holds of it, or 10 s passed.
fn until(f: &mut dyn Followed, done: impl Fn(&Printed) -> bool) -> Printed {
    let (mut all, at) = (Printed::default(), Instant::now());
    while !done(&all) && at.elapsed() < Duration::from_secs(10) {
        let p = f.take();
        all.out.extend(p.out);
        all.err.extend(p.err);
        std::thread::sleep(Duration::from_millis(20));
    }
    all
}

#[test]
fn a_followed_program_is_read_line_by_line_and_runs_on_while_its_stdin_is_open() {
    let mut f = System.follow("sh", &["-c", "echo ready >&2; echo one; echo two; cat; echo never"]);
    let p = until(&mut *f, |p| p.out.len() == 2 && !p.err.is_empty());
    assert_eq!((p.out, p.err), (vec!["one".to_string(), "two".to_string()], vec!["ready".to_string()]));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(f.exited(), None, "its stdin is still open");
}

#[test]
fn its_exit_is_seen_with_its_code() {
    let mut f = System.follow("sh", &["-c", "echo bye; exit 3"]);
    let p = until(&mut *f, |p| !p.out.is_empty());
    assert_eq!(p.out, vec!["bye".to_string()]);
    let at = Instant::now();
    while f.exited().is_none() && at.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.exited(), Some(Some(3)));
}

#[test]
fn one_that_cannot_start_reads_as_exited_saying_why() {
    let mut f = System.follow("factorium-no-such-program", &[]);
    assert_eq!(f.exited(), Some(None));
    let said = f.take().err.join("\n");
    assert!(said.starts_with("factorium-no-such-program: "), "{said}");
}
