//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), its wait for a release made elsewhere, off the
//! queue, then its finish: the tag, the formula's install and its binary's
//! proof (the daemon's beside its ticks too); recorded once, done or failed, as its finish ended.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::Steps;
use factorium_domain::declared::Cut;
use factorium_domain::line::{self, Lines, NotDue, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::{Settings, Time};
use serde_json::{Value, json};

use factorium_host::{Git, Host, Ran};

use super::Synced;
use super::moves::{Flights, Progress, Record, Stage};
use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::heavy::Job;
use crate::needs::sync_global;
use crate::{Answer, App, LineDir, fail};

/// A cut whose steps passed, finished beside the daemon's ticks: its tag pushed, its formula
/// installed, and the installed binary proven (factorium#141) or the kegs before it pruned. Each
/// alone can pass half the hang bound: `brew upgrade` waits up to 90 s for a tap pushed seconds
/// ago, a `doctor` of a slow binary has up to 120 s (factorium#242); a tick only records how it
/// ended.
pub(crate) struct Finishing {
    /// As recorded failed: its commit the base.
    cut: line::Cut,
    pub(crate) end: Task<Finished>,
}

/// A failed cut read back beside the daemon's ticks: Homebrew, the binary's proof and its link
/// checks run on a thread of their own, and the tick that finds them ended records the cut if
/// they hold (ADR 0005).
pub(crate) struct ReadingBack {
    cut: ReadBack,
    stands: Arc<AtomicBool>,
    pub(crate) end: Option<Task<bool>>,
}

impl ReadingBack {
    pub(crate) fn checkout(&self) -> &str {
        &self.cut.record.checkout
    }

    /// Whether its checks ended and found nothing to record.
    pub(crate) fn ended_none(&self) -> bool {
        self.end.as_ref().is_some_and(Task::is_ended) && !self.stands.load(Ordering::Acquire)
    }
}

/// What a read-back records if its checks hold.
#[derive(Clone)]
struct ReadBack {
    record: line::Cut,
    formula: Option<String>,
    failed: line::CutFailure,
}

/// How a cut's finish ended: made at the tagged commit, its formula installed (if any) and the
/// newer version, another cut's, its install found in its place (if any), or not made; and how
/// the global sync after an install ended.
#[derive(Clone)]
pub(crate) struct Finished {
    made: Result<(String, Option<String>, Option<String>), Unmade>,
    synced: Synced,
}

/// Why a cut was not made: it failed, or its version is left to the host that tagged it on
/// `commit`.
#[derive(Clone)]
enum Unmade {
    Failed(String),
    Left { commit: String, why: String },
}

impl Finished {
    fn unmade(why: Unmade) -> Finished {
        Finished { made: Err(why), synced: None }
    }
}

/// How often Homebrew is asked for a version left to another host, ms.
const LEFT_EVERY_MS: i64 = 60_000;

/// The tag of a cut whose steps ended as `steps`: `version` pushed at `head`, the commit they
/// left. Where either fails and origin's tag is on another commit, another host tagged the version
/// meanwhile: it is left to that one. So is a version whose release the cut waited for until its
/// time was `up`, its tag still on origin: the release may yet be made. Blocks, as [`install`].
fn tag(git: &Git, version: &str, head: &str, steps: Result<(), String>, up: bool) -> Result<(), Unmade> {
    let pushed = steps.and_then(|()| git.tag_pushed(version, head).map_err(|e| format!("tagging failed: {e}")));
    pushed.map_err(|why| match git.origin_tag(version) {
        Ok(Some(commit)) if commit != head => {
            Unmade::Left { commit, why: "another host tagged it while this one cut it".into() }
        }
        Ok(Some(commit)) if up => {
            Unmade::Left { commit, why: "the cut's `limit` ended its wait for the release".into() }
        }
        _ => Unmade::Failed(why),
    })
}

/// The install of `version`, its tag at `tagged` on origin: `formula` installed, if the checkout
/// declares one, and its binary proven by `prove` if it is a factorium's, else the kegs before it
/// pruned, as nothing will link back to them. An install that finds a newer version in its place
/// is superseded: made, that version proven by its own cut. A version `found` tagged, not tagged
/// by this cut, may have no formula yet: tried once, and left while Homebrew has it not. Blocks:
/// run beside the ticks, it borrows nothing of the app.
fn install(
    host: &dyn Host,
    (version, tagged, found): (&str, String, bool),
    formula: Option<String>,
    prove: impl Fn(&Path) -> Result<(), String>,
) -> Finished {
    let Some(formula) = formula else { return Finished { made: Ok((tagged, None, None)), synced: None } };
    // The daemon's own formula: it sees the new link once the tick that records the cut ends.
    let brew = host.brew();
    let up = if found { brew.upgrade_once(&formula, version) } else { brew.upgrade(&formula, version) };
    let keg = host.brew().keg(&formula, version);
    let newer = match up {
        Err(why) if found && !host.brew().has(&formula, version) => {
            return Finished::unmade(Unmade::Left { commit: tagged, why });
        }
        Err(e) => return Finished::unmade(Unmade::Failed(format!("installing {formula} failed: {e}"))),
        Ok(newer) => newer,
    };
    // Proven on its keg's binary, whatever the link names, as a refused one is linked back.
    let made = match keg.as_ref().map(|k| k.join("bin/factorium")).filter(|b| b.is_file()) {
        _ if newer.is_some() => Ok(()),
        Some(bin) => prove(&bin).map_err(|e| Unmade::Failed(format!("installed {formula}, but {e}"))),
        None => {
            if let Err(e) = keg.as_deref().map_or(Ok(()), |k| host.brew().prune(k)) {
                eprintln!("removing the kegs before: {e}");
            }
            Ok(())
        }
    };
    // The tap brew's clone holds moved with the install: its agent tools reach this host's global
    // file, whether or not the binary proves.
    let synced = Some(sync_global(host));
    Finished { made: made.map(|()| (tagged, Some(formula), newer)), synced }
}

/// A cut takes one turn for all its steps in the flight's work dir; one of a base a version is
/// already tagged on, or past, takes none, nor a work dir, and installs that version.
pub(super) struct Cutting {
    pub(super) version: String,
    pub(super) base: String,
    pub(super) cut: Cut,
    pub(super) tagged: Option<String>,
}

impl Cutting {
    /// Its steps passed, the `wait` it declares, if any, is the one step left.
    pub(super) fn waits(&mut self) -> bool {
        let Some(wait) = self.cut.wait.take() else { return false };
        self.cut.steps = vec![wait];
        true
    }

    pub(super) fn job<'a>(&'a self, c: &Checkout, bound: Option<i64>, here: &'a Git) -> (Job<'a>, String) {
        let job = Job::cut(&c.name, bound, &here.dir, &self.cut.steps, &self.version, self.cut.limit);
        (job, format!("cut:{}:{}:{}", c.name, self.version, self.base))
    }
}

/// Origin's newest version tag and its commit, where that is `base` or past it; else that
/// tag, if any. Its tags as the lines' fetch left them: no network in the tick.
fn tagged_on(git: &Git, base: &str) -> Answer<Result<(String, String), Option<String>>> {
    let last = git.version_tags().map_err(fail("git"))?.into_iter().next();
    let at = last.as_ref().and_then(|v| git.sha(&format!("refs/tags/{v}^{{commit}}")).ok());
    Ok(match (last, at) {
        (Some(v), Some(at)) if git.is_ancestor(base, &at) => Ok((v, at)),
        (last, _) => Err(last),
    })
}

/// A cut of `c`'s `version` from `base`, to record as it ends; `red`, its step that failed.
fn cut_of(c: &Checkout, version: &str, base: String, red: Option<&Ran>) -> line::Cut {
    line::Cut {
        checkout: c.name.clone(),
        version: version.into(),
        commit: base.clone(),
        base: Some(base),
        failed: None,
        in_step: red.is_some(),
        no_room: red.is_some_and(|r| r.code == Some(line::NO_ROOM)),
        superseded: None,
    }
}

impl App {
    pub(super) fn cut_base(&self, c: &Checkout) -> Answer<Option<Cutting>> {
        let git = self.host.git(&c.path);
        let base = self.fetched(c, &git, &c.base)?;
        let declared = crate::declared_at(&git, &base)?;
        let Some(cut) = declared.cut else { return Ok(None) };
        // A version tagged on the base, or past it (another cut's), holds it: it is
        // finished, not cut again as a version older than that one.
        let (version, tagged) = match tagged_on(&git, &base)? {
            Ok((v, at)) => (v, Some(at)),
            Err(last) => (next_version(last.as_deref()), None),
        };
        Ok(Some(Cutting { version, base, cut, tagged }))
    }

    /// The work dir the steps of `cutting` run in.
    pub(super) fn cut_dir(&self, c: &Checkout, cutting: &Cutting, backend: &str) -> Answer<Git> {
        let Cutting { version, base, .. } = cutting;
        let short = &base[..base.len().min(7)];
        let about = format!(
            "factorium's cut of {} {version} from its base {short}: its steps, then the tag and the install.",
            c.name
        );
        self.work_dir(c, LineDir::Cut, backend, &format!("{} {version}", c.name), &about, base)
    }

    /// Installs the version `cutting` found tagged at `tagged`.
    pub(super) fn cut_found(&self, c: &Checkout, cutting: Cutting, tagged: String) -> Stage {
        let Cutting { version, base, cut: Cut { formula, .. }, .. } = cutting;
        let cut = cut_of(c, &version, base, None);
        let (host, prove) = (self.host.clone(), self.prover());
        let end = Task::blocking(move || install(host.as_ref(), (&version, tagged, true), formula, prove));
        Stage::Finishing(Finishing { cut, end })
    }

    /// Once the steps in `here` pass, wait for the release, if the cut declares one, as its one
    /// step left; then tag and install. Every failure is recorded the same way. The daemon's wait
    /// is kept, its work dir made by the backend `kept`, to outlive a swap ([`App::rejoin_releases`]).
    pub(super) fn cut_ran(
        &self,
        c: &Checkout,
        here: &Git,
        mut cutting: Cutting,
        rans: &[Ran],
        settings: &Settings,
        kept: Option<&str>,
    ) -> Stage {
        // Each step in turn; the first that fails is why the cut failed.
        let red = rans.last().filter(|r| !r.ok);
        if red.is_none() && cutting.waits() {
            let kept = kept.and_then(|backend| self.keep_release(&c.name, &cutting, backend, &here.dir));
            let off = self.start_steps(&Job::release(cutting.job(c, None, here).0, kept), settings, false);
            return Stage::Releasing(off, cutting);
        }
        let Cutting { version, base, cut: Cut { steps, formula, .. }, .. } = cutting;
        let up = red.is_some_and(|r| r.timed_out);
        let ended = red.map_or(Ok(()), |ran| Err(format!("step `{}` failed:\n{}", steps[rans.len() - 1], ran.tail)));
        let cut = cut_of(c, &version, base, red);
        let head = match here.sha("HEAD") {
            Ok(head) => head,
            Err(e) => {
                let why = ended.err().unwrap_or(format!("tagging failed: {e}"));
                return Stage::Record(Record::Cut(cut, Err(why), None));
            }
        };
        // The checkout's own git: the tag is its, and the work dir goes once this returns.
        let (host, git, prove) = (self.host.clone(), self.host.git(&c.path), self.prover());
        let end = Task::blocking(move || match tag(&git, &version, &head, ended, up) {
            Ok(()) => install(host.as_ref(), (&version, head, false), formula, prove),
            Err(why) => Finished::unmade(why),
        });
        Stage::Finishing(Finishing { cut, end })
    }

    /// Records the version left to the host that tagged it. Answers what it waits for.
    pub(super) async fn cut_left(&self, left: line::Leaving) -> Answer<String> {
        let checkout = left.checkout.clone();
        self.submit::<line::LeaveCut>(left).await?;
        self.memory.lock().unwrap().left_at.insert(checkout.clone(), self.now());
        let line = self.state::<Lines>(line_id(&checkout)).await?;
        Ok(line.left.map_or_else(|| line::why(NotDue::NothingToCut), |l| l.said()))
    }

    /// Whether Homebrew was asked for the version `checkout` leaves to another host too lately
    /// to ask again.
    pub(super) fn left_lately(&self, checkout: &str) -> bool {
        let at = self.memory.lock().unwrap().left_at.get(checkout).copied();
        at.is_some_and(|at| self.now() - at < LEFT_EVERY_MS)
    }

    pub(super) async fn cut_finished(&self, f: Finishing) -> Record {
        let Finishing { mut cut, end } = f;
        let panicked = |e| Finished::unmade(Unmade::Failed(format!("its finish panicked: {e}")));
        let finished = end.result().await.unwrap_or_else(panicked);
        let made = match finished.made {
            Ok((tagged, installed, newer)) => {
                cut.superseded = newer;
                Ok((tagged, installed))
            }
            Err(Unmade::Failed(why)) => Err(why),
            Err(Unmade::Left { commit, why }) => {
                return Record::Left(line::Leaving { checkout: cut.checkout, version: cut.version, commit, why });
            }
        };
        Record::Cut(cut, made, finished.synced)
    }

    /// Records `cut` made at the tagged commit, its formula installed (if it declares one), or
    /// failed why, and how the global sync after its install ended. Answers what it did, the
    /// failed try it retried, when it tries again, and the sync's failure (`global_sync`).
    pub(super) async fn cut_recorded(
        &self,
        mut cut: line::Cut,
        made: Result<(String, Option<String>), String>,
        synced: Synced,
    ) -> Answer {
        let id = line_id(&cut.checkout);
        let line = self.state::<Lines>(id).await?;
        let retried = cut.base.as_deref().and_then(|b| line.retrying(b)).map(|f| json!(f.why));
        let mut did = match made {
            Ok((tagged, installed)) => {
                cut.commit = tagged;
                json!({ "cut": cut.checkout, "version": cut.version, "commit": cut.commit, "installed": installed })
            }
            Err(why) => {
                cut.failed = Some(why.clone());
                json!({ "cut": cut.checkout, "version": cut.version, "failed": why })
            }
        };
        did["superseded"] = json!(cut.superseded);
        self.submit::<line::RecordCut>(cut).await?;
        let wait = self.settings().await?.ms(Time::CutRetry);
        let retries = self.state::<Lines>(id).await?.cut_retry_at(wait);
        did["retried"] = retried.into();
        did["retries_at"] = retries.map(factorium_domain::when::utc).into();
        self.global_synced(synced, &mut did).await?;
        Ok(did)
    }

    /// Starts reading back the `failed` cut on `c` (factorium#185), as its version or a newer one
    /// tagged on its base or past it (another cut's, that superseded it): that tag
    /// is on origin and, where the repo declares a formula, Homebrew has that
    /// version, whoever installed it, links it on PATH, and it proves. When the repo declares a
    /// formula, the Homebrew, proof and link checks run beside the ticks ([`ReadingBack`]),
    /// and a later tick records the cut once they hold ([`App::advance_read_backs`]).
    /// The steps before the tag leave nothing to read back: the tag is pushed only once they pass.
    pub(super) async fn cut_read_back(
        &self,
        c: &Checkout,
        failed: &line::CutFailure,
        waited: bool,
    ) -> Answer<Option<Progress>> {
        if !waited && self.beside_any::<ReadingBack>(|r| r.checkout() == c.name) {
            return Ok(Some(Progress::Running));
        }
        let git = self.host.git(&c.path);
        // The checkout's tags are origin's, as fetched with its base by the lines' pass.
        self.fetched(c, &git, &c.base)?;
        // A newer version tagged on its base, or past it (another cut's), supersedes it.
        let covered = failed.commit.as_deref().map(|b| tagged_on(&git, b)).transpose()?.and_then(Result::ok);
        let version = covered.map_or_else(|| failed.version.clone(), |(v, _)| v);
        let Ok(tagged) = git.sha(&format!("refs/tags/{version}")) else { return Ok(None) };
        let Some(cut) = crate::declared_at(&git, &tagged).ok().and_then(|d| d.cut) else {
            return Ok(None);
        };
        let record = line::Cut {
            checkout: c.name.clone(),
            version: version.clone(),
            commit: tagged,
            base: None,
            failed: None,
            in_step: false,
            no_room: false,
            superseded: None,
        };
        let read = ReadBack { record, formula: cut.formula.clone(), failed: failed.clone() };
        let Some(formula) = cut.formula else {
            return Ok(self.cut_read_back_recorded(&read).await?.map(Progress::Done));
        };
        // Proven before it is linked: a refused keg, linked back from, is not linked again.
        let (host, prove) = (self.host.clone(), self.prover());
        let stands = Arc::new(AtomicBool::new(false));
        let mark = stands.clone();
        let end = Task::blocking(move || {
            let brew = host.brew();
            let ok = brew.has(&formula, &version) && {
                let bin = brew.keg(&formula, &version).map(|k| k.join("bin/factorium")).filter(|b| b.is_file());
                bin.is_none_or(|b| prove(&b).is_ok()) && brew.linked(&formula, &version).is_ok()
            };
            mark.store(ok, Ordering::Release);
            ok
        });
        if waited {
            return Ok(if end.result().await.unwrap_or(false) {
                self.cut_read_back_recorded(&read).await?.map(Progress::Done)
            } else {
                None
            });
        }
        self.beside_add(Work::ReadBack(ReadingBack { cut: read, stands, end: Some(end) }));
        Ok(Some(Progress::Running))
    }

    pub(super) async fn advance_read_backs(&self, moves: &mut Steps, pass: &mut Flights) -> Answer<()> {
        let mut ready = self.beside_collect::<ReadingBack>(|_| true).into_iter();
        while let Some(mut rb) = ready.next() {
            let checkout = rb.checkout().to_string();
            if !self.checkout_state(&checkout).await?.listed {
                continue;
            }
            let stood = match rb.end.take() {
                Some(end) => end.result().await.unwrap_or(false),
                None => true,
            };
            if stood {
                match self.cut_read_back_recorded(&rb.cut).await {
                    Ok(Some(did)) => pass.lines.push(did),
                    Ok(None) => {}
                    Err(e) if e.of_store() => {
                        self.beside_add(Work::ReadBack(rb));
                        ready.for_each(|r| self.beside_add(Work::ReadBack(r)));
                        return Err(e);
                    }
                    Err(e) => {
                        let _ = contained(&mut pass.failed, LineDir::Cut, &checkout, Err::<(), _>(e))?;
                    }
                }
            }
            moves.ended(&format!("finishing the cut of {checkout}: reading back"), self.now());
        }
        Ok(())
    }

    async fn cut_read_back_recorded(&self, read: &ReadBack) -> Answer<Option<Value>> {
        let ReadBack { record, formula, failed } = read;
        let line = self.state::<Lines>(line_id(&record.checkout)).await?;
        if line.cut_failed.as_ref() != Some(failed) {
            return Ok(None);
        }
        let did = json!({
            "cut": record.checkout, "version": record.version, "commit": record.commit,
            "installed": formula, "read_back": true,
            "in_place_of": (record.version != failed.version).then_some(&failed.version),
        });
        self.submit::<line::RecordCut>(record.clone()).await?;
        Ok(Some(did))
    }
}
