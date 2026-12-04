//! What a look at a session file found, kept while the file is unchanged.
//!
//! A tick looks at every live session, and each look goes through every
//! file that may be its session: under Claude Code, every transcript of
//! its start directory, which every worker without a role of its own
//! shares, a gigabyte of them (factorium#221). What one look
//! found of a file for a session is kept here, by the file's size, its
//! modification time and its inode; a later look at the file unchanged
//! answers from it and reads nothing. A file that changed is read again,
//! but for one a look found names neither the session's worktree nor its
//! brief: a session file only grows, so once grown on the same inode only
//! what was added is searched. Read whole for every live session at every
//! tick, the few transcripts growing under the tree held a core 2.7 s of
//! every 20.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use crate::turn::Turn;

/// What one session file records for one session: its turn, `None` when it
/// is not the session's or holds no turn, and the tokens it says the session
/// spent, `None` when it counts none for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fact {
    pub(super) turn: Option<Turn>,
    pub(super) spent: Option<(u64, u64)>,
}

/// A file as it was when it was read: its size, modification time, inode.
type Stamp = (u64, SystemTime, u64);

/// What a look found of a file for one session, and whether the file may
/// be that session's: `false`, it names neither its worktree nor its brief.
#[derive(Clone, Copy)]
struct Seen {
    stamp: Stamp,
    fact: Fact,
    may_be: bool,
}

/// What looks found of each file, by the session asked about.
type Kept = HashMap<PathBuf, HashMap<u64, Seen>>;
static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// So many sessions kept of one file before they are forgotten. A file gone
/// stays kept until the daemon restarts, as it does at each cut.
const SESSIONS: usize = 256;

/// What `path` records for the session `asked` names (its harness, worktree
/// and brief): what an earlier look found when the file is unchanged since,
/// or only grew and `added` (whether what was added past a byte may make it
/// the session's; `None`: it cannot say) says it still names another
/// session; else what `whole` makes of all of it now (and whether it may be
/// the session's), kept. `None`: the file is not there or could not be read.
pub(super) fn fact(
    path: &Path,
    asked: (&str, &str, &str),
    added: impl FnOnce(u64) -> Option<bool>,
    whole: impl FnOnce() -> Option<(Fact, bool)>,
) -> Option<Fact> {
    static HASH: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
    let session = HASH.get_or_init(RandomState::new).hash_one(asked);
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.len(), meta.modified().ok()?, meta.ino());
    let before =
        KEPT.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|k| k.get(path)?.get(&session).copied());
    let seen = match before {
        Some(s) if s.stamp == stamp => return Some(s.fact),
        Some(s) if !s.may_be && grew(s.stamp, stamp) && added(s.stamp.0) == Some(false) => Seen { stamp, ..s },
        _ => {
            let (fact, may_be) = whole()?;
            Seen { stamp, fact, may_be }
        }
    };
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let facts = kept.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_default();
    if facts.len() >= SESSIONS && !facts.contains_key(&session) {
        facts.clear();
    }
    facts.insert(session, seen);
    Some(seen.fact)
}

/// Whether the file went from `then` to `now` by growing: the same inode, no shorter.
fn grew(then: Stamp, now: Stamp) -> bool {
    then.2 == now.2 && then.0 <= now.0
}
