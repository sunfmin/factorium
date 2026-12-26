//! A harness session, from open to a confirmed close: the one module that
//! reaches the backend's terminals. It opens a session's terminal (the kit's pick,
//! its harness's launch line); sees what it is doing from its screen and its
//! session files (the session file is the turn); passes it messages through
//! its outbox ([`outbox`]), typed only once its harness is up; and closes it, confirmed against the backend's list of
//! terminals, a failed close recorded. Doctor's orphans are read from that
//! same list.

mod launch;
mod outbox;
mod tell;

use std::path::Path;

use factorium_domain::health::{Observation, Observe, ReaderEnded, Sight, Verdict, reads_stdin};
use factorium_domain::issue::Author;
use factorium_domain::kit::{HarnessNote, LimitHarness};
use factorium_domain::outbox::{HoldTaken, HoldTakenMessages, Message, Sender};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::tracker;
use factorium_domain::watch::{self, EndWatch, Found, Watch, Watches, watch_id};
use factorium_domain::when::{minutes, next_wall, utc};
use factorium_domain::worker::{self as w, Started, Status, Worker};
use factorium_harness::{Handed, Harness, Home, Stop, Turn, Which};
use factorium_host::Term;
use factum::{Uuid, Value};
use serde_json::json;

pub use launch::{Caller, DB_ENV, conversation};
pub(crate) use launch::{Opened, Pick, Role, SessionEnv, cheap_steps};
pub(crate) use outbox::{Typing, heard};

use crate::kept::WorkerBranch;
use crate::life::End;
use crate::load::Share;
use crate::work::Live;
use crate::{Answer, App, Refusal, Want};

/// How long before its limit is first seen a message its engine took may
/// have met it instead of being read (agy ends that turn at once on its
/// quota): one submitted since then is held again, ms.
const TAKEN_MS: i64 = 10 * 60 * 1000;

/// How many times a question a harness opened mid-session is dismissed
/// before what is typed is given up.
const DISMISS_TRIES: u32 = 3;

/// One harness session, as it was started.
#[derive(Clone)]
pub(crate) struct Session {
    terminal: String,
    backend: String,
    /// The worker it is, if it is a worker's.
    worker: Option<Uuid>,
    harness: Harness,
    /// Where it keeps its files, as its start decided ([`Harness::home`]).
    home: Home,
    /// Which of its harness's sessions it is: what its turn and the prompts
    /// it took are read from.
    which: Which,
}

impl Session {
    /// The owner chat's session `id` of `harness`, in `terminal`, keeping
    /// its files in `home`.
    pub(crate) fn of_chat(terminal: &str, backend: Option<&str>, harness: Harness, home: Home, id: &str) -> Session {
        Session {
            terminal: terminal.into(),
            backend: factorium_host::opened_on(backend).into(),
            worker: None,
            harness,
            home,
            which: Which::Named(id.into()),
        }
    }

    /// Its terminal's handle.
    pub(crate) fn terminal(&self) -> &str {
        &self.terminal
    }

    /// The backend CLI that opened its terminal.
    pub(crate) fn backend(&self) -> &str {
        &self.backend
    }
}

impl App {
    /// Where a session of `harness` keeps its files, `account` the home this
    /// host keeps for its account's bound login, if one: decided at its
    /// start, and recorded there.
    pub(crate) fn home_at(&self, harness: Harness, account: Option<&std::path::Path>) -> Home {
        harness.home(&self.host.home(), account, &self.data().kept(harness.key()))
    }

    /// Where a session started on `account` keeps its files: the home its
    /// start record keeps, `recorded`. A record from before homes were
    /// recorded has none, and its home is decided once more here, as its
    /// start decided it, without asking stablehand: a bound login's
    /// session was started in the directory this host keeps for the
    /// account (`Data::kept_on`), so that directory, where it is there, is
    /// its home. That reading serves only attempts started before the home
    /// was recorded; once none is live, it is dead code to delete.
    fn recorded_home(&self, harness: Harness, account: Option<&str>, recorded: Option<&str>) -> Home {
        if let Some(home) = recorded {
            return Home::recorded(home);
        }
        let kept = account.map(|a| self.data().kept_on(harness.key(), a)).filter(|d| d.is_dir());
        self.home_at(harness, kept.as_deref())
    }

    /// Worker `worker`'s session.
    pub(crate) fn worker_session(&self, worker: Uuid, st: &w::Started) -> Answer<Session> {
        let harness = Harness::read(&st.harness).ok_or_else(|| Refusal::new("no_harness", st.harness.clone()))?;
        Ok(Session {
            terminal: st.terminal.clone(),
            backend: factorium_host::opened_on(st.backend.as_deref()).into(),
            worker: Some(worker),
            harness,
            home: self.recorded_home(harness, st.account.as_deref(), st.home.as_deref()),
            which: Which::Handed(self.handed(st)),
        })
    }

    /// Worker session `st` as its harness's files know it: where it started,
    /// its worktree and its brief.
    fn handed(&self, st: &w::Started) -> Handed {
        let name = WorkerBranch { checkout: st.checkout.clone(), number: st.number, attempt: st.attempt }.worker();
        Handed::new(&self.data().worker_start(&name).to_string_lossy(), &st.worktree, &st.brief)
    }

    /// The watch's session `st`; `None`: its harness is not known.
    pub(crate) fn watch_session(&self, st: &watch::Started) -> Option<Session> {
        let (dir, brief) = self.watch_home();
        let harness = Harness::read(&st.harness)?;
        Some(Session {
            terminal: st.terminal.clone(),
            backend: factorium_host::opened_on(st.backend.as_deref()).into(),
            worker: None,
            harness,
            home: self.recorded_home(harness, st.account.as_deref(), st.home.as_deref()),
            which: Which::Handed(Handed::new(&dir.to_string_lossy(), &dir.to_string_lossy(), &brief.to_string_lossy())),
        })
    }

    /// Whether a session's terminal is gone (its program ended, or the backend no
    /// longer knows it). `Err`: the backend gave no answer to tell, and why.
    pub(crate) fn gone(&self, s: &Session) -> Result<bool, String> {
        match self.host.backend(&s.backend).screen(&s.terminal) {
            Term::Running(_) => Ok(false),
            Term::Exited => Ok(true),
            Term::Unreadable(why) => Err(why),
        }
    }

    /// What a session is doing, seen from outside; `None`: backend did not
    /// answer, so nothing is known. The limit `past` (one seen before),
    /// still on its screen, is no limit now.
    pub(crate) fn see(&self, s: &Session, past: Option<&w::Limit>) -> Option<Sight> {
        let screen = match self.host.backend(&s.backend).screen(&s.terminal) {
            Term::Running(screen) => screen,
            Term::Exited => return Some(Sight::Gone),
            Term::Unreadable(_) => return None,
        };
        match s.harness.stopped(&screen) {
            Some(Stop::Quota(said, at)) => {
                let now = self.now();
                let until = at.and_then(|at| next_wall(now, self.host.utc_offset(now), at.date, at.minute));
                return Some(Sight::Quota(said, until));
            }
            Some(Stop::Refused(said)) => return Some(Sight::Stopped(said)),
            stop => {
                if let Some(limit) = self.new_limit(stop, past) {
                    return Some(limit);
                }
            }
        }
        if let Some(why) = s.harness.not_up(&screen) {
            return Some(Sight::Down(why));
        }
        Some(match self.turn(s) {
            Some(Turn::Open { .. }) => Sight::Open(hash(&screen)),
            Some(Turn::Closed { since, .. }) => Sight::Closed(Some(since as i64 * 1000)),
            None => Sight::Closed(None),
        })
    }

    /// The limit a session's screen says its engine is at (its `stop`), but
    /// not `past` (one seen before) still on it, in its words or, just reset,
    /// by its time ([`w::Limit::lingers`]): a [`Sight::Limit`], until its
    /// reset in ms, a paused engine's on the host's own clock.
    fn new_limit(&self, stop: Option<Stop>, past: Option<&w::Limit>) -> Option<Sight> {
        let now = self.now();
        let words = past.map(|l| l.said.as_str());
        match stop {
            Some(Stop::Limit { said, resets_in_ms, window }) if words != Some(said.as_str()) => {
                Some(Sight::Limit { said, until: now + resets_in_ms, window: window.map(String::from), goes_on: false })
            }
            Some(Stop::Paused { said, until: wall }) if words != Some(said.as_str()) => {
                let until = next_wall(now, self.host.utc_offset(now), wall.date, wall.minute)?;
                if past.is_some_and(|l| l.lingers(until, wall.date.is_some(), now)) {
                    return None;
                }
                Some(Sight::Limit { said, until, window: None, goes_on: true })
            }
            _ => None,
        }
    }

    /// Whether session `s` began a turn after its `limit` was seen: its
    /// engine is not at it, whatever its screen still shows.
    pub(crate) fn ran_since(&self, s: &Session, limit: &w::Limit) -> bool {
        matches!(self.turn(s), Some(Turn::Open { since: at } | Turn::Closed { started: Some(at), .. }) if at as i64 * 1000 > limit.at)
    }

    /// Whether session `s`, parked on `limit`, is still at it: so unless it
    /// ran a turn since, or its screen is read and shows none.
    pub(crate) fn at_limit(&self, s: &Session, limit: &w::Limit) -> bool {
        !self.ran_since(s, limit) && !matches!(self.see(s, None), Some(Sight::Open(_) | Sight::Closed(_)))
    }

    /// What worker session `st` spent, as its session files say now; `None`:
    /// its harness's files do not say, or none is there.
    pub(crate) fn spent(&self, st: &w::Started) -> Option<w::Tokens> {
        let harness = Harness::read(&st.harness)?;
        let home = self.recorded_home(harness, st.account.as_deref(), st.home.as_deref());
        let (input, output) = harness.spent(&home, &self.handed(st))?;
        Some(w::Tokens { input, output })
    }

    /// Whether worker `worker`'s session files say its turn ended: idle at
    /// its prompt. No live session, or no file that says: not.
    pub(crate) async fn at_prompt(&self, worker: Uuid) -> Answer<bool> {
        let Some(live) = self.live_or_none(worker, crate::Want::Any).await? else { return Ok(false) };
        Ok(matches!(self.turn(&live.session), Some(Turn::Closed { .. })))
    }

    /// Each live worker past its first turn (asking to land or to finish,
    /// or waiting) whose session files say no turn: its home holds no
    /// session file of its worktree.
    async fn unrecorded(&self) -> Answer<Vec<Found>> {
        let mut found = Vec::new();
        for r in self.rows(tracker::workers(None, false)).await? {
            if matches!(r.state.status, Status::Working | Status::Ended) {
                continue;
            }
            let wk = self.state::<w::Workers>(r.worker).await?;
            let Some(st) = wk.started.as_ref() else { continue };
            let Ok(s) = self.worker_session(r.worker, st) else { continue };
            if self.turn(&s).is_some() {
                continue;
            }
            let (worker, issue) = (r.worker, format!("{}#{}", st.checkout, st.number));
            let (harness, home, worktree) = (&st.harness, s.home.path().display(), &st.worktree);
            found.push(Found::new(
                format!("unrecorded:{worker}"),
                format!(
                    "worker {worker} on {issue} has run a turn, yet {home}, where its {harness} session's files are read, \
                     holds none of {worktree}: each message the backend's look does not see taken is called missed, and a \
                     restart never resumes it"
                ),
                "find where its session writes (the home its terminal's line gives it) and open an issue on factorium: \
                 `Harness::home` must answer that home. Meanwhile read its screen for what it took",
            ));
        }
        Ok(found)
    }

    /// The turn a session's files say it is in.
    pub(crate) fn turn(&self, s: &Session) -> Option<Turn> {
        s.harness.turn(&s.home, &s.which)
    }

    /// Whether a session's files say it took `said` as a prompt at or after `since` (epoch s).
    fn prompted(&self, s: &Session, said: &str, since: u64) -> Option<bool> {
        s.harness.prompted(&s.home, &s.which, said, since)
    }

    /// Refuses unless a session's harness is up in its terminal, ready to be
    /// typed at: typed at a shell, a line is a command it runs. A question
    /// its harness opened on its own mid-session is dismissed with its own
    /// key first: what is typed there never reaches the prompt.
    pub(crate) fn up(&self, s: &Session) -> Answer<()> {
        let mut dismissed = 0;
        loop {
            let screen = match self.host.backend(&s.backend).screen(&s.terminal) {
                Term::Running(screen) => screen,
                Term::Exited => return Err(Refusal::new("gone", "its session's terminal is gone")),
                Term::Unreadable(why) => return Err(Refusal::new("backend", why)),
            };
            if let Some(why) = s.harness.not_up(&screen) {
                return Err(Refusal::new("not_up", format!("its harness is not up: {why}")));
            }
            let Some((asks, key)) = s.harness.asking(&screen) else { return Ok(()) };
            if dismissed == DISMISS_TRIES {
                return Err(Refusal::new("not_up", format!("its harness asks and stays asking: {asks}")));
            }
            self.host.backend(&s.backend).press(&s.terminal, key).map_err(crate::fail("backend"))?;
            dismissed += 1;
        }
    }

    /// The backend's terminals now, as (handle, title): what confirms a close, and
    /// what doctor's orphans are read from.
    fn terminals_on(&self, backend: &str) -> Result<Vec<(String, String)>, String> {
        self.host.backend(backend).terminals()
    }

    /// Closes a terminal on `backend`, confirmed: the backend no longer lists it.
    pub(crate) fn close_terminal_on(&self, backend: Option<&str>, terminal: &str) -> Result<(), String> {
        let bin = factorium_host::opened_on(backend);
        let refused = self.host.backend(bin).close(terminal).err();
        let still = match self.terminals_on(bin) {
            Ok(listed) if !listed.iter().any(|(h, _)| h == terminal) => return Ok(()),
            Ok(_) => format!("{bin} lists it still after its close"),
            Err(why) => format!("{bin}'s terminals could not be listed to confirm its close: {why}"),
        };
        Err(refused.map_or(still.clone(), |r| format!("{bin} refused to close it ({r}); {still}")))
    }

    /// Closes a worker's terminal and records how that went; answers why it
    /// is not closed, if it is not.
    pub(crate) async fn close_worker_session(&self, worker: Uuid, st: &w::Started) -> Answer<Option<String>> {
        let closed = self.close_terminal_on(st.backend.as_deref(), &st.terminal);
        let cleared = self.backend_of(st.tree_backend()).clear(std::path::Path::new(&st.worktree));
        let failed = closed.and(cleared.map_err(|why| format!("its worktree's tabs stay: {why}"))).err();
        match self.submit::<w::NoteClosed>(w::Closed { worker, failed: failed.clone() }).await {
            Err(r) if r.code == "ended" || r.code == "no_worker" => Ok(failed),
            other => other.map(|()| failed),
        }
    }

    /// Closes the watch's session's terminal, if it has one, and records it
    /// has no session; answers that terminal.
    pub(crate) async fn close_watch_session(&self) -> Answer<Option<String>> {
        let Some(st) = self.state::<Watches>(watch_id()).await?.session else { return Ok(None) };
        let failed = self.close_terminal_on(st.backend.as_deref(), &st.terminal).err();
        self.submit::<EndWatch>(failed).await?;
        Ok(Some(st.terminal))
    }

    /// Orphans come before worktrees in a round. Unrecorded sessions and failed
    /// closes come after them. One terminal listing judges both kinds of close.
    pub(crate) async fn session_findings(
        &self,
        watch: &Watch,
        backend: &str,
        f: &mut Vec<Found>,
    ) -> Answer<Vec<Found>> {
        let (mut opened, mut held) = (watch.opened.clone(), Vec::new());
        let mut failed: Vec<_> =
            watch.unclosed.iter().map(|(t, why)| (t.clone(), launch::WATCH_TITLE.to_string(), why.clone())).collect();
        for r in self.rows(tracker::workers(None, true)).await? {
            if r.state.status != Status::Ended {
                held.push(r.terminal.clone());
            }
            if let Some(why) = r.close_failed {
                failed.push((r.terminal.clone(), format!("{}#{}", r.checkout, r.number), why));
            }
            opened.push(r.terminal);
        }
        held.extend(watch.session.as_ref().map(|st| st.terminal.clone()));
        // An unreadable list confirms no close and proves no orphan. Never
        // claim another database's terminal on the strength of its title.
        if let Ok(listed) = self.terminals_on(backend) {
            failed.retain(|(h, _, _)| listed.iter().any(|(l, _)| l == h) && !held.contains(h));
            for (handle, title) in listed {
                if opened.contains(&handle) && !held.contains(&handle) && !failed.iter().any(|(h, _, _)| *h == handle) {
                    f.push(Found::new(
                        format!("orphan:{handle}"),
                        format!("terminal {handle} ({title}) is factorium's, but no live worker or the watch holds it"),
                        format!("close it: `{} terminal close --handle {handle}`", backend),
                    ));
                }
            }
        }
        let mut rest = self.unrecorded().await?;
        for (handle, title, why) in failed {
            rest.push(Found::new(
                format!("unclosed:{handle}"),
                format!("factorium closed terminal {handle} ({title}), and it is not closed: {why}"),
                format!("close it: `{} terminal close --handle {handle}`", backend),
            ));
        }
        Ok(rest)
    }
}

/// A screen's hash: whether it changed between two looks.
fn hash(screen: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    screen.hash(&mut h);
    h.finish()
}

impl App {
    /// Tries again what each live worker's session holds, beside the ticks.
    pub(crate) async fn retry_workers(&self, workers: &[Uuid]) -> Answer<()> {
        self.typed_beside().await?;
        let mut sessions = Vec::new();
        for &worker in workers {
            let Some(live) = self.live_or_none(worker, Want::Any).await? else { continue };
            if self.outbox(&live.session).await?.messages.iter().any(Message::pending) {
                sessions.push(live.session);
            }
        }
        self.flush_beside(&sessions)
    }

    /// Reads each live worker's screen in parallel, then evaluates health in order.
    pub(crate) async fn workers_health<'a>(
        &self,
        workers: &[Uuid],
        share: impl Fn(Uuid) -> Option<Share<'a>>,
        s: &Settings,
    ) -> Answer<Vec<Value>> {
        let mut lives = Vec::new();
        for &worker in workers {
            lives.extend(self.live_or_none(worker, Want::Any).await?.map(|live| (worker, live)));
        }
        let sights: Vec<(Uuid, Live, Sight)> = std::thread::scope(|scope| {
            let reading: Vec<_> = lives
                .into_iter()
                .map(|(worker, live)| {
                    scope.spawn(move || {
                        let sight = self.see(&live.session, live.limit.as_ref())?;
                        Some((worker, live, sight))
                    })
                })
                .collect();
            reading.into_iter().filter_map(|r| r.join().expect("a screen read does not panic")).collect()
        });
        let mut seen = Vec::new();
        for (worker, live, sight) in sights {
            let share = share(worker);
            if share.is_none() && matches!(sight, Sight::Open(_) | Sight::Closed(_)) {
                continue;
            }
            seen.extend(self.worker_health(worker, live, sight, share.unwrap_or_default(), s).await?);
        }
        Ok(seen)
    }

    /// Records an observation for `worker` and acts on the domain's verdict.
    async fn worker_health(
        &self,
        worker: Uuid,
        live: Live,
        sight: Sight,
        share: Share<'_>,
        s: &Settings,
    ) -> Answer<Option<Value>> {
        let evidence = self.data().evidence(worker, self.now()).to_string_lossy().into_owned();
        let Share { procs, load, quiet, heavy, background } = share;
        let window = match &sight {
            Sight::Limit { window, .. } => window.clone(),
            _ => None,
        };
        let resets = matches!(sight, Sight::Quota(_, Some(_)));
        let issue = self.issue(&live.started.checkout, live.started.number).await?;
        let blocked = self.blockers(&issue).await?.iter().any(|w| w.met.is_none());
        let ran = matches!(sight, Sight::Down(_))
            && (self.outbox(&live.session).await?.arrived(&Sender::Brief) || self.turn(&live.session).is_some());
        let slept_since_closed = match sight {
            Sight::Closed(Some(at)) => self.slept_since(at),
            _ => 0,
        };
        let seen = Observation {
            worker,
            sight,
            load,
            quiet,
            heavy,
            blocked,
            background,
            ran,
            evidence,
            settings: s.clone(),
            awake: Some(self.awake()),
            slept_since_closed,
        };
        match Verdict::of(&self.decide::<Observe>(seen).await?) {
            Verdict::Fine => Ok(None),
            Verdict::Waits { why, hot } => {
                if let Some(path) = hot {
                    Self::write_evidence(procs, worker, Path::new(&path));
                }
                Ok(Some(json!({ "worker": worker, "waits": why })))
            }
            Verdict::Fell { why } => {
                let why = format!("its harness is no longer up in its session: {why}; started again");
                self.end_worker(worker, End::because(why.clone(), true)).await?;
                Ok(Some(json!({ "worker": worker, "ended": "fell", "said": why })))
            }
            Verdict::UsedUp { said, until } => {
                let unbooked = self.rest(&live.started, until, resets, None).await?;
                self.end_worker(worker, End::because(format!("its account is used up: {said}"), true)).await?;
                Ok(Some(unbooked_in(json!({ "worker": worker, "ended": "quota", "said": said }), unbooked)))
            }
            Verdict::EndReader(reader) => self.end_reader(worker, &live, &reader, s.ms(Time::StallBound)).await,
            Verdict::Limited { said, until } => {
                let unbooked = self.rest(&live.started, until, true, window.as_deref()).await?;
                let submitted = live.since.max(self.now() - TAKEN_MS);
                let taken =
                    HoldTaken { terminal: live.session.terminal().to_string(), submitted, queued: live.since, until };
                self.submit::<HoldTakenMessages>(taken).await?;
                Ok(Some(unbooked_in(json!({ "worker": worker, "limited": until, "said": said }), unbooked)))
            }
        }
    }

    async fn end_reader(&self, worker: Uuid, live: &Live, reader: &ReaderEnded, bound: i64) -> Answer<Option<Value>> {
        let ReaderEnded { pid, command, shell, at, .. } = reader;
        let waits = |p: &factorium_host::Proc| {
            p.pid == *pid && p.stdin_open && p.elapsed_s as i64 * 1000 >= bound && reads_stdin(&p.command)
        };
        if !self.host.processes().iter().any(waits) || !self.host.terminate(*pid) {
            return Ok(None);
        }
        let (mins, st) = (minutes(bound), &live.started);
        let note = format!(
            "Ended `{command}` (pid {pid}) at {}: the background shell (pid {shell}) of worker {worker} waited on it, and it had read a stdin that never closes for {mins} min. The rest of the shell's command runs on.",
            utc(*at)
        );
        self.note(&st.checkout, st.number, Author::Factorium, &note).await?;
        let text = format!(
            "ended `{command}` (pid {pid}) in your background shell (pid {shell}): it named no file, so it read a stdin that never closes, and for {mins} min nothing after it ran. The rest of that command runs on now: read its output when it ends. Give such a command a file, or `</dev/null`."
        );
        self.tell(&live.session, Sender::Factorium, &text, false).await?;
        Ok(Some(json!({ "worker": worker, "ended_reader": pid, "command": command })))
    }

    async fn rest(&self, st: &Started, until: i64, resets: bool, window: Option<&str>) -> Answer<Option<String>> {
        match &st.account {
            Some(account) => Ok(self.report_limit(account, resets.then_some(until), window).err()),
            None => {
                self.submit::<LimitHarness>(HarnessNote { harness: st.harness.clone(), until }).await?;
                Ok(None)
            }
        }
    }

    /// Lifts a parked limit early when the worker proves the account is free again.
    pub(crate) fn lift(&self, wk: &Worker) -> Option<String> {
        let now = self.now();
        wk.parked_on().filter(|l| l.until > now)?;
        let account = wk.started.as_ref()?.account.as_deref()?;
        self.report_limit(account, Some(now + 1000), None).err()
    }

    fn write_evidence(procs: &[factorium_host::Proc], worker: Uuid, path: &Path) {
        let tag = worker.to_string();
        let procs: Vec<String> = procs
            .iter()
            .filter(|p| p.worker.as_ref() == Some(&tag))
            .map(|p| format!("{:>7} {:>7} {:>6.1}% {:>9}KiB {}", p.pid, p.ppid, p.cpu, p.rss_kib, p.command))
            .collect();
        let _ = std::fs::create_dir_all(path.parent().expect("a parent"));
        let _ = std::fs::write(path, format!("    pid    ppid    cpu       rss command\n{}\n", procs.join("\n")));
    }
}

/// Attaches `unbooked` when stablehand could not be told of a limit change.
pub(crate) fn unbooked_in(mut seen: Value, unbooked: Option<String>) -> Value {
    if let Some(why) = unbooked {
        seen["unbooked"] = json!(why);
    }
    seen
}
