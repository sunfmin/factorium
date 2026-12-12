//! The watch as the app runs it: the look, the rounds sent to the watch's
//! session, and the watch's own commands.

use factorium_domain::outbox::Sender;
use factorium_domain::settings::{Setting, Settings, Time};
use factorium_domain::watch::{self, FileReport, Filed, Look, LookNow, StartWatch, Watches, watch_id};
use factum::Value;
use serde_json::json;

use crate::doctor::Audience;
use crate::session::{Opened, Role};
use crate::{Answer, App};

impl App {
    /// The look, if one is due: doctor's findings become episodes, and a new
    /// round is sent to the watch's session. It is due every `look_every`,
    /// the heartbeat for what nothing announces, and at once when a worker
    /// has started waiting for the watch since the last look: however many
    /// started, one look.
    pub(crate) async fn look_if_due(&self, settings: &Settings) -> Answer<Option<Value>> {
        let before = self.state::<Watches>(watch_id()).await?;
        let early = self.now() - before.last_look < settings.ms(Time::LookEvery);
        self.look_after(settings, early.then_some(before.last_look)).await
    }

    /// Starts the watch's session if the kit has a harness and none runs:
    /// answers its terminal, or `None` when it cannot run.
    pub(crate) async fn ensure_watch(&self, before: &watch::Watch) -> Answer<Option<String>> {
        if let Some(s) = self.watch_session(before) {
            match self.gone(&s) {
                // Briefed with rules this binary does not hold: between
                // rounds, never in one, it is closed for a fresh session.
                Ok(false) if before.round.is_some() || before.rules.as_deref() == Some(&self.watch_rules_hash()) => {
                    return Ok(Some(s.terminal().into()));
                }
                Ok(false) => _ = self.close_watch_session().await?,
                // Not known to be gone: no second session; none to type at now.
                Err(_) => return Ok(None),
                Ok(true) => {}
            }
        }
        let pick = match self.pick("", &Default::default()).await {
            Ok(pick) => pick,
            Err(r) if r.code == "no_harness" => return Ok(None),
            Err(r) => return Err(r),
        };
        let _ = self.refresh_backend().await;
        let Opened { terminal, backend, typed, rules, home, .. } = self.open_session(Role::Watch, &pick)?;
        self.submit::<StartWatch>(watch::Started {
            terminal: terminal.clone(),
            harness: pick.harness.key().into(),
            account: pick.account.clone(),
            home: Some(home),
            rules,
            backend: Some(backend),
        })
        .await?;
        let started = self.state::<Watches>(watch_id()).await?;
        if let (Some(s), Some(typed)) = (self.watch_session(&started), typed) {
            self.hand_brief(&s, &typed).await?;
        }
        Ok(Some(terminal))
    }

    /// Looks now: findings to episodes, a round if none runs.
    pub async fn look(&self, settings: &Settings) -> Answer {
        Ok(self.look_after(settings, None).await?.expect("an unconditional look"))
    }

    async fn look_after(&self, settings: &Settings, since: Option<i64>) -> Answer<Option<Value>> {
        let mut found = Vec::new();
        let audience = Audience::Watch { settings, findings: &mut found };
        if self.diagnose_since(audience, since).await?.is_none() {
            return Ok(None);
        }
        let before = self.state::<Watches>(watch_id()).await?;
        let terminal = self.ensure_watch(&before).await?;
        let started = self.state::<Watches>(watch_id()).await?;
        let session = match (&terminal, self.watch_session(&started)) {
            (Some(_), Some(s)) => {
                self.retry(&[&s]).await?;
                self.watch_ready(&started).await?
            }
            _ => None,
        };
        let ready = session.is_some();
        let (bound, again) = (settings.ms(Time::RoundBound), settings.ms(Time::RoundAgain));
        let rounds_max = settings.get(Setting::RoundsMax) as u32;
        self.submit::<LookNow>(Look { found: found.clone(), bound, again, rounds_max, ready }).await?;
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
            json!({ "findings": found.len(), "episodes": after.episodes.len(), "round": after.round, "watch": terminal }),
        ))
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
}
