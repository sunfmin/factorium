//! Whether a lock file is held, by whatever process: an exclusive `flock` on it.

use std::path::Path;

/// Whether another holds the lock on `path`. A shared lock is tried and let
/// go at once, never taken over a holder; a file not there is not held.
pub fn held(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock))
}
