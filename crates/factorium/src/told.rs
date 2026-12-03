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

use factorium_domain::notice::{Key, Notice, Tell};
use factorium_domain::outbox::{Outboxes, outbox_id};
use factorium_domain::owner_chat::{self, Chats, OwnerChat};
use factorium_domain::settings::{Settings, Text};
use factorium_harness::{Ending, Given, Harness, Question};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::feishu::Feishu;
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
    /// The sessions run in `owner_chat_dir` read, the tick's step: what they told the owner,
    /// queued as tells ([`App::read_told`]); then each owner chat turn that ended replied and
    /// each due started ([`App::chat_turns`]), while `feishu_owner` is set (`feishu` some).
    pub(crate) async fn read_sessions(&self, feishu: Option<&Feishu<'_>>, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = self.read_told(settings).await?;
        if let Some(feishu) = feishu {
            did.extend(self.chat_turns(feishu, settings).await?);
        }
        Ok(did)
    }

    /// What the sessions run in `owner_chat_dir` said to the owner since the last tick, queued
    /// as tells; nothing while `feishu_owner` or `owner_chat_dir` is unset, and the marks
    /// dropped then, so that the next start sends nothing written before it.
    async fn read_told(&self, settings: &Settings) -> Answer<Vec<Value>> {
        let path = self.data().told();
        let (Some(_), Some(dir)) = (settings.text(Text::FeishuOwner), settings.text(Text::OwnerChatDir)) else {
            let _ = std::fs::remove_file(&path);
            return Ok(Vec::new());
        };
        let files = ON.session_files(&self.home_at(ON, None), dir);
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
            let session = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let given = self.given_by_chat(&chats, &session).await?;
            let given: Vec<Given> = given.iter().map(|(text, at)| Given::at_ms(text, *at)).collect();
            let Some(read) = ON.turns(&text, &given, mark.chat) else { continue };
            mark.chat = read.turns.last().map_or(mark.chat, |t| t.by_chat);
            for turn in read.turns.into_iter().filter(|t| !t.by_chat) {
                let asked = turn.asked.into_iter().map(|a| (a.id, asked(&a.questions), true, a.at));
                let ended = match turn.ended {
                    Some(Ending::Final { id, at }) if !turn.text.is_empty() => Some((id, turn.text, false, at)),
                    _ => None,
                };
                for (id, text, question, at) in asked.chain(ended) {
                    if (at as i64) * 1000 < marks.since {
                        continue;
                    }
                    let id = format!("{session}/{id}");
                    let texts = owner_chat::parts(&text, crate::owner_chat::REPLY_BYTES);
                    let of = texts.len();
                    for (part, text) in texts.into_iter().enumerate() {
                        let tell = Tell { session: session.clone(), text, question, part, of };
                        parts.push((Key::Tell { id: id.clone(), part }, Notice::Tell(tell)));
                    }
                    if of > 0 {
                        did.push(json!({ "told": id, "question": question, "parts": of }));
                    }
                }
            }
            mark.read += read.read as u64;
            marks.files.insert(key, mark);
        }
        self.queue(parts).await?;
        write(&path, &marks)?;
        Ok(did)
    }

    /// The prompts the owner chat gave the terminals of its chats on session `session`: the
    /// text each gave its terminal last, and when (epoch ms).
    async fn given_by_chat(&self, chats: &Chats, session: &str) -> Answer<Vec<(String, i64)>> {
        let terminals = chats.chats.values().filter(|c| c.session.as_deref() == Some(session));
        let mut given = Vec::new();
        for terminal in terminals.filter_map(|c| c.terminal.as_deref()) {
            let outbox = self.state::<Outboxes>(outbox_id(terminal)).await?;
            if let Some(m) = outbox.owners_last() {
                given.push((m.text.clone(), m.at));
            }
        }
        Ok(given)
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
    // A line not whole yet is never read: what a cut character decodes to is not counted.
    Some(String::from_utf8_lossy(&bytes).into_owned())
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
