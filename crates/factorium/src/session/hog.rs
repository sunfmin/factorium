//! A CPU hog started on purpose, as the guard reads it: `yes` with its
//! output thrown away, `stress`/`stress-ng`, or a script that holds one.
//! Every session shares the host's cores with the gates and the heavy queue;
//! on one night of 2026-12 two workers loaded it to reproduce a flake and
//! starved every gate for 25 and 49 min
//! (heavy entries 01a265a0, 01a2666e).

use super::shell;

/// Why the guard refuses a hog, and what to do instead.
pub(super) const WHY: &str = "a session does not load the shared host on purpose (`yes > /dev/null`, \
     `stress`/`stress-ng`, or a script that starts them): every gate and the heavy queue share its cores, \
     and a hog that never finds room stalls the queue for everyone. To reproduce a flake, run the test N \
     times on the host as it is, through `factorium worker exclusive -- <command>`, and make the test \
     judge a settled state rather than a deadline";

/// Whether the command `words` (from the word it runs, [`shell::run`])
/// starts a CPU hog on purpose, reading each script it runs (3 deep), by a
/// path relative to the guard's directory (the session's).
pub(super) fn starts(words: &[String]) -> bool {
    hog(words, 3)
}

fn hog(words: &[String], depth: u8) -> bool {
    let Some((first, args)) = words.split_first() else { return false };
    let depth = depth.saturating_sub(1);
    match first.rsplit('/').next().unwrap_or(first) {
        // Standard output to /dev/null (`>/dev/null`, `1> /dev/null` …), never `2>/dev/null`.
        "yes" => args
            .join(" ")
            .replace("> ", ">")
            .split(' ')
            .any(|w| w.trim_start_matches('1').starts_with('>') && w.trim_start_matches(['1', '>']) == "/dev/null"),
        "stress" | "stress-ng" => true,
        // `-c line` (`-ec`, `-lc` …), or a script: the first word past the options.
        "sh" | "bash" | "zsh" | "dash" | "ksh" => match args.iter().position(|w| !w.starts_with(['-', '+'])) {
            Some(at) if args[..at].iter().any(|o| !o.starts_with("--") && o.starts_with('-') && o.contains('c')) => {
                shell::commands(&args[at]).iter().any(|c| depth > 0 && hog(shell::run(c), depth))
            }
            Some(at) => depth > 0 && script(&args[at], depth),
            None => false,
        },
        _ => first.contains('/') && depth > 0 && script(first, depth),
    }
}

/// Whether the script at `path` starts a hog: a file over 256 KiB (a
/// program, not a script) or not text is none.
fn script(path: &str, depth: u8) -> bool {
    let short = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024);
    short
        && std::fs::read_to_string(path)
            .is_ok_and(|text| shell::commands(&text).iter().any(|c| hog(shell::run(c), depth)))
}
