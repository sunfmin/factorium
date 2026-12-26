//! Kept worktrees (ADR 0021): for an issue, the worktree its next start
//! uses (the one its last attempt kept, or a fresh one) and what it holds;
//! whether a worker's worktree stays when the worker ends; how a kept one
//! is discarded on purpose, or once its issue closes; and the worktrees no
//! open issue owns, which doctor finds. One test decides all three ([`holds_own`]),
//! and one policy says what an unreadable proving tip means ([`tip`]). A
//! worker's branch is named one way ([`WorkerBranch`]), and an attempt is
//! abandoned one way ([`App::abandon`]).

use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::issue::{Author, Claimant, Issue, Issues, Status};
use factorium_domain::tracker;
use factorium_domain::watch::{Found, Watch};
use factorium_domain::worker::{Started, Workers};
use factorium_domain::{issue_id, worker_id};
use factorium_host::{Changes, Git};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::{Answer, App, Refusal, fail};

/// A worker's worktree that no open issue's attempt owns, and why.
struct Orphaned {
    checkout: String,
    /// Its issue's number and its attempt, as its branch names them.
    number: u64,
    attempt: u32,
    path: String,
    branch: String,
    /// The branch removing it keeps what it holds on.
    kept: String,
    why: String,
    /// The git worktrees nested in it that discard cannot remove, each as
    /// `<path>: <why>`: they hold work, which is kept where it is.
    nested: Vec<String>,
}

/// One pass at a time. Only its second part, the discard, can hold a claim.
pub(crate) struct Discarding {
    pub run: Task<Answer<Pass>>,
    pub writing: bool,
}

enum Search {
    Doctor,
    Empty,
    At(PathBuf),
}

#[derive(Default)]
pub(crate) struct Pass {
    candidates: Vec<Orphaned>,
    findings: Vec<Found>,
    discarded: Vec<Value>,
}

/// A worker's branch, `factorium/<checkout>-<number>-<attempt>`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WorkerBranch {
    pub checkout: String,
    pub number: u64,
    pub attempt: u32,
}

impl WorkerBranch {
    /// The worker of its attempt.
    pub fn id(&self) -> uuid::Uuid {
        worker_id(&self.checkout, self.number, self.attempt)
    }

    /// Its attempt, never recorded started, in the worktree `backend` made for it at `path`.
    pub fn unstarted(&self, path: &Path, backend: &str) -> Started {
        Started {
            checkout: self.checkout.clone(),
            number: self.number,
            attempt: self.attempt,
            worktree: path.to_string_lossy().into_owned(),
            branch: self.name(),
            backend: Some(backend.into()),
            ..Started::default()
        }
    }

    /// What its worktree and session are named: `<checkout>-<number>-<attempt>`.
    pub fn worker(&self) -> String {
        format!("{}-{}-{}", self.checkout, self.number, self.attempt)
    }

    pub fn name(&self) -> String {
        format!("factorium/{}", self.worker())
    }

    /// The attempt whose worktree and session are named `name` ([`WorkerBranch::worker`]), if one's are.
    pub fn named(name: &str) -> Option<WorkerBranch> {
        let mut parts = name.rsplitn(3, '-');
        let (attempt, number) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        Some(WorkerBranch { checkout: parts.next()?.into(), number, attempt })
    }

    /// The worker's branch of `checkout` that `branch` is, if it is one.
    pub fn parse(checkout: &str, branch: &str) -> Option<WorkerBranch> {
        WorkerBranch::named(branch.strip_prefix("factorium/")?).filter(|w| w.checkout == checkout)
    }
}

/// `path` with its links resolved, as git lists a worktree: of one gone from disk, those of what
/// is left above it.
pub(crate) fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| match (path.parent(), path.file_name()) {
        (Some(above), Some(name)) => real(above).join(name),
        _ => path.to_path_buf(),
    })
}

/// The branch an abandoned attempt on `branch` is kept as.
fn abandoned(branch: &str) -> String {
    format!("{branch}-abandoned")
}

/// Why an attempt is abandoned ([`App::abandon`]), each with its reason:
/// its issue closes or starts over, or doctor found it orphaned.
pub(crate) enum Why<'a> {
    Close(&'a str),
    StartOver(&'a str),
    Orphaned(&'a str),
}

impl Why<'_> {
    /// What the commit of uncommitted work says it was kept at, and the
    /// comment that names `kept`, the branch attempt `n` is kept as. A
    /// start-over's prefix is how the domain knows factorium's older comments.
    fn said(&self, n: u32, kept: &str) -> (&'static str, String) {
        let (gone, kept) = (format!("attempt {n}'s worktree"), format!("its branch is kept as `{kept}`"));
        match self {
            Why::Close(_) => ("close", format!("Closed unlanded: {gone} is removed; {kept}.")),
            Why::StartOver(why) => {
                ("start-over", format!("Started over: {gone} was discarded; {kept} (not landed). Why: {why}"))
            }
            Why::Orphaned(why) => ("discard", format!("Discarded {gone} ({why}); {kept} (not landed).")),
        }
    }
}

/// How an abandoned attempt's worktree goes ([`App::abandon`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Removal {
    /// Now: the backend's refusal is the command's answer.
    Waited,
    /// Set aside now, removed beside the ticks ([`App::release_tree`]): the daemon's own close, as
    /// a delete takes as long as its files are many.
    BesideTicks,
}

/// An abandoned attempt: the worktree removed, and the branch it is kept as.
pub(crate) struct Abandoned {
    pub worktree: String,
    pub branch: String,
}

impl Abandoned {
    /// `shown`, saying it: `discarded`, the worktree; `abandoned`, the branch.
    pub fn shown(self, mut shown: serde_json::Value) -> serde_json::Value {
        (shown["discarded"], shown["abandoned"]) = (json!(self.worktree), json!(self.branch));
        shown
    }
}

/// The worktree a start uses.
pub(crate) struct Next {
    pub path: PathBuf,
    pub worktree_backend: Option<String>,
    pub branch: String,
    /// What it holds that is nowhere else, if it was kept by an earlier attempt.
    pub resumed: Option<Resumed>,
}

/// What a resumed worktree holds that is nowhere else, as it was found.
pub(crate) struct Resumed {
    /// Its branch's commits not on the proving tip, newest first.
    pub commits: Vec<String>,
    /// Its files with changes not committed.
    pub changes: Vec<String>,
}

impl App {
    /// The worktree of the last attempt at `issue` that started, if any did.
    async fn last_started(&self, issue: &Issue) -> Answer<Option<Started>> {
        for n in (1..=issue.attempts).rev() {
            if let Some(st) = self.state::<Workers>(worker_id(&issue.checkout, issue.number, n)).await?.started {
                return Ok(Some(st));
            }
        }
        Ok(None)
    }

    /// The worktree `issue`'s last attempt kept: still on disk and holding
    /// work that is nowhere else against `tip`.
    async fn kept(&self, git: &Git, issue: &Issue, tip: Option<&str>) -> Answer<Option<Started>> {
        Ok(self.left(issue).await?.filter(|st| holds_own(git, Path::new(&st.worktree), &st.branch, tip, &[])))
    }

    /// The worktree the attempt on `name` at `issue` starts in: the one its
    /// last attempt kept, with what it holds, else one the backend makes on `name`,
    /// a new branch from the proving `tip`.
    pub(crate) async fn next_worktree(
        &self,
        c: &Checkout,
        issue: &Issue,
        name: &WorkerBranch,
        tip: &str,
        backend: &str,
    ) -> Answer<Next> {
        let git = self.host.git(&c.path);
        if let Some(st) = self.kept(&git, issue, Some(tip)).await? {
            let here = git.at(&st.worktree);
            let resumed = Resumed {
                commits: here.commits(tip, &st.branch).map_err(fail("git"))?,
                changes: here.changes().map_err(fail("git"))?,
            };
            // The next session is to be its one tab, as in a new worktree:
            // what an earlier attempt left there, a tab the backend would resume
            // among it, goes first.
            self.backend_of(st.tree_backend()).clear(Path::new(&st.worktree)).map_err(fail("backend"))?;
            let opened = factorium_host::opened_on(st.tree_backend());
            let worktree_backend = (opened != backend).then(|| opened.to_string());
            return Ok(Next {
                path: PathBuf::from(st.worktree),
                worktree_backend,
                branch: st.branch,
                resumed: Some(resumed),
            });
        }
        let branch = name.name();
        let comment = format!(
            "factorium's worker on {}#{} ({}): factorium removes this worktree when the issue lands or closes.",
            c.name, name.number, issue.title
        );
        let backend = self.host.backend(backend);
        let path =
            backend.worktree(Path::new(&c.path), &name.worker(), &branch, tip, &comment).map_err(fail("backend"))?;
        Ok(Next { path, branch, worktree_backend: None, resumed: None })
    }

    /// Frees an ended worker's worktree: it goes if `remove` and it holds
    /// nothing that is nowhere else, set aside now and removed beside the
    /// ticks ([`App::tree_ending`]), its branch forgotten once it is.
    pub(crate) async fn release_worker(&self, st: &Started, remove: bool) -> Answer<()> {
        if !remove {
            return Ok(());
        }
        let c = self.checkout(&st.checkout).await?;
        let git = self.host.git(&c.path);
        let path = Path::new(&st.worktree);
        if holds_own(&git, path, &st.branch, tip(&git, &c).as_deref(), &[]) {
            return Ok(());
        }
        // A nested worktree holding work holds this one, as its own work does: doctor names it.
        let Ok(trees) = git.worktrees() else { return Ok(()) };
        let Ok(free) = nested(&git, &c, path, &trees) else { return Ok(()) };
        self.release_nested(&git, free)?;
        self.release_tree(git, st, Changes::Keep)
    }

    /// Frees the worktree made for an attempt whose session never opened, half written or whole:
    /// nobody worked in it, so it goes whatever git says it lacks, with no look at the proving tip.
    pub(crate) async fn release_unopened(&self, st: &Started) -> Answer<()> {
        let c = self.checkout(&st.checkout).await?;
        self.release_tree(self.host.git(&c.path), st, Changes::Discard)
    }

    /// The worktree `issue`'s last attempt kept, holding work that is
    /// nowhere else against `c`'s proving tip as origin has it now.
    pub(crate) async fn kept_now(&self, c: &Checkout, issue: &Issue) -> Answer<Option<Started>> {
        let git = self.host.git(&c.path);
        self.kept(&git, issue, tip(&git, c).as_deref()).await
    }

    /// The worktree `issue`'s last attempt left on disk, whatever it holds.
    pub(crate) async fn left(&self, issue: &Issue) -> Answer<Option<Started>> {
        Ok(self.last_started(issue).await?.filter(|st| Path::new(&st.worktree).exists()))
    }

    /// Whether a started worker not ended works in `worktree`: one a start
    /// just recorded on an issue a close moved meanwhile is, until the
    /// start's last look ends it. No command abandons such a
    /// worktree, and doctor names none.
    pub(crate) async fn worked_in(&self, worktree: &Path) -> Answer<bool> {
        let at = real(worktree);
        Ok(self.live_workers().await?.iter().any(|w| real(Path::new(&w.worktree)) == at))
    }

    /// Whether the attempt `of` still uses what is its session's: it has not ended, or its worktree
    /// is still there; or, not recorded started, its issue is taken by it.
    pub(crate) async fn worker_uses(&self, of: &WorkerBranch) -> Answer<bool> {
        let id = worker_id(&of.checkout, of.number, of.attempt);
        let worker = self.state::<Workers>(id).await?;
        Ok(match worker.started {
            Some(st) => worker.status != factorium_domain::worker::Status::Ended || Path::new(&st.worktree).exists(),
            None => self.state::<Issues>(issue_id(&of.checkout, of.number)).await?.worker == Some(id),
        })
    }

    /// The workers ever recorded started in `worktree`, ended or not.
    async fn started_in(&self, worktree: &Path) -> Answer<Vec<uuid::Uuid>> {
        let (at, all) = (real(worktree), self.rows(tracker::workers(None, true)).await?);
        Ok(all.into_iter().filter(|w| real(Path::new(&w.worktree)) == at).map(|w| w.worker).collect())
    }

    /// Refused while a started worker not ended works in `worktree` ([`App::worked_in`]).
    async fn unworked(&self, worktree: &Path) -> Answer<()> {
        if self.worked_in(worktree).await? {
            let why = format!("a worker not ended works in {}: it ends first", worktree.display());
            return Err(Refusal::new("worked_in", why));
        }
        Ok(())
    }

    /// The worktrees of workers that no open issue's attempt owns: on a
    /// worker's branch, `factorium/<checkout>-<n>-<attempt>`,
    /// of an issue that is closed or this database does not hold, or not its
    /// last started attempt's (which may resume an older attempt's branch);
    /// none a worker not ended works in ([`App::worked_in`]), nor one being
    /// removed ([`App::removing`]) or made ([`App::making_tree`]) beside the ticks.
    async fn orphaned(&self, checkouts: &[Checkout], search: Search) -> Answer<Pass> {
        let mut pass = Pass::default();
        for c in checkouts {
            let git = self.host.git(&c.path);
            let Ok(trees) = git.worktrees() else { continue };
            for (path, branch) in &trees {
                let Some(branch) = branch else { continue };
                let Some(w) = WorkerBranch::parse(&c.name, branch) else { continue };
                if matches!(&search, Search::At(at) if *at != real(path)) {
                    continue;
                }
                if self.removing(path) || self.making_tree(&w) || self.worked_in(path).await? {
                    continue;
                }
                let (number, attempt) = (w.number, w.attempt);
                let issue = self.state::<Issues>(issue_id(&c.name, number)).await?;
                let name = format!("{}#{number}", c.name);
                let why = if !issue.opened() {
                    format!("{name} is not an issue here")
                } else if issue.status == Status::Closed {
                    format!("{name} is closed")
                } else {
                    // Owned: the last started attempt's own worktree, whatever
                    // attempt its branch names; the attempt's whose worker
                    // holds the issue (the newest), still starting.
                    let last = self.last_started(&issue).await?;
                    if last.as_ref().is_some_and(|l| *branch == l.branch)
                        || issue.worker == Some(worker_id(&c.name, number, attempt))
                    {
                        continue;
                    }
                    let last = last.map_or("none".to_string(), |l| l.attempt.to_string());
                    format!("attempt {attempt} is neither {name}'s last started ({last}) nor starting")
                };
                let nested = nested(&git, c, path, &trees).err().unwrap_or_default();
                let kept = abandoned(branch);
                let (checkout, path, branch) = (c.name.clone(), path.display().to_string(), branch.clone());
                let o = Orphaned { checkout, number, attempt, path, branch, kept, why, nested };
                match search {
                    Search::At(_) => {
                        pass.candidates.push(o);
                        return Ok(pass);
                    }
                    Search::Empty if holds_nothing(&git, c, &o) => pass.candidates.push(o),
                    _ if !set_aside(&git, &o) => pass.findings.push(o.finding()),
                    _ => {}
                }
            }
        }
        Ok(pass)
    }

    /// Collect the last scan or discard and start at most one successor. A scan is read-only:
    /// even when it sees a worktree a start just left behind, only a later tick may discard it.
    pub(crate) async fn discard_beside(&self, checkouts: &[Checkout]) -> Answer<Vec<Value>> {
        let mut pass = Pass::default();
        if let Some(d) = self.beside_collect::<Discarding>(|_| true).pop() {
            pass = d.run.result().await.map_err(|e| Refusal::new("panicked", e.to_string()))??;
            if pass.candidates.is_empty() {
                self.memory.lock().unwrap().kept = Some(std::mem::take(&mut pass.findings));
            }
        } else if self.beside_any::<Discarding>(|_| true) {
            return Ok(Vec::new());
        }
        let writing = !pass.candidates.is_empty();
        let did = std::mem::take(&mut pass.discarded);
        if checkouts.is_empty() || self.draining() {
            return Ok(did);
        }
        // Share the daemon's removals, including any started since the scan began.
        let (app, checkouts) = (self.clone(), checkouts.to_vec());
        let run = Task::blocking(move || {
            tokio::runtime::Handle::current().block_on(async {
                if writing { app.discard_empty(pass).await } else { app.orphaned(&checkouts, Search::Empty).await }
            })
        });
        self.beside_add(Work::Discard(Discarding { run, writing }));
        Ok(did)
    }

    /// Wait for each backend answer on the discard's own thread, under the claim. A store
    /// failure fails the collecting tick. Other failures belong to just that worktree.
    async fn discard_empty(&self, mut pass: Pass) -> Answer<Pass> {
        for o in std::mem::take(&mut pass.candidates) {
            match self.discard_found(Path::new(&o.path), &o, true).await {
                Ok(done) => pass.discarded.push(done),
                Err(e) if e.of_store() => return Err(e),
                Err(e) if e.code == "not_orphaned" => continue,
                Err(e) => {
                    if e.code != "not_empty" {
                        pass.discarded.push(json!({ "discarded": o.path, "error": e.to_string() }));
                    }
                    pass.findings.push(o.finding());
                }
            }
        }
        Ok(pass)
    }

    /// The operator looks now. The watch reads the last pass, keeping its open episodes
    /// until the first pass after a restart answers.
    pub(crate) async fn kept_findings(&self, checkouts: &[Checkout], watch: Option<&Watch>) -> Answer<Vec<Found>> {
        let Some(w) = watch else { return Ok(self.orphaned(checkouts, Search::Doctor).await?.findings) };
        if checkouts.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(found) = &self.memory.lock().unwrap().kept {
            return Ok(found.clone());
        }
        let kept = w.episodes.iter().filter(|(key, _)| key.starts_with("worktree:"));
        Ok(kept.map(|(k, e)| Found::new(k.clone(), e.what.clone(), e.fix.clone())).collect())
    }

    /// `discard`: abandons a worktree doctor finds that no open issue's attempt owns.
    pub async fn discard_orphaned(&self, worktree: &Path) -> Answer {
        let o = self.found_orphan(&self.listed().await?, worktree).await?;
        self.discard_found(worktree, &o, false).await
    }

    /// Only the named path, stopping at the first match.
    async fn found_orphan(&self, checkouts: &[Checkout], worktree: &Path) -> Answer<Orphaned> {
        self.orphaned(checkouts, Search::At(real(worktree))).await?.candidates.pop().ok_or_else(|| {
            let why =
                format!("{} is no worker's worktree that no open issue owns: doctor names those", worktree.display());
            Refusal::new("not_orphaned", why)
        })
    }

    /// Recheck just the candidate's checkout under its issue's claim. A start may have
    /// resumed it since the scan, or it may have gained work the daemon must leave alone.
    async fn discard_found(&self, worktree: &Path, found: &Orphaned, automatic: bool) -> Answer {
        let issue = self.state::<Issues>(issue_id(&found.checkout, found.number)).await?;
        let discard = async {
            let c = self.checkout(&found.checkout).await?;
            let o = self.found_orphan(std::slice::from_ref(&c), worktree).await?;
            if o.branch != found.branch {
                return Err(Refusal::new("not_orphaned", format!("the branch of {} changed", o.path)));
            }
            if automatic && !holds_nothing(&self.host.git(&c.path), &c, &o) {
                return Err(Refusal::new("not_empty", format!("{} now holds work", o.path)));
            }
            let at = worktree.display().to_string();
            let Orphaned { checkout, number, attempt, branch, why, .. } = o;
            // The branch names the attempt that made the tree, even after a resume.
            // A tree with no start here has no record. A start without a backend is legacy Orca.
            let started = self.state::<Workers>(worker_id(&checkout, number, attempt)).await?.started;
            let backend = match started.filter(|s| real(Path::new(&s.worktree)) == real(worktree)) {
                Some(st) => st.tree_backend().map(str::to_owned),
                None => Some(self.settings().await?.backend().into()),
            };
            let st = Started { checkout, number, attempt, worktree: at, branch, backend, ..Started::default() };
            Ok(self.abandon(&c, &st, Why::Orphaned(&why), Removal::Waited).await?.shown(json!({ "why": why })))
        };
        if !issue.opened() {
            return discard.await;
        }
        self.claimed(&found.checkout, found.number, Claimant::Discard, discard).await
    }

    /// Abandons attempt `st`, keeping all its worktree holds: uncommitted
    /// changes are committed (one gone from disk has none), its branch is kept as `<branch>-abandoned`,
    /// which a comment says as `why` does (a close's comes first; a closed
    /// issue takes no other), and the worktree goes, with its terminals.
    /// Refused, before anything changes, while a nested worktree in it
    /// holds work ([`nested`]): that is kept where it is, and named; and,
    /// before its commit and again before its removal, while a worker not
    /// ended works in it ([`App::worked_in`]): a start on a closed issue,
    /// which no claim holds, may record its worker after a discard found it.
    /// Its removal is refused, too, once a worker was recorded started in it
    /// since the abandon began, even one ended since: what it made after
    /// the commit is not kept. `removal` says whether that is waited for.
    pub(crate) async fn abandon(
        &self,
        c: &Checkout,
        st: &Started,
        why: Why<'_>,
        removal: Removal,
    ) -> Answer<Abandoned> {
        let (git, path) = (self.host.git(&c.path), Path::new(&st.worktree));
        let trees = git.worktrees().map_err(fail("git"))?;
        let free = nested(&git, c, path, &trees).map_err(|held| {
            let why = format!(
                "{} holds a nested worktree with work, kept where it is: {}. Commit that elsewhere or remove it, then try again",
                path.display(),
                held.join("; ")
            );
            Refusal::new("nested_held", why)
        })?;
        self.release_nested(&git, free)?;
        let before = self.started_in(path).await?;
        let kept = abandoned(&st.branch);
        let (at, comment) = why.said(st.attempt, &kept);
        if let Why::Close(reason) = why {
            self.note(&st.checkout, st.number, Author::Factorium, &comment).await?;
            self.close(&st.checkout, st.number, reason, true).await?;
        }
        self.unworked(path).await?;
        let message = format!("Uncommitted work of {}, kept at {at}", st.branch);
        git.keep_work(path, &st.branch, &kept, &message).map_err(fail("git"))?;
        self.unworked(path).await?;
        if self.started_in(path).await? != before {
            let why = format!("a worker started in {} since its abandon began: run it again", st.worktree);
            return Err(Refusal::new("started_since", why));
        }
        match removal {
            Removal::Waited => self.remove_worktree(&git, st.tree_backend(), path, &st.branch)?,
            Removal::BesideTicks => {
                // The backend refuses what changed since the commit; a rename would not.
                if path.exists() && git.at(path).dirty().unwrap_or(true) {
                    let why = format!("{} changed since its work was committed: it is kept", st.worktree);
                    return Err(Refusal::new("changed_since", why));
                }
                self.release_tree(git, st, Changes::Keep)?;
            }
        }
        let open = self.issue(&st.checkout, st.number).await.is_ok_and(|i| i.status != Status::Closed);
        if open && !matches!(why, Why::Close(_)) {
            self.note(&st.checkout, st.number, Author::Factorium, &comment).await?;
        }
        Ok(Abandoned { worktree: st.worktree.clone(), branch: kept })
    }

    /// Removes a worker's worktree through its backend, with its terminals, then
    /// whatever git keeps of it and its branch, now: an abandon's refusal is
    /// its command's answer.
    fn remove_worktree(&self, git: &Git, backend: Option<&str>, path: &Path, branch: &str) -> Answer<()> {
        self.backend_of(backend).remove(path, Changes::Keep).map_err(fail("backend"))?;
        git.forget(path, branch);
        Ok(())
    }
}

impl Orphaned {
    fn finding(self) -> Found {
        let Orphaned { path, branch, kept, why, nested, .. } = self;
        let (held, first) = match nested.is_empty() {
            true => (String::new(), ""),
            false => (
                format!("; a worktree nested in it holds work: {}", nested.join("; ")),
                "first move or remove that, then ",
            ),
        };
        Found::new(
            format!("worktree:{path}"),
            format!("worktree {path} ({branch}) is a worker's, but no open issue's attempt owns it: {why}{held}"),
            format!(
                "{first}remove it: `factorium discard {path}`. What it holds that is nowhere else is kept on \
                     `{kept}`"
            ),
        )
    }
}

/// The proving tip of `c` as origin has it now. `None`, the one tip-unknown
/// policy: what a worktree holds cannot be read against it, so it is held.
fn tip(git: &Git, c: &Checkout) -> Option<String> {
    git.fetch(&c.proving).ok()
}

/// All nested worktrees that may go together, or every reason to keep
/// the tree intact, as doctor and discard name them. One goes only
/// when it is clean and detached at a commit on `c`'s proving or base branch
/// as last fetched, as slimfit's comparison worktree is. What cannot be read
/// is held.
fn nested(
    git: &Git,
    c: &Checkout,
    path: &Path,
    trees: &[(PathBuf, Option<String>)],
) -> Result<Vec<PathBuf>, Vec<String>> {
    let tips = [c.fetched_base(), format!("refs/remotes/origin/{}", c.proving)];
    let outer = real(path);
    let inside = trees.iter().filter(|(p, _)| p.exists() && real(p) != outer && real(p).starts_with(&outer));
    let (mut free, mut held) = (Vec::new(), Vec::new());
    for (path, branch) in inside {
        let here = git.at(path);
        let landed = || here.sha("HEAD").is_ok_and(|sha| tips.iter().any(|t| git.is_ancestor(&sha, t)));
        let reason = match branch {
            Some(b) => format!("it is on branch `{b}`, not detached"),
            None if here.dirty().unwrap_or(true) => "it has changes not committed".into(),
            None if !landed() => format!("its HEAD is on neither {} nor {}", c.proving, c.base),
            None => {
                free.push(path.clone());
                continue;
            }
        };
        held.push(format!("{}: {reason}", path.display()));
    }
    if held.is_empty() { Ok(free) } else { Err(held) }
}

/// Whether a worker's worktree at `path`, on `branch`, holds work that is
/// nowhere else: commits of its branch not on the proving `tip` (`None`:
/// the tip could not be read), or changes not committed. What cannot be
/// read is held; a worktree gone from disk holds only its branch's commits.
/// Changes matching a glob pathspec in `regenerated` count as none.
fn holds_own(git: &Git, path: &Path, branch: &str, tip: Option<&str>, regenerated: &[String]) -> bool {
    let committed = tip.is_none_or(|tip| !matches!(git.ahead(&[tip], branch), Ok(0)));
    committed || path.exists() && git.at(path).dirty_besides(regenerated).unwrap_or(true)
}

/// Whether an abandon set `o` aside: gone from disk, its commits all on its kept branch. The daemon
/// removes it beside the ticks still, or died, or failed to, before git forgot it: a tick's discard
/// finishes that.
fn set_aside(git: &Git, o: &Orphaned) -> bool {
    !Path::new(&o.path).exists() && git.is_ancestor(&o.branch, &o.kept)
}

/// Whether the orphaned worktree `o` of `c` holds nothing that `c`'s proving lacks, as origin's
/// was last fetched: [`holds_own`] against it, changes to the files its gate regenerates held as
/// none ([`Gate::regenerated`](factorium_domain::declared::Gate)), and no worktree nested in it
/// holding work ([`nested`]). A worker not ended works in no orphaned one ([`App::orphaned`]).
/// One an abandon set aside ([`set_aside`]) holds nothing either.
fn holds_nothing(git: &Git, c: &Checkout, o: &Orphaned) -> bool {
    let fetched = format!("refs/remotes/origin/{}", c.proving);
    let Ok(declared) = crate::declared_at(git, &fetched) else { return false };
    let path = Path::new(&o.path);
    let tip = if set_aside(git, o) { &o.kept } else { &fetched };
    o.nested.is_empty() && !holds_own(git, path, &o.branch, Some(tip), &declared.gate.regenerated)
}
