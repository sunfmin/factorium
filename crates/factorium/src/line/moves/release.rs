//! A cut's `wait` through a swap: the daemon's cut whose steps passed waits for its release off the
//! heavy queue, and that wait runs on as the daemon execs another binary. What the next one needs
//! to go on with it is kept in one directory of the checkout ([`crate::data::Data::cut_release`]),
//! the run's own record beside it ([`StepsRun::outlives`]). Only this module knows whose it is, and
//! when it is let go.

use std::path::{Path, PathBuf};
use std::time::Duration;

use factorium_domain::checkout::Checkout;
use factorium_domain::line::Phase;
use serde::{Deserialize, Serialize};

use super::{Flight, Flights, Progress, Stage, Ticket};
use crate::beside::Work;
use crate::line::cut::Cutting;
use crate::lock::{self, Taken};
use crate::{Answer, App, LineDir, Refusal};

/// What a kept wait's cut cuts, and the work dir it runs in, of which backend. What it declares is
/// read at its base.
#[derive(Serialize, Deserialize)]
struct Released {
    version: String,
    base: String,
    backend: String,
    dir: PathBuf,
}

/// Its file in the directory it is kept in.
const FILE: &str = "cut.json";

impl App {
    /// Where the wait of `checkout`'s cut `cutting`, about to start in `dir` of `backend`, is kept,
    /// made anew; none if it cannot be: the wait then holds a swap.
    pub(in crate::line) fn keep_release(
        &self,
        checkout: &str,
        cutting: &Cutting,
        backend: &str,
        dir: &Path,
    ) -> Option<PathBuf> {
        let kept = self.data().cut_release(checkout);
        let (version, base) = (cutting.version.clone(), cutting.base.clone());
        let released = Released { version, base, backend: backend.into(), dir: dir.into() };
        let _ = std::fs::remove_dir_all(&kept);
        let wrote = std::fs::create_dir_all(&kept)
            .and_then(|()| std::fs::write(kept.join(FILE), serde_json::to_vec(&released).unwrap_or_default()));
        wrote.inspect_err(|e| eprintln!("keep a cut's wait in {}: {e}", kept.display())).ok().map(|()| kept)
    }

    /// The daemon whose cut of `checkout` waits still, its lock gone with an exec; `by_hand`, asked
    /// by a command, not that daemon. What no daemon that runs left is ended and forgotten.
    pub(super) async fn release_runs(&self, checkout: &str, by_hand: bool) -> Option<u32> {
        let kept = self.data().cut_release(checkout);
        if !kept.exists() {
            return None;
        }
        let daemon = if by_hand { self.daemon_pid() } else { Some(std::process::id()) };
        let by = self.kept_by(&kept).filter(|by| Some(*by) == daemon);
        if by.is_none() {
            self.end_kept(&kept).await;
        }
        by
    }

    /// Before shutdown, ends each cut's wait, one the binary before left and no tick took over yet
    /// among them.
    pub(crate) async fn stop_releases(&self) {
        self.stop_flights(|_| true).await;
        for c in self.listed().await.unwrap_or_default() {
            self.end_kept(&self.data().cut_release(&c.name)).await;
        }
    }

    /// Takes over each cut in its `wait` that the binary this process ran before left running, as
    /// it execed this one: before anything else looks at the checkout's cut, its tag or its work dir.
    pub(in crate::line) async fn rejoin_releases(&self, checkouts: &[Checkout], pass: &mut Flights) -> Answer<()> {
        for c in checkouts.iter().filter(|c| !self.runs(&c.name, LineDir::Cut)) {
            let kept = self.data().cut_release(&c.name);
            if kept.exists() {
                pass.note(&c.name, LineDir::Cut, self.rejoin_release(c, &kept).await)?;
            }
        }
        Ok(())
    }

    async fn rejoin_release(&self, c: &Checkout, kept: &Path) -> Answer<Progress> {
        let holder = format!("the daemon's cut, pid {}", std::process::id());
        // A cut by hand holds it only until it finds this one's record.
        let mut tries = 50;
        let lock = loop {
            match lock::take(&self.data().cut_lock(&c.name), &holder) {
                Ok(lock) => break lock,
                Err(Taken::Held(_)) if tries > 0 => tries -= 1,
                Err(Taken::Held(by)) => return Ok(Progress::Wait(format!("a cut of {} runs: {by}", c.name))),
                Err(Taken::Fails(e)) => return Err(Refusal::new("io", e)),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let Some((since, released, stage)) = self.released(c, kept)? else {
            // A daemon that died left it, or a binary that knew no kept wait ran since: the tag says what is due.
            self.end_kept(kept).await;
            return Ok(Progress::Running);
        };
        let Released { backend, dir, .. } = released;
        self.work_dir_adopted(LineDir::Cut, &c.name, 0, &dir);
        let (c, kind, here) = (c.clone(), LineDir::Cut, Some(self.host.git(&c.path).at(&dir)));
        let mut ticket = Ticket { c, kind, bound: None, waited: false, backend, here, holder, phase: None, lock };
        ticket.at(Phase::Releasing, since);
        self.beside_add(Work::Move(Box::new(Flight { ticket, stage })));
        Ok(Progress::Running)
    }

    /// The wait in `kept`, as this process's: since when it runs (ms), what it is of, and its
    /// stage; none where nothing of it is left to go on with.
    fn released(&self, c: &Checkout, kept: &Path) -> Answer<Option<(i64, Released, Stage)>> {
        let said = std::fs::read(kept.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let Some(r) = said.filter(|r: &Released| r.dir.is_dir()) else { return Ok(None) };
        let Some(cut) = crate::declared_at(&self.host.git(&c.path), &r.base)?.cut else { return Ok(None) };
        let mut cutting = Cutting { version: r.version.clone(), base: r.base.clone(), cut, tagged: None };
        cutting.waits();
        let run = self.rejoin(kept, &r.backend, cutting.cut.limit);
        Ok(run.map(|(since, off)| (since, r, Stage::Releasing(off, cutting))))
    }
}
