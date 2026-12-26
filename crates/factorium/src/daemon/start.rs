//! The tick's one start ([`App::start_one`]), by the start's verdicts
//! ([`start::decide`]), and what the start reads ([`App::verdicts`]), which
//! doctor reads alike.

use std::collections::BTreeMap;

use factorium_domain::daemon::{Daemons, daemon_id};
use factorium_domain::settings::{Setting, Settings, Time};
use factorium_domain::start::Reading;
use factorium_domain::start::{self, Kind, Reason, Until, Verdicts};
use factorium_domain::tracker::{self, WorkerRow};
use factorium_domain::watch::{Found, NoteAdmission, Watch};
use factorium_domain::when::minutes;
use factum::Value;
use serde_json::json;

use crate::load::Load;
use crate::{Answer, App};

impl App {
    /// One start, if the start's verdicts allow: the worker it started, or
    /// what holds the host's start (noted for doctor); neither when none is.
    /// `live`: the live workers, which the order and the cap count.
    pub(crate) async fn start_one(
        &self,
        load: &Load,
        settings: &Settings,
        live: &[WorkerRow],
    ) -> Answer<(Option<Value>, Option<String>)> {
        let verdicts = self.verdicts(live, settings, &load.reading(), Until::Start).await?;
        let mut started = None;
        let held = match verdicts.first_start() {
            None => verdicts.unstarted().first().map(|r| (*r).clone()),
            Some(v) => {
                let (checkout, number, urgent) = (&v.ready.row.checkout, v.ready.row.number, v.ready.row.urgent);
                match self.start_worker(checkout, number, settings).await {
                    Ok(mut s) => {
                        if urgent {
                            s["urgent"] = json!({ "ahead_of": verdicts.ahead_of });
                        }
                        started = Some(s);
                        // An urgent start halts the host from now, not from the next tick.
                        self.note_halt().await?;
                        None
                    }
                    // What the kit or a claim answers since it was read: it starts on a later tick.
                    Err(r) if r.code == "no_harness" => Some(Reason::new(Kind::Kit, r.message)),
                    Err(r) if r.code == "claimed" => Some(Reason::claim(&v.ready.issue(), r.message)),
                    Err(r) => return Err(r),
                }
            }
        };
        self.submit::<NoteAdmission>(factorium_domain::watch::Admission {
            reason: held.clone(),
            awake: Some(self.awake()),
        })
        .await?;
        Ok((started, held.map(|h| h.why)))
    }

    /// The start's verdict on each ready issue no worker holds, of a listed
    /// checkout ([`start::decide`]), the `workers` live, the host read as
    /// `reading`. The tick's (`Until::Start`) clears a claim whose process is
    /// gone and starts a role's check when one is due; doctor's
    /// (`Until::All`) reads them as they are.
    pub(crate) async fn verdicts(
        &self,
        workers: &[WorkerRow],
        settings: &Settings,
        reading: &Reading,
        until: Until,
    ) -> Answer<Verdicts> {
        let mut ready = Vec::new();
        let mut listed = BTreeMap::new();
        for r in self.rows(tracker::untaken()).await? {
            if !listed.contains_key(&r.checkout) {
                listed.insert(r.checkout.clone(), self.checkout(&r.checkout).await.ok());
            }
            if listed[&r.checkout].is_none() {
                continue;
            }
            let mut issue = self.issue(&r.checkout, r.number).await?;
            if until == Until::Start {
                // Claimed, a command acts on its worktrees: it starts once that is done. A claim
                // whose process is gone is cleared.
                self.clear_dead_claim(&issue).await?;
                issue = self.issue(&r.checkout, r.number).await?;
            }
            // Its time is the start's to read, beside its open blockers.
            let blockers = (self.blockers(&issue).await?.into_iter())
                .filter(|w| w.met.is_none() && w.why.is_some())
                .map(|w| w.on)
                .collect();
            let claim = issue.claim.as_ref().map(ToString::to_string);
            let by_window = start::may_wait(&issue);
            let mutants = factorium_domain::mutants::owed(&issue.tasks);
            let (on, not_before) = (issue.on, issue.not_before);
            ready.push(start::Ready { row: r, on, claim, blockers, not_before, by_window, mutants });
        }
        let window = settings.tasks_window(self.host.offset_min(self.now()));
        if window.is_some() && ready.iter().any(|r| r.by_window) {
            let held = self.by_window().await?;
            ready.iter_mut().for_each(|r| r.by_window &= held.contains(&(r.row.checkout.clone(), r.row.number)));
        }
        let live = self.live_on(workers).await?;
        let cap = settings.get(Setting::WorkersPerCheckout);
        let lacking = self.state::<Daemons>(daemon_id()).await?.roles;
        // A role's readiness, asked once.
        let mut roles = BTreeMap::<String, Option<Reason>>::new();
        let ask = async |r: &start::Ready| -> Answer<Vec<Reason>> {
            let kit = self.choice(&r.row.checkout, &r.on).await.err().map(|e| Reason::new(Kind::Kit, e.message));
            let checkout = listed[&r.row.checkout].as_ref().expect("a listed checkout");
            let Some((dir, _)) = checkout.role_for(r.on.role.as_deref()) else { return Ok(kit.into_iter().collect()) };
            if !roles.contains_key(dir) {
                let found = lacking.get(dir).map(|l| l.what());
                // The tick reads what its checks found ready; doctor, what they found lacking.
                let ready = match until {
                    Until::Start => self.role_ready(dir).await?,
                    Until::All => found.is_none(),
                };
                roles.insert(dir.into(), (!ready).then(|| Reason::role(dir, found)));
            }
            Ok(kit.into_iter().chain(roles[dir].clone()).collect())
        };
        start::decide(ready, live, cap, reading, settings, (self.now(), window), until, ask).await
    }

    /// The open issues the tasks window holds while it is closed
    /// ([`start::by_window`]), read from every open issue.
    async fn by_window(&self) -> Answer<std::collections::BTreeSet<(String, u64)>> {
        let mut open = Vec::new();
        for r in self.rows(tracker::issues(None, false)).await? {
            open.push(self.issue(&r.checkout, r.number).await?);
        }
        Ok(start::by_window(&open))
    }

    /// What the `workers` hold of each checkout ([`start::Live`]): how
    /// many, and what their issues wait for.
    pub(crate) async fn live_on(&self, workers: &[WorkerRow]) -> Answer<start::Live> {
        let mut issues = Vec::new();
        for w in workers {
            issues.push((w.checkout.as_str(), self.issue(&w.checkout, w.number).await?.waits));
        }
        Ok(start::Live::of(issues.iter().map(|(c, waits)| (*c, waits.as_slice()))))
    }
}

impl App {
    pub(crate) fn admission_finding(&self, w: &Watch, s: &Settings) -> Option<Found> {
        let (since, why) = w.held.as_ref()?;
        let held = factorium_domain::when::awake_since(*since, w.held_awake, self.now(), self.awake());
        if held < s.ms(Time::HeldFor) {
            return None;
        }
        let kind = w.held_kind.map_or("admission".into(), |k| k.name());
        Some(Found::new(
            format!("held:{kind}"),
            format!("admission held for {} min: {why}", minutes(held)),
            "find what holds the resource: a hot process, a full disk; free it",
        ))
    }
}
