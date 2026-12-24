//! `packaging/release.sh build` at a tag (docs/adr/0004): the cut committed
//! the version, so the build only checks Cargo.toml says the tag's; run on a
//! copy of the script, with `cargo` stubbed to answer Cargo.toml's version
//! and to log what it was asked.

use factorium_host::fork::Alone as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A repo whose Cargo.toml says 0.1.0, with crates/factorium's description
/// for the formula's desc, holding the release script, and a `cargo` stub on
/// its PATH.
fn repo() -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join("factorium-release").join(uuid::Uuid::now_v7().to_string());
    std::fs::create_dir_all(dir.join("packaging")).unwrap();
    std::fs::create_dir_all(dir.join("stubs")).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::copy(root.join("packaging/release.sh"), dir.join("packaging/release.sh")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace.package]\nversion = \"0.1.0\"\n").unwrap();
    std::fs::create_dir_all(dir.join("crates/factorium")).unwrap();
    std::fs::copy(root.join("crates/factorium/Cargo.toml"), dir.join("crates/factorium/Cargo.toml")).unwrap();
    let cargo = "#!/bin/sh\necho \"$*\" >>cargo.log\n\
                 [ \"$1\" = pkgid ] && echo \"path+file:///x#factorium@$(sed -n 's/^version = \"\\(.*\\)\"$/\\1/p' Cargo.toml)\"\n\
                 exit 0\n";
    for (stub, body) in [("cargo", cargo), ("rustup", "#!/bin/sh\n"), ("lipo", "#!/bin/sh\nexit 1\n")] {
        std::fs::write(dir.join("stubs").join(stub), body).unwrap();
        std::fs::set_permissions(dir.join("stubs").join(stub), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

fn build(dir: &Path, tag: &str) -> Output {
    let path = format!("{}:{}", dir.join("stubs").display(), std::env::var("PATH").unwrap());
    Command::new("sh")
        .args(["packaging/release.sh", "build", tag, "out"])
        .current_dir(dir)
        .env("PATH", path)
        .output_alone()
        .unwrap()
}

#[test]
fn build_at_a_tag_only_checks_cargo_toml_says_its_version() {
    let dir = repo();
    let other = build(&dir, "v9.9.9");
    let said = String::from_utf8_lossy(&other.stderr);
    assert_eq!(other.status.code(), Some(1), "{said}");
    assert!(said.contains("Cargo.toml says 0.1.0, not 9.9.9"), "{said}");
    let toml = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    assert!(toml.contains("version = \"0.1.0\""), "the build sets no version: {toml}");
    let log = std::fs::read_to_string(dir.join("cargo.log")).unwrap();
    assert!(!log.contains("build"), "nothing is built at another version: {log}");
    // At the version Cargo.toml says it goes on to build.
    build(&dir, "v0.1.0");
    let log = std::fs::read_to_string(dir.join("cargo.log")).unwrap();
    assert!(log.contains("build --release"), "{log}");
}

/// `packaging/release-test.sh <case>`, which holds the fakes (gh, cargo, origin) and asserts it.
fn release_test(case: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("sh").args(["packaging/release-test.sh", case]).current_dir(&root).output_alone().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("release-test {case}: ok")), "{said}");
}

/// ADR 0004: a run GitHub never gave a runner is dispatched again on the same
/// tag and build: a lost run, then a green one, dispatch twice on the tag,
/// build once and leave no tag on origin.
#[test]
fn a_run_github_gave_no_runner_is_dispatched_again_on_the_same_tag() {
    release_test("lost");
}

/// ADR 0004: TERM as the run is waited for leaves it and the tag; before there
/// is a run, it takes the tag back.
#[test]
fn a_cut_s_wait_ended_by_term_leaves_its_tag_and_its_run_or_neither() {
    release_test("term");
}

/// ADR 0004: the wait's bound is on a runner: a run that has one as it passes is
/// waited for, and the cut is made.
#[test]
fn a_run_being_built_as_the_wait_for_a_runner_is_up_is_not_cancelled() {
    release_test("building");
}

/// factorium holds no signing secret and no release workflow, and signs
/// nothing: the tap's `release` workflow signs and notarizes (docs/adr/0004).
/// No packaging script nor workflow of this repo calls a signing or
/// notarizing tool or reads a signing secret, and no workflow releases.
#[test]
fn no_script_or_workflow_of_the_repo_signs_or_holds_a_signing_secret() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut read = 0;
    for dir in ["packaging", ".github/workflows"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_lowercase();
            assert!(!(dir == ".github/workflows" && name.contains("release")), "a release workflow: {path:?}");
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            read += 1;
            let lower = text.to_lowercase();
            for word in ["codesign", "notarytool", "altool", "security import", ".p12", "secrets."] {
                assert!(!lower.contains(word), "{path:?} names {word:?}");
            }
        }
    }
    assert!(read >= 3, "release.sh, release-test.sh and the gate's workflow are read: {read}");
}
