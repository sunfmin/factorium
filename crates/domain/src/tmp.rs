//! What a gate, a landing's gate or idle work leaves in the host's shared
//! temporary directory (`/private/tmp` on macOS): the run user's entries
//! there are read as the run starts and as it ends, and the new ones still
//! there that a name ties to the run's checkout ([`of`]) are what it left,
//! told by their names' prefixes, but the reports `sample` and `spindump`
//! write there, any session's, an entry whose name carries the pid of a
//! process still running (another run in progress: the run's own have ended
//! as it ends), and one a live process of another run holds, which the host
//! leaves out as it reads (where it cannot tell, the run is not judged: it
//! is charged with nothing, and a finding says why). Each is recorded
//! against the run's checkout, a doctor finding and an issue of that
//! checkout, one open at a time; the growth measured names what filled the
//! disk beside admission's disk line (ADR 0073). factorium removes nothing
//! there: the leak is the repo's to fix. How the directory is read is the
//! host's (`factorium_host::tmp`).

use std::collections::{BTreeMap, BTreeSet};

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::heavy::{Asker, LineJob};
use crate::watch::Found;
use crate::{command, id};

/// The title of a checkout's one open issue of what its runs leave: each later run that leaves
/// some is a comment on it.
pub const TITLE: &str = "Gates and idle runs leave entries in the shared temporary directory";

/// How long a run's leftovers stay a finding and count as growth: two days, the incident's span.
pub const SHOWN: i64 = 2 * 24 * 3_600_000;

/// The id of the one stream of what runs left.
pub fn tmp_id() -> Uuid {
    id("tmp")
}

/// The checkout whose run `asker`'s is measured: a line's gate, a landing's gate, idle work.
pub fn measured(asker: &Asker) -> Option<&str> {
    match asker {
        Asker::Line { checkout, job: LineJob::Gate(_), .. }
        | Asker::Landing { checkout, .. }
        | Asker::Idle { checkout } => Some(checkout),
        Asker::Line { job: LineJob::Cut, .. } | Asker::Worker { .. } | Asker::Hold { .. } | Asker::Program => None,
    }
}

/// An entry of the directory as a run's end reads it: its name and its size, everything under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub bytes: u64,
}

/// What a run left of one prefix: `pattern` the directory's path and the prefix, `*` after it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    pub pattern: String,
    pub entries: u64,
    pub bytes: u64,
}

impl Left {
    /// `/private/tmp/web-test.* 3 entries, 54.0 MiB`.
    pub fn line(&self) -> String {
        format!("{} {} entries, {}", self.pattern, self.entries, size(self.bytes))
    }
}

/// The prefix `name` is told by: up to its last `.`, `-` or `_` when four or more letters and
/// digits follow it (`mktemp`'s `web-test.Ab12Cd`), else short of its last six characters
/// (`tempfile`'s `.tmpAb12Cd`), else all of it.
pub fn prefix(name: &str) -> &str {
    let cut = name.rfind(['.', '-', '_']).filter(|&i| i > 0);
    if let Some(i) = cut.filter(|&i| {
        let tail = &name[i + 1..];
        tail.len() >= 4 && tail.chars().all(|c| c.is_ascii_alphanumeric())
    }) {
        return &name[..=i];
    }
    match name.char_indices().rev().nth(5) {
        Some((i, _)) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Whether `name` is a report `sample` or `spindump` writes there of some process
/// (`factorium_2026-12-15_022718_v1ME.sample.txt`, `ruby_812.spindump.txt`): any session
/// diagnosing a process writes one in the run's window, so it is no run's leftover.
pub fn report(name: &str) -> bool {
    if name == "spindump.txt" || name.strip_suffix(".spindump.txt").is_some_and(|s| !s.is_empty()) {
        return true;
    }
    let Some(stem) = name.strip_suffix(".sample.txt") else { return false };
    let mut parts = stem.rsplitn(4, '_');
    let (Some(rand), Some(time), Some(date), Some(process)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let dated = |s: &str, dashes: &[usize]| {
        s.bytes().enumerate().all(|(i, b)| if dashes.contains(&i) { b == b'-' } else { b.is_ascii_digit() })
    };
    let random = !rand.is_empty() && rand.bytes().all(|b| b.is_ascii_alphanumeric());
    !process.is_empty() && date.len() == 10 && dated(date, &[4, 7]) && time.len() == 6 && dated(time, &[]) && random
}

/// The pid of the process that made `name`, where its name says it: `<prefix>.<pid>.<random>`
/// (`tide-xcode-hostbuild.78175.Ab12Cd`), the last but one of three or more parts by `.`, all digits.
pub fn maker(name: &str) -> Option<u32> {
    let mut parts = name.rsplit('.');
    let (Some(_), Some(pid), Some(_)) = (parts.next(), parts.next(), parts.next()) else { return None };
    pid.bytes().all(|b| b.is_ascii_digit()).then(|| pid.parse().ok())?
}

/// Whether `name` is `checkout`'s: it starts with a prefix `checkout` declares (`tmp_prefixes`,
/// an empty one none), or the longest name of `listed` it starts with, a `-`, `.` or `_` after it,
/// is `checkout` (`tide-xcode-hostbuild.…` is `tide-xcode`'s, not `tide`'s). Nothing else ties an
/// entry to a run: the directory keeps no maker, and every session of the user writes there.
pub fn of(name: &str, checkout: &str, declared: &[String], listed: &[&str]) -> bool {
    let names = |c: &&&str| name.strip_prefix(**c).is_some_and(|t| t.starts_with(['-', '.', '_']));
    declared.iter().any(|p| !p.is_empty() && name.starts_with(p.as_str()))
        || listed.iter().filter(names).max_by_key(|c| c.len()).is_some_and(|c| *c == checkout)
}

/// What a run left in `dir`, its `new` entries by prefix, the largest first: but the
/// [`report`]s, and those whose [`maker`] is `running` as the run ends, another run's in progress.
pub fn left(dir: &str, new: &[Entry], running: impl Fn(u32) -> bool) -> Vec<Left> {
    let pattern = |e: &Entry| format!("{}/{}*", dir.trim_end_matches('/'), prefix(&e.name));
    let new = new.iter().filter(|e| !report(&e.name) && !maker(&e.name).is_some_and(&running));
    let by = summed(new.map(|e| ((), Left { pattern: pattern(e), entries: 1, bytes: e.bytes })));
    by.into_iter().map(|(_, l)| l).collect()
}

/// `lefts` summed by key and pattern, the most bytes first, then by key and pattern.
fn summed<K: Ord>(lefts: impl Iterator<Item = (K, Left)>) -> Vec<(K, Left)> {
    let mut by: Vec<(K, Left)> = Vec::new();
    for (k, l) in lefts {
        match by.iter_mut().find(|(c, g)| *c == k && g.pattern == l.pattern) {
            Some((_, g)) => (g.entries, g.bytes) = (g.entries + l.entries, g.bytes + l.bytes),
            None => by.push((k, l)),
        }
    }
    by.sort_by(|(c, a), (d, b)| b.bytes.cmp(&a.bytes).then_with(|| (c, &a.pattern).cmp(&(d, &b.pattern))));
    by
}

/// `bytes` as a person reads them: `812.3 GiB`, `54.0 MiB`, `12.0 KiB`, `300 B`.
pub fn size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)];
    match UNITS.iter().find(|(_, u)| bytes >= *u) {
        Some((name, u)) => format!("{}.{} {name}", bytes / u, bytes % u * 10 / u),
        None => format!("{bytes} B"),
    }
}

/// What one run left: its checkout, its label (`fast gate of web`), when it ended, the run
/// user's entries in the directory as it started and as it ended, and what it left, if judged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub checkout: String,
    pub what: String,
    pub at: i64,
    pub before: u64,
    pub after: u64,
    pub left: Vec<Left>,
    /// Why `left` is not the run's to answer for: who holds its entries could not be read, so
    /// another run's may be among them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unjudged: Option<String>,
}

impl Run {
    /// One line: what ran, and each prefix it left, or that was new as it ended.
    pub fn line(&self) -> String {
        let left: Vec<String> = self.left.iter().map(Left::line).collect();
        let (what, before, after) = (&self.what, self.before, self.after);
        let left_or_new = if self.unjudged.is_some() { "ended beside new" } else { "left" };
        format!(
            "`{what}` {left_or_new} {} (the run user's entries {before} as it started, {after} as it ended)",
            left.join("; ")
        )
    }
}

/// The runs that left something, or may have, not judged; the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leftovers {
    pub runs: Vec<Run>,
}

impl Leftovers {
    /// What the judged runs of the last [`SHOWN`] before `now` left, by checkout and prefix, the most bytes first.
    pub fn growth(&self, now: i64) -> Vec<(&str, Left)> {
        let recent = self.runs.iter().filter(|r| now - r.at < SHOWN && r.unjudged.is_none());
        summed(recent.flat_map(|r| r.left.iter().map(|l| (r.checkout.as_str(), l.clone()))))
    }

    /// Admission's disk line with the largest growth measured beside it, if any.
    pub fn beside_disk(&self, disk: &str, now: i64) -> String {
        match self.growth(now).first() {
            Some((c, l)) => format!("{disk}; the largest growth measured: {c}'s runs left {}", l.line()),
            None => disk.into(),
        }
    }

    /// Doctor's findings: a checkout whose runs left something in the last [`SHOWN`], quiet (its
    /// issue carries the work, the watch has none), naming each prefix and the last run; and one
    /// with runs not judged since, quiet too, naming the last and why.
    pub fn findings(&self, now: i64, f: &mut Vec<Found>) {
        let growth = self.growth(now);
        let checkouts: BTreeSet<&str> = growth.iter().map(|(c, _)| *c).collect();
        for c in checkouts {
            let of: Vec<String> = growth.iter().filter(|(d, _)| *d == c).map(|(_, l)| l.line()).collect();
            let last = self
                .runs
                .iter()
                .rev()
                .find(|r| r.checkout == c && r.unjudged.is_none())
                .map(Run::line)
                .unwrap_or_default();
            let found = Found::new(
                format!("tmp:{c}"),
                format!("{c}'s gates and idle runs left, in the last two days: {}; the last: {last}", of.join("; ")),
                format!(
                    "its issue \"{TITLE}\" on {c} is the checkout's: its runs are to remove what they make there. \
                     factorium removes nothing there; what is left fills the disk until admission's floor holds \
                     every worker"
                ),
            );
            f.push(Found { quiet: true, ..found });
        }
        // The last of each checkout: a later one's takes its place.
        let unjudged: BTreeMap<&str, (&Run, &str)> = (self.runs.iter().filter(|r| now - r.at < SHOWN))
            .filter_map(|r| Some((r.checkout.as_str(), (r, r.unjudged.as_deref()?))))
            .collect();
        for (c, (last, why)) in unjudged {
            let found = Found::new(
                format!("tmp:unjudged:{c}"),
                format!(
                    "what {c}'s run left was not judged, as who holds it could not be read: {why}; {}",
                    last.line()
                ),
                "nothing: the run is charged with none of it, since another run may hold it; a leak shows again at a \
                 run that is judged. Where it comes back, see why `lsof` does not answer: a host under heavy load",
            );
            f.push(Found { quiet: true, ..found });
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum TmpEvent {
    TmpLeft { run: Run },
}

pub struct TmpLeftovers;

impl Aggregate for TmpLeftovers {
    const NAME: &'static str = "tmp";
    type State = Leftovers;
    type Event = TmpEvent;

    fn evolve(s: &mut Leftovers, TmpEvent::TmpLeft { run }: TmpEvent) {
        // Runs older than [`SHOWN`] before this one count no more.
        s.runs.retain(|r| run.at - r.at < SHOWN);
        s.runs.push(run);
    }
}

command!(RecordLeft, "tmp.left", TmpLeftovers, Run, |_p| tmp_id(), |s, p, now| {
    Ok(vec![TmpEvent::TmpLeft { run: p.clone() }])
});
