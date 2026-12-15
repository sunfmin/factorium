//! The gate as the app runs it: green, red or not yet for a tree of a
//! checkout, run as a heavy command, and recorded against the tree so the
//! same tree is never gated twice. The one writer of gate records, and of
//! the files that keep each run's whole output.

use factorium_domain::declared::{Gating, Kind};
use factorium_domain::gate::{Gates, Ran as GateRan, RecordGate, record_id, record_key};
use factorium_domain::heavy::{self, Loads};
use factorium_domain::named;
use factorium_domain::settings::Settings;
use factorium_host::{Git, Ran};
use factum::Uuid;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::heavy::{Done, Job, Took, Turn};
use crate::{Answer, App, fail};

/// What a gate is run on.
pub(crate) enum At<'a> {
    /// A commit of the line's clone, gated by hand: it waits its turn. `bound_at`: when the move
    /// it is for falls due however busy.
    Commit { rev: &'a str, bound_at: Option<i64> },
    /// A commit of the line's clone the daemon gates beside its ticks, for the
    /// landing of `lands` if it is one: it asks once per tick, and the tick that finds it ended
    /// records how it ran ([`App::gate_ran`]).
    Beside { rev: &'a str, bound_at: Option<i64>, lands: Option<Uuid> },
    /// A worker's worktree as it stands, waiting its turn. A dirty one is
    /// run but not recorded: its tree is no commit's.
    Worktree { worker: Uuid, number: u64 },
}

/// A gate's answer.
#[derive(Default)]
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
        let load = self.load.map_or(String::new(), |l| format!("\nthe host as it ran: {}", serde_json::json!(l)));
        format!("{tail}{load}\n{}", self.kept)
    }
}

impl App {
    /// Runs what `gating` runs of `checkout` on `at` in `here`, unless that tree's `kind` gate
    /// is green already, and answers it; or, [`At::Beside`], not its turn yet or the host lacks
    /// what it needs (ask again next tick), or started beside the ticks. By hand, a host that
    /// lacks what it needs is refused, `host_lacks`.
    pub(crate) async fn gate(
        &self,
        checkout: &str,
        here: &Git,
        at: At<'_>,
        gating: Gating,
        settings: &Settings,
    ) -> Answer<Took<Gated>> {
        let kind = gating.kind();
        let (rev, dirty) = match at {
            At::Commit { rev, .. } | At::Beside { rev, .. } => (rev, false),
            At::Worktree { .. } => ("HEAD", here.dirty().map_err(fail("git"))?),
        };
        let tree = here.tree(rev).map_err(fail("git"))?;
        if !dirty && self.state::<Gates>(record_id(checkout, &tree, kind)).await?.green {
            return Ok(Took::Ran(Gated { green: true, tree, recorded: true, ..Gated::default() }));
        }
        let gate = crate::declared_at(here, rev)?.gate;
        let Some((cmd, limit)) = gate.of(&gating) else {
            return Ok(Took::Ran(Gated { green: true, tree, recorded: false, ..Gated::default() }));
        };
        let holds = gate.holds();
        // A resource the host does not declare: red, the fix named, before it is queued.
        if let Err(m) = settings.slots(&holds) {
            let ran = Ran::failed(format!("factorium.toml's [gate] resources: {m}"));
            return Ok(Took::Ran(Gated { green: false, tree, recorded: false, ran: Some(ran), ..Gated::default() }));
        }
        // What it needs of the host: lacking, no gate runs and nothing is red.
        let by_hand = !matches!(at, At::Beside { .. });
        if !self.gate_needs_met(checkout, &tree, &here.dir, &gate.needs, by_hand).await? {
            return Ok(Took::Waits);
        }
        let steps = [cmd];
        let (gate, checkout_) = (heavy::LineJob::Gate(kind), checkout.to_string());
        let job = |asker, what| Job::gate(asker, what, &here.dir, &steps, limit, holds.clone());
        let line = |bound_at| heavy::Asker::Line { checkout: checkout_.clone(), job: gate, bound_at };
        let (job, turn) = match at {
            At::Commit { bound_at, .. } => (job(line(bound_at), gate.label(checkout)), Turn::Wait),
            At::Beside { bound_at, lands, .. } => {
                let turn = Turn::Beside { key: Some(record_key(checkout, &tree, kind)), yields: false };
                let asker = match lands {
                    Some(worker) => heavy::Asker::Landing { checkout: checkout_.clone(), worker, bound_at },
                    None => line(bound_at),
                };
                (job(asker, gate.label(checkout)), turn)
            }
            At::Worktree { worker, number } => {
                let asker = heavy::Asker::Worker { worker: Some(worker), gate: true };
                let job = job(asker, gate.label(&format!("{checkout}#{number}"))).costs_as(gate.label(checkout));
                (job, Turn::Wait)
            }
        };
        let done = match self.heavy(job, turn, settings).await? {
            Took::Ran(done) => done,
            Took::Waits => return Ok(Took::Waits),
            Took::Beside(run) => return Ok(Took::Beside(run)),
        };
        self.gate_ran(checkout, here, rev, dirty, kind, done).await.map(Took::Ran)
    }

    /// Records how the `kind` gate of `checkout` ran on `rev` in `here` (unless `dirty`: its tree
    /// is no commit's), and keeps its whole output; answers what it says, with the host's readings.
    pub(crate) async fn gate_ran(
        &self,
        checkout: &str,
        here: &Git,
        rev: &str,
        dirty: bool,
        kind: Kind,
        done: Done,
    ) -> Answer<Gated> {
        let (ran, load) = (done.rans.into_iter().next().expect("one step"), Some(done.load));
        let (tree, recorded) = (here.tree(rev).map_err(fail("git"))?, !dirty);
        if recorded {
            let record = GateRan {
                checkout: checkout.into(),
                tree: tree.clone(),
                kind,
                green: ran.ok,
                took_ms: ran.took_ms,
                tail: ran.tail.clone(),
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

/// An install of a cut's `formula` this process ran, on the app's clock: Homebrew unlinks the keg
/// before it links the new one, so a gate that runs one of its `programs` in between finds it
/// missing, whatever its tree holds. `to`: none while it runs beside the ticks.
pub(crate) struct Installed {
    pub formula: String,
    pub programs: Vec<String>,
    pub from: i64,
    pub to: Option<i64>,
}

/// How many installs are kept to judge a gate's red by, the newest.
const INSTALLS_KEPT: usize = 16;

impl App {
    /// Notes an install of `formula` that starts now, the programs of each keg Homebrew has of it
    /// its own: a gate red as it runs is judged by it before it ends. Answers when it started.
    pub(crate) fn install_started(&self, formula: &str) -> i64 {
        let (programs, from) = (self.host.brew().programs(formula), self.now());
        let mut m = self.memory.lock().unwrap();
        m.installs.push_back(Installed { formula: formula.into(), programs, from, to: None });
        let past = m.installs.len().saturating_sub(INSTALLS_KEPT);
        m.installs.drain(..past);
        from
    }

    /// Notes the install of `formula` started at `from` ended now, its keg `keg`: each program in
    /// its `bin` is its own too.
    pub(crate) fn install_ended(&self, formula: &str, from: i64, keg: Option<&Path>) {
        let bin = keg.and_then(|k| std::fs::read_dir(k.join("bin")).ok());
        let more: Vec<String> =
            bin.into_iter().flatten().flatten().map(|p| p.file_name().to_string_lossy().into_owned()).collect();
        let now = self.now();
        let mut m = self.memory.lock().unwrap();
        if let Some(i) = m.installs.iter_mut().find(|i| i.formula == formula && i.from == from) {
            i.to = Some(i.to.unwrap_or(now));
            for p in more {
                if !i.programs.contains(&p) {
                    i.programs.push(p);
                }
            }
        }
    }

    /// Why the red of a gate that ran in `dir` as `done` is an install's, not its tree's: its red
    /// step, or a log it names ([`logs`]), says a program an install ran while it ran is missing.
    /// It is run again, not recorded.
    pub(crate) fn spoilt(&self, dir: &Path, done: &Done) -> Option<String> {
        let red = done.rans.last().filter(|r| !r.ok && !r.timed_out)?;
        let (started, now) = (done.started_at?, self.now());
        let logged = logs(dir, &red.said);
        let m = self.memory.lock().unwrap();
        let during = m.installs.iter().filter(|i| i.from <= now && started <= i.to.unwrap_or(now));
        let program = during.flat_map(|i| &i.programs).find(|p| missing(&red.said, p) || missing(&logged, p))?;
        Some(format!(
            "its gate found `{program}` missing as factorium installed it (Homebrew unlinks the keg before \
             it links the new one): it runs again"
        ))
    }
}

/// What the `.log` files `said` names hold, a relative one `dir`'s: a test runner (`slimfit check`)
/// may keep a failing test's words there and print only the path. No other file it names is read:
/// a source may quote such words.
fn logs(dir: &Path, said: &str) -> String {
    let named: BTreeSet<&str> = said
        .split(|c: char| c.is_whitespace() || "\"'`(),;".contains(c))
        .map(|w| w.trim_end_matches(['.', ':']))
        .filter(|w| w.ends_with(".log"))
        .collect();
    let held = named.into_iter().filter_map(|log| std::fs::read(dir.join(log)).ok());
    held.map(|b| String::from_utf8_lossy(&b).into_owned() + "\n").collect()
}

/// Whether a line of `said` says `program` is not there: `not found` or `No such file or
/// directory`, naming it as a word.
fn missing(said: &str, program: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || "._-+".contains(c);
    said.lines().any(|l| {
        (l.contains("not found") || l.contains("No such file or directory"))
            && l.split(|c| !word(c)).any(|w| w == program)
    })
}
