//! The commands a shell line runs, as the guard reads them: what a quote
//! holds stays in its word, and a heredoc's body is data, so only what the
//! shell would run is judged.

use std::mem::take;

/// A stretch of shell code being read: what closes it (a substitution's or a
/// subshell's `)`, a backtick; the line's own: nothing), whether a double
/// quote is open in it, and the words of its command so far.
#[derive(Default)]
struct Frame {
    close: Option<char>,
    double: bool,
    words: Vec<String>,
    /// The word being read, begun by a char, a quote or a substitution: `""`
    /// and `$(…)` are words, as the command gets them.
    word: Option<String>,
}

impl Frame {
    fn word(&mut self) -> &mut String {
        self.word.get_or_insert_default()
    }

    fn word_end(&mut self) {
        self.words.extend(self.word.take());
    }

    /// Its command ends: `done` gets it, if it has any words.
    fn end(&mut self, done: &mut Vec<Vec<String>>) {
        self.word_end();
        if !self.words.is_empty() {
            done.push(take(&mut self.words));
        }
    }
}

/// Each command the shell `line` runs, as its words: the line split at `;`,
/// `&`, `|`, `(`, `)`, newlines, backticks and `$(` outside quotes, and the
/// commands of a substitution inside double quotes too. What quotes hold is
/// kept in its word, a substitution is nothing in its own, a `#` comment and a heredoc's body are left out.
pub(super) fn commands(line: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = line.chars().collect();
    let mut done = Vec::new();
    let mut frames = vec![Frame::default()];
    let open = |close| Frame { close: Some(close), ..Frame::default() };
    // The heredocs whose bodies start at the next newline: each delimiter,
    // and whether its body's lines lose their leading tabs (`<<-`).
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while let Some(f) = frames.last_mut().filter(|_| i < chars.len()) {
        let (c, next) = (chars[i], chars.get(i + 1).copied());
        match (f.double, c) {
            (_, '\\') => {
                // An escaped char is a char of its word; an escaped newline joins the lines.
                if let Some(n) = next.filter(|n| *n != '\n') {
                    f.word().push(n);
                }
                i += 1;
            }
            (true, '"') => f.double = false,
            (_, '$') if next == Some('(') => {
                f.word();
                frames.push(open(')'));
                i += 1;
            }
            (false, c) if f.close == Some(c) => {
                f.end(&mut done);
                frames.pop();
            }
            (_, '`') => {
                f.word();
                frames.push(open('`'));
            }
            (true, _) => f.word().push(c),
            (false, '"') => {
                f.word();
                f.double = true;
            }
            (false, '\'') => {
                let end = chars[i + 1..].iter().position(|&q| q == '\'').map_or(chars.len(), |p| i + 1 + p);
                f.word().extend(&chars[i + 1..end]);
                i = end;
            }
            (false, '#') if f.word.is_none() => {
                i = chars[i..].iter().position(|&n| n == '\n').map_or(chars.len(), |p| i + p) - 1;
            }
            (false, '<') if next == Some('<') && chars.get(i + 2) != Some(&'<') => {
                i = heredoc(&chars, i + 2, &mut heredocs) - 1;
            }
            (false, '(') => frames.push(open(')')),
            (false, '\n') => {
                f.end(&mut done);
                for (delimiter, tabs) in heredocs.drain(..) {
                    // The body's lines, up to and with the one that is its delimiter.
                    while i < chars.len() {
                        let start = i + 1;
                        i = chars[start..].iter().position(|&n| n == '\n').map_or(chars.len(), |p| start + p);
                        let body: String = chars[start.min(i)..i].iter().collect();
                        if (if tabs { body.trim_start_matches('\t') } else { &body }) == delimiter {
                            break;
                        }
                    }
                }
            }
            (false, ';' | '&' | '|' | ')') => f.end(&mut done),
            (false, ' ' | '\t') => f.word_end(),
            (false, _) => f.word().push(c),
        }
        i += 1;
    }
    // What the line leaves open ends with it, the innermost first.
    while let Some(mut f) = frames.pop() {
        f.end(&mut done);
    }
    done
}

/// Reads the heredoc whose `<<` ends before `chars[i]`: notes its delimiter
/// in `heredocs`, and answers where its word ends.
fn heredoc(chars: &[char], mut i: usize, heredocs: &mut Vec<(String, bool)>) -> usize {
    let tabs = chars.get(i) == Some(&'-');
    i += usize::from(tabs);
    while chars.get(i).is_some_and(|c| *c == ' ' || *c == '\t') {
        i += 1;
    }
    let mut delimiter = String::new();
    while let Some(&c) = chars.get(i) {
        match c {
            '\'' | '"' | '\\' => {}
            c if c.is_whitespace() || ";&|()<>".contains(c) => break,
            c => delimiter.push(c),
        }
        i += 1;
    }
    heredocs.push((delimiter, tabs));
    i
}

/// The words of `command` from the one it runs: past variable assignments
/// and the words that run the next one (`env`, `then`, `do`, …), a word that
/// may expand to nothing (a substitution), and the
/// options of `env` and `xargs`.
pub(super) fn run(command: &[String]) -> &[String] {
    let takes_options = command.first().is_some_and(|w| w == "env" || w == "xargs");
    let skipped = command
        .iter()
        .take_while(|w| {
            let assigns = w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && !n.starts_with('-'));
            let runs_next = ["env", "exec", "command", "nohup", "time", "nice", "xargs"].contains(&w.as_str())
                || ["if", "then", "elif", "else", "while", "until", "do", "!", "{"].contains(&w.as_str());
            assigns || runs_next || w.is_empty() || (w.starts_with('-') && takes_options)
        })
        .count();
    &command[skipped..]
}

/// Why the guard refuses a CPU hog, and what to do instead.
pub(super) const HOG_WHY: &str = "a session does not load the shared host on purpose (`yes > /dev/null`, \
     `stress`/`stress-ng`, or a script that starts them): every gate and the heavy queue share its cores, \
     and a hog that never finds room stalls the queue for everyone. To reproduce a flake, run the test N \
     times on the host as it is, through `factorium worker exclusive -- <command>`, and make the test \
     judge a settled state rather than a deadline";

/// Whether `words` (from the word it runs, [`run`]) starts a CPU hog on purpose,
/// reading each script it runs (3 deep), by a path relative to the guard's directory.
pub(super) fn hog_starts(words: &[String]) -> bool {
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
                commands(&args[at]).iter().any(|c| depth > 0 && hog(run(c), depth))
            }
            Some(at) => depth > 0 && script(&args[at], depth),
            None => false,
        },
        _ => first.contains('/') && depth > 0 && script(first, depth),
    }
}

/// Whether the script at `path` starts a hog: a file over 256 KiB (a program, not a script) or not text is none.
fn script(path: &str, depth: u8) -> bool {
    let short = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024);
    short && std::fs::read_to_string(path).is_ok_and(|text| commands(&text).iter().any(|c| hog(run(c), depth)))
}
