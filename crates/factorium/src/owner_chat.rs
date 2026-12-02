//! The owner chat (ADR 0042): the owner's Feishu messages that quote no card,
//! while `owner_chat_dir` is set, answered by a headless Claude Code session
//! in that directory, on the account stablehand picks, as his own sessions
//! there run. Each message gets a reaction at once and waits for its chat's
//! turn; a chat runs one turn at a time, beside the ticks, given every
//! message that waits, and resumes the session its last turn ran in until
//! he says `/new`. The turn's answer is replied to his last message; a turn
//! past `owner_chat_bound` is ended, and one that fails is a finding.

use std::path::PathBuf;
use std::time::Duration;

use factorium_domain::owner_chat::{self, Chats, OwnerChat, Said};
use factorium_domain::settings::{Settings, Text, Time};
use factorium_harness::{Ask, Harness};
use factorium_host::{Priority, Ran};
use serde_json::{Value, json};

use crate::feishu::{Feishu, Message};
use crate::session::SessionEnv;
use crate::{Answer, App, Refusal};

/// The reaction that tells the owner his message was taken.
const TAKEN: &str = "OnIt";
/// The most a reply's markdown holds: Feishu takes a post of 30 KB.
const REPLY_BYTES: usize = 20_000;
/// The one harness the owner chat runs on: his own sessions there are Claude Code's.
const ON: Harness = Harness::ClaudeCode;

/// A turn running beside the ticks: its run, and the directory holding its prompt and what it prints.
pub(crate) struct Running {
    run: tokio::task::JoinHandle<Ran>,
    work: PathBuf,
}

impl App {
    /// The owner's message `m`, quoting no card, kept for his chat's next turn and marked
    /// taken; none while `owner_chat_dir` is unset.
    pub(crate) async fn chat_kept(&self, feishu: &Feishu<'_>, m: &Message) -> Answer<Option<Value>> {
        if self.settings().await?.text(Text::OwnerChatDir).is_none() {
            return Ok(None);
        }
        // The event names no time it was sent (lark-cli 1.0.100): the time it was heard.
        let at = if m.at > 0 { m.at } else { feishu.now };
        let said = Said { id: m.id.clone(), text: m.text.trim().to_string(), at };
        self.submit::<owner_chat::KeepSaid>(owner_chat::Keep { chat: m.chat.clone(), said }).await?;
        let mut did = json!({ "message": m.id, "chat": m.chat, "kept": true });
        if let Err(said) = feishu.react(&m.id, TAKEN) {
            did["unreacted"] = json!(said);
        }
        Ok(Some(did))
    }

    /// Each chat's turn that ended, replied and recorded; each chat with messages waiting and
    /// no turn running, its next turn started.
    pub(crate) async fn chat_turns(&self, feishu: &Feishu<'_>, settings: &Settings) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        for (chat, c) in &chats.chats {
            let Some(turn) = &c.turn else { continue };
            let running = self.memory.lock().unwrap().turns.remove(chat);
            let ended = match running {
                Some(r) if !r.run.is_finished() => {
                    self.memory.lock().unwrap().turns.insert(chat.clone(), r);
                    continue;
                }
                Some(Running { run, work }) => {
                    let ran = run.await.map_err(|e| Refusal::new("owner_chat", e.to_string()))?;
                    let out = std::fs::read_to_string(work.join("out.jsonl")).unwrap_or_default();
                    let _ = std::fs::remove_dir_all(&work);
                    ended(&ran, &out, settings.ms(Time::OwnerChatBound))
                }
                // Started by a daemon that stopped before it ended.
                None => Ended::failed("the daemon stopped while the turn ran; say it again".into()),
            };
            let to = turn.given.last().map(|s| s.id.clone()).unwrap_or_default();
            did.push(self.chat_ended(feishu, chat, &to, ended).await?);
        }
        let chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        for (chat, c) in chats.chats.iter().filter(|(_, c)| c.turn.is_none() && !c.waiting.is_empty()) {
            did.extend(self.chat_start(feishu, settings, chat, c).await?);
        }
        Ok(did)
    }

    /// Whether a turn ended that was not handled yet: the ticks' time to hear it.
    pub(crate) fn chat_ended_unheard(&self) -> bool {
        self.memory.lock().unwrap().turns.values().any(|r| r.run.is_finished())
    }

    /// Whether a turn runs: the daemon does not restart under it.
    pub(crate) fn chat_running(&self) -> bool {
        !self.memory.lock().unwrap().turns.is_empty()
    }

    /// Chat `chat`'s turn ended as `ended`: replied to message `to`, and recorded.
    async fn chat_ended(&self, feishu: &Feishu<'_>, chat: &str, to: &str, mut ended: Ended) -> Answer<Value> {
        let mut did = json!({ "chat": chat, "turn": to, "said": ended.reply });
        for (n, part) in owner_chat::parts(&ended.reply, REPLY_BYTES).iter().enumerate() {
            if let Err(said) = feishu.reply_markdown(to, part, &format!("re-{to}-{n}")) {
                did["unreplied"] = json!(said);
                ended.failed.get_or_insert(format!("its answer was not replied on Feishu: {said}"));
                break;
            }
        }
        if let Some(why) = &ended.failed {
            did["failed"] = json!(why);
        }
        let (session, ms, tokens, failed) = (ended.session, ended.ms, ended.tokens, ended.failed);
        let end = owner_chat::End { chat: chat.into(), session, ms, tokens, failed };
        self.submit::<owner_chat::EndTurn>(end).await?;
        Ok(did)
    }

    /// Chat `chat`'s next turn started, `c` as it stands, in its session unless it starts fresh: the
    /// `/new` messages first in line answered, then a turn given the messages after them.
    async fn chat_start(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        chat: &str,
        c: &owner_chat::Chat,
    ) -> Answer<Vec<Value>> {
        let started = self.decide::<owner_chat::StartTurn>(owner_chat::Start { chat: chat.into() }).await?;
        let event = started.first().map(|e| serde_json::from_value(json!({ "type": e.kind, "data": e.data })));
        let Some(Ok(owner_chat::ChatEvent::Started { fresh, given, .. })) = event else { return Ok(Vec::new()) };
        let mut did = Vec::new();
        for s in &fresh {
            let replied = feishu.reply_markdown(&s.id, "好，开始新会话。", &format!("re-{}", s.id));
            did.push(json!({ "chat": chat, "fresh": s.id, "unreplied": replied.err() }));
        }
        if given.is_empty() {
            return Ok(did);
        }
        let session = if fresh.is_empty() { c.session.clone() } else { None };
        let to = given.last().map(|s| s.id.clone()).unwrap_or_default();
        let prompt = owner_chat::prompt(&given, feishu.offset);
        match self.chat_run(settings, &prompt, session.as_deref()).await {
            Ok(running) => {
                self.memory.lock().unwrap().turns.insert(chat.to_string(), running);
                did.push(json!({ "chat": chat, "started": given.iter().map(|s| &s.id).collect::<Vec<_>>(), "session": session }));
            }
            Err(why) => did.push(self.chat_ended(feishu, chat, &to, Ended::failed(why.message)).await?),
        }
        Ok(did)
    }

    /// A turn given `prompt` started beside the ticks, in `owner_chat_dir`, on the Claude Code
    /// account stablehand picks; in `session`, if one is named, else a fresh one.
    async fn chat_run(&self, settings: &Settings, prompt: &str, session: Option<&str>) -> Answer<Running> {
        let dir = PathBuf::from(settings.text(Text::OwnerChatDir).unwrap_or_default());
        if !dir.is_dir() {
            let why = format!("owner_chat_dir {} is no directory", dir.display());
            return Err(Refusal::new("owner_chat", why));
        }
        let only = |e: &str| e == ON.key();
        let on =
            self.pick_by(|kit, commands, now, pick| kit.choose_picker(ON.key(), only, now, commands, pick)).await?;
        let work = self.data().owner_chat(uuid::Uuid::now_v7());
        let io = |e: std::io::Error| Refusal::new("io", format!("{}: {e}", work.display()));
        std::fs::create_dir_all(&work).map_err(io)?;
        std::fs::write(work.join("prompt.md"), prompt).map_err(io)?;
        let env = SessionEnv::new(self, &on)?;
        let (q, a, home) = (work.join("prompt.md"), work.join("out.jsonl"), self.host.home());
        let (q, a) = (q.to_string_lossy(), a.to_string_lossy());
        let ask = Ask {
            command: &on.command,
            model: on.model.as_deref(),
            home: &home,
            path: env.path(),
            user_dir: &work,
            question: &q,
            answer: &a,
            secrets: env.secrets_file(),
            again: session,
        };
        let line = on.harness.chat_line(&ask).ok_or_else(|| Refusal::new("owner_chat", "no turn of it is taken"))?;
        let bound = Duration::from_millis(settings.ms(Time::OwnerChatBound) as u64);
        let run = tokio::task::spawn_blocking(move || {
            let ran = factorium_host::run(&dir, &line, &[], bound, Priority::Normal, &|_| {}, &|| false);
            // The secrets file, which the line read and removed, removed if it did not.
            drop(env);
            ran
        });
        Ok(Running { run, work })
    }

    /// The owner chat as doctor reads it: its directory, each chat's session, messages
    /// waiting and turn running, and what the turns of the last day took.
    pub(crate) async fn chat_view(&self, settings: &Settings) -> Answer<Value> {
        let Some(dir) = settings.text(Text::OwnerChatDir) else {
            return Ok(json!({ "off": "owner_chat_dir is unset: a message quoting no card gets the bot's reply" }));
        };
        let c: Chats = self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?;
        let chats: serde_json::Map<String, Value> = c
            .chats
            .iter()
            .map(|(id, c)| {
                let running = c.turn.as_ref().map(|t| t.started);
                (id.clone(), json!({ "session": c.session, "waiting": c.waiting.len(), "running_since": running }))
            })
            .collect();
        Ok(json!({ "dir": dir, "chats": chats, "last_day": c.since(self.now() - 86_400_000), "failed": c.failed }))
    }

    /// The owner chat's last turn's failure, for doctor's findings: none while it is off.
    pub(crate) async fn chat_failed(&self, settings: &Settings) -> Answer<Option<owner_chat::Failed>> {
        if settings.text(Text::OwnerChatDir).is_none() {
            return Ok(None);
        }
        Ok(self.state::<OwnerChat>(owner_chat::owner_chat_id()).await?.failed)
    }
}

/// How a turn ended: what to reply, the session it ran in, what it took, and why it failed.
struct Ended {
    reply: String,
    session: Option<String>,
    ms: u64,
    tokens: Option<(u64, u64)>,
    failed: Option<String>,
}

impl Ended {
    fn failed(why: String) -> Ended {
        Ended { reply: format!("这一轮出错了：{why}"), session: None, ms: 0, tokens: None, failed: Some(why) }
    }
}

/// How a turn that ran as `ran`, printing `out`, ended, its bound `bound` (ms).
fn ended(ran: &Ran, out: &str, bound: i64) -> Ended {
    if ran.timed_out {
        let said = ON.chat_printed(out);
        let said = if said.trim().is_empty() { "（它还什么都没说）".to_string() } else { said };
        let span = if bound >= 60_000 { format!("{} 分钟", bound / 60_000) } else { format!("{} 秒", bound / 1000) };
        let reply = format!("这一轮超过 {span}，已停下。停下前它说了：\n\n{said}");
        return Ended { reply, session: None, ms: ran.took_ms, tokens: None, failed: None };
    }
    let answered = match ran.ok {
        true => ON.chatted(out),
        false => Err(format!("exited {:?}: {}", ran.code, ran.tail.trim())),
    };
    match answered {
        Ok(a) => {
            let reply = if a.text.trim().is_empty() { "（这一轮没有文字回复）".to_string() } else { a.text };
            let tokens = Some((a.tokens_in, a.tokens_out));
            Ended { reply, session: Some(a.session), ms: ran.took_ms, tokens, failed: None }
        }
        Err(why) => Ended { ms: ran.took_ms, ..Ended::failed(why) },
    }
}
