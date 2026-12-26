//! A heavy job's steps as they run: one after another on a thread of their own, each in a session
//! told as it starts, within the job's limit, until one fails or they are to end; and a run kept
//! in a directory, which outlives an exec and is joined again by the binary that took this one's
//! place. Nothing here knows the queue: a cut's wait for its release runs off it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use factorium_domain::heavy::Asker;
use factorium_domain::settings::Settings;
use factorium_host::{Ran, Scratch, TMPDIR, TerminalRun, run};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinError;

use super::Job;
use crate::App;
use crate::beside::Task;
use crate::tmp::{Measure, Measured};

type Ended = (Vec<Ran>, Option<Measured>);

/// A job's steps on a thread of their own, within `deadline` on the app's awake clock, ended once `stop`.
/// By itself, a job off the queue, a cut's wait for its release: it uses nothing of the host and
/// holds no one up, so no hold bound ends it.
pub(crate) struct StepsRun {
    deadline: Option<i64>,
    stop: Arc<AtomicBool>,
    sessions: tokio::sync::mpsc::UnboundedReceiver<u32>,
    run: Task<Ended>,
    kept: Option<PathBuf>,
}

impl StepsRun {
    /// Their end, closed once they ended.
    pub(crate) fn end(&self) -> &watch::Receiver<()> {
        self.run.end()
    }

    pub(super) fn is_ended(&self) -> bool {
        self.run.is_ended()
    }

    /// The session the next step starts in, once it does; none once no step is left to start.
    pub(super) async fn session(&mut self) -> Option<u32> {
        self.sessions.recv().await
    }

    /// The session a step started in that was not answered yet, if one did.
    pub(super) fn session_now(&mut self) -> Option<u32> {
        self.sessions.try_recv().ok()
    }

    /// Whether the step running is to end, and none start after it.
    pub(super) fn stop(&self, stop: bool) {
        self.stop.store(stop, Ordering::Relaxed);
    }

    /// Whether it runs on through a swap, for the next daemon to [`App::rejoin`]: kept, and begun.
    pub(crate) fn outlives(&self) -> bool {
        self.kept.as_deref().is_some_and(|k| KeptRun::of(k).is_some())
    }
}

/// A run kept in a directory, as the binary this process may exec finds it: the process that
/// started it, its session and when that began, since when it runs (ms), and its `TMPDIR`.
#[derive(Serialize, Deserialize)]
struct KeptRun {
    pid: u32,
    session: u32,
    began: Option<i64>,
    since: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since_awake: Option<i64>,
    tmp: PathBuf,
}

impl KeptRun {
    /// Its file in its directory, there once it began.
    const FILE: &str = "run.json";

    fn of(kept: &Path) -> Option<KeptRun> {
        serde_json::from_slice(&std::fs::read(kept.join(Self::FILE)).ok()?).ok()
    }

    /// Written whole, or not at all: the run then holds a swap, as none could find it.
    fn write(&self, kept: &Path) {
        let part = kept.join("run.part");
        let wrote = std::fs::write(&part, serde_json::to_vec(self).unwrap_or_default());
        if let Err(e) = wrote.and_then(|()| std::fs::rename(&part, kept.join(Self::FILE))) {
            eprintln!("keep the run in {}: {e}", kept.display());
        }
    }
}

/// The backend session group for a job that runs through `<backend> terminal run`
/// (ADR 0070). Line and idle jobs use their checkout's group. The owner's
/// heavy runs share the host group. Workers run commands locally.
fn terminal_group(asker: &Asker) -> Option<String> {
    match asker {
        Asker::Line { checkout, .. } | Asker::Landing { checkout, .. } | Asker::Idle { checkout } => {
            Some(format!("factorium:{checkout}"))
        }
        Asker::Program => Some("factorium".into()),
        Asker::Worker { .. } | Asker::Hold { .. } => None,
    }
}

impl App {
    /// How the steps of `off`, off the queue, ran, once they ended.
    pub(crate) async fn off_queue_ran(&self, off: StepsRun) -> Vec<Ran> {
        let kept = off.kept.clone();
        let ran = self.steps_ran(off, None).await;
        let rans = ran.map_or_else(|e| vec![Ran::failed(e.to_string())], |(rans, _)| rans);
        if let Some(kept) = kept {
            let _ = std::fs::remove_dir_all(kept);
        }
        rans
    }

    /// The run kept in `kept`, which the binary this process ran before started through `backend`,
    /// as this one's: since when it runs, and the rest of its `limit` s. None: it is no run of this process.
    pub(crate) fn rejoin(&self, kept: &Path, backend: &str, limit: u64) -> Option<(i64, StepsRun)> {
        let KeptRun { session, since, since_awake, tmp, .. } =
            KeptRun::of(kept).filter(|r| r.pid == std::process::id())?;
        // Taken before the tick's sweep looks at it.
        let own = Scratch::taken(tmp);
        let elapsed = factorium_domain::when::awake_since(since, since_awake, self.now(), self.awake());
        let deadline = self.awake().saturating_add(limit as i64 * 1000 - elapsed);
        let (stop, (_, sessions)) = (Arc::new(AtomicBool::new(false)), tokio::sync::mpsc::unbounded_channel());
        let (ended, clock, host) = (stop.clone(), self.clock.clone(), self.host.clone());
        let (dir, backend) = (kept.to_path_buf(), backend.to_owned());
        let run = Task::blocking(move || {
            let stop = || ended.load(Ordering::Relaxed) || clock.awake() >= deadline;
            let ran = host.backend(&backend).terminal_rejoined(&dir, session, &stop);
            drop(own);
            (vec![ran], None)
        });
        Some((since, StepsRun { deadline: Some(deadline), stop, sessions, run, kept: Some(kept.to_path_buf()) }))
    }

    /// The process that started the run kept in `kept`, if one is.
    pub(crate) fn kept_by(&self, kept: &Path) -> Option<u32> {
        KeptRun::of(kept).map(|r| r.pid)
    }

    /// Ends what the run kept in `kept` left running, no daemon's any more, and forgets it.
    pub(crate) async fn end_kept(&self, kept: &Path) {
        if let Some(r) = KeptRun::of(kept) {
            let dir = kept.to_path_buf();
            let end = tokio::task::spawn_blocking(move || factorium_host::end_kept(&dir, r.session, r.began));
            let _ = end.await.inspect_err(|e| eprintln!("end {}: {e}", kept.display()));
        }
        let _ = std::fs::remove_dir_all(kept);
    }

    /// Ends `off`, every process it started with it.
    pub(crate) async fn stop_off_queue(&self, off: StepsRun) {
        off.stop(true);
        self.off_queue_ran(off).await;
    }

    /// How `steps` ran, once they ended. The last, if it failed and did not time out,
    /// says it was `ended`, when it was before its time, or else ran out of it past the deadline.
    pub(super) async fn steps_ran(&self, steps: StepsRun, ended: Option<String>) -> Result<Ended, JoinError> {
        let (mut rans, measured) = steps.run.result().await?;
        if let Some(last) = rans.last_mut().filter(|l| !l.ok && !l.timed_out) {
            match ended {
                Some(why) => {
                    last.tail = format!("{}\nended: {why}", last.tail);
                    last.ended = Some(why);
                }
                None if steps.deadline.is_some_and(|d| self.awake() >= d) => {
                    (last.timed_out, last.ended) = (true, None);
                }
                None => {}
            }
        }
        Ok((rans, measured))
    }

    /// Starts `job`'s steps on a thread of their own, with one `TMPDIR` of the run's own for them
    /// all, gone before this answers (ADR 0078); what they leave in the shared temporary
    /// directory read if `measured`.
    pub(crate) fn start_steps(&self, job: &Job<'_>, settings: &Settings, measured: bool) -> StepsRun {
        let deadline = job.whole.then(|| self.awake().saturating_add(job.limit.as_millis() as i64));
        let (stop, (session, sessions)) = (Arc::new(AtomicBool::new(false)), tokio::sync::mpsc::unbounded_channel());
        let (dir, steps, mut env, priority) =
            (job.dir.to_path_buf(), job.steps.to_vec(), job.env.clone(), job.priority);
        let (ended, clock, limit) = (stop.clone(), self.clock.clone(), deadline.map_or(job.limit, |_| Duration::MAX));
        let via = terminal_group(&job.asker).map(|group| (settings.backend().to_owned(), group, job.what.clone()));
        let (host, asker, what, tmp, kept) =
            (self.host.clone(), job.asker.clone(), job.what.clone(), self.data().tmp(), job.kept.clone());
        let keeps = kept.clone();
        let run = Task::blocking(move || {
            let own = match Scratch::new(&tmp) {
                Ok(own) => own,
                Err(e) => return (vec![Ran::failed(format!("no TMPDIR made in {}: {e}", tmp.display()))], None),
            };
            env.push((TMPDIR.into(), own.path().to_string_lossy().into_owned()));
            let measure = measured.then(|| Measure::start(&*host, &asker, &what, &dir)).flatten();
            let stop = || ended.load(Ordering::Relaxed) || deadline.is_some_and(|d| clock.awake() >= d);
            let started = |s| {
                if let Some(kept) = &keeps {
                    let (pid, began, tmp) = (std::process::id(), factorium_host::procs::began(s), own.path().into());
                    KeptRun { pid, session: s, began, since: clock.now(), since_awake: Some(clock.awake()), tmp }
                        .write(kept);
                }
                let _ = session.send(s);
            };
            let mut rans = Vec::new();
            for step in &steps {
                let ran = match &via {
                    Some((backend, group, title)) => {
                        let rem = deadline.map_or(limit.as_millis(), |d| (d - clock.awake()).max(0) as u128);
                        let spec = TerminalRun {
                            dir: &dir,
                            title,
                            group,
                            command: step,
                            env: &env,
                            limit,
                            timeout_secs: rem.div_ceil(1000) as u64,
                            priority,
                            kept: keeps.as_deref(),
                        };
                        host.backend(backend).terminal_run(spec, &started, &stop)
                    }
                    None => run(&dir, step, &env, limit, priority, &started, &stop),
                };
                let ok = ran.ok;
                rans.push(ran);
                if !ok {
                    break;
                }
            }
            drop(own);
            (rans, measure.map(|m| m.end(&*host, clock.now())))
        });
        StepsRun { deadline, stop, sessions, run, kept }
    }
}
