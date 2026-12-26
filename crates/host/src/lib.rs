//! The host's effects: git, the backend's worktrees and terminals, shell commands under a limit,
//! the host's readings, its processes, and the programs the app reads the
//! answers of. Every one the app reaches through [`Host`] so that a scenario
//! stands in for it; git and shell commands are always real. The backend,
//! Homebrew, stablehand, slimfit, launchctl, lightbox, rolesmith and the log are programs
//! whose answers the app reads: a scenario stands in for the programs, never
//! for what is made of their answers.

pub mod backend;
pub mod brew;
pub mod clock;
pub mod follow;
pub mod fork;
pub mod git;
pub mod procs;
pub mod proof;
pub mod reading;
pub mod shell;
pub mod stablehand;
pub mod tmp;
pub mod tools;

pub use backend::{
    Backend, Changes, DEFAULT_BACKEND, Delivery, Listed, READ_WAIT, TITLE_MAX, Term, TerminalRun, end_kept, opened_on,
};
pub use brew::Brew;
pub use clock::{Clock, ManualClock, SystemClock};
pub use follow::{Followed, Printed};
pub use fork::Lock;
pub use git::{Git, Lag, NoMerge};
pub use procs::Proc;
pub use reading::Reading;
pub use shell::{Launchctl, MERGED_ONTO, PLACE, Priority, Programs, Ran, Said, SessionRan, System, end, end_left, run};
pub use tmp::{Scratch, TMPDIR};
pub use tools::{Lightbox, Memguard, Pmset, Rolesmith, Slimfit, Unread};

/// Whether another holds an exclusive `flock` on `path`. A shared lock is tried
/// and let go at once, never taken over a holder; a file not there is not held.
pub fn held(path: &std::path::Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    let tried = f.try_lock_shared();
    let _tried = Lock(f);
    matches!(tried, Err(std::fs::TryLockError::WouldBlock))
}

/// What the app asks of the machine beyond git and the shell.
pub trait Host: Send + Sync {
    /// The programs the app runs and reads the answers of.
    fn programs(&self) -> &dyn Programs;
    /// The host's reading now.
    fn reading(&self) -> Reading;
    /// Every process of this user, with its environment's factorium tag.
    fn processes(&self) -> Vec<Proc>;
    /// The same listing if already available in memory. Otherwise the daemon
    /// calls `processes` beside the ticks.
    fn processes_now(&self) -> Option<Vec<Proc>> {
        None
    }
    /// Whether process `pid` is alive.
    fn alive(&self, pid: u32) -> bool;
    /// Asks process `pid` to end (TERM); whether it could be signalled.
    fn terminate(&self, pid: u32) -> bool;
    /// The user's home, where harnesses keep their sessions and git its config.
    fn home(&self) -> std::path::PathBuf;
    /// The app's one clock.
    fn clock(&self) -> std::sync::Arc<dyn Clock>;
    /// How far the host's local time is ahead of UTC at `at` (ms since
    /// the epoch), in seconds: what a time of day the owner sets is read in.
    fn utc_offset(&self, at: i64) -> i64;
    /// The directories its programs are found in, in order: `PATH`. An install or a removal of a
    /// program changes one.
    fn path(&self) -> Vec<std::path::PathBuf>;
    /// The shared temporary directory whose entries a run may leave behind
    /// ([`factorium_domain::tmp`]): `/private/tmp` on macOS, `/tmp` elsewhere.
    fn tmp(&self) -> std::path::PathBuf {
        if cfg!(target_os = "macos") { "/private/tmp".into() } else { "/tmp".into() }
    }
    /// The entries of `dir` each process of this user has open, or a file under them, or works in.
    fn holders(&self, dir: &std::path::Path) -> tmp::Holders {
        tmp::holders(self.programs(), dir)
    }
}

impl dyn Host + '_ {
    /// Whole minutes east of UTC, as stored in windows and used by the log.
    pub fn offset_min(&self, at: i64) -> i32 {
        (self.utc_offset(at) / 60) as i32
    }

    /// A pluggable workspace and terminal backend CLI (ADR 0070).
    pub fn backend(&self, bin: &str) -> Backend<'_> {
        Backend::new(self.programs(), bin)
    }

    /// git in `dir`, as this host runs it, dating what it commits by the host's clock.
    pub fn git(&self, dir: impl Into<std::path::PathBuf>) -> Git {
        Git::new(self.home(), dir).dated(self.clock())
    }

    /// Homebrew.
    pub fn brew(&self) -> Brew<'_> {
        Brew(self)
    }

    /// The host's memory guard's kills, as its log keeps them.
    pub fn memguard(&self) -> Memguard<'_> {
        Memguard(self.programs())
    }

    /// The host's power source, as `pmset` reads it on macOS.
    pub fn pmset(&self) -> Pmset<'_> {
        Pmset(self.programs())
    }

    /// The engine accounts' one home.
    pub fn stablehand(&self) -> stablehand::Stablehand<'_> {
        stablehand::Stablehand(self.programs())
    }
}

/// The real machine.
pub struct Machine {
    cpu: std::sync::Mutex<reading::Cpu>,
    /// The directory every disk reading is of.
    pub data: std::path::PathBuf,
}

impl Machine {
    pub fn new(data: std::path::PathBuf) -> Machine {
        Machine { cpu: Default::default(), data }
    }
}

impl Host for Machine {
    fn programs(&self) -> &dyn Programs {
        &System
    }

    fn reading(&self) -> Reading {
        let mut cpu = self.cpu.lock().unwrap_or_else(|p| p.into_inner());
        reading::read(&mut cpu, &self.data)
    }

    fn processes(&self) -> Vec<Proc> {
        procs::list()
    }

    fn alive(&self, pid: u32) -> bool {
        procs::alive(pid)
    }

    fn terminate(&self, pid: u32) -> bool {
        procs::terminate(pid)
    }

    fn home(&self) -> std::path::PathBuf {
        std::env::var_os("HOME").map(Into::into).unwrap_or_else(|| "/".into())
    }

    fn clock(&self) -> std::sync::Arc<dyn Clock> {
        std::sync::Arc::new(SystemClock)
    }

    fn utc_offset(&self, at: i64) -> i64 {
        let at = jiff::Timestamp::from_millisecond(at).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        jiff::tz::TimeZone::system().to_offset(at).seconds().into()
    }

    fn path(&self) -> Vec<std::path::PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect()
    }
}
