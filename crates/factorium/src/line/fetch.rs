//! One origin fetch per due checkout beside the ticks. Until a tick collects it, moves
//! that need its tips wait. A failed fetch refuses those reads until a good one replaces it.

use std::time::Instant;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::Steps;
use factorium_domain::issue::Status;
use factorium_domain::line::{self, Awaited, Lines, Tips};
use factorium_domain::line_id;
use factorium_domain::mutants;
use factorium_domain::stack::{Stacks, stack_id};
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker as w;
use factorium_host::Git;
use serde::Serialize;
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::kept::Removal;
use crate::{Answer, App, LineDir, Refusal, fail};

/// How often a checkout whose line has no work is fetched, ms.
const QUIET_EVERY_MS: i64 = 60_000;

/// One checkout's fetch: how long it took, ms, and why it failed, if it did.
#[derive(Clone, Debug, Serialize)]
pub struct Fetched {
    pub checkout: String,
    pub ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How long a fetch took, ms, and why it failed, if it did.
type Took = (u64, Option<String>);

pub(crate) struct Fetching {
    checkout: String,
    // The tags may predate this cut's push. A subsequent cut needs another fetch.
    cutting: bool,
    pub end: Task<Took>,
}

/// Whether a red proving `tip` is already reached by `origin/<base>` without the base ahead
/// of `origin/<proving>` (ADR 0034: a base moved outside whose merge went red stays red).
pub(super) fn red_reached(c: &Checkout, git: &Git, tip: &str) -> bool {
    let (base, proving) = (c.fetched_base(), c.fetched_proving());
    git.is_ancestor(tip, &base) && git.is_ancestor(&base, &proving)
}

fn fetch(c: &Checkout, git: &Git) -> Took {
    let start = Instant::now();
    let error = git.fetch_all(&[&c.base, &c.proving]).err();
    (start.elapsed().as_millis() as u64, error)
}

impl App {
    pub(crate) fn fetching(&self, name: &str) -> bool {
        self.beside_any::<Fetching>(|f| f.checkout == name)
    }

    /// Puts the due fetches of the checkouts `pick` picks in the ended state before a
    /// particular tick, without also advancing the workers, gates or idle jobs that tick will
    /// observe: a scenario sets one checkout's fetches a tick apart from another's (`|_| true`, all).
    pub async fn fetch_of_before_tick(&self, pick: impl Fn(&str) -> bool) -> Answer<()> {
        let checkouts: Vec<Checkout> = self.listed().await?.into_iter().filter(|c| pick(&c.name)).collect();
        self.start_fetches(&checkouts, &self.live_workers().await?, &[]).await?;
        self.until_ended(|w| matches!(w, Work::Fetch(_))).await;
        Ok(())
    }

    /// Collect before starting more. A checkout that just answered spends this pass on
    /// those refs, even if its line still has work.
    pub(super) async fn fetch_lines(
        &self,
        checkouts: &[Checkout],
        live: &[WorkerRow],
        pass: &mut super::moves::Flights,
        moves: &mut Steps,
    ) -> Answer<Vec<Fetched>> {
        let mut fetched = Vec::new();
        for Fetching { checkout, cutting, end } in self.beside_collect::<Fetching>(|_| true) {
            let (ms, error) = end.result().await.unwrap_or_else(|e| (0, Some(format!("its fetch panicked: {e}"))));
            let f = Fetched { checkout, ms, error };
            if cutting {
                pass.carried.push((f.checkout.clone(), LineDir::Cut));
            }
            self.note_fetch(&f.checkout, f.error.clone());
            if f.error.is_none()
                && let Some(c) = checkouts.iter().find(|c| c.name == f.checkout)
            {
                pass.lines.extend(self.close_recorded(c).await?);
                pass.lines.extend(self.clear_reached_red(c).await?);
            }
            moves.ended(&format!("collecting the fetch of {}", f.checkout), self.now());
            fetched.push(f);
        }
        self.start_fetches(checkouts, live, &fetched).await?;
        moves.ended("starting the fetches", self.now());
        Ok(fetched)
    }

    async fn start_fetches(&self, checkouts: &[Checkout], live: &[WorkerRow], fetched: &[Fetched]) -> Answer<()> {
        for c in checkouts {
            if self.fetching(&c.name) || fetched.iter().any(|f| f.checkout == c.name) {
                continue;
            }
            let last = self.memory.lock().unwrap().last_fetch.get(&c.name).map(|(at, _)| *at);
            if last.is_some_and(|at| self.now() - at < QUIET_EVERY_MS) {
                let l = self.state::<Lines>(line_id(&c.name)).await?;
                let landing = live.iter().any(|w| w.checkout == c.name && w.state.status == w::Status::Landing);
                if !landing
                    && l.unpromoted.is_empty()
                    && l.uncut.is_empty()
                    && self.state::<Stacks>(stack_id(&c.name)).await?.layers.is_empty()
                {
                    continue;
                }
            }
            let (checkout, git, c) = (c.name.clone(), self.host.git(&c.path), c.clone());
            // The daemon's own whose work dir is being made pushes no tag before this fetch ended:
            // it goes on only then.
            let cutting = self.making(&checkout, LineDir::Cut) && !self.cut_dir_making(&checkout);
            let end = Task::blocking(move || fetch(&c, &git));
            self.beside_add(Work::Fetch(Fetching { checkout, cutting, end }));
        }
        Ok(())
    }

    /// `c`'s open mutants issue, closed once origin's base, as just fetched, holds its range's tip
    /// and a record made of that range ([`Git::recorded_of`]): its worker and its run end.
    /// Answers what it closed.
    async fn close_recorded(&self, c: &Checkout) -> Answer<Option<Value>> {
        let Some(Awaited { number, range: Some((from, tip)), .. }) =
            self.state::<Lines>(line_id(&c.name)).await?.awaited
        else {
            return Ok(None);
        };
        let (git, base) = (self.host.git(&c.path), c.fetched_base());
        if self.issue(&c.name, number).await?.status == Status::Closed || !git.is_ancestor(&tip, &base) {
            return Ok(None);
        }
        let added = git.added(&from, &base, mutants::RECORDS).map_err(fail("git"))?;
        let Some(record) = added.into_iter().find(|(_, file)| git.recorded_of((&from, &tip), &base, file)) else {
            return Ok(None);
        };
        let range = format!("{from}..{tip}");
        let why = mutants::recorded_why(&range, &c.base, &record);
        self.close_abandoning(&c.name, number, &why, Removal::BesideTicks).await?;
        let (commit, file) = record;
        Ok(Some(json!({ "closed": format!("{}#{number}", c.name), "range": range, "record": file, "commit": commit })))
    }

    /// Clears `c`'s red or ended-gate promotion tip once origin's fetched base already reaches it.
    pub(super) async fn clear_reached_red(&self, c: &Checkout) -> Answer<Option<Value>> {
        let line = self.state::<Lines>(line_id(&c.name)).await?;
        let Some(tip) = line.red.map(|(tip, _)| tip).or_else(|| line.gate_ended.map(|g| g.tip)) else {
            return Ok(None);
        };
        if !red_reached(c, &self.host.git(&c.path), &tip) {
            return Ok(None);
        }
        self.submit::<line::ClearRed>(line::Tip { checkout: c.name.clone(), tip: tip.clone() }).await?;
        Ok(Some(json!({ "promotion": c.name, "cleared_red": tip })))
    }

    fn note_fetch(&self, checkout: &str, error: Option<String>) {
        self.memory.lock().unwrap().last_fetch.insert(checkout.into(), (self.now(), error));
    }

    /// A manual move always waits for its own fresh fetch; answers whether it succeeded.
    pub(super) fn fetch_now(&self, c: &Checkout) -> bool {
        let (_, error) = fetch(c, &self.host.git(&c.path));
        let ok = error.is_none();
        self.note_fetch(&c.name, error);
        ok
    }

    /// The tips a promotion of `c` is judged on, in its `git`, as origin had them at the lines'
    /// fetch; refused as that fetch was, if it failed. `merging`: the line's outside tip or merge
    /// no promotion recorded ([`factorium_domain::line::Line::merging`]).
    pub(crate) fn tips(&self, c: &Checkout, git: &Git, merging: Option<&str>) -> Answer<Tips> {
        let (proving, base) = (self.fetched(c, git, &c.proving)?, self.fetched(c, git, &c.base)?);
        let held = merging.is_some_and(|m| git.is_ancestor(m, &proving));
        let behind = git.is_ancestor(&base, &proving);
        Ok(Tips { base_moved: held || !behind, proving_ahead: behind && base != proving, proving })
    }

    /// `branch` of `c`, in its `git`, as origin had it at the lines' fetch; refused as that
    /// fetch was, if it failed.
    pub(crate) fn fetched(&self, c: &Checkout, git: &Git, branch: &str) -> Answer<String> {
        if let Some((_, Some(e))) = self.memory.lock().unwrap().last_fetch.get(&c.name) {
            return Err(Refusal::new("git", e.clone()));
        }
        git.sha(&format!("refs/remotes/origin/{branch}")).map_err(fail("git"))
    }
}
