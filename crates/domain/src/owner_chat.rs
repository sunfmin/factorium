//! The owner chat: the owner's Feishu messages that quote no card, each
//! chat's typed, one turn at a time, into one interactive session in
//! `owner_chat_dir`, in a terminal of its own, resumed until he says
//! [`FRESH`]. What waits for a turn, the turn running, the session and
//! terminal each chat continues and what each turn took are kept here;
//! opening the terminal, typing and replying are the effect crate's
//! `owner_chat`.

use std::collections::BTreeMap;

use factum_core::{Aggregate, Uuid};
use serde::{Deserialize, Serialize};

use crate::command;
use crate::watch::Found;

/// What the owner says to start a fresh session.
pub const FRESH: &str = "/new";

/// One of the owner's messages: its id, its text and when he sent it (ms).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub id: String,
    pub text: String,
    pub at: i64,
}

impl Said {
    /// Whether it asks for a fresh session.
    pub fn fresh(&self) -> bool {
        self.text.trim() == FRESH
    }
}

/// A turn running: the messages it was given, since when.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub given: Vec<Said>,
    pub started: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_awake: Option<i64>,
}

/// One Feishu chat: the session it continues, the terminal that session
/// runs in, the messages waiting for its next turn, in order, and its turn
/// running.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub session: Option<String>,
    pub terminal: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
    pub waiting: Vec<Said>,
    pub turn: Option<Turn>,
}

/// What a turn took, as it ended: when, its time (ms) and its tokens, read
/// (cached counted) and written; none when it gave no answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Took {
    pub at: i64,
    pub ms: u64,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
}

/// A turn that failed, until one goes well: when, and why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub at: i64,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chats {
    /// Each chat, by its Feishu chat_id.
    pub chats: BTreeMap<String, Chat>,
    /// What each turn took, oldest first.
    pub took: Vec<Took>,
    pub failed: Option<Failed>,
}

/// What the turns ended in `since..` took together: how many, their time
/// (ms) and their tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sum {
    pub turns: u64,
    pub ms: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

impl Chats {
    /// What the turns ended since `since` (ms) took.
    pub fn since(&self, since: i64) -> Sum {
        self.took.iter().filter(|t| t.at >= since).fold(Sum::default(), |s, t| Sum {
            turns: s.turns + 1,
            ms: s.ms + t.ms,
            tokens_in: s.tokens_in + t.tokens_in.unwrap_or(0),
            tokens_out: s.tokens_out + t.tokens_out.unwrap_or(0),
        })
    }

    /// Whether a message `id` is known: waiting, or given to a turn running.
    fn holds(&self, id: &str) -> bool {
        let given = |c: &Chat| c.turn.iter().flat_map(|t| &t.given).any(|s| s.id == id);
        self.chats.values().any(|c| c.waiting.iter().any(|s| s.id == id) || given(c))
    }
}

/// What the next turn of a chat whose messages `waiting` wait takes: the
/// [`FRESH`] ones first in line, which drop its session, and the messages
/// after them up to the next [`FRESH`], in order.
pub fn next(waiting: &[Said]) -> (Vec<Said>, Vec<Said>) {
    let fresh: Vec<Said> = waiting.iter().take_while(|s| s.fresh()).cloned().collect();
    let given = waiting[fresh.len()..].iter().take_while(|s| !s.fresh()).cloned().collect();
    (fresh, given)
}

/// The prompt of a turn given `given`: one message's text alone; several,
/// each with its time on the host's clock, `offset` seconds ahead of UTC.
pub fn prompt(given: &[Said], offset: i64) -> String {
    match given {
        [one] => one.text.trim().to_string(),
        many => {
            let each = many.iter().map(|s| format!("[{}] {}", crate::when::local(s.at, offset), s.text.trim()));
            each.collect::<Vec<_>>().join("\n\n")
        }
    }
}

/// `text` in parts of at most `max` bytes, split between lines where it can be.
pub fn parts(text: &str, max: usize) -> Vec<String> {
    let mut parts = vec![String::new()];
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while !rest.is_empty() {
            let last = parts.last_mut().expect("one part at least");
            let room = max - last.len();
            if rest.len() <= room {
                last.push_str(rest);
                break;
            }
            if !last.is_empty() {
                parts.push(String::new());
                continue;
            }
            let cut = (1..=room).rev().find(|i| rest.is_char_boundary(*i)).unwrap_or(rest.len());
            last.push_str(&rest[..cut]);
            rest = &rest[cut..];
        }
    }
    parts.into_iter().map(|p| p.trim_end().to_string()).filter(|p| !p.is_empty()).collect()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ChatEvent {
    /// A message waits for a turn.
    Kept(Keep),
    /// A turn of `chat` started at `at`, given `given`; the [`FRESH`]
    /// messages `fresh` before them dropped its session.
    Started {
        chat: String,
        fresh: Vec<Said>,
        given: Vec<Said>,
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// The turn of `chat` ended, what it took, and the session it continues
    /// from now (none: as it was); `failed`, why it failed.
    Ended { chat: String, session: Option<String>, took: Took, failed: Option<String> },
    /// A chat's session runs in a terminal now.
    Opened(Open),
    /// A chat's terminal is gone.
    Closed(ChatRef),
}

pub struct OwnerChat;

impl Aggregate for OwnerChat {
    const NAME: &'static str = "owner_chat";
    type State = Chats;
    type Event = ChatEvent;

    fn evolve(s: &mut Chats, event: ChatEvent) {
        match event {
            ChatEvent::Kept(Keep { chat, said }) => s.chats.entry(chat).or_default().waiting.push(said),
            ChatEvent::Started { chat, fresh, given, at, awake_at } => {
                let c = s.chats.entry(chat).or_default();
                c.waiting.drain(..fresh.len() + given.len());
                if !fresh.is_empty() {
                    (c.session, c.terminal) = (None, None);
                }
                c.turn = (!given.is_empty()).then_some(Turn { given, started: at, started_awake: awake_at });
            }
            ChatEvent::Ended { chat, session, took, failed } => {
                let c = s.chats.entry(chat).or_default();
                c.turn = None;
                c.session = session.or(c.session.take());
                s.took.push(took);
                s.failed = failed.map(|why| Failed { at: took.at, why });
            }
            ChatEvent::Opened(Open { chat, terminal, session, backend }) => {
                let c = s.chats.entry(chat).or_default();
                (c.terminal, c.session, c.backend) = (Some(terminal), Some(session), backend);
            }
            ChatEvent::Closed(ChatRef { chat, .. }) => {
                let c = s.chats.entry(chat).or_default();
                (c.terminal, c.backend) = (None, None);
            }
        }
    }
}

/// The id of the host's one record of the owner chat.
pub fn owner_chat_id() -> Uuid {
    crate::id("owner_chat")
}

/// Message `said` of chat `chat`, to wait for a turn: the command's params and the event alike.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Keep {
    pub chat: String,
    pub said: Said,
}

command!(KeepSaid, "owner_chat.keep", OwnerChat, Keep, |_p| owner_chat_id(), |s, p, now| {
    crate::only(!s.holds(&p.said.id), ChatEvent::Kept(p.clone()))
});

/// Chat `chat`, named by its id (`StartTurn` and `CloseChat`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatRef {
    pub chat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

command!(StartTurn, "owner_chat.start", OwnerChat, ChatRef, |_p| owner_chat_id(), |s, p, now| {
    let Some(c) = s.chats.get(&p.chat).filter(|c| c.turn.is_none() && !c.waiting.is_empty()) else {
        return Ok(Vec::new());
    };
    let (fresh, given) = next(&c.waiting);
    Ok(vec![ChatEvent::Started { chat: p.chat.clone(), fresh, given, at: now.0, awake_at: p.awake }])
});

/// The turn of chat `chat` ended: what it took and why it failed, if it did.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct End {
    pub chat: String,
    pub ms: u64,
    pub tokens: Option<(u64, u64)>,
    pub failed: Option<String>,
}

command!(EndTurn, "owner_chat.end", OwnerChat, End, |_p| owner_chat_id(), |s, p, now| {
    let running = s.chats.get(&p.chat).is_some_and(|c| c.turn.is_some());
    let (tokens_in, tokens_out) = (p.tokens.map(|t| t.0), p.tokens.map(|t| t.1));
    let took = Took { at: now.0, ms: p.ms, tokens_in, tokens_out };
    let (chat, failed) = (p.chat.clone(), p.failed.clone());
    crate::only(running, ChatEvent::Ended { chat, session: None, took, failed })
});

/// Chat `chat`'s session `session`, opened in terminal `terminal`: the command's params and the event alike.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Open {
    pub chat: String,
    pub terminal: String,
    pub session: String,
    #[serde(default)]
    pub backend: Option<String>,
}

command!(OpenChat, "owner_chat.open", OwnerChat, Open, |_p| owner_chat_id(), |s, p, now| {
    Ok(vec![ChatEvent::Opened(p.clone())])
});

command!(CloseChat, "owner_chat.close", OwnerChat, ChatRef, |_p| owner_chat_id(), |s, p, now| {
    let open = s.chats.get(&p.chat).is_some_and(|c| c.terminal.is_some());
    crate::only(open, ChatEvent::Closed(p.clone()))
});

/// Doctor's finding of the owner chat's last turn, `failed`, until one goes well.
pub fn finding(failed: &Failed, now: i64) -> Found {
    let (min, why) = (crate::when::minutes(now - failed.at), &failed.why);
    Found::new(
        "owner_chat".into(),
        format!("the owner chat's last turn failed {min} min ago, and he was told: {why}"),
        "do what its error says (the account: `stablehand status`; the directory: the setting `owner_chat_dir`); \
         the next turn that goes well clears this",
    )
}
