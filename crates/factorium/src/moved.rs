//! `issue move | take | moved`: one issue handed to another host's
//! factorium over a pipe the owner chooses (`issue move --help`). factorium
//! carries no transport (docs/adr/0048-factorium-carries-no-transport.md):
//! `move` prints the issue as one JSON object, `take` files it on the host
//! that reads it, and `moved` closes it here on take's answer. Nothing is
//! shared between the hosts and nothing is read from the other afterwards.

use factorium_domain::checkout::Checkout;
use factorium_domain::issue::{Author, Issue, Open, Status};
use factorium_domain::{issue, tracker, when};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Answer, App, Refusal, fail};

/// Why `issue move` leaves the issue to a person here: no person asked it,
/// so a move tried again does not carry it there as a wait of a person's.
const MOVING: &str = "it is being moved to another host (`issue move`); `issue ready` takes it back up here";

/// The work an issue carried: its branch on origin and that branch's tip.
#[derive(Serialize, Deserialize)]
struct Carried {
    branch: String,
    commit: String,
}

/// What `issue move` prints and `issue take` reads: the issue as it
/// travels, all the receiving side needs to file it.
#[derive(Serialize, Deserialize)]
struct Moving {
    /// Where it came from, `<host> <checkout>#<n>`.
    from: String,
    checkout: String,
    origin: String,
    title: String,
    /// Its body there, as [`moved_body`] builds it, its comments quoted in it.
    body: String,
    comments: Vec<Value>,
    /// Why it waited for a person here (empty: none given), if it did.
    waited: Option<String>,
    branch: Option<String>,
    commit: Option<String>,
}

impl App {
    /// `issue move`: stops issue `number` of `checkout` here as `issue
    /// wait-for-human` does, its worktree kept; pushes what its worktree
    /// holds that origin does not to a branch of its own; and answers the
    /// issue as it travels, for `issue take` there. Changes nothing else
    /// here. A step that fails answers what was done before it.
    pub async fn issue_move(&self, checkout: &str, number: u64) -> Answer {
        let (c, issue) = (self.checkout(checkout).await?, self.issue(checkout, number).await?);
        if issue.status == Status::Closed {
            return Err(Refusal::new("closed", format!("{checkout}#{number} is closed: there is nothing to move")));
        }
        let origin = self.host.git(&c.path).origin().map_err(fail("git"))?;
        let from = format!("{} {checkout}#{number}", this_host());
        let mut done = Vec::new();
        let ours = format!("{checkout}#{number}");
        let partly = |done: &[String], r: Refusal| Refusal::new(&r.code, issue::move_stopped(&r.message, &ours, done));

        // It waits for a person there as it did here: no worker there takes
        // it before one decides (factorium#276). A move tried again finds it
        // waiting for the move, not for a person.
        let waited = match (issue.status, issue.reason.as_deref()) {
            (Status::WaitingForHuman, Some(MOVING)) => None,
            (Status::WaitingForHuman, r) => Some(r.unwrap_or_default().to_string()),
            _ => None,
        };
        if issue.status != Status::WaitingForHuman {
            self.issue_wait_for_human(checkout, number, MOVING).await.map_err(|r| partly(&done, r))?;
            done.push("its worker ended, its worktree kept, and it waits for a person here".to_string());
        }
        let carried = self.carry_work(&c, &issue).await.map_err(|r| partly(&done, r))?;
        let comments = issue.comments.iter().map(|c| json!({ "text": c.text, "by": c.by.to_string(), "at": c.at }));
        let moving = Moving {
            body: moved_body(&issue, &from, carried.as_ref(), self.now()),
            from,
            checkout: checkout.into(),
            origin,
            title: issue.title.clone(),
            comments: comments.collect(),
            waited,
            branch: carried.as_ref().map(|k| k.branch.clone()),
            commit: carried.map(|k| k.commit),
        };
        Ok(json!(moving))
    }

    /// `issue take`: files the issue `input` holds (what `issue move`
    /// printed) as this host's, of its checkout of the same name and origin,
    /// waiting for a person if it waited there; a second take of the same
    /// issue answers the one filed and files none.
    pub async fn issue_take(&self, input: &str) -> Answer {
        let m = moving(input)?;
        let Ok(c) = self.checkout(&m.checkout).await else {
            let names: Vec<String> = self.rows(tracker::listed()).await?.into_iter().map(|c| c.name).collect();
            let names = if names.is_empty() { "none".to_string() } else { names.join(", ") };
            let why = format!("this host's factorium has no checkout {} (it lists: {names})", m.checkout);
            return Err(Refusal::new("no_checkout", why));
        };
        let ours = self.host.git(&c.path).origin().map_err(fail("git"))?;
        if !same_origin(&ours, &m.origin) {
            let (name, path) = (&m.checkout, &c.path);
            let why = format!("this host's {name} ({path}) has origin {ours}, the moved one's is {}", m.origin);
            return Err(Refusal::new("other_origin", why));
        }
        let number = match self.moved_here(&m.checkout, &m.from).await? {
            Some(n) => n,
            None => {
                let open = Open {
                    checkout: m.checkout.clone(),
                    title: m.title.clone(),
                    body: m.body.clone(),
                    waiting_for_human: m.waited.is_some(),
                    why: m.waited.as_deref().map(|r| waited_at(&m.from, r)),
                    moved_from: Some(m.from.clone()),
                    ..Open::default()
                };
                self.open_issue(open).await?
            }
        };
        Ok(json!({
            "moved_to": format!("{} {}#{number}", this_host(), m.checkout),
            "number": number,
            "from": m.from,
            "branch": m.branch,
            "commit": m.commit,
            "issue": self.issue_show(&m.checkout, number).await?,
        }))
    }

    /// `issue moved`: closes issue `number` of `checkout` here on `answer`
    /// (what `issue take` printed there), with a comment naming the issue
    /// there. Refused, changing nothing, unless `answer` is take's answer
    /// for this issue.
    pub async fn issue_moved(&self, checkout: &str, number: u64, answer: &str) -> Answer {
        let issue = self.issue(checkout, number).await?;
        let taken = taken(answer)?;
        let from = format!("{} {checkout}#{number}", this_host());
        if taken["from"] != json!(from) {
            let why = format!("take's answer is for {}, not `{from}`", taken["from"]);
            return Err(Refusal::new("other_issue", why));
        }
        if issue.status == Status::Closed {
            return Err(Refusal::new("closed", format!("{checkout}#{number} is closed already")));
        }
        let named = taken["moved_to"].as_str().unwrap_or_default();
        let work = match (taken["branch"].as_str(), taken["commit"].as_str()) {
            (Some(b), Some(c)) => format!(", its work on origin's `{b}` at {c}"),
            _ => String::new(),
        };
        self.note(checkout, number, Author::Factorium, &format!("Moved to `{named}`{work}: it goes on there.")).await?;
        let shown = self.close(checkout, number, &format!("moved to {named}"), true).await?;
        Ok(json!({ "moved_to": named, "number": taken["number"], "issue": shown }))
    }

    /// The number of the issue of `checkout` here, open or closed, moved
    /// from `from`, if one was.
    async fn moved_here(&self, checkout: &str, from: &str) -> Answer<Option<u64>> {
        for r in self.rows(tracker::issues(Some(checkout), true)).await? {
            if self.issue(checkout, r.number).await?.moved_from.as_deref() == Some(from) {
                return Ok(Some(r.number));
            }
        }
        Ok(None)
    }

    /// Pushes what `issue`'s worktree holds that origin does not, its
    /// changes not committed as one commit on top, to its branch of its
    /// own on origin; `None`: no worktree holds any.
    async fn carry_work(&self, c: &Checkout, issue: &Issue) -> Answer<Option<Carried>> {
        let Some(st) = self.kept_now(c, issue).await? else { return Ok(None) };
        let tree = self.host.git(&st.worktree);
        let (checkout, number) = (&issue.checkout, issue.number);
        let message = format!("Work in progress of {checkout}#{number}, not gated: moved to another host");
        let commit = tree.snapshot(&message).map_err(fail("git"))?;
        let branch = format!("factorium/move/{checkout}-{number}");
        let was = tree.origin_tip(&branch).map_err(fail("git"))?;
        tree.push_requiring(&commit, &branch, was.as_deref()).map_err(fail("git"))?;
        Ok(Some(Carried { branch, commit }))
    }
}

/// This host, as an issue moved from or to it is named.
fn this_host() -> String {
    factorium_harness::account::this_machine().unwrap_or_else(|_| "this host".into())
}

/// Why an issue that waited for a person at `from`, for `reason` (empty:
/// none given), waits for one here.
fn waited_at(from: &str, reason: &str) -> String {
    match reason {
        "" => format!("it waited for a person at `{from}`"),
        r => format!("it waited for a person at `{from}`: {r}"),
    }
}

/// The issue `input` holds, as `issue move` printed it; refused `bad_move`
/// for anything else, a refusal of the move's among it.
fn moving(input: &str) -> Answer<Moving> {
    let bad = |why: String| Refusal::new("bad_move", why);
    let v: Value = serde_json::from_str(input).map_err(|e| bad(format!("stdin holds no JSON ({e}): {input:?}")))?;
    if let Some(e) = v.get("error") {
        return Err(bad(format!("the move was refused: {e}")));
    }
    serde_json::from_value(v).map_err(|e| bad(format!("stdin is not what `issue move` prints ({e})")))
}

/// Take's answer in `answer`; refused `not_taken` for none, a refusal, or
/// an answer that names no issue there.
fn taken(answer: &str) -> Answer<Value> {
    let no = |why: String| Refusal::new("not_taken", format!("{why}; it waits for a person here"));
    if answer.trim().is_empty() {
        return Err(no("stdin is empty: no answer of `issue take` reached it".into()));
    }
    let v: Value = serde_json::from_str(answer).map_err(|e| no(format!("stdin holds no JSON ({e}): {answer:?}")))?;
    if let Some(e) = v.get("error") {
        return Err(no(format!("`issue take` refused it: {e}")));
    }
    if v["moved_to"].as_str().is_none() || v["number"].as_u64().is_none() {
        return Err(no(format!("`issue take` answered no issue: {v}")));
    }
    Ok(v)
}

/// Whether two origin URLs name one repo: the same host and path, whatever
/// the scheme and user (`https://`, `ssh://git@`, scp-like `git@host:path`,
/// as a host's `insteadOf` may rewrite one into another), and with or
/// without a trailing `/` or `.git`.
fn same_origin(a: &str, b: &str) -> bool {
    repo_of(a) == repo_of(b)
}

/// The host (lowercased, its user and port taken off) and path an origin
/// URL names; a local path's host is empty.
fn repo_of(url: &str) -> (String, String) {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p)),
        // scp-like `[user@]host:path`: a colon before any slash.
        None => match url.split_once(':') {
            Some((h, p)) if !h.contains('/') => (h, p),
            _ => ("", url),
        },
    };
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().to_lowercase();
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path).trim_start_matches('/');
    (host, path.to_string())
}

/// The body the issue is filed with there: its body here, then where it
/// came from and the work to continue from, then what of it did not travel
/// (its role, account and blockers are this host's), then its comments,
/// each with who and when, quoted so that a Decided record among them is
/// not one there.
fn moved_body(issue: &Issue, from: &str, carried: Option<&Carried>, now: i64) -> String {
    let mut b = format!(
        "{}\n\n---\n\nMoved here from `{from}` by `factorium issue move`, {}.\n",
        issue.body.trim_end(),
        when::utc(now)
    );
    match carried {
        Some(k) => {
            b += &format!(
                "\nIts work so far is on origin's branch `{}`, at {}: merge it into your branch first; its last commit is work in progress, not gated.\n",
                k.branch, k.commit
            )
        }
        None => b += "\nIt carried no work: no worktree there held any that origin lacks.\n",
    }
    let mut stayed = Vec::new();
    if let Some(role) = &issue.on.role {
        stayed.push(format!("role `{role}`"));
    }
    if let Some(account) = &issue.on.account {
        stayed.push(format!("account `{account}`"));
    }
    let waits: Vec<String> = issue.waits_for().into_iter().map(|(name, _)| name).collect();
    if !waits.is_empty() {
        stayed.push(format!("blocked by {}", waits.join(", ")));
    }
    if let Some(at) = issue.not_before {
        stayed.push(format!("not before {}", when::utc(at)));
    }
    if !stayed.is_empty() {
        b += &format!(
            "\nThere it named, none of which travelled (its paths and numbers are that host's): {}.\n",
            stayed.join("; ")
        );
    }
    if !issue.comments.is_empty() {
        b += "\n## Its comments there\n";
        for c in &issue.comments {
            let at = c.at.map_or("at a time not kept".to_string(), when::utc);
            let text: Vec<String> = c.text.lines().map(|l| format!("> {l}").trim_end().to_string()).collect();
            b += &format!("\n{}, {at}:\n\n{}\n", c.by, text.join("\n"));
        }
    }
    b
}
