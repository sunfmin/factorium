//! The gate as the app runs it: green, red or not yet for a tree of a
//! checkout, run as a heavy command, and recorded against the tree so the
//! same tree is never gated twice. The one writer of gate records, and of
//! the files that keep each run's whole output.

use factorium_domain::declared::{Gating, Kind};
use factorium_domain::gate::{Gates, Ran as GateRan, RecordGate, record_id, record_key};
use factorium_domain::heavy::{self, Loads};
use factorium_domain::named;
use factorium_host::{Git, Ran};
use factum::Uuid;
use std::path::PathBuf;

use crate::heavy::{Done, Job, OnEnded, Took, Turn};
use crate::{Answer, App, fail};

/// What a gate is run on.
pub(crate) enum At<'a> {
    /// A commit of the line's clone, gated by hand: it waits its turn. `bound_at`: when the move
    /// it is for falls due however busy.
    Commit { rev: &'a str, bound_at: Option<i64> },
    /// A commit of the line's clone the daemon gates beside its ticks, for what it is `of`, the
    /// landing of `lands` if it is one: it asks once per tick, and the tick that finds it ended
    /// records how it ran ([`App::gate_ran`]).
    Beside { rev: &'a str, bound_at: Option<i64>, lands: Option<Uuid>, of: Box<dyn OnEnded> },
    /// A worker's worktree as it stands, waiting its turn. A dirty one is
    /// run but not recorded: its tree is no commit's.
    Worktree { worker: Uuid, number: u64 },
}

/// A gate's answer.
pub(crate) struct Gated {
    pub green: bool,
    /// The tree it is of: the commit's, or the worktree's `HEAD`.
    pub tree: String,
    pub recorded: bool,
    /// The run, if it ran: `None` when the tree was green already.
    pub ran: Option<Ran>,
    /// Where the run's whole output is kept, or why it is not: empty when it did not run.
    pub kept: String,
    /// The host's readings at the run's start and end, as the heavy queue read them: none when
    /// it did not run through the queue.
    pub load: Option<Loads>,
}

/// How many gate runs' whole outputs a checkout keeps, the newest.
pub(crate) const OUTPUTS_KEPT: usize = 20;

impl Gated {
    /// Why it is red: the tail of its run, the host's readings as it ran, and the file that keeps all of it.
    pub fn why(&self) -> String {
        let Some(ran) = &self.ran else { return String::new() };
        let tail = if ran.timed_out { format!("past its limit\n{}", ran.tail) } else { ran.tail.clone() };
        // The file that keeps the whole output stays last: its readers take the path from the end.
        let load = self.load.map_or(String::new(), |l| format!("\nthe host as it ran: {l}"));
        format!("{tail}{load}\n{}", self.kept)
    }
}

impl App {
    /// Runs what `gating` runs of `checkout` on `at` in `here`, unless that tree's `kind` gate
    /// is green already, and answers it; or, [`At::Beside`], not its turn yet (ask again next
    /// tick), or started beside the ticks.
    pub(crate) async fn gate(&self, checkout: &str, here: &Git, at: At<'_>, gating: Gating) -> Answer<Took<Gated>> {
        let kind = gating.kind();
        let (rev, dirty) = match at {
            At::Commit { rev, .. } | At::Beside { rev, .. } => (rev, false),
            At::Worktree { .. } => ("HEAD", here.dirty().map_err(fail("git"))?),
        };
        let tree = here.tree(rev).map_err(fail("git"))?;
        if !dirty && self.state::<Gates>(record_id(checkout, &tree, kind)).await?.green {
            return Ok(Took::Ran(Gated {
                green: true,
                tree,
                recorded: true,
                ran: None,
                kept: String::new(),
                load: None,
            }));
        }
        let gate = self.declared(here, rev)?.gate;
        let Some((cmd, limit)) = gate.of(&gating) else {
            return Ok(Took::Ran(Gated {
                green: true,
                tree,
                recorded: false,
                ran: None,
                kept: String::new(),
                load: None,
            }));
        };
        let holds = gate.holds();
        // A resource the host does not declare: red, the fix named, before it is queued.
        if let Err(m) = self.settings().await?.slots(&holds) {
            let tail = format!("factorium.toml's [gate] resources: {m}");
            let ran = Ran { ok: false, code: None, said: tail.clone(), tail, took_ms: 0, timed_out: false };
            return Ok(Took::Ran(Gated {
                green: false,
                tree,
                recorded: false,
                ran: Some(ran),
                kept: String::new(),
                load: None,
            }));
        }
        let steps = [cmd];
        let job = |what| Job::gate(what, &here.dir, &steps, limit, holds.clone());
        let (job, turn) = match at {
            At::Commit { bound_at, .. } => {
                (job(heavy::LineJob::Gate(kind).of(checkout)).of(None, bound_at), Turn::Wait)
            }
            At::Beside { bound_at, lands, of, .. } => {
                let turn = Turn::Beside { key: Some(record_key(checkout, &tree, kind)), yields: false, of };
                (job(heavy::LineJob::Gate(kind).of(checkout)).of(None, bound_at).landing(lands), turn)
            }
            At::Worktree { worker, number } => {
                (job(heavy::LineJob::Gate(kind).of(&format!("{checkout}#{number}"))).of(Some(worker), None), Turn::Wait)
            }
        };
        let Done { mut rans, load } = match self.heavy(job, turn).await? {
            Took::Ran(done) => done,
            Took::Waits => return Ok(Took::Waits),
            Took::Beside => return Ok(Took::Beside),
        };
        let ran = rans.pop().expect("one step");
        self.gate_ran(checkout, here, rev, dirty, kind, ran, Some(load)).await.map(Took::Ran)
    }

    /// Records how the `kind` gate of `checkout` ran on `rev` in `here` (unless `dirty`: its tree
    /// is no commit's), the host's readings at its start and end (`load`) with it, and keeps its
    /// whole output; answers what it says.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn gate_ran(
        &self,
        checkout: &str,
        here: &Git,
        rev: &str,
        dirty: bool,
        kind: Kind,
        ran: Ran,
        load: Option<Loads>,
    ) -> Answer<Gated> {
        let (tree, recorded) = (here.tree(rev).map_err(fail("git"))?, !dirty);
        if recorded {
            let record = GateRan {
                checkout: checkout.into(),
                tree: tree.clone(),
                kind,
                green: ran.ok,
                took_ms: ran.took_ms,
                tail: ran.tail.clone(),
                load,
            };
            self.submit::<RecordGate>(record).await?;
        }
        let commit = here.sha(rev).map(|sha| if dirty { format!("{sha}-dirty") } else { sha });
        let kept = commit.and_then(|commit| self.keep_output(checkout, kind, &commit, &ran.said));
        let kept =
            kept.map_or_else(|e| format!("whole output not kept: {e}"), |p| format!("whole output: {}", p.display()));
        Ok(Gated { green: ran.ok, tree, recorded, ran: Some(ran), kept, load })
    }

    /// Keeps `said`, the whole output of `checkout`'s `kind` gate on
    /// `commit`, in a file of its own; removes the oldest past [`OUTPUTS_KEPT`].
    fn keep_output(&self, checkout: &str, kind: Kind, commit: &str, said: &str) -> Result<PathBuf, String> {
        let dir = self.data().gate_outputs(checkout);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        let path = dir.join(format!("{:013}-{}-{commit}.log", self.now(), named(kind)));
        std::fs::write(&path, said).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        let mut kept: Vec<PathBuf> =
            std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        kept.sort();
        for old in &kept[..kept.len().saturating_sub(OUTPUTS_KEPT)] {
            let _ = std::fs::remove_file(old);
        }
        Ok(path)
    }
}
