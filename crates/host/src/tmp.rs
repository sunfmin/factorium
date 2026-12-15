//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap, with the time it started; and, as it ends, the size
//! of each new one, everything under it, links not followed. An entry made
//! before the start is not new, whatever the names say: a listing that missed
//! it, cut short by a read error, cannot blame the run for it. An entry of
//! another user is not this host user's runs' to answer for, nor is one
//! another run still uses. A directory that cannot be read reads empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

use factorium_domain::tmp::Entry;

use crate::shell::Programs;
use crate::{Host, procs};

/// How long `lsof` may take to list the run user's open files: 1 s on a host of 1,600
/// processes, 60 s on a loaded one (2026-12-15).
const LSOF_LIMIT: Duration = Duration::from_secs(120);

/// Each process and the entry it holds; or why that cannot be told, which is not "nobody".
pub type Holders = Result<Vec<(u32, String)>, String>;

/// The directory as a run ends.
pub struct Since {
    /// How many entries the run user has there.
    pub count: u64,
    /// The new ones, each with its size, but those a live process of another run holds.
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
        let mut unjudged = None;
        if !new.is_empty() {
            match host.holders(dir) {
                Ok(holders) => {
                    let held = self.held_by_others(holders);
                    new.retain(|(name, ..)| !held.contains(name));
                }
                Err(why) => unjudged = Some(why),
            }
            // One removed while the holders were read was not left.
            new.retain(|(_, path, _)| path.symlink_metadata().is_ok());
        }
        let new = new.into_iter().map(|(name, path, _)| Entry { bytes: size(&path), name }).collect();
        Since { count, new, unjudged }
    }

    /// The entries of `holders` a process of another run holds.
    fn held_by_others(&self, holders: Vec<(u32, String)>) -> HashSet<String> {
        let parents = procs::parents();
        holders.into_iter().filter(|(pid, _)| self.of_another_run(*pid, &parents)).map(|(_, name)| name).collect()
    }

    /// Whether `pid` or a process it descends from ran before this run started. A process this run
    /// left behind does not: its parent ended, it is pid 1's child.
    fn of_another_run(&self, pid: u32, parents: &HashMap<u32, u32>) -> bool {
        std::iter::successors(Some(pid), |p| parents.get(p).copied())
            .take_while(|p| *p > 1)
            .any(|p| self.running.contains(&p))
    }
}

/// The entries of `dir` each process of the run user has open, or a file under them, or works in,
/// as `lsof` lists them; why it cannot be told where it does not answer by [`LSOF_LIMIT`], or
/// lists nothing, this process's own files among it.
pub fn holders(programs: &dyn Programs, dir: &Path) -> Holders {
    // `lsof` names a file by its real path.
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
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
            && let Some(under) = line.strip_prefix('n').and_then(|path| Path::new(path).strip_prefix(&dir).ok())
            && let Some(name) = under.components().next()
        {
            held.push((pid, name.as_os_str().to_string_lossy().into()));
        }
    }
    Ok(held)
}

/// The run user's entries of `dir`: each name, path and when it was made.
fn mine(dir: &Path) -> impl Iterator<Item = (String, std::path::PathBuf, SystemTime)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter_map(|e| {
        let m = e.metadata().ok().filter(owned)?;
        Some((e.file_name().to_string_lossy().into(), e.path(), made(&m)))
    })
}

/// When the entry of `m` was made: its birth time, or where the file system keeps none, its ctime.
fn made(m: &std::fs::Metadata) -> SystemTime {
    use std::os::unix::fs::MetadataExt;
    let ctime = || Duration::new(m.ctime().max(0) as u64, m.ctime_nsec().clamp(0, 999_999_999) as u32);
    m.created().unwrap_or_else(|_| SystemTime::UNIX_EPOCH + ctime())
}

fn owned(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.uid() == uid()
}

#[allow(unsafe_code)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// The bytes of `path` and everything under it, links not followed.
fn size(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    let under = std::fs::read_dir(path).into_iter().flatten().flatten();
    m.len() + under.map(|e| size(&e.path())).sum::<u64>()
}
