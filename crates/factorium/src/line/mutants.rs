//! A promotion's mutants, where the checkout's `slimfit.toml` holds their
//! record at the base (`[check] mutants_target`): before its slow gate, the
//! promotion asks slimfit's listing of the range whether it owes one; if it
//! does, it files one issue for it, which starts ahead of the ordinary ones,
//! and waits for it within `mutants_bound` of its filing. The listing takes
//! most of a minute: it runs beside the ticks, in the promotion's work dir,
//! and a later tick reads what it said ([`Listing`]). The rules are
//! [`factorium_domain::mutants`]'s.

use std::path::PathBuf;

use factorium_domain::checkout::Checkout;
use factorium_domain::issue::{Open, Status};
use factorium_domain::line::{self, Lines};
use factorium_domain::line_id;
use factorium_domain::mutants;
use factorium_domain::settings::{Settings, Time};
use factorium_domain::when::utc;
use factorium_host::{Git, Said};
use serde_json::json;

use super::{Did, Doing, Ticket};
use crate::beside::Task;
use crate::{Answer, App, LineDir};

/// slimfit's listing of a promotion's mutants, running beside the ticks: of which proving tip,
/// in which work dir, and what it says once it ends. Its promotion's lock is its [`Ticket`].
pub(crate) struct Listing {
    pub(super) tip: String,
    pub(super) backend: String,
    pub(crate) dir: PathBuf,
    pub(crate) said: Task<Said>,
}

impl App {
    /// What the promotion of `c`'s proving `tip`, in the checkout `git`, holding `ticket`, does
    /// about its mutants before its slow gate: `Ok`, it goes on to it with its ticket; else what it
    /// did instead: filed the issue that owes them, waits for it, or lists them beside the ticks.
    /// `listed`: its listing of `tip` that ended, if one did. A listing that fails (slimfit
    /// refuses, cannot start, or answers no listing) holds nothing back, as an owed issue past
    /// `mutants_bound` does not (docs/adr/0006-mutants-are-owed-at-promotion.md): it is kept on the
    /// line, which doctor names, until a later listing succeeds.
    pub(super) async fn mutants_first(
        &self,
        c: &Checkout,
        git: &Git,
        tip: &str,
        ticket: Ticket,
        listed: Option<Listing>,
        settings: &Settings,
    ) -> Answer<Result<Ticket, Did>> {
        let Some(target) = git.shown(tip, "slimfit.toml").and_then(|t| mutants::held_at(&t)) else {
            // Held no longer at the base: no listing is missed.
            self.submit::<line::RecordListing>(line::Listing { checkout: c.name.clone(), failed: None }).await?;
            return Ok(Ok(ticket));
        };
        // One mutants issue open per checkout: while it is, the promotion waits for it or goes on.
        if let Some(filed) = self.state::<Lines>(line_id(&c.name)).await?.awaited {
            let i = self.issue(&c.name, filed.number).await?;
            if i.status != Status::Closed {
                let startable = i.worker.is_some() || self.choice(&c.name, &i.on).await.is_ok();
                let bound = settings.ms(Time::MutantsBound);
                if let Some(until) = mutants::waits(filed, startable, self.now(), bound) {
                    let (n, until) = (filed.number, utc(until));
                    return Ok(Err(Err(format!("waits for its mutants issue {}#{n}, at most until {until}", c.name))));
                }
                return Ok(Ok(ticket));
            }
        }
        if self.memory.lock().unwrap().listed.get(&c.name).is_some_and(|t| t == tip) {
            return Ok(Ok(ticket));
        }
        // Listed beside the ticks, in the promotion's work dir, which its gate takes (it has its
        // name); a later tick reads what it said.
        let Some(Listing { said, dir, .. }) = listed else {
            let here = self.promotion_dir(c, tip, settings.backend())?;
            let (host, at, target) = (self.host.clone(), here.dir.to_string_lossy().into_owned(), target.clone());
            let said = Task::blocking(move || {
                host.programs().run("slimfit", &["check", "--repo", &at, "--mutants", "--target", &target])
            });
            self.move_beside(
                ticket,
                Doing::Listing(Listing { tip: tip.into(), backend: settings.backend().into(), dir: here.dir, said }),
            );
            return Ok(Err(Err("lists its mutants beside the ticks".into())));
        };
        let said = said.result().await.unwrap_or_default();
        let listed = mutants::listed(said.ok, &said.out, &said.err);
        let failed = match &listed {
            Ok(_) => None,
            Err((fault, fix)) => {
                let from = self.fetched(c, git, &c.base)?;
                let (fault, fix, tip) = (fault.clone(), fix.clone(), tip.to_string());
                Some(line::ListingFailed { from, tip, fault, fix })
            }
        };
        self.submit::<line::RecordListing>(line::Listing { checkout: c.name.clone(), failed }).await?;
        let listing = match listed {
            Ok(listing) if mutants::owes(&listing) => listing,
            // Owes none, or not listed: a promotion of the same tip waiting its turn lists it no more.
            _ => {
                self.memory.lock().unwrap().listed.insert(c.name.clone(), tip.to_string());
                return Ok(Ok(ticket));
            }
        };
        let _ = self.work_dir_done(settings.backend(), LineDir::Promotion, &c.name, &dir);
        let from = listing["landing"]["from"].as_str().unwrap_or(&target).to_string();
        let (title, body, task) = mutants::issue(&c.proving, &target, &from, tip);
        let open = Open { checkout: c.name.clone(), title, body, tasks: vec![task], ..Open::default() };
        let number = self.open_issue(open).await?;
        self.submit::<line::AwaitMutants>(line::Await { checkout: c.name.clone(), number }).await?;
        let filed = format!("{}#{number}", c.name);
        Ok(Err(Ok(json!({ "promotion": c.name, "mutants": filed, "range": format!("{from}..{tip}") }))))
    }
}
