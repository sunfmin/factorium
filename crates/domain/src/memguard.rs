//! The host's memory guard: a root job of the host's own (here
//! orca-studio.memguard), not factorium's, that past its bound on used
//! memory kills the largest process and says so through `logger`, one line
//! naming 杀掉. A run it kills ends red with no word of why; these lines
//! are that word, put in the red and made a finding (ADR 0056). How they
//! are read from the host's log is the host's (`factorium_host::memguard`).

use serde::{Deserialize, Serialize};

use crate::watch::Found;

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

/// What a red says of `kills` during its run; empty for none.
pub fn said(kills: &[Kill]) -> String {
    let lines: Vec<String> = kills.iter().map(Kill::line).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("\nthe host's memory guard killed, as this ran: {}", lines.join("; "))
}

/// How long a kill by the host's memory guard stays a finding, ms.
pub const KILL_SHOWN: i64 = 3_600_000;

/// Doctor's finding of each of `kills`, those of the last [`KILL_SHOWN`]:
/// what it killed, and the heavy commands of `queue` that ran then and run still.
pub fn findings(kills: &[Kill], queue: &crate::heavy::Queue) -> Vec<Found> {
    let found = kills.iter().map(|k| {
        let ran = queue.running().filter(|e| e.started_at.is_some_and(|t| t <= k.at));
        let ran: Vec<String> = ran.map(|e| format!("`{}`", e.ask.what.chars().take(80).collect::<String>())).collect();
        let command: String = k.command.chars().take(200).collect();
        Found::new(
            format!("memguard:{}:{}", k.at, k.pid),
            format!(
                "the host's memory guard killed {}: {command}; heavy commands that ran then and run still: [{}]",
                k.line(),
                ran.join(", ")
            ),
            "a red of a run it killed names the kill; nothing to undo. Kills that come again: the setting \
             `memory_used_max_mib` holds starts under the guard's bound, once the owner gives its measure",
        )
    });
    found.collect()
}
