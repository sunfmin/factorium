//! Removing a run's own `TMPDIR` (docs/adr/0078-each-run-has-a-tmpdir-of-its-own.md).

use factorium_host::Scratch;

#[test]
fn taking_over_a_runs_directory_keeps_it_from_the_sweep_until_the_run_ends() {
    let dir = std::env::temp_dir().join(format!("{}-0", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let own = Scratch::taken(dir.clone()).unwrap();
    assert!(Scratch::left(&dir).is_none());
    drop(own);
    assert!(!dir.exists());
}

#[test]
fn removing_a_directory_already_gone_is_done() {
    let gone = std::env::temp_dir().join(format!("factorium-host-scratch-gone-{}", std::process::id()));
    Scratch::remove(&gone).expect("nothing is left to remove");
}
