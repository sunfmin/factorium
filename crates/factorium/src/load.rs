//! The host's load, read once: the host's reading, its processes and the
//! heavy queue. What the queue granted a worker is the queue's to bound; the
//! rest of its processes count against its share.

use std::collections::BTreeSet;

use factorium_domain::health;
use factorium_domain::heavy::{Entry, Heavy, Queue, queue_id};
use factorium_domain::start::Reading;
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
/// hold, whether they are quiet, whether its own heavy entry keeps it
/// from being silent, and its background processes.
pub(crate) struct Share {
    pub load: health::Load,
    pub quiet: bool,
    pub heavy: bool,
    pub background: Vec<health::Background>,
}

/// The shells a harness starts of its own, not for a command of its
/// worker's: Claude Code runs git through `sh -c 'exec 3<&0; "$@" & …'`,
/// one of which holds `git fsmonitor--daemon` idle for as long as the
/// session lives.
const HARNESS_SHELLS: [&str; 1] = ["exec 3<&0;"];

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
        self.host
    }

    /// The queue's reading as a waiter asks for its turn: the host's alone.
    /// It leaves no process out, so it lists none: each waiter asked twice a
    /// second, and the listing (`ps -E` of every process) and a `kill` per
    /// entry cost each 0.13 of a core (factorium#194).
    pub(crate) fn queue(host: &dyn Host) -> Reading {
        host.reading()
    }

    /// Takes this reading's CPU time of each process into `stills`.
    pub(crate) fn still(&self, stills: &mut health::Stills, now: i64) {
        stills.read(self.procs.iter().map(|p| (p.pid, p.cpu_cs)), now);
    }

    /// `worker`'s part at `now`, how long each process gained no CPU time
    /// as `stills` says: an entry of its own waiting, or started
    /// within `hold` ms and alive, keeps it from being silent: one waiting
    /// for a resource is waiting, not silent.
    pub(crate) fn worker(&self, worker: Uuid, now: i64, hold: i64, stills: &health::Stills) -> Share {
        let mine = |e: &Entry| e.ask.asker.worker() == Some(worker);
        let (held, tag) = (self.granted(mine), Some(worker.to_string()));
        let procs: Vec<_> = self.procs.iter().filter(|p| p.worker == tag && !held.contains(&p.pid)).collect();
        let cpu = procs.iter().map(|p| p.cpu).sum::<f64>();
        let load = health::Load::of(cpu, procs.iter().map(|p| p.rss_kib).sum(), procs.len() as u64, self.cores);
        let live = |e: &Entry| self.alive.contains(&e.ask.pid) && e.started_at.is_none_or(|t| now - t <= hold);
        let background = background(&self.procs, &worker.to_string(), &held)
            .into_iter()
            .map(|p| health::Background {
                pid: p.pid,
                elapsed_s: p.elapsed_s,
                still_ms: stills.still_ms(p.pid, p.elapsed_s, now),
                command: p.command.clone(),
                stdin: p.stdin.clone(),
            })
            .collect();
        let heavy = self.queue.entries.iter().any(|e| mine(e) && live(e));
        Share { load, quiet: health::quiet(cpu), heavy, background }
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

/// Of the live processes of the worker `tag` names, outside `held`, those
/// beneath a shell its engine started. Its processes are those its
/// environment names and every one beneath them (`ps` shows no environment
/// of a platform binary, `/bin/zsh` or `/usr/bin/python3`). The first
/// process down from its session's top that is no shell is its engine
/// (the shell that launched it is above), and each shell below it, but a
/// harness's own ([`HARNESS_SHELLS`]), runs a command of the worker's.
fn background<'a>(all: &'a [Proc], tag: &str, held: &BTreeSet<u32>) -> Vec<&'a Proc> {
    let mut by_pid: std::collections::BTreeMap<u32, &Proc> =
        all.iter().filter(|p| p.worker.as_deref() == Some(tag)).map(|p| (p.pid, p)).collect();
    while let Some(p) = all.iter().find(|p| by_pid.contains_key(&p.ppid) && !by_pid.contains_key(&p.pid)) {
        by_pid.insert(p.pid, p);
    }
    by_pid.retain(|pid, _| !held.contains(pid));
    let shell = |p: &Proc| {
        let program = p.command.split_whitespace().next().unwrap_or_default();
        let name = program.rsplit('/').next().unwrap_or_default().trim_start_matches('-');
        matches!(name, "sh" | "bash" | "zsh" | "dash")
    };
    let harness_own = |p: &Proc| HARNESS_SHELLS.iter().any(|s| p.command.contains(s));
    by_pid
        .values()
        .copied()
        .filter(|p| !p.zombie)
        .filter(|p| {
            // Its line up to the top, itself first.
            let mut line = vec![*p];
            while let Some(up) =
                by_pid.get(&line[line.len() - 1].ppid).filter(|up| line.iter().all(|q| q.pid != up.pid))
            {
                line.push(up);
            }
            line.reverse();
            let Some(engine) = line.iter().position(|q| !shell(q)) else { return false };
            let below = &line[engine + 1..];
            !below.iter().any(|q| harness_own(q)) && below.iter().any(|q| shell(q))
        })
        .collect()
}
