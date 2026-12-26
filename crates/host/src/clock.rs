//! Time, as the app reads it and waits on it: the system's, or a clock only
//! the program moves (a scenario's), whose waits end when it is moved past
//! them and never on real time. Everything the app times goes through one:
//! the engine's events, the heavy queue's polls, the daemon's wait between
//! ticks, idle work's limit and the dates of the commits it makes.

use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Bound::{Excluded, Unbounded};
use std::pin::Pin;
use std::sync::{Condvar, Mutex, OnceLock};

/// A wait on a clock.
pub type Sleep<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Milliseconds since the Unix epoch.
    fn now(&self) -> i64;
    /// Milliseconds of awake time since boot (system-wide, not per-process):
    /// pauses while the host sleeps, so durations measured on it do not charge
    /// OS sleep to the work running across it (`CLOCK_UPTIME_RAW` on macOS,
    /// `CLOCK_MONOTONIC` on Linux).
    fn awake(&self) -> i64;
    /// Milliseconds of monotonic time since boot (system-wide): does not pause
    /// while the host sleeps (`CLOCK_MONOTONIC_RAW` on macOS, `CLOCK_BOOTTIME`
    /// on Linux). `monotonic() - awake()` is cumulative OS sleep since boot.
    fn monotonic(&self) -> i64 {
        self.now()
    }
    /// Ends once this clock reads `ms` later than it does now.
    fn sleep(&self, ms: u64) -> Sleep<'_>;
    /// As `sleep`, blocking the calling thread.
    fn wait(&self, ms: u64);
}

#[cfg(target_os = "macos")]
const AWAKE_CLOCK: libc::clockid_t = libc::CLOCK_UPTIME_RAW;
#[cfg(target_os = "macos")]
const MONOTONIC_CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
#[cfg(not(target_os = "macos"))]
const AWAKE_CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
#[cfg(not(target_os = "macos"))]
const MONOTONIC_CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;

/// Reads POSIX clock `id` as milliseconds.
#[allow(unsafe_code)]
fn read_clock(id: libc::clockid_t) -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid out-pointer for `clock_gettime`.
    let ok = unsafe { libc::clock_gettime(id, &mut ts) } == 0;
    #[allow(clippy::unnecessary_cast)]
    let (secs, nsecs) = (ts.tv_sec as i64, ts.tv_nsec as i64);
    if ok { secs * 1000 + nsecs / 1_000_000 } else { 0 }
}

/// The system's clock.
#[derive(Debug)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        since.map_or(0, |d| d.as_millis() as i64)
    }

    fn awake(&self) -> i64 {
        read_clock(AWAKE_CLOCK)
    }

    fn monotonic(&self) -> i64 {
        read_clock(MONOTONIC_CLOCK)
    }

    fn wait(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))
    }
}

/// A clock only the program moves: a scenario advances it, and the waits it
/// passes end.
pub struct ManualClock {
    /// `(now, awake)`: wall-clock epoch ms and awake ms, kept together so both
    /// move atomically.
    at: tokio::sync::watch::Sender<(i64, i64)>,
    /// The waits not yet ended, by when each ends: how many of each.
    waits: Mutex<BTreeMap<i64, usize>>,
    /// Told each time a wait begins or ends, or the clock moves.
    changed: tokio::sync::Notify,
    moved: Condvar,
    on_wait: OnceLock<OnWait>,
}

type OnWait = Box<dyn Fn(&ManualClock, i64) + Send + Sync>;

impl std::fmt::Debug for ManualClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManualClock").field("now", &self.now()).finish_non_exhaustive()
    }
}

impl ManualClock {
    pub fn new(at: i64) -> ManualClock {
        ManualClock {
            at: tokio::sync::watch::Sender::new((at, at)),
            waits: Default::default(),
            changed: Default::default(),
            moved: Condvar::new(),
            on_wait: OnceLock::new(),
        }
    }

    pub fn advance(&self, ms: i64) {
        self.bump(ms, ms);
    }

    /// Advances wall-clock time without advancing awake time, as OS sleep does.
    pub fn advance_wall(&self, ms: i64) {
        self.bump(ms, 0);
    }

    fn bump(&self, wall: i64, awake: i64) {
        // Share the lock with wait_while so a move cannot fall between
        // checking a deadline and blocking on the condition variable.
        let waits = self.waits.lock().unwrap();
        self.at.send_modify(|t| {
            t.0 += wall;
            t.1 += awake;
        });
        drop(waits);
        self.moved.notify_all();
        self.changed.notify_waiters();
    }

    /// Sets the hook called with the clock and deadline on each blocking
    /// wait, once registered. A scenario driving the app on this same
    /// thread can move the clock here.
    pub fn on_wait(&self, run: impl Fn(&ManualClock, i64) + Send + Sync + 'static) {
        assert!(self.on_wait.set(Box::new(run)).is_ok());
    }

    fn begin(&self, ms: u64) -> Gone<'_> {
        let mut waits = self.waits.lock().unwrap();
        let until = self.now().saturating_add_unsigned(ms);
        *waits.entry(until).or_default() += 1;
        drop(waits);
        self.changed.notify_waiters();
        Gone { clock: self, until }
    }

    /// How many waits are asleep: not yet ended, and not yet passed. Once
    /// every waiter a scenario started is asleep, each has done what the
    /// time it was woken at gave it to do.
    pub fn asleep(&self) -> usize {
        self.waits.lock().unwrap().range((Excluded(self.now()), Unbounded)).map(|(_, n)| n).sum()
    }

    /// Ends once [`ManualClock::asleep`] may answer otherwise than when this
    /// was called: a wait began or ended, or the clock moved.
    pub fn changed(&self) -> Sleep<'_> {
        let mut told = Box::pin(self.changed.notified());
        told.as_mut().enable();
        told
    }
}

impl Clock for ManualClock {
    fn now(&self) -> i64 {
        self.at.borrow().0
    }

    fn awake(&self) -> i64 {
        self.at.borrow().1
    }

    fn wait(&self, ms: u64) {
        let wait = self.begin(ms);
        if let Some(run) = self.on_wait.get() {
            run(self, wait.until);
        }
        drop(self.moved.wait_while(self.waits.lock().unwrap(), |_| self.now() < wait.until).unwrap());
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        let gone = self.begin(ms);
        let until = gone.until;
        let mut at = self.at.subscribe();
        Box::pin(async move {
            let _gone = gone;
            let _ = at.wait_for(|t| t.0 >= until).await;
        })
    }
}

/// Takes a wait off the count when it ends or is dropped.
struct Gone<'a> {
    clock: &'a ManualClock,
    until: i64,
}

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        let mut waits = self.clock.waits.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = waits.get_mut(&self.until) {
            *n -= 1;
            if *n == 0 {
                waits.remove(&self.until);
            }
        }
        drop(waits);
        self.clock.changed.notify_waiters();
    }
}
