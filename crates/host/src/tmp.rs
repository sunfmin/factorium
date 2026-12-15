//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap; and, as it ends, the size of each new one, everything
//! under it, links not followed, but those a process holds. An entry of another user is not this host
//! user's runs' to answer for. A directory that cannot be read reads empty.

use std::collections::BTreeSet;
use std::path::Path;

use factorium_domain::tmp::{self, Entry};

/// The names of the run user's entries in `dir`.
pub fn names(dir: &Path) -> BTreeSet<String> {
    mine(dir).map(|(name, _)| name).collect()
}

/// How many entries the run user has in `dir`, and those not in `before` that no process holds
/// ([`tmp::held`]), each with its size. `open`, the paths processes hold, is read once, before any
/// is sized, and only when one is new: one in use is another run's in progress. Where it cannot
/// tell (`None`), none is answered: what a run leaves, its next run leaves again.
pub fn new_since(
    dir: &Path,
    before: &BTreeSet<String>,
    open: impl FnOnce() -> Option<Vec<String>>,
) -> (u64, Vec<Entry>) {
    let (mut all, mut new) = (0, Vec::new());
    for (name, path) in mine(dir) {
        all += 1;
        if !before.contains(&name) {
            new.push((name, path));
        }
    }
    if new.is_empty() {
        return (all, Vec::new());
    }
    let Some(open) = open() else { return (all, Vec::new()) };
    let dirs = spelled(dir);
    let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
    let held = tmp::held(&dirs, open.iter().map(String::as_str));
    new.retain(|(name, _)| !held.contains(name));
    (all, new.into_iter().map(|(name, path)| Entry { bytes: size(&path), name }).collect())
}

/// `dir` as given, as resolved, and `/tmp` where that resolves to it: `lsof` on macOS lists both
/// `/tmp/…` and `/private/tmp/…`.
fn spelled(dir: &Path) -> Vec<String> {
    let real = dir.canonicalize().ok();
    let tmp = Path::new("/tmp");
    let alias = (real.is_some() && tmp.canonicalize().ok() == real).then_some(tmp);
    [Some(dir), real.as_deref(), alias].into_iter().flatten().map(|d| d.to_string_lossy().into_owned()).collect()
}

/// The run user's entries of `dir`: each name and path.
fn mine(dir: &Path) -> impl Iterator<Item = (String, std::path::PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.metadata().is_ok_and(|m| owned(&m)))
        .map(|e| (e.file_name().to_string_lossy().into(), e.path()))
}

#[cfg(unix)]
fn owned(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.uid() == crate::procs::uid()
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
