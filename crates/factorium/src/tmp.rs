//! What a gate, a landing's gate or idle work leaves in the host's shared
//! temporary directory, as the app measures and files it: the run user's
//! entries read as the run's steps start and as it ends; what it left
//! recorded ([`factorium_domain::tmp`]), and filed on its checkout, one open
//! issue at a time, each later run that leaves some a comment on it.

use std::path::Path;

use factorium_domain::declared;
use factorium_domain::heavy::Asker;
use factorium_domain::issue::Author;
use factorium_domain::tmp::{self, Leftovers, RecordLeft, Run, TITLE, tmp_id};
use factorium_domain::tracker;
use factorium_domain::watch::Found;
use factorium_host::Host;
use factorium_host::tmp::{Before, Since};

use crate::{Answer, App};

/// A measured run's start: its checkout, the prefixes its tree declares (`tmp_prefixes`), its
/// label, and the directory then. Both reads of the directory are the run's own, made in
/// its task beside the ticks: as it ends, each new entry is sized, everything under it, and on
/// 2026-12-15 that took 218 s of one tick (daemon.log, the tick of 17:23:31Z), every line held up
/// behind it.
pub(crate) struct Measure {
    checkout: String,
    declared: Vec<String>,
    what: String,
    start: Before,
}

/// What a measured run's end read: the directory, as its issue names it, and the new entries
/// still there, each sized, but those another run holds; which of them are the run's is the app's to
/// tell ([`App::tmp_after`]).
pub(crate) struct Measured {
    dir: String,
    checkout: String,
    declared: Vec<String>,
    what: String,
    at: i64,
    before: u64,
    since: Since,
}

impl Measure {
    /// Reads `host`'s directory as `asker`'s run of `what` starts in the tree `at`, if it is measured
    /// ([`tmp::measured`]). It blocks: called in the run's task.
    pub(crate) fn start(host: &dyn Host, asker: &Asker, what: &str, at: &Path) -> Option<Self> {
        let checkout = tmp::measured(asker)?.into();
        let text = std::fs::read_to_string(at.join(declared::FILE)).ok();
        let declared = declared::read(text.as_deref()).map(|d| d.tmp_prefixes).unwrap_or_default();
        Some(Measure { checkout, declared, what: what.into(), start: Before::read(&host.tmp()) })
    }

    /// Reads it again as the run ends `at`, sizing each new entry. It blocks, as [`Self::start`].
    pub(crate) fn end(self, host: &dyn Host, at: i64) -> Measured {
        let Measure { checkout, declared, what, start } = self;
        let dir = host.tmp();
        let since = start.since(host, &dir);
        let dir = dir.to_string_lossy().into_owned();
        Measured { dir, checkout, declared, what, at, before: start.count(), since }
    }
}

impl App {
    /// Records and files on its checkout what a run left, as its end measured it: of the new
    /// entries, those its checkout's name or a prefix it declares ties to it ([`tmp::of`]), but one
    /// whose maker still runs, in progress. One whose entries' holders could not be read is recorded as
    /// not judged, and files nothing. A run not measured, or that left nothing, does nothing.
    pub(crate) async fn tmp_after(&self, measured: Option<Measured>) -> Answer<()> {
        let Some(Measured { dir, checkout, declared, what, at, before, since }) = measured else {
            return Ok(());
        };
        let listed = self.listed().await?;
        let listed: Vec<&str> = listed.iter().map(|c| c.name.as_str()).collect();
        let Since { count: after, mut new, unjudged } = since;
        new.retain(|e| tmp::of(&e.name, &checkout, &declared, &listed));
        let left = tmp::left(&dir, &new, |pid| self.host.alive(pid));
        if left.is_empty() {
            return Ok(());
        }
        let run = Run { checkout, what, at, before, after, left, unjudged };
        self.submit::<RecordLeft>(run.clone()).await?;
        if run.unjudged.is_some() {
            return Ok(());
        }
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
             and idle step of {c} starts and as it ends; the new ones still there named for {c} (`{c}-`, `.` or \
             `_`), or with a prefix its factorium.toml declares (`tmp_prefixes`), are what the run left. Left there, \
             they fill the disk until admission's floor holds every worker (factorium ADR 0073). Each later run that \
             leaves some is a comment here. `factorium doctor --help` has the rule whole, and how to tell whose an entry \
             is.\n\n## What to do\n\nMake every \
             step of {c}'s gate and idle work make its temporary files under `$TMPDIR`, and none under a fixed `/tmp` \
             path: each run's `TMPDIR` is a directory of its own, which factorium removes as the run ends, however it \
             ends. What must be in {dir} all the same, remove with a guard as the step ends. Remove \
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
