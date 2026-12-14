//! The CPU's ticks, as the host's reading takes its busy share from them.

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

#[test]
fn the_machine_reports_every_program_directory_in_search_order() {
    let dirs = factorium_host::Machine::new(std::env::temp_dir()).path();
    let path = std::env::var_os("PATH").unwrap_or_default();
    assert!(!dirs.is_empty(), "an empty PATH still searches the current directory");
    assert_eq!(std::env::join_paths(dirs).unwrap(), path);
}
