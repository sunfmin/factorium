//! The daemon as a process: one per database, holding a lock on its pid
//! file for its life and through each exec of a newer binary in its place
//! (the descriptor handed on in its environment); started once, then
//! ticking ([`App::tick`]) until stopped; alive while its ticked file is
//! fresh. The tick knows none of this: it answers what it did and what to
//! run next ([`App::after`]).

use factorium_domain::daemon::{self, Start, StartDaemon};
use factorium_domain::heavy::NoteSwapDrain;
use factorium_domain::settings::{Settings, Time};
use factorium_domain::watch::Found;
use factorium_host::fork::Alone;
use serde_json::{Value, json};

use crate::lock::{self, Lock, Taken};
use crate::{Answer, App, Refusal};

/// The descriptor a daemon hands the binary it runs in its place, open on
/// its pid file, whose lock it holds.
const LOCK_FD: &str = "FACTORIUM_DAEMON_LOCK_FD";

/// How soon a stop between ticks is seen, ms on the app's clock.
const STOP_POLL: u64 = 100;

impl App {
    /// The daemon starts: the kit's commands move to stablehand, once; the
    /// programs it needs (git, the backend, and those of the commands stablehand
    /// keeps, else the fallback's) are looked for on its PATH once, and
    /// what is missing is recorded for doctor, not met tick by tick; a
    /// start it died in the middle of is undone, and a worker a person's stop
    /// left is ended ([`App::stop_left`]); the tracker's dead letters
    /// are retried by this binary's code.
    pub async fn daemon_start(&self) -> Answer {
        let moved = self.move_commands().await?;
        let settings = self.settings().await?;
        let mut needed = vec!["git".to_string(), settings.backend().into()];
        let kept = self.kept_commands().map(|k| k.into_values().collect::<Vec<_>>());
        for command in kept.unwrap_or_else(|_| vec![factorium_domain::kit::FALLBACK_COMMAND.into()]) {
            if let Some(program) = command.split_whitespace().next().map(str::to_string)
                && !needed.contains(&program)
            {
                needed.push(program);
            }
        }
        let mut missing: Vec<String> = needed.into_iter().filter(|p| !self.host.programs().found(p)).collect();
        if !missing.is_empty() {
            // One an install has off PATH now is back in seconds, and no later look would clear it.
            let installed = self.host.brew().relinked(self.now());
            missing.retain(|p| !installed.contains(p));
        }
        let path = std::env::var("PATH").unwrap_or_default();
        self.submit::<StartDaemon>(Start { path: path.clone(), missing: missing.clone() }).await?;
        // Waiters of older binaries no longer start once this one runs.
        self.note_rules().await?;
        self.adopt_queued().await?;
        // This process holds no swap back yet: the one before it drained for its own.
        self.submit::<NoteSwapDrain>(None::<String>).await?;
        // Before the first read of the tracker's rows: one a rollback left newer is rebuilt.
        self.settle().await?;
        self.clear_stacks().await?;
        let freed = self.free_unstarted(settings.backend()).await?;
        let stopped = self.stop_left().await?;
        let retried = self.retry_dead_letters().await?;
        self.sweep_decided().await?;
        Ok(
            json!({ "path": path, "missing": missing, "freed": freed, "stopped": stopped, "moved": moved, "retried": retried }),
        )
    }

    /// Each of the tracker's dead letters projected again by this binary's
    /// code: one older code left, as a process of an older binary read an
    /// event a newer one wrote, goes. Answers the events that projected; one
    /// that fails again stays, and doctor names it as before.
    async fn retry_dead_letters(&self) -> Answer<Vec<String>> {
        let tracker = factorium_domain::tracker::TRACKER;
        let mut retried = Vec::new();
        for dead in self.engine.dead_letters(tracker).await? {
            if self.engine.retry_dead_letter(tracker, dead.event).await? {
                retried.push(dead.event.to_string());
            }
        }
        Ok(retried)
    }

    /// `factorium run`: ticks until `stop` is set (on SIGTERM or SIGINT, as
    /// `stop` and launchd send), then ends in order: the tick in progress
    /// finishes, idle work ends, the pid file goes. One daemon runs per
    /// database: it holds a lock on the pid file for its life, and another
    /// is refused while it does, whatever the file says. `handed` is the
    /// descriptor the daemon this process replaced handed it (`handed_lock`).
    pub async fn run(&self, stop: &std::sync::atomic::AtomicBool, handed: Option<i32>) -> Answer {
        let pid = self.data().pid();
        let me = std::process::id().to_string();
        // Held already if this process ran a newly installed binary as the
        // same pid: the lock came through the exec.
        let inherited =
            handed.and_then(|fd| crate::host::procs::inherited(fd, &pid)).filter(|f| f.try_lock().is_ok()).map(Lock);
        let held = match inherited.map_or_else(|| lock::take(&pid, &me), Ok) {
            Ok(held) => held,
            Err(Taken::Held(said)) => {
                let who = said.trim().parse::<u32>().ok().filter(|n| *n != 0 && self.host.alive(*n));
                let why = who.map_or_else(|| format!("a daemon holds {}", pid.display()), |n| format!("as pid {n}"));
                return Err(Refusal::new("running", format!("a daemon runs already, {why}")));
            }
            Err(Taken::Fails(e)) => return Err(Refusal::new("io", e)),
        };
        let _ = self.linked();
        // A database this binary cannot use fails its ticks, which may go
        // back to the kept binary; their looks reach the watch outside the store.
        match self.daemon_start().await {
            Ok(started) => eprintln!("started: {started}"),
            Err(e) => eprintln!("start: {e}"),
        }
        let mut ticks = 0u64;
        self.note_ticked();
        let opened = self.db_file();
        let mut gone = None;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) && gone.is_none() {
            let ticked = self.tick().await;
            self.note_ticked();
            match &ticked {
                Ok(t) => t.line().into_iter().for_each(|l| println!("{l}")),
                Err(e) => eprintln!("tick: {e}"),
            }
            if let Some(binary) = self.after(&ticked) {
                self.exec(&binary, &held.0).await;
            }
            ticks += 1;
            let every = self
                .settings()
                .await
                .map(|s| s.ms(Time::TickEvery))
                .unwrap_or_else(|_| Settings::default().ms(Time::TickEvery));
            // On the app's clock, in slices, so a stop between ticks ends the wait.
            let until = self.now() + every;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) && self.now() < until {
                gone = self.db_gone(opened);
                if gone.is_some() {
                    break;
                }
                // The owner's taps are answered at once, not at the next tick. Boxed, as the tick's.
                match Box::pin(self.hear_between()).await {
                    Ok(heard) if !heard.is_empty() => println!("{}", json!({ "heard": heard })),
                    Ok(_) => {}
                    Err(e) => eprintln!("hear: {e}"),
                }
                self.clock.sleep(STOP_POLL).await;
            }
        }
        if let Some(why) = gone {
            return Ok(json!({ "stopped": true, "ticks": ticks, "why": why }));
        }
        self.stop_turns().await;
        self.stop_releases().await;
        self.until_ended(|w| w.restart() == crate::beside::Restart::Ended).await;
        let _ = std::fs::remove_file(self.data().ticked());
        let _ = std::fs::remove_file(&pid);
        Ok(json!({ "stopped": true, "ticks": ticks }))
    }

    /// The file the database is, as the file system knows it (device and
    /// inode), if it is there.
    fn db_file(&self) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&self.db).ok().map(|m| (m.dev(), m.ino()))
    }

    /// Why the daemon ends by itself, if it must: the database it opened as
    /// `opened` ([`Self::db_file`]) is no longer at its path, its data
    /// directory deleted (a test's, with nothing left to end its daemon). It
    /// would work on a store no one reads; a tick in progress may make the
    /// directory again, never that file.
    fn db_gone(&self, opened: Option<(u64, u64)>) -> Option<String> {
        (self.db_file() != opened).then(|| format!("its database {} is gone", self.db.display()))
    }

    /// The daemon is alive and ticking, now: what [`Self::daemon_down`]
    /// reads. A file, not an event: a tick that does nothing records nothing.
    fn note_ticked(&self) {
        let line = daemon::format_ticked(self.now(), self.awake(), self.monotonic());
        let _ = std::fs::write(self.data().ticked(), line);
    }

    /// Why no daemon runs on this database, if none does: its pid file names
    /// no live process holding its lock, or that one has not ticked lately.
    pub async fn daemon_down(&self) -> Option<String> {
        self.down_with(&self.settings().await.unwrap_or_default())
    }

    fn down_with(&self, s: &Settings) -> Option<String> {
        let pid = self.daemon_pid();
        // The lock is tried only on a live pid: a daemon starting takes it
        // before it writes its own, and is never refused for this look.
        let locked = pid.is_some() && lock::held(&self.data().pid());
        let (ticked, ticked_awake, _) = std::fs::read_to_string(self.data().ticked())
            .ok()
            .map(|t| daemon::parse_ticked(&t))
            .unwrap_or((None, None, None));
        let every = s.ms(Time::TickEvery);
        daemon::down(&daemon::Probe { pid, locked, ticked, ticked_awake }, every, self.now(), self.awake())
    }

    /// Pending sleep episode from the current tick, else what the daemon kept.
    fn current_sleep(&self, kept: Option<&daemon::HostSleep>) -> Option<daemon::HostSleep> {
        self.memory.lock().unwrap().sleep_in_tick.as_ref().map_or_else(|| kept.cloned(), Clone::clone)
    }

    /// Updates `existing` with `gap` `(since, slept_ms)` at `(now, awake)`, reading power once.
    fn record_sleep(
        &self,
        existing: Option<daemon::HostSleep>,
        (since, slept): (i64, i64),
        now: i64,
        awake: i64,
    ) -> daemon::HostSleep {
        daemon::HostSleep::record(existing, since, slept, now, awake, self.host.pmset().power())
    }

    /// OS sleep ms detected between previous `(pw, pa, pm)` and current `(now, awake, mono)`
    /// clocks, with its estimated wall start, when at least [`daemon::SLEEP_STEP_MS`].
    fn sleep_gap((pw, pa, pm): (i64, i64, i64), (now, awake, mono): (i64, i64, i64)) -> Option<(i64, i64)> {
        let slept = (mono >= pm && awake >= pa).then(|| (mono - pm) - (awake - pa))?;
        (slept >= daemon::SLEEP_STEP_MS).then(|| ((now - slept).max(pw), slept))
    }

    /// Compares `(now, awake, monotonic)` against the last observed clocks,
    /// recording any OS sleep gap and updating `sleep_in_tick` when an episode
    /// starts, accumulates sleep, or clears after staying awake.
    pub(crate) fn observe_sleep(&self, kept: Option<&daemon::HostSleep>) {
        let clocks @ (now, awake, _) = (self.now(), self.awake(), self.monotonic());
        let gap = {
            let mut m = self.memory.lock().unwrap();
            let Some(prev) = m.last_clocks.replace(clocks) else { return };
            let gap = Self::sleep_gap(prev, clocks);
            if let Some((start, slept)) = gap {
                m.sleep_gaps.push((start, now, slept));
                let cutoff = now - factorium_domain::when::DAY;
                m.sleep_gaps.retain(|&(_, end_w, _)| end_w >= cutoff);
            }
            gap
        };
        let current = self.current_sleep(kept);
        if let Some(gap) = gap {
            let updated = self.record_sleep(current, gap, now, awake);
            self.memory.lock().unwrap().sleep_in_tick = Some(Some(updated));
        } else if current.is_some_and(|s| !s.active(now, awake)) {
            self.memory.lock().unwrap().sleep_in_tick = Some(None);
        }
    }

    /// Active host-sleep episode as doctor sees it now, combining what the
    /// daemon recorded with any sleep detected since `daemon.tick` when probing
    /// a separate daemon process.
    pub(crate) fn active_sleep(
        &self,
        kept: Option<&daemon::HostSleep>,
        probe_daemon: bool,
    ) -> Option<daemon::HostSleep> {
        let clocks @ (now, awake, _) = (self.now(), self.awake(), self.monotonic());
        let active = self.current_sleep(kept).filter(|s| s.active(now, awake));
        if probe_daemon
            && let Ok(text) = std::fs::read_to_string(self.data().ticked())
            && let (Some(tw), Some(ta), Some(tm)) = daemon::parse_ticked(&text)
            && let Some(gap) = Self::sleep_gap((tw, ta, tm), clocks)
        {
            return Some(self.record_sleep(active, gap, now, awake));
        }
        active
    }

    pub(crate) fn daemon_absent(&self, s: &Settings) -> Option<Found> {
        let why = self.down_with(s)?;
        let log = self.data().log().display().to_string();
        Some(daemon::no_daemon(&why, self.service_loaded().as_deref(), &log))
    }

    pub(crate) async fn daemon_findings(
        &self,
        operator: bool,
        checkouts: &[factorium_domain::checkout::Checkout],
        s: &Settings,
        f: &mut Vec<Found>,
    ) -> Answer<(Option<daemon::SlowTick>, Option<daemon::HostSleep>)> {
        let mut kept = self.state::<daemon::Daemons>(daemon::daemon_id()).await?;
        let listed = |c: &str| checkouts.iter().any(|x| x.name == c);
        kept.failed.retain(|f| listed(&f.checkout));
        kept.gate_lacks.retain(|c, _| listed(c));
        let zombies = if operator {
            self.daemon_pid().map_or(0, |pid| crate::load::zombies_of(&self.host.processes(), pid))
        } else {
            self.memory.lock().unwrap().zombies
        };
        let seen = daemon::Seen { kept, zombies };
        seen.findings(s, self.now(), self.awake(), f);
        Ok((seen.kept.slow, seen.kept.sleep))
    }

    pub(crate) async fn dead_letters_finding(&self) -> Answer<Option<Found>> {
        let p = factorium_domain::tracker::TRACKER;
        let n = self.engine.dead_letters(p).await?.len();
        Ok((n > 0).then(|| {
            Found::new(
                format!("dead:{p}"),
                format!("projection {p} has {n} dead letters"),
                "a code fix; the daemon retries them at its next start or swap",
            )
        }))
    }

    /// Runs `binary` in place of this one, between ticks, as the same pid:
    /// the pid file stays right, and its lock stays held. A cut's wait runs on, for that binary's
    /// first tick to take over. Answers only if it cannot.
    async fn exec(&self, binary: &std::path::Path, held: &std::fs::File) {
        let fd = match crate::host::procs::kept_across_exec(held, true) {
            Ok(fd) => fd,
            Err(e) => return eprintln!("restart as {}: its lock would not stay held: {e}", binary.display()),
        };
        self.stop_turns().await;
        let e = crate::host::procs::exec(binary, std::env::args_os().skip(1), (LOCK_FD, &fd.to_string()));
        let _ = crate::host::procs::kept_across_exec(held, false);
        eprintln!("restart as {}: {e}", binary.display());
    }

    /// The pid of the daemon running now, if one is.
    pub(crate) fn daemon_pid(&self) -> Option<u32> {
        let said = std::fs::read_to_string(self.data().pid()).ok()?;
        said.trim().parse().ok().filter(|n| *n != 0 && self.host.alive(*n))
    }

    /// `factorium stop`: ends the running daemon (run by the service, the
    /// service is unloaded, so that launchd does not start it again), then
    /// closes the watch's terminal and records it has no session, so the next
    /// daemon starts a fresh one. Workers' sessions go on; the next daemon
    /// watches them.
    pub async fn stop(&self) -> Answer {
        let mut answer = if let Some(service) = self.service_loaded() {
            self.service_stop(&service)?
        } else if let Some(n) = self.daemon_pid() {
            let _ = std::process::Command::new("kill").arg(n.to_string()).status_alone();
            json!({ "stopped": true, "pid": n })
        } else {
            // Only once its lock is ours: a daemon that has it and has not
            // yet written its pid keeps its file.
            if let Ok(_held) = lock::take(&self.data().pid(), "") {
                let _ = std::fs::remove_file(self.data().pid());
            }
            json!({ "stopped": false, "why": "no daemon runs" })
        };
        answer["watch_closed"] = json!(self.close_watch_session().await?);
        Ok(answer)
    }

    /// Between ticks: what the listeners printed, handled at once, as the tick's owner side
    /// does, without restarting a listener or reading what the sessions told; nothing is read
    /// of the store while they printed nothing to handle.
    async fn hear_between(&self) -> Answer<Vec<Value>> {
        if !self.any_heard() {
            return Ok(Vec::new());
        }
        let settings = self.settings().await?;
        let feishu = self.feishu(&settings);
        let mut did = self.hear(feishu.as_ref(), &settings, false).await?;
        if let Some(f) = &feishu {
            did.extend(self.chat_turns(f, &settings).await?);
            did.extend(self.send_beside().await?);
        }
        Ok(did)
    }
}

/// The descriptor of the pid file whose lock the daemon this process
/// replaced (`exec`) handed it, as its environment names it. Read by the
/// process edge alone: every process a daemon starts inherits the variable,
/// a test run among them, and in one the descriptor is a file of its own.
pub fn handed_lock() -> Option<i32> {
    std::env::var(LOCK_FD).ok()?.parse().ok()
}
