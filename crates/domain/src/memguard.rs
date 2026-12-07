//! The host's memory guard: a root job of the host's own (here
//! orca-studio.memguard), not factorium's, that past its bound on used
//! memory kills the largest process and says so through `logger`, one line
//! naming 杀掉. A run it kills ends red with no word of why; these lines
//! are that word, put in the red and made a finding (ADR 0056). How they
//! are read from the host's log is the host's (`factorium_host::memguard`).

use serde::{Deserialize, Serialize};

/// One kill, as the guard said it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kill {
    /// When, ms since the epoch.
    pub at: i64,
    /// When, as the host's local time of day said it: `HH:MM:SS`.
    pub time: String,
    pub pid: u32,
    /// The killed process's size, MB as the guard counts it.
    pub mib: u64,
    /// The host's memory used as the guard measured it, MB.
    pub used_mib: u64,
    /// The killed process's command line, as the log keeps it (cut short there).
    pub command: String,
}

impl Kill {
    /// One line: when, the pid, the program (its command's first word, without its directory) and
    /// its size, and the host's use.
    pub fn line(&self) -> String {
        let process = self.command.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("");
        let (time, pid, mib, used) = (&self.time, self.pid, self.mib, self.used_mib);
        format!("{time} pid {pid} {process} ({mib} MB; the host {used} MB used)")
    }
}

/// What a red says of `kills` during its run, or of why they could not be
/// read; empty for none.
pub fn said(kills: &Result<Vec<Kill>, String>) -> String {
    let kills = match kills {
        Ok(kills) => kills,
        Err(why) => return format!("\n{}", unread(why)),
    };
    let lines: Vec<String> = kills.iter().map(Kill::line).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("\nthe host's memory guard killed, as this ran: {}", lines.join("; "))
}

/// That the guard's kills could not be read, and `why`: a red and doctor say
/// it, so no kill is taken for none.
pub fn unread(why: &str) -> String {
    format!("the host's memory guard's kills could not be read: {why}")
}
