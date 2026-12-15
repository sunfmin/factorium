//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), then its finish: the tag, the formula's install and its binary's
//! proof (the daemon's beside its ticks too); recorded once, done or failed, as its finish ended.

use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::line::{self, Lines, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::Time;
use serde_json::{Value, json};

use factorium_host::{Git, Host, Ran, Rolesmith};

use super::{Record, Stage, Synced};
use crate::beside::Task;
use crate::heavy::Job;
use crate::{Answer, App, LineDir, fail};

/// A cut whose steps passed, finished beside the daemon's ticks: its tag pushed, its formula
/// installed, and the installed binary proven (factorium#141) or the kegs before it pruned. Each
/// alone can pass half the hang bound: `brew upgrade` waits up to 90 s for a tap pushed seconds
/// ago, a `doctor` of a slow binary has up to 120 s (factorium#242); a tick only records how it
/// ended.
pub(crate) struct Finishing {
    /// As recorded failed: its commit the base.
    cut: line::Cut,
    /// The formula it installs, if the repo declares one, and when its install started.
    install: Option<(String, i64)>,
    pub(crate) end: Task<Finished>,
}

/// How a cut's finish ended: made at the tagged commit, its formula installed (if any) and the
/// newer version, another cut's, its install found in its place (if any), or failed why; the keg
/// its install left, if it left one; and how the global sync after an install ended.
#[derive(Clone)]
pub(crate) struct Finished {
    made: Result<(String, Option<String>, Option<String>), String>,
    keg: Option<PathBuf>,
    synced: Synced,
}

/// The finish of the cut of `version`, at `tagged`, of the checkout `git`: the tag pushed, then
/// `formula` installed, if it declares one, and its binary proven by `prove` if it is a
/// factorium's, else the kegs before it pruned, as nothing will link back to them. An install
/// that finds a newer version in its place is superseded: made, that version proven by its own
/// cut. Blocks: run beside the ticks, it borrows nothing of the app.
fn finish(
    host: &dyn Host,
    git: &Git,
    (version, tagged): (&str, String),
    formula: Option<String>,
    prove: impl Fn(&Path) -> Result<(), String>,
) -> Finished {
    if let Err(e) = git.tag_pushed(version, &tagged) {
        return Finished { made: Err(format!("tagging failed: {e}")), keg: None, synced: None };
    }
    let Some(formula) = formula else { return Finished { made: Ok((tagged, None, None)), keg: None, synced: None } };
    // The daemon's own formula: it sees the new link once the tick that records the cut ends.
    let up = host.brew().upgrade(&formula, version);
    let keg = host.brew().keg(&formula, version);
    let newer = match up {
        Err(e) => return Finished { made: Err(format!("installing {formula} failed: {e}")), keg, synced: None },
        Ok(newer) => newer,
    };
    // Proven on its keg's binary, whatever the link names, as a refused one is linked back.
    let made = match keg.as_ref().map(|k| k.join("bin/factorium")).filter(|b| b.is_file()) {
        _ if newer.is_some() => Ok(()),
        Some(bin) => prove(&bin).map_err(|e| format!("installed {formula}, but {e}")),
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
    Finished { made: made.map(|()| (tagged, Some(formula), newer)), keg, synced }
}

/// A cut takes one turn for all its steps in the flight's work dir; one of a base a version is
/// already tagged on, or past, takes none and finishes that version at its tagged commit.
pub(super) struct Cutting {
    version: String,
    base: String,
    steps: Vec<String>,
    limit: u64,
    pub(super) tagged: Option<String>,
}

impl Cutting {
    pub(super) fn job<'a>(&'a self, c: &Checkout, bound: Option<i64>, here: &'a Git) -> (Job<'a>, String) {
        let job = Job::cut(&c.name, bound, &here.dir, &self.steps, &self.version, self.limit);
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

impl App {
    pub(super) fn cut_base(&self, c: &Checkout, backend: &str) -> Answer<Option<(Git, Cutting)>> {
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
        let short = &base[..base.len().min(7)];
        let about = format!(
            "factorium's cut of {} {version} from its base {short}: its steps, then the tag and the install.",
            c.name
        );
        let here = self.work_dir(c, LineDir::Cut, backend, &format!("{} {version}", c.name), &about, &base)?;
        Ok(Some((here, Cutting { version, base, steps: cut.steps, limit: cut.limit, tagged })))
    }

    /// Once the steps pass, tag and install. Every failure is recorded the same way.
    pub(super) fn cut_ran(&self, c: &Checkout, here: &Git, cutting: Cutting, rans: Vec<Ran>) -> Answer<Stage> {
        let Cutting { version, base, steps, tagged, .. } = cutting;
        let formula = crate::declared_at(here, &base)?.cut.and_then(|cut| cut.formula);
        let in_step = rans.last().is_some_and(|r| !r.ok);
        let (checkout, commit) = (c.name.clone(), base.clone());
        let cut = line::Cut {
            checkout,
            version: version.clone(),
            commit,
            base: Some(base),
            failed: None,
            in_step,
            superseded: None,
        };
        // Each step after the queue, in turn; the first that fails is why the
        // cut failed, and every way it fails is recorded the one way.
        if let Some(ran) = rans.last().filter(|r| !r.ok) {
            let why = format!("step `{}` failed:\n{}", steps[rans.len() - 1], ran.tail);
            return Ok(Stage::Record(Record::Cut(cut, Err(why), None)));
        }
        let tagged = match tagged.map_or_else(|| here.sha("HEAD"), Ok) {
            Ok(tagged) => tagged,
            Err(e) => return Ok(Stage::Record(Record::Cut(cut, Err(format!("tagging failed: {e}")), None))),
        };
        // A gate red as the install runs is judged by it from now on ([`App::spoilt`]).
        let install = formula.as_ref().map(|f| (f.clone(), self.install_started(f)));
        // The checkout's own git: the tag is its, and the work dir goes once this returns.
        let (host, git, prove) = (self.host.clone(), self.host.git(&c.path), self.prover());
        let end = Task::blocking(move || finish(host.as_ref(), &git, (&version, tagged), formula, prove));
        Ok(Stage::Finishing(Finishing { cut, install, end }))
    }

    pub(super) async fn cut_finished(&self, f: Finishing) -> Record {
        let Finishing { mut cut, install, end } = f;
        let panicked = |e| Finished { made: Err(format!("its finish panicked: {e}")), keg: None, synced: None };
        let finished = end.result().await.unwrap_or_else(panicked);
        if let Some((formula, from)) = install {
            self.install_ended(&formula, from, finished.keg.as_deref());
        }
        let made = finished.made.map(|(tagged, installed, newer)| {
            cut.superseded = newer;
            (tagged, installed)
        });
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
