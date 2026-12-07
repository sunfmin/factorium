//! Admission: whether the host has room for one more start, from its
//! reading alone (no concurrency number: the reading says whether there is
//! room), and for a worker, the workers under their share of the CPU and
//! the heavy queue keeping up.
//!
//! Which ready issue starts next (ADR 0020): the one whose checkout
//! has the fewest live workers; among those, one a live worker of its
//! checkout waits for (parked behind it); then the one ready longest; then
//! by checkout and number, so the order is total. A checkout with
//! `workers_per_checkout` live workers, parked ones among them, starts none
//! but an urgent issue's, one that starts ahead (a promotion's mutants
//! issue, which admission's load rules still hold) or one a live worker of
//! its own waits for (else its parked workers hold the place it needs, ADR 0057);
//! that worker still counts as live.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::heavy::Queue;
use crate::issue::Across;
use crate::settings::{Setting, Settings, Time};
use crate::tracker::IssueRow;

/// What the host read, as the rules see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub cpu_busy: u64,
    /// The last minute's load average, in percent of the cores.
    pub load: u64,
    pub memory_free: u64,
    /// Memory used, MiB, as `memory_used_max_mib` measures it.
    pub memory_used_mib: u64,
    pub disk_free: u64,
    /// The share of the CPU the workers' processes hold, in percent.
    pub workers_cpu: u64,
}

/// Where the host stops having room.
#[derive(Clone, Copy)]
struct Limits {
    cpu_busy_max: u64,
    load_max: u64,
    memory_free_min: u64,
    /// 0: off.
    memory_used_max_mib: u64,
    disk_floor_gib: u64,
}

const GIB: u64 = 1 << 30;

fn limits(s: &Settings) -> Limits {
    Limits {
        cpu_busy_max: s.get(Setting::CpuBusyMax),
        load_max: s.get(Setting::LoadMax),
        memory_free_min: s.get(Setting::MemoryFreeMin),
        memory_used_max_mib: s.get(Setting::MemoryUsedMaxMib),
        disk_floor_gib: s.get(Setting::DiskFloorGib),
    }
}

/// Each way the host lacks room for one more start, the disk first: each
/// reading beside its limit, in the limit's unit.
fn short(r: &Reading, l: Limits) -> Vec<String> {
    let mut why = Vec::new();
    if r.disk_free < l.disk_floor_gib * GIB {
        // In tenths cut, not rounded: a byte under the floor never reads as the floor.
        let tenths = (r.disk_free as u128 * 10 / GIB as u128) as u64;
        why.push(format!(
            "disk: {}.{} GiB free, under the floor of {} GiB",
            tenths / 10,
            tenths % 10,
            l.disk_floor_gib
        ));
    }
    if r.cpu_busy > l.cpu_busy_max {
        why.push(format!("cpu: {}% busy, over {}%", r.cpu_busy, l.cpu_busy_max));
    }
    why.extend(overloaded(r, l));
    if r.memory_free < l.memory_free_min {
        why.push(format!("memory: {}% free, under {}%", r.memory_free, l.memory_free_min));
    }
    why.extend(over_memory(r, l));
    why
}

/// Why the host's memory used is past `memory_used_max_mib`, if it is set
/// and it is: the host's memory guard kills the largest process past its
/// own bound, and a start then is what it kills.
fn over_memory(r: &Reading, l: Limits) -> Option<String> {
    (l.memory_used_max_mib > 0 && r.memory_used_mib > l.memory_used_max_mib)
        .then(|| format!("memory: {} MiB used, over {} MiB", r.memory_used_mib, l.memory_used_max_mib))
}

/// Why the host is overloaded, if it is: its load past `load_max` of the
/// cores, which the busy share, stopping at 100%, cannot show, while the
/// CPU is busier than half of `cpu_busy_max`. A thread waiting for a core
/// leaves no core idle; with half the CPU idle, a load past the cores is
/// threads waiting on no core (on I/O, in a kernel wait), which crowd no gate.
fn overloaded(r: &Reading, l: Limits) -> Option<String> {
    (r.load > l.load_max && !idle_under(r, l.cpu_busy_max)).then(|| {
        let (load, max, busy, cpu_max) = (r.load, l.load_max, r.cpu_busy, l.cpu_busy_max);
        format!("load: {load}% of the cores, over {max}%, with the CPU {busy}% busy, over half of {cpu_max}%")
    })
}

/// Whether the CPU is busy at most half of `cpu_busy_max`.
fn idle_under(r: &Reading, cpu_busy_max: u64) -> bool {
    r.cpu_busy * 2 <= cpu_busy_max
}

/// The first of `why`, if any: the start is held.
fn first(why: Vec<String>) -> Result<(), String> {
    why.into_iter().next().map_or(Ok(()), Err)
}

/// Whether the host has room for one more start; else why not.
pub fn room(r: &Reading, s: &Settings) -> Result<(), String> {
    first(short(r, limits(s)))
}

/// Whether the host is under its load bound (no load past `load_max`
/// with the CPU busier than half of `cpu_busy_max`) and its memory used
/// under `memory_used_max_mib`, else why not: the heavy
/// queue starts its oldest with nothing running only so (or once it has
/// waited `queue_wait_bound`), as a gate started on an overloaded host times
/// what else runs, not itself.
pub fn calm(r: &Reading, s: &Settings) -> Result<(), String> {
    let l = limits(s);
    overloaded(r, l).or_else(|| over_memory(r, l)).map_or(Ok(()), Err)
}

/// Whether the reading is well under the busy limit, at most half of it:
/// the heavy queue starts the next beside what runs on a shorter settle
/// (`heavy_settle_idle`).
pub fn idle(r: &Reading, s: &Settings) -> bool {
    idle_under(r, s.get(Setting::CpuBusyMax))
}

/// Whether one more worker may start at `now`: room, the workers under
/// their share of the CPU, and no heavy command of `queue` waiting past the
/// queue wait bound. The reading leaves out what runs in started slots, the
/// queue's to bound, and the queue starts beside them only while the host
/// has room, so it holds the host near the busy limit; a command waiting
/// that long is the load the reading cannot show, and another worker's
/// would only wait behind it.
pub fn admit(r: &Reading, queue: &Queue, now: i64, s: &Settings) -> Result<(), String> {
    first(holds(r, queue, now, s))
}

/// Every reason [`admit`] holds a start at `now`, in the order it asks.
pub fn holds(r: &Reading, queue: &Queue, now: i64, s: &Settings) -> Vec<String> {
    let mut why = short(r, limits(s));
    if r.workers_cpu > s.get(Setting::WorkersCpuShare) {
        why.push(format!("workers: {}% of the CPU, over their {}%", r.workers_cpu, s.get(Setting::WorkersCpuShare)));
    }
    let bound = s.ms(Time::QueueWaitBound);
    if let Some(e) = queue.oldest(now).filter(|e| now - e.queued_at > bound) {
        // A command line can run long (a ratchet's `--considered`): its head names it.
        let what: String = e.ask.what.chars().take(60).collect();
        let waited = (now - e.queued_at) / 1000;
        why.push(format!("queue: `{what}` has waited {waited}s for its turn, over {}s", bound / 1000));
    }
    why
}

/// Whether an urgent issue may start now: only the memory and disk floors
/// hold it, never the load (CPU, load average, the workers' share, the queue's wait): one
/// more session on a busy host runs slower, one on a host out of memory or
/// disk fails.
pub fn admit_urgent(r: &Reading, s: &Settings) -> Result<(), String> {
    first(short(r, Limits { cpu_busy_max: u64::MAX, load_max: u64::MAX, ..limits(s) }))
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
