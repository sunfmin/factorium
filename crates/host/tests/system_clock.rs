//! The system clock's blocking wait takes real time: a retry the daemon or a
//! Homebrew lock waits out on it is spaced as asked. A clock only the program
//! moves shows, when printed, the time it reads.

use std::time::{Duration, Instant};

use factorium_host::{Clock, ManualClock, SystemClock};

#[test]
fn the_system_clocks_wait_blocks_for_as_long_as_it_is_asked() {
    let start = Instant::now();
    let (before_awake, before_mono) = (SystemClock.awake(), SystemClock.monotonic());
    assert!(before_mono >= before_awake, "monotonic ({before_mono}) >= awake ({before_awake})");
    SystemClock.wait(30);
    let (after_awake, after_mono) = (SystemClock.awake(), SystemClock.monotonic());
    assert!(start.elapsed() >= Duration::from_millis(30), "waited {:?}", start.elapsed());
    assert!(after_awake - before_awake >= 30, "awake advanced {} ms", after_awake - before_awake);
    assert!(after_mono - before_mono >= 30, "monotonic advanced {} ms", after_mono - before_mono);
}

#[test]
fn a_manual_clock_printed_shows_the_time_it_reads() {
    let clock = ManualClock::new(1_000);
    clock.advance(234);
    assert_eq!((clock.awake(), clock.monotonic()), (1_234, 1_234));
    assert_eq!(format!("{clock:?}"), "ManualClock { now: 1234, .. }");
    clock.advance_wall(500);
    assert_eq!((clock.now(), clock.awake(), clock.monotonic()), (1_734, 1_234, 1_734));
}

#[test]
fn pmset_parses_battery_ac_and_ups_power() {
    use factorium_host::tools::parse_power;
    let batt = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t95%; discharging; 0:55 remaining\n";
    assert_eq!(parse_power(batt).as_deref(), Some("battery (95%)"));
    assert_eq!(parse_power("Now drawing from 'Battery Power'\n").as_deref(), Some("battery"));
    assert_eq!(
        parse_power("Now drawing from 'AC Power'\n -InternalBattery-0\t100%; charged;\n").as_deref(),
        Some("AC")
    );
    assert_eq!(parse_power("Now drawing from 'UPS Power'\n").as_deref(), Some("UPS"));
    assert_eq!(parse_power("Now drawing from 'Solar Power'\n").as_deref(), Some("solar power"));
    assert_eq!(parse_power("Now drawing from ''\n"), None);
    assert_eq!(parse_power(""), None);
}
