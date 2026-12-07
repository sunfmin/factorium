//! Admission: whether one more worker may start, from the host's memory and
//! disk alone (no concurrency number: the reading says whether there is
//! room). A start is not heavy: the CPU, the load and the heavy queue's wait
//! hold none (ADR 0058). Whether the host has room for one more heavy
//! command, which the CPU does hold, is read here too ([`room`], [`calm`]).
//!
//! Which ready issue starts next (ADR 0020): the one whose checkout
//! has the fewest live workers; among those, one a live worker of its
//! checkout waits for (parked behind it); then the one ready longest; then
//! by checkout and number, so the order is total. A checkout with
//! `workers_per_checkout` live workers, parked ones among them, starts none
//! but an urgent issue's, one that starts ahead (a promotion's mutants
//! issue, which admission still holds) or one a live worker of
//! its own waits for (else its parked workers hold the place it needs, ADR 0057);
//! that worker still counts as live.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::issue::Across;
use crate::settings::{Setting, Settings};
use crate::tracker::IssueRow;

/// What the host read, as the rules see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub cpu_busy: u64,
    /// How long before it was read the window `cpu_busy` is over may have begun, ms.
    pub cpu_over_ms: i64,
    pub cores: u64,
    /// The last minute's load average, in percent of the cores: kept with
    /// each heavy run, bounding nothing.
    pub load: u64,
    pub memory_free: u64,
    /// Memory used, MiB, as `memory_used_max_mib` measures it.
    pub memory_used_mib: u64,
    pub disk_free: u64,
}

const GIB: u64 = 1 << 30;

/// Why the disk is under its floor, if it is.
fn low_disk(r: &Reading, s: &Settings) -> Option<String> {
    disk_short(r, s).then(|| {
        // In tenths cut, not rounded: a byte under the floor never reads as the floor.
        let tenths = (r.disk_free as u128 * 10 / GIB as u128) as u64;
        let floor = s.get(Setting::DiskFloorGib);
        format!("disk: {}.{} GiB free, under the floor of {floor} GiB", tenths / 10, tenths % 10)
    })
}

/// Why too little memory is free, if it is.
fn low_memory(r: &Reading, s: &Settings) -> Option<String> {
    let min = s.get(Setting::MemoryFreeMin);
    (r.memory_free < min).then(|| format!("memory: {}% free, under {min}%", r.memory_free))
}

/// Why the host's memory used is past `memory_used_max_mib`, if it is set
/// and it is: the host's memory guard kills the largest process past its
/// own bound, and a start then is what it kills.
fn over_memory(r: &Reading, s: &Settings) -> Option<String> {
    let max = s.get(Setting::MemoryUsedMaxMib);
    (max > 0 && r.memory_used_mib > max).then(|| format!("memory: {} MiB used, over {max} MiB", r.memory_used_mib))
}

/// Why the CPU is too busy for one more heavy command, if it is.
fn busy(r: &Reading, s: &Settings) -> Option<String> {
    let max = s.get(Setting::CpuBusyMax);
    (r.cpu_busy > max).then(|| format!("cpu: {}% busy, over {max}%", r.cpu_busy))
}

/// The first of `why`, if any: the start is held.
fn first(why: impl IntoIterator<Item = String>) -> Result<(), String> {
    why.into_iter().next().map_or(Ok(()), Err)
}

/// The CPU free for heavy commands beside what runs, in hundredths of a
/// core: what the reading leaves under `cpu_busy_max`; else why there is no
/// room for any.
pub fn room(r: &Reading, s: &Settings) -> Result<u64, String> {
    first([low_disk(r, s), busy(r, s), low_memory(r, s), over_memory(r, s)].into_iter().flatten())?;
    // A percent of the CPU is a hundredth of a core for each core.
    Ok(s.get(Setting::CpuBusyMax).saturating_sub(r.cpu_busy).saturating_mul(r.cores))
}

/// Whether the host's memory used is under `memory_used_max_mib`, else why
/// not: the heavy queue starts its oldest with nothing running only so (or
/// once it has waited `queue_wait_bound`), as the host's memory guard would
/// kill what it starts.
pub fn calm(r: &Reading, s: &Settings) -> Result<(), String> {
    first(over_memory(r, s))
}

/// Whether one more worker may start, urgent or not: only memory and disk,
/// which a session takes, hold it; else the first of [`holds`].
pub fn admit(r: &Reading, s: &Settings) -> Result<(), String> {
    first(holds(r, s))
}

/// Every reason [`admit`] holds a start, the disk first: each reading
/// beside its limit, in the limit's unit.
pub fn holds(r: &Reading, s: &Settings) -> Vec<String> {
    [low_disk(r, s), low_memory(r, s), over_memory(r, s)].into_iter().flatten().collect()
}

/// Whether the disk is under its floor: the time to reclaim `target/`.
pub fn disk_short(r: &Reading, s: &Settings) -> bool {
    r.disk_free < s.get(Setting::DiskFloorGib) * GIB
}

/// What the live workers hold of each checkout: how many there are, and
/// the issues of their own checkout that their issues wait for (a worker
/// whose issue is blocked is parked behind them).
#[derive(Clone, Debug, Default)]
pub struct Live {
    workers: BTreeMap<String, usize>,
    awaited: BTreeSet<(String, u64)>,
}

impl Live {
    /// From each live worker's checkout and what its issue waits for.
    pub fn of<'a>(workers: impl IntoIterator<Item = (&'a str, &'a [Across])>) -> Live {
        let mut live = Live::default();
        for (checkout, waits) in workers {
            *live.workers.entry(checkout.to_string()).or_default() += 1;
            let own = waits.iter().filter(|a| a.checkout == checkout);
            live.awaited.extend(own.map(|a| (a.checkout.clone(), a.number)));
        }
        live
    }

    /// How many live workers `checkout` has, those in landing and those parked among them.
    pub fn on(&self, checkout: &str) -> usize {
        self.workers.get(checkout).copied().unwrap_or(0)
    }

    /// Whether a live worker of its own checkout waits for `issue`.
    pub fn awaits(&self, issue: &IssueRow) -> bool {
        self.awaited.contains(&(issue.checkout.clone(), issue.number))
    }
}

/// `ready` in the order they start, given the `live` workers.
pub fn order(mut ready: Vec<IssueRow>, live: &Live) -> Vec<IssueRow> {
    let key = |r: &IssueRow| (live.on(&r.checkout), !live.awaits(r), r.ready_at, r.checkout.clone(), r.number);
    ready.sort_by_cached_key(key);
    ready
}

/// Whether its checkout's cap holds the start of `issue`: neither urgent,
/// nor starting ahead, nor waited for by a live worker of its checkout
/// (parked behind it, that worker frees its place only once it starts),
/// and its checkout runs `cap` live workers or more, those in landing and
/// those parked among them.
pub fn capped(live: &Live, issue: &IssueRow, cap: u64) -> bool {
    !issue.urgent && !issue.ahead && !live.awaits(issue) && live.on(&issue.checkout) as u64 >= cap
}
