//! Where a harness keeps its sessions under its home, said once and gone
//! through both ways: the turn a worktree's session files record is read
//! from where its `Layout` says, and the stand-in session is written there.
//! Which lines start or end a turn is each harness's own module's.

use std::path::{Path, PathBuf};

use super::{Harness, Kind, seen, session};
use crate::start::Home;
use crate::turn::Turn;

/// How the session files of one worktree lie under a harness's home. A
/// missing directory or index is no session.
pub(super) enum Layout {
    /// Each file of `extension` directly in `dir` is one session.
    Files { dir: String, extension: &'static str },
    /// Each file of `extension` anywhere under `dir` is one session; each
    /// file says its worktree.
    Tree { dir: String, extension: &'static str },
    /// Each `dir/*/<name>` is one session.
    Named { dir: String, name: &'static str },
    /// The `index` names each worktree's session directories: `dirs` reads
    /// those of a worktree from its text, `with` adds one to it. Each
    /// `<directory>/<name>` is one session.
    Index {
        index: &'static str,
        name: &'static str,
        dirs: fn(index: &str, cwd: &str) -> Vec<String>,
        with: fn(cwd: &str, index: &str, dir: &str) -> String,
    },
}

impl Layout {
    /// Every file under `root` that may be a session of `cwd`.
    fn sessions(&self, root: &Path, cwd: &str) -> Vec<PathBuf> {
        let mut files = Vec::new();
        match self {
            Layout::Files { dir, extension } => files_under(&root.join(dir), extension, false, &mut files),
            Layout::Tree { dir, extension } => files_under(&root.join(dir), extension, true, &mut files),
            Layout::Named { dir, name } => {
                for d in std::fs::read_dir(root.join(dir)).into_iter().flatten().flatten() {
                    files.push(d.path().join(name));
                }
            }
            Layout::Index { index, name, dirs, .. } => {
                let index = std::fs::read_to_string(root.join(index)).unwrap_or_default();
                for dir in dirs(&index, cwd) {
                    files.push(root.join(dir).join(name));
                }
            }
        }
        files
    }

    /// Where the stand-in session of `cwd` goes under `root`: a place
    /// `sessions` finds. An index is made to name it.
    fn stand_in(&self, root: &Path, cwd: &str) -> std::io::Result<PathBuf> {
        let own = format!("factorium-{}", session::mark(cwd));
        Ok(match self {
            Layout::Files { dir, extension } => root.join(dir).join(format!("{own}.{extension}")),
            Layout::Tree { dir, extension } => root.join(dir).join("factorium").join(format!("{own}.{extension}")),
            Layout::Named { dir, name } => root.join(dir).join(own).join(name),
            Layout::Index { index, name, with, .. } => {
                let (index, dir) = (root.join(index), format!("sessions/{own}"));
                let existing = std::fs::read_to_string(&index).unwrap_or_default();
                std::fs::write(&index, with(cwd, &existing, &dir))?;
                root.join(dir).join(name)
            }
        })
    }
}

/// A session handed a brief, as its start knows it: what finds its files
/// among every session file of its harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handed {
    /// The directory it started in: where a harness that files its
    /// sessions by their start directory (Claude Code) keeps its files.
    pub start: String,
    /// The worktree it runs in.
    pub cwd: String,
    /// The brief it was handed.
    pub brief: String,
}

impl Handed {
    /// The session started in `start`, run in the worktree `cwd` and handed `brief`.
    pub fn new(start: &str, cwd: &str, brief: &str) -> Self {
        Handed { start: start.into(), cwd: cwd.into(), brief: brief.into() }
    }
}

/// Which of a harness's sessions one is, as its start knows it: what finds
/// its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    /// The one handed a brief: known among the session files where it
    /// started by what the file says.
    Handed(Handed),
    /// The one its id names, started under it (an owner chat's): its own
    /// file alone. Only Claude Code files a session by its id.
    Named(String),
}

impl Which {
    /// The brief it was handed; `None`: it was handed none.
    pub fn brief(&self) -> Option<&str> {
        match self {
            Which::Handed(h) => Some(&h.brief),
            Which::Named(_) => None,
        }
    }
}

impl Harness {
    /// The turn session `which`'s files record, read under its `home`.
    /// `None`: no session says.
    pub fn turn(self, home: &Home, which: &Which) -> Option<Turn> {
        match which {
            Which::Handed(h) => each!(self, |K| turn::<K>(home.path(), h)),
            Which::Named(id) => self.named_turn(home, id),
        }
    }

    /// Whether session `which`, read under its `home`, took `said` as a
    /// prompt at or after `since` (epoch seconds): `Some(false)` when it
    /// holds it queued or has it not. `None`: its files do not say.
    pub fn prompted(self, home: &Home, which: &Which, said: &str, since: u64) -> Option<bool> {
        match which {
            Which::Handed(h) => each!(self, |K| prompted::<K>(home.path(), h, said, since)),
            Which::Named(id) => self.named_prompted(home, id, said, since),
        }
    }

    /// The tokens session `handed` spent, as (given, written), read under
    /// its `home`: the sum over each of its
    /// session files that records its turn. `None`: this harness's session
    /// files do not say, or none is there.
    pub fn spent(self, home: &Home, handed: &Handed) -> Option<(u64, u64)> {
        each!(self, |K| spent::<K>(home.path(), handed))
    }

    /// The stand-in session: writes the session file this harness would for
    /// session `handed`, where `turn` reads it, with its turn left open when
    /// `open`, written at `at` (epoch seconds), under its `home`. A stand-in
    /// written again for its worktree replaces the one before.
    pub fn write_session(self, home: &Home, handed: &Handed, open: bool, at: u64) -> std::io::Result<()> {
        each!(self, |K| write_session::<K>(home.path(), handed, open, at))
    }

    /// The stand-in session `handed` took `said` as its
    /// user's prompt at `at` (epoch seconds), in a turn that ended then: its
    /// file under `home` gets the lines its harness writes for it, written
    /// at `at`, where `prompted` reads them. Whether it wrote any: a harness
    /// whose files do not say what it took (`prompted` answers `None`)
    /// writes nothing.
    pub fn write_took(self, home: &Home, handed: &Handed, said: &str, at: u64) -> std::io::Result<bool> {
        each!(self, |K| write_took::<K>(home.path(), handed, said, at))
    }
}

fn turn<K: Kind>(root: &Path, h: &Handed) -> Option<Turn> {
    let turns: Vec<Turn> = sessions::<K>(root, h).iter().filter_map(|f| fact::<K>(f, &h.cwd, &h.brief)?.turn).collect();
    crate::turn::prefer(&turns)
}

/// What the session file `path` records for the session of `cwd` handed
/// `brief`: read only when it changed since the last look, and only where
/// it grew while it names another session (`seen`).
fn fact<K: Kind>(path: &Path, cwd: &str, brief: &str) -> Option<seen::Fact> {
    let may_be = |text: &str| K::could_record(cwd, text, brief);
    // A name cut by where the added part starts is searched whole, from a char boundary.
    let back = (cwd.len().max(brief.len()) + 4) as u64;
    let added = |from: u64| Some(may_be(&read_from(path, from.saturating_sub(back))?));
    seen::fact(path, (std::any::type_name::<K>(), cwd, brief), added, || {
        let text = read(path)?;
        let may_be = may_be(&text);
        let turn = may_be.then(|| K::recorded_turn(cwd, &text, brief)).flatten();
        Some((seen::Fact { turn, spent: turn.and(K::SPENT).map(|read_spent| read_spent(&text)) }, may_be))
    })
}

fn prompted<K: Kind>(root: &Path, h: &Handed, said: &str, since: u64) -> Option<bool> {
    let (cwd, brief) = (h.cwd.as_str(), h.brief.as_str());
    // A harness whose files do not say it answers so for any file.
    K::prompted(h, "", said, since)?;
    // Only a file written since then can hold it: the rest go unread.
    let since_then = |f: &&PathBuf| {
        let modified = std::fs::metadata(f).and_then(|m| m.modified()).ok();
        modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|m| m.as_secs() >= since)
    };
    let files = sessions::<K>(root, h);
    let mut texts =
        files.iter().filter(since_then).filter_map(|f| read(f)).filter(|text| K::could_record(cwd, text, brief));
    Some(texts.any(|text| K::prompted(h, &text, said, since) == Some(true)))
}

fn spent<K: Kind>(root: &Path, h: &Handed) -> Option<(u64, u64)> {
    K::SPENT?;
    let counted: Vec<(u64, u64)> =
        sessions::<K>(root, h).iter().filter_map(|f| fact::<K>(f, &h.cwd, &h.brief)?.spent).collect();
    if counted.is_empty() {
        return None;
    }
    Some(counted.iter().fold((0, 0), |(i, o), (si, so)| (i + si, o + so)))
}

/// Every file under `root` that may be a session of `h`.
fn sessions<K: Kind>(root: &Path, h: &Handed) -> Vec<PathBuf> {
    K::layout(&h.start, &h.cwd).sessions(root, &h.cwd)
}

fn write_session<K: Kind>(root: &Path, h: &Handed, open: bool, at: u64) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let path = K::layout(&h.start, &h.cwd).stand_in(root, &h.cwd)?;
    let body = K::stand_in(&h.cwd, &h.brief, open, at);
    std::fs::create_dir_all(path.parent().unwrap_or(root))?;
    if compressed(&path) {
        let fast = ruzstd::encoding::CompressionLevel::Fastest;
        std::fs::write(&path, ruzstd::encoding::compress_to_vec(body.as_bytes(), fast))
    } else {
        std::fs::write(&path, body)
    }
}

fn write_took<K: Kind>(root: &Path, h: &Handed, said: &str, at: u64) -> std::io::Result<bool> {
    let Some(lines) = K::took(&h.cwd, said, at) else { return Ok(false) };
    let path = K::layout(&h.start, &h.cwd).stand_in(root, &h.cwd)?;
    if !path.exists() {
        write_session::<K>(root, h, false, at)?;
    }
    let mut text = read(&path).unwrap_or_default();
    text.push_str(&lines);
    let body = if compressed(&path) {
        ruzstd::encoding::compress_to_vec(text.as_bytes(), ruzstd::encoding::CompressionLevel::Fastest)
    } else {
        text.into_bytes()
    };
    std::fs::write(&path, body)?;
    let written = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
    std::fs::File::options().write(true).open(&path)?.set_modified(written)?;
    Ok(true)
}

fn files_under(dir: &Path, ext: &str, deep: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if deep {
                files_under(&p, ext, deep, out);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

/// Whether a session file at `path` is stored as zstd.
fn compressed(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "zstd" || e == "zst")
}

/// A session file's text from byte `from` on, a char cut there read as a
/// replacement; a zstd file's, none: it cannot be read from the middle.
fn read_from(path: &Path, from: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    if compressed(path) {
        return None;
    }
    let (mut file, mut bytes) = (std::fs::File::open(path).ok()?, Vec::new());
    file.seek(SeekFrom::Start(from)).ok()?;
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A session file's text; a zstd file decompressed.
fn read(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if compressed(path) {
        let mut text = String::new();
        let mut decoder = ruzstd::decoding::StreamingDecoder::new(&bytes[..]).ok()?;
        std::io::Read::read_to_string(&mut decoder, &mut text).ok()?;
        return Some(text);
    }
    String::from_utf8(bytes).ok()
}
