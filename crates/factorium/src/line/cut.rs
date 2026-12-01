//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), then the tag and the formula's install;
//! recorded once, done or failed: the daemon's once its binary's proof,
//! beside the ticks too, ended.

use factorium_domain::checkout::Checkout;
use factorium_domain::heavy::LineJob;
use factorium_domain::line::{self, Lines, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::Time;
use serde_json::{Value, json};

use factorium_host::{Git, Ran};

use super::{Did, Held, Moving, QUEUED, Then};
use crate::heavy::{For, Job, Turn};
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
    proven: tokio::sync::watch::Receiver<Option<Result<(), String>>>,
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
        let turn = if by_hand {
            Turn::Wait
        } else {
            let key = Some(format!("cut:{}:{version}:{base}", c.name));
            let then = Then::Cut { version: version.clone(), base: base.clone(), steps: cut.steps.clone(), lock };
            let moving = Moving { checkout: c.name.clone(), dir: here.dir.clone(), then };
            Turn::Beside { key, yields: false, of: For::Line(Box::new(moving)) }
        };
        let Some(rans) = self.heavy(job, turn).await?.filter(|_| by_hand) else { return Ok(Err(QUEUED.into())) };
        let did = self.cut_ran(c, &here, &version, &base, &cut.steps, rans, None).await;
        let _ = self.work_dir_done(LineDir::Cut, &c.name, &here.dir);
        did
    }

    /// Finishes the cut of `version` of `c` from `base`, whose `steps` ran in the work dir `here`
    /// so: tagged and installed once they all passed, recorded made or failed. `beside`: the
    /// daemon's, its cut lock, whose installed binary's proof runs beside the ticks ([`Proving`])
    /// holding it, and a later tick records the cut once it ends ([`App::cuts_proven`]); else it
    /// is waited for.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn cut_ran(
        &self,
        c: &Checkout,
        here: &Git,
        version: &str,
        base: &str,
        steps: &[String],
        rans: Vec<Ran>,
        beside: Option<Held>,
    ) -> Answer<Did> {
        let declared = self.declared(here, base)?;
        let formula = declared.cut.and_then(|cut| cut.formula);
        // Failed in a step, before its tag: the same cut may hold a while later.
        let retry = rans.last().is_some_and(|r| !r.ok);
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
            Ok((tagged, Some((formula.clone(), self.proves_formula(formula)))))
        };
        let (version, commit, base) = (version.to_string(), base.to_string(), Some(base.to_string()));
        let cut = line::Cut { checkout: c.name.clone(), version, commit, base, failed: None, retry };
        let made = match (done.await, beside) {
            (Ok((tagged, Some((formula, Some(proof))))), Some(_lock)) => {
                let (tx, proven) = tokio::sync::watch::channel(None);
                tokio::spawn(async move { tx.send_replace(Some(proof.await)) });
                self.memory.lock().unwrap().proving.push(Proving { cut, _lock, tagged, formula, proven });
                return Ok(Err("its installed binary is being proven beside the ticks".into()));
            }
            (Ok((tagged, Some((formula, Some(proof))))), None) => proof.await.map(|()| (tagged, Some(formula))),
            (Ok((tagged, installed)), _) => Ok((tagged, installed.map(|(f, _)| f))),
            (Err(why), _) => Err(why),
        };
        self.cut_recorded(cut, made).await
    }

    /// Records `cut` made at the tagged commit, its formula installed (if it declares one), or
    /// failed why. Answers what it did: the failed try it retried, if it is a retry, and when
    /// it tries once more, if it failed and does.
    async fn cut_recorded(&self, mut cut: line::Cut, made: Result<(String, Option<String>), String>) -> Answer<Did> {
        let id = line_id(&cut.checkout);
        let line = self.state::<Lines>(id).await?;
        let retried = cut.base.as_deref().and_then(|b| line.retrying(b)).map(|f| f.why.clone());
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
        let failed = cut.failed.is_some();
        self.submit::<line::RecordCut>(cut).await?;
        if let Some(why) = retried {
            did["retried"] = json!(why);
        }
        if failed {
            let wait = self.settings().await?.ms(Time::CutRetry);
            if let Some(at) = self.state::<Lines>(id).await?.cut_failed.and_then(|f| f.retry_at(wait)) {
                did["retries_at"] = json!(factorium_domain::when::utc(at));
            }
        }
        Ok(Ok(did))
    }

    /// Each cut whose proof ran beside the ticks and ended, recorded as it
    /// ended: what each did. One whose record fails is kept for the next tick.
    pub(crate) async fn cuts_proven(&self) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        loop {
            let p = {
                let mut m = self.memory.lock().unwrap();
                let Some(i) = m.proving.iter().position(|p| p.proven.borrow().is_some()) else { return Ok(did) };
                m.proving.remove(i)
            };
            let proven = p.proven.borrow().clone().expect("ended");
            match self.cut_recorded(p.cut.clone(), proven.map(|()| (p.tagged.clone(), Some(p.formula.clone())))).await {
                Ok(d) => did.extend(d.ok()),
                Err(e) => {
                    self.memory.lock().unwrap().proving.push(p);
                    return Err(e);
                }
            }
        }
    }

    /// Whether a cut of `checkout` is being proven beside the ticks.
    pub(crate) fn cut_proving(&self, checkout: &str) -> bool {
        self.memory.lock().unwrap().proving.iter().any(|p| p.cut.checkout == checkout)
    }

    /// Until each cut being proven beside the ticks now has its proof ended.
    pub(crate) async fn cuts_proofs_ended(&self) {
        let proving: Vec<_> = self.memory.lock().unwrap().proving.iter().map(|p| p.proven.clone()).collect();
        for mut p in proving {
            let _ = p.wait_for(Option::is_some).await;
        }
    }

    /// Its factorium runs in the daemon's place only once it opens this
    /// host's database (factorium#141): else the cut failed, and the old one
    /// runs on. The proof of its binary, if it has one.
    fn proves_formula(&self, formula: &str) -> Option<impl Future<Output = Result<(), String>> + Send + 'static> {
        let bin = self.host.brew().bin(formula, "factorium")?;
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
            let (host, f, v) = (self.host.clone(), formula.clone(), version.to_string());
            let has = move || host.brew().has(&f, &v) && host.brew().linked(&f, &v).is_ok();
            let has = tokio::task::spawn_blocking(has).await.unwrap_or(false);
            let proven = match self.proves_formula(formula) {
                Some(proof) => proof.await.is_ok(),
                None => true,
            };
            if !has || !proven {
                return Ok(None);
            }
        }
        let record = line::Cut {
            checkout: c.name.clone(),
            version: version.into(),
            commit: tagged.clone(),
            base: None,
            failed: None,
            retry: false,
        };
        self.submit::<line::RecordCut>(record).await?;
        Ok(Some(
            json!({ "cut": c.name, "version": version, "commit": tagged, "installed": cut.formula, "read_back": true }),
        ))
    }
}
