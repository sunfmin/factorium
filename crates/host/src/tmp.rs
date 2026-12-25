//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap, with the time it started; and, as it ends, the size
//! of each new one, everything under it, links not followed. An entry made
//! before the start is not new, whatever the names say: a listing that missed
//! it, cut short by a read error, cannot blame the run for it. An entry of
//! another user is not this host user's runs' to answer for, nor is one
//! another run still uses. A directory that cannot be read reads empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{DirBuilder, File};
use std::io::{Error, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use factorium_domain::tmp::{Entry, maker};

use crate::shell::Programs;
use crate::{Host, Lock, procs};

/// How long `lsof` may take to list the run user's open files: 1 s on a host of 1,600
/// processes, 60 s on a loaded one (2026-12-15).
const LSOF_LIMIT: Duration = Duration::from_secs(120);

/// Each process and the entry it holds; or why that cannot be told, which is not "nobody".
pub type Holders = Result<Vec<(u32, String)>, String>;

/// The directory as a run ends.
pub struct Since {
    /// How many entries the run user has there.
    pub count: u64,
    /// The new ones, each with its size, but those whose [`maker`] ran as they were listed and those
    /// a live process of another run holds.
    pub new: Vec<Entry>,
    /// Why `new` may hold another run's: the holders could not be read.
    pub unjudged: Option<String>,
}

/// The directory and the host's processes as a run starts.
pub struct Before {
    at: SystemTime,
    names: BTreeSet<String>,
    running: HashSet<u32>,
}

impl Before {
    pub fn read(dir: &Path) -> Before {
        let at = SystemTime::now();
        let names = mine(dir).map(|(name, ..)| name).collect();
        Before { at, names, running: procs::parents().into_keys().collect() }
    }

    /// How many entries the run user had.
    pub fn count(&self) -> u64 {
        self.names.len() as u64
    }

    /// As the run ends: the run user's entries in `host`'s directory since the run started, made at
    /// or after its start and not in its names.
    pub fn since(&self, host: &dyn Host, dir: &Path) -> Since {
        let all: Vec<_> = mine(dir).collect();
        let count = all.len() as u64;
        let mut new: Vec<_> =
            all.into_iter().filter(|(name, _, made)| *made >= self.at && !self.names.contains(name)).collect();
        // Asked now, before `lsof`: a maker may end, its entry still there, while the holders are read.
        new.retain(|(name, ..)| !maker(name).is_some_and(|pid| host.alive(pid)));
        let mut unjudged = None;
        if !new.is_empty() {
            match host.holders(dir) {
                Ok(mut holders) => {
                    let parents = procs::parents();
                    holders.retain(|(pid, _)| self.of_another_run(*pid, &parents));
                    new.retain(|(name, ..)| !holders.iter().any(|(_, held)| held == name));
                }
                Err(why) => unjudged = Some(why),
            }
            // One removed while the holders were read was not left.
            new.retain(|(_, path, _)| path.symlink_metadata().is_ok());
        }
        let new = new.into_iter().map(|(name, path, _)| Entry { bytes: size(&path), name }).collect();
        Since { count, new, unjudged }
    }

    /// Whether `pid` or a process it descends from ran before this run started. A process this run
    /// left behind does not: its parent ended, it is pid 1's child.
    fn of_another_run(&self, pid: u32, parents: &HashMap<u32, u32>) -> bool {
        std::iter::successors(Some(pid), |p| parents.get(p).copied())
            .take_while(|p| *p > 1)
            .any(|p| self.running.contains(&p))
    }
}

/// The entries of `dir` each process of the run user has open, or a file or unix socket under them,
/// or works in, as `lsof` lists them; why it cannot be told where it does not answer by
/// [`LSOF_LIMIT`], or lists nothing, this process's own files among it.
pub fn holders(programs: &dyn Programs, dir: &Path) -> Holders {
    // `lsof` names a file by its real path, but a unix socket as it was bound (under `/tmp` on
    // macOS, where `/tmp` links to `/private/tmp`).
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let alias = (cfg!(target_os = "macos") && dir == Path::new("/private/tmp")).then_some(Path::new("/tmp"));
    let user = uid().to_string();
    let Some(said) = programs.run_within("lsof", &["-nPw", "-u", &user, "-F", "pn"], LSOF_LIMIT) else {
        return Err(format!("lsof did not answer within {} s", LSOF_LIMIT.as_secs()));
    };
    if said.out.is_empty() {
        return Err(format!("lsof listed nothing: {}", said.err.trim()));
    }
    let (mut held, mut pid) = (Vec::new(), None);
    for line in said.out.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
        } else if let Some(pid) = pid
            && let Some(path) = line.strip_prefix('n').map(Path::new)
            && let Some(under) = path.strip_prefix(&dir).ok().or_else(|| alias.and_then(|a| path.strip_prefix(a).ok()))
            && let Some(name) = under.components().next()
        {
            held.push((pid, name.as_os_str().to_string_lossy().into()));
        }
    }
    Ok(held)
}

fn entries(dir: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    std::fs::read_dir(dir).into_iter().flatten().flatten()
}

/// The run user's entries of `dir`: each name, path and when it was made.
fn mine(dir: &Path) -> impl Iterator<Item = (String, PathBuf, SystemTime)> {
    entries(dir).filter_map(|e| {
        let m = e.metadata().ok().filter(|m| m.uid() == uid())?;
        Some((e.file_name().to_string_lossy().into(), e.path(), made(&m)))
    })
}

/// When the entry of `m` was made: its birth time, or where the file system keeps none, its ctime.
fn made(m: &std::fs::Metadata) -> SystemTime {
    let ctime = || Duration::new(m.ctime().max(0) as u64, m.ctime_nsec().clamp(0, 999_999_999) as u32);
    m.created().unwrap_or_else(|_| SystemTime::UNIX_EPOCH + ctime())
}

#[allow(unsafe_code)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// The bytes of `path` and everything under it, links not followed.
fn size(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    m.len() + if m.is_dir() { entries(path).map(|e| size(&e.path())).sum() } else { 0 }
}

/// The variable a program reads its temporary directory from.
pub const TMPDIR: &str = "TMPDIR";

/// How long each try to remove a directory waits before it: a process of its run that is
/// ending may still write there.
const TRIES: [Duration; 4] =
    [Duration::ZERO, Duration::from_millis(50), Duration::from_millis(200), Duration::from_secs(1)];

/// A run's own `TMPDIR` (ADR 0078). An exclusive lock identifies a live run
/// even after PID reuse. [`Scratch::left`] finds what drop could not remove.
pub struct Scratch {
    dir: PathBuf,
    _held: Lock,
}

impl Scratch {
    /// A new, empty one in `parent`.
    pub fn new(parent: &Path) -> std::io::Result<Scratch> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        std::fs::create_dir_all(parent)?;
        loop {
            let dir = parent.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                made => made?,
            }
            // A sweep that met it before it was locked took it: the next name is tried.
            if let Some(_held) = lock(&dir) {
                return Ok(Scratch { dir, _held });
            }
        }
    }

    /// The one at `dir` of a run that outlived its maker, this one's now; none if another holds it.
    pub fn taken(dir: PathBuf) -> Option<Scratch> {
        lock(&dir).map(|_held| Scratch { dir, _held })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// The lock on `dir`, if it is a run's directory whose maker is gone: whoever moves or removes it
    /// holds that meanwhile.
    pub fn left(dir: &Path) -> Option<Lock> {
        let number = |s: &str| s.parse::<u64>().is_ok();
        let (pid, n) = dir.file_name()?.to_str()?.split_once('-')?;
        (number(pid) && number(n)).then(|| lock(dir))?
    }

    /// Removes `dir` and all under it, a directory its maker left not writable too (Go's module
    /// cache is all such).
    pub fn remove(dir: &Path) -> std::io::Result<()> {
        let mut last = Error::from(ErrorKind::NotFound);
        for wait in TRIES {
            std::thread::sleep(wait);
            match std::fs::remove_dir_all(dir) {
                Err(e) if e.kind() != ErrorKind::NotFound => last = e,
                _ => return Ok(()),
            }
            if last.kind() == ErrorKind::PermissionDenied {
                writable(dir);
            }
        }
        Err(last)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = Self::remove(&self.dir);
    }
}

/// The lock on `dir`, if no other holds it and it is still there.
fn lock(dir: &Path) -> Option<Lock> {
    let held = File::open(dir).ok()?;
    held.try_lock().ok()?;
    let held = Lock(held);
    dir.exists().then_some(held)
}

/// Gives their owner back every right on `dir` and the directories under it, links not followed.
fn writable(dir: &Path) {
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    entries(dir).filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).for_each(|e| writable(&e.path()));
}
