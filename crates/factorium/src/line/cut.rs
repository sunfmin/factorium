//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), its wait for a release made elsewhere, off the
//! queue, then its finish: the tag, the formula's install and its binary's
//! proof (the daemon's beside its ticks too); recorded once, done or failed, as its finish ended.

use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::declared::Cut;
use factorium_domain::line::{self, Lines, NotDue, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::{Settings, Time};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use factorium_host::{Git, Host, Ran, Rolesmith};

use super::{Record, Stage, Synced};
use crate::beside::Task;
use crate::heavy::{Job, StepsRun};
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
    let synced = Some(Rolesmith(host.programs()).sync_global());
    Finished { made: made.map(|()| (tagged, Some(formula), newer)), synced }
}

/// A cut takes one turn for all its steps in the flight's work dir; one of a base a version is
/// already tagged on, or past, takes none, nor a work dir, and installs that version.
pub(super) struct Cutting {
    version: String,
    base: String,
    cut: Cut,
    pub(super) tagged: Option<String>,
}

/// A cut in its `wait`, as the binary the daemon may swap to finds it beside the kept run: what
/// it cuts, and the work dir it runs in, of which backend. What it declares is read at its base.
#[derive(Serialize, Deserialize)]
struct Released {
    version: String,
    base: String,
    backend: String,
    dir: PathBuf,
}

impl Released {
    const FILE: &str = "cut.json";

    /// Written in the directory `kept`, made anew for the run; none if it cannot be.
    fn keep(&self, kept: PathBuf) -> Option<PathBuf> {
        let _ = std::fs::remove_dir_all(&kept);
        let wrote = std::fs::create_dir_all(&kept)
            .and_then(|()| std::fs::write(kept.join(Self::FILE), serde_json::to_vec(self).unwrap_or_default()));
        wrote.inspect_err(|e| eprintln!("keep a cut's wait in {}: {e}", kept.display())).ok().map(|()| kept)
    }
}

/// A cut's `wait` taken over from the binary this process ran before: since when it waits (ms),
/// its work dir and that one's backend, its run, and the cut.
pub(super) struct Rejoined {
    pub(super) since: i64,
    pub(super) here: Git,
    pub(super) backend: String,
    pub(super) off: StepsRun,
    pub(super) cutting: Cutting,
}

impl Cutting {
    /// Its steps passed, the `wait` it declares, if any, is the one step left.
    fn waits(&mut self) -> bool {
        let wait = self.cut.wait.take();
        let waits = wait.is_some();
        self.cut.steps = wait.map_or_else(|| std::mem::take(&mut self.cut.steps), |w| vec![w]);
        waits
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

/// A cut of `c`'s `version` from `base`, to record as it ends.
fn cut_of(c: &Checkout, version: &str, base: String, in_step: bool) -> line::Cut {
    line::Cut {
        checkout: c.name.clone(),
        version: version.into(),
        commit: base.clone(),
        base: Some(base),
        failed: None,
        in_step,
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
        let cut = cut_of(c, &version, base, false);
        let (host, prove) = (self.host.clone(), self.prover());
        let end = Task::blocking(move || install(host.as_ref(), (&version, tagged, true), formula, prove));
        Stage::Finishing(Finishing { cut, end })
    }

    /// Once the steps in `here` pass, wait for the release, if the cut declares one, as its one
    /// step left; then tag and install. Every failure is recorded the same way. The daemon's wait
    /// is kept, its work dir made by the backend `kept`, to outlive a swap ([`Self::cut_rejoined`]).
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
            let (version, base, dir) = (cutting.version.clone(), cutting.base.clone(), here.dir.clone());
            let kept = kept.map(|b| Released { version, base, backend: b.into(), dir });
            let kept = kept.and_then(|r| r.keep(self.data().cut_release(&c.name)));
            let off = self.start_steps(&Job::release(cutting.job(c, None, here).0, kept), settings, false);
            return Stage::Releasing(off, cutting);
        }
        let Cutting { version, base, cut: Cut { steps, formula, .. }, .. } = cutting;
        let up = red.is_some_and(|r| r.timed_out);
        let ended = red.map_or(Ok(()), |ran| Err(format!("step `{}` failed:\n{}", steps[rans.len() - 1], ran.tail)));
        let cut = cut_of(c, &version, base, red.is_some());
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

    /// `c`'s cut whose `wait` the binary this process ran before left running, in `kept`; none
    /// where nothing of it is left to go on with.
    pub(super) fn cut_rejoined(&self, c: &Checkout, kept: &Path) -> Answer<Option<Rejoined>> {
        let said = std::fs::read(kept.join(Released::FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let Some(Released { version, base, backend, dir }) = said.filter(|r: &Released| r.dir.is_dir()) else {
            return Ok(None);
        };
        let git = self.host.git(&c.path);
        let Some(cut) = crate::declared_at(&git, &base)?.cut else { return Ok(None) };
        let mut cutting = Cutting { version, base, cut, tagged: None };
        cutting.waits();
        let Some((since, off)) = self.rejoin(kept, &backend, cutting.cut.limit) else { return Ok(None) };
        Ok(Some(Rejoined { since, here: git.at(&dir), backend, off, cutting }))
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
    /// failed try it retried, when it tries once more, and the sync's failure (`global_sync`).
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
        let retries = self.state::<Lines>(id).await?.cut_failed.and_then(|f| f.retry_at(wait));
        did["retried"] = retried.into();
        did["retries_at"] = retries.map(factorium_domain::when::utc).into();
        self.global_synced(synced, &mut did).await?;
        Ok(did)
    }

    /// Its factorium runs in the daemon's place only once it opens this
    /// host's database (factorium#141): else the cut failed, and the old one
    /// runs on. The proof of the binary of `formula`'s `keg`, if it has one: that keg's, whatever
    /// the link names, as a refused one is linked back.
    fn proves_formula(
        &self,
        formula: &str,
        keg: Option<&std::path::Path>,
    ) -> Option<impl Future<Output = Result<(), String>> + Send + 'static> {
        let bin = Some(keg?.join("bin/factorium")).filter(|b| b.is_file())?;
        let (proof, formula) = (self.proves(&bin), formula.to_string());
        Some(async move { proof.await.map_err(|e| format!("installed {formula}, but {e}")) })
    }

    /// The `failed` cut on `c`, read back (factorium#185), as its version or a newer one
    /// tagged on its base or past it (another cut's, that superseded it): that tag
    /// is on origin and, where the repo declares a formula, Homebrew has that
    /// version, whoever installed it, links it on PATH, and it proves. Then the cut is recorded
    /// made, and answers what it did; else it stays failed, and answers
    /// nothing. The steps before the tag leave nothing to read back: the tag
    /// is pushed only once they pass.
    pub(super) async fn cut_read_back(&self, c: &Checkout, failed: &line::CutFailure) -> Answer<Option<Value>> {
        let git = self.host.git(&c.path);
        // The checkout's tags are origin's, as fetched with its base by the lines' pass.
        self.fetched(c, &git, &c.base)?;
        // A newer version tagged on its base, or past it (another cut's), supersedes it.
        let covered = failed.commit.as_deref().map(|b| tagged_on(&git, b)).transpose()?.and_then(Result::ok);
        let version = &covered.map_or_else(|| failed.version.clone(), |(v, _)| v);
        let Ok(tagged) = git.sha(&format!("refs/tags/{version}")) else { return Ok(None) };
        let Some(cut) = crate::declared_at(&git, &tagged).ok().and_then(|d| d.cut) else { return Ok(None) };
        if let Some(formula) = &cut.formula {
            // Proven before it is linked: a refused keg, linked back from, is not linked again.
            let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
            let has = tokio::task::spawn_blocking(move || host.brew().has(&f, &v)).await.unwrap_or(false);
            let proven = match self.proves_formula(formula, self.host.brew().keg(formula, version).as_deref()) {
                Some(proof) => proof.await.is_ok(),
                None => true,
            };
            let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
            let linked = move || host.brew().linked(&f, &v).is_ok();
            if !has || !proven || !tokio::task::spawn_blocking(linked).await.unwrap_or(false) {
                return Ok(None);
            }
        }
        let record = line::Cut {
            checkout: c.name.clone(),
            version: version.into(),
            commit: tagged.clone(),
            base: None,
            failed: None,
            in_step: false,
            superseded: None,
        };
        self.submit::<line::RecordCut>(record).await?;
        Ok(Some(
            json!({ "cut": c.name, "version": version, "commit": tagged, "installed": cut.formula, "read_back": true,
                "in_place_of": (*version != failed.version).then_some(&failed.version) }),
        ))
    }
}
