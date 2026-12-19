//! The host's CPU ticks and shared temporary directory.

use std::time::{Duration, Instant};

use factorium_host::reading::Ticks;
use factorium_host::{Clock, Host, SystemClock};

#[test]
fn no_tick_between_two_samples_is_not_read_as_idle() {
    let at = Ticks::read().expect("the host's ticks");
    assert_eq!(at.busy_since(at), None, "no tick between them");
    let later = |busy, total| Ticks { busy: at.busy + busy, total: at.total + total };
    assert_eq!(later(0, 10).busy_since(at), Some(0), "10 ticks, every one idle");
    assert_eq!(later(9, 12).busy_since(at), Some(75), "9 of 12 ticks busy");
}

/// A fresh process (`doctor`) reads over 300 ms: the host's ticks must move
/// in less, not be a snapshot the kernel renews once a second.
#[test]
fn the_hosts_ticks_move_between_two_short_reads() {
    let mut last = Ticks::read().expect("the host's ticks");
    for pair in 0..5 {
        let start = Instant::now();
        SystemClock.wait(100);
        assert!(start.elapsed() >= Duration::from_millis(100), "the system clock returned early");
        let now = Ticks::read().expect("the host's ticks");
        assert!(now.busy_since(last).is_some(), "pair {pair}: no tick in 100 ms, {last:?} then {now:?}");
        last = now;
    }
}

/// The shared temporary directory a run's leftovers are read from is the host's own.
#[test]
fn the_shared_temporary_directory_is_the_hosts() {
    let tmp = factorium_host::Machine::new(std::env::temp_dir()).tmp();
    let want = if cfg!(target_os = "macos") { "/private/tmp" } else { "/tmp" };
    assert_eq!(tmp, std::path::Path::new(want));
}

/// The directories a program is looked for in are PATH's, in its order: what the host runs by name
/// is the first of them that holds it.
#[test]
fn the_machine_looks_for_programs_where_path_does() {
    let dirs = factorium_host::Machine::new(std::env::temp_dir()).path();
    let found = dirs.iter().map(|d| d.join("sh")).find(|p| p.is_file()).expect("sh is on PATH");
    let said = std::process::Command::new("which").arg("sh").output().unwrap();
    assert_eq!(found.as_os_str().to_str(), Some(String::from_utf8_lossy(&said.stdout).trim()));
}

#[test]
#[allow(unsafe_code)]
fn the_directory_count_excludes_other_users_entries() {
    use std::os::unix::fs::MetadataExt;

    // A system directory gives an unprivileged run other users' entries without chown.
    let dir = std::path::Path::new("/bin");
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let mine = std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.metadata().unwrap().uid() == uid).count();
    assert_eq!(factorium_host::tmp::Before::read(dir).count(), mine as u64);
}

/// `sysctl` as it answers for memory.
#[cfg(target_os = "macos")]
struct Sysctl(factorium_host::Said);

#[cfg(target_os = "macos")]
impl factorium_host::Programs for Sysctl {
    fn run(&self, program: &str, args: &[&str]) -> factorium_host::Said {
        assert_eq!((program, args), ("sysctl", &["-n", "kern.memorystatus_level"][..]));
        self.0.clone()
    }
}

#[test]
#[cfg(target_os = "macos")]
fn free_memory_is_what_sysctl_tells_and_none_when_it_fails() {
    use factorium_host::{Said, reading::memory_free};
    let told = |ok, out: &str| Sysctl(Said { ok, out: out.into(), err: String::new() });
    assert_eq!(memory_free(&told(true, "42\n")), Some(42));
    assert_eq!(memory_free(&told(false, "42\n")), None, "a failed sysctl tells nothing");
    assert_eq!(memory_free(&told(true, "")), None);
}

/// The memory a host uses is read from it: any host running these tests uses more than 64 MiB.
#[test]
fn the_hosts_used_memory_is_read() {
    use factorium_host::Host;
    let reading = factorium_host::Machine::new(std::env::temp_dir()).reading();
    assert!(reading.memory_used_mib > 64, "{reading:?}");
}
