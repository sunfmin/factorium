//! The host's memory guard's kills, read from macOS's log: every call is
//! `log show`, run through [`Programs`]; its command line, its predicate,
//! the time it is given and the lines it prints are read here and nowhere
//! else. The scenarios' stand-in is the fixture's `log.rs`. What a red or
//! doctor makes of a kill is [`factorium_domain::memguard`]'s.

use factorium_domain::memguard::Kill;

use crate::shell::Programs;

/// What `log show --predicate` picks of the host's log: the guard's kills,
/// the lines its `logger` wrote naming 杀掉.
const PREDICATE: &str = r#"process == "logger" AND eventMessage CONTAINS "杀掉""#;

/// The host's log, reached through the programs the host runs.
pub struct Memguard<'a>(pub &'a dyn Programs);

impl Memguard<'_> {
    /// The guard's kills from `from` to `to` (ms since the epoch), the
    /// host's local time `offset_min` east of UTC: none on a host whose log
    /// has none, or no `log`. A read `log` failed is no answer of none: it
    /// is `Err` with what `log` said (a user not in admin is refused the
    /// log store).
    pub fn kills(&self, from: i64, to: i64, offset_min: i32) -> Result<Vec<Kill>, String> {
        if !self.0.found("log") {
            return Ok(Vec::new());
        }
        // Whole seconds that hold both ends.
        let (start, end) = (local(from, offset_min), local(to.saturating_add(999), offset_min));
        let args = ["show", "--style", "compact", "--start", &start, "--end", &end, "--predicate", PREDICATE];
        let said = self.0.run("log", &args);
        if !said.ok {
            let why = said.err.trim();
            return Err(if why.is_empty() { "`log show` failed and said nothing".into() } else { why.into() });
        }
        let kills = said.out.lines().filter_map(|l| parse(l, offset_min));
        Ok(kills.filter(|k| (from - 999..=to).contains(&k.at)).collect())
    }
}

/// `at` (ms since the epoch) as the host's local time `offset_min` east of
/// UTC: `YYYY-MM-DD HH:MM:SS`, as `log show --start` reads it and as each
/// line it prints begins.
pub fn local(at: i64, offset_min: i32) -> String {
    let at = at.saturating_add(i64::from(offset_min) * 60_000);
    let t = jiff::Timestamp::from_millisecond(at).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    t.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// A line of `log show --style compact` the guard wrote, read at the host's
/// offset `offset_min`; none, a line that is not one.
fn parse(line: &str, offset_min: i32) -> Option<Kill> {
    let stamp = line.get(..19)?;
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", stamp).ok()?;
    let utc = civil.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond();
    let at = utc - i64::from(offset_min) * 60_000;
    let used_mib = line.split_once("总占用 ")?.1.split_once(' ')?.0.parse().ok()?;
    // `杀掉最大的员工进程 PID 63919（felix，3750 MB）：<command>`
    let (pid, rest) = line.split_once("杀掉")?.1.split_once("PID ")?.1.split_once('（')?;
    let (owner, command) = rest.split_once("）：")?;
    let (pid, mib) = (pid.parse().ok()?, owner.rsplit_once('，')?.1.trim_end_matches(" MB").parse().ok()?);
    let time = stamp.get(11..)?.to_string();
    Some(Kill { at, time, pid, mib, used_mib, command: command.trim().to_string() })
}
