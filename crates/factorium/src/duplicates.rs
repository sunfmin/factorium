//! A filing that may repeat an open issue (docs/adr/0047-a-worker-meeting-an-open-issue-s-defect-waits-on-it.md):
//! `worker file` and `issue add` refuse `maybe_duplicate` while the checkout
//! holds open issues other workers filed within `duplicate_window` that the
//! filer has not named distinct, each with its why.

use factorium_domain::issue::{Across, Author, Blocker, IssueRef};
use factorium_domain::settings::Time;
use factorium_domain::tracker;
use factorium_domain::when;
use factorium_domain::worker::Workers;
use factum::Uuid;
use serde_json::json;

use crate::work::Want;
use crate::{Answer, App, Refusal};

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
        Ok(Distinct { number, why: why.trim().into() })
    }
}

/// Who files: a worker, from its issue, or a person (`issue add`).
pub(crate) enum Filer {
    Worker(IssueRef),
    Person,
}

/// The lines of a listed issue's body it shows.
const FIRST_LINES: usize = 3;

impl App {
    /// Refuses `maybe_duplicate`, listing each, while `checkout` holds open
    /// issues other workers filed within `duplicate_window` (not from
    /// `filer`'s own issue) that `distinct` does not name with a why.
    pub(crate) async fn not_duplicate(&self, checkout: &str, filer: &Filer, distinct: &[Distinct]) -> Answer<()> {
        let since = self.now() - self.settings().await?.ms(Time::DuplicateWindow);
        let mut listed = Vec::new();
        for row in self.rows(tracker::issues(Some(checkout), false)).await? {
            let i = self.issue(checkout, row.number).await?;
            let Some((worker, at)) = i.filed_by_worker().filter(|&(_, at)| at > since) else { continue };
            let from = self.state::<Workers>(worker).await?.started.map(|s| IssueRef::new(&s.checkout, s.number));
            let named = distinct.iter().any(|d| d.number == i.number && !d.why.trim().is_empty());
            if named || matches!(filer, Filer::Worker(own) if from.as_ref() == Some(own)) {
                continue;
            }
            let from = from.map_or_else(|| format!("worker {worker}"), |f| f.to_string());
            let first: Vec<_> = i.body.lines().filter(|l| !l.trim().is_empty()).take(FIRST_LINES).collect();
            listed.push(format!(
                "- {checkout}#{} \"{}\", filed {} from {from}:\n    {}",
                i.number,
                i.title,
                when::utc(at),
                first.join("\n    ")
            ));
        }
        if listed.is_empty() {
            return Ok(());
        }
        let wait = match filer {
            Filer::Worker(_) => {
                "wait on it: the same command with `--same-as N` (your issue waits for it, and your title and \
                 body are added to it as a comment, \"also seen at <your issue>\"); or"
            }
            Filer::Person => "comment on it instead (`issue comment`); or",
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
    /// Answers the worker's issue, its new block among it.
    pub async fn worker_same_as(&self, worker: Uuid, checkout: &str, number: u64, title: &str, body: &str) -> Answer {
        let st = self.live(worker, Want::Any).await?.started;
        let target = self.issue(checkout, number).await?;
        if target.status == factorium_domain::issue::Status::Closed {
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
}
