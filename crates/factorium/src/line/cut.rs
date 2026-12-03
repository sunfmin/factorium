//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), then the tag and the formula's install;
//! recorded once, done or failed: the daemon's once its binary's proof,
//! beside the ticks too, ended.

use factorium_domain::checkout::Checkout;
use factorium_domain::heavy::{Ends, LineJob};
use factorium_domain::line::{self, Lines, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::Time;
use serde_json::{Value, json};

use factorium_host::Ran;

use super::{Did, Held, ran};
use crate::beside::{Task, Work};
use crate::heavy::{Job, OnEnded, Turn};
use crate::{Answer, App, LineDir, fail};

/// A cut tagged at `tagged` and its `formula` installed, whose binary's
/// proof (factorium#141) runs beside the daemon's ticks (factorium#242): a
/// `doctor` of a slow binary has up to 120 s, past half the hang bound.
pub(crate) struct Proving {
    /// As recorded failed: its commit the base.
    cut: line::Cut,
    /// The checkout's cut lock, held until the cut is recorded.
    _lock: Held,
    tagged: String,
    formula: String,
    pub(crate) proof: Task<Result<(), String>>,
}

/// The cut of `version` of `checkout` from `base`, its `steps` run in the work dir `dir`, holding
/// the checkout's cut lock: the same whether its steps are waited on (by hand) or run beside the
/// daemon's ticks; [`App::cut_finish`] is its one end.
#[derive(Clone)]
pub(crate) struct Cutting {
    pub(crate) checkout: String,
    dir: std::path::PathBuf,
    version: String,
    base: String,
    steps: Vec<String>,
    by_hand: bool,
    lock: Held,
}

impl OnEnded for Cutting {
    fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

impl App {
    /// Cuts a version of `c` from its base tip, if it declares a cut.
    /// `bound_at`: when the cut falls due however busy. `lock`: the checkout's cut lock, held
    /// until the cut is recorded: the daemon's, beside the ticks, holds it on.
    pub(super) async fn cut_base(&self, c: &Checkout, by_hand: bool, bound_at: Option<i64>, lock: Held) -> Answer<Did> {
        let git = self.host.git(&c.path);
        let base = self.fetched(c, &git, &c.base)?;
        let declared = self.declared(&git, &base)?;
        let Some(cut) = declared.cut else { return Ok(Err("the repo declares no cut".into())) };
        let version = next_version(git.version_tags().map_err(fail("git"))?.first().map(String::as_str));
        let short = &base[..base.len().min(7)];
        let about = format!(
            "factorium's cut of {} {version} from its base {short}: its steps, then the tag and the install.",
            c.name
        );
        let here = self.work_dir(c, LineDir::Cut, 0, &format!("{} {version}", c.name), &about, &base)?;
        // The steps share the work dir, so they take one turn of the queue.
        let job = Job::cut(LineJob::Cut.of(&c.name), &here.dir, &cut.steps, &version, cut.limit).of(None, bound_at);
        let key = format!("cut:{}:{version}:{base}", c.name);
        let (checkout, dir, steps) = (c.name.clone(), here.dir.clone(), cut.steps.clone());
        let cutting = Cutting { checkout, dir, version, base, steps, by_hand, lock };
        let turn = if by_hand {
            Turn::Wait
        } else {
            Turn::Beside { key: Some(key), yields: false, of: Box::new(cutting.clone()) }
        };
        match ran(self.heavy(job, turn).await?) {
            Ok(rans) => self.cut_finish(cutting, Ok(rans)).await,
            Err(why) => Ok(Err(why)),
        }
    }

    /// The one end of `cutting`, whose steps ran so or were ended before ([`App::cut_ran`]). Its
    /// work dir goes either way.
    pub(super) async fn cut_finish(&self, cutting: Cutting, ended: Result<Vec<Ran>, Ends>) -> Answer<Did> {
        let dir = cutting.dir.clone();
        let checkout = cutting.checkout.clone();
        let did = async {
            let c = self.checkout(&checkout).await?;
            let Ok(rans) = ended else {
                return Ok(Err(format!("a move of {} ended while it ran: {}", c.name, ended.unwrap_err())));
            };
            self.cut_ran(&c, cutting, rans).await
        }
        .await;
        let _ = self.work_dir_done(LineDir::Cut, &checkout, &dir);
        did
    }

    /// Finishes `cutting` of `c`, whose steps ran so in its work dir: tagged and installed once
    /// they all passed, recorded made or failed. The daemon's, its installed binary's proof runs
    /// beside the ticks ([`Proving`]) holding its cut lock, and a later tick records the cut once
    /// it ends ([`App::cuts_proven`]); by hand, it is waited for.
    async fn cut_ran(&self, c: &Checkout, cutting: Cutting, rans: Vec<Ran>) -> Answer<Did> {
        let Cutting { dir, version, base, steps, by_hand, lock, .. } = cutting;
        let (here, beside) = (self.host.git(&c.path).at(&dir), (!by_hand).then_some(lock));
        let (here, version, base) = (&here, version.as_str(), base.as_str());
        let declared = self.declared(here, base)?;
        let formula = declared.cut.and_then(|cut| cut.formula);
        // Each step after the queue, in turn; the first that fails is why the
        // cut failed, and every way it fails is recorded the one way.
        let done = async {
            if let Some(ran) = rans.last().filter(|r| !r.ok) {
                return Err(format!("step `{}` failed:\n{}", steps[rans.len() - 1], ran.tail));
            }
            let tagged = here.sha("HEAD").and_then(|t| here.tag_pushed(version, &t).map(|_| t));
            let tagged = tagged.map_err(|e| format!("tagging failed: {e}"))?;
            let Some(formula) = &formula else { return Ok((tagged, None)) };
            // The daemon's own formula: it sees the new link once the tick ends.
            // It waits, up to 90s, for a tap pushed seconds ago: off the runtime's threads.
            let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
            let up = tokio::task::spawn_blocking(move || host.brew().upgrade(&f, &v));
            let up = up.await.unwrap_or_else(|e| Err(format!("brew panicked: {e}")));
            up.map_err(|e| format!("installing {formula} failed: {e}"))?;
            let proof = self.proves_formula(formula, version);
            if proof.is_none() {
                // Nothing proves it, so nothing is linked back to: the kegs before it go now.
                let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
                let prune = move || host.brew().keg(&f, &v).map(|keg| host.brew().prune(&keg));
                if let Some(Err(e)) = tokio::task::spawn_blocking(prune).await.ok().flatten() {
                    eprintln!("removing the kegs before {formula} {version}: {e}");
                }
            }
            Ok((tagged, Some((formula.clone(), proof))))
        };
        let (version, commit, base) = (version.to_string(), base.to_string(), Some(base.to_string()));
        let in_step = rans.last().is_some_and(|r| !r.ok);
        let cut = line::Cut { checkout: c.name.clone(), version, commit, base, failed: None, in_step };
        let made = match (done.await, beside) {
            (Ok((tagged, Some((formula, Some(proof))))), Some(_lock)) => {
                self.beside_add(Work::Proof(Proving { cut, _lock, tagged, formula, proof: Task::spawn(proof) }));
                return Ok(Err("its installed binary is being proven beside the ticks".into()));
            }
            (Ok((tagged, Some((formula, Some(proof))))), None) => proof.await.map(|()| (tagged, Some(formula))),
            (Ok((tagged, installed)), _) => Ok((tagged, installed.map(|(f, _)| f))),
            (Err(why), _) => Err(why),
        };
        self.cut_recorded(cut, made).await
    }

    /// Records `cut` made at the tagged commit, its formula installed (if it declares one), or
    /// failed why. Answers what it did, the failed try it retried, and when it tries once more.
    async fn cut_recorded(&self, mut cut: line::Cut, made: Result<(String, Option<String>), String>) -> Answer<Did> {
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
        self.submit::<line::RecordCut>(cut).await?;
        let wait = self.settings().await?.ms(Time::CutRetry);
        let retries = self.state::<Lines>(id).await?.cut_failed.and_then(|f| f.retry_at(wait));
        did["retried"] = retried.into();
        did["retries_at"] = retries.map(factorium_domain::when::utc).into();
        Ok(Ok(did))
    }

    /// Each cut whose proof ran beside the ticks and ended, recorded as it
    /// ended: what each did. One whose record fails is kept for the next tick.
    pub(crate) async fn cuts_proven(&self) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        let mut ended = self.beside_collect::<Proving>(|_| true).into_iter();
        while let Some(Proving { cut, _lock, tagged, formula, proof }) = ended.next() {
            let proven = proof.result().await.unwrap_or_else(|e| Err(format!("its proof panicked: {e}")));
            match self.cut_recorded(cut.clone(), proven.clone().map(|()| (tagged.clone(), Some(formula.clone())))).await
            {
                Ok(d) => did.extend(d.ok()),
                Err(e) => {
                    // Kept for the next tick, with what its proof said, and those not yet recorded.
                    let proof = Task::spawn(std::future::ready(proven));
                    self.beside_add(Work::Proof(Proving { cut, _lock, tagged, formula, proof }));
                    ended.for_each(|p| self.beside_add(Work::Proof(p)));
                    return Err(e);
                }
            }
        }
        Ok(did)
    }

    /// Whether a cut of `checkout` is being proven beside the ticks.
    pub(crate) fn cut_proving(&self, checkout: &str) -> bool {
        self.beside_any::<Proving>(|p| p.cut.checkout == checkout)
    }

    /// Its factorium runs in the daemon's place only once it opens this
    /// host's database (factorium#141): else the cut failed, and the old one
    /// runs on. The proof of its keg of `version`'s binary, if it has one: that keg's, whatever
    /// the link names, as a refused one is linked back.
    fn proves_formula(
        &self,
        formula: &str,
        version: &str,
    ) -> Option<impl Future<Output = Result<(), String>> + Send + 'static> {
        let bin = Some(self.host.brew().keg(formula, version)?.join("bin/factorium")).filter(|b| b.is_file())?;
        let (proof, formula) = (self.proves(&bin), formula.to_string());
        Some(async move { proof.await.map_err(|e| format!("installed {formula}, but {e}")) })
    }

    /// The failed cut of `version` on `c`, read back (factorium#185): its tag
    /// is on origin and, where the repo declares a formula, Homebrew has that
    /// version, whoever installed it, links it on PATH, and it proves. Then the cut is recorded
    /// made, and answers what it did; else it stays failed, and answers
    /// nothing. The steps before the tag leave nothing to read back: the tag
    /// is pushed only once they pass.
    pub(super) async fn cut_read_back(&self, c: &Checkout, version: &str) -> Answer<Option<Value>> {
        let git = self.host.git(&c.path);
        // The checkout's tags are origin's, as fetched with its base by the lines' pass.
        self.fetched(c, &git, &c.base)?;
        let Ok(tagged) = git.sha(&format!("refs/tags/{version}")) else { return Ok(None) };
        let Some(cut) = self.declared(&git, &tagged).ok().and_then(|d| d.cut) else { return Ok(None) };
        if let Some(formula) = &cut.formula {
            // Proven before it is linked: a refused keg, linked back from, is not linked again.
            let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
            let has = tokio::task::spawn_blocking(move || host.brew().has(&f, &v)).await.unwrap_or(false);
            let proven = match self.proves_formula(formula, version) {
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
        };
        self.submit::<line::RecordCut>(record).await?;
        Ok(Some(
            json!({ "cut": c.name, "version": version, "commit": tagged, "installed": cut.formula, "read_back": true }),
        ))
    }
}
