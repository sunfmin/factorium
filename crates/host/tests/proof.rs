//! A binary's proof whose copy of the database cannot be made: it fails
//! saying so, and keeps neither the copy nor how it went, so the next ask
//! proves it again.

use factorium_host::proof::Proofs;

#[test]
fn a_proof_whose_database_cannot_be_copied_fails_saying_so_and_keeps_nothing() {
    let dir = std::env::temp_dir().join(format!("factorium-proof-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (db, bin) = (dir.join("no.db"), dir.join("factorium"));
    let why = Proofs::default().prove(&db, &bin, &dir.join("proofs")).unwrap_err();
    assert!(why.starts_with(&format!("cannot copy {}", db.display())), "{why}");
    let left: Vec<String> = std::fs::read_dir(dir.join("proofs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.len() == 1 && left[0].ends_with(".lock"), "only its lock is left: {left:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}
