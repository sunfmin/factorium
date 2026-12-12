//! A host that cuts no version of the daemon's own formula (or its Homebrew
//! backend formula) still keeps it current (factorium#269): each
//! `upgrade_every`, while no line move runs, the daemon upgrades the due
//! formulae from the tap, beside the ticks. The daemon swaps to what that
//! links by the rule every link is swapped to by (docs/adr/0030): once it
//! proves on a copy of this host's database.
//! The link the daemon runs by, gone while it runs (its keg taken by
//! another brew's cleanup), is installed again the next tick, on any host.

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{self, NoteUpgrade, Upgraded};
use factorium_domain::settings::{Settings, Text, Time};
use serde_json::{Value, json};

use crate::beside::{Task, Work};
use crate::{Answer, App};

/// The upgrade of due formulae from the tap, running beside the ticks: what brew
/// said, or why it failed.
pub(crate) struct Upgrading(pub(crate) Task<Result<String, String>>);

impl App {
    /// The tick's upgrade from the tap: one that ended is recorded, and
    /// answers what it did; else one due is started beside the ticks.
    pub(crate) async fn upgrade_from_tap(&self, checkouts: &[Checkout], settings: &Settings) -> Answer<Option<Value>> {
        if let Some(Upgrading(ended)) = self.beside_collect::<Upgrading>(|_| true).pop() {
            let said = ended.result().await.unwrap_or_else(|e| Err(format!("brew panicked: {e}")));
            let failed = said.err();
            self.submit::<NoteUpgrade>(Upgraded { failed: failed.clone() }).await?;
            return Ok(Some(json!({ "upgraded": failed.is_none(), "failed": failed })));
        }
        if self.beside_any::<Upgrading>(|_| true) {
            return Ok(None);
        }
        let last = self.state::<daemon::Daemons>(daemon::daemon_id()).await?.upgrade;
        let stale = last.as_ref().is_some_and(|u| u.failed.is_some());
        let Some((formula, link)) = self.own_formula() else {
            return self.clear_upgrade_failure(stale).await;
        };
        // What PATH finds, the workers' and the hooks' alike, is this link: gone, it is due now.
        let gone = !link.exists();
        let waiting = self.moves_run() || last.is_some_and(|u| self.now() - u.at < settings.ms(Time::UpgradeEvery));
        if !gone && !stale && waiting {
            return Ok(None);
        }
        let own_due = gone || !self.cuts(checkouts, &formula);
        let backend = settings.text(Text::Backend).unwrap_or(factorium_host::DEFAULT_BACKEND);
        let backend_due =
            !gone && backend != formula && !self.cuts(checkouts, backend) && self.host.brew().installed(backend);
        if !own_due && !backend_due {
            return self.clear_upgrade_failure(stale).await;
        }
        if !gone && waiting {
            return Ok(None);
        }
        let mut due = Vec::new();
        if own_due {
            due.push(formula.clone());
        }
        if backend_due {
            due.push(backend.to_string());
        }
        let host = self.host.clone();
        let (f, missing) = (formula, link.to_string_lossy().into_owned());
        let shown = missing.clone();
        let formulae = due.clone();
        let upgrade = move || {
            let names: Vec<&str> = formulae.iter().map(String::as_str).collect();
            let said = host.brew().upgrade_newest(&names);
            said.map_err(|e| if gone { format!("{shown} was gone, and installing {f} again failed: {e}") } else { e })
        };
        self.beside_add(Work::Upgrade(Upgrading(Task::blocking(upgrade))));
        let mut out = json!({ "upgrading": due[0] });
        if let Some(extra) = due.get(1) {
            out["backend"] = json!(extra);
        }
        if gone {
            out["missing"] = json!(missing);
        }
        Ok(Some(out))
    }

    /// Clears a recorded upgrade failure when upgrading from the tap no longer applies.
    async fn clear_upgrade_failure(&self, stale: bool) -> Answer<Option<Value>> {
        if stale {
            self.submit::<NoteUpgrade>(Upgraded { failed: None }).await?;
        }
        Ok(None)
    }

    /// The formula Homebrew installed this daemon's binary from, and the
    /// link it runs by (`<prefix>/opt/<formula>/bin/<name>`), if it did: as
    /// the daemon noted them at start, asking brew nothing more.
    fn own_formula(&self) -> Option<(String, std::path::PathBuf)> {
        let link = self.memory.lock().unwrap().running.clone()?.1;
        Some((link.parent()?.parent()?.file_name()?.to_string_lossy().into_owned(), link))
    }

    /// Whether a checkout here cuts `formula`: its base, as last fetched,
    /// declares a `[cut]` naming it (`tap/name` or `name`). That host
    /// installs it at the cut (§1.14).
    fn cuts(&self, checkouts: &[Checkout], formula: &str) -> bool {
        checkouts.iter().any(|c| {
            let git = self.host.git(&c.path);
            let declared = git.sha(&c.fetched_base()).ok().and_then(|tip| crate::declared_at(&git, &tip).ok());
            let cut = declared.and_then(|d| d.cut).and_then(|cut| cut.formula);
            cut.is_some_and(|f| f.rsplit('/').next() == Some(formula))
        })
    }
}
