//! The inputs and effects of the domain's mutants decision (ADR 0006).
use factorium_domain::checkout::Checkout;
use factorium_domain::issue::Status;
use factorium_domain::line::{self, Lines};
use factorium_domain::line_id;
use factorium_domain::mutants::{self, Next};
use factorium_domain::settings::{Settings, Time};
use factorium_host::{Git, Said};

use crate::beside::Task;
use crate::{Answer, App};

impl App {
    pub(super) async fn mutants_next(
        &self,
        c: &Checkout,
        base: &str,
        tip: &str,
        waited: bool,
        said: Option<&Said>,
        settings: &Settings,
    ) -> Answer<Next> {
        let git = self.host.git(&c.path);
        let target = git.shown(tip, "slimfit.toml").and_then(|t| mutants::held_at(&t));
        let mut open = None;
        if target.is_some()
            && let Some(filed) = self.state::<Lines>(line_id(&c.name)).await?.awaited
        {
            let i = self.issue(&c.name, filed.number).await?;
            if i.status != Status::Closed {
                open = Some((filed, i.worker.is_some() || self.choice(&c.name, &i.on).await.is_ok()));
            }
        }
        let memo = self.memory.lock().unwrap().listed.get(&c.name).cloned();
        let plan = mutants::next(mutants::Look {
            checkout: &c.name,
            proving: &c.proving,
            base,
            tip,
            target,
            open,
            memo,
            now: self.now(),
            bound: settings.ms(Time::MutantsBound),
            by_hand: waited,
            answer: said.map(|s| mutants::listed(s.ok, &s.out, &s.err)),
        });
        if let Some(record) = plan.record {
            self.submit::<line::RecordListing>(record).await?;
        }
        if let Some(range) = plan.remember {
            self.memory.lock().unwrap().listed.insert(c.name.clone(), range);
        }
        Ok(plan.action)
    }

    pub(super) fn list_mutants(&self, here: &Git, target: String) -> Task<Said> {
        let (host, at) = (self.host.clone(), here.dir.to_string_lossy().into_owned());
        Task::blocking(move || {
            host.programs().run("slimfit", &["check", "--repo", &at, "--mutants", "--target", &target])
        })
    }
}
