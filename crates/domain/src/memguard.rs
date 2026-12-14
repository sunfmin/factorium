//! The host's memory guard: a root job of the host's own (here
//! orca-studio.memguard), not factorium's, that past its bound on used
//! memory kills the largest process and says so through `logger`, one line
//! naming 杀掉. A run it kills ends red with no word of why; these lines
//! are that word, put in the red and made a finding (ADR 0056). A process
//! it names again lived on past its kill: its lines are one [`Process`]
//! (ADR 0065). How they are read from the host's log is the host's
//! (`factorium_host::memguard`).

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
    /// Its first and last kill (the same when named once), how often the
    /// guard named it, and the largest size it counted of it, MB.
    pub first: Kill,
    pub last: Kill,
    pub count: usize,
    pub mib: u64,
}

impl Process {
    /// One line: the first kill, and, named again, how often, until when,
    /// the size it reached, and that the kill did not take.
    pub fn line(&self) -> String {
        let first = self.first.line();
        if self.count == 1 {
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

/// How long a kill by the host's memory guard stays a finding, ms.
pub const KILL_SHOWN: i64 = 3_600_000;

/// Doctor's findings of the guard: that its log could not be read, for
/// `unread_why`; and of each process `kills` name in the last [`KILL_SHOWN`],
/// one finding however often it was named (ADR 0065), quiet (the watch
/// starts no round for it) when it touches no heavy command and names no
/// factorium process: what it killed, and the heavy commands of `queue`
/// that ran then and run still.
pub fn findings(kills: &[Kill], unread_why: Option<&str>, queue: &crate::heavy::Queue, f: &mut Vec<Found>) {
    if let Some(why) = unread_why {
        f.push(Found {
            owner: true,
            ..Found::new(
                "memguard:unread".into(),
                format!("{}; reds name no kill of it while this lasts", unread(why)),
                "access to the host's log is the owner's to give (a user in admin reads it); factorium does not get \
                 round it. This clears at the first read that goes well",
            )
        });
    }
    for p in processes(kills) {
        let ran = queue.running().filter(|e| e.started_at.is_some_and(|t| t <= p.last.at));
        let ran: Vec<String> = ran.map(|e| format!("`{}`", e.ask.what.chars().take(80).collect::<String>())).collect();
        let command: String = p.first.command.chars().take(200).collect();
        let found = Found::new(
            format!("memguard:{}:{}", p.first.pid, p.first.program()),
            format!(
                "the host's memory guard killed {}: {command}; heavy commands that ran then and run still: [{}]",
                p.line(),
                ran.join(", ")
            ),
            "a red of a run it killed names the kill; nothing to undo. Kills that come again: the setting \
             `memory_used_max_mib` holds starts under the guard's bound, once the owner gives its measure. A kill \
             that did not take is the host's (its process is shielded or ignores the signal), not factorium's",
        );
        f.push(Found { quiet: ran.is_empty() && !command.contains("factorium"), ..found });
    }
}

/// That the guard's kills could not be read, and `why`: a red and doctor say
/// it, so no kill is taken for none.
pub fn unread(why: &str) -> String {
    format!("the host's memory guard's kills could not be read: {why}")
}
