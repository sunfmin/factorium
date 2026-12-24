//! The watch as the app runs it: the look, the rounds sent to the watch's
//! session, how the watch is reached outside the store on an outage, and the
//! watch's own commands.

use factorium_domain::health::{Sight, UP_BOUND_MS};
use factorium_domain::outbox::Sender;
use factorium_domain::settings::{Setting, Settings, Time};
use factorium_domain::watch::{
    self, FileReport, Filed, Look, LookNow, Outage, Reach, Running, StartWatch, UNHEARD_BOUND_MS, Watch, Watches,
    watch_id,
};
use factum::Value;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::doctor::Audience;
use crate::session::{Opened, Role, Session};
use crate::{Answer, App, Refusal};

impl App {
    /// Starts the watch's session if the kit has a harness and none runs:
    /// answers its terminal, or `None` when it cannot run. One whose harness
    /// is not up `UP_BOUND_MS` after its start (a reboot reopened its
    /// terminal at a shell, its program exited) is closed for a fresh one,
    /// as nothing typed reaches it and no round of its own would come. So
    /// is one older than [`UNHEARD_BOUND_MS`] that let a round be due that
    /// long with none started: whatever keeps it from taking one (a screen
    /// read as at its limit, a turn that does not end), a fresh session
    /// takes it.
    async fn ensure_watch(&self, before: &watch::Watch, settings: &Settings) -> Answer<Option<String>> {
        if let Some(s) = self.watch_session(before) {
            let sight = self.see(&s, None);
            let now = self.now();
            let fell = matches!(sight, Some(Sight::Down(_))) && now - before.started_at > UP_BOUND_MS;
            let (again, rounds_max) = (settings.ms(Time::RoundAgain), settings.get(Setting::RoundsMax) as u32);
            let unheard = (before.unheard_since(again, rounds_max))
                .is_some_and(|t| now - t > UNHEARD_BOUND_MS && now - before.started_at > UNHEARD_BOUND_MS);
            match sight {
                Some(Sight::Gone) => {}
                // Briefed with rules this binary does not hold: between
                // rounds, never in one, it is closed for a fresh session.
                Some(_)
                    if !fell
                        && !unheard
                        && (before.round.is_some() || before.rules.as_deref() == Some(&self.watch_rules_hash())) =>
                {
                    return Ok(Some(s.terminal().into()));
                }
                Some(_) => _ = self.close_watch_session().await?,
                // Not known to be gone: no second session; none to type at now.
                None => return Ok(None),
            }
        }
        let backend = settings.backend();
        let pick = match self.pick("", &Default::default()).await {
            Ok(pick) => pick,
            Err(r) if r.code == "no_harness" => return Ok(None),
            Err(r) => return Err(r),
        };
        let Opened { terminal, backend, typed, rules, home, .. } = self.open_session(Role::Watch, &pick, backend)?;
        self.submit::<StartWatch>(watch::Started {
            terminal: terminal.clone(),
            harness: pick.harness.key().into(),
            account: pick.account.clone(),
            home: Some(home),
            rules,
            backend: Some(backend),
            at: 0,
        })
        .await?;
        let started = self.state::<Watches>(watch_id()).await?;
        if let (Some(s), Some(typed)) = (self.watch_session(&started), typed) {
            self.hand_brief(&s, &typed).await?;
        }
        Ok(Some(terminal))
    }

    /// The look, if one is due: doctor's findings become episodes, and a new
    /// round is sent to the watch's session. It is due every `look_every`,
    /// the heartbeat for what nothing announces, and at once when a worker
    /// has started waiting for the watch since the last look: however many
    /// started, one look.
    pub(crate) async fn look_if_due(&self, settings: &Settings) -> Answer<Option<Value>> {
        let before = self.state::<Watches>(watch_id()).await?;
        let early = self.now() - before.last_look < settings.ms(Time::LookEvery);
        let since = early.then_some(before.last_look);
        let mut found = Vec::new();
        let audience = Audience::Watch { settings, findings: &mut found };
        if self.diagnose_since(audience, since).await?.is_none() {
            return Ok(None);
        }
        let before = self.state::<Watches>(watch_id()).await?;
        let terminal = self.ensure_watch(&before, settings).await?;
        let started = self.state::<Watches>(watch_id()).await?;
        let (running, session) = self.watch_status(&started, terminal.is_some()).await?;
        let ready = session.is_some();
        let (bound, again) = (settings.ms(Time::RoundBound), settings.ms(Time::RoundAgain));
        let rounds_max = settings.get(Setting::RoundsMax) as u32;
        let findings = found.len();
        self.submit::<LookNow>(Look { found, bound, again, rounds_max, ready, running }).await?;
        let after = self.state::<Watches>(watch_id()).await?;
        // The running round, passed once to each watch session, when it can take it.
        if let (Some(r), Some(s)) = (&after.round, &session)
            && !self.outbox(s).await?.arrived(&Sender::Round(r.n))
            && let Some(e) = after.episodes.get(&r.episode)
        {
            let heard = match e.heard.as_slice() {
                [] => String::new(),
                said => format!(" — Comments on its issue since: {}", said.join(" / ")),
            };
            let before = match &e.ended {
                None => String::new(),
                Some(d) => {
                    let did = d.report.as_deref().map_or("your round ran past its bound unreported".into(), |t| {
                        format!("you reported: \"{t}\"")
                    });
                    format!(" — Round {} on this finding: last time {did}; the finding is still there", e.rounds)
                }
            };
            let line = format!(
                "{}{heard}{before} — How to fix: {} — Act with factorium's commands (see `factorium help`). \
                 When done, file `factorium watch report --text \"what you found and did\"` (add --human \"...\" \
                 only for what needs the owner: spending money). `factorium watch next` shows this round again.",
                e.what, e.fix
            );
            // Missed, it is passed again on the next look.
            self.tell(s, Sender::Round(r.n), &line, false).await?;
        }
        // The look read the store through: no outage, and where the watch is reached without it.
        self.keep_reach(&after);
        Ok(Some(
            json!({ "findings": findings, "episodes": after.episodes.len(), "round": after.round, "watch": terminal }),
        ))
    }

    /// After retrying held messages, read the watch once for this look. Answer whether
    /// it runs and, only if handed its brief and idle, the session that can take a round.
    /// `opened`: a session was found or started for it this look.
    async fn watch_status(&self, w: &Watch, opened: bool) -> Answer<(Running, Option<Session>)> {
        let Some(s) = self.watch_session(w).filter(|_| opened) else {
            let running = if w.terminal.is_none() && !w.opened.is_empty() {
                Running::No("no session of it runs: the kit has no harness free to start one".into())
            } else {
                Running::Unknown
            };
            return Ok((running, None));
        };
        let handed = self.retry_held(&s).await?;
        let running = match self.see(&s, None) {
            None => Running::Unknown,
            Some(Sight::Gone) => Running::No("its session's terminal is gone".into()),
            Some(Sight::Down(why)) => Running::No(format!("its harness is not up in its terminal: {why}")),
            Some(Sight::Stopped(said)) => Running::No(format!("its harness stopped: {said}")),
            Some(Sight::Closed(Some(_))) if handed => return Ok((Running::Yes, Some(s))),
            Some(_) => Running::Yes,
        };
        Ok((running, None))
    }

    /// `factorium watch next`: the round running now and every open episode.
    pub async fn watch_next(&self) -> Answer {
        let s = self.state::<Watches>(watch_id()).await?;
        let episode = s.round.as_ref().and_then(|r| s.episodes.get(&r.episode));
        Ok(json!({ "round": s.round, "episode": episode, "episodes": s.episodes, "held": s.held }))
    }

    /// `factorium watch report`: ends the round with what the watch found
    /// and did; `human` is what only the owner can do.
    pub async fn watch_report(&self, text: &str, human: Option<&str>) -> Answer {
        self.submit::<FileReport>(Filed { text: text.into(), human: human.map(Into::into) }).await?;
        let s = self.state::<Watches>(watch_id()).await?;
        Ok(json!({ "reported": s.reports.last() }))
    }

    /// After a look that read the store through: where the watch's session
    /// is reached, and no outage.
    fn keep_reach(&self, watch: &Watch) {
        let reach = watch.terminal.clone().map(|terminal| Reach {
            terminal,
            harness: watch.harness.clone().unwrap_or_default(),
            account: watch.account.clone(),
            backend: watch.backend.clone(),
        });
        let data = self.data();
        keep_json(&data.watch_reach(), reach.as_ref());
        keep_json::<Outage>(&data.outage(), None);
    }

    /// A look failed with `r`. Failing on the store, the watch's session is
    /// briefed directly, when the outage is due; a brief that is not typed
    /// is tried on the next failing look.
    pub(crate) fn look_failed(&self, r: &Refusal) {
        if r.code != "store" {
            return;
        }
        let (data, now) = (self.data(), self.now());
        let mut o = Outage::failed(read_json(&data.outage()), &r.message, now);
        if o.due(now) {
            match self.brief_watch(&o) {
                Ok(()) => o.briefed = Some(now),
                Err(why) => eprintln!("outage: the watch was not briefed: {why}"),
            }
        }
        keep_json(&data.outage(), Some(&o));
    }

    /// Types the outage's brief at the watch's session, if one is known and
    /// its harness is up.
    fn brief_watch(&self, o: &Outage) -> Result<(), String> {
        let reach: Reach = read_json(&self.data().watch_reach()).ok_or("no watch session is known")?;
        let watch = Watch {
            terminal: Some(reach.terminal),
            harness: Some(reach.harness),
            account: reach.account,
            backend: reach.backend,
            ..Watch::default()
        };
        let s = self.watch_session(&watch).ok_or("the watch's harness is not known")?;
        self.up(&s).map_err(|r| r.to_string())?;
        let text = o.brief(
            env!("CARGO_PKG_VERSION"),
            &self.data().root().display().to_string(),
            &self.service_kickstart_target(),
        );
        self.host.backend(s.backend()).deliver(s.terminal(), &text, None).map(drop)
    }
}

fn read_json<T: DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Writes `what` at `path`, or removes the file for `None`. Kept as best
/// it can be: a failed write is said in the log, and the store goes on.
fn keep_json<T: Serialize>(path: &std::path::Path, what: Option<&T>) {
    let done = match what {
        Some(w) => std::fs::write(path, serde_json::to_vec(w).unwrap_or_default()),
        None => std::fs::remove_file(path)
            .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
    };
    if let Err(e) = done {
        eprintln!("outage: {}: {e}", path.display());
    }
}
