//! What a gate, a landing's gate or idle work leaves in the host's shared
//! temporary directory, as the app measures and files it: the run user's
//! entries read as the run's steps start and as it ends; what it left
//! recorded ([`factorium_domain::tmp`]), and filed on its checkout, one open
//! issue at a time, each later run that leaves some a comment on it.

use std::collections::BTreeSet;

use factorium_domain::issue::Author;
use factorium_domain::tmp::{self, Leftovers, RecordLeft, Run, TITLE, tmp_id};
use factorium_domain::tracker;
use factorium_domain::watch::Found;
use factum::Uuid;

use crate::{Answer, App};

/// A measured run's start: its checkout, its label, and the run user's entries then.
pub(crate) struct Before {
    checkout: String,
    what: String,
    names: BTreeSet<String>,
}

impl App {
    /// Reads the directory as entry `id`'s steps start, if its run is measured ([`tmp::measured`]).
    pub(crate) fn tmp_before(&self, id: Uuid, asker: &factorium_domain::heavy::Asker, what: &str) {
        let Some(checkout) = tmp::measured(asker) else { return };
        let names = factorium_host::tmp::names(&self.host.tmp());
        let before = Before { checkout: checkout.into(), what: what.into(), names };
        self.memory.lock().unwrap().tmp.insert(id, before);
    }

    /// Reads the directory as entry `id`'s run ends: what it left, recorded and filed on its
    /// checkout. An entry whose maker still runs, or that a process still holds, is in progress
    /// ([`tmp::left`]), and one named for another listed checkout is that one's
    /// ([`tmp::of_another`]): none is this run's. Who holds what is read only when some entry
    /// would be charged otherwise. A run not measured, or that left nothing, does nothing.
    pub(crate) async fn tmp_after(&self, id: Uuid) -> Answer<()> {
        let Some(Before { checkout, what, names }) = self.memory.lock().unwrap().tmp.remove(&id) else {
            return Ok(());
        };
        let dir = self.host.tmp();
        let (after, mut new) = factorium_host::tmp::new_since(&dir, &names);
        let listed = self.listed().await?;
        let listed: Vec<&str> = listed.iter().map(|c| c.name.as_str()).collect();
        new.retain(|e| !tmp::of_another(&e.name, &checkout, &listed));
        let held = std::cell::OnceCell::new();
        let held = |name: &str| held.get_or_init(|| factorium_host::tmp::held(&dir)).contains(name);
        let left = tmp::left(&dir.to_string_lossy(), &new, |pid| self.host.alive(pid), held);
        if left.is_empty() {
            return Ok(());
        }
        let run = Run { checkout, what, at: self.now(), before: names.len() as u64, after, left };
        self.submit::<RecordLeft>(run.clone()).await?;
        self.file_left(&run).await
    }

    /// Files what `run` left on its checkout: a comment on its one open issue of them, or a new one.
    async fn file_left(&self, run: &Run) -> Answer<()> {
        let c = &run.checkout;
        let open = self.rows(tracker::issues(Some(c), false)).await?.into_iter().find(|r| r.title == TITLE);
        let said = run.line();
        if let Some(open) = open {
            return self.note(c, open.number, Author::Factorium, &format!("Again: {said}.")).await;
        }
        let dir = self.host.tmp();
        let dir = dir.display();
        let body = format!(
            "## What was seen\n\n{said}.\n\nfactorium reads the run user's entries in {dir} as each gate, landing gate \
             and idle step of {c} starts and as it ends; the new ones still there are what the run left, told by \
             their names' prefixes. Left there, they fill the disk until admission's floor holds every worker \
             (factorium ADR 0073). Each later run that leaves some is a comment here.\n\n## What to do\n\nMake every \
             step of {c}'s gate and idle work remove what it makes in {dir}: make temporary files under `$TMPDIR` \
             with a guard that removes them as it ends, and never under a fixed `/tmp` path left behind. Remove \
             the leftovers named here once nothing runs that uses them.\n\n## Acceptance\n\n- [ ] A run of the gate \
             leaves nothing new in {dir}: factorium files no comment here after it.\n"
        );
        self.issue_add(c, TITLE, &body, false, &[]).await.map(drop)
    }

    /// Doctor's findings of what runs left ([`Leftovers::findings`]).
    pub(crate) async fn tmp_findings(&self, f: &mut Vec<Found>) -> Answer<()> {
        self.state::<tmp::TmpLeftovers>(tmp_id()).await?.findings(self.now(), f);
        Ok(())
    }

    /// What runs left, as recorded.
    pub(crate) async fn tmp_leftovers(&self) -> Answer<Leftovers> {
        self.state::<tmp::TmpLeftovers>(tmp_id()).await
    }
}
