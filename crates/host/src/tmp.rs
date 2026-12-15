//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap; and, as it ends, the size of each new one, everything
//! under it, links not followed. An entry of another user is not this host
//! user's runs' to answer for, nor is one another run still uses. A
//! directory that cannot be read reads empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use factorium_domain::tmp::Entry;

use crate::procs;
use crate::shell::{Programs, System};

/// How long `lsof` may take to list the run user's open files: 1 s on a host of 1,600
/// processes, 60 s on a loaded one (2026-12-15).
const LSOF_LIMIT: Duration = Duration::from_secs(120);

/// The directory and the host's processes as a run starts.
pub struct Before {
    names: BTreeSet<String>,
    running: HashSet<u32>,
}

impl Before {
    pub fn read(dir: &Path) -> Before {
        Before { names: mine(dir).map(|(name, _)| name).collect(), running: procs::parents().into_keys().collect() }
    }

    /// How many entries the run user had.
    pub fn count(&self) -> u64 {
        self.names.len() as u64
    }

    /// As the run ends: how many entries the run user has in `dir`, and the new ones the run
    /// answers for, each with its size: not one a live process of another run holds. Where the
    /// holders cannot be read in time, it answers for none: a leak shows again at a later run.
    pub fn new_since(&self, dir: &Path) -> (u64, Vec<Entry>) {
        let all: Vec<_> = mine(dir).collect();
        let count = all.len() as u64;
        let mut new: Vec<_> = all.into_iter().filter(|(name, _)| !self.names.contains(name)).collect();
        if !new.is_empty() {
            let Some(held) = self.held_by_others(dir) else { return (count, Vec::new()) };
            // One removed while the holders were read was not left.
            new.retain(|(name, path)| !held.contains(name) && path.symlink_metadata().is_ok());
        }
        (count, new.into_iter().map(|(name, path)| Entry { bytes: size(&path), name }).collect())
    }

    /// The entries of `dir` a process of another run has open, or a file under them, or works in;
    /// `None` when `lsof` had not listed them by [`LSOF_LIMIT`].
    fn held_by_others(&self, dir: &Path) -> Option<HashSet<String>> {
        let mut held = HashSet::new();
        // `lsof` names a file by its real path.
        let Ok(dir) = dir.canonicalize() else { return Some(held) };
        let user = uid().to_string();
        let said = System.run_within("lsof", &["-nPw", "-u", &user, "-F", "pn"], LSOF_LIMIT)?;
        let (parents, mut others) = (procs::parents(), false);
        for line in said.out.lines() {
            if let Some(pid) = line.strip_prefix('p') {
                others = pid.parse().is_ok_and(|pid| self.of_another_run(pid, &parents));
            } else if others
                && let Some(under) = line.strip_prefix('n').and_then(|path| Path::new(path).strip_prefix(&dir).ok())
                && let Some(name) = under.components().next()
            {
                held.insert(name.as_os_str().to_string_lossy().into());
            }
        }
        Some(held)
    }

    /// Whether `pid` or a process it descends from ran before this run started, or its session's
    /// leader still lives. Neither is so of a job this run left behind: its parent ended, it is
    /// pid 1's child, and the run led its session. A daemon that leads its own (`pg_ctl start`)
    /// tells no one's run, so it reads as another's.
    fn of_another_run(&self, pid: u32, parents: &HashMap<u32, u32>) -> bool {
        let descends = std::iter::successors(Some(pid), |p| parents.get(p).copied())
            .take_while(|p| *p > 1)
            .any(|p| self.running.contains(&p));
        descends || procs::session_lives(pid)
    }
}

/// The run user's entries of `dir`: each name and path.
fn mine(dir: &Path) -> impl Iterator<Item = (String, std::path::PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.metadata().is_ok_and(|m| owned(&m)))
        .map(|e| (e.file_name().to_string_lossy().into(), e.path()))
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
