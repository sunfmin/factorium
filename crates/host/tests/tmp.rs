//! What a run left in a shared temporary directory, and who holds its entries, as the real
//! `lsof` lists them.

use factorium_host::fork::Alone as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use factorium_host::shell::Said;
use factorium_host::{Host, Machine, Programs, tmp};

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("factorium-host-tmp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_entry_is_held_by_the_process_that_works_in_it_or_has_a_file_under_it_open() {
    let dir = dir("held");
    for name in ["worked-in", "open-under", "free"] {
        std::fs::create_dir(dir.join(name)).unwrap();
    }
    // It works in its entry until its stdin closes, as this test ends however it does.
    let mut works = Command::new("cat").current_dir(dir.join("worked-in")).stdin(Stdio::piped()).spawn_alone().unwrap();
    let open = std::fs::File::create(dir.join("open-under/f")).unwrap();

    let mut held = Machine::new(dir.clone()).holders(&dir).expect("the real lsof's answer");
    held.sort();
    held.dedup();
    let mut want = vec![(works.id(), "worked-in".to_string()), (std::process::id(), "open-under".to_string())];
    want.sort();
    assert_eq!(held, want);

    drop((open, works.stdin.take()));
    works.wait().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `lsof` as it answers within its limit: `None` is past it.
struct Lsof(Option<Said>);

impl Programs for Lsof {
    fn run(&self, _: &str, _: &[&str]) -> Said {
        unreachable!("lsof runs under a limit")
    }
    fn run_within(&self, program: &str, _: &[&str], _: Duration) -> Option<Said> {
        assert_eq!(program, "lsof");
        self.0.clone()
    }
}

#[test]
fn holders_lsof_does_not_tell_are_unknown_never_none() {
    let dir = dir("unknown");
    let late = tmp::holders(&Lsof(None), &dir).unwrap_err();
    assert_eq!(late, "lsof did not answer within 120 s");
    let missing = Said { ok: false, out: String::new(), err: "lsof: not found\n".into() };
    assert_eq!(tmp::holders(&Lsof(Some(missing)), &dir).unwrap_err(), "lsof listed nothing: lsof: not found");
    // It exits 1 for what it could not read beside what it lists.
    let listed = Said { ok: false, out: "p7\nfcwd\nn/\n".into(), err: String::new() };
    assert_eq!(tmp::holders(&Lsof(Some(listed)), &dir), Ok(Vec::new()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[cfg(target_os = "macos")]
fn holders_reads_unix_sockets_bound_under_tmp_as_under_private_tmp() {
    let listed = Said {
        ok: true,
        out: "p60013\nn/tmp/x.1/sock\nn/private/tmp/y.2/f\nn/tmp\nn/tmp2/other/sock\n".into(),
        err: String::new(),
    };
    let held = tmp::holders(&Lsof(Some(listed.clone())), std::path::Path::new("/private/tmp")).unwrap();
    assert_eq!(held, vec![(60013, "x.1".into()), (60013, "y.2".into())]);

    let other = dir("not-private-tmp");
    assert_eq!(tmp::holders(&Lsof(Some(listed)), &other), Ok(Vec::new()));
    std::fs::remove_dir_all(&other).unwrap();
}

#[test]
fn an_entry_made_before_the_run_is_not_its_even_when_the_start_listing_lacks_it() {
    let (dir, aside) = (dir("born"), dir("born-aside"));
    std::fs::create_dir(aside.join("s-nSZJvQJf")).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let start = tmp::Before::read(&dir);
    // Moved in, it keeps its birth time, and the start's names lack it.
    std::fs::rename(aside.join("s-nSZJvQJf"), dir.join("s-nSZJvQJf")).unwrap();
    std::fs::create_dir(dir.join("web-test.Ab12Cd")).unwrap();

    let since = start.since(&Machine::new(dir.clone()), &dir);
    let names: Vec<&str> = since.new.iter().map(|e| e.name.as_str()).collect();
    assert_eq!((since.count, names), (2, vec!["web-test.Ab12Cd"]), "the older entry is not the run's");
    for dir in [dir, aside] {
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
