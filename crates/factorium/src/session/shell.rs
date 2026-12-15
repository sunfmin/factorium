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
