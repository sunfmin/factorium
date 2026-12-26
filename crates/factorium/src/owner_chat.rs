//! The owner chat (ADR 0042) and session tells (ADR 0045): the owner's Feishu
//! messages that quote no card, while `owner_chat_dir` is set, answered by an
//! interactive Claude Code session in that directory; and what all Claude Code
//! sessions run in `owner_chat_dir` say to the owner, read each tick from their
//! session files (marks kept in [`crate::data::Data::told`]) and queued as tells.
//! Each message gets a reaction, sent beside the ticks, and waits for its chat's
//! turn; a chat's turn is typed through its session's outbox once neither a
//! turn of ours nor one he typed runs, given every message that waits, and
//! its end and answer are read from the session's file. A terminal gone is
//! opened again on the same session; `/new` opens a fresh one in its place.
//! The answer is replied to his last message; a turn past `owner_chat_bound`
//! is interrupted, and one that fails is a finding.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use factorium_domain::notice::{Key, Notice, React, Reply, Tell};
use factorium_domain::outbox::{Outboxes, Outcome, Sender, outbox_id};
use factorium_domain::owner_chat::{self, Chats, OwnerChat, Said};
use factorium_domain::settings::{Settings, Text, Time};
use factorium_harness::{Chat, Ending, Given, Harness, Question, SessionTurn, Turn};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::feishu::{Feishu, Message};
use crate::session::{Session, SessionEnv};
use crate::{Answer, App, Refusal, fail};

/// The reaction that tells the owner his message was taken.
const TAKEN: &str = "OnIt";
/// The most a reply's markdown holds: Feishu takes a post of 30 KB.
const REPLY_BYTES: usize = 20_000;
/// The one harness the owner chat and `owner_chat_dir` tells run on: Claude Code.
const ON: Harness = Harness::ClaudeCode;

impl App {
    /// The owner's message `m`, quoting no card, kept for his chat's next turn, and its reaction
    /// marking it taken queued for the sender beside the ticks; none while `owner_chat_dir` is
    /// unset.
    pub(crate) async fn chat_kept(&self, feishu: &Feishu<'_>, m: &Message) -> Answer<Option<Value>> {
        if self.settings().await?.text(Text::OwnerChatDir).is_none() {
            return Ok(None);
        }
        // The event names no time it was sent (lark-cli 1.0.100): the time it was heard.
        let at = if m.at > 0 { m.at } else { feishu.now };
        let said = Said { id: m.id.clone(), text: m.text.trim().to_string(), at };
        self.submit::<owner_chat::KeepSaid>(owner_chat::Keep { chat: m.chat.clone(), said }).await?;
        let react = React { to: m.id.clone(), emoji: TAKEN.into() };
        self.queue(vec![(Key::React(m.id.clone()), Notice::React(react))]).await?;
        Ok(Some(json!({ "message": m.id, "chat": m.chat, "kept": true })))
    }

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

    /// Each chat's turn that ended, replied and recorded; each chat with messages waiting and
    /// no turn running, its next turn started.
    pub(crate) async fn chat_turns(&self, feishu: &Feishu<'_>, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        for (chat, c) in &chats.chats {
            let Some(turn) = &c.turn else { continue };
            if let Some(ended) = self.chat_watch(settings, chat, c, turn).await? {
                let to = turn.given.last().map(|s| s.id.clone()).unwrap_or_default();
                did.push(self.chat_ended(chat, &to, ended).await?);
            }
        }
        let chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        for (chat, c) in chats.chats.iter().filter(|(_, c)| c.turn.is_none() && !c.waiting.is_empty()) {
            did.extend(self.chat_start(feishu, settings, chat, c).await?);
        }
        Ok(did)
    }

    /// How chat `chat`'s turn `turn` ended, `c` as it stands; `None` while it runs. Its
    /// prompt, held while its harness was not up, is typed again.
    async fn chat_watch(
        &self,
        settings: &Settings,
        chat: &str,
        c: &owner_chat::Chat,
        turn: &owner_chat::Turn,
    ) -> Answer<Option<Ended>> {
        let (now, awake) = (self.now(), self.awake());
        let ms = factorium_domain::when::awake_since(turn.started, turn.started_awake, now, awake).max(0) as u64;
        let Some(s) = self.chat_session(c) else {
            return Ok(Some(Ended::failed("its session has no terminal; say it again".into(), ms)));
        };
        if self.gone(&s) == Ok(true) {
            self.submit::<owner_chat::CloseChat>(owner_chat::ChatRef { chat: chat.into(), awake: None }).await?;
            return Ok(Some(Ended::failed("its terminal was closed while the turn ran; say it again".into(), ms)));
        }
        let outbox = self.outbox(&s).await?;
        let typed = outbox.owners_last();
        let Some(m) = typed else { return Ok(Some(Ended::failed("its prompt was never given".into(), ms))) };
        if let Some(Outcome::Missed { why }) = &m.outcome {
            return Ok(Some(Ended::failed(format!("its prompt was typed and not taken: {why}"), ms)));
        }
        let home = self.home_at(ON, None);
        let id = c.session.as_deref().unwrap_or_default();
        let said = ON.chat_given(&home, id, Given::at_ms(&m.text, m.at));
        if let Some(said) = said.clone().filter(|t| t.ended.is_some()) {
            return Ok(Some(Ended::answered(said, ms)));
        }
        let bound = settings.ms(Time::OwnerChatBound);
        if ms as i64 >= bound {
            if let (None, Some(Outcome::NotTyped { why, .. })) = (&said, &m.outcome) {
                return Ok(Some(Ended::failed(format!("its prompt could not be typed: {why}"), ms)));
            }
            // Stopped, not closed: the session and its terminal go on.
            let _ = self.host.backend(s.backend()).press(s.terminal(), ON.interrupt());
            return Ok(Some(Ended::bounded(said.unwrap_or_default(), ms, bound)));
        }
        if m.pending() {
            self.flush_beside([&s])?;
        }
        Ok(None)
    }

    /// Chat `chat`'s turn ended as `ended`: its reply to message `to` queued, each part sent once
    /// ([`crate::notices`]), and the turn recorded.
    async fn chat_ended(&self, chat: &str, to: &str, ended: Ended) -> Answer<Value> {
        let mut did = json!({ "chat": chat, "turn": to, "said": ended.reply });
        let parts = owner_chat::parts(&ended.reply, REPLY_BYTES).into_iter().enumerate().map(|(part, text)| {
            (Key::Chat { to: to.into(), part }, Notice::Reply(Reply { to: to.into(), text, markdown: true }))
        });
        self.queue(parts.collect()).await?;
        if let Some(why) = &ended.failed {
            did["failed"] = json!(why);
        }
        let end = owner_chat::End { chat: chat.into(), ms: ended.ms, tokens: ended.tokens, failed: ended.failed };
        self.submit::<owner_chat::EndTurn>(end).await?;
        Ok(did)
    }

    /// Chat `chat`'s next turn started, `c` as it stands: the `/new` messages first in line
    /// answered, its terminal closed for a fresh session; then, unless a turn the owner typed
    /// runs in its session, a turn given the messages after them, typed at its terminal, one
    /// opened on its session where it has none.
    async fn chat_start(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        chat: &str,
        c: &owner_chat::Chat,
    ) -> Answer<Vec<Value>> {
        let (fresh, given) = owner_chat::next(&c.waiting);
        let mut session = self.chat_session(c);
        if let Some(s) = session.take_if(|_| !fresh.is_empty()) {
            let _ = self.close_terminal_on(Some(s.backend()), s.terminal());
        }
        if let Some(s) = &session {
            match self.gone(s) {
                Ok(false) if self.his_turn(settings, s) => return Ok(Vec::new()),
                Ok(false) => {}
                Ok(true) => session = None,
                // Not known to be gone: no second terminal on one session.
                Err(_) => return Ok(Vec::new()),
            }
        }
        let opened = match (&session, given.is_empty()) {
            (None, false) => Some(self.chat_open(settings, c.session.as_deref().filter(|_| fresh.is_empty())).await),
            _ => None,
        };
        self.submit::<owner_chat::StartTurn>(owner_chat::ChatRef { chat: chat.into(), awake: Some(self.awake()) })
            .await?;
        let mut did = Vec::new();
        for s in &fresh {
            let ack = Reply { to: s.id.clone(), text: "好，开始新会话。".into(), markdown: true };
            self.queue(vec![(Key::Ack(s.id.clone()), Notice::Reply(ack))]).await?;
            did.push(json!({ "chat": chat, "fresh": s.id }));
        }
        let Some(to) = given.last().map(|s| s.id.clone()) else { return Ok(did) };
        let s = match (session, opened) {
            (Some(s), _) => s,
            (None, Some(Ok((terminal, id, backend)))) => {
                let open = owner_chat::Open {
                    chat: chat.into(),
                    terminal: terminal.clone(),
                    session: id.clone(),
                    backend: Some(backend.clone()),
                };
                self.submit::<owner_chat::OpenChat>(open).await?;
                Session::of_chat(&terminal, Some(&backend), ON, self.home_at(ON, None), &id)
            }
            (None, opened) => {
                let why = opened.and_then(Result::err).map_or_else(|| "no terminal was opened".into(), |r| r.message);
                did.push(self.chat_ended(chat, &to, Ended::failed(why, 0)).await?);
                return Ok(did);
            }
        };
        self.give(&s, Sender::Owner, &owner_chat::prompt(&given, feishu.offset)).await?;
        self.flush_beside([&s])?;
        let started: Vec<&String> = given.iter().map(|s| &s.id).collect();
        did.push(json!({ "chat": chat, "started": started, "terminal": s.terminal() }));
        Ok(did)
    }

    /// Whether a turn the owner typed runs in session `s`: a Feishu prompt waits for its end.
    /// One open past `owner_chat_bound` is not waited for: a turn that stopped on an error
    /// writes no end.
    fn his_turn(&self, settings: &Settings, s: &Session) -> bool {
        let bound = settings.ms(Time::OwnerChatBound);
        matches!(self.turn(s), Some(Turn::Open { since }) if {
            let at = (since as i64) * 1000;
            self.now() - at - self.slept_since(at) < bound
        })
    }

    /// Chat `c`'s session, as its terminal runs it; none while it has no terminal.
    fn chat_session(&self, c: &owner_chat::Chat) -> Option<Session> {
        let (terminal, id) = (c.terminal.as_deref()?, c.session.as_deref()?);
        Some(Session::of_chat(terminal, c.backend.as_deref(), ON, self.home_at(ON, None), id))
    }

    /// A terminal opened in `owner_chat_dir` running Claude Code on the account stablehand
    /// picks, as the owner's own sessions there run: on `session`, resumed, if one is named,
    /// else on a fresh session under a new id. Answers the terminal, session id, and backend.
    async fn chat_open(&self, settings: &Settings, session: Option<&str>) -> Answer<(String, String, String)> {
        let dir = PathBuf::from(chat_dir(settings));
        if !dir.is_dir() {
            let why = format!("owner_chat_dir {} is no directory", dir.display());
            return Err(Refusal::new("owner_chat", why));
        }
        let only = |e: &str| e == ON.key();
        let on =
            self.pick_by(|kit, commands, now, pick| kit.choose_picker(ON.key(), only, now, commands, pick)).await?;
        let env = SessionEnv::new(self, &on)?;
        let id = session.map_or_else(|| uuid::Uuid::now_v7().to_string(), str::to_string);
        let dir_text = dir.to_string_lossy();
        let chat = Chat {
            command: &on.command,
            model: on.model.as_deref(),
            dir: &dir_text,
            path: env.path(),
            secrets: env.secrets_file(),
            session: &id,
            resume: session.is_some(),
        };
        let line = ON.chat_line(&chat).ok_or_else(|| Refusal::new("owner_chat", "it runs no chat session"))?;
        let backend = settings.backend().to_string();
        let terminal =
            self.host.backend(&backend).open(&dir, &title(&dir), &line, Some("factorium")).map_err(fail("backend"))?;
        // The secrets file is the terminal's line's now: it reads and removes it.
        env.hand_over();
        Ok((terminal, id, backend))
    }

    /// The owner chat as doctor reads it: its directory, each chat's session and the terminal
    /// it runs in, messages waiting and turn running, and what the turns of the last day took.
    pub(crate) async fn chat_findings(
        &self,
        settings: &Settings,
        f: &mut Vec<factorium_domain::watch::Found>,
    ) -> Answer<Chats> {
        if settings.text(Text::OwnerChatDir).is_none() {
            return Ok(Chats::default());
        }
        let c = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        f.extend(c.failed.as_ref().map(|failed| owner_chat::finding(failed, self.now())));
        Ok(c)
    }

    pub(crate) fn chat_view(&self, settings: &Settings, c: &Chats) -> Value {
        let Some(dir) = settings.text(Text::OwnerChatDir) else {
            return json!({ "off": "owner_chat_dir is unset: a message quoting no card gets the bot's reply" });
        };
        let chats: serde_json::Map<String, Value> = c
            .chats
            .iter()
            .map(|(id, c)| {
                let running = c.turn.as_ref().map(|t| t.started);
                let view = json!({ "session": c.session, "terminal": c.terminal, "waiting": c.waiting.len(), "running_since": running });
                (id.clone(), view)
            })
            .collect();
        json!({ "dir": dir, "chats": chats, "last_day": c.since(self.now() - 86_400_000), "failed": c.failed })
    }
}

/// `owner_chat_dir`, as set.
fn chat_dir(settings: &Settings) -> String {
    settings.text(Text::OwnerChatDir).unwrap_or_default().to_string()
}

/// A chat terminal's title, where the owner finds it in the backend: `飞书 · <its directory's name>`.
fn title(dir: &Path) -> String {
    format!("飞书 · {}", dir.file_name().map_or_else(|| dir.to_string_lossy(), |n| n.to_string_lossy()))
}

/// How a turn ended: what to reply, what it took, and why it failed.
struct Ended {
    reply: String,
    ms: u64,
    tokens: Option<(u64, u64)>,
    failed: Option<String>,
}

impl Ended {
    fn failed(why: String, ms: u64) -> Ended {
        Ended { reply: format!("这一轮出错了：{why}"), ms, tokens: None, failed: Some(why) }
    }

    /// A turn that ended in `ms`, having said `said`.
    fn answered(said: SessionTurn, ms: u64) -> Ended {
        let reply =
            if said.text.trim().is_empty() { "（这一轮没有文字回复）".to_string() } else { said.text };
        Ended { reply, ms, tokens: Some((said.tokens_in, said.tokens_out)), failed: None }
    }

    /// A turn interrupted past its bound `bound` (ms), having said `said`.
    fn bounded(said: SessionTurn, ms: u64, bound: i64) -> Ended {
        let text = if said.text.trim().is_empty() { "（它还什么都没说）".to_string() } else { said.text };
        let span = if bound >= 60_000 { format!("{} 分钟", bound / 60_000) } else { format!("{} 秒", bound / 1000) };
        let reply = format!("这一轮超过 {span}，已停下。停下前它说了：\n\n{text}");
        Ended { reply, ms, tokens: Some((said.tokens_in, said.tokens_out)), failed: None }
    }
}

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
            write_marks(&path, &marks)?;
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
                    let texts = owner_chat::parts(&text, REPLY_BYTES);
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
        write_marks(&path, &marks)?;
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
fn write_marks(path: &Path, marks: &Marks) -> Answer<()> {
    let tmp = path.with_extension("json.tmp");
    let failed = |e: std::io::Error| fail("told")(format!("{}: {e}", path.display()));
    std::fs::write(&tmp, serde_json::to_vec(marks).expect("marks serialize")).map_err(failed)?;
    std::fs::rename(&tmp, path).map_err(failed)
}
