//! A harness session, from open to a confirmed close: the one module that
//! reaches Orca's terminals. It opens a session's terminal (the kit's pick,
//! its harness's launch line); sees what it is doing from its screen and its
//! session files (the session file is the turn); passes it messages through
//! its outbox ([`outbox`]), typed only once its harness is up; and closes it, confirmed against Orca's list of
//! terminals, a failed close recorded. Doctor's orphans are read from that
//! same list.

mod health;
mod launch;
mod outbox;
mod shell;

use factorium_domain::doctor::{Terminal, Unclosed};
use factorium_domain::health::Sight;
use factorium_domain::tracker;
use factorium_domain::watch::{self, EndWatch, Watch, Watches, watch_id};
use factorium_domain::when::next_wall;
use factorium_domain::worker::{self as w, Status};
use factorium_harness::{Handed, Harness, Home, Stop, Turn, Which};
use factorium_host::Term;
use factum::Uuid;

pub use launch::{Caller, DB_ENV};
pub(crate) use launch::{Opened, Pick, Role, SessionEnv};
pub(crate) use outbox::{Typing, heard};

use crate::kept::WorkerBranch;
use crate::{Answer, App, Refusal};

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
            backend: backend.filter(|s| !s.trim().is_empty()).unwrap_or(factorium_host::DEFAULT_BACKEND).into(),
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
            backend: st
                .backend
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(factorium_host::DEFAULT_BACKEND)
                .into(),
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

    /// The watch's session, if one was started.
    pub(crate) fn watch_session(&self, watch: &Watch) -> Option<Session> {
        let (dir, brief) = self.watch_home();
        let harness = watch.harness.as_deref().and_then(Harness::read)?;
        Some(Session {
            terminal: watch.terminal.clone()?,
            backend: watch
                .backend
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(factorium_host::DEFAULT_BACKEND)
                .into(),
            worker: None,
            harness,
            home: self.recorded_home(harness, watch.account.as_deref(), watch.home.as_deref()),
            which: Which::Handed(Handed::new(&dir.to_string_lossy(), &dir.to_string_lossy(), &brief.to_string_lossy())),
        })
    }

    /// Whether a session's terminal is gone (its program ended, or Orca no
    /// longer knows it). `Err`: Orca gave no answer to tell, and why.
    pub(crate) fn gone(&self, s: &Session) -> Result<bool, String> {
        match self.host.backend(&s.backend).screen(&s.terminal) {
            Term::Running(_) => Ok(false),
            Term::Exited => Ok(true),
            Term::Unreadable(why) => Err(why),
        }
    }

    /// What a session is doing, seen from outside; `None`: backend did not
    /// answer, so nothing is known. A limit in the words `past` (one seen
    /// before, still on its screen) is no limit now.
    fn see(&self, s: &Session, past: Option<&str>) -> Option<Sight> {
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
                if let Some((said, until, window)) = self.new_limit(stop, past) {
                    return Some(Sight::Limit { said, until, window });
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
    /// in other words than `past` (a limit seen before, still on it): those
    /// words, when it resets, in ms, and the window it spent.
    fn new_limit(&self, stop: Option<Stop>, past: Option<&str>) -> Option<(String, i64, Option<String>)> {
        match stop {
            Some(Stop::Limit { said, resets_in_ms, window }) if past != Some(said.as_str()) => {
                Some((said, self.now() + resets_in_ms, window.map(String::from)))
            }
            _ => None,
        }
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
    pub(crate) async fn unrecorded(&self) -> Answer<Vec<factorium_domain::doctor::Unrecorded>> {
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
            found.push(factorium_domain::doctor::Unrecorded {
                worker: r.worker.to_string(),
                issue: format!("{}#{}", st.checkout, st.number),
                harness: st.harness.clone(),
                home: s.home.path().to_string_lossy().into_owned(),
                worktree: st.worktree.clone(),
            });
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
                Term::Unreadable(why) => return Err(Refusal::new("orca", why)),
            };
            if let Some(why) = s.harness.not_up(&screen) {
                return Err(Refusal::new("not_up", format!("its harness is not up: {why}")));
            }
            let Some((asks, key)) = s.harness.asking(&screen) else { return Ok(()) };
            if dismissed == DISMISS_TRIES {
                return Err(Refusal::new("not_up", format!("its harness asks and stays asking: {asks}")));
            }
            self.host.backend(&s.backend).press(&s.terminal, key).map_err(crate::fail("orca"))?;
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
        let bin = backend.filter(|s| !s.trim().is_empty()).unwrap_or(factorium_host::DEFAULT_BACKEND);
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
        let cleared = self.backend_of(st.backend.as_deref()).clear(std::path::Path::new(&st.worktree));
        let failed = closed.and(cleared.map_err(|why| format!("its worktree's tabs stay: {why}"))).err();
        match self.submit::<w::NoteClosed>(w::Closed { worker, failed: failed.clone() }).await {
            Err(r) if r.code == "ended" || r.code == "no_worker" => Ok(failed),
            other => other.map(|()| failed),
        }
    }

    /// Closes the watch's session's terminal, if it has one, and records it
    /// has no session; answers that terminal.
    pub(crate) async fn close_watch_session(&self) -> Answer<Option<String>> {
        let watch = self.state::<Watches>(watch_id()).await?;
        let Some(t) = &watch.terminal else { return Ok(None) };
        let failed = self.close_terminal_on(watch.backend.as_deref(), t).err();
        self.submit::<EndWatch>(watch::Ended { failed }).await?;
        Ok(Some(t.clone()))
    }

    /// Orca's terminals this database's factorium opened (a worker's, ended
    /// or not, or a watch session's) that neither a live worker nor the
    /// watch's session now holds, as (handle, title); and, apart from them,
    /// those whose close failed that Orca lists still, as (handle, title,
    /// why). A terminal another daemon, on another database, opened is
    /// never this one's, whatever its title. Orca unreadable: no orphans
    /// known, and every failed close as recorded.
    pub(crate) async fn orphans(&self, watch: &Watch) -> Answer<Orphans> {
        let (mut opened, mut held) = (watch.opened.clone(), Vec::new());
        let unclose =
            |handle: &str, title: String, why: &str| Unclosed { handle: handle.into(), title, why: why.into() };
        let mut unclosed: Vec<Unclosed> =
            watch.unclosed.iter().map(|(t, why)| unclose(t, launch::WATCH_TITLE.into(), why)).collect();
        for r in self.rows(tracker::workers(None, true)).await? {
            if r.state.status != Status::Ended {
                held.push(r.terminal.clone());
            }
            if let Some(why) = r.close_failed {
                unclosed.push(unclose(&r.terminal, format!("{}#{}", r.checkout, r.number), &why));
            }
            opened.push(r.terminal);
        }
        held.extend(watch.terminal.clone());
        let backend = self.refresh_backend().await;
        let Ok(listed) = self.terminals_on(&backend) else { return Ok((Vec::new(), unclosed)) };
        unclosed.retain(|u| listed.iter().any(|(l, _)| *l == u.handle) && !held.contains(&u.handle));
        let orphans = listed
            .into_iter()
            .filter(|(h, _)| opened.contains(h) && !held.contains(h) && !unclosed.iter().any(|u| u.handle == *h))
            .map(|(handle, title)| Terminal { handle, title })
            .collect();
        Ok((orphans, unclosed))
    }
}

/// Doctor's orphans and the terminals whose close failed.
pub(crate) type Orphans = (Vec<Terminal>, Vec<Unclosed>);

/// A screen's hash: whether it changed between two looks.
fn hash(screen: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    screen.hash(&mut h);
    h.finish()
}
