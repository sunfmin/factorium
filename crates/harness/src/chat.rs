//! A chat session of a harness: one a person talks to, run in a terminal as
//! his own sessions in its directory run, and typed at from elsewhere too.
//! Its session is named by its id from its start, fresh or resumed, so its
//! turn, the prompts it took and what it said are read from that one file
//! and no other session's in the same directory. Only Claude Code runs one:
//! its module answers for it.
//!
//! What any session run in a directory says to its user is read from its
//! file too, a piece at a time, by the same reader ([`Turns`]): each turn's
//! prompt, whether the owner chat typed it, its final message once it ended,
//! and each question it asks.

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

/// A prompt the owner chat gave a session's terminal: its text, and the
/// time (epoch seconds) from which a line taking it is its.
#[derive(Debug, Clone, Copy)]
pub struct Given<'a> {
    pub text: &'a str,
    pub since: u64,
}

impl<'a> Given<'a> {
    /// The prompt `text` given at `ms` (epoch milliseconds): a line taking it
    /// may carry a time up to a second before, as a session writes seconds
    /// and the outbox milliseconds.
    pub fn at_ms(text: &'a str, ms: i64) -> Given<'a> {
        Given { text, since: (ms / 1000).saturating_sub(1).max(0) as u64 }
    }
}

/// One turn of a session, as far as the piece of its file read holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTurn {
    /// What its user typed to start it; `None`: it started before the piece.
    pub prompt: Option<String>,
    /// Whether the owner chat typed it: its prompt, or one queued into it,
    /// is one the owner chat gave.
    pub by_chat: bool,
    /// Its own text, each message a paragraph; a subagent's is not its own.
    /// Once it ended with its final message, that message's alone.
    pub text: String,
    /// How it ended; `None` while it runs.
    pub ended: Option<Ending>,
    /// Each question it asked its user.
    pub asked: Vec<Asking>,
    /// Tokens read (cached ones among them) and written.
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// With its final message: its id, and when (epoch seconds) its last
    /// line was written.
    Final { id: String, at: u64 },
    /// Its user stopped it.
    Stopped,
}

/// A question call a turn made (Claude Code's AskUserQuestion): its id, its
/// questions, and when (epoch seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking {
    pub id: String,
    pub questions: Vec<Question>,
    pub at: u64,
}

/// One question it asks: its header, its text, each option's label and
/// description, and whether more than one may be chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Question {
    pub header: String,
    pub question: String,
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

/// The turns a piece of a session's file holds, and how many of its bytes
/// are read for good: whole lines only, short of a final message not yet
/// whole, so that the next read starts there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Turns {
    pub turns: Vec<SessionTurn>,
    pub read: usize,
}
