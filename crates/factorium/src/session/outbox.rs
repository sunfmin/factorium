//! The one route of every message to a session. A caller says who it is
//! from and what it says; the outbox formats it, gives it to the session's
//! record, and tries what the session has to be typed, oldest first: typed
//! only once its harness is up, the running turn stopped first only when
//! asked, and checked against the session's turn. What is held is tried
//! again on the session's next look. A worker a message is lost on goes to
//! the watch at once.

use factorium_domain::health::Sight;
use factorium_domain::issue::Author;
use factorium_domain::outbox::{
    Give, GiveMessage, Message, Outbox, Outboxes, Outcome, QUEUED_MS, Sender, Show, ShowMessages, Try, TryMessage,
    outbox_id,
};
use factorium_domain::watch::{Watches, watch_id};
use factorium_domain::worker as w;
use factorium_harness::Turn;
use factorium_host::{Delivery, Term};
use factum::Uuid;
use serde_json::json;

use super::Session;
use crate::beside::{Kind, Task, Work};
use crate::work::Live;
use crate::{Answer, App, Refusal};

impl App {
    /// Passes `text` from `from` to session `s`, behind what it holds; answers
    /// how it went. `now`: first stops the running turn with the harness's
    /// own key, so a session stuck in a call reads it at once.
    pub(crate) async fn tell(&self, s: &Session, from: Sender, text: &str, now: bool) -> Answer<Outcome> {
        self.tell_owed(s, from, text, Vec::new(), now).await
    }

    /// [`App::tell`], the message carrying these comments owed to its worker.
    pub(crate) async fn tell_owed(
        &self,
        s: &Session,
        from: Sender,
        text: &str,
        comments: Vec<Uuid>,
        now: bool,
    ) -> Answer<Outcome> {
        let n = self.give_owed(s, from, text, comments).await?;
        Ok(self.flush(&[(s, Some((n, now)))]).await?.remove(0).expect("the message given is tried"))
    }

    /// Gives `text` from `from` to session `s`'s record, behind what it
    /// holds, untried: its number, for [`App::flush`] to try.
    pub(crate) async fn give(&self, s: &Session, from: Sender, text: &str) -> Answer<u64> {
        self.give_owed(s, from, text, Vec::new()).await
    }

    async fn give_owed(&self, s: &Session, from: Sender, text: &str, comments: Vec<Uuid>) -> Answer<u64> {
        let text = format_message(&from, text);
        self.submit::<GiveMessage>(Give { terminal: s.terminal.clone(), from, text, comments }).await?;
        Ok(self.outbox(s).await?.messages.len() as u64)
    }

    /// Records as seen each comment owed to `worker` that a message its
    /// session `s` read carried.
    pub(crate) async fn see_read(&self, worker: Uuid, s: &Session) -> Answer<()> {
        if self.state::<w::Workers>(worker).await?.owed.is_empty() {
            return Ok(());
        }
        let read = |m: &Message| m.outcome.as_ref().is_some_and(Outcome::read) || self.took(s, m);
        let carrying = self.outbox(s).await?.messages.into_iter().filter(|m| !m.comments.is_empty());
        let ids = carrying.filter(read).flat_map(|m| m.comments).collect();
        self.submit::<w::SeeComments>(w::Saw { worker, ids }).await
    }

    /// The texts of the comments still owed to `worker`, which its caller
    /// shows it: seen from now, and typed at its session `s` no more.
    pub(crate) async fn show_owed(&self, worker: Uuid, s: &Session) -> Answer<Vec<String>> {
        let owed = self.state::<w::Workers>(worker).await?.owed;
        let ids: Vec<Uuid> = owed.iter().map(|o| o.id).collect();
        self.mark_shown(worker, s, ids).await?;
        Ok(owed.into_iter().map(|o| o.text).collect())
    }

    /// Show comments delivered in this turn. Allow one second for the comment
    /// that opened it. Without an open turn, use the latest of the worker's
    /// start, its word on the issue and the last message starting a turn.
    pub(crate) async fn show_this_turn(&self, worker: Uuid, live: &Live) -> Answer<Vec<String>> {
        let (s, st) = (&live.session, &live.started);
        let (since, messages) = if let Some(Turn::Open { since }) = self.turn(s) {
            ((since as i64 + 1) * 1000, self.outbox(s).await?.messages)
        } else {
            let issue = self.issue(&st.checkout, st.number).await?;
            let own = issue.comments.iter().filter(|n| n.by == Author::Worker(worker)).filter_map(|n| n.at);
            let opened = |m: &&Message| matches!(m.outcome, Some(Outcome::Submitted | Outcome::Typed));
            let messages = self.outbox(s).await?.messages;
            let since = own.chain(messages.iter().filter(opened).map(|m| m.at)).fold(st.at, i64::max);
            (since, messages)
        };
        let delivered = |m: &Message| matches!(m.outcome, Some(Outcome::Submitted | Outcome::Queued));
        let after = |m: &Message| !m.comments.is_empty() && m.at > since && delivered(m);
        let late: Vec<Message> = messages.into_iter().filter(after).collect();
        if late.is_empty() {
            return Ok(Vec::new());
        }
        let ids = late.iter().flat_map(|m| m.comments.iter().copied()).collect();
        self.mark_shown(worker, s, ids).await?;
        Ok(late.into_iter().map(|m| m.text).collect())
    }

    async fn mark_shown(&self, worker: Uuid, s: &Session, ids: Vec<Uuid>) -> Answer<()> {
        self.submit::<w::SeeComments>(w::Saw { worker, ids: ids.clone() }).await?;
        self.submit::<ShowMessages>(Show { terminal: s.terminal.clone(), comments: ids }).await
    }

    /// Whether session `s`'s files say it took message `m` since it was given.
    fn took(&self, s: &Session, m: &Message) -> bool {
        self.prompted(s, &m.text, (m.at / 1000).saturating_sub(1) as u64) == Some(true)
    }

    /// Hands a session the line its start left to be typed, once its
    /// harness has had up to a minute to settle.
    pub(crate) async fn hand_brief(&self, s: &Session, typed: &str) -> Answer<Outcome> {
        let _ = self.host.backend(&s.backend).ready(&s.terminal);
        self.tell(s, Sender::Brief, typed, false).await
    }

    /// Retry a session's messages unless already typing beside the ticks.
    /// Answer whether its outbox is now clear of held messages.
    pub(crate) async fn retry_held(&self, s: &Session) -> Answer<bool> {
        if !self.typing(|h| h == s.terminal) {
            self.flush(&[(s, None)]).await?;
        }
        Ok(self.outbox(s).await?.held().is_none())
    }

    /// Tries what each of `sessions` holds beside the ticks, as
    /// [`App::flush`] does, on an app of its own over the same store: no
    /// tick waits on the backend's delivery (factorium#311). The next tick reads how
    /// each went from its outbox. A session typed at beside already is left
    /// to the look after that ended.
    pub(crate) fn flush_beside<'a>(&self, sessions: impl IntoIterator<Item = &'a Session>) -> Answer<()> {
        let sessions: Vec<Session> =
            sessions.into_iter().filter(|s| !self.typing(|h| h == s.terminal)).cloned().collect();
        if sessions.is_empty() {
            return Ok(());
        }
        let app = self.alike()?;
        let terminals = sessions.iter().map(|s| s.terminal.clone()).collect();
        let run = Task::blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a tokio runtime");
            runtime.block_on(app.flush(&sessions.iter().map(|s| (s, None)).collect::<Vec<_>>())).map(drop)
        });
        self.beside_add(Work::Typing(Typing { terminals, run }));
        Ok(())
    }

    /// Takes each typing beside the ticks that ended: answers the first
    /// failure among them, so a tick that reads them fails as it would
    /// have typing itself.
    pub(crate) async fn typed_beside(&self) -> Answer<()> {
        let mut failed = Ok(());
        for t in self.beside_collect::<Typing>(|_| true) {
            let ran = t.run.result().await.unwrap_or_else(|e| Err(Refusal::new("panicked", e.to_string())));
            failed = failed.and(ran);
        }
        failed
    }

    /// Whether a session at a terminal `at` picks is typed at beside the ticks now.
    pub(crate) fn typing(&self, at: impl Fn(&str) -> bool) -> bool {
        self.beside_any::<Typing>(|t| !t.run.is_ended() && t.terminals.iter().any(|h| at(h)))
    }

    /// Until each typing beside the ticks at a terminal `at` picks ended.
    async fn after_typing(&self, at: impl Fn(&str) -> bool) {
        self.until_ended(|w| Typing::peek(w).is_some_and(|t| t.terminals.iter().any(|h| at(h)))).await
    }

    /// `factorium outbox`: what was passed to worker `worker`'s session, or
    /// the watch's, and how each delivery went, oldest first.
    pub async fn outbox_of(&self, worker: Option<Uuid>) -> Answer {
        let terminal = match worker {
            Some(id) => self.state::<w::Workers>(id).await?.started.map(|st| st.terminal),
            None => self.state::<Watches>(watch_id()).await?.session.map(|st| st.terminal),
        };
        let terminal = terminal.ok_or_else(|| Refusal::new("no_session", "no such session"))?;
        let messages = self.state::<Outboxes>(outbox_id(&terminal)).await?.messages;
        Ok(json!({ "terminal": terminal, "messages": messages }))
    }

    /// Session `s`'s outbox.
    pub(crate) async fn outbox(&self, s: &Session) -> Answer<Outbox> {
        self.state::<Outboxes>(outbox_id(&s.terminal)).await
    }

    /// Tries each message each session has still to be tried, oldest first;
    /// `now`: its message `n` stops the running turn first. What comes after
    /// a brief still held waits on it: a comment goes into the brief, word
    /// that the body changed is there already, anything else is refused as
    /// the brief was. The sessions are typed at
    /// at once, each one's next message on a thread of its own: the backend waits
    /// on a busy agent for its whole window (factorium#279). Answers, by
    /// session, how its message `n` went.
    pub(crate) async fn flush(&self, asked: &[(&Session, Option<(u64, bool)>)]) -> Answer<Vec<Option<Outcome>>> {
        // What is typed at a session here is never typed there too.
        self.after_typing(|h| asked.iter().any(|(s, _)| s.terminal == h)).await;
        let mut each = Vec::new();
        for (s, now) in asked {
            let worker = match s.worker {
                Some(id) => Some(self.state::<w::Workers>(id).await?),
                None => None,
            };
            let pending = self.outbox(s).await?.messages.into_iter().filter(Message::pending).collect();
            each.push(Flushing { s, now: *now, worker, pending, blocked: None, told: None });
        }
        loop {
            let next: Vec<(usize, Message)> =
                each.iter_mut().enumerate().filter_map(|(i, f)| f.pending.pop_front().map(|m| (i, m))).collect();
            if next.is_empty() {
                break;
            }
            let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
                let each = &each;
                let running: Vec<_> =
                    next.iter().map(|(i, m)| scope.spawn(move || self.try_one(&each[*i], m))).collect();
                running.into_iter().map(|r| r.join().expect("a try does not panic")).collect()
            });
            for ((i, m), outcome) in next.into_iter().zip(outcomes) {
                let f = &mut each[i];
                self.submit::<TryMessage>(Try { terminal: f.s.terminal.clone(), n: m.n, outcome: outcome.clone() })
                    .await?;
                let m = Message { outcome: Some(outcome.clone()), ..m };
                // A notice missed waits for the next look, one queued for its
                // session's turn to end; what follows either here is typed as
                // if it were not there.
                if m.pending() && !matches!(outcome, Outcome::Missed { .. } | Outcome::Queued) {
                    f.blocked = Some((m.from.clone(), outcome.clone()));
                }
                if let (Some(worker), Some(why)) = (f.s.worker, m.lost()) {
                    match self.submit::<w::Wait>(w::Because { worker, why }).await {
                        // An ended worker waits for no one.
                        Err(r) if r.code == "ended" => {}
                        other => other?,
                    }
                }
                if f.now.is_some_and(|(n, _)| n == m.n) {
                    f.told = Some(outcome);
                }
            }
        }
        Ok(each.into_iter().map(|f| f.told).collect())
    }

    /// How one try of message `m` of the session `f` flushes goes.
    fn try_one(&self, f: &Flushing, m: &Message) -> Outcome {
        let s = f.s;
        match (&f.blocked, &m.from) {
            (Some((Sender::Brief, _)), Sender::Comment | Sender::Role) => {
                let brief = s.which.brief().unwrap_or_default();
                add_to_brief(brief, &m.text)
                    .map_or_else(|e| not_typed("io", format!("its brief {brief}: {e}")), |()| Outcome::Brief)
            }
            // Its brief already holds the body as it is now.
            (Some((Sender::Brief, _)), Sender::Body) => Outcome::Brief,
            (Some((_, held)), _) => held.clone(),
            (None, _) => match self.held(s, f.worker.as_ref()) {
                Some(held) => held,
                None => self.deliver(s, m, f.now == Some((m.n, true))),
            },
        }
    }

    /// Whether what is for session `s` is held, not typed: its engine is at
    /// its limit, the one its `worker` is parked on and ran no turn since, or
    /// a new one its screen says now; typed there, a message would start no
    /// turn. A worker's only: its reset is what sends it back.
    fn held(&self, s: &Session, worker: Option<&w::Worker>) -> Option<Outcome> {
        let worker = worker?;
        let until = match worker.parked_on().filter(|l| l.until > self.now() && !self.ran_since(s, l)) {
            Some(l) => l.until,
            None => {
                let Term::Running(screen) = self.host.backend(&s.backend).screen(&s.terminal) else { return None };
                let stop = s.harness.stopped(&screen);
                let Sight::Limit { until, .. } = self.new_limit(stop, worker.limit.as_ref())? else { return None };
                until
            }
        };
        Some(Outcome::Held { until, why: format!("its engine is at its limit until it resets at {until} (ms)") })
    }

    /// Types one message at its session. A brief is typed and no more; any
    /// other is watched for the turn it starts, and checked against the
    /// session's turn: it waits behind a running turn, or it missed. One
    /// queued before is typed again only once that turn is over and the
    /// session did not read it (factorium#289).
    fn deliver(&self, s: &Session, m: &Message, now: bool) -> Outcome {
        // A notice missed, or a message queued, before may have been taken
        // since: it is not typed twice.
        if matches!(m.outcome, Some(Outcome::Missed { .. } | Outcome::Queued)) && self.took(s, m) {
            return Outcome::Submitted;
        }
        if m.outcome == Some(Outcome::Queued) && matches!(self.turn(s), Some(Turn::Open { .. })) {
            if self.now() - m.at < QUEUED_MS {
                return Outcome::Queued;
            }
            let why = format!(
                "it waited queued behind its running turn {} min and the session did not read it",
                QUEUED_MS / 60_000
            );
            return Outcome::Missed { why };
        }
        if let Err(r) = self.up(s) {
            return not_typed(r.code, r.message);
        }
        let backend = self.host.backend(&s.backend);
        if m.from == Sender::Brief {
            return backend.send(&s.terminal, &m.text).map_or_else(|e| not_typed("backend", e), |()| Outcome::Typed);
        }
        let since = (self.now() / 1000).saturating_sub(1) as u64;
        let key = now.then(|| s.harness.interrupt());
        let seen = match backend.deliver(&s.terminal, &m.text, key) {
            Ok(seen) => seen,
            Err(e) => return not_typed("backend", e),
        };
        if seen == Delivery::Submitted {
            return Outcome::Submitted;
        }
        // A backend that saw no turn start (it has no wait for one, or missed
        // a fast turn) leaves the session's own file to confirm whether the
        // prompt was taken.
        let clock = self.host.clock();
        let deadline = clock.now().saturating_add(if m.from.notice() { 0 } else { GRACE_MS });
        loop {
            if self.prompted(s, &m.text, since) == Some(true) {
                return Outcome::Submitted;
            }
            if matches!(self.turn(s), Some(Turn::Open { .. })) {
                return Outcome::Queued;
            }
            let left = deadline.saturating_sub(clock.now());
            if left <= 0 {
                break;
            }
            clock.wait(left.min(1000) as u64);
        }
        let shows = match backend.screen(&s.terminal) {
            Term::Running(screen) => {
                screen.iter().rev().take(3).rev().map(|r| r.trim()).collect::<Vec<_>>().join(" / ")
            }
            _ => "unreadable".into(),
        };
        Outcome::Missed { why: format!("typed, it started no turn and none runs; its screen ends: {shows}") }
    }
}

/// The typing beside the ticks at some sessions ([`App::flush_beside`]).
pub(crate) struct Typing {
    terminals: Vec<String>,
    pub(crate) run: Task<Answer<()>>,
}

/// A session being flushed: what it has still to be tried this flush, what
/// holds the rest up, and how the message it was asked of went.
struct Flushing<'a> {
    s: &'a Session,
    now: Option<(u64, bool)>,
    worker: Option<w::Worker>,
    pending: std::collections::VecDeque<Message>,
    blocked: Option<(Sender, Outcome)>,
    told: Option<Outcome>,
}

/// How long a session has, after the backend's delivery, to write the
/// prompt it took: what a backend with no wait for a turn's start relies on.
const GRACE_MS: i64 = 10_000;

/// What a sender who waits on the answer hears: the refusal of a message
/// not typed.
pub(crate) fn heard(outcome: Outcome) -> Answer<Outcome> {
    match outcome {
        Outcome::NotTyped { code, why } => Err(Refusal::new(&code, why)),
        other => Ok(other),
    }
}

fn not_typed(code: impl Into<String>, why: impl Into<String>) -> Outcome {
    Outcome::NotTyped { code: code.into(), why: why.into() }
}

/// A message as it is typed: opened as its sender's, on one line.
fn format_message(from: &Sender, text: &str) -> String {
    if *from == Sender::Brief {
        return text.into();
    }
    let text = format!("{}{text}", from.prefix());
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ")
}

/// Adds a comment, or word that its role changed, to a brief not yet
/// handed, under its own heading: a comment without its prefix, the word
/// with its own.
fn add_to_brief(brief: &str, typed: &str) -> std::io::Result<()> {
    const HEAD: &str = "\n## Comments since\n\n";
    let text = typed.strip_prefix(&Sender::Comment.prefix()).unwrap_or(typed);
    let mut b = std::fs::read_to_string(brief)?;
    if !b.contains(HEAD) {
        b.push_str(HEAD);
    }
    b.push_str(&format!("- {text}\n"));
    std::fs::write(brief, b)
}
