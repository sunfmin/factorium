//! The work dirs of the line and idle work (docs/adr/0017-the-line-s-jobs-run-in-work-dirs.md). Each job
//! (a landing's merge and fast gate, a promotion's slow gate, a cut's steps,
//! a run of idle work) runs in a backend worktree of its checkout of its own:
//! named for the job, commented with what runs there, detached at the rev
//! the job reads, and removed when the job ends, green or red. A worktree of
//! the checkout sees its tags and `origin/*` refs as the checkout has them.
//!
//! The build cache is the one thing kept across jobs, outside the worktree:
//! one per checkout and kind under the data directory, its `target` and the
//! dirs `factorium.toml` declares `cache` moved into the work dir at the
//! job's start and out at its end, so a job builds where a worker's own run
//! does and no repo's scripts change. The build reads its
//! cache as one reused clone's would: the work dir is made at one path per
//! checkout and kind (the backend's path follows the name it is made with; it is
//! then shown as its job's), as rustc's incremental cache holds absolute
//! paths; and each file whose content is as the last job of its kind left
//! it gets back the mtime it had then, as a build tool reads a file as
//! changed by its mtime and a new worktree's are all new.
//!
//! A job's end only sets its work dir aside, renamed into the trash
//! ([`Dirs::set_aside`]); its removal through the backend and the delete of its
//! files run beside the ticks ([`Removing`]), as they take as long as its
//! files are many. Idle work's is set aside there too ([`App::work_dir_ended`]).
//! A backend that removes by path could delete the next job's
//! worktree there. From before the rename until that backend call ends,
//! [`Dirs::make`] waits or leaves the job for the next tick. What a failed
//! removal left the sweep removes.
//!
//! A work dir whose job no longer runs (its process gone, or the daemon's
//! own that no tick asks for) is removed by the daemon's next tick; one that
//! holds commits found nowhere else is kept, and doctor names it.
//!
//! A path of a work dir removed may come back, no worktree: a process its job
//! left running wrote there. Each takes one of the names the backend tries, so the
//! sweep removes it too, when git ignores all it holds; doctor names any other.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use factorium_domain::checkout::Checkout;
use factorium_domain::declared;
use factorium_domain::watch::Found;
use factorium_host::{Changes, Git, Listed, Lock};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::kept::{WorkerBranch, real};
use crate::{Answer, App, LineDir, Refusal, fail};

/// How the comment of every work dir factorium makes ends, before the pid
/// of the process that made it: how factorium knows its own.
const MARK: &str = "factorium removes it when this ends (pid ";

/// How the comment of a left-over work dir that holds commits found nowhere
/// else ends, once the sweep kept it: no sweep removes it, and doctor names it.
const KEPT: &str = "Its job is gone; factorium kept it, as it holds commits found nowhere else.";

/// A work dir's removal beside the ticks ([`Ending::finish`]), or the delete of what a failed
/// one left in the trash: the path it was at, which the sweep leaves while the backend lists it there;
/// where its files are, `None` while it is set aside there too; and its task, which answers why it failed, if it did.
pub(crate) struct Removing {
    pub(crate) dir: Option<PathBuf>,
    trash: Option<PathBuf>,
    pub(crate) run: Task<Result<(), String>>,
}

/// The work dirs this process made for jobs of an app that does not tick
/// (a command by hand, waiting for its job), until each job ends: no sweep
/// of a daemon in the same process removes them.
static HELD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The cache of each work dir an app made, by its path: where its
/// caches go back to when its job ends.
pub(crate) type Caches = std::sync::Arc<Mutex<BTreeMap<PathBuf, PathBuf>>>;

/// Told each part of a work dir's end, or of a move, as it ends.
pub(crate) type Parts<'a> = &'a mut (dyn FnMut(&str) + Send);

/// The file in a cache that keeps each tracked file's content id and mtime,
/// as the last job of its kind left them: path to `[id, mtime ns]`.
const MTIMES: &str = "mtimes.json";

/// The subject of a landing's merge, a commit a work dir holds that is
/// factorium's own (a promotion's merge of a moved base is the other).
const LANDING: &str = "Land ";

/// A work dir factorium made, as the backend lists it.
#[derive(Clone, Debug)]
struct Made {
    kind: LineDir,
    checkout: String,
    name: String,
    /// The process that made it, for its job; none once the sweep kept it.
    pid: Option<u32>,
    path: PathBuf,
    comment: String,
}

impl Made {
    /// The work dir `l` is, if factorium made it: named `<kind> <checkout>…`,
    /// its comment ending with the mark and the pid that made it, or kept.
    fn of(l: &Listed) -> Option<Made> {
        let pid = match l.comment.strip_suffix(KEPT) {
            Some(_) => None,
            None => Some(l.comment.rsplit_once(MARK)?.1.strip_suffix(").")?.parse().ok()?),
        };
        let (word, rest) = l.name.split_once(' ')?;
        let kind = LineDir::ALL.into_iter().find(|k| k.name() == word)?;
        let checkout = rest.split([' ', '#']).next()?.to_string();
        Some(Made { kind, checkout, name: l.name.clone(), pid, path: l.path.clone(), comment: l.comment.clone() })
    }
}

/// What a job's work dir is named and commented: `<kind> <label>`, where
/// the label starts with the checkout's name; what runs there, and who
/// removes it when.
fn named(kind: LineDir, label: &str, about: &str) -> (String, String) {
    (format!("{} {label}", kind.name()), format!("{about} {MARK}{}).", std::process::id()))
}

/// The directory the backend places what it makes as `name` in.
fn slug(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect()
}

/// The name to make a work dir of `checkout`'s jobs of `kind` as, in `slot` (its number but the
/// first's after it), `beside` where the backend last placed one. A directory with no `.git` at
/// its path, as a process its last job left running makes, holds none up: the slot's next free
/// number is taken, and what is there is the sweep's ([`App::leftovers`]).
fn free_name(beside: &Path, kind: LineDir, checkout: &str, slot: usize) -> String {
    let nth = |n: String| format!("{} {checkout}{n}", kind.name());
    let own = nth(if slot == 0 { String::new() } else { format!(" {}", slot + 1) });
    let at = |name: &str| beside.join(slug(name));
    if !at(&own).is_dir() || at(&own).join(".git").symlink_metadata().is_ok() {
        return own;
    }
    let mut next = (2..).map(|k| nth(format!(" {} {k}", slot + 1)));
    next.find(|name| at(name).symlink_metadata().is_err()).unwrap_or(own)
}

/// Whether the directory `file` is named as the backend places a work dir of `checkout`'s jobs of `kind`:
/// the backend's slug of `<kind> <checkout>`, then its slot's number and the backend's own, each if it has one.
fn placed_as(file: &str, kind: LineDir, checkout: &str) -> bool {
    let name = slug(file);
    let Some(numbers) = name.strip_prefix(&slug(&format!("{} {checkout}", kind.name()))) else { return false };
    let mut parts = numbers.split('-');
    let numbered = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    parts.next() == Some("") && parts.clone().count() <= 2 && parts.all(numbered)
}

/// A directory left at a path of `checkout`'s work dirs of `kind`, no worktree; and what it holds
/// that git does not ignore, if anything, or why that is not known.
struct Leftover {
    checkout: String,
    path: PathBuf,
    holds: Result<Option<String>, String>,
}

/// The work dir a promotion or a cut asks for: named `label` after its kind (it starts with the
/// checkout's name), `about` saying what runs there, at `rev`, `merge` merged onto that.
#[derive(Clone)]
pub(crate) struct Wanted {
    pub(crate) kind: LineDir,
    pub(crate) label: String,
    pub(crate) about: String,
    pub(crate) rev: String,
    pub(crate) merge: Option<BaseMerge>,
}

/// A base moved outside factorium, merged onto a promotion's tip as a landing merges a branch: one
/// merge commit, conflicts only in `records` (which the gate regenerates) taking the tip's copy.
/// Dated `at`, it is the same commit each time it is made.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BaseMerge {
    pub(crate) base: String,
    pub(crate) message: String,
    pub(crate) records: Vec<String>,
    pub(crate) at: i64,
}

/// How a [`BaseMerge`] went: its commit and the records it took from the tip's copy, or why it does
/// not merge.
pub(crate) type Merge = Result<(String, Vec<String>), String>;

/// A work dir made as it was [`Wanted`]: where, and how its merge went, if it asked for one.
#[derive(Clone)]
pub(crate) struct Ready {
    pub(crate) here: Git,
    pub(crate) merged: Option<Merge>,
}

/// A line move's work dir as it was made, nothing run in it since: a move waiting its turn, which
/// asks each tick, is answered with it as it is ([`App::work_dir_ready`]).
pub(crate) struct Untouched {
    backend: String,
    wanted: Wanted,
    ready: Ready,
}

/// How a work dir's placement is taken ([`Dirs::placement`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Placing {
    /// To make one there: alone.
    Makes,
    /// To end one: beside the others that end.
    Ends,
    /// The sweep's end of one left over: refused, `work_dir_busy`, while one is made there, which
    /// can take a minute no tick waits.
    Sweeps,
}

/// What makes and ends the work dirs, apart from the app: a job that makes its own beside the
/// ticks (a landing's stacking) takes it to its thread. The app's own record of the work dirs a
/// tick asks for is [`App::work_dir_used`]'s.
#[derive(Clone)]
pub(crate) struct Dirs {
    host: std::sync::Arc<dyn factorium_host::Host>,
    data: crate::data::Data,
    pub(crate) backend: String,
    caches: Caches,
}

impl BaseMerge {
    /// Merges it onto what `here` has checked out, the records it took from the tip's copy keeping
    /// the base's verdicts the gate does not rewrite.
    fn onto(&self, here: &Git) -> Answer<Merge> {
        match here.clone().dated_at(self.at).merge(&self.base, &self.message, &self.records) {
            Ok((sha, regenerated)) => {
                crate::line::keep_verdicts(here, &self.base, &regenerated)?;
                Ok(Ok((sha, regenerated)))
            }
            Err(e) => Ok(Err(e.to_string())),
        }
    }
}

impl Dirs {
    /// The backend chooses the actual path, including any numbered suffix. Lock its placement
    /// file across processes for all slots of this checkout and kind. Removals share the lock
    /// so one slow removal never holds up another slot's end. Creation needs it exclusively.
    fn placement(&self, kind: LineDir, checkout: &str, placing: Placing) -> Answer<Lock> {
        let path = self.data.made_in(kind, checkout);
        let failed = |e| Refusal::new("work_dir", format!("{}: {e}", path.display()));
        let file = std::fs::create_dir_all(self.data.line(kind))
            .and_then(|()| File::options().read(true).write(true).create(true).truncate(false).open(&path))
            .map_err(failed)?;
        match placing {
            // Each is made on a thread of its own, or by a command, which can wait.
            Placing::Makes => file.lock().map_err(failed)?,
            Placing::Ends => file.lock_shared().map_err(failed)?,
            Placing::Sweeps => file.try_lock_shared().map_err(|e| match e {
                TryLockError::WouldBlock => Refusal::new("work_dir_busy", "a work dir is being made there"),
                TryLockError::Error(e) => failed(e),
            })?,
        }
        Ok(Lock(file))
    }

    /// The work dir of `c`'s job of `kind`, `label` naming it after the kind
    /// (it starts with the checkout's name) and `about` saying what runs
    /// there: a backend worktree of the checkout detached at `rev`, the
    /// declared caches of its `slot` moved in. This
    /// process reuses its slot even when the tip or version in the name changes. Jobs that run at
    /// once (a checkout's stacked landings) each take a slot of their own, its path and cache;
    /// every other job takes slot 0. `listed` is the backend's worktrees as read for the work dirs
    /// a stacking asks for together: read here if it holds none yet, the one made
    /// added to it, so those asked for together list them once (factorium#842).
    pub(crate) fn make(
        &self,
        listed: &mut Option<Vec<Listed>>,
        c: &Checkout,
        kind: LineDir,
        slot: usize,
        (label, about): (&str, &str),
        rev: &str,
    ) -> Answer<Git> {
        let placement = self.placement(kind, &c.name, Placing::Makes)?;
        let (name, comment) = named(kind, label, about);
        let backend = self.host.backend(&self.backend);
        let listed = match listed {
            Some(l) => l,
            none => none.insert(backend.worktrees().map_err(fail("backend"))?),
        };
        let cache = self.data.cache(kind, &c.name, slot);
        let mine = listed.iter_mut().find(|l| {
            let Some(m) = Made::of(l) else { return false };
            if m.pid != Some(std::process::id()) || m.kind != kind || m.checkout != c.name {
                return false;
            }
            // Only stacked landings have more than one slot. A swap keeps the pid
            // but loses the in-memory cache map of a queued promotion or cut.
            let same_slot = match kind {
                LineDir::Landing => m.name == name && self.caches.lock().unwrap().get(&l.path) == Some(&cache),
                LineDir::Promotion | LineDir::Cut | LineDir::Idle => slot == 0,
            };
            same_slot && l.path.is_dir()
        });
        let path = match mine {
            Some(l) => {
                // Leave a person's commits for the sweep to keep.
                if (l.name != name || l.comment != comment) && !work_dir_holds(&self.host.git(&l.path)).is_empty() {
                    return Err(Refusal::new("work_dir_busy", "the work dir holds commits found nowhere else"));
                }
                if l.name != name {
                    backend.show_as(&l.path, &name).map_err(fail("backend"))?;
                    l.name = name;
                }
                if l.comment != comment {
                    backend.comment(&l.path, &comment).map_err(fail("backend"))?;
                    l.comment = comment;
                }
                // The reset cleans untracked files, including caches git does not ignore.
                self.cache_out(&l.path, &cache);
                l.path.clone()
            }
            None => {
                let nth = if slot == 0 { String::new() } else { format!("-{}", slot + 1) };
                let made_in = self.data.made_in(kind, &c.name);
                let beside = std::fs::read_to_string(&made_in).unwrap_or_default();
                // Named `<kind> <checkout> <n>` ([`free_name`]) until it is shown as `name`, the
                // backend's slug of it its path (`<kind>-<checkout>-<n>`): a sweep in between reads its checkout as
                // [`Made::of`] does, and leaves it to the stacking that makes it.
                let (made_as, branch) = (
                    free_name(Path::new(&beside), kind, &c.name, slot),
                    format!("factorium-line/{}-{}{nth}", kind.name(), c.name),
                );
                // A create the backend refused may have left its branch (git makes it before it
                // refuses the path): the line's branches are its own, dropped once made
                // ([`Git::detached`]), so one no worktree holds goes (git keeps one that is held).
                let _ = self.host.git(&c.path).run(&["branch", "-D", &branch]);
                let path =
                    backend.worktree(Path::new(&c.path), &made_as, &branch, rev, &comment).map_err(fail("backend"))?;
                // Where the sweep looks for what is left at such a path ([`App::leftovers`]).
                let at = path.parent().unwrap_or(&path);
                let _ = std::fs::write(&made_in, at.as_os_str().as_encoded_bytes());
                if let Err(e) = backend.show_as(&path, &name) {
                    let _ = backend.remove(&path, Changes::Keep);
                    return Err(Refusal::new("backend", e));
                }
                listed.retain(|l| l.path != path);
                listed.push(Listed { path: path.clone(), name: name.clone(), comment, identity: String::new() });
                path
            }
        };
        drop(placement);
        let here = self.host.git(&c.path).at(&path);
        here.detached(rev).map_err(fail("git"))?;
        self.caches.lock().unwrap().insert(path.clone(), cache.clone());
        restore_mtimes(&here, &cache);
        // Here, on the job's own thread: the tick that ends it asks git what changed.
        here.refresh();
        for dir in cached(&path) {
            let (kept, there) = (cache.join(&dir), path.join(&dir));
            if kept.exists() && !there.exists() {
                let _ = std::fs::create_dir_all(there.parent().unwrap_or(&path));
                let _ = std::fs::rename(&kept, &there);
            }
        }
        Ok(here)
    }

    /// Ends the work dir at `dir` of `checkout`'s job of `kind`, now: [`Dirs::set_aside`], then
    /// [`Ending::finish`]. Answers why it is not removed, if it is not. For a job's own thread,
    /// which waits on nothing the ticks do.
    pub(crate) fn end(&self, kind: LineDir, checkout: &str, dir: &Path) -> Result<(), String> {
        self.set_aside(kind, checkout, dir, self.placement(kind, checkout, Placing::Ends), &mut |_| ())
            .finish(&self.host)
    }

    /// What of the end of the work dir at `dir` of `checkout`'s job of `kind` is quick: its
    /// tracked files' mtimes kept and its caches moved back out, to its slot's (slot 0's for one
    /// this app neither made nor adopted), the slot's previous copy renamed into the trash
    /// ([`Dirs::trash`]), then the work dir renamed into the data directory's trash.
    /// Each part, as it ends, is told to `parts`. Answers the rest,
    /// which takes as long as its files are many: its worktree removed through the backend and its
    /// files deleted ([`Ending::finish`]). One that cannot be renamed (another volume) is
    /// removed through the backend where it is, by the rest.
    /// Its path's `placement` is held from before it, so no job is made there until it ended.
    fn set_aside(
        &self,
        kind: LineDir,
        checkout: &str,
        dir: &Path,
        placement: Answer<Lock>,
        parts: Parts<'_>,
    ) -> Ending {
        HELD.lock().unwrap().remove(dir);
        let cache = self.caches.lock().unwrap().remove(dir).unwrap_or_else(|| self.data.cache(kind, checkout, 0));
        if dir.is_dir() {
            keep_mtimes(&self.host.git(dir), &cache);
            parts("its files' mtimes kept");
            self.cache_out(dir, &cache);
            parts("its caches moved out");
        }
        let ending = match placement {
            Ok(placement) => self.aside(dir, Some(placement), Changes::Discard),
            Err(e) => Ending::Ended(Err(e.to_string())),
        };
        parts("its work dir set aside");
        ending
    }

    /// Move the caches out before the work dir is reset or removed.
    fn cache_out(&self, dir: &Path, cache: &Path) {
        for d in cached(dir) {
            let (there, kept) = (dir.join(&d), cache.join(&d));
            if there.exists() {
                // Leave the old cache for the sweep unless the rename fails.
                if kept.exists() && self.trash(&kept).is_err() {
                    let _ = std::fs::remove_dir_all(&kept);
                }
                let _ = std::fs::create_dir_all(kept.parent().unwrap_or(cache));
                let _ = std::fs::rename(&there, &kept);
            }
        }
    }

    /// Move a cache or worktree into the trash for deletion beside the ticks.
    fn trash(&self, dir: &Path) -> std::io::Result<PathBuf> {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let trash = self.data.trash().join(format!("{name}.{at}.{}", std::process::id()));
        std::fs::create_dir_all(self.data.trash())?;
        std::fs::rename(dir, &trash)?;
        Ok(trash)
    }

    /// Sets the worktree at `dir` aside, a work dir or a worker's: renamed into the data
    /// directory's trash if the backend lists it and the rename can be made, else removed
    /// through the backend now. A work dir's `placement` stays locked for a removal by path
    /// until the backend returns ([`Ending::finish`]). Its uncommitted `changes` go with it, or
    /// hold it, as the backend's removal is told.
    fn aside(&self, dir: &Path, placement: Option<Lock>, changes: Changes) -> Ending {
        let backend = self.host.backend(&self.backend);
        let listed = backend.worktrees().map(|l| l.into_iter().find(|l| l.path == dir));
        let identity = listed.ok().flatten().map(|l| l.identity).filter(|i| !i.is_empty());
        if let Some(identity) = identity {
            if dir.exists()
                && let Ok(trash) = self.trash(dir)
            {
                let placement = placement.filter(|_| Path::new(&identity) == dir);
                let backend = self.backend.clone();
                return Ending::Aside { backend, placement, identity: Some(identity), trash, changes };
            }
            // A sweep's retry after the path went, or a rename across volumes.
            return Ending::Ended(backend.remove(Path::new(&identity), changes));
        }
        Ending::Ended(backend.remove(dir, changes))
    }
}

/// What is left of a work dir's end once it is set aside ([`Dirs::set_aside`]).
enum Ending {
    /// Nothing: it ended so, removed or not.
    Ended(Result<(), String>),
    /// Renamed to `trash`, its files there; the backend lists it at its path, as `identity`, until it
    /// is removed, its uncommitted `changes` with it or holding it. No identity: only its files are
    /// left, a failed delete's.
    Aside { backend: String, identity: Option<String>, placement: Option<Lock>, trash: PathBuf, changes: Changes },
}

impl Ending {
    /// Removes the worktree set aside through its backend, by its identity, and deletes its files.
    fn finish(self, host: &std::sync::Arc<dyn factorium_host::Host>) -> Result<(), String> {
        match self {
            Ending::Ended(ended) => ended,
            Ending::Aside { backend, identity, placement, trash, changes } => {
                let removed = identity.map_or(Ok(()), |i| host.backend(&backend).remove(Path::new(&i), changes));
                drop(placement);
                let deleted = std::fs::remove_dir_all(&trash).map_err(|e| format!("{}: {e}", trash.display()));
                removed.and(deleted)
            }
        }
    }
}

impl App {
    /// What makes and ends the work dirs, for a job's thread.
    pub(crate) fn dirs(&self, backend: &str) -> Dirs {
        let m = self.memory.lock().unwrap();
        Dirs { host: self.host.clone(), data: self.data(), backend: backend.into(), caches: m.caches.clone() }
    }

    /// The work dir this process made of `c`'s move as it is `wanted`, unless something ran in it
    /// since ([`App::work_dir_touched`]).
    pub(crate) fn work_dir_ready(&self, c: &Checkout, backend: &str, wanted: &Wanted) -> Option<Ready> {
        let slot = self.data().cache(wanted.kind, &c.name, 0);
        let same = |u: &Untouched| {
            let (was, now) = (&u.wanted, wanted);
            u.backend == backend
                && (&was.rev, &was.label, &was.merge) == (&now.rev, &now.label, &now.merge)
                && u.ready.here.dir.is_dir()
        };
        let ready = self.memory.lock().unwrap().untouched.get(&slot).filter(|u| same(u)).map(|u| u.ready.clone())?;
        self.work_dir_used(&ready.here.dir);
        Some(ready)
    }

    /// Makes the work dir of `c`'s move as it is `wanted` ([`Dirs::make`]), or takes the one it
    /// has, `here`, at `wanted`'s rev; then merges what it asks for there. Beside the ticks: git
    /// writes every file of a new one, a minute for 56,000 of them.
    pub(crate) fn work_dir_making(
        &self,
        c: &Checkout,
        backend: &str,
        wanted: &Wanted,
        here: Option<Git>,
    ) -> Task<Answer<Ready>> {
        // One made before is no longer as it was, even where this fails half way.
        let slot = self.data().cache(wanted.kind, &c.name, 0);
        self.memory.lock().unwrap().untouched.remove(&slot);
        let (dirs, c, w) = (self.dirs(backend), c.clone(), wanted.clone());
        Task::blocking(move || {
            let here = match here {
                Some(here) => here,
                None => dirs.make(&mut None, &c, w.kind, 0, (&w.label, &w.about), &w.rev)?,
            };
            let merged = w.merge.map(|m| m.onto(&here)).transpose()?;
            Ok(Ready { here, merged })
        })
    }

    /// `ready`, made of `c`'s move as it was `wanted`, is used by this process, and is as made until
    /// something runs in it.
    pub(crate) fn work_dir_made(&self, c: &Checkout, backend: &str, wanted: Wanted, ready: &Ready) {
        self.work_dir_used(&ready.here.dir);
        let slot = self.data().cache(wanted.kind, &c.name, 0);
        let untouched = Untouched { backend: backend.into(), wanted, ready: ready.clone() };
        self.memory.lock().unwrap().untouched.insert(slot, untouched);
    }

    /// Something runs in the work dir `dir`, or changes it, and its job may ask for it again: it is
    /// reset then.
    pub(crate) fn work_dir_touched(&self, dir: &Path) {
        self.memory.lock().unwrap().untouched.retain(|_, u| u.ready.here.dir != dir);
    }

    /// The work dir `dir` this process made is used: by a tick's job, the sweep leaves it while a
    /// tick asks for it; by a command by hand, until its job ends.
    pub(crate) fn work_dir_used(&self, dir: &Path) {
        let mut m = self.memory.lock().unwrap();
        if m.ticks {
            m.work_dirs.insert(dir.to_path_buf());
        } else {
            HELD.lock().unwrap().insert(dir.to_path_buf());
        }
    }

    /// The work dir `dir` this process made is asked for again this tick, by a job that waits its
    /// turn: the sweep leaves it.
    pub(crate) fn work_dir_asked(&self, dir: &Path) {
        let mut m = self.memory.lock().unwrap();
        if m.ticks {
            m.work_dirs.insert(dir.to_path_buf());
        }
    }

    /// The work dir at `dir` of `checkout`'s job of `kind`, which the process this one replaced
    /// made, is this one's: its caches go back to its `slot`'s.
    pub(crate) fn work_dir_adopted(&self, kind: LineDir, checkout: &str, slot: usize, dir: &Path) {
        let cache = self.data().cache(kind, checkout, slot);
        self.memory.lock().unwrap().caches.lock().unwrap().insert(dir.to_path_buf(), cache);
    }

    /// Ends the work dir at `dir` of `checkout`'s job of `kind` ([`App::work_dir_ending`]).
    pub(crate) fn work_dir_done(&self, backend: &str, kind: LineDir, checkout: &str, dir: &Path) -> Result<(), String> {
        self.work_dir_ending(backend, kind, checkout, dir, &mut |_| ())
    }

    /// Ends the work dir at `dir` of `checkout`'s job of `kind`: set aside now, each part told to
    /// `parts` as it ends ([`Dirs::set_aside`]); the rest, its removal through the backend and its files'
    /// delete, beside the ticks ([`Removing`]). Answers why it is not removed, if that is known now.
    pub(crate) fn work_dir_ending(
        &self,
        backend: &str,
        kind: LineDir,
        checkout: &str,
        dir: &Path,
        parts: Parts<'_>,
    ) -> Result<(), String> {
        self.work_dir_placed(backend, kind, checkout, dir, Placing::Ends, parts).map_err(|e| e.to_string())?
    }

    /// [`App::work_dir_ending`], its placement taken as `placing`: refused, nothing of it done, where that is.
    fn work_dir_placed(
        &self,
        backend: &str,
        kind: LineDir,
        checkout: &str,
        dir: &Path,
        placing: Placing,
        parts: Parts<'_>,
    ) -> Answer<Result<(), String>> {
        let dirs = self.dirs(backend);
        let placement = match dirs.placement(kind, checkout, placing) {
            Err(busy) if busy.code == "work_dir_busy" => return Err(busy),
            taken => taken,
        };
        self.work_dir_touched(dir);
        self.memory.lock().unwrap().work_dirs.remove(dir);
        let ending = dirs.set_aside(kind, checkout, dir, placement, parts);
        Ok(self.tree_ending(Some(dir), ending, || ()))
    }

    /// Ends the work dir of `idle` beside the ticks, its setting aside
    /// too. Why it is not removed, if it is not, a later tick's sweep says.
    pub(crate) fn work_dir_ended(&self, idle: &crate::idle::Running) {
        let (dirs, checkout, at) = (self.dirs(&idle.backend), idle.checkout.clone(), idle.dir.clone());
        let placement = dirs.placement(LineDir::Idle, &checkout, Placing::Ends);
        let run = Task::blocking(move || {
            dirs.set_aside(LineDir::Idle, &checkout, &at, placement, &mut |_| ()).finish(&dirs.host)
        });
        self.beside_add(Work::Removing(Removing { dir: Some(idle.dir.clone()), trash: None, run }));
    }

    /// Release a worker's worktree beside the ticks. Forget its branch only
    /// after removal succeeds through the backend that opened it.
    pub(crate) fn release_tree(&self, git: Git, st: &factorium_domain::worker::Started) -> Answer<()> {
        let path = Path::new(&st.worktree);
        let ending = self.dirs(factorium_host::opened_on(st.tree_backend())).aside(path, None, Changes::Keep);
        let (at, branch) = (path.to_path_buf(), st.branch.clone());
        self.tree_ending(Some(path), ending, move || git.forget(&at, &branch)).map_err(fail("backend"))
    }

    /// Whether the tree that was at `dir` is being removed beside the ticks.
    pub(crate) fn removing(&self, dir: &Path) -> bool {
        let paths = self.beside_find::<Removing, _>(|r| r.dir.clone());
        paths.iter().any(|d| real(d) == real(dir))
    }

    /// Drops the `free` worktrees nested in a worker's, before what holds them is committed (they are
    /// no work of its own) or removed: git's record of each now, its files deleted beside the ticks;
    /// those of one that cannot be renamed, now.
    pub(crate) fn release_nested(&self, git: &Git, free: Vec<PathBuf>) -> Answer<()> {
        for inner in free {
            let trash = self.dirs("").trash(&inner);
            git.worktree_remove(&inner).map_err(fail("git"))?;
            let _ = trash.map(|t| self.delete_beside(t));
        }
        Ok(())
    }

    /// Frees disk: the build caches of the line's jobs, rebuilt when next needed, each renamed into
    /// the trash and deleted beside the ticks. A later tick finds none it took. A running job's are
    /// in its work dir, not here; one starting or ending now moves each by a rename too, so a cache
    /// goes whole to one of the two. One that cannot be renamed is left, never deleted in place: its
    /// delete would hold the tick, and follow it into the work dir of a job that starts meanwhile.
    pub(crate) fn reclaim(&self) -> Vec<Value> {
        let (dirs, caches) = (self.dirs(""), self.data().caches());
        let kinds = LineDir::ALL.into_iter().filter_map(|k| std::fs::read_dir(caches.join(k.name())).ok());
        let kept = kinds.flat_map(|d| d.flatten()).map(|e| e.path()).filter(|p| p.is_dir());
        kept.map(|cache| match dirs.trash(&cache) {
            Ok(trash) => {
                self.delete_beside(trash);
                json!({ "cache": cache, "reclaimed": true })
            }
            Err(e) => json!({ "cache": cache, "error": e.to_string() }),
        })
        .collect()
    }

    /// Deletes what is at `trash` beside the ticks: files alone, no worktree of a backend's.
    fn delete_beside(&self, trash: PathBuf) {
        let ending =
            Ending::Aside { backend: String::new(), identity: None, placement: None, trash, changes: Changes::Discard };
        let _ = self.tree_ending(None, ending, || ());
    }

    /// Ends the tree that was at `dir`, set aside as `ending`, beside the ticks ([`Removing`]):
    /// removed through the backend, its files deleted, then `after`, once it is removed. One removed
    /// already, or not, is answered now, `after` run if it is.
    fn tree_ending(
        &self,
        dir: Option<&Path>,
        ending: Ending,
        after: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        let Ending::Aside { trash, .. } = &ending else { return ending.finish(&self.host).map(|()| after()) };
        let trash = trash.clone();
        let host = self.host.clone();
        let run = Task::blocking(move || ending.finish(&host).map(|()| after()));
        self.beside_add(Work::Removing(Removing { dir: dir.map(Path::to_path_buf), trash: Some(trash), run }));
        Ok(())
    }

    /// The work dirs factorium made, as the backend lists them now.
    fn work_dirs(&self, backend: &str) -> Result<Vec<Made>, String> {
        Ok(self.host.backend(backend).worktrees()?.iter().filter_map(Made::of).collect())
    }

    /// Each directory left at a path of `checkouts`' work dirs: named as one, beside where the backend last
    /// placed one, with no `.git`, neither the backend's nor a worktree of the repo, and of no job that may
    /// be making its work dir now (a stacking, idle work's; a promotion or a cut, by its lock).
    fn leftovers(&self, checkouts: &[Checkout], backend: &str) -> Vec<Leftover> {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let mut left = Vec::new();
        for c in checkouts {
            for kind in LineDir::ALL {
                // Of two checkouts it may be named for (`web`, `web-2`), the longer's.
                let longer = |o: &&Checkout| o.name.len() > c.name.len();
                let named = |file: &str| {
                    placed_as(file, kind, &c.name)
                        && !checkouts.iter().filter(longer).any(|o| placed_as(file, kind, &o.name))
                };
                let Ok(beside) = std::fs::read_to_string(self.data().made_in(kind, &c.name)) else { continue };
                let Ok(entries) = std::fs::read_dir(beside) else { continue };
                let mut dirs: Vec<PathBuf> = (entries.flatten())
                    .filter(|e| named(&e.file_name().to_string_lossy()) && e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path())
                    .filter(|p| p.join(".git").symlink_metadata().is_err())
                    .collect();
                if dirs.is_empty() || self.making(&c.name, kind) {
                    continue;
                }
                // Read after the directories: one made since is listed.
                let git = self.host.git(&c.path);
                let (Ok(listed), Ok(gits)) = (self.host.backend(backend).worktrees(), git.worktrees()) else {
                    continue;
                };
                let held: BTreeSet<PathBuf> =
                    listed.iter().map(|l| real(&l.path)).chain(gits.iter().map(|(p, _)| real(p))).collect();
                dirs.retain(|p| !held.contains(&real(p)));
                dirs.sort();
                left.extend(dirs.into_iter().map(|path| Leftover {
                    checkout: c.name.clone(),
                    holds: git.unignored(&path),
                    path,
                }));
            }
        }
        left
    }

    /// Work dirs kept for their commits, then leftovers the sweep cannot remove.
    pub(crate) fn work_dir_findings(&self, checkouts: &[Checkout], backend: &str) -> Vec<Found> {
        let mut found = Vec::new();
        for m in self.work_dirs(backend).unwrap_or_default().into_iter().filter(|m| m.pid.is_none()) {
            let (name, path, commits) = (&m.name, m.path.display(), work_dir_holds(&self.host.git(&m.path)));
            found.push(Found::new(
                format!("work_dir:{path}"),
                format!(
                    "work dir {path} ({name}) is the line's, its job is gone, and it holds commits found nowhere else: {}",
                    commits.join("; ")
                ),
                format!(
                    "keep what you need of it on a branch (`git -C {path} branch <name> HEAD`), then remove it: \
                     `{} worktree remove --path {path}`",
                    backend
                ),
            ));
        }
        for Leftover { checkout, path, holds } in self.leftovers(checkouts, backend) {
            let path = path.display();
            let why = match holds {
                Ok(Some(holds)) => format!("git does not ignore {}, which it holds", holds),
                Ok(None) => continue,
                Err(e) => format!("what it holds cannot be judged: {e}"),
            };
            found.push(Found::new(
                format!("work_dir:{path}"),
                format!(
                    "{path} is named as a work dir of {checkout} and is no worktree: something wrote there after its job \
                     ended. The sweep leaves it, as {why}"
                ),
                "keep what you need of it and remove it; find what writes there once the job is over (a process its gate \
                 left running). The backend makes no work dir once every path it tries is taken",
            ));
        }
        found
    }

    /// Moves into the trash each `TMPDIR` nothing uses any more: a run's whose process died before
    /// it removed it, and a worker's session's once its worktree is gone; and deletes them beside
    /// the ticks, what they hold not writable too. Answers each.
    async fn sweep_tmp(&self, backend: &str) -> Vec<Value> {
        let (dirs, tmp) = (self.dirs(backend), self.data().tmp());
        let aside = |dir: &Path| match dirs.trash(dir) {
            Ok(trash) => {
                let at = trash.clone();
                let run = Task::blocking(move || {
                    factorium_host::Scratch::remove(&at).map_err(|e| format!("{}: {e}", at.display()))
                });
                self.beside_add(Work::Removing(Removing { dir: None, trash: Some(trash), run }));
                json!({ "tmp": dir, "removed": true })
            }
            Err(e) => json!({ "tmp": dir, "error": e.to_string() }),
        };
        let mut did = Vec::new();
        for entry in std::fs::read_dir(&tmp).into_iter().flatten().flatten() {
            let dir = entry.path();
            // Its lock, held till it is moved.
            let dead = factorium_host::Scratch::left(&dir);
            let unused = match WorkerBranch::named(&entry.file_name().to_string_lossy()) {
                // Unread, it is used.
                Some(of) => !self.worker_uses(&of).await.unwrap_or(true),
                None => dead.is_some(),
            };
            if unused {
                did.push(aside(&dir));
            }
        }
        did
    }

    /// The daemon's sweep, once a tick: each work dir factorium made whose
    /// job no longer runs is removed; one that holds commits found nowhere
    /// else is kept, its comment saying so, for doctor to name. A job runs
    /// while the process that made it does; the daemon's own, while it runs
    /// beside the ticks, this tick asked for its dir, or its checkout's fetch runs (the tick
    /// leaves that checkout be, and asks for none of its dirs). Each leftover of
    /// `checkouts` that holds only what git ignores is removed too. Each removal beside the
    /// ticks that failed is named, and what a failed delete left in the trash is deleted again,
    /// beside the ticks. Answers what it removed, kept or deletes, and why it failed to.
    pub(crate) async fn sweep_work_dirs(&self, checkouts: &[Checkout], backend: &str) -> Vec<Value> {
        let mut did = Vec::new();
        for r in self.beside_collect::<Removing>(|_| true) {
            let (dir, trash) = (r.dir.clone(), r.trash.clone());
            if let Err(e) = r.run.result().await.map_err(|e| e.to_string()).and_then(|r| r) {
                did.push(json!({ "work_dir": dir, "trash": trash, "error": e }));
            }
        }
        did.extend(self.sweep_tmp(backend).await);
        // One set aside beside the ticks may be any there: what is left waits until it ended.
        let deleting: Option<BTreeSet<PathBuf>> =
            self.beside_find::<Removing, _>(|r| Some(r.trash.clone())).into_iter().collect();
        let left = std::fs::read_dir(self.data().trash()).into_iter().flatten().flatten().map(|e| e.path());
        for trash in left.filter(|t| deleting.as_ref().is_some_and(|d| !d.contains(t))) {
            did.push(json!({ "trash": trash, "deleting": true }));
            self.delete_beside(trash);
        }
        let used: BTreeSet<PathBuf> = {
            let mut m = self.memory.lock().unwrap();
            let mut used = std::mem::take(&mut m.work_dirs);
            used.extend(m.beside.iter().filter_map(|w| w.dir().map(Path::to_path_buf)));
            used.extend(HELD.lock().unwrap().iter().cloned());
            used
        };
        let dirs = match self.work_dirs(backend) {
            Ok(dirs) => dirs,
            Err(e) => {
                did.push(json!({ "work_dirs": e }));
                return did;
            }
        };
        let me = std::process::id();
        for m in dirs {
            let runs = match m.pid {
                None => true, // kept: the owner's now
                Some(pid) if pid == me => {
                    // Each job makes its work dir beside the ticks, before a tick asks for it.
                    // A checkout whose fetch runs this tick left be: what it asked keeps its place.
                    used.contains(&m.path) || self.fetching(&m.checkout) || self.making(&m.checkout, m.kind)
                }
                Some(pid) => self.host.alive(pid),
            };
            if runs {
                continue;
            }
            let path = m.path.display().to_string();
            if !work_dir_holds(&self.host.git(&m.path)).is_empty() {
                let about = m.comment.rsplit_once(MARK).map_or(m.comment.as_str(), |(about, _)| about.trim_end());
                let kept = match self.host.backend(backend).comment(&m.path, &format!("{about} {KEPT}")) {
                    Ok(()) => {
                        json!({ "work_dir": m.name, "path": path, "kept": "it holds commits found nowhere else" })
                    }
                    Err(e) => json!({ "work_dir": m.name, "path": path, "error": e }),
                };
                did.push(kept);
                continue;
            }
            let swept = self.work_dir_placed(backend, m.kind, &m.checkout, &m.path, Placing::Sweeps, &mut |_| ());
            did.push(match swept {
                // Another is being made there: a later tick's sweep takes this one.
                Err(_) => continue,
                Ok(Ok(())) => json!({ "work_dir": m.name, "path": path, "removed": true }),
                Ok(Err(e)) => json!({ "work_dir": m.name, "path": path, "error": e }),
            });
        }
        for l in self.leftovers(checkouts, backend).into_iter().filter(|l| l.holds == Ok(None)) {
            let path = l.path.display().to_string();
            did.push(match std::fs::remove_dir_all(&l.path) {
                Ok(()) => json!({ "leftover": l.checkout, "path": path, "removed": true }),
                Err(e) => json!({ "leftover": l.checkout, "path": path, "error": e.to_string() }),
            });
        }
        did
    }
}

/// The commits in this work dir found nowhere else, apart from a landing's merge
/// and a promotion's of a moved base, which the line makes again. Unread, none.
fn work_dir_holds(git: &Git) -> Vec<String> {
    let own = git.own_commits().unwrap_or_default();
    let shas: Vec<&str> = own.iter().filter_map(|c| c.split(' ').next()).collect();
    let factoriums = |c: &String| {
        c.split_once(' ')
            .is_some_and(|(sha, s)| s.starts_with(LANDING) || crate::line::moved_base_merge(git, sha, s, &shas))
    };
    own.iter().filter(|c| !factoriums(c)).cloned().collect()
}

/// Keeps in `cache` each file tracked in the work dir `here` as checked
/// out: its content id and its mtime, ns. Unread, it keeps none: the next
/// job's files stay new.
fn keep_mtimes(here: &Git, cache: &Path) {
    let file = cache.join(MTIMES);
    let _ = std::fs::remove_file(&file);
    let Ok(contents) = here.contents() else { return };
    let mtime = |path: &str| {
        let meta = std::fs::symlink_metadata(here.dir.join(path)).ok().filter(|m| m.is_file())?;
        Some(meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64)
    };
    let kept: BTreeMap<String, (String, u64)> =
        contents.into_iter().filter_map(|(path, id)| Some((path.clone(), (id, mtime(&path)?)))).collect();
    let _ = std::fs::create_dir_all(cache).and_then(|()| std::fs::write(&file, json!(kept).to_string()));
}

/// Gives each file tracked in the new work dir `here` whose content is as
/// `cache` kept it the mtime it had then; every other file stays new. One that holds that mtime
/// is left be: setting it moves the file's ctime, and git then reads the file again.
fn restore_mtimes(here: &Git, cache: &Path) {
    let read = std::fs::read_to_string(cache.join(MTIMES)).ok();
    let Some(kept) = read.and_then(|t| serde_json::from_str::<BTreeMap<String, (String, u64)>>(&t).ok()) else {
        return;
    };
    for (path, id) in here.contents().unwrap_or_default() {
        let Some((_, ns)) = kept.get(&path).filter(|(was, _)| *was == id) else { continue };
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(*ns);
        let file = here.dir.join(&path);
        if std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.modified().ok() != Some(at)) {
            let _ = std::fs::File::open(&file).and_then(|f| f.set_modified(at));
        }
    }
}

/// The dirs of the work dir `dir` its cache keeps: `target`, and those its
/// `factorium.toml` declares `cache`.
fn cached(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(declared::FILE)).ok();
    let cache = declared::read(text.as_deref()).map(|d| d.cache).unwrap_or_default();
    let declared = cache.into_iter().filter(|d| !d.is_empty() && !Path::new(d).is_absolute() && !d.contains(".."));
    std::iter::once("target".to_string()).chain(declared.filter(|d| d != "target")).collect()
}
