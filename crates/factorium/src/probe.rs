//! Named resources that can die under their holders, a VM's Docker among them (seen 2026-12-04:
//! colima said `Running` while `docker info` could not connect, and a gate's red was the first
//! sign). Each tick runs the probe of each resource that declares one, before the lines ask for
//! their gates; one failing is down, and the heavy queue passes over what asks for it until a
//! probe finds it up. Its repair runs beside the ticks, once in a down episode, once
//! [`heavy::PROBES_BEFORE_REPAIR`] probes in a row have failed, while it is wanted back
//! ([`heavy::Queue::wanted`]: a waiting entry asks for it, or it has been down past `down_bound`,
//! as work that does not ask, an idle run, may need it) and none holds it; held, or repaired and
//! still down, it is left to the watch (doctor's finding). Within the bound and with nobody
//! asking it stays down, its probes still counted: the owner may have turned it off for a while.

use std::time::Duration;

use factorium_domain::heavy::{self, Down, Downs, NoteDown, Repair};
use factorium_domain::needs::SAID_LINES;
use factorium_domain::settings::{Settings, Time};
use factorium_host::{Priority, Ran};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::{Answer, App};

/// How long a probe runs before it counts as failed: a hung daemon answers no sooner.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// How long a repair runs before it is ended: a VM's restart took 18 s and 44 s (2026-12-04).
const REPAIR_LIMIT: Duration = Duration::from_secs(600);

/// A down resource's repair, running beside the ticks: the resource, and how it ran.
pub(crate) struct Repairing(pub(crate) String, pub(crate) Task<Ran>);

/// What a probe, a repair or a gate need's check said, as a finding quotes it: its last lines.
pub(crate) fn said(ran: &Ran, limit: Duration) -> String {
    let lines: Vec<&str> = ran.said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let last = lines[lines.len().saturating_sub(SAID_LINES)..].join(" / ");
    match (ran.timed_out, ran.code) {
        (true, _) => format!("it ran past {} s: {last}", limit.as_secs()),
        (false, Some(code)) => format!("exit {code}: {last}"),
        (false, None) => format!("ended by a signal: {last}"),
    }
}

/// `line` run by the shell in `dir`, ended past `limit`: to run on a blocking thread.
pub(crate) fn shell(dir: &std::path::Path, line: String, limit: Duration) -> impl FnOnce() -> Ran + Send + 'static {
    let dir = dir.to_path_buf();
    move || factorium_host::run(&dir, &line, &[], limit, Priority::Normal, &|_| {}, &|| false)
}

impl App {
    /// The tick's probes: each declared resource with a probe is probed (but one whose repair
    /// runs), the resources down recorded on the heavy queue, a repair that ended collected, and
    /// one started for each down resource that has had none in this episode, enough failed probes
    /// in a row, is wanted back (an entry waiting for it, or down past `down_bound`) and has no holder.
    /// Answers what changed: down, up, repairing, repaired.
    pub(crate) async fn probe_resources(&self, settings: &Settings) -> Answer<Vec<Value>> {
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
