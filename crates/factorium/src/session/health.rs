//! A worker's health, seen from outside: its observation, which the domain's health rules decide on: what goes wrong
//! goes to the watch; a harness that ran and is not up (a reboot reopened its
//! terminal at a shell) ends its worker, and its issue starts again, resumed
//! in its worktree; a used-up account is told to stablehand and the issue
//! is started again on another; an engine at its limit parks its worker
//! until the reset, told to stablehand of its account, else noted on its
//! harness; a stdin reader its background shell waits on is ended, and the
//! worker told.

use std::path::Path;

use factorium_domain::health::{Observation, Observe, Sight, Verdict};
use factorium_domain::health::{ReaderEnded, reads_stdin};
use factorium_domain::issue::Author;
use factorium_domain::kit::{HarnessNote, LimitHarness};
use factorium_domain::outbox::{HoldTaken, HoldTakenMessages, Message, Sender};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::when::{minutes, utc};
use factorium_domain::worker::{Started, Worker};
use factum::{Uuid, Value};
use serde_json::json;

use crate::life::End;
use crate::load::Share;
use crate::work::Live;
use crate::{Answer, App, Want};

/// How long before its limit is first seen a message its engine took may
/// have met it instead of being read (agy ends that turn at once on its
/// quota): one submitted since then is held again, ms.
const TAKEN_MS: i64 = 10 * 60 * 1000;

impl App {
    /// Tries again what each live worker's session holds, the sessions at
    /// once (factorium#279), beside the ticks: a try waits out the backend's
    /// window for a turn that does not start, and the tick watching the
    /// workers would wait on it. A brief held is tried again
    /// even while its worker waits, as it is its brief. Only sessions that
    /// hold something are typed at.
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

    /// Looks at each live worker of `workers`, with its `share` of the
    /// host: their screens read at once, each on a thread of
    /// its own, so one the backend is slow to answer holds up the tick by one read,
    /// not by all; then each in turn, in `workers`' order, as
    /// [`App::worker_health`] decides. Answers what it found, if anything.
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
        // The backend did not answer one: nothing is known of it this tick.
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
            // An open or closed turn needs a fresh process sample. A lost
            // terminal, fallen harness or spent account is visible without one.
            let share = share(worker);
            if share.is_none() && matches!(sight, Sight::Open(_) | Sight::Closed(_)) {
                continue;
            }
            seen.extend(self.worker_health(worker, live, sight, share.unwrap_or_default(), s).await?);
        }
        Ok(seen)
    }

    /// Decides on one live worker, `live`, as its screen showed `sight`,
    /// with its `share` of the host: the observation is recorded and
    /// decided on in one command, and what it decided is carried out. One
    /// waiting for the watch is looked at too: its engine may be spent.
    /// Answers what it found, if anything.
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
        // A used-up account's reset, where its screen named one, is told.
        let resets = matches!(sight, Sight::Quota(_, Some(_)));
        let issue = self.issue(&live.started.checkout, live.started.number).await?;
        let blocked = self.blockers(&issue).await?.iter().any(|w| w.met.is_none());
        // Read only for a harness not up: whether it ran there before.
        let ran = matches!(sight, Sight::Down(_))
            && (self.outbox(&live.session).await?.arrived(&Sender::Brief) || self.turn(&live.session).is_some());
        let seen =
            Observation { worker, sight, load, quiet, heavy, blocked, background, ran, evidence, settings: s.clone() };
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
            // Parked until the reset; its account, or its harness on the host's
            // own login, starts no worker before it.
            Verdict::Limited { said, until } => {
                let unbooked = self.rest(&live.started, until, true, window.as_deref()).await?;
                // What it took just before is no proof it read it: held again.
                let submitted = live.since.max(self.now() - TAKEN_MS);
                let terminal = live.session.terminal().to_string();
                let taken = HoldTaken { terminal, submitted, queued: live.since, until };
                self.submit::<HoldTakenMessages>(taken).await?;
                Ok(Some(unbooked_in(json!({ "worker": worker, "limited": until, "said": said }), unbooked)))
            }
        }
    }

    /// Ends `reader`, the stdin reader `worker`'s background shell waited on
    /// for `bound` ms, records it on its issue and tells the worker. One
    /// that went on, or whose pid another process has by now, is let be.
    async fn end_reader(&self, worker: Uuid, live: &Live, reader: &ReaderEnded, bound: i64) -> Answer<Option<Value>> {
        let ReaderEnded { pid, command, shell, at } = reader;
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

    /// Worker `st`'s account met its limit: stablehand is told so
    /// (`stablehand limit`), until `until` (ms) where the screen said when it
    /// `resets`, else until stablehand next reads the account, in its
    /// `window` (`None`: the whole account); its harness on the host's own
    /// login starts no worker before `until`. Answers why stablehand could
    /// not be told, if it could not: the worker's end does not wait on it.
    async fn rest(&self, st: &Started, until: i64, resets: bool, window: Option<&str>) -> Answer<Option<String>> {
        match &st.account {
            Some(account) => Ok(self.report_limit(account, resets.then_some(until), window).err()),
            None => {
                self.submit::<LimitHarness>(HarnessNote { harness: st.harness.clone(), until }).await?;
                Ok(None)
            }
        }
    }

    /// The limit `wk` is parked on is over, before the reset it named:
    /// stablehand, told of it, is told its account is free again. A limit
    /// booked replaces the one before, so one that lifts at once does it.
    /// Answers why stablehand could not be told, if it could not.
    pub(crate) fn lift(&self, wk: &Worker) -> Option<String> {
        let now = self.now();
        wk.parked_on().filter(|l| l.until > now)?;
        let account = wk.started.as_ref()?.account.as_deref()?;
        // stablehand refuses a time not to come.
        self.report_limit(account, Some(now + 1000), None).err()
    }

    /// Writes the processes as the reading that found it hot saw them.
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

/// What a tick saw of a worker, with why stablehand could not be told of
/// its account's limit (`unbooked`), if it could not.
pub(crate) fn unbooked_in(mut seen: Value, unbooked: Option<String>) -> Value {
    if let Some(why) = unbooked {
        seen["unbooked"] = json!(why);
    }
    seen
}
