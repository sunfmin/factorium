//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap, with the time it started; and, as it ends, the size
//! of each new one, everything under it, links not followed. An entry is a
//! run's only if it was made at or after its start (its birth time, failing
//! that its ctime), whatever the start's names say: a listing that missed an
//! entry, cut short by a read error, cannot blame the run for it. An entry of
//! another user is not this host user's runs' to answer for. A directory that
//! cannot be read reads empty.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::SystemTime;

use factorium_domain::tmp::Entry;

/// The run user's entries in a directory as a run starts: their names, and when it was read.
pub struct Listing {
    pub names: BTreeSet<String>,
    pub at: SystemTime,
}

/// Reads the run user's entries in `dir` as a run starts, the time first.
pub fn list(dir: &Path) -> Listing {
    let at = SystemTime::now();
    Listing { names: mine(dir).map(|(name, _, _)| name).collect(), at }
}

/// The run user's entries in `dir` that are new since `start`: made at or after it and not in its
/// names, each with its size; and how many entries there are.
pub fn new_since(dir: &Path, start: &Listing) -> (u64, Vec<Entry>) {
    let (mut all, mut new) = (0, Vec::new());
    for (name, path, made) in mine(dir) {
        all += 1;
        if made >= start.at && !start.names.contains(&name) {
            new.push(Entry { bytes: size(&path), name });
        }
    }
    (all, new)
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
    m.created().unwrap_or_else(|_| changed(m))
}

#[cfg(unix)]
fn changed(m: &std::fs::Metadata) -> SystemTime {
    use std::os::unix::fs::MetadataExt;
    let since = std::time::Duration::new(m.ctime().max(0) as u64, m.ctime_nsec().clamp(0, 999_999_999) as u32);
    SystemTime::UNIX_EPOCH + since
}

#[cfg(not(unix))]
fn changed(m: &std::fs::Metadata) -> SystemTime {
    m.modified().unwrap_or(SystemTime::UNIX_EPOCH)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn owned(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    m.uid() == uid
}

#[cfg(not(unix))]
fn owned(_: &std::fs::Metadata) -> bool {
    true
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
