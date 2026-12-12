//! The system clock's blocking wait takes real time: a retry the daemon or a
//! Homebrew lock waits out on it is spaced as asked.

use std::time::{Duration, Instant};

use factorium_host::{Clock, SystemClock};

#[test]
fn the_system_clocks_wait_blocks_for_as_long_as_it_is_asked() {
    let start = Instant::now();
    SystemClock.wait(30);
    assert!(start.elapsed() >= Duration::from_millis(30), "waited {:?}", start.elapsed());
}
