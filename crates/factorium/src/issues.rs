//! The tracker: every `issue` command, and the issue reads and notes the
//! daemon, the line, the watch and a worker's life share.

use factorium_domain::checkout::Checkouts;
use factorium_domain::decided;
use factorium_domain::goal::Goals;
use factorium_domain::issue::*;
use factorium_domain::line::Lines;
use factorium_domain::line_id;
use factorium_domain::tracker::{self, shown};
use factorium_domain::when;
use factorium_domain::worker::Workers;
use factorium_domain::{checkout_id, issue_id};
use factum::{Aggregate, Command};
use serde_json::json;

use crate::apart::Apart;
use crate::duplicates::Distinct;
use crate::kept::Why;
use crate::life::End;
use crate::{Answer, App, Refusal};

/// A Decided record as [`App::records`] finds it.
pub(crate) struct Found {
    pub checkout: String,
    pub number: u64,
    pub at: Option<i64>,
    pub place: Place,
    pub id: Option<u64>,
    pub record: decided::Record,
}

/// One thing an issue waits for: as the CLI names it, why (none for its
/// time), and how it was met, or `None` while it is not.
#[derive(serde::Serialize)]
pub(crate) struct Waited {
    pub on: String,
    pub why: Option<String>,
    pub met: Option<String>,
}

/// The characters of the last comment's text a brief answers.
const BRIEF_TEXT: usize = 300;

/// A comment as an issue's answer shows it.
fn note(c: &Note) -> serde_json::Value {
    let mut shown = json!({ "text": c.text, "by": c.by.to_string(), "at": c.at });
    if let Some(id) = c.decided {
        shown["decided"] = json!(decided::name(id));
    }
    shown
}

impl App {
    /// Makes an issue numbered one past the checkout's last, waiting from
    /// the start for the issues in `blocked_by`, of its checkout or of
    /// others, each for its why, so no tick sees it ready without them.
    pub async fn issue_add(
        &self,
        checkout: &str,
        title: &str,
        body: &str,
        waiting_for_human: bool,
        blocked_by: &[Wait],
    ) -> Answer {
        let waiting = waiting_for_human.then_some(None);
        self.issue_add_on(checkout, title, body, waiting, blocked_by, On::default()).await
    }

    /// [`App::issue_add`], its worker to start as `on` says: with the rules
    /// and skills of the role directory it names, on the account it names.
    /// Refused unless the role is a directory named by its absolute path and
    /// the account is one this host can use. `waiting`: it waits for a
    /// person from the start, with why if one is given.
    pub async fn issue_add_on(
        &self,
        checkout: &str,
        title: &str,
        body: &str,
        waiting: Option<Option<&str>>,
        blocked_by: &[Wait],
        on: On,
    ) -> Answer {
        let (title, body) = (title.into(), body.into());
        let open = Open {
            checkout: checkout.into(),
            title,
            body,
            waiting_for_human: waiting.is_some(),
            why: waiting.flatten().map(String::from),
            blocked_by: blocked_by.to_vec(),
            on,
            ..Open::default()
        };
        let checkout = open.checkout.clone();
        let number = self.checked_file(open).await?;
        self.issue_show(&checkout, number).await
    }

    /// `issue add` as `open` says it, its urgent mark among it: checked as
    /// [`App::issue_add_on`], refused `maybe_duplicate` while its checkout
    /// holds open issues workers filed lately that `distinct` does not name
    /// ([`App::not_duplicate`]), and `not_apart` while it waits for one of
    /// its checkout not started and `apart` says no why
    /// ([`App::one_change`]), and `no_goal` or `dropped` for a `goal` that is
    /// not there or was dropped; filed, its body [`App::based`], the whys
    /// `distinct` and `apart` give kept on it as the owner's comments, and
    /// answered, put in `goal` with what the owner sees of it, if given.
    pub async fn issue_file(
        &self,
        mut open: Open,
        distinct: &[Distinct],
        apart: Option<&Apart>,
        goal: Option<(u64, Option<String>)>,
    ) -> Answer {
        let checkout = open.checkout.clone();
        self.checkout(&checkout).await?;
        if let Some((n, _)) = &goal {
            self.goals().await?.kept(*n).map_err(factum::Error::Rejected)?;
        }
        self.not_duplicate(&checkout, None, distinct).await?;
        let put = |n| format!("add this to its body (`issue edit {checkout} {n} --body-file <f>`)");
        self.one_change(&checkout, &open.blocked_by, apart, put).await?;
        open.body = self.based(&checkout, &open.body).await?;
        let number = self.checked_file(open).await?;
        self.put_filed(IssueRef::new(&checkout, number), goal).await?;
        self.note_distinct(&checkout, number, Author::Owner, distinct).await?;
        self.note_apart(&checkout, number, Author::Owner, apart).await?;
        self.issue_show(&checkout, number).await
    }

    /// `open` checked as [`App::issue_add_on`] and filed: its number.
    async fn checked_file(&self, open: Open) -> Answer<u64> {
        self.checkout(&open.checkout).await?;
        self.on_here(&open.on)?;
        for w in &open.blocked_by {
            self.blocker(&open.checkout, w.by.clone()).await?;
        }
        self.open_issue(open).await
    }

    /// An issue filed from another as `filed` says, of its checkout, ready, from the proving
    /// tip: `title`, and `body` after the line that names the tip. The one way an issue is
    /// filed again or for an overrule.
    pub(crate) async fn file_from_tip(&self, filed: Filed, title: &str, body: &str) -> Answer<IssueRef> {
        let checkout = filed.from.checkout.clone();
        let body = self.on_tip(&checkout, body).await?;
        let open = Open {
            checkout: checkout.clone(),
            title: title.into(),
            body,
            filed: Some(filed.clone()),
            ..Open::default()
        };
        let again = IssueRef::new(&checkout, self.open_issue(open).await?);
        self.put_refiled(&again, &filed).await?;
        Ok(again)
    }

    /// `body` after the line that names `checkout`'s proving tip, fetched
    /// now; where origin does not answer, as last fetched.
    async fn on_tip(&self, checkout: &str, body: &str) -> Answer<String> {
        let c = self.checkout(checkout).await?;
        let git = self.host.git(&c.path);
        let tip = git.fetch(&c.proving).or_else(|_| git.sha(&c.fetched_proving())).map_err(crate::fail("git"))?;
        Ok(format!("Based on {checkout} origin/{} {tip}.\n\n{body}", c.proving))
    }

    /// `body` as a filed issue of `checkout` holds it: [`App::on_tip`],
    /// unless a line of it names what it is based on, or it is empty, which
    /// is refused as it is.
    pub(crate) async fn based(&self, checkout: &str, body: &str) -> Answer<String> {
        if body.trim().is_empty() || body.lines().any(names_base) {
            return Ok(body.into());
        }
        self.on_tip(checkout, body).await
    }

    /// Whether `worker`'s issue is marked urgent now: none started, no.
    pub(crate) async fn urgent_worker(&self, worker: factum::Uuid) -> Answer<bool> {
        let Some(st) = self.state::<Workers>(worker).await?.started else { return Ok(false) };
        Ok(self.issue(&st.checkout, st.number).await.is_ok_and(|i| i.urgent))
    }

    /// Records which urgent issues halt the host now
    /// (docs/adr/0015-an-urgent-issue-halts-the-host.md), read from the open issues.
    pub(crate) async fn note_halt(&self) -> Answer<()> {
        let mut urgent = Vec::new();
        for r in self.rows(tracker::issues(None, false)).await?.into_iter().filter(|r| r.urgent) {
            urgent.push(self.issue(&r.checkout, r.number).await?);
        }
        let by: Vec<String> = halts(&urgent).map(|i| format!("{}#{}", i.checkout, i.number)).collect();
        let workers = halts(&urgent).filter_map(|i| i.worker).collect();
        let halt = factorium_domain::heavy::Halt { by, workers };
        self.submit::<factorium_domain::heavy::NoteHalt>(halt).await
    }

    /// Opens `open` as the checkout's next issue; answers its number.
    pub(crate) async fn open_issue(&self, mut open: Open) -> Answer<u64> {
        open.decided = self.give_numbers(decided::in_body(&open.body).len()).await?;
        loop {
            let last = self.rows(tracker::last_issue(&open.checkout)).await?;
            open.number = last.first().map_or(0, |r| r.number) + 1;
            match self.submit::<OpenIssue>(&open).await {
                // Another command took the number first: take the next.
                Err(r) if r.code == "number_taken" => continue,
                Err(r) => return Err(r),
                Ok(()) => return Ok(open.number),
            }
        }
    }

    /// The issues of a checkout, or of every checkout; open ones unless
    /// `closed` says to list the closed ones too: each row as the tracker
    /// keeps it, with its issue's brief, so one call says what every
    /// checkout is doing and waiting on.
    pub async fn issue_list(&self, checkout: Option<&str>, closed: bool) -> Answer {
        let rows = self.rows(tracker::issues(checkout, closed)).await?;
        let mut list = shown(&rows);
        let goals = self.goals().await?;
        for (row, r) in list.as_array_mut().into_iter().flatten().zip(&rows) {
            let brief = self.brief(&self.issue(&r.checkout, r.number).await?, &goals).await?;
            for (k, v) in brief.as_object().into_iter().flatten() {
                row[k] = v.clone();
            }
        }
        Ok(list)
    }

    /// What an issue in `status` held by `worker` is doing ([`Doing`]).
    async fn doing(&self, status: Status, worker: Option<factum::Uuid>) -> Answer<Doing> {
        let held = match worker {
            Some(w) => Some(self.state::<Workers>(w).await?),
            None => None,
        };
        Ok(Doing::of(status, held.as_ref()))
    }

    pub(crate) async fn issue(&self, checkout: &str, number: u64) -> Answer<Issue> {
        let i = self.state::<Issues>(issue_id(checkout, number)).await?;
        if i.opened() { Ok(i) } else { Err(Refusal::new("no_issue", format!("{checkout}#{number} does not exist"))) }
    }

    pub async fn issue_show(&self, checkout: &str, number: u64) -> Answer {
        self.shown_issue(checkout, number, false).await
    }

    /// `issue show --steps`: each attempt in `spent` answers too its
    /// `steps`, where its time went (factorium#308).
    pub async fn issue_show_steps(&self, checkout: &str, number: u64) -> Answer {
        self.shown_issue(checkout, number, true).await
    }

    /// `issue show --brief`.
    pub async fn issue_show_brief(&self, checkout: &str, number: u64) -> Answer {
        self.brief(&self.issue(checkout, number).await?, &self.goals().await?).await
    }

    /// Where `i` stands, each field as the full answer has it but `waits`,
    /// only those not met, each `on` and `why`; `comments`, only the last, its text cut to its
    /// first [`BRIEF_TEXT`] characters (`cut`: true); and `spent`, its `ms`
    /// alone. `doing`: its live worker's status, why and since.
    async fn brief(&self, i: &Issue, goals: &Goals) -> Answer<serde_json::Value> {
        let held = match i.worker {
            Some(w) => Some(self.state::<Workers>(w).await?),
            None => None,
        };
        let doing = held.as_ref().map(|wk| json!({ "status": wk.status, "why": wk.why, "since": wk.since }));
        let waits = self.blockers(i).await?.into_iter().filter(|w| w.met.is_none());
        let waits: Vec<_> = waits.map(|w| json!({ "on": w.on, "why": w.why })).collect();
        let last = i.comments.last().map(|c| {
            let mut shown = note(c);
            if c.text.chars().count() > BRIEF_TEXT {
                (shown["text"], shown["cut"]) =
                    (json!(c.text.chars().take(BRIEF_TEXT).collect::<String>()), json!(true));
            }
            shown
        });
        Ok(json!({
            "checkout": i.checkout,
            "number": i.number,
            "title": i.title,
            "status": Doing::of(i.status, held.as_ref()),
            "urgent": i.urgent,
            "goal": App::goal_named(goals, &i.checkout, i.number),
            "reason": i.reason,
            "worker": i.worker,
            "doing": doing,
            "waits": waits,
            "comments": last.into_iter().collect::<Vec<_>>(),
            "spent": { "ms": self.issue_ms(i).await? },
        }))
    }

    async fn shown_issue(&self, checkout: &str, number: u64, steps: bool) -> Answer {
        let i =
            self.issue(checkout, number).await?.numbered(&self.state::<decided::Numbers>(decided::numbers_id()).await?);
        let c = self.state::<Checkouts>(checkout_id(checkout)).await?;
        let role = c.role_for(i.on.role.as_deref());
        Ok(json!({
            "checkout": i.checkout,
            "number": i.number,
            "title": i.title,
            "body": i.body,
            "status": self.doing(i.status, i.worker).await?,
            "urgent": i.urgent,
            "goal": App::goal_named(&self.goals().await?, checkout, number),
            "blocked_by": i.blocked_by(),
            "blocked_across": i.blocked_across(),
            "waits": self.blockers(&i).await?,
            "not_before": i.not_before.map(|at| json!({ "ms": at, "utc": when::utc(at) })),
            "reason": i.reason,
            "worker": i.worker,
            "claim": i.claim,
            "tasks": i.tasks,
            "role": role.map(|(r, _)| r),
            "role_from": role.map(|(_, from)| from),
            "account": i.on.account,
            "model": i.on.model,
            "spent": self.issue_spent(&i, steps).await?,
            "decided": i.decided.iter().map(|m| decided::name(m.id)).collect::<Vec<_>>(),
            "comments": i.comments.iter().map(note).collect::<Vec<_>>(),
        }))
    }

    /// `issue edit`: changes what `edit` names, all of it or, refused, none
    /// (its `fresh` numbers are given here). A title or body changed reaches
    /// a live worker. A role, checked as at [`App::issue_add_on`], is for the
    /// workers that start from now: a live one keeps the directory it started
    /// in, and the change is kept as a comment saying from what to what, so
    /// the next worker's brief carries why its role differs. The urgent mark
    /// puts its start, its worker's heavy commands and its landing ahead
    /// (docs/adr/0015-an-urgent-issue-halts-the-host.md).
    pub async fn issue_edit(&self, mut edit: Edit) -> Answer {
        if let RoleEdit::Name(role) = &edit.role {
            self.role_here(Some(role))?;
        }
        // A record the edit adds takes the next number; one it keeps keeps its
        // own. Another edit that came first refuses it (`no_numbers`): edit again.
        let was = self.issue(&edit.checkout, edit.number).await?;
        edit.fresh = self.give_numbers(unnumbered(&was, edit.body.as_ref().unwrap_or(&was.body))).await?;
        self.submit::<EditIssue>(&edit).await?;
        let (checkout, number) = (edit.checkout.as_str(), edit.number);
        let is = self.issue(checkout, number).await?;
        if was.on.role != is.on.role {
            let named = |r: &Option<String>| r.as_ref().map_or("no role".to_string(), |r| format!("`{r}`"));
            let text = format!(
                "The owner changed this issue's role from {} to {}: each attempt that starts from now starts with it; a worker already started keeps the role it started with.",
                named(&was.on.role),
                named(&is.on.role)
            );
            self.note(checkout, number, Author::Factorium, &text).await?;
        }
        let passed = match was.worker {
            Some(worker) => self.pass_edit(worker, &was, &is).await?,
            None => None,
        };
        let mut shown = self.issue_show(checkout, number).await?;
        if let Some((delivery, why)) = passed {
            shown["delivery"] = json!(delivery);
            if let Some(why) = why {
                shown["undelivered"] = json!(why);
            }
        }
        Ok(shown)
    }

    /// Closes an issue; a worker on it ends. The attempt whose worktree its
    /// last attempt left on disk is abandoned ([`App::abandon`]). Claimed
    /// ([`App::claimed`]), but never refused for a start under way: the
    /// owner's stop wins. It closes, abandoning nothing, and the start ends
    /// its worker, its worktree kept ([`App::start_worker`]).
    pub async fn issue_close(&self, checkout: &str, number: u64, reason: &str) -> Answer {
        let closed = self.claimed_close(checkout, number, reason).await;
        match closed {
            Err(r) if r.code == "claimed" => {
                // A start's, or one gone since: only another command's refuses.
                match self.issue(checkout, number).await?.claim {
                    Some(c) if c.by != Claimant::Start => Err(r),
                    _ => self.close(checkout, number, reason, true).await,
                }
            }
            closed => closed,
        }
    }

    async fn claimed_close(&self, checkout: &str, number: u64, reason: &str) -> Answer {
        self.claimed(checkout, number, Claimant::Close, async {
            let issue = self.issue(checkout, number).await?;
            // A checkout off the list has no worktrees factorium removes.
            let left = match self.checkout(checkout).await {
                Ok(c) => self.left(&issue).await?.map(|st| (c, st)),
                Err(_) => None,
            };
            let Some((c, st)) = left else { return self.close(checkout, number, reason, false).await };
            let done = self.abandon(&c, &st, Why::Close(reason)).await?;
            Ok(done.shown(self.issue_show(checkout, number).await?))
        })
        .await
    }

    /// Closes an issue for `reason`; a worker on it ends, keeping its worktree if `keep`.
    pub(crate) async fn close(&self, checkout: &str, number: u64, reason: &str, keep: bool) -> Answer {
        self.leave::<CloseIssue>(checkout, number, reason, keep).await
    }

    /// Leaves an issue to a person: only `issue ready` moves it again. A
    /// worker on it ends, keeping its worktree; one still starting, its
    /// start ends ([`App::start_worker`]).
    pub async fn issue_wait_for_human(&self, checkout: &str, number: u64, reason: &str) -> Answer {
        self.leave::<WaitForHuman>(checkout, number, reason, true).await
    }

    /// The issue leaves its worker: command `C` moves it, for `reason`, and
    /// the worker on it, if one is, ends as [`Issue::left_why`] says,
    /// keeping its worktree if `keep`.
    async fn leave<C: Command<Params = Because>>(
        &self,
        checkout: &str,
        number: u64,
        reason: &str,
        keep: bool,
    ) -> Answer {
        let worker = self.issue(checkout, number).await?.worker;
        self.submit::<C>(Because { checkout: checkout.into(), number, reason: reason.into() }).await?;
        if let (Some(w), Some(why)) = (worker, self.issue(checkout, number).await?.left_why()) {
            self.end_worker(w, End::because(why, keep)).await?;
        }
        self.issue_show(checkout, number).await
    }

    /// Starts an issue over on purpose: the attempt whose worktree its last
    /// attempt kept is abandoned ([`App::abandon`]), so its next start
    /// begins from the proving tip; nothing is lost. Claimed
    /// ([`App::claimed`]), so refused while a worker is on the issue; its
    /// state (ready or waiting for a person) stays.
    pub async fn issue_start_over(&self, checkout: &str, number: u64, why: &str) -> Answer {
        if why.trim().is_empty() {
            return Err(Refusal::new("no_reason", "say why the issue starts over"));
        }
        self.claimed(checkout, number, Claimant::StartOver, async {
            let (c, issue) = (self.checkout(checkout).await?, self.issue(checkout, number).await?);
            let Some(st) = self.kept_now(&c, &issue).await? else {
                let mut shown = self.issue_show(checkout, number).await?;
                shown["discarded"] = json!(false);
                shown["said"] = json!("nothing was kept to discard: the next start begins from the proving tip");
                return Ok(shown);
            };
            let done = self.abandon(&c, &st, Why::StartOver(why)).await?;
            Ok(done.shown(self.issue_show(checkout, number).await?))
        })
        .await
    }

    /// Runs `act` holding issue `number`'s claim for `by`, freed once it
    /// is done (factorium#189): what `act` reads of the issue's worktrees,
    /// no start changes before it acts. Refused while another holds it; a
    /// claim whose process is gone is cleared first. A closed issue takes
    /// no start, so `act` runs on one unclaimed.
    pub(crate) async fn claimed<T>(
        &self,
        checkout: &str,
        number: u64,
        by: Claimant,
        act: impl Future<Output = Answer<T>>,
    ) -> Answer<T> {
        self.clear_dead_claim(&self.issue(checkout, number).await?).await?;
        let claim = Claiming { checkout: checkout.into(), number, claim: Claim { by, pid: std::process::id() } };
        match self.submit::<ClaimIssue>(claim.clone()).await {
            Err(r) if r.code == "ended" => return act.await,
            claimed => claimed?,
        }
        let done = act.await;
        self.unclaim(claim).await?;
        done
    }

    /// Frees `claim`, if it holds its issue still: closed, it holds none.
    pub(crate) async fn unclaim(&self, claim: Claiming) -> Answer<()> {
        match self.submit::<UnclaimIssue>(claim).await {
            Err(r) if r.code == "ended" => Ok(()),
            freed => freed,
        }
    }

    /// Clears `issue`'s claim if the process that holds it is gone.
    pub(crate) async fn clear_dead_claim(&self, issue: &Issue) -> Answer<()> {
        match &issue.claim {
            Some(c) if !self.host.alive(c.pid) => {
                let (checkout, number) = (issue.checkout.clone(), issue.number);
                self.unclaim(Claiming { checkout, number, claim: c.clone() }).await
            }
            _ => Ok(()),
        }
    }

    pub async fn issue_ready(&self, checkout: &str, number: u64) -> Answer {
        self.submit::<ReadyIssue>(IssueRef::new(checkout, number)).await?;
        self.issue_show(checkout, number).await
    }

    /// `issue comment`: owes the comment to the worker on the issue, if one
    /// is, records it, then passes it on ([`App::pass_comment`]). The answer's
    /// `delivery` says how; `undelivered`, why it did not reach the worker.
    /// Comments factorium writes itself are recorded only.
    pub async fn issue_comment(&self, checkout: &str, number: u64, text: &str) -> Answer {
        self.comment(checkout, number, text, false).await
    }

    /// `issue comment --unless-landing`: [`App::issue_comment`], refused,
    /// recording no comment, when the issue can take no more work.
    pub async fn issue_comment_unless_landing(&self, checkout: &str, number: u64, text: &str) -> Answer {
        self.comment(checkout, number, text, true).await
    }

    async fn comment(&self, checkout: &str, number: u64, text: &str, unless_landing: bool) -> Answer {
        let owed = loop {
            let issue = self.issue(checkout, number).await?;
            if unless_landing {
                issue.takes_work().map_err(factum::Error::Rejected)?;
            }
            let owed = match issue.worker {
                Some(worker) => self.owe(worker, text, unless_landing).await?.map(|id| (worker, id)),
                None => None,
            };
            let to = To { worker: issue.worker, unless_landing };
            match self.note_to(checkout, number, Author::Owner, text, Some(to)).await {
                // A worker took it or left it since it was read, or it closed: read again.
                Err(r) if r.code == "moved" || (unless_landing && r.code == "ended") => {}
                recorded => break recorded.map(|()| owed)?,
            }
        };
        let (delivery, why) = match owed {
            Some((worker, id)) => self.pass_comment(worker, id, text).await?,
            None => ("none", None),
        };
        let mut shown = self.issue_show(checkout, number).await?;
        shown["delivery"] = json!(delivery);
        if let Some(why) = why {
            shown["undelivered"] = json!(why);
        }
        Ok(shown)
    }

    /// Records a comment on an issue, the one record of what is said about
    /// it: by the owner, its workers, the watch, and factorium. Recording
    /// passes it to no one.
    pub(crate) async fn note(&self, checkout: &str, number: u64, by: Author, text: &str) -> Answer<()> {
        self.issue(checkout, number).await?;
        self.note_to(checkout, number, by, text, None).await
    }

    /// Records a comment on an issue that is, `to` its worker or no one.
    async fn note_to(&self, checkout: &str, number: u64, by: Author, text: &str, to: Option<To>) -> Answer<()> {
        let record = decided::in_comment(text).is_some();
        let decided = self.give_numbers(usize::from(record)).await?.first().copied();
        let comment = Comment { checkout: checkout.into(), number, text: text.into(), by, decided, to };
        self.submit::<CommentIssue>(comment).await
    }

    /// The next `count` numbers of the host's Decided records, once the
    /// records made before numbers were given have theirs ([`App::number_decided`]).
    pub(crate) async fn give_numbers(&self, count: usize) -> Answer<Vec<u64>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        if !self.state::<decided::Numbers>(decided::numbers_id()).await?.swept {
            self.number_decided().await?;
        }
        self.numbers(count, false).await
    }

    /// `count` numbers given, as the sequence recorded them.
    async fn numbers(&self, count: usize, sweep: bool) -> Answer<Vec<u64>> {
        let events = self.decide::<decided::GiveNumbers>(decided::Give { count: count as u64, sweep }).await?;
        let mut given = Vec::new();
        for e in &events {
            if let Ok(decided::NumbersEvent::NumbersGiven { from, count, .. }) = tracker::decode(e) {
                given.extend(from..from + count);
            }
        }
        Ok(given)
    }

    /// Numbers every Decided record that has none, oldest first by when it
    /// was made (a body's, when its issue was filed): once for the records
    /// made before numbers were given, and after for any whose numbering
    /// did not finish. An open issue takes its numbers as its own event; a
    /// closed one takes none, so the sequence places them (ADR 0024).
    pub(crate) async fn number_decided(&self) -> Answer<()> {
        let swept = self.state::<decided::Numbers>(decided::numbers_id()).await?.swept;
        let mut open: Vec<_> = self.records().await?.into_iter().filter(|f| f.id.is_none()).collect();
        if open.is_empty() && swept {
            return Ok(());
        }
        open.sort_by_key(|f| f.at.unwrap_or(0));
        let ids = self.numbers(open.len(), true).await?;
        let mut placed = std::collections::BTreeMap::new();
        for (f, id) in open.into_iter().zip(ids) {
            let key = (f.checkout.clone(), f.number);
            let n = placed.entry(key).or_insert_with(|| decided::Numbering {
                checkout: f.checkout,
                number: f.number,
                body: Vec::new(),
                comments: Vec::new(),
            });
            match f.place {
                Place::Body => n.body.push(decided::Mark::of(&f.record, id)),
                Place::Comment(c) => n.comments.push((c, id)),
            }
        }
        let mut closed = Vec::new();
        for n in placed.into_values() {
            match self.submit::<NumberDecided>(n.clone()).await {
                Err(r) if r.code == "ended" => closed.push(n),
                done => done?,
            }
        }
        self.submit::<decided::PlaceNumbers>(decided::Place { placed: closed }).await
    }

    /// Every Decided record of every issue of any checkout, its numbers
    /// placed outside it among them ([`Issue::numbered`]): with when it was
    /// made (a body's, when its issue was filed; a comment's, if known).
    pub(crate) async fn records(&self) -> Answer<Vec<Found>> {
        let given = self.state::<decided::Numbers>(decided::numbers_id()).await?;
        let mut found = Vec::new();
        for r in self.rows(tracker::issues(None, true)).await? {
            let i = self.issue(&r.checkout, r.number).await?.numbered(&given);
            let records = i.records();
            let filed = match records.first() {
                Some((Place::Body, ..)) => Some(self.filed(&i).await?),
                _ => None,
            };
            for (place, id, record) in records {
                let at = match place {
                    Place::Body => filed,
                    Place::Comment(c) => i.comments[c].at,
                };
                found.push(Found { checkout: r.checkout.clone(), number: r.number, at, place, id, record });
            }
        }
        Ok(found)
    }

    /// When (ms) `issue` was filed: its first event's time.
    pub(crate) async fn filed(&self, issue: &Issue) -> Answer<i64> {
        let stream = factum::StreamId::new(Issues::NAME, issue_id(&issue.checkout, issue.number));
        Ok(self.engine.history(&stream).await?.first().map_or(0, |e| e.meta.now.0))
    }

    /// Makes issue `number` wait for `by`, an issue of its checkout or of
    /// another, for `why` (refused without one), or a time (which replaces
    /// the one it waited for), or, with `undo`, stop waiting for it.
    pub async fn issue_block(
        &self,
        checkout: &str,
        number: u64,
        by: impl Into<Blocker>,
        why: Option<&str>,
        undo: bool,
    ) -> Answer {
        let by = by.into();
        if !undo {
            self.blocker(checkout, by.clone()).await?;
        }
        let why = why.map(String::from);
        let block = Block { checkout: checkout.into(), number, by: by.clone(), why: why.clone(), undo };
        self.submit::<BlockIssue>(block).await?;
        // Its worker is parked behind it (ADR 0020): back to work, once idle, as soon as all it waits for is met.
        if let (false, Some(worker)) = (undo, self.issue(checkout, number).await?.worker) {
            let on = match by.of(checkout) {
                Blocker::Here(n) => format!("#{n}"),
                Blocker::Across(a) => a.to_string(),
                Blocker::NotBefore(at) => format!("not before {}", when::utc(at)),
            };
            let why = format!("waits for {on}: {}", why.as_deref().unwrap_or("(no reason given)"));
            self.submit::<factorium_domain::worker::Park>(factorium_domain::worker::Because { worker, why }).await?;
        }
        self.issue_show(checkout, number).await
    }

    /// `by` as an issue of `checkout` waits for it, refused unless that
    /// issue exists and, for its cut, its repo declares one.
    async fn blocker(&self, checkout: &str, by: Blocker) -> Answer<Blocker> {
        let by = by.of(checkout);
        match &by {
            Blocker::Here(n) => drop(self.issue(checkout, *n).await?),
            Blocker::NotBefore(_) => {}
            Blocker::Across(a) => {
                let c = self.checkout(&a.checkout).await?;
                self.issue(&a.checkout, a.number).await?;
                if a.cut && crate::declared_at(&self.host.git(&c.path), &c.base)?.cut.is_none() {
                    let why =
                        format!("{} declares no cut for {a} to wait for: name {}#{}", a.checkout, a.checkout, a.number);
                    return Err(Refusal::new("no_cut", why));
                }
            }
        }
        Ok(by)
    }

    /// What `issue` waits for, each named, and how it was met (its issue's
    /// close, such as the landing), or `None` while it is not: met once its
    /// issue is closed (or gone), and, for its cut, its landing is in a cut.
    /// Its landing is recorded before it closes, so a closed issue the line
    /// does not hold either landed in a cut or never landed. Its time, last,
    /// is met once the clock reaches it. Each says why it is waited for: its
    /// time, nothing.
    pub(crate) async fn blockers(&self, issue: &Issue) -> Answer<Vec<Waited>> {
        let mut all = Vec::new();
        for (on, a) in issue.waits_for() {
            let met = match self.issue(&a.checkout, a.number).await {
                Ok(i) if i.status != Status::Closed => None,
                _ if a.cut && self.state::<Lines>(line_id(&a.checkout)).await?.awaits_cut(a.number) => None,
                Ok(i) => Some(i.reason.unwrap_or_else(|| "closed".into()) + if a.cut { ", in a cut" } else { "" }),
                Err(_) => Some("gone".into()),
            };
            all.push(Waited { on, why: Some(a.why().into()), met });
        }
        if let Some(at) = issue.not_before {
            let met = (self.now() >= at).then(|| "its time came".to_string());
            all.push(Waited { on: format!("not before {}", when::utc(at)), why: None, met });
        }
        Ok(all)
    }
}

impl App {
    /// Refuses `role` unless it is a directory named by its absolute path.
    pub(crate) fn role_here(&self, role: Option<&str>) -> Answer<()> {
        if let Some(role) = role {
            let path = std::path::Path::new(role);
            if !path.is_absolute() || !path.is_dir() {
                let why = format!("the role `{role}` is not a directory named by its absolute path");
                return Err(Refusal::new("no_role", why));
            }
        }
        Ok(())
    }

    /// Refuses `on` unless its role is a directory named by its absolute
    /// path and its account one stablehand keeps that a session may start
    /// on here (`stablehand account show`).
    fn on_here(&self, on: &On) -> Answer<()> {
        self.role_here(on.role.as_deref())?;
        if let Some(account) = &on.account {
            let refused =
                |why: String| Refusal::new("no_account", format!("account {account} cannot be used here: {why}"));
            let kept = self.kept_account(account).map_err(|r| refused(r.message))?;
            if let Some(why) = kept.unusable {
                return Err(refused(why));
            }
        }
        Ok(())
    }
}
