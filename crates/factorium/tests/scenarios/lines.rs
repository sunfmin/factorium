//! The repo's gate on tests under src/ (docs/adr/0032) and on a crate's lines (docs/adr/0031): a
//! target is a trend shown by `./gate.sh`, never a red, and a crate that
//! keeps growing is a task its idle work files. Run on a copy of the repo's
//! gate and idle scripts in a repo of one crate, with
//! `cargo`, `slimfit`, `truefit`, `docfit`, the release scripts and
//! `models/margin.sh` and its test stubbed green.

use factorium_host::fork::Alone as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// A repo of one crate, `crates/web/src`, with a target of 10 lines, holding
/// the repo's gate scripts; and the stubs' directory.
fn repo() -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join("factorium-lines").join(uuid::Uuid::now_v7().to_string());
    let stubs = dir.join("stubs");
    std::fs::create_dir_all(dir.join("crates/web/src")).unwrap();
    std::fs::create_dir_all(&stubs).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for script in ["gate.sh", "checks.sh", "lines.sh", "slow.sh", "run-tmp.sh", "cache-rustc.sh"] {
        std::fs::copy(root.join(script), dir.join(script)).unwrap();
    }
    std::fs::create_dir_all(dir.join("packaging")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    for stub in [
        "stubs/cargo",
        "stubs/slimfit",
        "stubs/docfit",
        "stubs/agent-cli",
        "packaging/release.sh",
        "packaging/release-test.sh",
        "models/margin.sh",
        "models/margin-test.sh",
    ] {
        std::fs::write(dir.join(stub), "#!/bin/sh\nexit 0\n").unwrap();
    }
    std::fs::write(
        stubs.join("truefit"),
        r#"#!/bin/sh
echo "$*" >> truefit.calls
case "$*" in
    --version) echo "truefit 0.1.44" ;;
    check) exit 0 ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    // The copy's `targets` hold this repo's one crate instead of the repo's.
    let lines = std::fs::read_to_string(dir.join("lines.sh")).unwrap();
    let (head, rest) = lines.split_once("cat <<'EOF'\n").expect("lines.sh's targets");
    let (_, tail) = rest.split_once("EOF\n").expect("the end of lines.sh's targets");
    std::fs::write(dir.join("lines.sh"), format!("{head}cat <<'EOF'\nweb 10\nEOF\n{tail}")).unwrap();
    sh(&dir, &stubs, "chmod +x stubs/* packaging/* models/* && git init -q && git add -A && git commit -qm specs");
    (dir, stubs)
}

fn sh(dir: &Path, stubs: &Path, line: &str) -> Output {
    let path = format!("{}:{}", stubs.display(), std::env::var("PATH").unwrap());
    let out = Command::new("sh")
        .args(["-c", line])
        .current_dir(dir)
        .env("PATH", path)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output_alone()
        .unwrap();
    assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
    out
}

/// Lands one commit after another: each `(file, lines)` writes that many
/// lines to `file` under the crate's source.
fn land(dir: &Path, stubs: &Path, landings: &[(&str, usize)]) {
    for (file, n) in landings {
        std::fs::write(dir.join("crates/web/src").join(file), "x\n".repeat(*n)).unwrap();
        sh(dir, stubs, &format!("git add -A && git commit -qm '{file} at {n}'"));
    }
}

fn tasks(dir: &Path, stubs: &Path) -> Vec<Value> {
    let out = sh(dir, stubs, "./lines.sh --tasks");
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["by"], "lines.sh", "{answer}");
    answer["tasks"].as_array().unwrap().clone()
}

#[test]
fn gates_and_idle_remove_child_process_files_on_success_and_failure() {
    let (dir, stubs) = repo();
    let parent = dir.join("tmp parent");
    std::fs::create_dir(&parent).unwrap();
    std::fs::write(parent.join("keep"), "another run").unwrap();
    // Every gate and the idle tasks call truefit. Leave a fixture behind as a test might.
    std::fs::write(
        stubs.join("truefit"),
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo "truefit 0.1.44"; exit 0; fi
echo "$TMPDIR" > used
touch "$TMPDIR/fixture" || exit 1
exit "$RESULT"
"#,
    )
    .unwrap();
    let config = factorium_domain::declared::read(Some(include_str!("../../../../factorium.toml"))).unwrap();
    for line in [config.gate.fast, config.gate.slow.unwrap(), config.idle.unwrap().tasks.unwrap()] {
        for code in [0, 7] {
            sh(
                &dir,
                &stubs,
                &format!(r#"(export TMPDIR="$PWD/tmp parent" RESULT={code}; {line}); test $? -eq {code}"#),
            );
            let used = std::fs::read_to_string(dir.join("used")).unwrap();
            std::fs::remove_file(dir.join("used")).unwrap();
            let path = Path::new(used.trim());
            assert_eq!(path.parent().unwrap().canonicalize().unwrap(), parent.canonicalize().unwrap(), "{line}");
            assert!(!path.exists(), "{line} left {path:?}");
            assert_eq!(std::fs::read_to_string(parent.join("keep")).unwrap(), "another run");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cache_started_by_checks_or_idle_still_compiles_after_cleanup() {
    let (dir, stubs) = repo();
    // A cold server keeps its first client's TMPDIR. Each compile, even a
    // different client's, needs to make a directory there.
    std::fs::write(
        stubs.join("rustc-sccache"),
        r#"#!/bin/sh
set -eu
test "$1" = rustc
if [ ! -f server ]; then echo "$TMPDIR" > server; fi
scratch=$(mktemp -d "$(cat server)/sccache.XXXXXX")
rmdir "$scratch"
"#,
    )
    .unwrap();
    std::fs::write(
        stubs.join("cargo"),
        r#"#!/bin/sh
case "$*" in
    *"config get build.rustc-wrapper"*) printf '"%s/stubs/rustc-sccache"\n' "$PWD" ;;
    clippy*--target*) exit 0 ;;
    build*|clippy*|test*)
        echo "$TMPDIR" >> runs
        [ "${RUSTC_WRAPPER+x}" = x ] && [ -z "$RUSTC_WRAPPER" ] && exit 0
        exec "${RUSTC_WRAPPER-$PWD/stubs/rustc-sccache}" rustc
        ;;
esac
"#,
    )
    .unwrap();
    std::fs::write(
        stubs.join("truefit"),
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'truefit 0.1.44'; else cargo test --workspace -- --list; fi\n",
    )
    .unwrap();
    std::fs::write(dir.join("packaging/release.sh"), "#!/bin/sh\ncargo build --release\n").unwrap();
    sh(&dir, &stubs, "chmod +x stubs/rustc-sccache");
    let config = factorium_domain::declared::read(Some(include_str!("../../../../factorium.toml"))).unwrap();
    for line in [config.gate.fast, config.gate.slow.unwrap(), config.idle.unwrap().tasks.unwrap()] {
        for start in ["cold", "warm"] {
            // Mirror ADR 0078: the outer TMPDIR itself disappears once the run ends.
            let outer = dir.join("outer-run");
            std::fs::create_dir(&outer).unwrap();
            sh(
                &dir,
                &stubs,
                &format!(r#"unset RUSTC_WRAPPER FACTORIUM_CACHE_TMPDIR; export TMPDIR="{}"; {line}"#, outer.display()),
            );
            let runs = std::fs::read_to_string(dir.join("runs")).unwrap();
            std::fs::remove_file(dir.join("runs")).unwrap();
            for run in runs.lines() {
                assert!(!Path::new(run).exists(), "{start} {line} left {run}");
            }
            std::fs::remove_dir_all(&outer).unwrap();
            assert_eq!(std::fs::read_to_string(dir.join("server")).unwrap().trim(), "/tmp", "{start} {line}");
            sh(&dir, &stubs, "rustc-sccache rustc");
        }
        std::fs::remove_file(dir.join("server")).unwrap();
    }
    // An explicit empty RUSTC_WRAPPER disables the cache instead of wrapping it.
    sh(&dir, &stubs, "RUSTC_WRAPPER='' ./checks.sh");
    assert!(!dir.join("server").exists(), "empty RUSTC_WRAPPER bypassed disable");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checks_refuse_tests_in_any_crates_source_but_allow_its_tests_directory() {
    let (dir, stubs) = repo();
    let web = dir.join("crates/web");
    std::fs::create_dir(web.join("tests")).unwrap();
    std::fs::write(web.join("tests/edge.rs"), "#[test] fn edge() {}").unwrap();
    sh(&dir, &stubs, "./checks.sh");
    for source in ["#[cfg(test)] mod tests {}", "#[test] fn dead() {}"] {
        std::fs::write(web.join("src/lib.rs"), source).unwrap();
        let out = sh(&dir, &stubs, "./checks.sh; test $? -eq 1");
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains(&format!("crates/web/src/lib.rs:1:{source}")), "{said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// truefit holds its listing of the tests to a time limit, which compiling
/// them would spend.
#[test]
fn the_gate_builds_the_tests_before_truefit_lists_them_and_is_red_where_they_do_not_compile() {
    let (dir, stubs) = repo();
    std::fs::write(
        stubs.join("cargo"),
        r#"#!/bin/sh
case "$*" in "test --workspace --no-run"*) ;; *) exit 0 ;; esac
echo "tests built" >> truefit.calls
[ "$RESULT" = 0 ] || echo "error[E0425]: cannot find value" >&2
exit "$RESULT"
"#,
    )
    .unwrap();
    sh(&dir, &stubs, "RESULT=0 ./gate.sh");
    let calls = std::fs::read_to_string(dir.join("truefit.calls")).unwrap();
    assert_eq!(calls.lines().filter(|call| *call != "--version").collect::<Vec<_>>(), ["tests built", "check"]);

    std::fs::remove_file(dir.join("truefit.calls")).unwrap();
    let out = sh(&dir, &stubs, "RESULT=101 ./gate.sh; test $? -eq 101");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("error[E0425]: cannot find value"), "{said}");
    let calls = std::fs::read_to_string(dir.join("truefit.calls")).unwrap();
    assert!(!calls.lines().any(|call| call == "check"), "{calls}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crate_over_its_target_leaves_the_gate_green_and_shows_by_how_much() {
    let (dir, stubs) = repo();
    land(&dir, &stubs, &[("a.rs", 8), ("b.rs", 6)]);
    let out = sh(&dir, &stubs, "./gate.sh");
    assert_eq!(std::fs::read_to_string(dir.join("truefit.calls")).unwrap(), "--version\ncheck\n");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("web") && said.contains("14 /    10 lines  over by 4"), "{said}");

    let tasks = tasks(&dir, &stubs);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["kind"], "crate-lines");
    assert_eq!(tasks[0]["summary"], "crates/web: 14 lines, over its target of 10 by 4");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crate_that_grew_at_each_of_its_last_five_changes_is_a_task_naming_the_files_that_grew() {
    let (dir, stubs) = repo();
    // Under its target throughout: a fall, then rises, with a landing that
    // leaves it be among them.
    land(&dir, &stubs, &[("a.rs", 3), ("a.rs", 2), ("a.rs", 3), ("b.rs", 1), ("b.rs", 2), ("c.rs", 0)]);
    assert_eq!(tasks(&dir, &stubs), Vec::<Value>::new(), "three rises since its fall: no task");
    land(&dir, &stubs, &[("b.rs", 3), ("c.rs", 1)]);
    let tasks = tasks(&dir, &stubs);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["summary"], "crates/web: rose at each of its last 5 landings that changed it, from 2");
    let files: Vec<&str> = tasks[0]["files"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(files, ["crates/web/src/b.rs", "crates/web/src/c.rs", "crates/web/src/a.rs"], "most grown first");
    let _ = std::fs::remove_dir_all(&dir);
}
