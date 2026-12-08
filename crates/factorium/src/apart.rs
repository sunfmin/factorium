//! One change is one issue (docs/adr/0068-one-change-is-one-issue.md):
//! `issue add`, `worker file` and `issue block` refuse `not_apart` an issue
//! that would wait for one of its own checkout no worker has started,
//! unless told why the two are apart.

use factorium_domain::issue::{Author, Blocker, Wait};
use factum::Uuid;

use crate::work::Want;
use crate::{Answer, App, Refusal};

/// The reasons an issue is apart from one it waits for, as `--apart` names
/// them; what each means is `issue add`'s help.
const REASONS: [&str; 3] = ["parallel", "sooner", "must"];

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
