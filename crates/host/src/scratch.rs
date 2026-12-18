//! A run's own `TMPDIR` (docs/adr/0078-each-run-has-a-tmpdir-of-its-own.md): a new directory, named `<pid>-<n>` for the process that
//! makes it, which holds an exclusive `flock` on it until it removed it. The lock, not the pid,
//! says whether its maker still runs: a pid comes back as another process's.

use std::fs::{DirBuilder, File};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The variable a program reads its temporary directory from.
pub const TMPDIR: &str = "TMPDIR";

/// How long each try to remove a directory waits before it: a process of its run that is
/// ending may still write there.
const TRIES: [Duration; 4] =
    [Duration::ZERO, Duration::from_millis(50), Duration::from_millis(200), Duration::from_secs(1)];

/// One run's `TMPDIR`, removed as this drops; what cannot be removed then, [`left`] finds.
pub struct Scratch {
    dir: PathBuf,
    _held: File,
}

impl Scratch {
    /// A new, empty one in `parent`.
    pub fn new(parent: &Path) -> Result<Scratch> {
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

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = remove(&self.dir);
    }
}

/// The lock on `dir`, if no other holds it and it is still there.
fn lock(dir: &Path) -> Option<File> {
    let held = File::open(dir).ok()?;
    (held.try_lock().is_ok() && dir.exists()).then_some(held)
}

/// The lock on `dir`, if it is a run's directory whose maker is gone: whoever moves or removes it
/// holds that meanwhile.
pub fn left(dir: &Path) -> Option<File> {
    let number = |s: &str| s.parse::<u64>().is_ok();
    let (pid, n) = dir.file_name()?.to_str()?.split_once('-')?;
    (number(pid) && number(n)).then(|| lock(dir))?
}

/// Removes `dir` and all under it, a directory its maker left not writable too (Go's module
/// cache is all such).
pub fn remove(dir: &Path) -> Result<()> {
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

/// Gives their owner back every right on `dir` and the directories under it, links not followed.
fn writable(dir: &Path) {
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let under = std::fs::read_dir(dir).into_iter().flatten().flatten();
    under.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).for_each(|e| writable(&e.path()));
}
