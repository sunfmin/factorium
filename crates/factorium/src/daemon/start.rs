//! The tick's one start ([`App::start_one`]), by the start's verdicts
//! ([`start::decide`]), and what the start reads ([`App::verdicts`]), which
//! doctor reads alike.

use std::collections::BTreeMap;

use factorium_domain::admission::Reading;
use factorium_domain::daemon::{Daemons, daemon_id};
use factorium_domain::settings::{Setting, Settings};
use factorium_domain::start::{self, Asked, Kind, Reason, Unready, Until, Verdicts};
use factorium_domain::tracker::{self, WorkerRow};
use factorium_domain::watch::{Held, NoteAdmission};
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
            None => verdicts.held().cloned(),
            Some(v) => {
                let (checkout, number, urgent) = (&v.ready.row.checkout, v.ready.row.number, v.ready.row.urgent);
                match self.start_worker(checkout, number).await {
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
        self.submit::<NoteAdmission>(Held { why: held.clone() }).await?;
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
            let Some(checkout) = &listed[&r.checkout] else { continue };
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
            let role = checkout.role_for(issue.on.role.as_deref()).map(|(r, _)| r.to_string());
            let claim = issue.claim.as_ref().map(ToString::to_string);
            let (on, not_before) = (issue.on, issue.not_before);
            ready.push(start::Ready { row: r, on, claim, blockers, not_before, role });
        }
        let live = self.live_on(workers).await?;
        let cap = settings.get(Setting::WorkersPerCheckout);
        let lacking = self.state::<Daemons>(daemon_id()).await?.roles;
        // A role's readiness, asked once.
        let mut roles = BTreeMap::<String, Option<Unready>>::new();
        let ask = async |r: &start::Ready| -> Answer<Asked> {
            let kit = self.choice(&r.row.checkout, &r.on).await.err().map(|e| e.message);
            let mut role = None;
            if let Some(dir) = &r.role {
                if !roles.contains_key(dir) {
                    let found = lacking.get(dir).map(|l| Unready::Lacks(l.what()));
                    // The tick reads what its checks found ready; doctor, what they found lacking.
                    let ready = match until {
                        Until::Start => self.role_ready(dir).await?,
                        Until::All => found.is_none(),
                    };
                    roles.insert(dir.clone(), (!ready).then(|| found.unwrap_or(Unready::Unchecked)));
                }
                role = roles[dir].clone();
            }
            Ok(Asked { kit, role })
        };
        start::decide(ready, live, cap, reading, settings, self.now(), until, ask).await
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
