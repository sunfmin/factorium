//! A CPU hog started on purpose, as the guard reads it: `yes` with its
//! output thrown away, `stress`/`stress-ng`, or a script that holds one.
//! Every session shares the host's cores with the gates and the heavy queue;
//! on one night of 2026-12 two workers loaded it to reproduce a flake and
//! starved every gate for 25 and 49 min
//! (heavy entries 01a265a0, 01a2666e).

use std::path::Path;

use super::shell;

/// Why the guard refuses a hog, and what to do instead.
pub(super) const WHY: &str = "a session does not load the shared host on purpose (`yes > /dev/null`, \
     `stress`/`stress-ng`, or a script that starts them): every gate and the heavy queue share its cores, \
     and a hog that never finds room stalls the queue for everyone. To reproduce a flake, run the test N \
     times on the host as it is, through `factorium worker exclusive -- <command>`, and make the test \
     judge a settled state rather than a deadline";

/// How deep the guard follows scripts that run scripts.
const DEPTH: u8 = 3;

/// A script the guard reads is at most this long; a longer file is a program, not a script.
const SCRIPT_BYTES: u64 = 256 * 1024;

/// Whether the command `words` (from the word it runs, [`shell::run`])
/// starts a CPU hog on purpose, reading each script it runs, by a path
/// relative to the guard's directory (the session's).
pub(super) fn starts(words: &[String]) -> bool {
    hog(words, DEPTH)
}

fn hog(words: &[String], depth: u8) -> bool {
    let Some((first, args)) = words.split_first() else { return false };
    match first.rsplit('/').next().unwrap_or(first) {
        "yes" => discards(args),
        "stress" | "stress-ng" => true,
        "sh" | "bash" | "zsh" | "dash" | "ksh" if depth > 0 => {
            // `-c line` (`-ec`, `-lc` …), or a script: the first word past the options.
            let mut args = args.iter();
            while let Some(w) = args.next() {
                match w.strip_prefix('-') {
                    Some(o) if !o.starts_with('-') && o.contains('c') => {
                        return args.next().is_some_and(|line| in_line(line, depth - 1));
                    }
                    Some(_) => {}
                    None if w.starts_with('+') => {}
                    None => return script(w, depth - 1),
                }
            }
            false
        }
        _ if first.contains('/') && depth > 0 => script(first, depth - 1),
        _ => false,
    }
}

/// Whether the shell `line` starts a hog in any of its commands.
fn in_line(line: &str, depth: u8) -> bool {
    shell::commands(line).iter().any(|c| hog(shell::run(c), depth))
}

/// Whether the script at `path` starts a hog: a file it cannot read as text is none.
fn script(path: &str, depth: u8) -> bool {
    let path = Path::new(path);
    let short = path.metadata().is_ok_and(|m| m.is_file() && m.len() <= SCRIPT_BYTES);
    short && std::fs::read_to_string(path).is_ok_and(|text| in_line(&text, depth))
}

/// Whether `args` send the standard output to `/dev/null`: `>/dev/null`,
/// `1> /dev/null`, `>>/dev/null` …, never `2>/dev/null`.
fn discards(args: &[String]) -> bool {
    args.iter().enumerate().any(|(i, w)| {
        let to = w.strip_prefix('1').unwrap_or(w).trim_start_matches('>');
        let redirects = w.strip_prefix('1').unwrap_or(w).starts_with('>');
        redirects && (to == "/dev/null" || (to.is_empty() && args.get(i + 1).is_some_and(|f| f == "/dev/null")))
    })
}
