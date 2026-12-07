//! The host's memory guard: a root job of the host's own (here
//! orca-studio.memguard), not factorium's, that past its bound on used
//! memory kills the largest process and says so through `logger`, one line
//! naming 杀掉. A run it kills ends red with no word of why; these lines
//! are that word, put in the red and made a finding (ADR 0056). A process
//! it names again lived on past its kill: its lines are one [`Process`]
//! (ADR 0065). How they are read from the host's log is the host's
//! (`factorium_host::memguard`).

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
    /// Its command's first word, without its directory.
    pub fn program(&self) -> &str {
        self.command.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("")
    }

    /// One line: when, the pid, the program and its size, and the host's use.
    pub fn line(&self) -> String {
        let (time, pid, process, mib, used) = (&self.time, self.pid, self.program(), self.mib, self.used_mib);
        format!("{time} pid {pid} {process} ({mib} MB; the host {used} MB used)")
    }
}

/// One process the guard named, once or again: a kill that did not take
/// leaves it running, and the guard names it at its next pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    /// Its first kill.
    pub first: Kill,
    /// Its last kill; the first when named once.
    pub last: Kill,
    /// How many times the guard named it.
    pub count: usize,
    /// The largest size the guard counted of it, MB.
    pub mib: u64,
}

impl Process {
    /// Its key: the pid and its program, the same while the guard names it.
    pub fn key(&self) -> String {
        format!("{}:{}", self.first.pid, self.first.program())
    }

    /// Whether the guard named it again: its kill did not take.
    pub fn lived_on(&self) -> bool {
        self.count > 1
    }

    /// One line: the first kill, and, named again, how often, until when,
    /// the size it reached, and that the kill did not take.
    pub fn line(&self) -> String {
        let first = self.first.line();
        if !self.lived_on() {
            return first;
        }
        let (count, last, mib) = (self.count, &self.last.time, self.mib);
        format!("{first}, named {count} times until {last}, to {mib} MB: the guard's kill did not take")
    }
}

/// `kills` as the processes they name, in the order of their first kill:
/// one process per pid and program.
pub fn processes(kills: &[Kill]) -> Vec<Process> {
    let mut sorted: Vec<&Kill> = kills.iter().collect();
    sorted.sort_by_key(|k| k.at);
    let mut out: Vec<Process> = Vec::new();
    for k in sorted {
        match out.iter_mut().find(|p| p.first.pid == k.pid && p.first.program() == k.program()) {
            Some(p) => (p.last, p.count, p.mib) = (k.clone(), p.count + 1, p.mib.max(k.mib)),
            None => out.push(Process { first: k.clone(), last: k.clone(), count: 1, mib: k.mib }),
        }
    }
    out
}

/// What a red says of `kills` during its run, or of why they could not be
/// read; empty for none.
pub fn said(kills: &Result<Vec<Kill>, String>) -> String {
    let kills = match kills {
        Ok(kills) => kills,
        Err(why) => return format!("\n{}", unread(why)),
    };
    let lines: Vec<String> = processes(kills).iter().map(Process::line).collect();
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
