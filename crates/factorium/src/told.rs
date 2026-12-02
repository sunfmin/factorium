//! What the sessions run in `owner_chat_dir` say to the owner (ADR 0045), told him on Feishu:
//! each tick reads what their files gained since it last read them, and queues, as a tell, each
//! turn's final message once it ended and each question asked. A turn the owner chat typed
//! itself is replied by the owner chat instead, and a turn interrupted says nothing. How far
//! each file is read is kept in [`crate::data::Data::told`], from the first tick that reads
//! them: what was written before that is never sent. The tells are sent as every notice is
//! ([`crate::notices`]); each is keyed by its session and its message, or its call, so a file
//! read again sends nothing twice.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use factorium_domain::notice::{self, Tell};
use factorium_domain::outbox::{Outboxes, Sender, outbox_id};
use factorium_domain::owner_chat::{self, Chats, OwnerChat};
use factorium_domain::settings::{Settings, Text};
use factorium_harness::{Harness, Question, Spoke};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Answer, App, fail};

/// The sessions run in `owner_chat_dir` that are read are Claude Code's: the owner's own, and
/// the owner chat's. Claude Code keeps one home, whatever account a session is on.
const ON: Harness = Harness::ClaudeCode;

/// How far the tick read the session files, and since when it reads them (ms).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Marks {
    since: i64,
    files: BTreeMap<String, Mark>,
}

/// How far one file is read: its bytes read for good, and whether the turn running there is
/// one the owner chat typed.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
struct Mark {
    read: u64,
    chat: bool,
}

impl App {
    /// What the sessions run in `owner_chat_dir` said to the owner since the last tick, queued
    /// as tells; nothing while `feishu_owner` or `owner_chat_dir` is unset, and the marks
    /// dropped then, so that the next start sends nothing written before it.
    pub(crate) async fn read_told(&self, settings: &Settings) -> Answer<Vec<Value>> {
        let path = self.data().told();
        let (Some(_), Some(dir)) = (settings.text(Text::FeishuOwner), settings.text(Text::OwnerChatDir)) else {
            let _ = std::fs::remove_file(&path);
            return Ok(Vec::new());
        };
        let files = ON.session_files(&self.session_home(ON, None), dir);
        let Some(mut marks) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Marks>(&b).ok()) else {
            let at = |f: &Path| std::fs::metadata(f).map_or(0, |m| m.len());
            let files = files.iter().map(|f| (f.to_string_lossy().into_owned(), Mark { read: at(f), chat: false }));
            let marks = Marks { since: self.now(), files: files.collect() };
            write(&path, &marks)?;
            return Ok(vec![json!({ "told": "started", "files": marks.files.len() })]);
        };
        let chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        let (mut parts, mut did) = (Vec::new(), Vec::new());
        for file in &files {
            let key = file.to_string_lossy().into_owned();
            let mut mark = marks.files.get(&key).copied().unwrap_or_default();
            let Some(text) = unread(file, &mut mark) else { continue };
            let Some(read) = ON.spoke(&text) else { continue };
            let session = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            for s in read.spoke {
                let (id, text, question, at) = match s {
                    Spoke::Prompted { text, at } => {
                        mark.chat = self.chat_typed(&chats, &session, &text, at).await?;
                        continue;
                    }
                    Spoke::Ended { id, text, at } => (id, text, false, at),
                    Spoke::Asked { id, questions, at } => (id, asked(&questions), true, at),
                };
                if mark.chat || (at as i64) * 1000 < marks.since {
                    continue;
                }
                let id = format!("{session}/{id}");
                let texts = owner_chat::parts(&text, crate::owner_chat::REPLY_BYTES);
                let of = texts.len();
                for (part, text) in texts.into_iter().enumerate() {
                    let tell = Tell { session: session.clone(), text, question, part, of };
                    parts.push((notice::tell_key(&id, part), tell));
                }
                if of > 0 {
                    did.push(json!({ "told": id, "question": question, "parts": of }));
                }
            }
            mark.read += read.read as u64;
            marks.files.insert(key, mark);
        }
        if !parts.is_empty() {
            self.submit::<notice::QueueTell>(notice::Queue { parts }).await?;
        }
        write(&path, &marks)?;
        Ok(did)
    }

    /// Whether the prompt `text`, taken at `at` (epoch seconds) in session `session`, is one
    /// the owner chat typed there: the text it gave its chat's terminal last, given by then.
    async fn chat_typed(&self, chats: &Chats, session: &str, text: &str, at: u64) -> Answer<bool> {
        let terminals = chats.chats.values().filter(|c| c.session.as_deref() == Some(session));
        for terminal in terminals.filter_map(|c| c.terminal.as_deref()) {
            let outbox = self.state::<Outboxes>(outbox_id(terminal)).await?;
            let given = outbox.messages.iter().rev().find(|m| m.from == Sender::Owner);
            if given.is_some_and(|m| m.text.trim() == text.trim() && (at as i64) + 1 >= m.at / 1000) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// What `file` gained past `mark`, from a line's start; `None`: nothing. A file that shrank
/// (written anew) is read from its start.
fn unread(file: &Path, mark: &mut Mark) -> Option<String> {
    let len = std::fs::metadata(file).ok()?.len();
    if len < mark.read {
        *mark = Mark::default();
    }
    if len == mark.read {
        return None;
    }
    let mut f = std::fs::File::open(file).ok()?;
    f.seek(SeekFrom::Start(mark.read)).ok()?;
    let mut bytes = Vec::new();
    f.take(len - mark.read).read_to_end(&mut bytes).ok()?;
    // Cut at the last whole line: a character split by the length read is never decoded.
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    bytes.truncate(whole);
    (!bytes.is_empty()).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// The markdown of the questions asked: each one's header, its text, and its options.
fn asked(questions: &[Question]) -> String {
    let each = questions.iter().map(|q| {
        let mut lines =
            vec![if q.header.is_empty() { q.question.clone() } else { format!("**{}**：{}", q.header, q.question) }];
        lines.extend(q.options.iter().map(|(label, about)| match about.is_empty() {
            true => format!("- **{label}**"),
            false => format!("- **{label}**：{about}"),
        }));
        if q.multi {
            lines.push("（可多选）".into());
        }
        lines.join("\n")
    });
    each.collect::<Vec<_>>().join("\n\n")
}

/// `marks` written to `path` whole, or not at all.
fn write(path: &Path, marks: &Marks) -> Answer<()> {
    let tmp = path.with_extension("json.tmp");
    let failed = |e: std::io::Error| fail("told")(format!("{}: {e}", path.display()));
    std::fs::write(&tmp, serde_json::to_vec(marks).expect("marks serialize")).map_err(failed)?;
    std::fs::rename(&tmp, path).map_err(failed)
}
