//! A time as the owner names one (RFC 3339, `2026-11-23T14:34:37+09:00`,
//! or ms since the epoch) and as factorium shows one (UTC, to the second),
//! and a span of time as the owner names one (`45m`).

use jiff::Timestamp;

/// An hour, ms.
pub const HOUR: i64 = 3_600_000;

/// A day, ms.
pub const DAY: i64 = 24 * HOUR;

/// `s` as ms since the epoch: RFC 3339 with its offset (`Z` or `±HH:MM`;
/// a space may stand for the `T`, and a fraction finer than a ms is
/// dropped), or a bare count of ms; either within years -9999 to 9999.
pub fn parse(s: &str) -> Result<i64, String> {
    let t = s.trim();
    let at = match t.parse::<i64>() {
        Ok(ms) => Timestamp::from_millisecond(ms),
        Err(_) => t.parse::<Timestamp>(),
    };
    at.map(|at| at.as_millisecond())
        .map_err(|e| format!("`{s}` is no time ({e}): name one as 2026-11-23T14:34:37+09:00 (or Z), or in ms"))
}

/// A duration given as `90s`, `45m` or `2h` (a bare number is minutes), in
/// ms; one past an i64 of ms, the most it holds.
pub fn duration_ms(s: &str) -> Result<i64, String> {
    let t = s.trim();
    let units = [('s', 1_000), ('m', 60_000), ('h', HOUR)];
    let (n, per) = units.iter().find_map(|&(u, per)| Some((t.strip_suffix(u)?, per))).unwrap_or((t, 60_000));
    let n: i64 = n.trim().parse().map_err(|_| format!("`{s}` is not a duration such as `90s`, `45m` or `2h`"))?;
    Ok(n.saturating_mul(per))
}

/// A span of `ms` in whole minutes, as a finding says how long.
pub fn minutes(ms: i64) -> i64 {
    ms / 60_000
}

/// Awake ms elapsed since `(at, awake_at)` when judged at `(now, awake_now)`.
/// Falls back to wall-clock `now - at` when `awake_at` was not recorded (an
/// older event or file) or `awake_now < awake_at` (the host rebooted).
pub fn awake_since(at: i64, awake_at: Option<i64>, now: i64, awake_now: i64) -> i64 {
    match awake_at {
        Some(a) if awake_now >= a => awake_now - a,
        _ => now - at,
    }
}

/// [`awake_since`] when `awake` is known, else wall-clock `now - at`.
pub fn awake_elapsed(at: i64, awake_at: Option<i64>, now: i64, awake: Option<i64>) -> i64 {
    awake.map_or(now - at, |a| awake_since(at, awake_at, now, a))
}

/// `ms` since the epoch as UTC, to the second: `2026-11-23T05:34:37Z`;
/// one past the years [`parse`] reads, as the nearest it reads.
pub fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000).clamp(Timestamp::MIN.as_second(), Timestamp::MAX.as_second());
    Timestamp::from_second(secs).expect("clamped to the range").to_string()
}

/// A time of day given as `HH:MM`, as the minute of the day it is.
pub fn minute_of_day(t: &str) -> Option<u32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// The latest time (ms) at or before `now` that is `minute` of the day on a
/// clock `offset` seconds ahead of UTC.
pub fn last_at(now: i64, offset: i64, minute: u32) -> i64 {
    let local = now + offset * 1000;
    let at = local.div_euclid(DAY) * DAY + i64::from(minute) * 60_000;
    (if at > local { at - DAY } else { at }) - offset * 1000
}

/// The first time (ms), from a day before `now` on, that a clock `offset`
/// seconds ahead of UTC reads `minute` of the day: on `date` (month, day)
/// of this year or the next, where given, else on any day; `None` for a
/// date no year has.
pub fn next_wall(now: i64, offset: i64, date: Option<(u8, u8)>, minute: u32) -> Option<i64> {
    let Some((month, day)) = date else {
        let at = last_at(now, offset, minute);
        return Some(if at < now { at + DAY } else { at });
    };
    let local = Timestamp::from_millisecond(now + offset * 1000).ok()?.to_zoned(jiff::tz::TimeZone::UTC);
    let (hour, min) = (i8::try_from(minute / 60).ok()?, i8::try_from(minute % 60).ok()?);
    let on = |year: i16| -> Option<i64> {
        let civil = jiff::civil::DateTime::new(year, month as i8, day as i8, hour, min, 0, 0).ok()?;
        Some(civil.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond() - offset * 1000)
    };
    on(local.year()).filter(|at| *at >= now - DAY).or_else(|| on(local.year() + 1))
}

/// `ms` on a clock `offset` seconds ahead of UTC, to the minute, with its
/// offset: `2026-12-02 08:30 +09:00`.
pub fn local(ms: i64, offset: i64) -> String {
    let at = Timestamp::from_millisecond(ms + offset * 1000).unwrap_or(Timestamp::UNIX_EPOCH);
    let t = at.to_string();
    let sign = if offset < 0 { '-' } else { '+' };
    let o = offset.abs() / 60;
    format!("{} {} {sign}{:02}:{:02}", &t[..10], &t[11..16], o / 60, o % 60)
}

/// A daily window given as `22:00-07:00` (it may pass midnight), as the
/// minutes of the day it opens and closes at; one that closes as it opens
/// is refused.
pub fn window(s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("`{s}` is no window such as `22:00-07:00`: two times of day, HH:MM, that differ");
    let (from, to) = s.split_once('-').ok_or_else(bad)?;
    match (minute_of_day(from), minute_of_day(to)) {
        (Some(from), Some(to)) if from != to => Ok((from, to)),
        _ => Err(bad()),
    }
}

/// A `--since` as the owner names one: a time ([`parse`]), or a span back
/// from now (`24h`, `90m`, `30s`: [`duration_ms`] with its unit, as a bare
/// number is ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    At(i64),
    Ago(i64),
}

impl Since {
    /// `s` as a span when it ends in a unit, otherwise as a time.
    pub fn parse(s: &str) -> Result<Since, String> {
        if s.trim().ends_with(['s', 'm', 'h']) { duration_ms(s).map(Since::Ago) } else { parse(s).map(Since::At) }
    }

    /// The time it names, ms since the epoch, `now` being now.
    pub fn at(self, now: i64) -> i64 {
        match self {
            Since::At(at) => at,
            Since::Ago(span) => now.saturating_sub(span),
        }
    }
}
