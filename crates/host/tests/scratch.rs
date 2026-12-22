//! Removing a run's own `TMPDIR` (docs/adr/0078-each-run-has-a-tmpdir-of-its-own.md).

use factorium_host::Scratch;

#[test]
fn removing_a_directory_already_gone_is_done() {
    let gone = std::env::temp_dir().join(format!("factorium-host-scratch-gone-{}", std::process::id()));
    Scratch::remove(&gone).expect("nothing is left to remove");
}
