//! Guards on filing new issues:
//! - Duplicate check (ADR 0047): `worker file` and `issue add` refuse
//!   `maybe_duplicate` while the checkout holds open issues other workers filed
//!   within `duplicate_window` not named distinct, and `--same-as N` waits on
//!   an existing issue instead of filing.
//! - One change is one issue (ADR 0068): `issue add`, `worker file` and
//!   `issue block` refuse `not_apart` when waiting on an unstarted issue of the
//!   same checkout unless `--apart` says why, and `--into N` adds to it instead.

use factorium_domain::issue::{Across, Author, Blocker, IssueRef, Status, Wait};
use factorium_domain::settings::Time;
use factorium_domain::tracker;
use factorium_domain::when;
use factorium_domain::worker::Workers;
use factum::Uuid;
use serde_json::json;

use crate::work::Want;
use crate::{Answer, App, Refusal};

/// The lines of a listed duplicate issue's body it shows.
const FIRST_LINES: usize = 3;

/// The reasons an issue is apart from one it waits for, as `--apart` names them.
const REASONS: [&str; 3] = ["parallel", "sooner", "must"];

/// A listed issue the filer says its issue is distinct from, and why:
/// `--distinct-from "N: why"`.
#[derive(Clone, Debug)]
pub struct Distinct {
    pub number: u64,
    pub why: String,
}

impl std::str::FromStr for Distinct {
    type Err = String;

    fn from_str(s: &str) -> Result<Distinct, String> {
        let bad = || format!("`{s}`: name it as N: why, e.g. \"24: another crate's error\"");
        let (n, why) = s.split_once(':').ok_or_else(bad)?;
        let number = n.trim().trim_start_matches('#').parse().map_err(|_| bad())?;
        let why = why.trim();
        if why.is_empty() {
            return Err(bad());
        }
        Ok(Distinct { number, why: why.into() })
    }
}

/// Why an issue is apart from those it waits for, one of [`REASONS`] and a
/// sentence: `--apart "sooner: <why>"`.
#[derive(Clone, Debug)]
pub struct Apart(String);

impl std::str::FromStr for Apart {
    type Err = String;

    fn from_str(s: &str) -> Result<Apart, String> {
        let (named, why) = s.split_once(':').unwrap_or((s, ""));
        let (named, why) = (named.trim(), why.trim());
        if REASONS.contains(&named) && !why.is_empty() {
            return Ok(Apart(format!("{named}: {why}")));
        }
        Err(format!("`{s}`: give one of {} and a sentence, e.g. \"sooner: <why>\"", REASONS.join(", ")))
    }
}

impl App {
    /// Refuses `maybe_duplicate`, listing each, while `checkout` holds open
    /// issues other workers filed within `duplicate_window` that `distinct`
    /// does not name with a why. `from`: the issue of the worker that files,
    /// whose own filings are not listed; none for a person (`issue add`).
    pub(crate) async fn not_duplicate(
        &self,
        checkout: &str,
        from: Option<&IssueRef>,
        distinct: &[Distinct],
    ) -> Answer<()> {
        let since = self.now() - self.settings().await?.ms(Time::DuplicateWindow);
        let mut listed = Vec::new();
        for row in self.rows(tracker::issues(Some(checkout), false)).await? {
            let i = self.issue(checkout, row.number).await?;
            let Some((worker, at)) = i.filed_by_worker().filter(|&(_, at)| at > since) else { continue };
            let by = self.state::<Workers>(worker).await?.started.map(|s| IssueRef::new(&s.checkout, s.number));
            let named = distinct.iter().any(|d| d.number == i.number && !d.why.trim().is_empty());
            if named || (from.is_some() && by.as_ref() == from) {
                continue;
            }
            let by = by.map_or_else(|| format!("worker {worker}"), |f| f.to_string());
            let first: Vec<_> = i.body.lines().filter(|l| !l.trim().is_empty()).take(FIRST_LINES).collect();
            listed.push(format!(
                "- {checkout}#{} \"{}\", filed {} from {by}:\n    {}",
                i.number,
                i.title,
                when::utc(at),
                first.join("\n    ")
            ));
        }
        if listed.is_empty() {
            return Ok(());
        }
        let wait = match from {
            Some(_) => {
                "wait on it: the same command with `--same-as N` (your issue waits for it, and your title and \
                 body are added to it as a comment, \"also seen at <your issue>\"); or"
            }
            None => "comment on it instead (`issue comment`); or",
        };
        let why = format!(
            "{checkout} has open issues other workers filed in the last `duplicate_window`; one may be what you \
             file. Answer each:\n{}\nEither {wait} file anyway naming each listed issue distinct, with why: \
             `--distinct-from \"N: why\"`, once for each.",
            listed.join("\n")
        );
        Err(Refusal::new("maybe_duplicate", why))
    }

    /// Keeps on `checkout`#`number`, a new issue, each issue it was named
    /// distinct from and why: one comment by `by`.
    pub(crate) async fn note_distinct(
        &self,
        checkout: &str,
        number: u64,
        by: Author,
        distinct: &[Distinct],
    ) -> Answer<()> {
        if distinct.is_empty() {
            return Ok(());
        }
        let lines: Vec<_> =
            distinct.iter().map(|d| format!("distinct from {checkout}#{}: {}", d.number, d.why)).collect();
        self.note(checkout, number, by, &lines.join("\n")).await
    }

    /// `worker file --same-as N`: instead of filing, the worker's issue waits
    /// for `checkout`#`number`, an open issue of the same defect, which keeps
    /// what the worker saw (`title`, `body`) as its comment, "also seen at …".
    pub async fn worker_same_as(&self, worker: Uuid, checkout: &str, number: u64, title: &str, body: &str) -> Answer {
        let st = self.live(worker, Want::Any).await?.started;
        let target = self.issue(checkout, number).await?;
        if target.status == Status::Closed {
            let why = format!("{checkout}#{number} is closed: file yours, naming it distinct if it is listed");
            return Err(Refusal::new("closed", why));
        }
        let by = Author::Worker(worker);
        let seen = format!("also seen at {}#{}: {title}\n\n{body}", st.checkout, st.number);
        self.note(checkout, number, by.clone(), &seen).await?;
        let mine = format!("waits on {checkout}#{number} instead of filing \"{title}\"");
        self.note(&st.checkout, st.number, by, &mine).await?;
        let on = Blocker::Across(Across { checkout: checkout.into(), number, cut: false, why: None });
        let why = format!("it covers the defect met here: {title}");
        let mut shown = self.issue_block(&st.checkout, st.number, on, Some(&why), false).await?;
        shown["said"] = json!("Your issue waits for it: you are parked once idle, back once it lands. Stop here.");
        Ok(shown)
    }

    /// Refuses `not_apart`, naming each, while `blocked_by` holds issues of
    /// `checkout` no worker has started, unless `apart` says why. `put` says
    /// how the filer puts its issue in number `n` instead.
    pub(crate) async fn one_change(
        &self,
        checkout: &str,
        blocked_by: &[Wait],
        apart: Option<&Apart>,
        put: impl Fn(u64) -> String,
    ) -> Answer<()> {
        let mut listed = Vec::new();
        for w in blocked_by {
            let Blocker::Here(n) = w.by.clone().of(checkout) else { continue };
            let i = self.issue(checkout, n).await?;
            if apart.is_none() && i.unstarted() {
                listed.push(format!("- {checkout}#{n} \"{}\": {}", i.title, put(n)));
            }
        }
        if listed.is_empty() {
            return Ok(());
        }
        let why = format!(
            "one change is one issue, and this one would wait for an issue of its own checkout no worker has \
             started. Put it in that one:\n{}\nOr say why they are apart, `--apart \"<{}>: <a sentence>\"`: \
             `factorium issue add --help` says when each holds.",
            listed.join("\n"),
            REASONS.join("|")
        );
        Err(Refusal::new("not_apart", why))
    }

    /// Keeps on `checkout`#`number` why it is apart, if told: a comment by `by`.
    pub(crate) async fn note_apart(
        &self,
        checkout: &str,
        number: u64,
        by: Author,
        apart: Option<&Apart>,
    ) -> Answer<()> {
        let Some(Apart(why)) = apart else { return Ok(()) };
        self.note(checkout, number, by, &format!("apart from what it waits for, {why}")).await
    }

    /// `issue block` as a person or the watch runs it: [`App::issue_block`],
    /// refused as [`App::one_change`] says unless the issue waits for `by`
    /// already, `apart` kept on it.
    pub async fn issue_block_apart(
        &self,
        checkout: &str,
        number: u64,
        by: Blocker,
        why: Option<&str>,
        apart: Option<&Apart>,
    ) -> Answer {
        let held = self.issue(checkout, number).await?.blocked_by();
        let wait = Wait { by: by.clone(), why: None };
        if !matches!(by.clone().of(checkout), Blocker::Here(n) if n == number || held.contains(&n)) {
            let put = |n| {
                format!(
                    "add {checkout}#{number}'s body to its own (`issue edit {checkout} {n} --body-file <f>`) and close {checkout}#{number}"
                )
            };
            self.one_change(checkout, &[wait], apart, put).await?;
        }
        self.issue_block(checkout, number, by, why, false).await?;
        self.note_apart(checkout, number, Author::Owner, apart).await?;
        self.issue_show(checkout, number).await
    }

    /// `worker file --into N`: instead of filing, `title` and `body` are put
    /// in `checkout`#`number`, which no worker has started, as the worker's
    /// comment: its worker's brief carries it. Answers that issue.
    pub async fn worker_into(&self, worker: Uuid, checkout: &str, number: u64, title: &str, body: &str) -> Answer {
        let st = self.live(worker, Want::Any).await?.started;
        if !self.issue(checkout, number).await?.unstarted() {
            let why = format!(
                "{checkout}#{number} is closed, or a worker has started it: file yours, waiting for it if it needs its code"
            );
            return Err(Refusal::new("started", why));
        }
        let by = Author::Worker(worker);
        let part = format!("a part of this issue too, from {}#{}: {title}\n\n{body}", st.checkout, st.number);
        self.note(checkout, number, by.clone(), &part).await?;
        let mine = format!("put \"{title}\" in {checkout}#{number}");
        self.note(&st.checkout, st.number, by, &mine).await?;
        self.issue_show(checkout, number).await
    }
}
