//! What a gate, a landing's gate or idle work leaves in the host's shared
//! temporary directory (`/private/tmp` on macOS): the run user's entries
//! there are read as the run starts and as it ends, and the new ones still
//! there are what it left, told by their names' prefixes. Each is recorded
//! against the run's checkout, a doctor finding and an issue of that
//! checkout, one open at a time; the growth measured names what filled the
//! disk beside admission's disk line (ADR 0073). factorium removes
//! nothing there: the leak is the repo's to fix. How the directory is read
//! is the host's (`factorium_host::tmp`).

use std::collections::BTreeSet;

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

/// What a run left in `dir`: the entries of `after` not in `before`, by prefix, the largest first.
pub fn left(dir: &str, before: &BTreeSet<String>, after: &[Entry]) -> Vec<Left> {
    let mut by: Vec<Left> = Vec::new();
    for e in after.iter().filter(|e| !before.contains(&e.name)) {
        let pattern = format!("{}/{}*", dir.trim_end_matches('/'), prefix(&e.name));
        match by.iter_mut().find(|l| l.pattern == pattern) {
            Some(l) => (l.entries, l.bytes) = (l.entries + 1, l.bytes + e.bytes),
            None => by.push(Left { pattern, entries: 1, bytes: e.bytes }),
        }
    }
    by.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.pattern.cmp(&b.pattern)));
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
/// user's entries in the directory as it started and as it ended, and what it left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub checkout: String,
    pub what: String,
    pub at: i64,
    pub before: u64,
    pub after: u64,
    pub left: Vec<Left>,
}

impl Run {
    /// One line: what ran, and each prefix it left.
    pub fn line(&self) -> String {
        let left: Vec<String> = self.left.iter().map(Left::line).collect();
        let (what, before, after) = (&self.what, self.before, self.after);
        format!(
            "`{what}` left {} (the run user's entries {before} as it started, {after} as it ended)",
            left.join("; ")
        )
    }
}

/// What a checkout's runs left of one prefix, summed over the runs of the last [`SHOWN`] that left any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Growth {
    pub checkout: String,
    pub pattern: String,
    pub entries: u64,
    pub bytes: u64,
}

impl Growth {
    /// `tide-xcode's runs left /private/tmp/tide-xcode-project.* 13767 entries, 812.3 GiB`.
    pub fn line(&self) -> String {
        let left = Left { pattern: self.pattern.clone(), entries: self.entries, bytes: self.bytes };
        format!("{}'s runs left {}", self.checkout, left.line())
    }
}

/// The runs that left something, the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leftovers {
    pub runs: Vec<Run>,
}

impl Leftovers {
    /// What the runs of the last [`SHOWN`] before `now` left, by checkout and prefix, the most bytes first.
    pub fn growth(&self, now: i64) -> Vec<Growth> {
        let mut by: Vec<Growth> = Vec::new();
        for r in self.runs.iter().filter(|r| now - r.at < SHOWN) {
            for l in &r.left {
                match by.iter_mut().find(|g| g.checkout == r.checkout && g.pattern == l.pattern) {
                    Some(g) => (g.entries, g.bytes) = (g.entries + l.entries, g.bytes + l.bytes),
                    None => by.push(Growth {
                        checkout: r.checkout.clone(),
                        pattern: l.pattern.clone(),
                        entries: l.entries,
                        bytes: l.bytes,
                    }),
                }
            }
        }
        by.sort_by(|a, b| {
            b.bytes.cmp(&a.bytes).then_with(|| (&a.checkout, &a.pattern).cmp(&(&b.checkout, &b.pattern)))
        });
        by
    }

    /// Admission's disk line with the largest growth measured beside it, if any.
    pub fn beside_disk(&self, disk: &str, now: i64) -> String {
        match self.growth(now).first() {
            Some(g) => format!("{disk}; the largest growth measured: {}", g.line()),
            None => disk.into(),
        }
    }

    /// Doctor's findings: a checkout whose runs left something in the last [`SHOWN`], quiet (its
    /// issue carries the work, the watch has none), naming each prefix and the last run.
    pub fn findings(&self, now: i64, f: &mut Vec<Found>) {
        let growth = self.growth(now);
        let checkouts: BTreeSet<&str> = growth.iter().map(|g| g.checkout.as_str()).collect();
        for c in checkouts {
            let of: Vec<String> = growth.iter().filter(|g| g.checkout == c).map(|g| Left::line(&g.into())).collect();
            let last = self.runs.iter().rev().find(|r| r.checkout == c).map(Run::line).unwrap_or_default();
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
    }
}

impl From<&Growth> for Left {
    fn from(g: &Growth) -> Left {
        Left { pattern: g.pattern.clone(), entries: g.entries, bytes: g.bytes }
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
