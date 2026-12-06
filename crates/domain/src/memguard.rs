//! The host's memory guard: a root job of the host's own (here
//! orca-studio.memguard), not factorium's, that past its bound on used
//! memory kills the largest process and says so through `logger`, one line
//! naming 杀掉. A run it kills ends red with no word of why; these lines
//! are that word, put in the red and made a finding (factorium#684).

use serde::{Deserialize, Serialize};

/// What `log show --predicate` picks of the host's log: the guard's kills.
pub const PREDICATE: &str = r#"process == "logger" AND eventMessage CONTAINS "杀掉""#;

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
    /// The killed program's name: its command's first word, without its directory.
    pub fn process(&self) -> &str {
        let program = self.command.split_whitespace().next().unwrap_or("");
        program.rsplit('/').next().unwrap_or(program)
    }

    /// One line: when, the pid, the process and its size, and the host's use.
    pub fn line(&self) -> String {
        let (time, pid, process, mib, used) = (&self.time, self.pid, self.process(), self.mib, self.used_mib);
        format!("{time} pid {pid} {process} ({mib} MB; the host {used} MB used)")
    }
}

/// `at` (ms since the epoch) as the host's local time `offset_min` east of
/// UTC: `YYYY-MM-DD HH:MM:SS`, as `log show --start` reads it.
pub fn local(at: i64, offset_min: i32) -> String {
    let at = at.saturating_add(i64::from(offset_min) * 60_000);
    let t = jiff::Timestamp::from_millisecond(at).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    t.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// A line of `log show --style compact` the guard wrote, read at the host's
/// offset `offset_min`; none, a line that is not one.
pub fn parse(line: &str, offset_min: i32) -> Option<Kill> {
    let stamp = line.get(..19)?;
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", stamp).ok()?;
    let utc = civil.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond();
    let at = utc - i64::from(offset_min) * 60_000;
    let number = |after: &str| -> Option<u64> {
        let rest = line.split_once(after)?.1;
        rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
    };
    let used_mib = number("总占用 ")?;
    let pid = u32::try_from(number("杀掉最大的员工进程 PID ")?).ok()?;
    // `（felix，3750 MB）：<command>`
    let (owner, command) = line.split_once("杀掉")?.1.split_once("）：")?;
    let size = owner.rsplit_once('，')?.1;
    let mib = size.trim_end_matches(" MB").trim().parse().ok()?;
    let time = stamp.get(11..)?.to_string();
    Some(Kill { at, time, pid, mib, used_mib, command: command.trim().to_string() })
}

/// What a red says of `kills` during its run; empty for none.
pub fn said(kills: &[Kill]) -> String {
    let lines: Vec<String> = kills.iter().map(Kill::line).collect();
    match lines.is_empty() {
        true => String::new(),
        false => format!("\nthe host's memory guard killed, as this ran: {}", lines.join("; ")),
    }
}
