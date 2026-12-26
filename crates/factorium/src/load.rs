//! Each tick reads the host and queue and takes the latest process
//! listing completed beside the ticks. What the queue granted a worker is the queue's to bound; the
//! rest of its processes count against its share.

use std::collections::BTreeSet;

use factorium_domain::health;
use factorium_domain::heavy::{Entry, Heavy, Queue, queue_id};
use factorium_domain::start::Reading;
use factorium_host::{Host, Proc};
use factum::Uuid;

use crate::beside::{Task, Work};
use crate::{Answer, App};

/// One reading of the host and the heavy queue.
pub(crate) struct Load {
    host: factorium_host::Reading,
    /// The queue as read.
    pub queue: Queue,
    /// The pids of the queue's entries alive when it was read.
    alive: BTreeSet<u32>,
    cores: usize,
}

/// A listing in flight, at most one even when `ps` takes several ticks.
pub(crate) struct Scan(pub Task<Processes>);

/// Keep the time and heavy roots with the listing. A heavy run may have
/// left the queue by the time a tick collects its processes.
pub(crate) struct Processes {
    at: i64,
    roots: Vec<(Uuid, u32)>,
    procs: Vec<Proc>,
}

/// A worker's part of a [`Load`]: what its processes outside its heavy slot
/// hold, whether they are quiet, whether its own heavy entry keeps it
/// from being silent, and its background processes.
#[derive(Default)]
pub(crate) struct Share<'a> {
    pub procs: &'a [Proc],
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
        let queue = self.state::<Heavy>(queue_id()).await?;
        let alive = queue.entries.iter().map(|e| e.ask.pid).filter(|&pid| self.host.alive(pid)).collect();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Ok(Load { host: self.host.reading(), queue, alive, cores })
    }

    /// Take a completed scan once and start the next. No result yet is
    /// different from seeing no processes: it says nothing about a worker.
    pub(crate) async fn scan(&self, queue: &Queue) -> Option<Processes> {
        let ended = self.beside_collect::<Scan>(|_| true).pop();
        if self.beside_any::<Scan>(|_| true) {
            return None;
        }
        let roots = queue.running().filter_map(|e| Some((e.ask.asker.worker()?, e.ask.pid))).collect();
        if let Some(procs) = self.host.processes_now() {
            return Some(Processes { at: self.awake(), roots, procs });
        }
        let host = self.host.clone();
        self.beside_add(Work::Processes(Scan(Task::blocking(move || {
            let procs = host.processes();
            Processes { at: host.clock().awake(), roots, procs }
        }))));
        ended?.0.result().await.ok()
    }
}

/// How many of `parent`'s children had ended, not yet reaped, as read.
pub(crate) fn zombies_of(procs: &[Proc], parent: u32) -> usize {
    procs.iter().filter(|p| p.ppid == parent && p.zombie).count()
}

impl Load {
    /// Whether `pid`, one of the queue's entries' waiters, was alive as read.
    pub(crate) fn alive(&self, pid: u32) -> bool {
        self.alive.contains(&pid)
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
}

impl Processes {
    /// Record this scan once. A later tick with no new sample keeps the
    /// zombie count and advances no process's clock.
    pub(crate) fn still(&self, app: &App) -> health::Stills {
        let mut memory = app.memory.lock().unwrap();
        memory.zombies = zombies_of(&self.procs, std::process::id());
        memory.stills.read(self.procs.iter().map(|p| (p.pid, p.ppid, p.cpu_cs)), self.at);
        memory.stills.clone()
    }

    /// `worker`'s part at `now`, how long each process's tree gained no CPU time
    /// as `stills` says: an entry of its own waiting, or started
    /// within `hold` ms and alive, keeps it from being silent: one waiting
    /// for a resource is waiting, not silent.
    pub(crate) fn worker(
        &self,
        worker: Uuid,
        host: &Load,
        now: i64,
        awake: i64,
        hold: i64,
        stills: &health::Stills,
    ) -> Share<'_> {
        let mine = |e: &Entry| e.ask.asker.worker() == Some(worker);
        let (held, tag) = (self.granted(worker), Some(worker.to_string()));
        let procs: Vec<_> = self.procs.iter().filter(|p| p.worker == tag && !held.contains(&p.pid)).collect();
        let cpu = procs.iter().map(|p| p.cpu).sum::<f64>();
        let load = health::Load::of(cpu, procs.iter().map(|p| p.rss_kib).sum(), procs.len() as u64, host.cores);
        let live = |e: &Entry| {
            host.alive(e.ask.pid)
                && e.started_at
                    .is_none_or(|t| factorium_domain::when::awake_since(t, e.started_awake, now, awake) <= hold)
        };
        let background = background(&self.procs, &tag, &held)
            .into_iter()
            .map(|p| health::Background {
                pid: p.pid,
                ppid: p.ppid,
                elapsed_s: p.elapsed_s,
                still_ms: stills.still_ms(p.pid, p.elapsed_s, self.at),
                command: p.command.clone(),
                stdin: p.stdin.clone(),
                stdin_open: p.stdin_open,
            })
            .collect();
        let heavy = host.queue.entries.iter().any(|e| mine(e) && live(e));
        Share { procs: &self.procs, load, quiet: health::quiet(cpu), heavy, background }
    }

    /// The pid of each started entry of `worker`, and every process under it.
    fn granted(&self, worker: Uuid) -> BTreeSet<u32> {
        let roots: Vec<u32> = self.roots.iter().filter(|(w, _)| *w == worker).map(|(_, pid)| *pid).collect();
        // A root may itself have left the listing while its children remain.
        factorium_host::procs::beneath(&self.procs, |p| roots.contains(&p.pid) || roots.contains(&p.ppid))
    }
}

/// Of the live processes of the worker `tag` names, outside `held`, those
/// beneath a shell its engine started. Its processes are those its
/// environment names and every one beneath them (`ps` shows no environment
/// of a platform binary, `/bin/zsh` or `/usr/bin/python3`). The first
/// process down from its session's top that is no shell is its engine
/// (the shell that launched it is above), and each shell below it, but a
/// harness's own ([`HARNESS_SHELLS`]), runs a command of the worker's.
fn background<'a>(all: &'a [Proc], tag: &Option<String>, held: &BTreeSet<u32>) -> Vec<&'a Proc> {
    let mine = factorium_host::procs::beneath(all, |p| p.worker == *tag);
    let by_pid: std::collections::BTreeMap<u32, &Proc> =
        all.iter().filter(|p| mine.contains(&p.pid) && !held.contains(&p.pid)).map(|p| (p.pid, p)).collect();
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
            let down = &line[engine..];
            !down.iter().any(|q| harness_own(q)) && down.iter().any(|q| shell(q))
        })
        .collect()
}
