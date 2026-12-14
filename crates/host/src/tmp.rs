//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap; and, as it ends, the size of each new one, everything
//! under it, links not followed. An entry of another user is not this host
//! user's runs' to answer for. A directory that cannot be read reads empty.

use std::collections::BTreeSet;
use std::path::Path;

use factorium_domain::tmp::Entry;

/// The names of the run user's entries in `dir`.
pub fn names(dir: &Path) -> BTreeSet<String> {
    mine(dir).map(|(name, _)| name).collect()
}

/// The run user's entries in `dir` not in `before`, each with its size.
pub fn new_since(dir: &Path, before: &BTreeSet<String>) -> (u64, Vec<Entry>) {
    let (mut all, mut new) = (0, Vec::new());
    for (name, path) in mine(dir) {
        all += 1;
        if !before.contains(&name) {
            new.push(Entry { bytes: size(&path), name });
        }
    }
    (all, new)
}

/// The run user's entries of `dir`: each name and path.
fn mine(dir: &Path) -> impl Iterator<Item = (String, std::path::PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.metadata().is_ok_and(|m| owned(&m)))
        .map(|e| (e.file_name().to_string_lossy().into(), e.path()))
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
