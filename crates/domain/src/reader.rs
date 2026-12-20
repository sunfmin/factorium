//! A stdin reader a worker's background shell waits on: a `cat`, or a
//! `python3 -`, started where standard input never closes (an engine's
//! background shell's is a socket), so nothing after it in the shell's
//! command runs. Which command is one, and what factorium does of a stuck
//! worker whose every stuck tree waits on one: it ends the reader, once a
//! tree, so the rest of the command runs.

use serde::{Deserialize, Serialize};

use crate::health::Background;

/// A stdin reader factorium ended, kept on its worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReaderEnded {
    pub pid: u32,
    pub command: String,
    /// The top of its tree: the shell the worker's engine started.
    pub shell: u32,
    /// When, in ms.
    pub at: i64,
}

/// What is done of a worker none of whose background processes moves.
pub(crate) enum Remedy<'a> {
    /// This reader, beneath this shell, is ended.
    End(&'a Background, u32),
    /// A reader was ended within the bound: its tree has until then to move.
    Wait,
    /// The watch's to see to.
    Watch,
}

/// The remedy at `now` for `stuck`, every background process of a worker,
/// `ended` the readers ended for it before: the watch, unless each tree is
/// one line of processes down to a reader that waits on an open stdin. A
/// tree whose reader was ended before is not freed twice: it goes to the
/// watch `bound` ms after.
pub(crate) fn remedy<'a>(stuck: &'a [Background], ended: &[ReaderEnded], bound: i64, now: i64) -> Remedy<'a> {
    let beneath = |pid: u32| stuck.iter().filter(move |b| b.ppid == pid);
    let mut last = None;
    let mut next = None;
    for leaf in stuck.iter().filter(|b| beneath(b.pid).next().is_none()) {
        let mut top = leaf;
        while let Some(up) = stuck.iter().find(|b| b.pid == top.ppid) {
            if beneath(up.pid).count() > 1 {
                return Remedy::Watch;
            }
            top = up;
        }
        if !leaf.stdin_open || !reads_stdin(&leaf.command) {
            return Remedy::Watch;
        }
        match ended.iter().rfind(|e| e.shell == top.pid) {
            Some(e) => last = last.max(Some(e.at)),
            None => next = next.or(Some((leaf, top.pid))),
        }
    }
    match (next, last) {
        (Some((leaf, shell)), _) => Remedy::End(leaf, shell),
        (None, Some(at)) if now - at < bound => Remedy::Wait,
        _ => Remedy::Watch,
    }
}

/// Whether `command`, as `ps` shows it, reads its standard input and no
/// file: a `cat`, `tail` or `grep` that names none, or a `python -`. One
/// it cannot tell of (a long option, a `tail -f`, a `grep -r`) is none.
pub fn reads_stdin(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_lowercase();
    let args: Vec<&str> = words.filter(|w| !w.starts_with("--color")).collect();
    if let Some(version) = program.strip_prefix("python") {
        let script = args.iter().position(|a| *a == "-" || !a.starts_with('-'));
        return version.chars().all(|c| c.is_ascii_digit() || c == '.')
            && script.is_some_and(|i| args[i] == "-" && !args[..i].iter().any(|a| a.contains(['c', 'm'])));
    }
    // Its options that take a value, and those that make it read no stdin or never end.
    let (valued, other) = match program.as_str() {
        "cat" => ("", ""),
        "tail" => ("bcn", "fFr"),
        "grep" | "egrep" | "fgrep" => ("ABCDdefm", "rR"),
        _ => return false,
    };
    let Some((flags, operands)) = parsed(&args, valued) else { return false };
    let mut files = operands.iter();
    // A grep's first operand is its pattern, unless an option gives it.
    let pattern = !program.ends_with("grep") || flags.contains(['e', 'f']) || files.next().is_some();
    pattern && !flags.contains(|c| other.contains(c)) && files.all(|f| *f == "-")
}

/// The short options of `args`, and its operands: an option of `valued`
/// takes the rest of its word, or the next, as its value. `None`: it has a
/// long option, whose value cannot be told from an operand.
fn parsed<'a>(args: &[&'a str], valued: &str) -> Option<(String, Vec<&'a str>)> {
    let (mut flags, mut operands) = (String::new(), Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-') {
            None | Some("") => operands.push(*arg),
            Some(long) if long.starts_with('-') => return None,
            Some(short) => {
                let value = short.find(|c| valued.contains(c));
                flags.push_str(value.map_or(short, |i| &short[..=i]));
                if value.is_some_and(|i| i + 1 == short.len()) {
                    args.next();
                }
            }
        }
    }
    Some((flags, operands))
}
