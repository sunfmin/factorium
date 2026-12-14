//! What a gate, a landing's gate or idle work leaves in the host's shared
//! temporary directory, as the app measures and files it: the run user's
//! entries read as the run's steps start and as it ends; what it left
//! recorded ([`factorium_domain::tmp`]), and filed on its checkout, one open
//! issue at a time, each later run that leaves some a comment on it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use factorium_domain::heavy::Asker;
use factorium_domain::issue::Author;
use factorium_domain::tmp::{self, Leftovers, RecordLeft, Run, TITLE, tmp_id};
use factorium_domain::tracker;
use factorium_domain::watch::Found;
use factorium_host::Host;

use crate::{Answer, App};

/// A measured run's start: its checkout, its label, the directory, and the run user's entries
/// then. Both reads of the directory are the run's own, made in its task beside the ticks: as it
/// ends, each new entry is sized, everything under it, and a large new tree took 218 s, every line
/// held up behind the tick that waited for it (factorium#904).
pub(crate) struct Measure {
    checkout: String,
    what: String,
    dir: PathBuf,
    names: BTreeSet<String>,
}

/// What a measured run left: the directory, as its issue names it, and the run.
pub(crate) struct Measured {
    dir: String,
    run: Run,
}

impl Measure {
    /// Reads `host`'s directory as `asker`'s run of `what` starts, if it is measured
    /// ([`tmp::measured`]). It blocks: called in the run's task.
    pub(crate) fn start(host: &dyn Host, asker: &Asker, what: &str) -> Option<Self> {
        let checkout = tmp::measured(asker)?.into();
        let dir = host.tmp();
        let names = factorium_host::tmp::names(&dir);
        Some(Measure { checkout, what: what.into(), dir, names })
    }

    /// Reads it again as the run ends `at`: what it left, if anything. It blocks, as [`Self::start`].
    pub(crate) fn end(self, at: i64) -> Option<Measured> {
        let Measure { checkout, what, dir, names } = self;
        let (after, new) = factorium_host::tmp::new_since(&dir, &names);
        let dir = dir.to_string_lossy().into_owned();
        let left = tmp::left(&dir, &new);
        let run = Run { checkout, what, at, before: names.len() as u64, after, left };
        (!run.left.is_empty()).then_some(Measured { dir, run })
    }
}

impl App {
    /// Records and files on its checkout what a run left, as its end measured it.
    pub(crate) async fn tmp_after(&self, measured: Option<Measured>) -> Answer<()> {
        let Some(Measured { dir, run }) = measured else { return Ok(()) };
        self.submit::<RecordLeft>(run.clone()).await?;
        self.file_left(&dir, &run).await
    }

    /// Files what `run` left on its checkout: a comment on its one open issue of them, or a new one.
    async fn file_left(&self, dir: &str, run: &Run) -> Answer<()> {
        let c = &run.checkout;
        let open = self.rows(tracker::issues(Some(c), false)).await?.into_iter().find(|r| r.title == TITLE);
        let said = run.line();
        if let Some(open) = open {
            return self.note(c, open.number, Author::Factorium, &format!("Again: {said}.")).await;
        }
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
