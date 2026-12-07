//! The host's load, read once: the host's reading, its processes and the
//! heavy queue. What the queue granted a worker is the queue's to bound; the
//! rest of its processes count against its share.

use std::collections::BTreeSet;

use factorium_domain::admission::Reading;
use factorium_domain::health;
use factorium_domain::heavy::{Entry, Heavy, Queue, queue_id};
use factorium_host::{Host, Proc};
use factum::Uuid;

use crate::{Answer, App};

/// One reading of the host and the heavy queue.
pub(crate) struct Load {
    host: factorium_host::Reading,
    procs: Vec<Proc>,
    /// The queue as read.
    pub queue: Queue,
    /// The pids of the queue's entries alive when it was read.
    alive: BTreeSet<u32>,
    cores: usize,
}

/// A worker's part of a [`Load`]: what its processes outside its heavy slot
/// hold, whether they are quiet, and whether its own heavy entry keeps it
/// from being silent.
pub(crate) struct Share {
    pub load: health::Load,
    pub quiet: bool,
    pub heavy: bool,
}

impl App {
    /// The host and the heavy queue, read now.
    pub(crate) async fn load(&self) -> Answer<Load> {
        Ok(Load::read(&*self.host, self.state::<Heavy>(queue_id()).await?))
    }
}

impl Load {
    /// The host read now, beside `queue` as its caller read it.
    pub(crate) fn read(host: &dyn Host, queue: Queue) -> Load {
        let alive = queue.entries.iter().map(|e| e.ask.pid).filter(|&pid| host.alive(pid)).collect();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Load { host: host.reading(), procs: host.processes(), queue, alive, cores }
    }

    /// Whether `pid`, one of the queue's entries' waiters, was alive as read.
    pub(crate) fn alive(&self, pid: u32) -> bool {
        self.alive.contains(&pid)
    }

    /// How many of `parent`'s children had ended, not yet reaped, as read.
    pub(crate) fn zombies_of(&self, parent: u32) -> usize {
        self.procs.iter().filter(|p| p.ppid == parent && p.zombie).count()
    }

    /// The host's reading, as admission, idle work and doctor read it.
    pub(crate) fn reading(&self) -> Reading {
        rules(&self.host)
    }

    /// The queue's reading as a waiter asks for its turn: the host's alone.
    /// It leaves no process out, so it lists none: each waiter asked twice a
    /// second, and the listing (`ps -E` of every process) and a `kill` per
    /// entry cost each 0.13 of a core (factorium#194).
    pub(crate) fn queue(host: &dyn Host) -> Reading {
        rules(&host.reading())
    }

    /// `worker`'s part at `now`: an entry of its own waiting, or started
    /// within `hold` ms and alive, keeps it from being silent: one waiting
    /// for a resource is waiting, not silent.
    pub(crate) fn worker(&self, worker: Uuid, now: i64, hold: i64) -> Share {
        let mine = |e: &Entry| e.ask.asker.worker() == Some(worker);
        let (held, tag) = (self.granted(mine), Some(worker.to_string()));
        let procs: Vec<_> = self.procs.iter().filter(|p| p.worker == tag && !held.contains(&p.pid)).collect();
        let cpu = procs.iter().map(|p| p.cpu).sum::<f64>();
        let load = health::Load::of(cpu, procs.iter().map(|p| p.rss_kib).sum(), procs.len() as u64, self.cores);
        let live = |e: &Entry| self.alive.contains(&e.ask.pid) && e.started_at.is_none_or(|t| now - t <= hold);
        Share { load, quiet: health::quiet(cpu), heavy: self.queue.entries.iter().any(|e| mine(e) && live(e)) }
    }

    /// The pid of each started entry `of` picks, and every process under it.
    fn granted(&self, of: impl Fn(&Entry) -> bool) -> BTreeSet<u32> {
        let mut roots: Vec<u32> =
            self.queue.entries.iter().filter(|e| e.started_at.is_some() && of(e)).map(|e| e.ask.pid).collect();
        let mut all = BTreeSet::new();
        while let Some(pid) = roots.pop() {
            if all.insert(pid) {
                roots.extend(self.procs.iter().filter(|p| p.ppid == pid).map(|p| p.pid));
            }
        }
        all
    }
}

/// `r` as the rules see it.
fn rules(r: &factorium_host::Reading) -> Reading {
    let factorium_host::Reading { cpu_busy, cpu_over_ms, cores, load, memory_free, memory_used_mib, disk_free, .. } =
        *r;
    Reading { cpu_busy, cpu_over_ms, cores, load, memory_free, memory_used_mib, disk_free }
}
