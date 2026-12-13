//! The system clock's blocking wait takes real time: a retry the daemon or a
//! Homebrew lock waits out on it is spaced as asked. A clock only the program
//! moves shows, when printed, the time it reads.

use std::time::{Duration, Instant};

use factorium_host::{Clock, ManualClock, SystemClock};

#[test]
fn the_system_clocks_wait_blocks_for_as_long_as_it_is_asked() {
    let start = Instant::now();
    SystemClock.wait(30);
    assert!(start.elapsed() >= Duration::from_millis(30), "waited {:?}", start.elapsed());
}

#[test]
fn a_manual_clock_printed_shows_the_time_it_reads() {
    let clock = ManualClock::new(1_000);
    clock.advance(234);
    assert_eq!(format!("{clock:?}"), "ManualClock { now: 1234, .. }");
}
