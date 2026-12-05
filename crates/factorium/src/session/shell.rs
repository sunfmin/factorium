//! The commands a shell line runs, as the guard reads them: what a quote
//! holds stays in its word, and a heredoc's body is data, so only what the
//! shell would run is judged.

/// What the reader is inside of.
#[derive(Clone, Copy)]
enum In {
    /// Shell code; closed by the char given, if it is a substitution or a subshell.
    Code(Option<char>),
    /// A double-quoted word, where only `$(…)` and backticks run code.
    Double,
}

/// Each command the shell `line` runs, as its words: the line split at `;`,
/// `&`, `|`, `(`, `)`, newlines, backticks and `$(` outside quotes, and the
/// commands of a substitution inside double quotes too. What quotes hold is
/// kept in its word, a `#` comment and a heredoc's body are left out.
pub(super) fn commands(line: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = line.chars().collect();
    let mut read = Read::default();
    let mut stack = vec![In::Code(None)];
    // The heredocs whose bodies start at the next newline: each delimiter,
    // and whether its body's lines lose their leading tabs (`<<-`).
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (c, next) = (chars[i], chars.get(i + 1).copied());
        let here = *stack.last().unwrap_or(&In::Code(None));
        match (here, c) {
            (_, '\\') => {
                // An escaped char is a char of its word; an escaped newline joins the lines.
                if let Some(n) = next.filter(|n| *n != '\n') {
                    read.word.push(n);
                }
                i += 1;
            }
            (In::Double, '"') => _ = stack.pop(),
            (_, '$') if next == Some('(') => {
                read.open();
                stack.push(In::Code(Some(')')));
                i += 1;
            }
            (In::Code(Some('`')), '`') | (In::Code(Some(')')), ')') => {
                read.close();
                stack.pop();
            }
            (_, '`') => {
                read.open();
                stack.push(In::Code(Some('`')));
            }
            (In::Double, _) => read.word.push(c),
            (In::Code(_), '"') => stack.push(In::Double),
            (In::Code(_), '\'') => {
                let end = chars[i + 1..].iter().position(|&q| q == '\'').map_or(chars.len(), |p| i + 1 + p);
                read.word.extend(&chars[i + 1..end]);
                i = end;
            }
            (In::Code(_), '#') if read.word.is_empty() => {
                i = chars[i..].iter().position(|&n| n == '\n').map_or(chars.len(), |p| i + p) - 1;
            }
            (In::Code(_), '<') if next == Some('<') && chars.get(i + 2) != Some(&'<') => {
                i = heredoc(&chars, i + 2, &mut heredocs) - 1;
            }
            (In::Code(_), '(') => {
                read.open();
                stack.push(In::Code(Some(')')));
            }
            (In::Code(_), '\n') => {
                read.end();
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
            (In::Code(_), ';' | '&' | '|' | ')') => read.end(),
            (In::Code(_), ' ' | '\t') => read.word_end(),
            (In::Code(_), _) => read.word.push(c),
        }
        i += 1;
    }
    while !read.outer.is_empty() {
        read.close();
    }
    read.end();
    read.done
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

/// The commands read so far, and the one being read.
#[derive(Default)]
struct Read {
    done: Vec<Vec<String>>,
    words: Vec<String>,
    word: String,
    /// The commands a substitution or subshell is inside of, innermost last.
    outer: Vec<(Vec<String>, String)>,
}

impl Read {
    fn word_end(&mut self) {
        if !self.word.is_empty() {
            self.words.push(std::mem::take(&mut self.word));
        }
    }

    fn end(&mut self) {
        self.word_end();
        if !self.words.is_empty() {
            self.done.push(std::mem::take(&mut self.words));
        }
    }

    /// A substitution or subshell starts: the command it is inside of waits.
    fn open(&mut self) {
        let outer = (std::mem::take(&mut self.words), std::mem::take(&mut self.word));
        self.outer.push(outer);
    }

    /// It ends: its command is read, and the one it was inside of goes on.
    fn close(&mut self) {
        self.end();
        if let Some((words, word)) = self.outer.pop() {
            (self.words, self.word) = (words, word);
        }
    }
}
