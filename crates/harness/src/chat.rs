//! A chat session of a harness: one a person talks to, run in a terminal as
//! his own sessions in its directory run, and typed at from elsewhere too.
//! Its session is named by its id from its start, fresh or resumed, so its
//! turn, the prompts it took and what it said are read from that one file
//! and no other session's in the same directory. Only Claude Code runs one.

use std::io::Write;

use crate::harness::claude_code;
use crate::{Harness, Home, Turn};

/// One chat session's start.
#[derive(Debug, Clone)]
pub struct Chat<'a> {
    /// The launch command, as the kit holds it.
    pub command: &'a str,
    pub model: Option<&'a str>,
    /// The directory it runs in.
    pub dir: &'a str,
    /// The PATH it runs with.
    pub path: &'a str,
    /// The secrets file the line reads first and removes (`secrets_file`).
    pub secrets: Option<&'a str>,
    /// Its session's id: resumed, if `resume`, else a fresh session under it.
    pub session: &'a str,
    pub resume: bool,
}

/// What a chat session said in the turn one prompt started, so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chatted {
    /// Its own text, each message a paragraph; a subagent's is not its own.
    /// Once the turn ended, its final message's alone.
    pub text: String,
    /// Tokens read (cached ones among them) and written.
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Whether the turn ended.
    pub ended: bool,
}

impl Harness {
    /// The line a terminal runs for the chat session `chat`; `None`: it runs none.
    pub fn chat_line(self, chat: &Chat) -> Option<String> {
        (self == Harness::ClaudeCode).then(|| claude_code::chat_line(chat))
    }

    /// The turn chat session `session`, its files under `home`, is in.
    /// `None`: its file is not there, or records no turn.
    pub fn chat_turn(self, home: &Home, session: &str) -> Option<Turn> {
        claude_code::chat_turn(&self.chat_text(home, session)?)
    }

    /// Whether chat session `session` took `said` from its user at or after
    /// `since` (epoch seconds). `None`: its file is not there.
    pub fn chat_prompted(self, home: &Home, session: &str, said: &str, since: u64) -> Option<bool> {
        self.chat_text(home, session).map(|text| claude_code::took(&text, said, since))
    }

    /// What chat session `session` said in the turn `said`, taken at or
    /// after `since` (epoch seconds), started. `None`: it did not take it.
    pub fn chatted(self, home: &Home, session: &str, said: &str, since: u64) -> Option<Chatted> {
        claude_code::chatted(&self.chat_text(home, session)?, said, since)
    }

    /// A stand-in chat session `session` run in `cwd` takes `said`, if any,
    /// at `at` (epoch seconds), and says `answer`, if any, its turn ended if
    /// `ended`: the lines its file under `home` gains.
    pub fn chat_stand_in(
        self,
        home: &Home,
        (cwd, session): (&str, &str),
        said: Option<&str>,
        answer: Option<&str>,
        ended: bool,
        at: u64,
    ) -> std::io::Result<()> {
        let file = claude_code::stand_in_file(home.path(), cwd, session);
        std::fs::create_dir_all(file.parent().expect("a parent"))?;
        let mut f = std::fs::File::options().create(true).append(true).open(file)?;
        f.write_all(claude_code::chat_stand_in(cwd, said, answer, ended, at).as_bytes())
    }

    fn chat_text(self, home: &Home, session: &str) -> Option<String> {
        (self == Harness::ClaudeCode).then(|| claude_code::session_text(home.path(), session)).flatten()
    }
}
