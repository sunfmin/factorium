//! A worker's own commands: `factorium worker gate|done|escalate|comment|waiting|file|exclusive`.
//! The worker is named by `FACTORIUM_WORKER`, which its session was
//! started with.

use std::path::Path;

use factorium_domain::declared::Gating;
use factorium_domain::issue::{Author, Blocker, FILED_BY, IssueRef, Wait};
use factorium_domain::outbox::{Message, Outcome};
use factorium_domain::worker::{self as w, Started, Status, Workers};
use factorium_harness::Turn;
use factum::{Command, Uuid};
use serde_json::json;

use crate::apart::Apart;
use crate::duplicates::Distinct;
use crate::gate::At;
use crate::goals::Share;
use crate::heavy::Exclusive;
use crate::session::Session;
use crate::{Answer, App, Refusal, fail};
use factorium_domain::heavy::Asker;

/// What `worker escalate`'s refusal says before the comments it quotes.
const UNREAD_COMMENTS: &str = "your issue has comments delivered to you in this turn that you may not have read: \
    nothing was escalated. Read each below; escalate again only if they do not settle your question";

/// Which live workers [`App::live`] accepts: never one not started
/// (`no_worker`) or ended (`ended`); `Working`, not one waiting (`waiting`).
pub(crate) enum Want {
    Working,
    Any,
}

/// A live worker as one read saw it.
pub(crate) struct Live {
    pub(crate) started: Started,
    pub(crate) session: Session,
    pub(crate) waiting: bool,
    /// The last limit its engine was seen at, and whether it waits on it.
    pub(crate) limit: Option<w::Limit>,
    pub(crate) on_limit: bool,
    /// When its status last changed, ms.
    pub(crate) since: i64,
}

impl Live {
    /// Whether a comment on its issue goes to its watch episode, not its
    /// session: it waits for the watch, not on its engine's limit (which
    /// holds the comment in its outbox). Sent back, it is typed what it heard.
    pub(crate) fn hears_through_watch(&self) -> bool {
        self.waiting && !self.on_limit
    }
}

impl App {
    /// Worker `worker`, live as `want` accepts it, with its session: one read.
    pub(crate) async fn live(&self, worker: Uuid, want: Want) -> Answer<Live> {
        let wk = self.state::<Workers>(worker).await?;
        let on_limit = wk.waits_on_limit().is_some();
        let started = wk.started.ok_or_else(|| Refusal::new("no_worker", format!("no worker {worker}")))?;
        let waiting = wk.status == Status::Waiting;
        match want {
            _ if wk.status == Status::Ended => Err(Refusal::new("ended", "this worker has ended")),
            Want::Working if waiting => Err(Refusal::new("waiting", "this worker waits for the watch")),
            _ => Ok(Live {
                session: self.worker_session(worker, &started)?,
                started,
                waiting,
                on_limit,
                since: wk.since,
                limit: wk.limit,
            }),
        }
    }

    /// [`App::live`], `None` for a worker not live or of an unknown harness.
    pub(crate) async fn live_or_none(&self, worker: Uuid, want: Want) -> Answer<Option<Live>> {
        match self.live(worker, want).await {
            Err(r) if ["no_worker", "ended", "waiting", "no_harness"].contains(&r.code.as_str()) => Ok(None),
            live => live.map(Some),
        }
    }

    /// Runs the fast gate on the worktree as it stands. A clean worktree's
    /// green is recorded against its tree, so landing does not run it again
    /// on that tree.
    pub async fn worker_gate(&self, worker: Uuid) -> Answer {
        let st = self.live(worker, Want::Any).await?.started;
        let at = At::Worktree { worker, number: st.number };
        let g = self.gate(&st.checkout, &self.host.git(&st.worktree), at, Gating::Fast).await?.waited();
        let Some(ran) = g.ran else {
            return Ok(json!({ "green": g.green, "tree": g.tree, "recorded": g.recorded, "ran": false }));
        };
        Ok(
            json!({ "green": ran.ok, "tree": g.tree, "recorded": g.recorded, "took_ms": ran.took_ms, "tail": ran.tail, "timed_out": ran.timed_out, "load": g.load }),
        )
    }

    /// Asks to land: the worktree must be committed, with commits of its own.
    /// With `no_landing`, the evidence of an issue whose work changes no code,
    /// asks to finish without a landing instead, refused when it has commits:
    /// the daemon closes the issue with that evidence, running no gate.
    /// Either is refused while it has a comment unseen ([`App::hand_in`]).
    pub async fn worker_done(&self, worker: Uuid, no_landing: Option<&str>) -> Answer {
        let live = self.live(worker, Want::Any).await?;
        // Waiting, it is refused, and the watch hears of it at its next look.
        if live.waiting {
            self.submit::<w::NoteDoneRefused>(w::Of { worker }).await?;
            return Err(Refusal::new("waiting", w::DONE_WHILE_WAITING));
        }
        let (st, session) = (live.started, live.session);
        let git = self.host.git(&st.worktree);
        if git.dirty().map_err(fail("git"))? {
            return Err(Refusal::new("dirty", "commit or remove your changes first: landing takes only commits"));
        }
        let ahead = git.ahead(&st.base, "HEAD").map_err(fail("git"))?;
        if let Some(evidence) = no_landing {
            if ahead > 0 {
                let why = "your branch has commits of its own: they land with `factorium worker done`, never dropped";
                return Err(Refusal::new("has_commits", why));
            }
            let ask = w::Because { worker, why: evidence.into() };
            self.hand_in::<w::AskFinish>(worker, &session, ask).await?;
            let said = "Finishing is queued: your issue closes with your evidence, and your session ends. Stop here.";
            return Ok(json!({ "finishing": true, "evidence": evidence, "said": said }));
        }
        if ahead == 0 {
            let why = "your branch has no commits to land. If your issue's work changes no code (a publish, an \
                       upload, a measurement), finish it without a landing: `factorium worker done --no-landing \
                       \"<what you did and how you verified it>\"`";
            return Err(Refusal::new("nothing", why));
        }
        if git.branch().as_deref() != Some(st.branch.as_str()) {
            let why = format!("check out your branch {} again: landing takes it", st.branch);
            return Err(Refusal::new("off_branch", why));
        }
        self.hand_in::<w::AskLanding>(worker, &session, w::Of { worker }).await?;
        let said = "Landing is queued. Stop here: if it is red you will be told why in this terminal; if it is green your session ends.";
        Ok(json!({ "landing": true, "said": said }))
    }

    /// Submits `C`, by which the worker hands in: refused while a comment
    /// for it is one it has not seen, the refusal showing each.
    async fn hand_in<C: Command>(&self, worker: Uuid, session: &Session, ask: C::Params) -> Answer<()> {
        self.see_read(worker, session).await?;
        match self.submit::<C>(ask).await {
            Err(r) if r.code == "unseen_comments" => {
                let texts = self.show_owed(worker, session).await?;
                let why = format!(
                    "{}. Act on each, then run done again; one may still be typed in this terminal, do not act on it \
                     twice:\n\n{}",
                    r.message,
                    texts.join("\n\n")
                );
                Err(Refusal::new(&r.code, why))
            }
            asked => asked,
        }
    }

    /// Owes `worker` a comment that says `text`, before its issue records
    /// it; with `unless_landing`, refused (`landing`) once it handed in.
    /// Answers its id; `None`: the worker ended, and the next one's brief
    /// carries it.
    pub(crate) async fn owe(&self, worker: Uuid, text: &str, unless_landing: bool) -> Answer<Option<Uuid>> {
        let id = Uuid::now_v7();
        match self.submit::<w::OweComment>(w::Owe { worker, id, text: text.into(), unless_landing }).await {
            Err(r) if r.code == "ended" => {
                // Landed, its issue is about to close.
                if unless_landing && self.state::<Workers>(worker).await?.landed.is_some() {
                    return Err(Refusal::new("landing", w::LANDING));
                }
                Ok(None)
            }
            owed => owed.map(|()| Some(id)),
        }
    }

    /// Hands the worker to the watch: refused (`unread_comments`) while a
    /// comment delivered in its turn may be one it has not read, the
    /// refusal quoting each, which counts as read from then.
    pub async fn worker_escalate(&self, worker: Uuid, why: &str) -> Answer {
        if why.trim().is_empty() {
            return Err(Refusal::new("no_reason", "say what you need"));
        }
        let live = self.live(worker, Want::Any).await?;
        let late = self.show_since(worker, &live.session, self.turn_began(worker, &live).await?).await?;
        if !late.is_empty() {
            let why = format!("{UNREAD_COMMENTS}\n\n{}", late.join("\n\n"));
            return Err(Refusal::new("unread_comments", why));
        }
        let st = live.started;
        self.submit::<w::Wait>(w::Because { worker, why: format!("escalated: {why}") }).await?;
        // Kept on its issue; typed back at no one.
        self.note(&st.checkout, st.number, Author::Worker(worker), why).await?;
        Ok(json!({ "escalated": true, "said": "The watch will answer in this terminal. Stop until it does." }))
    }

    /// When the worker's turn began, ms: a second past the start its session
    /// records of its open turn, so the comment that opened it is not of it;
    /// not knowing it, the last of its word on its issue, the message typed
    /// that started a turn, and its start.
    async fn turn_began(&self, worker: Uuid, live: &Live) -> Answer<i64> {
        if let Some(Turn::Open { since }) = self.turn(&live.session) {
            return Ok((since as i64 + 1) * 1000);
        }
        let issue = self.issue(&live.started.checkout, live.started.number).await?;
        let own = issue.comments.iter().filter(|n| n.by == Author::Worker(worker)).filter_map(|n| n.at).max();
        let started_turn = |m: &&Message| matches!(m.outcome, Some(Outcome::Submitted | Outcome::Typed));
        let messages = self.outbox(&live.session).await?.messages;
        let opened = messages.iter().filter(started_turn).map(|m| m.at).max();
        Ok([own, opened].into_iter().flatten().fold(live.started.at, i64::max))
    }

    /// Keeps a record on the worker's issue, as the worker's comment. It
    /// leaves the worker as it is and calls no one: the watch is for
    /// decisions ([`App::worker_escalate`]).
    pub async fn worker_comment(&self, worker: Uuid, text: &str) -> Answer {
        if text.trim().is_empty() {
            return Err(Refusal::new("no_text", "say what to keep"));
        }
        let st = self.live(worker, Want::Any).await?.started;
        self.note(&st.checkout, st.number, Author::Worker(worker), text).await?;
        Ok(json!({ "commented": true, "checkout": st.checkout, "number": st.number }))
    }

    /// Declares a wait on a long command of the worker's own (a download it
    /// runs in the background): no silence is found in it until `for_ms`
    /// from now, held to two hours. Kept on its issue, as its comment.
    pub async fn worker_waiting(&self, worker: Uuid, why: &str, for_ms: i64) -> Answer {
        let st = self.live(worker, Want::Working).await?.started;
        self.submit::<w::DeclareWait>(w::Declare { worker, why: why.into(), for_ms }).await?;
        let d = self.state::<Workers>(worker).await?.declared.expect("a wait just declared");
        let mins = (d.until - d.at) / 60_000;
        let text = format!("waits {mins} min for: {why}");
        self.note(&st.checkout, st.number, Author::Worker(worker), &text).await?;
        let said = "Not found silent before then. Past it, the watch is told what you said.";
        Ok(json!({ "waiting": d.why, "until": d.until, "minutes": mins, "said": said }))
    }
}

/// Why `worker file` files nothing on `checkout`, not on this host's list,
/// and what the worker does instead: factorium carries no issue to another
/// host (docs/adr/0048-factorium-carries-no-transport.md), so a gap in the
/// help of a tool that is no checkout here goes to the watch, which carries
/// it on (a worker on MBP14 met this for slimfit, a checkout of mac-studio,
/// 2026-12-05).
fn not_here(checkout: &str) -> Refusal {
    let why = format!(
        "{checkout} is not a checkout on this host, so nothing is filed: factorium carries no issue to another \
         host, and {checkout} may be another host's. Run `factorium worker escalate \"for {checkout}: <the issue's \
         title>. <what was seen and what to do>\"` instead, and the watch carries it on; for a gap in {checkout}'s \
         help, say what you needed, the help you read (`{checkout} --help`, `{checkout} help <topic>`) and where in \
         its source you found it. Then go on once the watch answers"
    );
    Refusal::new("no_checkout", why)
}

/// How `worker file` files, beside what: what it waits for from the start,
/// whether it is independent of the worker's issue, each listed issue it
/// is named distinct from, why it is apart from those it waits for, and
/// what it is to the goal the worker's issue is of.
#[derive(Default)]
pub struct Filing<'a> {
    pub blocked_by: &'a [Wait],
    pub independent: bool,
    pub distinct: &'a [Distinct],
    pub apart: Option<&'a Apart>,
    pub goal: Option<&'a Share>,
}

impl App {
    /// Files an issue the worker's issue asks for, as `issue add` does (on
    /// any checkout on the list, waiting from the start for `blocked_by`),
    /// never waiting for a person: a decision only the owner makes is
    /// escalated. Each side keeps the record, as the worker's comment: the
    /// filed issue names the issue and worker that filed it, the worker's
    /// issue the issue it filed. Filed on the worker's own checkout, it also
    /// waits for the worker's issue, whose unlanded change a follow-up
    /// usually builds on (factorium#184), unless `independent` or `blocked_by`
    /// already names the worker's issue (its cut, say), for that
    /// why. Refused `maybe_duplicate` while the checkout holds open issues
    /// other workers filed lately that `distinct` does not name
    /// ([`App::not_duplicate`]), and `not_apart` as [`App::one_change`]
    /// says, and `part_unsaid` as [`App::shared`] says; the whys given are kept on the filed issue. Answers the filed issue, its blocks among it.
    pub async fn worker_file(&self, worker: Uuid, checkout: &str, title: &str, body: &str, how: Filing<'_>) -> Answer {
        let st = self.live(worker, Want::Any).await?.started;
        self.checkout(checkout).await.map_err(|r| if r.code == "no_checkout" { not_here(checkout) } else { r })?;
        let from = IssueRef::new(&st.checkout, st.number);
        let goal = self.shared(&from, how.goal).await?;
        self.not_duplicate(checkout, Some(&from), how.distinct).await?;
        let put = |n| format!("run the same command with `--into {n}`, in place of its waits");
        self.one_change(checkout, how.blocked_by, how.apart, put).await?;
        let mut blocked_by = how.blocked_by.to_vec();
        // A wait on the worker's issue it was given (its cut, say) is kept:
        // the one put after it would replace it.
        let names_own = |b: &Wait| match b.by.clone().of(checkout) {
            Blocker::Here(n) => n == st.number,
            Blocker::Across(a) => (a.checkout.as_str(), a.number) == (st.checkout.as_str(), st.number),
            Blocker::NotBefore(_) => false,
        };
        if checkout == st.checkout && !how.independent && !how.blocked_by.iter().any(names_own) {
            let why = format!("a follow-up its worker filed: it builds on #{}'s change", st.number);
            blocked_by.push(Wait::new(st.number, &why));
        }
        let body = self.based(checkout, body).await?;
        let filed = self.issue_add(checkout, title, &body, false, &blocked_by).await?;
        let number = filed["number"].as_u64().expect("an issue shown has its number");
        self.put_filed(IssueRef::new(checkout, number), goal).await?;
        let by = Author::Worker(worker);
        let from = format!("{FILED_BY}{worker}, working {}#{}", st.checkout, st.number);
        self.note(checkout, number, by.clone(), &from).await?;
        self.note_distinct(checkout, number, by.clone(), how.distinct).await?;
        self.note_apart(checkout, number, by.clone(), how.apart).await?;
        self.note(&st.checkout, st.number, by, &format!("filed {checkout}#{number}")).await?;
        self.issue_show(checkout, number).await
    }

    /// Runs a command through the heavy-command queue at a gate's
    /// priority, so a time it measures (a test run, `slimfit check` or
    /// `ratchet`) is one a gate's run of the same tree agrees with.
    pub async fn worker_exclusive(&self, worker: Option<Uuid>, dir: &Path, cmd: &str) -> Answer {
        self.worker_exclusive_as(worker, dir, cmd, Exclusive::default()).await
    }

    /// [`App::worker_exclusive`] as `how` says: at background priority, or
    /// holding a resource the repo declares, for as long as it declares. A
    /// `brew upgrade` with nothing to upgrade, asking for no resource, is
    /// answered without running it, so it never waits in the queue.
    pub async fn worker_exclusive_as(&self, worker: Option<Uuid>, dir: &Path, cmd: &str, how: Exclusive) -> Answer {
        if let Some(formulae) = upgraded(cmd).filter(|_| how.resources.is_empty()) {
            let (host, named) = (self.host.clone(), formulae.join(" "));
            let newest = tokio::task::spawn_blocking(move || {
                host.brew().newest(&formulae.iter().map(String::as_str).collect::<Vec<_>>())
            });
            if newest.await.unwrap_or(false) {
                let tail = format!("nothing to upgrade, so not run: Homebrew has the newest of {named}");
                return Ok(json!({ "ok": true, "code": 0, "took_ms": 0, "tail": tail, "load": {} }));
            }
        }
        self.exclusive(Asker::Worker { worker, gate: false }, dir, cmd, how).await
    }

    /// [`App::worker_exclusive`] at background priority: for work whose
    /// time no gate compares (a mutation run), so a gate beside it gets the
    /// CPU first.
    pub async fn worker_exclusive_background(&self, worker: Option<Uuid>, dir: &Path, cmd: &str) -> Answer {
        self.worker_exclusive_as(worker, dir, cmd, Exclusive { background: true, ..Exclusive::default() }).await
    }
}

/// The formulae the line `cmd` upgrades, where it is `brew upgrade <formula>…` and no more: an
/// option, or anything a shell reads as other than a plain word, may make it do something else.
fn upgraded(cmd: &str) -> Option<Vec<String>> {
    let named = cmd.strip_prefix("brew upgrade ")?;
    let plain = |f: &str| !f.starts_with('-') && f.chars().all(|c| c.is_ascii_alphanumeric() || "/._-@+".contains(c));
    let formulae: Vec<_> = named.split_whitespace().map(str::to_string).collect();
    (!formulae.is_empty() && formulae.iter().all(|f| plain(f))).then_some(formulae)
}
