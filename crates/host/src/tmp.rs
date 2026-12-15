//! The run user's entries in the host's shared temporary directory, read
//! for what a run leaves there ([`factorium_domain::tmp`]): their names as
//! a run starts, cheap; and, as it ends, the size of each new one, everything
//! under it, links not followed, and which of them a process of the run user
//! holds, as `lsof` lists them. An entry of another user is not this host
//! user's runs' to answer for. A directory that cannot be read reads empty.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use factorium_domain::tmp::{self, Entry};

use crate::shell::{Programs, System};

/// How long `lsof` may list what the run user's processes hold: about 0.2 s on a quiet host.
const HELD_WITHIN: Duration = Duration::from_secs(20);

/// The names of the run user's entries in `dir`.
pub fn names(dir: &Path) -> BTreeSet<String> {
    mine(dir).map(|(name, _)| name).collect()
}

/// How many entries the run user has in `dir`, and those not in `before` that no process holds
/// ([`held`]), each with its size. Who holds what is read once, before any is sized, and only
/// when one is new: one in use is another run's in progress, and sizing it would be for nothing.
pub fn new_since(dir: &Path, before: &BTreeSet<String>) -> (u64, Vec<Entry>) {
    let (mut all, mut new) = (0, Vec::new());
    for (name, path) in mine(dir) {
        all += 1;
        if !before.contains(&name) {
            new.push((name, path));
        }
    }
    let held = if new.is_empty() { BTreeSet::new() } else { held(dir) };
    new.retain(|(name, _)| !held.contains(name));
    (all, new.into_iter().map(|(name, path)| Entry { bytes: size(&path), name }).collect())
}

/// The names of `dir`'s entries a process of the run user holds, a file open under one or its
/// working directory in it, as `lsof` lists them ([`tmp::held`]), `dir` spelled as given, as
/// resolved, and `/tmp` where that resolves to it (macOS lists `/tmp/…` and `/private/tmp/…`).
/// A listing that cannot run, or runs past [`HELD_WITHIN`], holds none.
fn held(dir: &Path) -> BTreeSet<String> {
    let uid = uid().to_string();
    let args = ["-n", "-P", "-w", "-u", &uid, "-Fn"];
    // lsof answers 1 when some file could not be read, its list of the rest printed all the same.
    let Some(said) = System.run_within("lsof", &args, HELD_WITHIN) else { return BTreeSet::new() };
    let real = dir.canonicalize().ok();
    let tmp = Path::new("/tmp");
    let alias = (tmp != dir && tmp.canonicalize().ok() == real && real.is_some()).then_some(tmp);
    let dirs = [Some(dir), real.as_deref(), alias].into_iter().flatten().map(|d| d.to_string_lossy());
    let dirs: Vec<String> = dirs.map(String::from).collect();
    let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
    tmp::held(&dirs, said.out.lines().filter_map(|l| l.strip_prefix('n')))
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
    m.uid() == uid()
}

#[cfg(not(unix))]
fn owned(_: &std::fs::Metadata) -> bool {
    true
}

/// The run user's id.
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
