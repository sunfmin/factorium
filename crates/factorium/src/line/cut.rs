//! The cut: a version from the base tip, its steps in one heavy turn (the
//! daemon's beside its ticks), then its finish: the tag, the formula's install and its binary's
//! proof (the daemon's beside its ticks too); recorded once, done or failed, as its finish ended.

use std::path::{Path, PathBuf};

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::Failed;
use factorium_domain::heavy::Ends;
use factorium_domain::line::{self, Lines, next_version};
use factorium_domain::line_id;
use factorium_domain::settings::{Settings, Time};
use serde_json::{Value, json};

use factorium_host::{Git, Host, Ran};

use super::{Did, Doing, Phase, Ticket, ran};
use crate::beside::Task;
use crate::daemon::contained;
use crate::heavy::{Job, OnEnded, Took, Turn};
use crate::{Answer, App, LineDir, fail};

/// A cut whose steps passed, finished beside the daemon's ticks: its tag pushed, its formula
/// installed, and the installed binary proven (factorium#141) or the kegs before it pruned. Each
/// alone can pass half the hang bound: `brew upgrade` waits up to 90 s for a tap pushed seconds
/// ago, a `doctor` of a slow binary has up to 120 s (factorium#242); a tick only records how it
/// ended ([`App::cuts_finished`]). Its cut's lock is its [`Ticket`], held until it is recorded.
pub(crate) struct Finishing {
    /// As recorded failed: its commit the base.
    cut: line::Cut,
    /// The formula it installs, if the repo declares one, and when its install started.
    install: Option<(String, i64)>,
    pub(crate) end: Task<Finished>,
}

/// How a cut's finish ended: made at the tagged commit, its formula installed (if any), or failed
/// why; and the keg its install left, if it left one.
#[derive(Clone)]
pub(crate) struct Finished {
    made: Result<(String, Option<String>), String>,
    keg: Option<PathBuf>,
}

/// The finish of the cut of `version`, at `tagged`, of the checkout `git`: the tag pushed, then
/// `formula` installed, if it declares one, and its binary proven by `prove` if it is a
/// factorium's, else the kegs before it pruned, as nothing will link back to them. Blocks: run
/// beside the ticks, it borrows nothing of the app.
fn finish(
    host: &dyn Host,
    git: &Git,
    (version, tagged): (&str, String),
    formula: Option<String>,
    prove: impl Fn(&Path) -> Result<(), String>,
) -> Finished {
    if let Err(e) = git.tag_pushed(version, &tagged) {
        return Finished { made: Err(format!("tagging failed: {e}")), keg: None };
    }
    let Some(formula) = formula else { return Finished { made: Ok((tagged, None)), keg: None } };
    // The daemon's own formula: it sees the new link once the tick that records the cut ends.
    let up = host.brew().upgrade(&formula, version);
    let keg = host.brew().keg(&formula, version);
    if let Err(e) = up {
        return Finished { made: Err(format!("installing {formula} failed: {e}")), keg };
    }
    // Proven on its keg's binary, whatever the link names, as a refused one is linked back.
    let made = match keg.as_ref().map(|k| k.join("bin/factorium")).filter(|b| b.is_file()) {
        Some(bin) => prove(&bin).map_err(|e| format!("installed {formula}, but {e}")),
        None => {
            if let Err(e) = keg.as_deref().map_or(Ok(()), |k| host.brew().prune(k)) {
                eprintln!("removing the kegs before: {e}");
            }
            Ok(())
        }
    };
    Finished { made: made.map(|()| (tagged, Some(formula))), keg }
}

/// The cut of `version` of `checkout` from `base`, its `steps` run in the work dir `dir`: the same
/// whether its steps are waited on (by hand) or run beside the daemon's ticks;
/// [`App::cut_finish`] is its one end.
#[derive(Clone)]
pub(crate) struct Cutting {
    pub(crate) checkout: String,
    dir: std::path::PathBuf,
    backend: String,
    version: String,
    base: String,
    steps: Vec<String>,
    by_hand: bool,
}

impl OnEnded for Cutting {
    fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

impl App {
    /// Cuts a version of `c` from its base tip, if it declares a cut.
    /// `bound_at`: when the cut falls due however busy. `ticket`: the cut's lock, held until the
    /// cut is recorded: the daemon's is handed to the ticks while its steps run beside them.
    pub(super) async fn cut_base(
        &self,
        c: &Checkout,
        by_hand: bool,
        bound_at: Option<i64>,
        mut ticket: Ticket,
        settings: &Settings,
    ) -> Answer<Did> {
        let git = self.host.git(&c.path);
        let base = self.fetched(c, &git, &c.base)?;
        let declared = crate::declared_at(&git, &base)?;
        let Some(cut) = declared.cut else { return Ok(Err("the repo declares no cut".into())) };
        // Origin's version tags as the lines' fetch left them: no network in the tick.
        let version = next_version(git.version_tags().map_err(fail("git"))?.first().map(String::as_str));
        let short = &base[..base.len().min(7)];
        let about = format!(
            "factorium's cut of {} {version} from its base {short}: its steps, then the tag and the install.",
            c.name
        );
        let here =
            self.work_dir(c, LineDir::Cut, settings.backend(), &format!("{} {version}", c.name), &about, &base)?;
        // The steps share the work dir, so they take one turn of the queue.
        let job = Job::cut(&c.name, bound_at, &here.dir, &cut.steps, &version, cut.limit);
        let key = format!("cut:{}:{version}:{base}", c.name);
        let (checkout, dir, steps) = (c.name.clone(), here.dir.clone(), cut.steps.clone());
        let cutting = Cutting { checkout, dir, backend: settings.backend().into(), version, base, steps, by_hand };
        let turn = if by_hand {
            ticket.at(Phase::Gating, self.now());
            Turn::Wait
        } else {
            Turn::Beside { key: Some(key), yields: false, of: Box::new(cutting.clone()) }
        };
        let took = self.heavy(job, turn, settings).await?;
        if let Took::Beside = took {
            self.move_beside(ticket, Doing::gating());
            return Ok(ran(took).map(|_| Value::Null));
        }
        match ran(took) {
            Ok(done) => self.cut_finish(cutting, Ok(done.rans), Some(ticket), &mut |_| ()).await,
            Err(why) => Ok(Err(why)),
        }
    }

    /// The one end of `cutting`, whose steps ran so or were ended before ([`App::cut_ran`]), its
    /// `ticket` held until it is recorded. Its work dir goes either way ([`App::work_dir_ending`]),
    /// each part told to `parts` as it ends.
    pub(super) async fn cut_finish(
        &self,
        cutting: Cutting,
        ended: Result<Vec<Ran>, Ends>,
        ticket: Option<Ticket>,
        parts: &mut (dyn FnMut(&str) + Send),
    ) -> Answer<Did> {
        let (backend, dir) = (cutting.backend.clone(), cutting.dir.clone());
        let checkout = cutting.checkout.clone();
        let did = async {
            let c = self.checkout(&checkout).await?;
            let Ok(rans) = ended else {
                return Ok(Err(format!("a move of {} ended while it ran: {}", c.name, ended.unwrap_err())));
            };
            let Some(ticket) = ticket else {
                return Ok(Err(format!("a cut of {} lost its lock as its steps ran", c.name)));
            };
            self.cut_ran(&c, cutting, rans, ticket).await
        }
        .await;
        parts("its cut's record");
        let _ = self.work_dir_ending(&backend, LineDir::Cut, &checkout, &dir, parts);
        did
    }

    /// Finishes `cutting` of `c`, whose steps ran so in its work dir: once they all passed, tagged
    /// and installed ([`finish`]), recorded made or failed. The daemon's finish runs beside the
    /// ticks ([`Finishing`]) holding its `ticket`, and a later tick records the cut once it ends
    /// ([`App::cuts_finished`]); by hand, it is waited for.
    async fn cut_ran(&self, c: &Checkout, cutting: Cutting, rans: Vec<Ran>, mut ticket: Ticket) -> Answer<Did> {
        let Cutting { dir, version, base, steps, by_hand, .. } = cutting;
        let here = self.host.git(&c.path).at(&dir);
        let formula = crate::declared_at(&here, &base)?.cut.and_then(|cut| cut.formula);
        let in_step = rans.last().is_some_and(|r| !r.ok);
        let (checkout, commit) = (c.name.clone(), base.clone());
        let cut = line::Cut { checkout, version: version.clone(), commit, base: Some(base), failed: None, in_step };
        // Each step after the queue, in turn; the first that fails is why the
        // cut failed, and every way it fails is recorded the one way.
        if let Some(ran) = rans.last().filter(|r| !r.ok) {
            let why = format!("step `{}` failed:\n{}", steps[rans.len() - 1], ran.tail);
            return self.cut_recorded(cut, Err(why)).await;
        }
        let tagged = match here.sha("HEAD") {
            Ok(tagged) => tagged,
            Err(e) => return self.cut_recorded(cut, Err(format!("tagging failed: {e}"))).await,
        };
        // A gate red as the install runs is judged by it from now on ([`App::spoilt`]).
        let install = formula.as_ref().map(|f| (f.clone(), self.install_started(f)));
        // The checkout's own git: the tag is its, and the work dir goes once this returns.
        let (host, git, prove) = (self.host.clone(), self.host.git(&c.path), self.prover());
        let end = Task::blocking(move || finish(host.as_ref(), &git, (&version, tagged), formula, prove));
        let finishing = Finishing { cut, install, end };
        if by_hand {
            ticket.at(Phase::Finishing, self.now());
            return self.cut_finished(finishing).await.map_err(|(e, _)| e);
        }
        self.move_beside(ticket, Doing::Finishing(finishing));
        Ok(Err("its tag, install and proof run beside the ticks: the tick that finds them ended records it".into()))
    }

    /// Records `f`, its finish ended: what it did; or, its record failing, why, and `f` again,
    /// ended as it did.
    async fn cut_finished(&self, f: Finishing) -> Result<Did, (crate::Refusal, Box<Finishing>)> {
        let Finishing { cut, install, end } = f;
        let panicked = |e| Finished { made: Err(format!("its finish panicked: {e}")), keg: None };
        let finished = end.result().await.unwrap_or_else(panicked);
        if let Some((formula, from)) = &install {
            self.install_ended(formula, *from, finished.keg.as_deref());
        }
        match self.cut_recorded(cut.clone(), finished.made.clone()).await {
            Ok(did) => Ok(did),
            Err(e) => Err((e, Box::new(Finishing { cut, install, end: Task::spawn(std::future::ready(finished)) }))),
        }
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

    /// Each cut whose finish ran beside the ticks and ended, recorded as it
    /// ended: what each did, added to `did`. One whose record fails is kept for the next tick, and in `failed`.
    pub(crate) async fn cuts_finished(&self, did: &mut Vec<Value>, failed: &mut Vec<Failed>) -> Answer<()> {
        let mut ended = self.finishes_ended().into_iter();
        while let Some((ticket, f)) = ended.next() {
            match self.cut_finished(f).await {
                Ok(d) => did.extend(d.ok()),
                Err((e, f)) => {
                    // Kept for the next tick, with how it ended; and, the store failing, those not yet recorded.
                    let checkout = f.cut.checkout.clone();
                    self.move_beside(ticket, Doing::Finishing(*f));
                    if let Err(e) = contained::<()>(failed, LineDir::Cut, &checkout, Err(e)) {
                        ended.for_each(|(t, f)| self.move_beside(t, Doing::Finishing(f)));
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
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
        };
        self.submit::<line::RecordCut>(record).await?;
        Ok(Some(
            json!({ "cut": c.name, "version": version, "commit": tagged, "installed": cut.formula, "read_back": true }),
        ))
    }
}
