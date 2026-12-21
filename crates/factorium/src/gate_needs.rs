//! What a gate needs of the host, checked before it runs (`[gate.needs]`,
//! docs/adr/0075-a-gate-declares-what-it-needs-of-the-host.md): a host that lacks one is told as
//! the host's lack, never as the red of the change. The daemon checks beside its ticks: a gate
//! asks each tick, as it does for its turn, and starts once its checks passed; what they found
//! lacking is kept on the daemon for doctor while a gate asks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Daemons, GateLacks, NoteGateLacks, daemon_id};
use factorium_domain::needs::{CHECK_LIMIT_S, GateLack, RECHECK_S};

use crate::beside::{Task, Work};
use crate::{Answer, App, Refusal};
use factorium_host::{Priority, Ran};

/// A checkout and the tree its gate runs on: the checks are that tree's own.
pub(crate) type Tree = (String, String);

/// What the checks of a tree last found.
#[derive(Default)]
pub(crate) struct Checked {
    /// When a gate last asked.
    asked: i64,
    /// When the last checks that ended began, and what they found lacking: none before the first.
    found: Option<(i64, Vec<GateLack>)>,
}

/// The checks of a tree running beside the ticks, and when they began.
pub(crate) struct GateCheck {
    of: Tree,
    at: i64,
    pub(crate) task: Task<Vec<GateLack>>,
}

/// Runs each check of `needs` in `dir`: those that fail, with what each said. Blocks.
fn check(dir: &Path, needs: &BTreeMap<String, String>) -> Vec<GateLack> {
    let limit = Duration::from_secs(CHECK_LIMIT_S);
    let ran = needs.iter().map(|(name, line)| (name, shell(dir, line.clone(), limit)()));
    ran.filter(|(_, ran)| !ran.ok).map(|(name, ran)| GateLack { name: name.clone(), said: said(&ran, limit) }).collect()
}

/// What checks that did not end say.
fn panicked(e: tokio::task::JoinError) -> Vec<GateLack> {
    vec![GateLack { name: "the checks".into(), said: format!("they panicked: {e}") }]
}

impl App {
    /// Whether the host has each of `needs`, of the gate of `checkout` on `tree` in `dir`. Asked
    /// `by_hand`, they are checked now, and a lack is refused; by the daemon, it is what the last
    /// checks found, and those due are started beside the ticks.
    pub(crate) async fn gate_needs_met(
        &self,
        checkout: &str,
        tree: &str,
        dir: &Path,
        needs: &BTreeMap<String, String>,
        by_hand: bool,
    ) -> Answer<bool> {
        if needs.is_empty() {
            return Ok(true);
        }
        let run = || {
            let (dir, needs) = (dir.to_path_buf(), needs.clone());
            Task::blocking(move || check(&dir, &needs))
        };
        if by_hand {
            let lacks = run().result().await.unwrap_or_else(panicked);
            if lacks.is_empty() {
                return Ok(true);
            }
            let each: Vec<_> = lacks.iter().map(|l| format!("`{}`: {}", l.name, l.said)).collect();
            let why = format!(
                "the gate did not run, and nothing is red: this host lacks what {checkout}'s [gate.needs] names: {}",
                each.join("; ")
            );
            return Err(Refusal::new("host_lacks", why));
        }
        let (now, of) = (self.now(), (checkout.to_string(), tree.to_string()));
        let mut found = None;
        for GateCheck { at, task, .. } in self.beside_collect::<GateCheck>(|c| c.of == of) {
            found = Some((at, task.result().await.unwrap_or_else(panicked)));
        }
        let (met, due) = {
            let mut m = self.memory.lock().unwrap();
            let checked = m.gate_needs.entry(of.clone()).or_default();
            checked.asked = now;
            if found.is_some() {
                checked.found = found;
            }
            let last = checked.found.as_ref();
            (last.is_some_and(|(_, l)| l.is_empty()), last.is_none_or(|(at, _)| now - at >= RECHECK_S * 1000))
        };
        if due && !self.beside_any::<GateCheck>(|c| c.of == of) {
            self.beside_add(Work::GateCheck(GateCheck { of, at: now, task: run() }));
        }
        Ok(met)
    }

    /// After the lines asked for their gates: forgets the trees no gate asks for any more, and
    /// keeps on the daemon, for doctor, what the host lacks of each of `checkouts`' gates that
    /// wait. One whose checks have not ended yet, or of a daemon just started, keeps what was known.
    pub(crate) async fn note_gate_lacks(&self, checkouts: &[Checkout]) -> Answer<()> {
        let (now, kept_ms) = (self.now(), RECHECK_S * 1000);
        let daemon = self.state::<Daemons>(daemon_id()).await?;
        let mut lacks = GateLacks::new();
        let asked: BTreeSet<Tree> = {
            let mut m = self.memory.lock().unwrap();
            m.gate_needs.retain(|_, c| now - c.asked < kept_ms);
            for Checkout { name, .. } in checkouts {
                let mut asked = m.gate_needs.iter().filter(|((c, _), _)| c == name).map(|(_, c)| &c.found).peekable();
                let starts = asked.peek().is_none() && now - daemon.started_at < kept_ms;
                let known: Vec<_> = asked.clone().flatten().collect();
                let mut of: Vec<GateLack> = Vec::new();
                if starts || (asked.peek().is_some() && known.is_empty()) {
                    of = daemon.gate_lacks.get(name).cloned().unwrap_or_default();
                }
                for l in known.into_iter().flat_map(|(_, l)| l) {
                    if of.iter().all(|o| o.name != l.name) {
                        of.push(l.clone());
                    }
                }
                if !of.is_empty() {
                    lacks.insert(name.clone(), of);
                }
            }
            m.gate_needs.keys().cloned().collect()
        };
        // Checks of a tree forgotten are nobody's: what they found is dropped.
        self.beside_collect::<GateCheck>(|c| !asked.contains(&c.of));
        self.submit::<NoteGateLacks>(lacks).await?;
        Ok(())
    }

    /// The tick's probes: each declared resource with a probe is probed (but one whose repair
    /// runs), the resources down recorded on the heavy queue, a repair that ended collected, and
    /// one started for each down resource that has had none in this episode, enough failed probes
    /// in a row, is wanted back (an entry waiting for it, or down past `down_bound`) and has no holder.
    /// Answers what changed: down, up, repairing, repaired.
    pub(crate) async fn probe_resources(
        &self,
        settings: &factorium_domain::settings::Settings,
    ) -> Answer<Vec<serde_json::Value>> {
        use factorium_domain::heavy::{self, Down, Downs, NoteDown, Repair};
        use factorium_domain::settings::Time;
        use serde_json::json;

        let q = self.state::<heavy::Heavy>(heavy::queue_id()).await?;
        let (mut down, mut did, now, home) = (q.down.clone(), Vec::new(), self.now(), self.host.home());
        for Repairing(name, task) in self.beside_collect::<Repairing>(|_| true) {
            let ended = match task.result().await {
                Ok(ran) => (ran.ok, said(&ran, REPAIR_LIMIT)),
                Err(e) => (false, format!("it panicked: {e}")),
            };
            did.push(json!({ "repaired": name, "ok": ended.0, "said": ended.1 }));
            if let Some(d) = down.get_mut(&name) {
                d.repair = Some(Repair { at: d.repair.as_ref().map_or(now, |r| r.at), ended: Some(ended) });
            }
        }
        down.retain(|name, _| settings.resources.get(name).is_some_and(|r| r.probe.is_some()));
        for (name, r) in &settings.resources {
            let Some(probe) = r.probe.clone() else { continue };
            if self.beside_any::<Repairing>(|k| &k.0 == name) {
                continue;
            }
            let ran = tokio::task::spawn_blocking(shell(&home, probe, PROBE_LIMIT)).await;
            let why = match ran {
                Ok(ran) if ran.ok => None,
                Ok(ran) => Some(said(&ran, PROBE_LIMIT)),
                Err(e) => Some(format!("its probe panicked: {e}")),
            };
            match (why, down.get_mut(name)) {
                (None, Some(_)) => {
                    down.remove(name);
                    did.push(json!({ "up": name }));
                }
                (None, None) => {}
                (Some(why), Some(d)) => d.failed_again(why),
                (Some(why), None) => {
                    did.push(json!({ "down": name, "why": why }));
                    down.insert(name.clone(), Down::new(now, why));
                }
            }
        }
        let bound = settings.ms(Time::DownBound);
        let needed = |name: &str, d: &Down| q.wanted(name, d, now, bound) && q.holders(name).next().is_none();
        let due = |name: &str, d: &Down| d.repair.is_none() && d.repair_due() && needed(name, d);
        for (name, d) in down.iter_mut().filter(|(name, d)| due(name, d)) {
            let Some(repair) = settings.resources.get(name).and_then(|r| r.repair.clone()) else { continue };
            self.beside_add(Work::Repair(Repairing(name.clone(), Task::blocking(shell(&home, repair, REPAIR_LIMIT)))));
            d.repair = Some(Repair { at: now, ended: None });
            did.push(json!({ "repairing": name }));
        }
        self.submit::<NoteDown>(Downs { down }).await?;
        Ok(did)
    }
}

/// How long a probe runs before it counts as failed: a hung daemon answers no sooner.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// How long a repair runs before it is ended: a VM's restart took 18 s and 44 s (2026-12-04).
const REPAIR_LIMIT: Duration = Duration::from_secs(600);

/// A down resource's repair, running beside the ticks: the resource, and how it ran.
pub(crate) struct Repairing(pub(crate) String, pub(crate) Task<Ran>);

/// What a probe, a repair or a gate need's check said, as a finding quotes it: its last lines.
fn said(ran: &Ran, limit: Duration) -> String {
    let lines: Vec<&str> = ran.said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let last = lines[lines.len().saturating_sub(factorium_domain::needs::SAID_LINES)..].join(" / ");
    match (ran.timed_out, ran.code) {
        (true, _) => format!("it ran past {} s: {last}", limit.as_secs()),
        (false, Some(code)) => format!("exit {code}: {last}"),
        (false, None) => format!("ended by a signal: {last}"),
    }
}

/// `line` run by the shell in `dir`, ended past `limit`: to run on a blocking thread.
fn shell(dir: &Path, line: String, limit: Duration) -> impl FnOnce() -> Ran + Send + 'static {
    let dir = dir.to_path_buf();
    move || factorium_host::run(&dir, &line, &[], limit, Priority::Normal, &|_| {}, &|| false)
}
