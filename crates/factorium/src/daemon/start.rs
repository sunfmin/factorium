//! The tick's step in the one start under way ([`App::start_one`]), by the start's verdicts
//! ([`start::decide`]), and what the start reads ([`App::verdicts`]), which
//! doctor reads alike.

use std::collections::BTreeMap;

use factorium_domain::daemon::{Daemons, daemon_id};
use factorium_domain::settings::{Setting, Settings, Time};
use factorium_domain::start::Reading;
use factorium_domain::start::{self, Kind, Reason, Until, Verdicts};
use factorium_domain::tracker::{self, WorkerRow};
use factorium_domain::watch::{Found, NoteAdmission, Watch};
use factorium_domain::when::{awake_since, minutes};
use factum::Value;
use serde_json::json;

use crate::life::Starting;
use crate::load::Load;
use crate::{Answer, App};

impl App {
    /// What a tick does about starts, one at a time: takes up the one whose worktree is made
    /// ([`App::take_up_start`]); else, none under way, begins the first the verdicts allow
    /// ([`App::begin_start`]). So the next is judged on a host read after this one's session
    /// opened. Answers the worker started, or what holds the host's start (noted for doctor).
    /// `live`: the live workers, which the order and the cap count.
    pub(crate) async fn start_one(
        &self,
        load: &Load,
        settings: &Settings,
        live: &[WorkerRow],
    ) -> Answer<(Option<Value>, Option<String>)> {
        let mut started = None;
        let held = if let Some(s) = self.beside_collect::<Box<Starting>>(|_| true).pop() {
            let issue = s.issue();
            match Box::pin(self.take_up_start(*s, settings)).await {
                Ok(s) => {
                    started = Some(s);
                    // An urgent start halts the host from now, not from the next tick.
                    self.note_halt().await?;
                    None
                }
                // A command claimed it before the start did: it starts on a later tick.
                Err(r) if r.code == "claimed" => Some(Reason::claim(&issue, r.message)),
                // A person's stop came before its take.
                Err(r) if matches!(r.code.as_str(), "not_ready" | "ended") => None,
                Err(r) => return Err(r),
            }
        } else if self.beside_any::<Box<Starting>>(|_| true) {
            None
        } else {
            let verdicts = self.verdicts(live, settings, &load.reading(), Until::Start).await?;
            match verdicts.first_start() {
                None => verdicts.unstarted().first().map(|r| (*r).clone()),
                Some(v) => {
                    let row = &v.ready.row;
                    let ahead_of = row.urgent.then(|| verdicts.ahead_of.clone());
                    match self.begin_start(&row.checkout, row.number, settings, ahead_of).await {
                        Ok(()) => None,
                        // What the kit answers since it was read: it starts on a later tick.
                        Err(r) if r.code == "no_harness" => Some(Reason::new(Kind::Kit, r.message)),
                        Err(r) => return Err(r),
                    }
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

    /// What the `workers`, and those being started ([`App::starting`]), hold of each checkout
    /// ([`start::Live`]): how many, and what their issues wait for.
    pub(crate) async fn live_on(&self, workers: &[WorkerRow]) -> Answer<start::Live> {
        let mut issues = Vec::new();
        for w in workers {
            issues.push(self.issue(&w.checkout, w.number).await?);
        }
        issues.extend(self.starting(workers).await?.into_iter().map(|(i, _)| i));
        Ok(start::Live::of(issues.iter().map(|i| (i.checkout.as_str(), i.waits.as_slice()))))
    }
}

impl App {
    /// The starts under way ([`App::starting`]), as doctor shows them; a finding for each whose
    /// worktree is long in the making, by the time awake: nothing times the backend, and no other
    /// start begins meanwhile.
    pub(crate) async fn start_findings(&self, f: &mut Vec<Found>) -> Answer<Vec<Value>> {
        let mut shown = Vec::new();
        for (i, (since, awake)) in self.starting(&self.live_workers().await?).await? {
            let issue = format!("{}#{}", i.checkout, i.number);
            let took = awake_since(since, awake, self.now(), self.awake());
            if took >= start::LONG_START_MS {
                f.push(Found::new(
                    format!("start:{issue}"),
                    format!("the start of {issue} has been making its worktree for {} min: no other starts", minutes(took)),
                    "look whether its `git fetch` or the backend's `worktree create` still works; end the one that hangs, \
                     and the next tick frees the issue",
                ));
            }
            shown.push(json!({ "issue": issue, "since": since, "utc": factorium_domain::when::utc(since) }));
        }
        Ok(shown)
    }

    pub(crate) fn admission_finding(&self, w: &Watch, s: &Settings) -> Option<Found> {
        let (since, why) = w.held.as_ref()?;
        let held = awake_since(*since, w.held_awake, self.now(), self.awake());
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
