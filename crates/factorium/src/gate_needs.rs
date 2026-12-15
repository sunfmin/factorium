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
use factorium_host::Priority;

use crate::beside::{Task, Work};
use crate::probe::said;
use crate::{Answer, App, Refusal};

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
    let ran = needs
        .iter()
        .map(|(name, line)| (name, factorium_host::run(dir, line, &[], limit, Priority::Normal, &|_| {}, &|| false)));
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
}
